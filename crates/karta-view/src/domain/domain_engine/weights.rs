//! 生产作用域结构亲和、SArF Dedication 衰减与 Git 共变矩阵。
//!
//! 文件字典直接复用 [`FileGraph`] 的双 CSR。每个聚合桶都能回溯原始边，因而关系、
//! 作用域和来源精度不会被文件级压缩吞掉。结构矩阵保留正向 1.0 / 反向 0.6 的
//! 非对称传播权重，但不会把这些亲和权重写回原图。

use std::collections::{BTreeMap, BTreeSet};

use karta_model::cochange::CochangeSnapshot;
use karta_model::graph::{Edge, EdgeScope, Graph, NodeKind, Provenance, Relation};

use super::types::{AffinityData, SparseMatrix};
use crate::domain::shared::file_graph::FileGraph;
use karta_model::filter::FilterOptions;

/// 同表共写诱导关联：写方文件数超过该值的公共表不再注入亲和。
const MAX_TABLE_CO_WRITERS: usize = 3;
/// 一对文件共同写入同一张表的基础亲和权重（写方越多，单表贡献越弱）。
const TABLE_CO_WRITE_WEIGHT: f64 = 1.5;

/// 从内存图构建生产结构通道；测试文件保留在字典中，后续单独继承主域。
pub(crate) fn build_structural_affinity(graph: &Graph, sarf_beta: f64) -> AffinityData {
    let filters = FilterOptions {
        hide_tests: false,
        include_type_only: true,
        include_build_dev: false,
        ..FilterOptions::default()
    };
    let file_graph = FileGraph::build(graph, &filters);
    let files = file_graph.files().to_vec();
    let count = files.len();
    let file_ids: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.as_str(), index))
        .collect();
    let mut production = vec![true; count];
    let mut loc = vec![0; count];
    let mut languages = vec![String::new(); count];
    for (index, file) in files.iter().enumerate() {
        for node in graph
            .nodes()
            .filter(|node| node.kind == NodeKind::File && &node.file == file)
        {
            production[index] = !node.is_test_heuristic();
            loc[index] = loc[index].max(u64::from(node.end_line));
            if languages[index].is_empty()
                && let Some(language) = &node.language
            {
                languages[index] = language.clone();
            }
        }
    }
    // 纯 DDL 汇总文件（`schema.sql` 等）只能表达表资源，不应成为跨域传播桥（P2-5）。
    let ddl_files = ddl_aggregation_files(graph);
    // 生产写方集合：`table:*` → 写入它的生产文件下标；供同表共写亲和使用。
    let table_writers = production_table_writers(graph, &file_ids, &production);

    let mut incoming_production = vec![BTreeSet::new(); count];
    let mut outgoing_production = vec![BTreeSet::new(); count];
    for src in 0..count {
        for bucket in file_graph.outgoing(src as u32) {
            let dst = bucket.dst as usize;
            if !production[src] || !production[dst] {
                continue;
            }
            let has_production = bucket.edge_ids.iter().any(|edge_id| {
                file_graph
                    .original_edge(graph, *edge_id)
                    .is_some_and(|edge| edge.scope == EdgeScope::Production)
            });
            if has_production {
                incoming_production[dst].insert(src);
                outgoing_production[src].insert(dst);
            }
        }
    }

    // 一张表被多个独立读取群读取时，读表关联降到 0.3，防止公共查询表把所有域粘在一起。
    let mut table_readers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::ReadsTable && edge.scope == EdgeScope::Production)
    {
        let source = edge
            .file
            .as_deref()
            .or_else(|| graph.node(&edge.src).map(|node| node.file.as_str()));
        if let Some(source) = source {
            table_readers.entry(&edge.dst).or_default().insert(source);
        }
    }

    let beta = if sarf_beta.is_finite() {
        sarf_beta.max(0.0)
    } else {
        1.0
    };
    let mut structural = vec![BTreeMap::new(); count];
    let mut evidence: BTreeMap<(usize, usize), Vec<String>> = BTreeMap::new();
    for src in 0..count {
        if !production[src] {
            continue;
        }
        for bucket in file_graph.outgoing(src as u32) {
            let dst = bucket.dst as usize;
            if src == dst || !production[dst] {
                continue;
            }
            // 目标文件是纯 DDL 汇总文件时，表资源边不产生文件级结构亲和：
            // 否则任意两个业务的读写都会以 schema.sql 为中转形成 2-hop 跨域桥。
            let ddl_target = ddl_files.contains(files[dst].as_str());
            let dedication = 1.0 / (incoming_production[dst].len().max(1) as f64).powf(beta);
            let mut weight = 0.0;
            for edge_id in &bucket.edge_ids {
                let Some(edge) = file_graph.original_edge(graph, *edge_id) else {
                    continue;
                };
                if ddl_target && is_table_resource_edge(graph, edge) {
                    continue;
                }
                let edge_weight = semantic_weight(
                    edge.relation,
                    edge.scope,
                    edge.provenance,
                    dedication,
                    table_readers
                        .get(edge.dst.as_str())
                        .is_some_and(|readers| readers.len() > 3),
                );
                weight += edge_weight;
                if edge_weight > 0.0 {
                    let list = evidence.entry((src, dst)).or_default();
                    if list.len() < 3 {
                        list.push(format!(
                            "{} {}:{} → {}",
                            edge.relation.as_str(),
                            files[src],
                            edge.line,
                            files[dst]
                        ));
                    }
                }
            }
            if weight <= 0.0 {
                continue;
            }
            add_weight(&mut structural, src, dst, weight);
            add_weight(&mut structural, dst, src, weight * 0.6);
        }
    }
    // 同表共写诱导关联（P2-5）：纯稀疏矩阵内注入，不把词法/Git 或事务事实写回原图。
    inject_table_co_write(&mut structural, &mut evidence, &table_writers, &files);

    AffinityData {
        files,
        production,
        loc,
        languages,
        churn_score: vec![0.0; count],
        revision_count: vec![0.0; count],
        structural,
        lexical: vec![BTreeMap::new(); count],
        cochange: vec![BTreeMap::new(); count],
        lexical_terms: vec![BTreeMap::new(); count],
        structural_evidence: evidence,
        cochange_evidence: BTreeMap::new(),
        incoming_production,
        outgoing_production,
    }
}

