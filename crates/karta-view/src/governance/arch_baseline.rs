//! 架构违规基线(`shrink-only` 棘轮)。
//!
//! 本文件包含:
//! - [`ARCH_BASELINE_SCHEMA`]/[`ARCH_BASELINE_FILE`] —基线文件版本与默认路径;
//! - [`BaselineEntry`]/[`ArchBaseline`] —按 `(from, to)` 归档的违规额度;
//! - [`BaselineDiff`] —新增违规 / 存量违规 / 过期条目;
//! - [`ArchBaseline::from_reflexion`] —按当前反射视图冻结基线;
//! - [`ArchBaseline::shrink`] —只减不增收敛(绝不把新违规吸收进基线);
//! - [`compare_baseline`] —把当前违规切成"必须拦截"和"存量债务";
//! - `fs` 特性下的 [`load_arch_baseline`]/[`save_arch_baseline_atomic`](原子写)。
//!
//! 语义口径:老仓库第一天就能启用——把当前违规冻结成额度,之后只允许变少。
//! 引用数增长或出现未登记的新违规边一律算 `new_violations`,必须拦截。

#[cfg(feature = "fs")]
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::domain::shared::arch_spec::{ReflexionEdge, ReflexionState, ReflexionView};
#[cfg(feature = "fs")]
use karta_model::error::{KartaError, Result};

/// 基线文件 schema 版本(高于当前值拒绝加载)。
pub const ARCH_BASELINE_SCHEMA: u32 = 1;
/// 默认基线文件路径(工作区相对)。
pub const ARCH_BASELINE_FILE: &str = ".karta/arch-baseline.json";

/// 一条违规额度。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineEntry {
    /// 起点模块 ID。
    pub from: String,
    /// 终点模块 ID。
    pub to: String,
    /// 已豁免的关系名集合(升序去重)。
    pub relations: Vec<String>,
    /// 该跨模块违规边允许的最大引用数上限(只减不增)。
    pub max_refs: usize,
}

/// 一份架构违规基线。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchBaseline {
    /// schema 版本。
    pub schema: u32,
    /// 违规额度(按 `(from, to)` 升序)。
    pub entries: Vec<BaselineEntry>,
}

/// 当前违规与基线的差异。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BaselineDiff {
    /// 新增或超出基线引用上限的违规边(必须拦截)。
    pub new_violations: Vec<ReflexionEdge>,
    /// 仍在基线额度内的存量债务。
    pub existing_violations: Vec<ReflexionEdge>,
    /// 代码里已不存在或已合规的过期基线条目(应清理)。
    pub stale_entries: Vec<BaselineEntry>,
}

impl ArchBaseline {
    /// 按当前反射视图冻结一份基线(所有 `Divergent` 边)。
    pub fn from_reflexion(view: &ReflexionView) -> Self {
        let mut entries: Vec<BaselineEntry> = view
            .edges
            .iter()
            .filter(|edge| edge.state == ReflexionState::Divergent)
            .map(|edge| BaselineEntry {
                from: edge.src.clone(),
                to: edge.dst.clone(),
                relations: edge.relation_counts.keys().cloned().collect(),
                max_refs: edge.ref_count,
            })
            .collect();
        entries.sort_by(|left, right| {
            left.from
                .cmp(&right.from)
                .then_with(|| left.to.cmp(&right.to))
        });
        Self {
            schema: ARCH_BASELINE_SCHEMA,
            entries,
        }
    }

    /// 只减不增收敛:额度取新旧最小值,关系取交集,清偿完的条目直接删除。
    ///
    /// 不在 `previous` 里的新违规**绝不**被吸收——那等于把新债当存量放行。
    pub fn shrink(current: &ReflexionView, previous: &ArchBaseline) -> Self {
        let mut entries = Vec::new();
        for previous_entry in &previous.entries {
            let Some(edge) = current.edges.iter().find(|edge| {
                edge.state == ReflexionState::Divergent
                    && edge.src == previous_entry.from
                    && edge.dst == previous_entry.to
            }) else {
                // 债务已清偿:条目删除,不留空壳。
                continue;
            };
            // 手改过的基线可能乱序或有重复:收敛后仍要保持升序去重。
            let relations: Vec<String> = previous_entry
                .relations
                .iter()
                .filter(|relation| edge.relation_counts.contains_key(relation.as_str()))
                .cloned()
                .collect::<std::collections::BTreeSet<String>>()
                .into_iter()
                .collect();
            if relations.is_empty() {
                // 关系全变了:旧额度不再适用,按新违规处理而不是静默继承。
                continue;
            }
            entries.push(BaselineEntry {
                from: previous_entry.from.clone(),
                to: previous_entry.to.clone(),
                relations,
                max_refs: previous_entry.max_refs.min(edge.ref_count),
            });
        }
        entries.sort_by(|left, right| {
            left.from
                .cmp(&right.from)
                .then_with(|| left.to.cmp(&right.to))
        });
        Self {
            schema: ARCH_BASELINE_SCHEMA,
            entries,
        }
    }
}

