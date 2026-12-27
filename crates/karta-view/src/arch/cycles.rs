//! 双层 Tarjan SCC 归因、Demetrescu–Finocchi 极小反馈弧集与 Lakos/Martin 耦合度量。
//!
//! 本文件包含:
//! - [`ContainerGraph`] — 稳定容器聚合图(容器按字典序编号,`BTreeMap` 邻接);
//! - [`SccAttribution`]/[`CycleCause`] — 容器级 SCC 的**双层**归因:
//!   `ContainerTangle`(容器划分错位,只需挪动少数边界文件)vs
//!   `TrueFileCycle`(真实文件环,需要接口反转拆环);
//! - [`WeightedEdge`]/[`MfasBreakEdge`]/[`minimum_feedback_arc_set`] — 加权有向图的
//!   Demetrescu–Finocchi 局部比率 MFAS(Phase 1 最短环扣减 + Phase 2 降序回填极小化);
//! - [`CouplingMetrics`]/[`ComponentCoupling`]/[`coupling_metrics`]/[`instability`] —
//!   全图 Lakos `CCD`/`ACD`/`NCCD` 与单组件 Martin 不稳定性;
//! - [`has_cycle`] — 供视图/宿主做快速验证的有环判定。
//!
//! 纪律:
//! - 只用 Rust 标准库,不引入 `petgraph` 等任何第三方图算法依赖;
//! - 节点按标签字典序编号,邻接按目标升序,SCC/环/断边输出全部显式排序:
//!   同一输入必得逐字节相同的输出,不依赖 `HashMap` 迭代顺序;
//! - 权重用 `u64` milli(`1.0` 记作 [`COST_SCALE`])表达,避免浮点 `Eq` 与求和漂移;
//!   输入权重为 `0` 的边按 `1` 处理,保证 Phase 1 的 ε 恒大于零、消环循环必然收敛;
//! - 本模块零 I/O、零全局状态,WASM 侧可直接复用。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::architecture::is_pure_module_declaration;
use crate::domain::shared::file_graph::{FileEdgeBucket, FileGraph, dependency_scan};
use crate::domain::shared::paths::file_in_scope;
use karta_model::filter::FilterOptions;
use karta_model::graph::{EdgeScope, Graph, Relation};

/// 成本系数的定点缩放:系数 `1.0` 记作 `1000`(即 milli 单位)。
pub const COST_SCALE: u64 = 1000;

/// 关系维度的通道重构系数(milli):`1000` = `1.0`。
///
/// 语义是「拆掉一条这种依赖需要多少重构工作量」:
/// `References` 1.0、`Calls` 1.5、`Implements`/`Inherits` 3.0、`WritesTable` 4.0,
/// 其余关系取保守默认 `1.0`。
pub fn relation_cost_factor_milli(relation: Relation) -> u64 {
    match relation {
        Relation::Calls => 1_500,
        Relation::Implements | Relation::Inherits => 3_000,
        Relation::WritesTable => 4_000,
        _ => COST_SCALE,
    }
}

/// 完整通道重构系数:纯类型导入(`EdgeScope::TypeOnly`)恒取 `0.3`,其余按关系取。
pub fn cost_factor_milli(scope: EdgeScope, relation: Relation) -> u64 {
    if scope == EdgeScope::TypeOnly {
        300
    } else {
        relation_cost_factor_milli(relation)
    }
}

/// 是否为编译期代码依赖（参与文件/模块环判定）。
///
/// `calls/references/has_field/imports/implements/inherits/uses` 描述源码模块如何编译在一起；
/// 纯类型边若被过滤开关纳入也属于编译期依赖。HTTP/RPC、事件、共享表与清单依赖是运行期/制品
/// 耦合：它们仍完整显示在架构图与数据视图里，但不能单独把两个文件判成 Rust 模块环。
pub fn counts_as_code_dependency(relation: Relation, scope: EdgeScope) -> bool {
    scope == EdgeScope::TypeOnly
        || matches!(
            relation,
            Relation::Calls
                | Relation::References
                | Relation::HasField
                | Relation::Imports
                | Relation::Implements
                | Relation::Inherits
                | Relation::Uses
        )
}

/// 聚合边权重 `w = unique_file_pairs × cost_factor`(milli 定点,饱和乘法)。
pub fn weight_milli(unique_file_pairs: u32, scope: EdgeScope, relation: Relation) -> u64 {
    u64::from(unique_file_pairs).saturating_mul(cost_factor_milli(scope, relation))
}

/// 一条加权有向边:容器对(或任意两个稳定 ID)之间的聚合依赖。
///
/// `weight` 已是 milli 定点的 `unique_file_pairs × cost_factor`;重复的同向边在
/// [`ContainerGraph::new`] 与 [`minimum_feedback_arc_set`] 内部按「文件对相加、权重相加」
/// 合并,因此输入顺序不影响结果。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WeightedEdge {
    /// 来源容器(稳定 ID,字典序可比)。
    pub src: String,
    /// 目标容器。
    pub dst: String,
    /// 这对容器之间的不同文件对数。
    pub unique_file_pairs: u32,
    /// 重构成本权重(milli 定点)。
    pub weight: u64,
}

impl WeightedEdge {
    /// 直接按权重构造。
    pub fn new(
        src: impl Into<String>,
        dst: impl Into<String>,
        unique_file_pairs: u32,
        weight: u64,
    ) -> Self {
        Self {
            src: src.into(),
            dst: dst.into(),
            unique_file_pairs,
            weight,
        }
    }

    /// 按 `unique_file_pairs × cost_factor(scope, relation)` 推导权重。
    pub fn from_relation(
        src: impl Into<String>,
        dst: impl Into<String>,
        unique_file_pairs: u32,
        scope: EdgeScope,
        relation: Relation,
    ) -> Self {
        Self {
            src: src.into(),
            dst: dst.into(),
            unique_file_pairs,
            weight: weight_milli(unique_file_pairs, scope, relation),
        }
    }

    /// 浮点成本(`weight / 1000`),仅供展示与外部排序。
    pub fn cost(&self) -> f64 {
        self.weight as f64 / COST_SCALE as f64
    }
}

/// 一条推荐的拆环边。
///
/// 输出按 `(src, dst)` 字典序排序,便于宿主把 `mfas_break_recommended` 标记直接
/// 二分回填到聚合边上。`weight`/`cost` 是该边**原始**权重(不是扣减后的残余),
/// 越大表示拆掉它越贵:极小反馈弧集因此天然倾向保留高成本边。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MfasBreakEdge {
    /// 来源容器。
    pub src: String,
    /// 目标容器。
    pub dst: String,
    /// 原始重构权重(milli 定点)。
    pub weight: u64,
    /// 与 [`Self::weight`] 等价的浮点成本。
    pub cost: f64,
}

/// 全图 Lakos 耦合度量。
///
/// - `CCD`(Cumulative Component Dependency):每个组件「含自身的可达组件数」之和;
/// - `ACD`(Average Component Dependency):`CCD / N`;
/// - `NCCD`(Normalized CCD):`CCD / N²`,取值落在 `[0, 1]`,可跨仓库规模比较。
///
/// 空图(`N = 0`)三项都是 `0`,不会产生 `NaN`。这里的「组件」是调用方传入的节点集合
/// (架构视图里的包/目录/容器),依赖关系取有向边的可达性(不只是直接邻居)。
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CouplingMetrics {
    /// 累计组件依赖:各组件可达(含自身)组件数之和。
    pub ccd: u64,
    /// 平均组件依赖:`ccd / N`。
    pub acd: f64,
    /// 归一化组件依赖:`ccd / N²`。
    pub nccd: f64,
}