/// 生产作用域的 `table:*` 写方集合；同名表多次写入按文件去重。
fn production_table_writers<'a>(
    graph: &'a Graph,
    file_ids: &BTreeMap<&str, usize>,
    production: &[bool],
) -> BTreeMap<&'a str, BTreeSet<usize>> {
    let mut writers = BTreeMap::<&str, BTreeSet<usize>>::new();
    for edge in graph.edges() {
        if edge.relation != Relation::WritesTable || edge.scope != EdgeScope::Production {
            continue;
        }
        // 只认规范表节点；非 `table:*` 目标（如文件节点）不是表资源事实。
        let is_table = graph
            .node(&edge.dst)
            .is_some_and(|node| node.kind == NodeKind::DbTable)
            || edge.dst.starts_with("table:");
        if !is_table {
            continue;
        }
        let source = edge
            .file
            .as_deref()
            .or_else(|| graph.node(&edge.src).map(|node| node.file.as_str()));
        let Some(&index) = source.and_then(|source| file_ids.get(source)) else {
            continue;
        };
        if !production[index] {
            continue;
        }
        writers.entry(edge.dst.as_str()).or_default().insert(index);
    }
    writers
}

/// 同一张表的生产写方文件对注入对称共写亲和：写方数 2..=3 才生效，
/// 每张表贡献 `TABLE_CO_WRITE_WEIGHT / (写方数 - 1)`，多张共享表线性叠加且证据去重。
fn inject_table_co_write(
    structural: &mut SparseMatrix,
    evidence: &mut BTreeMap<(usize, usize), Vec<String>>,
    table_writers: &BTreeMap<&str, BTreeSet<usize>>,
    files: &[String],
) {
    let mut pairs = BTreeMap::<(usize, usize), BTreeMap<&str, f64>>::new();
    for (table, writers) in table_writers {
        if writers.len() < 2 || writers.len() > MAX_TABLE_CO_WRITERS {
            continue;
        }
        let share = TABLE_CO_WRITE_WEIGHT / (writers.len() - 1) as f64;
        let members = writers.iter().copied().collect::<Vec<_>>();
        for (offset, left) in members.iter().enumerate() {
            for right in &members[offset + 1..] {
                *pairs
                    .entry((*left, *right))
                    .or_default()
                    .entry(*table)
                    .or_insert(0.0) += share;
            }
        }
    }
    for ((left, right), tables) in pairs {
        let weight = tables.values().sum::<f64>();
        if weight <= 0.0 || left == right {
            continue;
        }
        add_weight(structural, left, right, weight);
        add_weight(structural, right, left, weight);
        let shared = tables.keys().copied().collect::<Vec<_>>().join(", ");
        for (src, dst) in [(left, right), (right, left)] {
            let list = evidence.entry((src, dst)).or_default();
            if list.len() < 3 {
                list.push(format!("writes_table 共写 {shared} → {}", files[dst]));
            }
        }
    }
}

