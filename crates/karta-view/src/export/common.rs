//! 视图快照到中间图的映射与渲染共用工具；只依赖 `export/model.rs` 的模型。
//!
//! 本文件不重算图语义、不做格式分派；确定性映射、ID 分配与标签清洗集中在此，
//! 供 `export/mod.rs` 与 Mermaid/D2/LikeC4 渲染器共用。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::model::{
    Diagram, DiagramEdge, DiagramMode, DiagramNode, ExportFormat, ExportView, NodeShape,
    SequenceMessage,
};
use crate::arch::{
    ArchNodeKind, ArchitectureView, DsmView, TreemapNode, TreemapNodeKind, TreemapView,
};
use crate::boundaries::{
    ContractSide, ContractsView, DataModelView, DataPartySide, EventSide, EventsView,
};
use crate::domain::{ContractHealth, DomainEdgeKind, DomainModelView, EventChannelHealth};
use crate::flow::ButterflyView;
use crate::governance::{ReflexionState, ReflexionView};
use karta_analysis::flow::EntryFlowView;
use karta_analysis::query::{ContextSide, PathSubgraph};
use karta_model::graph::NodeKind;

// ---------- 视图 → 中间图 ----------

pub(crate) fn from_architecture(view: &ArchitectureView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "分层架构");
    let parent_of: BTreeMap<&str, Option<&str>> = view
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node.parent.as_deref()))
        .collect();
    // 只有「真正有子节点」的模块才用 subgraph 表达;否则模块自己就是一个节点,
    // 这样未展开时分组之间的边不会因为容器没内容而整条消失。
    let mut expanded: BTreeMap<&str, bool> = BTreeMap::new();
    for node in &view.nodes {
        if node.kind == ArchNodeKind::Group {
            expanded.entry(node.id.as_str()).or_insert(false);
        }
    }
    for node in &view.nodes {
        if node.kind == ArchNodeKind::Group {
            continue;
        }
        let mut current = node.parent.as_deref();
        while let Some(id) = current {
            if let Some(flag) = expanded.get_mut(id) {
                *flag = true;
                break;
            }
            current = parent_of.get(id).copied().flatten();
        }
    }
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for node in &view.nodes {
        if node.kind == ArchNodeKind::Group && expanded.get(node.id.as_str()) == Some(&true) {
            groups.insert(node.id.as_str(), diagram.group(node.label.clone()));
        }
    }
    for node in &view.nodes {
        let mut group = None;
        let mut current = node.parent.as_deref();
        while let Some(id) = current {
            if let Some(index) = groups.get(id) {
                group = Some(*index);
                break;
            }
            current = parent_of.get(id).copied().flatten();
        }
        // 有子节点的模块已经由 subgraph 承担;其余模块（含未展开的顶层分组）落成节点。
        if node.kind == ArchNodeKind::Group && expanded.get(node.id.as_str()) == Some(&true) {
            continue;
        }
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group,
            shape: match node.kind {
                ArchNodeKind::Group => NodeShape::Service,
                ArchNodeKind::Directory => NodeShape::Box,
                ArchNodeKind::File => NodeShape::Box,
            },
            members: Vec::new(),
            attributes: Vec::new(),
            warning: node.has_cycle,
        });
    }
    for node in &view.isolated_groups {
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: format!("{} · 孤立", node.label),
            group: None,
            shape: NodeShape::Service,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    for edge in &view.edges {
        if edge.is_transitive_redundant {
            continue;
        }
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: format!("×{}", edge.raw_ref_count),
            dashed: edge.is_feedback_cycle,
            warning: edge.is_feedback_cycle,
        });
    }
    if diagram.nodes.is_empty() {
        diagram
            .hints
            .push("架构视图为空:放宽展开容器或过滤条件。".to_string());
    }
    diagram
}

pub(crate) fn from_flow(view: &EntryFlowView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Sequence, "执行流");
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for lane in &view.lanes {
        groups.insert(lane.id.as_str(), diagram.group(lane.label.clone()));
    }
    for node in &view.nodes {
        let group = groups.get(node.lane_id.as_str()).copied();
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group,
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: node.is_utility,
        });
    }
    for step in &view.steps {
        diagram.messages.push(SequenceMessage {
            from: step.src.clone(),
            to: step.dst.clone(),
            label: format!(
                "{} {}",
                step.call_order,
                if step.cross_lane {
                    "跨泳道"
                } else {
                    "调用"
                }
            ),
        });
    }
    if diagram.nodes.is_empty() {
        diagram
            .hints
            .push("执行流为空:给一个入口符号,或先确认索引里有 main/handler。".to_string());
    }
    diagram
}