/// 单个组件的 Martin 耦合与不稳定性。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentCoupling {
    /// 组件(容器)稳定 ID。
    pub container: String,
    /// `Ca`:依赖该组件的其它组件数(扇入,不含自身)。
    pub afferent: usize,
    /// `Ce`:该组件依赖的其它组件数(扇出,不含自身)。
    pub efferent: usize,
    /// Martin 不稳定性 `I = Ce / (Ca + Ce)`;无度组件为 `0`(最稳定)。
    pub instability: f64,
}

/// 容器级环的归因结论。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CycleCause {
    /// 仅容器划分错位:把容器 SCC 内部的跨容器文件边抽出来跑第二次 Tarjan,
    /// 文件级完全没有环,调整少数边界文件即可消环,不需要接口反转。
    #[serde(rename_all = "snake_case")]
    ContainerTangle {
        /// 参与跨容器文件边的边界文件(文件路径,字典序),即「挪一挪就能消环」的候选。
        bridge_files: Vec<String>,
    },
    /// 真实代码环:文件级诱导子图里仍有 `file_scc_count` 个含环节点组,
    /// 必须靠接口反转/依赖倒置拆环。
    #[serde(rename_all = "snake_case")]
    TrueFileCycle {
        /// 含环的文件级 SCC 数量(>= 1)。
        file_scc_count: usize,
    },
}

/// 一个容器 SCC 的双层归因结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SccAttribution {
    /// SCC 编号,等于 [`ContainerGraph::sccs`] 返回顺序中的下标。
    pub scc_id: usize,
    /// 环上容器(字典序)。
    pub containers: Vec<String>,
    /// 归因结论。
    pub cause: CycleCause,
}

/// 文件级依赖环的单个强连通分量。
///
/// 与 [`SccAttribution`] 的容器投影不同，这里固定以源码文件为节点；CLI、MCP 与
/// 架构视图共用同一份文件依赖事实，不再各自解释哪些边算“环”。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCycle {
    /// 环上的文件节点 ID（`file:<path>`），字典序。
    pub node_ids: Vec<String>,
    /// 环上的源码路径，字典序。
    pub files: Vec<String>,
}

/// 稳定容器聚合图:节点按字典序编号,邻接表按目标字典序,可直接序列化给前端。
///
/// 两种构造方式:
/// - [`ContainerGraph::new`] — 直接给容器节点与加权聚合边(DSM/宿主已有聚合边时用);
/// - [`ContainerGraph::from_file_graph`] / [`ContainerGraph::from_file_graph_with`] —
///   从文件级双 CSR [`FileGraph`] + 「文件 → 容器」映射折叠出跨容器依赖,
///   权重缺省按 `References`(`1.0`/文件对)计,也可由调用方按真实通道给定系数。
///
/// 图里只保留**跨容器**的边:同一容器内部的文件互相依赖不构成容器级耦合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerGraph {
    /// 容器节点(字典序)。
    containers: Vec<String>,
    /// 稳定邻接:`src` → 出边(按 `dst` 字典序,同向重复边已合并)。
    adjacency: BTreeMap<String, Vec<WeightedEdge>>,
}

impl ContainerGraph {
    /// 从容器集合与加权边构造;边的端点会自动补进节点集合,同向重复边合并。
    pub fn new<C, E>(containers: C, edges: E) -> Self
    where
        C: IntoIterator,
        C::Item: Into<String>,
        E: IntoIterator<Item = WeightedEdge>,
    {
        let mut nodes: BTreeSet<String> = containers.into_iter().map(Into::into).collect();
        let mut acc: BTreeMap<(String, String), (u32, u64)> = BTreeMap::new();
        for edge in edges {
            nodes.insert(edge.src.clone());
            nodes.insert(edge.dst.clone());
            let entry = acc.entry((edge.src, edge.dst)).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(edge.unique_file_pairs);
            entry.1 = entry.1.saturating_add(edge.weight);
        }
        let mut adjacency: BTreeMap<String, Vec<WeightedEdge>> = BTreeMap::new();
        for ((src, dst), (unique_file_pairs, weight)) in acc {
            adjacency
                .entry(src.clone())
                .or_default()
                .push(WeightedEdge {
                    src,
                    dst,
                    unique_file_pairs,
                    weight,
                });
        }
        Self {
            containers: nodes.into_iter().collect(),
            adjacency,
        }
    }

    /// 从文件级双 CSR 折叠容器聚合边;每个跨容器文件对按 `References`(`1.0`)计权。
    pub fn from_file_graph(
        file_graph: &FileGraph,
        container_of: &BTreeMap<String, String>,
    ) -> Self {
        Self::from_file_graph_with(file_graph, container_of, |_| COST_SCALE)
    }

    /// 从文件级双 CSR 折叠容器聚合边,每个文件对桶的成本系数由 `factor` 决定。
    ///
    /// `factor` 拿到的是该文件对的聚合桶(已含 `unique_relations`/`raw_ref_count`),
    /// 调用方可据通道构成返回 `cost_factor_milli(scope, relation)`。
    pub fn from_file_graph_with<F>(
        file_graph: &FileGraph,
        container_of: &BTreeMap<String, String>,
        factor: F,
    ) -> Self
    where
        F: Fn(&FileEdgeBucket) -> u64,
    {
        let nodes: BTreeSet<String> = container_of
            .values()
            .filter(|container| !container.is_empty())
            .cloned()
            .collect();
        let mut acc: BTreeMap<(String, String), (u32, u64)> = BTreeMap::new();
        for (index, path) in file_graph.files().iter().enumerate() {
            let Some(src_container) = container_of.get(path) else {
                continue;
            };
            let Ok(id) = u32::try_from(index) else {
                continue;
            };
            for bucket in file_graph.outgoing(id) {
                let Some(dst_path) = file_graph.file_path(bucket.dst) else {
                    continue;
                };
                let Some(dst_container) = container_of.get(dst_path) else {
                    continue;
                };
                if src_container == dst_container {
                    continue;
                }
                let entry = acc
                    .entry((src_container.clone(), dst_container.clone()))
                    .or_insert((0, 0));
                entry.0 = entry.0.saturating_add(1);
                entry.1 = entry.1.saturating_add(factor(bucket));
            }
        }
        let mut adjacency: BTreeMap<String, Vec<WeightedEdge>> = BTreeMap::new();
        for ((src, dst), (unique_file_pairs, weight)) in acc {
            adjacency
                .entry(src.clone())
                .or_default()
                .push(WeightedEdge {
                    src,
                    dst,
                    unique_file_pairs,
                    weight,
                });
        }
        Self {
            containers: nodes.into_iter().collect(),
            adjacency,
        }
    }

    /// 容器节点(字典序)。
    pub fn containers(&self) -> &[String] {
        &self.containers
    }

    /// 容器数量。
    pub fn len(&self) -> usize {
        self.containers.len()
    }

    /// 是否没有任何容器。
    pub fn is_empty(&self) -> bool {
        self.containers.is_empty()
    }

    /// 全部聚合边,按 `(src, dst)` 字典序展开。
    pub fn edges(&self) -> Vec<WeightedEdge> {
        self.adjacency
            .values()
            .flatten()
            .cloned()
            .collect::<Vec<WeightedEdge>>()
    }

    /// 某个容器的出边桶(按 `dst` 字典序);未知容器返回空切片。
    pub fn outgoing(&self, container: &str) -> &[WeightedEdge] {
        self.adjacency.get(container).map_or(&[], Vec::as_slice)
    }