/// 纯 DDL 汇总文件：包含表定义的 `.sql` 路径。
///
/// 只按 SQL 文件类型收敛抑制范围；非 SQL 的 ORM 模型即使只有 Struct、没有函数，也仍是
/// 正常业务代码，不能因为“没有可执行符号”被误判成 DDL。
fn ddl_aggregation_files(graph: &Graph) -> BTreeSet<&str> {
    graph
        .nodes()
        .filter(|node| {
            node.kind == NodeKind::DbTable && node.file.to_ascii_lowercase().ends_with(".sql")
        })
        .map(|node| node.file.as_str())
        .collect()
}

/// 表资源边：写表、读表或直接指向规范表节点。
fn is_table_resource_edge(graph: &Graph, edge: &Edge) -> bool {
    matches!(
        edge.relation,
        Relation::WritesTable | Relation::ReadsTable | Relation::ForeignKey
    ) || graph
        .node(&edge.dst)
        .is_some_and(|node| node.kind == NodeKind::DbTable)
}

/// 关系基础分 × 目标 Dedication × 来源精度。
fn semantic_weight(
    relation: Relation,
    scope: EdgeScope,
    provenance: Provenance,
    dedication: f64,
    heavily_shared_table: bool,
) -> f64 {
    if matches!(
        scope,
        EdgeScope::Test | EdgeScope::BuildDev | EdgeScope::Generated
    ) || relation == Relation::SubscribesEvent
    {
        return 0.0;
    }
    if scope == EdgeScope::TypeOnly {
        return 0.2;
    }
    let precision = match provenance {
        Provenance::ExactCompiler | Provenance::ContractAnchored => 1.0,
        Provenance::StaticNormalized => 0.90,
        Provenance::HeuristicAst => 0.70,
        Provenance::Speculative => 0.0,
    };
    match relation {
        Relation::WritesTable => 3.0,
        Relation::CallsEndpoint | Relation::HandledBy => 2.5,
        Relation::Calls => 1.5 * dedication * precision,
        Relation::Implements | Relation::Inherits | Relation::HasField => {
            1.2 * dedication * precision
        }
        Relation::ReadsTable => {
            if heavily_shared_table {
                0.3
            } else {
                1.0
            }
        }
        Relation::PublishesEvent => 1.0,
        Relation::Imports => 0.6 * dedication * precision,
        Relation::References | Relation::Uses => 0.8 * dedication * precision,
        Relation::ManifestDep => 0.4 * dedication * precision,
        Relation::Contains
        | Relation::Defines
        | Relation::ForeignKey
        | Relation::SubscribesEvent => 0.0,
    }
}

fn add_weight(matrix: &mut SparseMatrix, src: usize, dst: usize, weight: f64) {
    if let Some(row) = matrix.get_mut(src) {
        *row.entry(dst).or_insert(0.0) += weight;
    }
}