pub(crate) fn from_domain(view: &DomainModelView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Class, "领域模型");
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for container in &view.containers {
        groups.insert(
            container.id.as_str(),
            diagram.group(container.label.clone()),
        );
    }
    for node in &view.nodes {
        let mut members = node.sample_methods.clone();
        if let Some(signature) = &node.signature {
            members.insert(0, signature.clone());
        }
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: format!("{} ({:?})", node.label, node.role),
            group: groups.get(node.container_id.as_str()).copied(),
            shape: NodeShape::Box,
            members,
            attributes: Vec::new(),
            warning: node.kind == NodeKind::Trait && node.impl_count == 0,
        });
    }
    for node in &view.isolated_types {
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: format!("{} (孤立)", node.label),
            group: None,
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: true,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: format!("{} ×{}", domain_edge_label(edge.kind), edge.count),
            dashed: matches!(edge.kind, DomainEdgeKind::References),
            warning: false,
        });
    }
    if diagram.nodes.is_empty() {
        diagram
            .hints
            .push("领域模型为空:放宽 scope 或关闭脚手架隐藏。".to_string());
    }
    diagram
}

fn domain_edge_label(kind: DomainEdgeKind) -> &'static str {
    match kind {
        DomainEdgeKind::HasField => "字段",
        DomainEdgeKind::Implements => "实现",
        DomainEdgeKind::Inherits => "继承",
        DomainEdgeKind::References | DomainEdgeKind::Calls => "引用",
    }
}

fn butterfly_raw_id(side: ContextSide, id: &str) -> String {
    let side = match side {
        ContextSide::Inbound => "inbound",
        ContextSide::Focus => "focus",
        ContextSide::Outbound => "outbound",
    };
    format!("{side}:{id}")
}

pub(crate) fn from_butterfly(view: &ButterflyView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "蝴蝶流");
    let inbound = diagram.group("上游");
    let focus = diagram.group("焦点");
    let outbound = diagram.group("下游");
    for node in &view.nodes {
        let group = match node.side {
            ContextSide::Inbound => inbound,
            ContextSide::Focus => focus,
            ContextSide::Outbound => outbound,
        };
        diagram.node(DiagramNode {
            raw_id: butterfly_raw_id(node.side, &node.id),
            label: node.label.clone(),
            group: Some(group),
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: butterfly_raw_id(edge.src_side, &edge.src),
            dst: butterfly_raw_id(edge.dst_side, &edge.dst),
            label: edge.relation.as_str().to_string(),
            dashed: false,
            warning: false,
        });
    }
    if view.target.is_none() {
        diagram
            .hints
            .push("没有焦点:先选中一个符号再导出蝴蝶流。".to_string());
    }
    diagram
}

pub(crate) fn from_path(view: &PathSubgraph) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "路径追踪");
    diagram.group("路径");
    for node in &view.nodes {
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group: Some(0),
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    for path in &view.paths {
        for pair in path.windows(2) {
            if let [src, dst] = pair {
                diagram.edge(DiagramEdge {
                    src: src.clone(),
                    dst: dst.clone(),
                    label: String::new(),
                    dashed: false,
                    warning: false,
                });
            }
        }
    }
    if !view.reachable {
        diagram
            .hints
            .push("两点之间不可达:图里只有端点与已探索的边。".to_string());
    }
    diagram
}

pub(crate) fn from_dsm(view: &DsmView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "依赖结构矩阵");
    diagram.group("模块");
    for item in &view.items {
        diagram.node(DiagramNode {
            raw_id: item.id.clone(),
            label: item.label.clone(),
            group: Some(0),
            shape: NodeShape::Service,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: item.is_cycle,
        });
    }
    for cell in &view.cells {
        let (Some(src), Some(dst)) = (view.items.get(cell.row), view.items.get(cell.column)) else {
            continue;
        };
        diagram.edge(DiagramEdge {
            src: src.id.clone(),
            dst: dst.id.clone(),
            label: format!("×{}", cell.count),
            dashed: cell.in_upper_triangle,
            warning: cell.is_cycle,
        });
    }
    diagram
}

