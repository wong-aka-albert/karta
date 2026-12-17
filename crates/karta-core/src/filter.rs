//! 跨模块共用的降噪与边过滤器。
//!
//! [`FilterOptions`] 只依赖图模型中的节点、边、关系与来源精度，不依赖具体视图或
//! 磁盘设施；视图层、执行流引擎与 ICFG 摘要降级共用同一份确定性过滤口径。

use serde::{Deserialize, Serialize};

use crate::graph::{Confidence, Edge, EdgeScope, Node, Provenance, Relation};

/// 视图共用的降噪与边过滤器。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterOptions {
    /// 隐藏由路径启发式识别出的测试文件与符号。
    pub hide_tests: bool,
    /// 只保留 AST 直接抽取的边，丢弃 `INFERRED`。
    pub extracted_only: bool,
    /// 允许的依赖关系；空数组表示全部非归属关系。
    pub relations: Vec<Relation>,
    /// 是否纳入只在类型检查期存在的边。
    pub include_type_only: bool,
    /// 是否纳入构建脚本与开发依赖。
    pub include_build_dev: bool,
    /// 可选的最低来源精度；`None` 保留全部精度用于审计。
    pub min_provenance: Option<Provenance>,
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self {
            hide_tests: true,
            extracted_only: false,
            include_type_only: false,
            include_build_dev: false,
            min_provenance: None,
            relations: vec![
                Relation::Calls,
                Relation::References,
                Relation::HasField,
                Relation::Imports,
                Relation::ManifestDep,
                Relation::Implements,
                Relation::Inherits,
                Relation::Uses,
                // 跨边界关系默认参与视图:契约图与表读写图都靠这几条边聚合，
                // 少了它们架构视图无法经由端点/表把文件连通。
                Relation::CallsEndpoint,
                Relation::HandledBy,
                Relation::ReadsTable,
                Relation::WritesTable,
                Relation::ForeignKey,
                // 异步事件:生产者 → 事件通道 → 消费者,缺任一条链路就断。
                Relation::PublishesEvent,
                Relation::SubscribesEvent,
            ],
        }
    }
}

impl FilterOptions {
    pub(crate) fn allows_node(&self, node: &Node) -> bool {
        !self.hide_tests || !node.is_test_heuristic()
    }

    pub(crate) fn allows_edge(&self, edge: &Edge) -> bool {
        !matches!(edge.relation, Relation::Contains | Relation::Defines)
            && (!self.hide_tests || edge.scope != EdgeScope::Test)
            && (edge.scope != EdgeScope::TypeOnly || self.include_type_only)
            && (edge.scope != EdgeScope::BuildDev || self.include_build_dev)
            && self
                .min_provenance
                .is_none_or(|minimum| edge.provenance.cap_score() >= minimum.cap_score())
            && (!self.extracted_only || edge.confidence == Confidence::Extracted)
            && (self.relations.is_empty() || self.relations.contains(&edge.relation))
    }
}