/// 把可选共变快照映射到同一文件字典；无快照时所有行保持为空。
pub(crate) fn attach_cochange(snapshot: Option<&CochangeSnapshot>, data: &mut AffinityData) {
    let Some(snapshot) = snapshot else {
        return;
    };
    let file_ids: BTreeMap<&str, usize> = data
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.as_str(), index))
        .collect();
    let snapshot_ids: Vec<Option<usize>> = snapshot
        .files
        .iter()
        .map(|file| file_ids.get(file.as_str()).copied())
        .collect();
    for (snapshot_index, target) in snapshot_ids.iter().enumerate() {
        let Some(target) = target else {
            continue;
        };
        data.revision_count[*target] = snapshot
            .file_revs
            .get(snapshot_index)
            .copied()
            .unwrap_or(0.0) as f64;
        data.churn_score[*target] = snapshot
            .churn_score
            .get(snapshot_index)
            .copied()
            .unwrap_or(0.0) as f64;
    }
    for pair in &snapshot.pairs {
        let (Some(a), Some(b)) = (
            snapshot_ids.get(pair.a as usize).copied().flatten(),
            snapshot_ids.get(pair.b as usize).copied().flatten(),
        ) else {
            continue;
        };
        if a == b || !pair.weight.is_finite() || pair.weight <= 0.0 {
            continue;
        }
        let weight = f64::from(pair.weight);
        add_weight(&mut data.cochange, a, b, weight);
        add_weight(&mut data.cochange, b, a, weight);
        let evidence = format!(
            "{} 次共变 · {} · coupling {:.3}",
            pair.shared_commits, pair.sample_commit, pair.weight
        );
        data.cochange_evidence.insert((a, b), evidence.clone());
        data.cochange_evidence.insert((b, a), evidence);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, Node};

    fn symbol(file: &str, name: &str) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: format!("{file}::{name}"),
            label: name.into(),
            kind: NodeKind::Function,
            file: file.into(),
            line: 1,
            end_line: 2,
            signature: Some(format!("fn {name}()")),
            language: Some("rust".into()),
        }
    }

    fn call(src: &str, dst: &str) -> Edge {
        Edge {
            src: format!("{src}::run"),
            dst: format!("{dst}::run"),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 2,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn writes_table(src: &str, table: &str) -> Edge {
        Edge {
            src: format!("{src}::run"),
            dst: table.to_string(),
            relation: Relation::WritesTable,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 3,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn table_node(table: &str, file: &str) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: table.to_string(),
            label: table.trim_start_matches("table:").to_string(),
            kind: NodeKind::DbTable,
            file: file.into(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("sql".into()),
        }
    }

    fn index_of(data: &AffinityData, path: &str) -> usize {
        data.files
            .iter()
            .position(|file| file == path)
            .unwrap_or(usize::MAX)
    }

    #[test]
    fn same_table_writers_get_symmetric_cowrite_affinity() {
        let mut graph = Graph::new();
        for file in ["db/schema.sql", "order/repo.rs", "billing/repo.rs"] {
            graph.add_node(Node::file_with_meta(file, 20, Some("rust")));
            graph.add_node(symbol(file, "run"));
        }
        graph.add_node(table_node("table:orders", "db/schema.sql"));
        graph.add_edge(writes_table("order/repo.rs", "table:orders"));
        graph.add_edge(writes_table("billing/repo.rs", "table:orders"));

        let data = build_structural_affinity(&graph, 1.0);
        let order = index_of(&data, "order/repo.rs");
        let billing = index_of(&data, "billing/repo.rs");
        let schema = index_of(&data, "db/schema.sql");
        let forward = data.structural[order].get(&billing).copied().unwrap_or(0.0);
        let backward = data.structural[billing].get(&order).copied().unwrap_or(0.0);
        assert!(forward > 0.0, "同表共写应注入亲和");
        assert_eq!(forward, backward, "共写是事务对称关系");
        assert!(forward < 3.0, "共写权重必须低于单条 WritesTable 的 3.0");
        assert!(
            data.structural_evidence
                .get(&(order, billing))
                .is_some_and(|list| list.iter().any(|line| line.contains("table:orders"))),
            "共写必须留下可定位证据"
        );
        // 纯 DDL 汇总文件不承接表资源结构亲和（表与域的绑定交给锚点），
        // 否则任意两个业务的读写都会以 schema.sql 为中转形成跨域桥。
        assert_eq!(data.structural[order].get(&schema), None);
        assert_eq!(data.structural[schema].get(&order), None);
    }

    #[test]
    fn ddl_aggregation_file_does_not_bridge_unrelated_tables() {
        let mut graph = Graph::new();
        for file in ["db/schema.sql", "order/repo.rs", "billing/repo.rs"] {
            graph.add_node(Node::file_with_meta(file, 20, Some("rust")));
            graph.add_node(symbol(file, "run"));
        }
        graph.add_node(table_node("table:orders", "db/schema.sql"));
        graph.add_node(table_node("table:invoices", "db/schema.sql"));
        graph.add_edge(writes_table("order/repo.rs", "table:orders"));
        graph.add_edge(writes_table("billing/repo.rs", "table:invoices"));

        let data = build_structural_affinity(&graph, 1.0);
        let order = index_of(&data, "order/repo.rs");
        let billing = index_of(&data, "billing/repo.rs");
        let schema = index_of(&data, "db/schema.sql");
        // 两张互不相同的业务表共处一个 schema.sql：不得经由 DDL 文件粘连。
        assert_eq!(data.structural[order].get(&billing), None);
        assert_eq!(data.structural[order].get(&schema), None);
        assert_eq!(data.structural[schema].get(&order), None);
    }

    #[test]
    fn repository_to_inline_table_model_keeps_resource_evidence() {
        let mut graph = Graph::new();
        for file in ["order/model.rs", "order/repo.rs"] {
            graph.add_node(Node::file_with_meta(file, 20, Some("rust")));
        }
        graph.add_node(symbol("order/repo.rs", "run"));
        // 非 SQL 的 ORM 模型即使只有类型、没有函数，也不是 DDL 汇总文件。
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "order/model.rs::Order".into(),
            label: "Order".into(),
            kind: NodeKind::Struct,
            file: "order/model.rs".into(),
            line: 1,
            end_line: 4,
            signature: None,
            language: Some("rust".into()),
        });
        graph.add_node(table_node("table:orders", "order/model.rs"));
        graph.add_edge(writes_table("order/repo.rs", "table:orders"));

        let data = build_structural_affinity(&graph, 1.0);
        let repo = index_of(&data, "order/repo.rs");
        let model = index_of(&data, "order/model.rs");
        assert_eq!(
            data.structural[repo].get(&model).copied().unwrap_or(0.0),
            3.0,
            "仓储 → 表模型的结构证据不能被 DDL 抑制误删"
        );
        assert!(
            data.structural_evidence
                .get(&(repo, model))
                .is_some_and(|list| !list.is_empty())
        );
    }

    #[test]
    fn sarf_dedication_suppresses_global_logger() {
        let mut graph = Graph::new();
        let mut files = vec!["utils/logger.rs".to_string()];
        for group in 0..4 {
            for member in 0..4 {
                files.push(format!("domain{group}/file{member}.rs"));
            }
        }
        for file in &files {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
            graph.add_node(symbol(file, "run"));
        }
        for group in 0..4 {
            for member in 0..4 {
                let file = format!("domain{group}/file{member}.rs");
                graph.add_edge(call(&file, "utils/logger.rs"));
                if member > 0 {
                    graph.add_edge(call(&file, &format!("domain{group}/file{}.rs", member - 1)));
                }
            }
        }
        let data = build_structural_affinity(&graph, 1.0);
        let logger = data
            .files
            .iter()
            .position(|file| file == "utils/logger.rs")
            .unwrap_or(usize::MAX);
        let a = data
            .files
            .iter()
            .position(|file| file == "domain0/file1.rs")
            .unwrap_or(usize::MAX);
        let b = data
            .files
            .iter()
            .position(|file| file == "domain0/file0.rs")
            .unwrap_or(usize::MAX);
        let business = data.structural[a].get(&b).copied().unwrap_or(0.0);
        let common = data.structural[a].get(&logger).copied().unwrap_or(0.0);
        assert!(
            business > common * 4.0,
            "business={business}, common={common}"
        );
    }
}