pub(crate) fn from_treemap(view: &TreemapView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "文件体积");
    for root in &view.roots {
        let group = diagram.group(root.label.clone());
        append_treemap(&mut diagram, root, group, "");
    }
    diagram.hints.push(format!(
        "{} 个文件 · {} 行;文件在分组内按路径深度展开。",
        view.total_files, view.total_loc
    ));
    diagram
}

fn append_treemap(diagram: &mut Diagram, node: &TreemapNode, group: usize, prefix: &str) {
    if node.kind == TreemapNodeKind::File || node.children.is_empty() {
        if node.kind == TreemapNodeKind::File {
            diagram.node(DiagramNode {
                raw_id: node.id.clone(),
                label: if prefix.is_empty() {
                    node.label.clone()
                } else {
                    format!("{prefix}/{}", node.label)
                },
                group: Some(group),
                shape: NodeShape::Box,
                members: Vec::new(),
                attributes: vec![format!("LOC {}", node.loc)],
                warning: node.cross_coupling > 0,
            });
        }
        return;
    }
    let next = if prefix.is_empty() {
        node.label.clone()
    } else {
        format!("{prefix}/{}", node.label)
    };
    for child in &node.children {
        append_treemap(diagram, child, group, &next);
    }
}

pub(crate) fn from_contracts(view: &ContractsView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "接口契约");
    let client = diagram.group("客户端模块");
    let bus = diagram.group("契约端点");
    let server = diagram.group("服务端模块");
    // 同一个符号可能既是某个端点的调用方、又是另一个端点的处理方:节点 ID 必须带侧别,
    // 否则两边 subgraph 声明同一个节点,渲染器只认最后一次归属、连线端点也无法区分。
    let mut client_ids: BTreeSet<&str> = BTreeSet::new();
    let mut server_ids: BTreeSet<&str> = BTreeSet::new();
    for party in &view.parties {
        let (group, prefix) = match party.side {
            ContractSide::Client => {
                client_ids.insert(party.id.as_str());
                (client, "client")
            }
            ContractSide::Server => {
                server_ids.insert(party.id.as_str());
                (server, "server")
            }
        };
        diagram.node(DiagramNode {
            raw_id: sided_id(prefix, &party.id),
            label: party.label.clone(),
            group: Some(group),
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", party.file, party.line)],
            warning: false,
        });
    }
    for endpoint in &view.endpoints {
        diagram.node(DiagramNode {
            raw_id: endpoint.id.clone(),
            label: endpoint.label.clone(),
            group: Some(bus),
            shape: NodeShape::Api,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", endpoint.file, endpoint.line)],
            warning: endpoint.health != ContractHealth::Connected,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: sided_endpoint(
                &[(&client_ids, "client"), (&server_ids, "server")],
                &edge.src,
                "client",
            ),
            dst: sided_endpoint(
                &[(&client_ids, "client"), (&server_ids, "server")],
                &edge.dst,
                "server",
            ),
            label: edge.relation.as_str().to_string(),
            dashed: edge.confidence == karta_model::graph::Confidence::Inferred,
            warning: false,
        });
    }
    if view.endpoints.is_empty() {
        diagram
            .hints
            .push("没有端点:确认索引含路由/MCP 注册/.proto/OpenAPI。".to_string());
    }
    diagram
}