/// 把当前违规按基线切成"必须拦截"与"存量债务",并列出可清理的过期条目。
pub fn compare_baseline(view: &ReflexionView, baseline: &ArchBaseline) -> BaselineDiff {
    let mut diff = BaselineDiff::default();
    for edge in view
        .edges
        .iter()
        .filter(|edge| edge.state == ReflexionState::Divergent)
    {
        let covered = baseline.entries.iter().any(|entry| {
            entry.from == edge.src
                && entry.to == edge.dst
                && edge
                    .relation_counts
                    .keys()
                    .all(|relation| entry.relations.contains(relation))
                && edge.ref_count <= entry.max_refs
        });
        if covered {
            diff.existing_violations.push(edge.clone());
        } else {
            diff.new_violations.push(edge.clone());
        }
    }
    for entry in &baseline.entries {
        let still_violating = view.edges.iter().any(|edge| {
            edge.state == ReflexionState::Divergent
                && edge.src == entry.from
                && edge.dst == entry.to
        });
        if !still_violating {
            diff.stale_entries.push(entry.clone());
        }
    }
    diff
}

/// 读取基线文件;schema 版本高于当前支持值时拒绝加载(不静默读错字段)。
#[cfg(feature = "fs")]
pub fn load_arch_baseline(path: &Path) -> Result<ArchBaseline> {
    let text = std::fs::read_to_string(path)?;
    let baseline: ArchBaseline = serde_json::from_str(&text)?;
    if baseline.schema > ARCH_BASELINE_SCHEMA {
        return Err(KartaError::InvalidGraph(format!(
            "不支持的 arch-baseline schema 版本 {};当前最高支持 {}",
            baseline.schema, ARCH_BASELINE_SCHEMA
        )));
    }
    Ok(baseline)
}