    /// 容器级 Tarjan SCC;分量内部按字典序,分量列表也按字典序排序(稳定输出)。
    ///
    /// 孤立容器各自成为一个单点分量,`sccs()` 长度恒等于 [`Self::len`]。
    pub fn sccs(&self) -> Vec<Vec<String>> {
        let digraph = self.indexed();
        digraph
            .sccs()
            .into_iter()
            .map(|component| {
                component
                    .iter()
                    .filter_map(|&index| digraph.labels.get(index).cloned())
                    .collect()
            })
            .collect()
    }

    /// 容器 → SCC 下标(与 [`Self::sccs`] 顺序一致),供 DSM/拓扑层交叉引用。
    pub fn component_of(&self) -> BTreeMap<String, usize> {
        let mut mapping = BTreeMap::new();
        for (scc_id, component) in self.sccs().iter().enumerate() {
            for container in component {
                mapping.insert(container.clone(), scc_id);
            }
        }
        mapping
    }

    /// 双层 SCC 归因:对每个含环容器 SCC(节点数 >= 2 或自环)跑第二次文件级 Tarjan。
    ///
    /// 归因规则:
    /// - 抽取该 SCC 内部所有**跨容器**原子文件边构成诱导子图;若诱导子图无环,判为
    ///   [`CycleCause::ContainerTangle`] 并给出参与这些边的边界文件;
    /// - 若诱导子图存在含环文件 SCC,判为 [`CycleCause::TrueFileCycle`];
    /// - 单容器自环 SCC 没有跨容器边,此时把该容器内部的文件边当作诱导子图
    ///   (否则永远只能得到空归因),这是本实现对「容器自己依赖自己」的唯一放宽。
    ///
    /// 只返回含环 SCC,`scc_id` 仍是 [`Self::sccs`] 中的下标。
    pub fn attributions(
        &self,
        file_graph: &FileGraph,
        container_of: &BTreeMap<String, String>,
    ) -> Vec<SccAttribution> {
        let sccs = self.sccs();
        if sccs.is_empty() {
            return Vec::new();
        }
        let atomic = atomic_file_edges(file_graph, container_of);
        let mut attributions = Vec::new();
        for (scc_id, component) in sccs.iter().enumerate() {
            let cyclic = component.len() > 1
                || component
                    .first()
                    .is_some_and(|container| self.has_self_loop(container));
            if !cyclic {
                continue;
            }
            let members: BTreeSet<&str> = component.iter().map(String::as_str).collect();
            let single_container = members.len() == 1;
            let mut induced: Vec<(String, String)> = Vec::new();
            let mut bridge_files: BTreeSet<String> = BTreeSet::new();
            for edge in &atomic {
                if !members.contains(edge.src_container.as_str())
                    || !members.contains(edge.dst_container.as_str())
                {
                    continue;
                }
                let cross_container = edge.src_container != edge.dst_container;
                if !cross_container && !single_container {
                    continue;
                }
                induced.push((edge.src.clone(), edge.dst.clone()));
                bridge_files.insert(edge.src.clone());
                bridge_files.insert(edge.dst.clone());
            }
            let subgraph = IndexedDigraph::from_pairs(induced);
            let file_scc_count = subgraph.cyclic_sccs().len();
            let cause = if file_scc_count == 0 {
                CycleCause::ContainerTangle {
                    bridge_files: bridge_files.into_iter().collect(),
                }
            } else {
                CycleCause::TrueFileCycle { file_scc_count }
            };
            attributions.push(SccAttribution {
                scc_id,
                containers: component.clone(),
                cause,
            });
        }
        attributions
    }

    /// 对聚合边求极小反馈弧集(结果按 `(src, dst)` 字典序)。
    pub fn minimum_feedback_arc_set(&self) -> Vec<MfasBreakEdge> {
        minimum_feedback_arc_set(&self.edges())
    }

    /// 全图 Lakos `CCD`/`ACD`/`NCCD`。
    pub fn coupling_metrics(&self) -> CouplingMetrics {
        let edges: Vec<(String, String)> = self
            .edges()
            .into_iter()
            .map(|edge| (edge.src, edge.dst))
            .collect();
        coupling_metrics(&self.containers, &edges)
    }

    /// 每个容器的 Martin 耦合与不稳定性(按容器字典序)。
    pub fn component_couplings(&self) -> Vec<ComponentCoupling> {
        let mut efferent: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut afferent: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for container in &self.containers {
            efferent.entry(container.as_str()).or_default();
            afferent.entry(container.as_str()).or_default();
        }
        for edges in self.adjacency.values() {
            for edge in edges {
                if edge.src == edge.dst {
                    continue;
                }
                if let Some(targets) = efferent.get_mut(edge.src.as_str()) {
                    targets.insert(edge.dst.as_str());
                }
                if let Some(sources) = afferent.get_mut(edge.dst.as_str()) {
                    sources.insert(edge.src.as_str());
                }
            }
        }
        self.containers
            .iter()
            .map(|container| {
                let efferent = efferent.get(container.as_str()).map_or(0, BTreeSet::len);
                let afferent = afferent.get(container.as_str()).map_or(0, BTreeSet::len);
                ComponentCoupling {
                    container: container.clone(),
                    afferent,
                    efferent,
                    instability: instability(efferent, afferent),
                }
            })
            .collect()
    }

    fn has_self_loop(&self, container: &str) -> bool {
        self.outgoing(container)
            .iter()
            .any(|edge| edge.dst == container)
    }

    fn indexed(&self) -> IndexedDigraph {
        IndexedDigraph::build(
            self.containers.iter().cloned(),
            self.edges().into_iter().map(|edge| (edge.src, edge.dst)),
        )
    }
}

/// 由容器图 + 文件图计算双层 SCC 归因(等价于 [`ContainerGraph::attributions`])。
pub fn attribute_sccs(
    graph: &ContainerGraph,
    file_graph: &FileGraph,
    container_of: &BTreeMap<String, String>,
) -> Vec<SccAttribution> {
    graph.attributions(file_graph, container_of)
}

/// 唯一的文件级代码模块环事实源：CLI、MCP 与架构视图都消费本函数。
///
/// 与架构视图使用完全相同的依赖扫描与过滤器：
/// - 只统计编译期代码通道 calls/imports/references/has_field/implements/inherits/uses；
///   HTTP/RPC、事件、共享表等运行期耦合保留为架构边，但不会单独把文件判成代码模块环；
/// - `hide_tests`、类型边、构建边等由同一个 [`FilterOptions`] 决定；
/// - 纯 `mod x;` 模块声明不构成依赖方向；
/// - `scope` 非空时只分析作用域内两端文件；
/// - 只在文件间成环；同文件内部依赖不是文件环。
///
/// 每个 SCC 内文件字典序，组间按「文件数降序、文件列表字典序」稳定排序。
pub fn dependency_cycles(
    graph: &Graph,
    filters: &FilterOptions,
    scope: Option<&str>,
) -> Vec<FileCycle> {
    let scan = dependency_scan(graph, filters);
    let pairs = scan
        .links
        .into_iter()
        .filter(|link| !is_pure_module_declaration(link))
        .filter(|link| {
            graph
                .edges()
                .get(link.edge_id as usize)
                .is_none_or(|edge| counts_as_code_dependency(link.evidence.relation, edge.scope))
        })
        .filter(|link| file_in_scope(&link.src_file, scope) && file_in_scope(&link.dst_file, scope))
        .map(|link| (link.src_file, link.dst_file));
    let digraph = IndexedDigraph::from_pairs(pairs);
    let mut cycles: Vec<FileCycle> = digraph
        .cyclic_sccs()
        .into_iter()
        .filter_map(|component| {
            let files: Vec<String> = component
                .into_iter()
                .filter_map(|index| digraph.labels.get(index).cloned())
                .collect();
            if files.is_empty() {
                return None;
            }
            let node_ids = files.iter().map(|file| format!("file:{file}")).collect();
            Some(FileCycle { node_ids, files })
        })
        .collect();
    cycles.sort_by(|left, right| {
        right
            .files
            .len()
            .cmp(&left.files.len())
            .then_with(|| left.files.cmp(&right.files))
    });
    cycles
}