pub(crate) fn from_data_model(view: &DataModelView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Er, "数据模型");
    for table in &view.tables {
        let attributes = table
            .columns_summary
            .as_deref()
            .map(|columns| {
                columns
                    .split(',')
                    .map(str::trim)
                    .filter(|column| !column.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        diagram.node(DiagramNode {
            raw_id: table.id.clone(),
            label: table.label.clone(),
            group: None,
            shape: NodeShape::Database,
            members: Vec::new(),
            attributes,
            warning: table.is_shared_write || table.is_implicit,
        });
    }
    // 读写方是 `reads_table`/`writes_table` 的一端:不加入节点,`enforce_budget` 会把
    // 这些边整段丢掉(所有权模式最后只剩几张没有任何连线的表)。
    let mut reader_ids: BTreeSet<&str> = BTreeSet::new();
    let mut writer_ids: BTreeSet<&str> = BTreeSet::new();
    for party in &view.parties {
        let prefix = match party.side {
            DataPartySide::Reader => {
                reader_ids.insert(party.id.as_str());
                "reader"
            }
            DataPartySide::Writer => {
                writer_ids.insert(party.id.as_str());
                "writer"
            }
        };
        diagram.node(DiagramNode {
            raw_id: sided_id(prefix, &party.id),
            label: party.label.clone(),
            group: None,
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", party.file, party.line)],
            warning: false,
        });
    }
    for edge in &view.edges {
        // 读写边的起点是读写方;外键边的两端都是表,保持裸 ID。
        let src = match edge.relation {
            crate::DataModelRelation::ReadsTable => {
                sided_endpoint(&[(&reader_ids, "reader")], &edge.src, "reader")
            }
            crate::DataModelRelation::WritesTable => {
                sided_endpoint(&[(&writer_ids, "writer")], &edge.src, "writer")
            }
            _ => edge.src.clone(),
        };
        diagram.edge(DiagramEdge {
            src,
            dst: edge.dst.clone(),
            label: edge.relation.as_str().to_string(),
            dashed: !matches!(
                edge.relation,
                crate::DataModelRelation::ForeignKey | crate::DataModelRelation::SqlJoin
            ),
            warning: false,
        });
    }
    if view.tables.is_empty() {
        diagram
            .hints
            .push("没有数据表:确认索引含 DDL/ORM Schema 或源码读写。".to_string());
    }
    diagram
}

pub(crate) fn from_reflexion(view: &ReflexionView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "逻辑反射");
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for module in &view.modules {
        groups.insert(module.id.as_str(), diagram.group(module.label.clone()));
    }
    for module in &view.modules {
        diagram.node(DiagramNode {
            raw_id: module.id.clone(),
            label: format!("{} · {} 文件", module.label, module.file_count),
            group: groups.get(module.id.as_str()).copied(),
            shape: NodeShape::Service,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    if !view.unmapped_files.is_empty() {
        let unmapped = diagram.group("未归档");
        diagram.node(DiagramNode {
            raw_id: "unmapped".to_string(),
            label: format!("未归档 · {} 文件", view.unmapped_files.len()),
            group: Some(unmapped),
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: true,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: if edge.state == ReflexionState::Divergent {
                format!("违规 ×{}", edge.ref_count)
            } else {
                format!("一致 ×{}", edge.ref_count)
            },
            dashed: false,
            warning: edge.state == ReflexionState::Divergent,
        });
    }
    for rule in &view.absent_rules {
        diagram.edge(DiagramEdge {
            src: rule.from.clone(),
            dst: rule.to.clone(),
            label: "缺失规则".to_string(),
            dashed: true,
            warning: false,
        });
    }
    diagram
}

pub(crate) fn from_events(view: &EventsView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "异步事件流");
    let publisher = diagram.group("发布方模块");
    let bus = diagram.group("事件通道");
    let consumer = diagram.group("消费方模块");
    // 同一个函数可能既发布又订阅:节点 ID 带侧别,避免同号节点被两个 subgraph 抢归属。
    let mut publisher_ids: BTreeSet<&str> = BTreeSet::new();
    let mut consumer_ids: BTreeSet<&str> = BTreeSet::new();
    for party in &view.parties {
        let (group, prefix) = match party.side {
            EventSide::Publisher => {
                publisher_ids.insert(party.id.as_str());
                (publisher, "publisher")
            }
            EventSide::Consumer => {
                consumer_ids.insert(party.id.as_str());
                (consumer, "consumer")
            }
        };
        diagram.node(DiagramNode {
            raw_id: sided_id(prefix, &party.id),
            label: party.label.clone(),
            group: Some(group),
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", party.file, party.line)],
            warning: false,
        });
    }
    for channel in &view.channels {
        diagram.node(DiagramNode {
            raw_id: channel.id.clone(),
            label: format!("{} · {}", channel.broker.as_str(), channel.topic),
            group: Some(bus),
            shape: NodeShape::Event,
            members: Vec::new(),
            attributes: vec![format!(
                "{} 发布 / {} 消费",
                channel.publisher_count, channel.consumer_count
            )],
            warning: channel.health != EventChannelHealth::Connected,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: sided_endpoint(
                &[(&publisher_ids, "publisher"), (&consumer_ids, "consumer")],
                &edge.src,
                "publisher",
            ),
            dst: sided_endpoint(
                &[(&publisher_ids, "publisher"), (&consumer_ids, "consumer")],
                &edge.dst,
                "consumer",
            ),
            label: match edge.relation {
                karta_model::graph::Relation::PublishesEvent => "发布".to_string(),
                _ => "订阅".to_string(),
            },
            dashed: edge.relation == karta_model::graph::Relation::SubscribesEvent,
            warning: false,
        });
    }
    if view.channels.is_empty() {
        diagram
            .hints
            .push("没有事件通道:确认索引含 AsyncAPI 或消息客户端调用。".to_string());
    }
    diagram
}

// ---------- 渲染共用工具 ----------

/// 参与方节点 ID:带侧别前缀。同一符号可能同时是调用方与处理方、发布方与消费方、
/// 读者与写者,裸 ID 会让两栏抢同一个节点。
fn sided_id(prefix: &str, id: &str) -> String {
    format!("{prefix}:{id}")
}

/// 边端点:命中参与方就换成带侧别的 ID(优先 `preferred` 那一侧),
/// 端点/表/通道这类非参与方节点保持裸 ID。
fn sided_endpoint(sides: &[(&BTreeSet<&str>, &str)], id: &str, preferred: &str) -> String {
    let mut fallback: Option<&str> = None;
    for (ids, prefix) in sides {
        if !ids.contains(id) {
            continue;
        }
        if *prefix == preferred {
            return sided_id(prefix, id);
        }
        fallback.get_or_insert(prefix);
    }
    match fallback {
        Some(prefix) => sided_id(prefix, id),
        None => id.to_string(),
    }
}

/// 确定性 ID 分配器:按第一次出现顺序给 `n0`、`n1`…。
pub(crate) struct IdMap<'a> {
    ids: BTreeMap<&'a str, String>,
}

impl<'a> IdMap<'a> {
    pub(crate) fn new(diagram: &'a Diagram) -> Self {
        let mut ids = BTreeMap::new();
        let mut next = 0usize;
        for node in &diagram.nodes {
            ids.entry(node.raw_id.as_str()).or_insert_with(|| {
                let id = format!("n{next}");
                next += 1;
                id
            });
        }
        for message in &diagram.messages {
            for id in [message.from.as_str(), message.to.as_str()] {
                ids.entry(id).or_insert_with(|| {
                    let id = format!("n{next}");
                    next += 1;
                    id
                });
            }
        }
        Self { ids }
    }

    /// 原始 ID → DSL 安全 ID;没出现过的返回 `None`(调用方丢边)。
    pub(crate) fn get(&self, raw: &str) -> Option<&str> {
        self.ids.get(raw).map(String::as_str)
    }
}

/// 清洗标签:去掉会破坏 DSL 的结构字符,压缩空白,限制长度。
pub(crate) fn clean_label(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let mapped = match ch {
            '"' => '\'',
            '\\' => '/',
            '\n' | '\r' | '\t' => ' ',
            '<' => '‹',
            '>' => '›',
            '{' => '(',
            '}' => ')',
            ';' => ',',
            '#' => '♯',
            '|' => '¦',
            _ => ch,
        };
        cleaned.push(mapped);
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 80;
    if collapsed.chars().count() > MAX {
        let mut truncated: String = collapsed.chars().take(MAX - 1).collect();
        truncated.push('…');
        truncated
    } else {
        collapsed
    }
}

/// 文件头注释:格式、视图、标题与截断说明;三种 DSL 共用同一套字段,但注释前缀必须各用各的
/// (Mermaid `%%`、D2 `#`、LikeC4 `//`)。
pub(crate) fn header(diagram: &Diagram, view: ExportView, format: ExportFormat) -> String {
    let mut out = String::new();
    let prefix = format.comment_prefix();
    let _ = writeln!(
        out,
        "{prefix} karta export · view={} format={} title={}",
        view.as_str(),
        format.as_str(),
        clean_label(&diagram.title)
    );
    if diagram.truncated {
        let _ = writeln!(
            out,
            "{prefix} TRUNCATED: showing {} / {} nodes, {} / {} edges",
            diagram.nodes.len(),
            diagram.total_nodes,
            diagram.edges.len().max(diagram.messages.len()),
            diagram.total_edges,
        );
    }
    for hint in &diagram.hints {
        let _ = writeln!(out, "{prefix} note: {}", clean_label(hint));
    }
    out
}