/// 原子写基线:先写同目录 `.tmp` 再 `rename`,绝不留下半截 JSON。
#[cfg(feature = "fs")]
pub fn save_arch_baseline_atomic(path: &Path, baseline: &ArchBaseline) -> Result<()> {
    karta_model::io_util::write_json_atomic(path, baseline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::arch_spec::{
        ARCH_SPEC_VERSION, ArchMode, ArchModule, ArchSpec, ReflexionEdge, ReflexionOptions,
        reflexion_view,
    };
    use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};

    /// 两个模块 + 跨模块调用边:`web → core`,`core → web` 由参数控制。
    fn graph(core_to_web: bool) -> Graph {
        let mut graph = Graph::new();
        for file in ["web/src/app.ts", "core/src/lib.rs"] {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
        }
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "web/src/app.ts::caller".into(),
            label: "caller".into(),
            kind: NodeKind::Function,
            file: "web/src/app.ts".into(),
            line: 2,
            end_line: 3,
            signature: Some("fn caller()".into()),
            language: Some("rust".into()),
        });
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "core/src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "core/src/lib.rs".into(),
            line: 2,
            end_line: 3,
            signature: Some("fn run()".into()),
            language: Some("rust".into()),
        });
        for line in 1..=2 {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "web/src/app.ts::caller".into(),
                dst: "core/src/lib.rs::run".into(),
                relation: Relation::Calls,
                confidence: Confidence::Extracted,
                file: Some("web/src/app.ts".into()),
                line,
            });
        }
        if core_to_web {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "core/src/lib.rs::run".into(),
                dst: "web/src/app.ts::caller".into(),
                relation: Relation::Calls,
                confidence: Confidence::Extracted,
                file: Some("core/src/lib.rs".into()),
                line: 9,
            });
        }
        graph
    }

    fn spec() -> ArchSpec {
        ArchSpec {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            discovery: Default::default(),
            domains: vec![
                ArchModule {
                    id: "web".into(),
                    include_globs: vec!["web/**".into()],
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "core".into(),
                    include_globs: vec!["core/**".into()],
                    ..ArchModule::default()
                },
            ],
            allow: Vec::new(),
            forbid: Vec::new(),
        }
    }

    /// 单条违规边的视图(引用数由 `refs` 决定)。
    fn view_with_refs(graph: &Graph, refs: usize) -> ReflexionView {
        let mut view = reflexion_view(graph, &spec(), &ReflexionOptions::default());
        for edge in view.edges.iter_mut() {
            if edge.src == "web" && edge.dst == "core" {
                edge.ref_count = refs;
            }
        }
        view
    }

    #[test]
    fn baseline_ratchet_blocks_new_or_grown_violations_and_flags_stale() {
        let plain = graph(false);
        let view = view_with_refs(&plain, 2);
        let baseline = ArchBaseline::from_reflexion(&view);
        assert_eq!(baseline.schema, ARCH_BASELINE_SCHEMA);
        assert_eq!(baseline.entries.len(), 1);
        assert_eq!(baseline.entries[0].from, "web");
        assert_eq!(baseline.entries[0].max_refs, 2);

        // 存量额度:放行。
        let diff = compare_baseline(&view, &baseline);
        assert_eq!(diff.existing_violations.len(), 1);
        assert!(diff.new_violations.is_empty());
        assert!(diff.stale_entries.is_empty());

        // 引用数增长到 max_refs + 1:拦截。
        let grown = view_with_refs(&plain, 3);
        let diff = compare_baseline(&grown, &baseline);
        assert_eq!(diff.new_violations.len(), 1);
        assert!(diff.existing_violations.is_empty());

        // 未登记的新违规边:同样拦截,且不会被 shrink 吸收。
        let cyc = graph(true);
        let cyc_view = reflexion_view(&cyc, &spec(), &ReflexionOptions::default());
        let diff = compare_baseline(&cyc_view, &baseline);
        assert!(
            diff.new_violations.iter().any(|edge| edge.src == "core"),
            "新增反向违规必须算新增: {diff:?}"
        );
        let shrunk = ArchBaseline::shrink(&cyc_view, &baseline);
        assert!(
            shrunk.entries.iter().all(|entry| entry.from == "web"),
            "shrink 绝不吸收新违规: {shrunk:?}"
        );
        // 收敛只降上限。
        assert_eq!(shrunk.entries[0].max_refs, 2);

        // 债务清偿:条目删除,并作为 stale 提示清理。
        let clean = reflexion_view(&graph(false), &spec(), &ReflexionOptions::default());
        let empty_view = ReflexionView {
            edges: Vec::new(),
            ..clean
        };
        let shrunk = ArchBaseline::shrink(&empty_view, &baseline);
        assert!(shrunk.entries.is_empty(), "清偿后应删除条目");
        let diff = compare_baseline(&empty_view, &baseline);
        assert_eq!(diff.stale_entries.len(), 1);
    }

    #[test]
    fn baseline_rejects_future_schema() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("arch-baseline.json");
        let baseline = ArchBaseline {
            schema: ARCH_BASELINE_SCHEMA + 1,
            entries: vec![BaselineEntry {
                from: "a".into(),
                to: "b".into(),
                relations: vec!["calls".into()],
                max_refs: 1,
            }],
        };
        std::fs::write(&path, serde_json::to_string(&baseline).expect("序列化")).expect("写入");
        let error = load_arch_baseline(&path).expect_err("更高 schema 要拒绝");
        assert!(
            error.to_string().contains("schema 版本"),
            "错误应说明 schema: {error}"
        );

        // 当前版本可往返,且是原子写。
        save_arch_baseline_atomic(&path, &baseline).expect("原子写");
        let mut current = baseline.clone();
        current.schema = ARCH_BASELINE_SCHEMA;
        save_arch_baseline_atomic(&path, &current).expect("原子写");
        let loaded = load_arch_baseline(&path).expect("读回");
        assert_eq!(loaded, current);
        let leftovers: Vec<String> = std::fs::read_dir(dir.path())
            .expect("读目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            leftovers,
            vec!["arch-baseline.json".to_string()],
            "临时文件应已 rename 掉"
        );
    }

    /// 编译期守住:`BaselineDiff` 的违规项就是 `ReflexionEdge`。
    #[allow(dead_code)]
    fn diff_items_are_reflexion_edges(diff: &BaselineDiff) -> Vec<&ReflexionEdge> {
        diff.new_violations
            .iter()
            .chain(diff.existing_violations.iter())
            .collect()
    }
}