/// 纯 Rust Demetrescu–Finocchi 局部比率 **极小反馈弧集**(Minimum Feedback Arc Set)。
///
/// 输入是确定性的加权有向边集合(重复同向边按权重相加合并,`weight` 为 0 按 1 处理);
/// 输出是使剩余图成为 DAG 的极小断边集合,按 `(src, dst)` 字典序排序。
///
/// 两个阶段:
/// 1. **局部比率消环**:反复用确定性 BFS 找当前图的最短简单环 `C`(起点按字典序、
///    同层按路径字典序裁决),取 `ε = min_{e∈C} w_rem(e)`,对 `C` 上每条边扣除 `ε`,
///    残余权重归零的边移入候选集 `F`;
/// 2. **极小化回填**:把 `F` 按「原始权重降序 + `(src, dst)` 字典序」逐条尝试放回,
///    不引入新环就保留在图中,最终仍留在 `F'` 的即最低重构成本的极小反馈弧集。
///
/// 结果具备三条可断言性质:确定性、移除后 100% 为 DAG、极小(任何一条都不能再放回)。
pub fn minimum_feedback_arc_set(edges: &[WeightedEdge]) -> Vec<MfasBreakEdge> {
    let mut digraph = WeightedDigraph::from_edges(edges);
    if digraph.labels.is_empty() {
        return Vec::new();
    }

    // Phase 1:最短简单环 → ε 扣减 → 归零边入库。
    let mut candidates: BTreeSet<(usize, usize)> = BTreeSet::new();
    let limit = digraph.original.len().saturating_add(1);
    let mut rounds = 0usize;
    while let Some(cycle) = digraph.shortest_cycle() {
        rounds += 1;
        if rounds > limit {
            break;
        }
        let mut epsilon = u64::MAX;
        for &(src, dst) in &cycle {
            epsilon = epsilon.min(digraph.weight(src, dst));
        }
        if epsilon == u64::MAX || epsilon == 0 {
            break;
        }
        for &(src, dst) in &cycle {
            digraph.reduce(src, dst, epsilon);
        }
        for &(src, dst) in &cycle {
            if digraph.weight(src, dst) == 0 {
                candidates.insert((src, dst));
            }
        }
    }

    // Phase 2:候选按原始权重降序逐一尝试放回,放回后仍无环就保留。
    digraph.reset_remaining(&candidates);
    let mut ordered: Vec<(usize, usize, u64)> = candidates
        .iter()
        .map(|&(src, dst)| (src, dst, digraph.original_weight(src, dst)))
        .collect();
    ordered.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| digraph.label(left.0).cmp(digraph.label(right.0)))
            .then_with(|| digraph.label(left.1).cmp(digraph.label(right.1)))
    });
    let mut breaks: BTreeMap<(String, String), u64> = BTreeMap::new();
    for (src, dst, weight) in ordered {
        if src == dst || digraph.reaches(dst, src) {
            breaks.insert(
                (
                    digraph.label(src).to_string(),
                    digraph.label(dst).to_string(),
                ),
                weight,
            );
        } else {
            digraph.restore(src, dst, weight);
        }
    }
    breaks
        .into_iter()
        .map(|((src, dst), weight)| MfasBreakEdge {
            src,
            dst,
            weight,
            cost: weight as f64 / COST_SCALE as f64,
        })
        .collect()
}

/// 全图 Lakos 耦合度量;`nodes` 里的孤立组件也会计入 `N`。
pub fn coupling_metrics(nodes: &[String], edges: &[(String, String)]) -> CouplingMetrics {
    let digraph = IndexedDigraph::build(nodes.iter().cloned(), edges.iter().cloned());
    let count = digraph.labels.len();
    if count == 0 {
        return CouplingMetrics::default();
    }
    let mut ccd = 0u64;
    for start in 0..count {
        ccd = ccd.saturating_add(digraph.reachable_count(start));
    }
    let total = count as f64;
    CouplingMetrics {
        ccd,
        acd: ccd as f64 / total,
        nccd: ccd as f64 / (total * total),
    }
}

/// Martin 不稳定性 `I = Ce / (Ca + Ce)`;`Ca + Ce == 0` 的组件返回 `0`(最稳定)。
pub fn instability(efferent: usize, afferent: usize) -> f64 {
    let degree = efferent.saturating_add(afferent);
    if degree == 0 {
        0.0
    } else {
        efferent as f64 / degree as f64
    }
}

/// 加权边集合里是否存在有向环(含自环)。
pub fn has_cycle(edges: &[WeightedEdge]) -> bool {
    !WeightedDigraph::from_edges(edges).cyclic_nodes().is_empty()
}

/// 内部:一条跨容器原子文件边及其两端容器。
struct AtomicFileEdge {
    src: String,
    dst: String,
    src_container: String,
    dst_container: String,
}

fn atomic_file_edges(
    file_graph: &FileGraph,
    container_of: &BTreeMap<String, String>,
) -> Vec<AtomicFileEdge> {
    let mut edges = Vec::new();
    for (index, path) in file_graph.files().iter().enumerate() {
        let Some(src_container) = container_of.get(path) else {
            continue;
        };
        let Ok(id) = u32::try_from(index) else {
            continue;
        };
        for bucket in file_graph.outgoing(id) {
            let Some(dst_path) = file_graph.file_path(bucket.dst) else {
                continue;
            };
            let Some(dst_container) = container_of.get(dst_path) else {
                continue;
            };
            edges.push(AtomicFileEdge {
                src: path.clone(),
                dst: dst_path.to_string(),
                src_container: src_container.clone(),
                dst_container: dst_container.clone(),
            });
        }
    }
    edges
}

/// 内部:只保留标签与邻接的索引图(节点按标签字典序,出边按目标下标升序去重)。
struct IndexedDigraph {
    labels: Vec<String>,
    succ: Vec<Vec<usize>>,
}

impl IndexedDigraph {
    fn build<I, J>(nodes: I, edges: J) -> Self
    where
        I: IntoIterator<Item = String>,
        J: IntoIterator<Item = (String, String)>,
    {
        let mut labels: Vec<String> = nodes.into_iter().collect();
        let pairs: Vec<(String, String)> = edges.into_iter().collect();
        for (src, dst) in &pairs {
            labels.push(src.clone());
            labels.push(dst.clone());
        }
        labels.sort_unstable();
        labels.dedup();
        let index: BTreeMap<&str, usize> = labels
            .iter()
            .enumerate()
            .map(|(position, label)| (label.as_str(), position))
            .collect();
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); labels.len()];
        for (src, dst) in &pairs {
            let (Some(&source), Some(&target)) = (index.get(src.as_str()), index.get(dst.as_str()))
            else {
                continue;
            };
            if let Some(targets) = succ.get_mut(source) {
                match targets.binary_search(&target) {
                    Ok(_) => {}
                    Err(position) => targets.insert(position, target),
                }
            }
        }
        Self { labels, succ }
    }

    fn from_pairs<I>(edges: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        Self::build(std::iter::empty::<String>(), edges)
    }

    fn sccs(&self) -> Vec<Vec<usize>> {
        tarjan_scc(&self.succ)
    }

    fn cyclic_sccs(&self) -> Vec<Vec<usize>> {
        self.sccs()
            .into_iter()
            .filter(|component| is_cyclic_component(component, &self.succ))
            .collect()
    }

    /// 含自身在内的可达节点数(用于 Lakos CCD)。
    fn reachable_count(&self, start: usize) -> u64 {
        let mut seen = vec![false; self.labels.len()];
        let Some(flag) = seen.get_mut(start) else {
            return 0;
        };
        *flag = true;
        let mut stack = vec![start];
        let mut count = 1u64;
        while let Some(node) = stack.pop() {
            let Some(targets) = self.succ.get(node) else {
                continue;
            };
            for &next in targets {
                let Some(flag) = seen.get_mut(next) else {
                    continue;
                };
                if !*flag {
                    *flag = true;
                    count = count.saturating_add(1);
                    stack.push(next);
                }
            }
        }
        count
    }
}

/// 内部:带残余权重的有向图,MFAS 的两个阶段都在它上面推进。
struct WeightedDigraph {
    labels: Vec<String>,
    succ: Vec<Vec<usize>>,
    original: BTreeMap<(usize, usize), u64>,
    remaining: BTreeMap<(usize, usize), u64>,
}

impl WeightedDigraph {
    fn from_edges(edges: &[WeightedEdge]) -> Self {
        let mut labels: Vec<String> = Vec::new();
        for edge in edges {
            labels.push(edge.src.clone());
            labels.push(edge.dst.clone());
        }
        labels.sort_unstable();
        labels.dedup();
        let index: BTreeMap<&str, usize> = labels
            .iter()
            .enumerate()
            .map(|(position, label)| (label.as_str(), position))
            .collect();
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); labels.len()];
        let mut original: BTreeMap<(usize, usize), u64> = BTreeMap::new();
        for edge in edges {
            let (Some(&source), Some(&target)) =
                (index.get(edge.src.as_str()), index.get(edge.dst.as_str()))
            else {
                continue;
            };
            if let Some(targets) = succ.get_mut(source) {
                match targets.binary_search(&target) {
                    Ok(_) => {}
                    Err(position) => targets.insert(position, target),
                }
            }
            let weight = original.entry((source, target)).or_insert(0);
            *weight = weight.saturating_add(edge.weight.max(1));
        }
        let remaining = original.clone();
        Self {
            labels,
            succ,
            original,
            remaining,
        }
    }

    fn label(&self, node: usize) -> &str {
        self.labels.get(node).map_or("", String::as_str)
    }

    fn weight(&self, src: usize, dst: usize) -> u64 {
        self.remaining.get(&(src, dst)).copied().unwrap_or(0)
    }

    fn original_weight(&self, src: usize, dst: usize) -> u64 {
        self.original.get(&(src, dst)).copied().unwrap_or(0)
    }

    fn reduce(&mut self, src: usize, dst: usize, epsilon: u64) {
        if let Some(weight) = self.remaining.get_mut(&(src, dst)) {
            *weight = weight.saturating_sub(epsilon);
        }
    }

    fn restore(&mut self, src: usize, dst: usize, weight: u64) {
        if let Some(slot) = self.remaining.get_mut(&(src, dst)) {
            *slot = weight;
        }
    }

    fn reset_remaining(&mut self, candidates: &BTreeSet<(usize, usize)>) {
        self.remaining = self.original.clone();
        for &(src, dst) in candidates {
            if let Some(weight) = self.remaining.get_mut(&(src, dst)) {
                *weight = 0;
            }
        }
    }

    /// 当前残余权重下仍有环的节点(按字典序)。
    fn cyclic_nodes(&self) -> Vec<usize> {
        let positive: Vec<Vec<usize>> = self
            .succ
            .iter()
            .enumerate()
            .map(|(node, targets)| {
                targets
                    .iter()
                    .copied()
                    .filter(|target| self.weight(node, *target) > 0)
                    .collect()
            })
            .collect();
        let mut nodes = BTreeSet::new();
        for component in tarjan_scc(&positive) {
            if is_cyclic_component(&component, &positive) {
                nodes.extend(component);
            }
        }
        nodes.into_iter().collect()
    }

    /// 全局最短简单环:先按环长、再按节点路径字典序裁决,保证 100% 确定。
    fn shortest_cycle(&self) -> Option<Vec<(usize, usize)>> {
        let mut best: Option<Vec<(usize, usize)>> = None;
        for start in self.cyclic_nodes() {
            let Some(cycle) = self.cycle_through(start) else {
                continue;
            };
            let replace = match &best {
                None => true,
                Some(current) => cycle_key(&cycle) < cycle_key(current),
            };
            if replace {
                best = Some(cycle);
            }
        }
        best
    }

    /// 经过 `start` 的最短简单环(确定性 BFS:出边按目标下标升序入队)。
    fn cycle_through(&self, start: usize) -> Option<Vec<(usize, usize)>> {
        if self.weight(start, start) > 0 {
            return Some(vec![(start, start)]);
        }
        let count = self.labels.len();
        let mut distance = vec![usize::MAX; count];
        let mut predecessor = vec![usize::MAX; count];
        let mut queue: VecDeque<usize> = VecDeque::new();
        let slot = distance.get_mut(start)?;
        *slot = 0;
        queue.push_back(start);
        while let Some(node) = queue.pop_front() {
            let Some(targets) = self.succ.get(node) else {
                continue;
            };
            let base = distance.get(node).copied().unwrap_or(usize::MAX);
            if base == usize::MAX {
                continue;
            }
            for &next in targets {
                if next == start
                    || self.weight(node, next) == 0
                    || distance.get(next).copied().unwrap_or(usize::MAX) != usize::MAX
                {
                    continue;
                }
                if let Some(slot) = distance.get_mut(next) {
                    *slot = base.saturating_add(1);
                }
                if let Some(slot) = predecessor.get_mut(next) {
                    *slot = node;
                }
                queue.push_back(next);
            }
        }
        let mut best: Option<(usize, Vec<usize>)> = None;
        for candidate in 0..count {
            if distance.get(candidate).copied().unwrap_or(usize::MAX) == usize::MAX
                || self.weight(candidate, start) == 0
            {
                continue;
            }
            let mut path = vec![candidate];
            let mut cursor = candidate;
            let mut broken = false;
            while cursor != start {
                let previous = predecessor.get(cursor).copied().unwrap_or(usize::MAX);
                if previous == usize::MAX {
                    broken = true;
                    break;
                }
                path.push(previous);
                cursor = previous;
            }
            if broken {
                continue;
            }
            path.reverse();
            let length = path.len().saturating_add(1);
            let replace = match &best {
                None => true,
                Some((best_length, best_path)) => (length, &path) < (*best_length, best_path),
            };
            if replace {
                best = Some((length, path));
            }
        }
        let (_, path) = best?;
        let mut edges = Vec::with_capacity(path.len());
        for window in path.windows(2) {
            edges.push((window[0], window[1]));
        }
        if let Some(&last) = path.last() {
            edges.push((last, start));
        }
        Some(edges)
    }

    /// 当前残余权重下 `to` 是否可从 `from` 到达(用于 Phase 2 的成环判定)。
    fn reaches(&self, from: usize, to: usize) -> bool {
        if from == to {
            return true;
        }
        let mut seen = vec![false; self.labels.len()];
        let Some(flag) = seen.get_mut(from) else {
            return false;
        };
        *flag = true;
        let mut stack = vec![from];
        while let Some(node) = stack.pop() {
            let Some(targets) = self.succ.get(node) else {
                continue;
            };
            for &next in targets {
                if self.weight(node, next) == 0 {
                    continue;
                }
                if next == to {
                    return true;
                }
                let Some(flag) = seen.get_mut(next) else {
                    continue;
                };
                if !*flag {
                    *flag = true;
                    stack.push(next);
                }
            }
        }
        false
    }
}

/// 环的确定性排序键:先环长、再节点路径字典序(`shortest_cycle` 的裁决依据)。
fn cycle_key(cycle: &[(usize, usize)]) -> (usize, Vec<usize>) {
    (cycle.len(), cycle.iter().map(|&(node, _)| node).collect())
}

/// 单节点分量只有存在自环时才算含环。
fn is_cyclic_component(component: &[usize], succ: &[Vec<usize>]) -> bool {
    if component.len() > 1 {
        return true;
    }
    let Some(&node) = component.first() else {
        return false;
    };
    succ.get(node)
        .is_some_and(|targets| targets.contains(&node))
}

/// 纯 Rust 迭代式 Tarjan SCC:分量内部升序,分量列表按字典序排序(稳定输出)。
///
/// 迭代实现是为了避免深依赖链递归爆栈;节点编号来自调用方的字典序映射,
/// 因此同一张图的输出与输入顺序无关。
fn tarjan_scc(succ: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let count = succ.len();
    let mut discovery = vec![usize::MAX; count];
    let mut low = vec![0usize; count];
    let mut on_stack = vec![false; count];
    let mut members: Vec<usize> = Vec::new();
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut components: Vec<Vec<usize>> = Vec::new();
    let mut counter = 0usize;

    for root in 0..count {
        if discovery[root] != usize::MAX {
            continue;
        }
        discovery[root] = counter;
        low[root] = counter;
        counter += 1;
        on_stack[root] = true;
        members.push(root);
        frames.push((root, 0));
        while let Some(&(node, slot)) = frames.last() {
            if let Some(&next) = succ[node].get(slot) {
                if let Some(frame) = frames.last_mut() {
                    frame.1 += 1;
                }
                if discovery[next] == usize::MAX {
                    discovery[next] = counter;
                    low[next] = counter;
                    counter += 1;
                    on_stack[next] = true;
                    members.push(next);
                    frames.push((next, 0));
                } else if on_stack[next] {
                    low[node] = low[node].min(discovery[next]);
                }
            } else {
                frames.pop();
                if low[node] == discovery[node] {
                    let mut component = Vec::new();
                    while let Some(member) = members.pop() {
                        on_stack[member] = false;
                        component.push(member);
                        if member == node {
                            break;
                        }
                    }
                    component.sort_unstable();
                    components.push(component);
                }
                if let Some(&(parent, _)) = frames.last() {
                    low[parent] = low[parent].min(low[node]);
                }
            }
        }
    }

    components.sort();
    components
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::filter::FilterOptions;
    use karta_model::graph::{Confidence, Edge, Graph, Node, Provenance};

    /// 构造一条文件级边(符号 ID 与文件名相同,依赖展开会落到该文件)。
    fn file_edge(src: &str, dst: &str, relation: Relation) -> Edge {
        Edge {
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation,
            confidence: Confidence::Extracted,
            file: Some(src.to_string()),
            line: 1,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn file_graph(edges: &[(&str, &str, Relation)]) -> FileGraph {
        let mut paths: BTreeSet<&str> = BTreeSet::new();
        for (src, dst, _) in edges {
            paths.insert(src);
            paths.insert(dst);
        }
        let nodes: Vec<Node> = paths.iter().map(|path| Node::file(path)).collect();
        let graph = Graph::from_parts(
            nodes,
            edges
                .iter()
                .map(|(src, dst, relation)| file_edge(src, dst, *relation))
                .collect(),
        );
        FileGraph::build(&graph, &FilterOptions::default())
    }

    /// 目录即容器:`main/index.js` → `main`。
    fn by_parent_dir(graph: &FileGraph) -> BTreeMap<String, String> {
        graph
            .files()
            .iter()
            .map(|path| {
                let container = path
                    .rsplit_once('/')
                    .map(|(dir, _)| dir.to_string())
                    .unwrap_or_else(|| ".".to_string());
                (path.clone(), container)
            })
            .collect()
    }

    fn labels(values: &[String]) -> Vec<&str> {
        values.iter().map(String::as_str).collect()
    }

    fn without(edges: &[WeightedEdge], breaks: &[MfasBreakEdge]) -> Vec<WeightedEdge> {
        edges
            .iter()
            .filter(|edge| {
                !breaks
                    .iter()
                    .any(|broken| broken.src == edge.src && broken.dst == edge.dst)
            })
            .cloned()
            .collect()
    }

    #[test]
    fn container_tangle_when_containers_cycle_but_files_do_not() {
        // 经典目录错位:`main/index.js → utl/helper.js → main/utl.js`。
        // 目录级 main ↔ utl 成环,文件级是一条链,没有任何文件 SCC。
        let graph = file_graph(&[
            ("main/index.js", "utl/helper.js", Relation::Imports),
            ("utl/helper.js", "main/utl.js", Relation::Calls),
            // 容器内部的依赖不参与容器级耦合,必须被折叠丢弃。
            ("main/index.js", "main/utl.js", Relation::Imports),
        ]);
        let containers = by_parent_dir(&graph);
        let container_graph = ContainerGraph::from_file_graph(&graph, &containers);
        assert_eq!(labels(container_graph.containers()), ["main", "utl"]);
        assert_eq!(container_graph.len(), 2);
        let edges = container_graph.edges();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].src, "main");
        assert_eq!(edges[0].dst, "utl");
        assert_eq!(edges[0].unique_file_pairs, 1);
        assert_eq!(edges[0].weight, COST_SCALE);
        assert_eq!(edges[1].src, "utl");
        assert_eq!(edges[1].dst, "main");
        assert_eq!(container_graph.sccs(), vec![vec!["main", "utl"]]);
        assert_eq!(container_graph.component_of().len(), 2);

        let attributions = container_graph.attributions(&graph, &containers);
        assert_eq!(attributions.len(), 1);
        assert_eq!(attributions[0].scc_id, 0);
        assert_eq!(labels(&attributions[0].containers), ["main", "utl"]);
        match &attributions[0].cause {
            CycleCause::ContainerTangle { bridge_files } => assert_eq!(
                labels(bridge_files),
                ["main/index.js", "main/utl.js", "utl/helper.js"]
            ),
            other => panic!("目录错位应归因为 ContainerTangle,实际 {other:?}"),
        }

        // 该容器的环只需拆一条边:等权两环最终只保留一条断边。
        let breaks = container_graph.minimum_feedback_arc_set();
        assert_eq!(breaks.len(), 1);
        assert_eq!(breaks[0].src, "utl");
        assert_eq!(breaks[0].dst, "main");
        let remaining = without(&edges, &breaks);
        assert!(!has_cycle(&remaining));
        assert_eq!(remaining.len(), 1);
    }

    #[test]
    fn true_file_cycle_when_files_cross_containers_and_cycle() {
        let graph = file_graph(&[
            ("a/x.rs", "b/y.rs", Relation::Calls),
            ("b/y.rs", "a/x.rs", Relation::Calls),
        ]);
        let containers = by_parent_dir(&graph);
        let container_graph = ContainerGraph::from_file_graph(&graph, &containers);
        assert_eq!(container_graph.sccs(), vec![vec!["a", "b"]]);
        let attributions = container_graph.attributions(&graph, &containers);
        assert_eq!(attributions.len(), 1);
        assert_eq!(
            attributions[0].cause,
            CycleCause::TrueFileCycle { file_scc_count: 1 }
        );
    }

    #[test]
    fn acyclic_container_graph_has_no_attribution() {
        let graph = file_graph(&[
            ("main/index.js", "utl/helper.js", Relation::Imports),
            ("utl/helper.js", "core/log.js", Relation::Calls),
        ]);
        let containers = by_parent_dir(&graph);
        let container_graph = ContainerGraph::from_file_graph(&graph, &containers);
        assert_eq!(
            container_graph.sccs(),
            vec![vec!["core"], vec!["main"], vec!["utl"]]
        );
        assert!(container_graph.attributions(&graph, &containers).is_empty());
        assert!(container_graph.minimum_feedback_arc_set().is_empty());
    }

    #[test]
    fn self_loop_container_uses_intra_container_files() {
        // 容器自己依赖自己:容器图是单点自环,只能看容器内部的文件边。
        let acyclic = file_graph(&[("main/a.js", "main/b.js", Relation::Calls)]);
        let containers = by_parent_dir(&cyclic_files());
        let acyclic_container = ContainerGraph::from_file_graph(&acyclic, &by_parent_dir(&acyclic));
        let acyclic_self = ContainerGraph::new(
            vec!["main".to_string()],
            vec![WeightedEdge::new("main", "main", 1, COST_SCALE)],
        );
        let attributions = acyclic_self.attributions(&acyclic, &by_parent_dir(&acyclic));
        assert_eq!(attributions.len(), 1);
        assert_eq!(
            attributions[0].cause,
            CycleCause::ContainerTangle {
                bridge_files: vec!["main/a.js".to_string(), "main/b.js".to_string()],
            }
        );
        assert_eq!(acyclic_container.len(), 1);

        // 同样的自环,但容器内部文件真的成环 → TrueFileCycle。
        let files = cyclic_files();
        let container_graph = ContainerGraph::new(
            vec!["main".to_string()],
            vec![WeightedEdge::new("main", "main", 2, 2 * COST_SCALE)],
        );
        let attributions = container_graph.attributions(&files, &containers);
        assert_eq!(attributions.len(), 1);
        assert_eq!(
            attributions[0].cause,
            CycleCause::TrueFileCycle { file_scc_count: 1 }
        );
    }

    fn cyclic_files() -> FileGraph {
        file_graph(&[
            ("main/a.js", "main/b.js", Relation::Calls),
            ("main/b.js", "main/a.js", Relation::Calls),
        ])
    }

    #[test]
    fn mfas_breaks_cheapest_edge_of_a_single_cycle() {
        let edges = vec![
            WeightedEdge::new("a", "b", 1, 5_000),
            WeightedEdge::new("b", "c", 1, 5_000),
            WeightedEdge::new("c", "a", 1, 1_000),
        ];
        let breaks = minimum_feedback_arc_set(&edges);
        assert_eq!(breaks.len(), 1);
        assert_eq!(breaks[0].src, "c");
        assert_eq!(breaks[0].dst, "a");
        assert_eq!(breaks[0].weight, 1_000);
        assert!((breaks[0].cost - 1.0).abs() < 1e-12);
        assert!(!has_cycle(&without(&edges, &breaks)));
    }

    #[test]
    fn mfas_keeps_single_break_for_equal_weight_two_cycle() {
        let edges = vec![
            WeightedEdge::new("a", "b", 1, COST_SCALE),
            WeightedEdge::new("b", "a", 1, COST_SCALE),
        ];
        let breaks = minimum_feedback_arc_set(&edges);
        assert_eq!(breaks.len(), 1);
        assert_eq!(breaks[0].src, "b");
        assert_eq!(breaks[0].dst, "a");
        assert!(!has_cycle(&without(&edges, &breaks)));
    }

    #[test]
    fn mfas_breaks_self_loop() {
        let edges = vec![
            WeightedEdge::new("a", "a", 1, 700),
            WeightedEdge::new("a", "b", 1, COST_SCALE),
        ];
        let breaks = minimum_feedback_arc_set(&edges);
        assert_eq!(breaks.len(), 1);
        assert_eq!(breaks[0].src, "a");
        assert_eq!(breaks[0].dst, "a");
        assert!(!has_cycle(&without(&edges, &breaks)));
    }

    /// 14 个节点、5 组重叠环(含三条和弦)的确定性/极小性/DAG 回归。
    fn overlapping_cycle_edges() -> Vec<WeightedEdge> {
        vec![
            WeightedEdge::new("c00", "c01", 3, 3_000),
            WeightedEdge::new("c01", "c02", 3, 3_000),
            WeightedEdge::new("c02", "c00", 1, 1_000),
            WeightedEdge::new("c02", "c03", 1, 1_500),
            WeightedEdge::new("c03", "c04", 1, 1_500),
            WeightedEdge::new("c04", "c05", 1, 1_500),
            WeightedEdge::new("c05", "c02", 1, 500),
            WeightedEdge::new("c05", "c06", 1, 1_000),
            WeightedEdge::new("c06", "c07", 1, 1_000),
            WeightedEdge::new("c07", "c08", 1, 1_000),
            WeightedEdge::new("c08", "c09", 1, 1_000),
            WeightedEdge::new("c09", "c10", 1, 1_000),
            WeightedEdge::new("c10", "c11", 1, 1_000),
            WeightedEdge::new("c11", "c06", 1, 250),
            WeightedEdge::new("c11", "c12", 2, 2_000),
            WeightedEdge::new("c12", "c13", 2, 2_000),
            WeightedEdge::new("c13", "c00", 2, 2_000),
            WeightedEdge::new("c03", "c01", 1, 800),
            WeightedEdge::new("c09", "c07", 1, 600),
            WeightedEdge::new("c13", "c02", 1, 700),
        ]
    }

    #[test]
    fn mfas_is_deterministic_minimal_and_leaves_a_dag() {
        let edges = overlapping_cycle_edges();
        let nodes: BTreeSet<&str> = edges
            .iter()
            .flat_map(|edge| [edge.src.as_str(), edge.dst.as_str()])
            .collect();
        assert!(nodes.len() >= 14);
        assert!(has_cycle(&edges));

        let breaks = minimum_feedback_arc_set(&edges);
        assert!(!breaks.is_empty());
        // 确定性:重复调用与输入顺序颠倒都必须给出同一结果。
        assert_eq!(breaks, minimum_feedback_arc_set(&edges));
        let mut reversed = edges.clone();
        reversed.reverse();
        assert_eq!(breaks, minimum_feedback_arc_set(&reversed));
        // 输出按 (src, dst) 字典序,可直接二分回填。
        let mut sorted = breaks.clone();
        sorted.sort_by(|left, right| {
            left.src
                .cmp(&right.src)
                .then_with(|| left.dst.cmp(&right.dst))
        });
        assert_eq!(sorted, breaks);
        // 每条断边都真的存在于输入,权重取原始权重。
        for broken in &breaks {
            assert!(edges.iter().any(|edge| edge.src == broken.src
                && edge.dst == broken.dst
                && edge.weight == broken.weight));
        }
        // 移除后 100% 为 DAG。
        let remaining = without(&edges, &breaks);
        assert!(!has_cycle(&remaining));
        // 极小:任何一条都不能单独放回。
        for broken in &breaks {
            let mut restored = remaining.clone();
            restored.push(WeightedEdge::new(
                broken.src.clone(),
                broken.dst.clone(),
                1,
                broken.weight,
            ));
            assert!(
                has_cycle(&restored),
                "断边 {} -> {} 可以放回,说明结果不极小",
                broken.src,
                broken.dst
            );
        }
    }

    #[test]
    fn coupling_metrics_match_lakos_definitions() {
        let nodes = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let edges = vec![
            ("a".to_string(), "b".to_string()),
            ("b".to_string(), "c".to_string()),
        ];
        let metrics = coupling_metrics(&nodes, &edges);
        // reach(a)={a,b,c}, reach(b)={b,c}, reach(c)={c} → CCD = 3 + 2 + 1。
        assert_eq!(metrics.ccd, 6);
        assert!((metrics.acd - 2.0).abs() < 1e-12);
        assert!((metrics.nccd - 6.0 / 9.0).abs() < 1e-12);

        let empty = coupling_metrics(&[], &[]);
        assert_eq!(empty.ccd, 0);
        assert_eq!(empty.acd, 0.0);
        assert_eq!(empty.nccd, 0.0);
        assert_eq!(empty, CouplingMetrics::default());

        // 环上三个节点互相可达:CCD = 3 × 3 = 9,ACD = 3,NCCD = 1。
        let cycle_nodes = vec!["x".to_string(), "y".to_string(), "z".to_string()];
        let cycle_edges = vec![
            ("x".to_string(), "y".to_string()),
            ("y".to_string(), "z".to_string()),
            ("z".to_string(), "x".to_string()),
        ];
        let metrics = coupling_metrics(&cycle_nodes, &cycle_edges);
        assert_eq!(metrics.ccd, 9);
        assert!((metrics.acd - 3.0).abs() < 1e-12);
        assert!((metrics.nccd - 1.0).abs() < 1e-12);
    }

    #[test]
    fn martin_instability_and_component_couplings() {
        assert_eq!(instability(0, 0), 0.0);
        assert!((instability(2, 1) - 2.0 / 3.0).abs() < 1e-12);
        assert!((instability(0, 3) - 0.0).abs() < 1e-12);
        assert!((instability(3, 0) - 1.0).abs() < 1e-12);

        let graph = ContainerGraph::new(
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            vec![
                WeightedEdge::new("a", "b", 1, COST_SCALE),
                WeightedEdge::new("a", "c", 1, COST_SCALE),
                WeightedEdge::new("b", "c", 1, COST_SCALE),
            ],
        );
        let couplings = graph.component_couplings();
        assert_eq!(labels(graph.containers()), ["a", "b", "c"]);
        let a = &couplings[0];
        assert_eq!((a.afferent, a.efferent), (0, 2));
        assert!((a.instability - 1.0).abs() < 1e-12);
        let c = &couplings[2];
        assert_eq!((c.afferent, c.efferent), (2, 0));
        assert!((c.instability - 0.0).abs() < 1e-12);

        // a→b→c:a 可达自己/b/c,b 可达 b/c,c 只可达自己。
        let metrics = graph.coupling_metrics();
        assert_eq!(metrics.ccd, 6);
    }

    #[test]
    fn weight_helpers_follow_the_cost_table() {
        assert_eq!(COST_SCALE, 1_000);
        assert_eq!(cost_factor_milli(EdgeScope::TypeOnly, Relation::Calls), 300);
        assert_eq!(
            cost_factor_milli(EdgeScope::TypeOnly, Relation::WritesTable),
            300
        );
        assert_eq!(
            cost_factor_milli(EdgeScope::Production, Relation::References),
            1_000
        );
        assert_eq!(
            cost_factor_milli(EdgeScope::Production, Relation::Calls),
            1_500
        );
        assert_eq!(
            cost_factor_milli(EdgeScope::Production, Relation::Implements),
            3_000
        );
        assert_eq!(
            cost_factor_milli(EdgeScope::Production, Relation::Inherits),
            3_000
        );
        assert_eq!(
            cost_factor_milli(EdgeScope::Production, Relation::WritesTable),
            4_000
        );
        assert_eq!(
            cost_factor_milli(EdgeScope::Production, Relation::Imports),
            1_000
        );
        assert_eq!(
            weight_milli(3, EdgeScope::Production, Relation::Calls),
            4_500
        );
        assert_eq!(weight_milli(2, EdgeScope::TypeOnly, Relation::Calls), 600);
        assert_eq!(weight_milli(0, EdgeScope::Production, Relation::Calls), 0);
        assert_eq!(
            weight_milli(u32::MAX, EdgeScope::Production, Relation::WritesTable),
            u64::from(u32::MAX) * 4_000
        );

        let edge = WeightedEdge::from_relation("a", "b", 4, EdgeScope::Production, Relation::Calls);
        assert_eq!(edge.unique_file_pairs, 4);
        assert_eq!(edge.weight, 6_000);
        assert!((edge.cost() - 6.0).abs() < 1e-12);
    }

    #[test]
    fn sccs_are_stably_sorted_and_component_of_matches() {
        let graph = ContainerGraph::new(
            vec![
                "e".to_string(),
                "d".to_string(),
                "c".to_string(),
                "b".to_string(),
                "a".to_string(),
            ],
            vec![
                WeightedEdge::new("d", "c", 1, COST_SCALE),
                WeightedEdge::new("b", "a", 1, COST_SCALE),
                WeightedEdge::new("a", "b", 1, COST_SCALE),
                WeightedEdge::new("c", "d", 1, COST_SCALE),
            ],
        );
        assert_eq!(labels(graph.containers()), ["a", "b", "c", "d", "e"]);
        let sccs = graph.sccs();
        assert_eq!(
            sccs,
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()],
                vec!["e".to_string()],
            ]
        );
        let component_of = graph.component_of();
        assert_eq!(component_of.get("a").copied(), Some(0));
        assert_eq!(component_of.get("b").copied(), Some(0));
        assert_eq!(component_of.get("c").copied(), Some(1));
        assert_eq!(component_of.get("e").copied(), Some(2));
        assert_eq!(graph.outgoing("e").len(), 0);
    }

    #[test]
    fn container_graph_merges_duplicate_edges_and_adds_endpoints() {
        let graph = ContainerGraph::new(
            vec!["a".to_string()],
            vec![
                WeightedEdge::new("a", "b", 2, 3_000),
                WeightedEdge::new("a", "b", 1, 1_500),
                WeightedEdge::new("b", "c", 1, 1_000),
            ],
        );
        assert_eq!(labels(graph.containers()), ["a", "b", "c"]);
        assert_eq!(graph.len(), 3);
        assert!(!graph.is_empty());
        let edges = graph.edges();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].src, "a");
        assert_eq!(edges[0].dst, "b");
        assert_eq!(edges[0].unique_file_pairs, 3);
        assert_eq!(edges[0].weight, 4_500);
        assert_eq!(edges[1].src, "b");
        assert_eq!(edges[1].dst, "c");
        assert!(ContainerGraph::new(Vec::<String>::new(), Vec::new()).is_empty());
        assert!(!has_cycle(&edges));
    }

    #[test]
    fn from_file_graph_with_custom_factor_uses_caller_channel_cost() {
        let graph = file_graph(&[("a/x.rs", "b/y.rs", Relation::Calls)]);
        let containers = by_parent_dir(&graph);
        let container_graph = ContainerGraph::from_file_graph_with(&graph, &containers, |_| 1_500);
        let edges = container_graph.edges();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].unique_file_pairs, 1);
        assert_eq!(edges[0].weight, 1_500);
        assert_eq!(container_graph.minimum_feedback_arc_set().len(), 0);
    }
}
