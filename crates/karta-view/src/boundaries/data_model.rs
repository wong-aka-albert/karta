//! 数据模型与表读写所有权图:所有权状态诊断与局部聚合 ERD(Viewpoint)。
//!
//! 本文件包含:
//! - [`TableOwnershipStatus`] —表的四种所有权结论;
//! - [`DataPartySide`]/[`DataPartyNode`] —读/写方节点(所有权侧栏);
//! - [`DataModelOptions`] —过滤口径、模式、焦点表、外键跳数与表预算;
//! - [`DataModelSummary`]/[`DataContainer`]/[`DataTableNode`]/[`DataModelEdge`]/
//!   [`DataModelView`] —输出形状;
//! - [`data_model_view`] —纯计算投影:先过滤、再确定性排序、最后限量。
//!
//! 事实来源只有真实边:一个表是否"被写"由 `writes_table` 边决定,外键由
//! `foreign_key` 边决定。本文件不猜表名、不补边、不改图。
//!
//! # 语义口径(与 `docs/business-views-phase2-plan.md` §4.2–§4.3 一致)
//!
//! ## 1. 所有权状态优先级(从严到宽,先命中先返回)
//!
//! 1. [`TableOwnershipStatus::ImplicitOnly`] — 表节点是链接阶段物化的占位节点
//!    (`signature == implicit_table`):代码里有读写,仓库里没有 DDL/ORM 定义;
//! 2. [`TableOwnershipStatus::SharedWrite`] — 有 **≥2 个顶层业务分组**(由 [`group_of`]
//!    派生的 `crates/x`、`web` 这类路径前缀)写入;
//! 3. [`TableOwnershipStatus::SingleOwner`] — 恰好 1 个分组写入;
//! 4. [`TableOwnershipStatus::ReadOnly`] — 没有任何写入方。**只被读的表,与完全没有被
//!    代码读写的表(例如只有迁移 DDL、业务代码还没用上)都归这里**:没有写入时"无写"
//!    就是事实,`read_count == 0` 负责把"未被使用"与"只读"分开呈现。
//!
//! **隐式表同时被多域共写时两条风险都保留**:状态取更高优先的 `ImplicitOnly`(定义缺失),
//! 同时 [`DataTableNode::is_shared_write`] 为真、`writer_groups` 仍列出全部写入分组,
//! [`DataModelSummary`] 的 `shared_write_count` / `implicit_count` 各自计数。UI 因此可以
//! 同时渲染「⚠ 多域共写」与「隐式表(无 DDL)」两个徽章,不会因为状态互斥丢掉一条结论。
//!
//! ## 2. 两种模式的输出差异
//!
//! | 字段 | Ownership | Erd |
//! |---|---|---|
//! | `tables` | 过滤后按风险/中心度排序并限量 | 焦点表 + 1–2 跳无向外键邻域切片 |
//! | `parties` | 读/写方节点(去重) | 恒为空(不让读写参与方淹没 ERD) |
//! | `edges` | `reads_table`/`writes_table` + 表间 `foreign_key` | 仅切片内的 `foreign_key` |
//! | `focus_table` | 只在显式指定时存在(单表所有权查询) | 焦点表(未指定时确定性自动选) |
//!
//! `foreign_key` 边的方向**永远是子表 → 父表**(与图模型一致);ERD 的邻域扩展按无向处理
//! (父表也能展开到子表),但输出的边不反向。
//!
//! ## 3. summary / total_count / truncated 口径
//!
//! `summary` 与 `total_count` 都是**过滤后、限量前**口径(与契约视图一致):
//! - Ownership:`filters` + `scope` + `shared_writes_only` 命中的表集合;显式给了
//!   `focus_table` 时收敛为那一张表(单表所有权查询);
//! - Erd:同一过滤口径下的候选表全集(ERD 切片只取其中一部分,切片大小看 `tables.len()`)。
//!
//! `truncated` 只在**预算真的截掉东西**时为真:Ownership 是"候选表多于 `limit`";
//! Erd 是"`erd_hops` 跳内可达的表多于 `limit`";两者都可能因 [`MAX_DATA_EDGES`] 置真。
//! 因此 Erd 里 `tables.len() < total_count` 是正常现象,不等价于截断。
//!
//! ## 4. 预算与确定性
//!
//! `limit` 收敛到 `10..=200`(0 落默认 80),`erd_hops` 收敛到 `1..=2`(0 落默认 1);
//! 所有 Vec 都按稳定键排序,不依赖 `HashMap` 迭代顺序;焦点缺失返回空投影 + `hints`,
//! 绝不静默换成"随便一张表"。

use karta_model::ordered::{OrderedMap, OrderedSet};

use serde::{Deserialize, Serialize};

use crate::domain::schema::DataViewMode;
use crate::domain::shared::graph_util::canonical_graph;
use karta_index::extract::{
    IMPLICIT_TABLE_SIGNATURE, TABLE_ID_PREFIX, table_id, table_label_from_id,
};
use karta_model::filter::FilterOptions;
use std::collections::{BTreeMap, BTreeSet};

use crate::governance::ArchSpec;
use karta_model::effects::EffectSummaryTable;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeId, NodeKind, Relation};
use karta_model::hierarchy::{group_of, label_of_group};
use karta_model::pipeline::{DataColumnFact, DataRelationFact, DataRelationKind, EffectKind};

/// 表数量的默认预算。
pub const DEFAULT_DATA_LIMIT: usize = 80;
/// 表数量预算的下界。
pub const MIN_DATA_LIMIT: usize = 10;
/// 表数量预算的上界。
pub const MAX_DATA_LIMIT: usize = 200;
/// ERD 外键展开的默认跳数。
pub const DEFAULT_ERD_HOPS: usize = 1;
/// ERD 外键展开的最小跳数。
pub const MIN_ERD_HOPS: usize = 1;
/// ERD 外键展开的最大跳数。
pub const MAX_ERD_HOPS: usize = 2;
/// 单次投影输出的表关系边上限(防御性预算,正常仓库远达不到)。
pub const MAX_DATA_EDGES: usize = 4_000;

/// 数据模型边的语义类型（与核心图 `Relation` 区分：SQL JOIN 与业务协同不是图边）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataModelRelation {
    ReadsTable,
    WritesTable,
    ForeignKey,
    SqlJoin,
    CoTransaction,
    CoAccess,
}

impl DataModelRelation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadsTable => "reads_table",
            Self::WritesTable => "writes_table",
            Self::ForeignKey => "foreign_key",
            Self::SqlJoin => "sql_join",
            Self::CoTransaction => "co_transaction",
            Self::CoAccess => "co_access",
        }
    }
}

impl PartialEq<Relation> for DataModelRelation {
    fn eq(&self, other: &Relation) -> bool {
        matches!(
            (self, other),
            (Self::ReadsTable, Relation::ReadsTable)
                | (Self::WritesTable, Relation::WritesTable)
                | (Self::ForeignKey, Relation::ForeignKey)
        )
    }
}

impl PartialEq<DataModelRelation> for Relation {
    fn eq(&self, other: &DataModelRelation) -> bool {
        other == self
    }
}

/// 结构化列（来自 schema 事实；旧图没有时由签名文本只读回退解析）。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DataColumn {
    pub name: String,
    #[serde(default)]
    pub ty: String,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub foreign_key: bool,
}

/// 业务协同关系的触发证据（函数与精确源码位置）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DataEdgeEvidence {
    pub function: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub file: String,
    pub line: u32,
}

/// 一张表的所有权结论。
///
/// 优先级见模块文档:隐式表 > 多域共写 > 单域持有 > 只读/无写。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableOwnershipStatus {
    /// 仅由一个顶层业务分组写入(边界健康)。
    SingleOwner,
    /// 没有任何写入方:只被读,或还没被代码用上(`read_count` 区分)。
    ReadOnly,
    /// 被 2 个及以上顶层业务分组同时写入(高风险隐性耦合)。
    SharedWrite,
    /// 代码里有读写,但仓库里没有 DDL/ORM 表定义(隐式表)。
    ImplicitOnly,
}

/// 读写方所在的一侧:读还是写。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataPartySide {
    /// `reads_table` 的起点。
    Reader,
    /// `writes_table` 的起点。
    Writer,
}

/// 数据模型投影选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DataModelOptions {
    /// 降噪与边过滤;只消费 `reads_table`/`writes_table`/`foreign_key`。
    pub filters: FilterOptions,
    /// 视图模式:表读写所有权 / 局部 ERD。
    pub mode: DataViewMode,
    /// 焦点表(`table:orders` 或 `orders`);Erd 未指定时确定性自动选。
    pub focus_table: Option<String>,
    /// 作用域过滤(模块/分组/文件路径前缀):匹配表的定义位置或读/写方位置。
    pub scope: Option<String>,
    /// 只保留被多个顶层分组共写的表(含"隐式 + 共写"的表)。
    pub shared_writes_only: bool,
    /// Erd 模式下外键展开跳数(1..=2,默认 1)。
    pub erd_hops: usize,
    /// 最大表节点数(10..=200,默认 80)。
    pub limit: usize,
}

impl Default for DataModelOptions {
    fn default() -> Self {
        Self {
            // 只挑表关系的三条边:数据模型不该因为别的视图改了共享过滤口径而变形。
            filters: FilterOptions {
                hide_tests: true,
                relations: vec![
                    Relation::ReadsTable,
                    Relation::WritesTable,
                    Relation::ForeignKey,
                ],
                ..FilterOptions::default()
            },
            mode: DataViewMode::Ownership,
            focus_table: None,
            scope: None,
            shared_writes_only: false,
            erd_hops: DEFAULT_ERD_HOPS,
            limit: DEFAULT_DATA_LIMIT,
        }
    }
}

impl DataModelOptions {
    /// 确定性收敛预算:`0`(未填)落到默认值,其余夹到 `10..=200`。
    fn clamped_limit(&self) -> usize {
        if self.limit == 0 {
            return DEFAULT_DATA_LIMIT;
        }
        self.limit.clamp(MIN_DATA_LIMIT, MAX_DATA_LIMIT)
    }

    /// 确定性收敛跳数:`0`(未填)落到默认 1,其余夹到 `1..=2`。
    fn clamped_hops(&self) -> usize {
        if self.erd_hops == 0 {
            return DEFAULT_ERD_HOPS;
        }
        self.erd_hops.clamp(MIN_ERD_HOPS, MAX_ERD_HOPS)
    }
}

/// 数据模型汇总(过滤后、限量前口径)。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataModelSummary {
    /// 过滤后看到的表总数(等于 `DataModelView::total_count`)。
    pub total_tables: usize,
    /// 被 2 个及以上顶层分组写入的表数(含同时是隐式表的)。
    pub shared_write_count: usize,
    /// 只有读写、没有 DDL/ORM 定义的隐式表数。
    pub implicit_count: usize,
    /// 恰好一个分组写入的表数。
    pub single_owner_count: usize,
    /// 没有写入方的表数(含只被读与完全没被使用)。
    pub read_only_count: usize,
    /// 过滤后的候选表之间的外键边数。
    pub foreign_key_count: usize,
    /// SQL JOIN 列级实线边数。
    #[serde(default)]
    pub sql_join_count: usize,
    /// 同事务共写协作边数。
    #[serde(default)]
    pub co_transaction_count: usize,
    /// 同函数共读写协作边数。
    #[serde(default)]
    pub co_access_count: usize,
}

/// 业务模块复合容器(按 [`group_of`] 聚合,来自输出侧的真实读/写参与方)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataContainer {
    /// 稳定容器 ID:`container:<group>`。
    pub id: String,
    /// 展示名(分组末段)。
    pub label: String,
    /// 分组路径。
    pub path: String,
    /// 容器读或写到的去重表数。
    pub table_count: usize,
    /// 容器只读到的去重表数。
    pub read_table_count: usize,
    /// 容器写过的去重表数。
    pub write_table_count: usize,
    /// 容器写到的表里,被多域共写的表数(风险计数)。
    pub shared_write_count: usize,
    /// 容器内去重参与方节点数。
    pub party_count: usize,
}

/// 一张数据表卡片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataTableNode {
    /// 规范表 ID(`table:<normalized_name>`)。
    pub id: NodeId,
    /// 展示名(规范化后的物理表名)。
    pub label: String,
    /// 所有权状态。
    pub ownership_status: TableOwnershipStatus,
    /// 表定义(或占位物化)所在文件。
    pub file: String,
    /// 表定义(或占位物化)所在行。
    pub line: u32,
    /// 节点签名;隐式表保留 `implicit_table`,不伪装成真实定义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 列摘要(真实定义的签名即列摘要;隐式表没有,`None`)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns_summary: Option<String>,
    /// 结构化列（真实定义最多 20 列；隐式表恒为空，不伪造列）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<DataColumn>,
    /// 已知真实列总数（即使 `columns` 只保留前 20 列）。
    #[serde(default)]
    pub column_count: usize,
    /// 是不是链接阶段物化的隐式表(代码有读写、仓库无定义)。
    pub is_implicit: bool,
    /// 是否被多个顶层分组共写(隐式表也保留这条风险)。
    pub is_shared_write: bool,
    /// 去重读取方数量。
    pub read_count: usize,
    /// 去重写入方数量。
    pub write_count: usize,
    /// 写入方所属顶层业务分组(稳定排序)。
    pub writer_groups: Vec<String>,
    /// 读取方所属顶层业务分组(稳定排序)。
    pub reader_groups: Vec<String>,
    /// 指向父表的外键数(本表是子表)。
    pub foreign_key_out_count: usize,
    /// 被其它表引用的外键数(本表是父表)。
    pub foreign_key_in_count: usize,
    /// 中心度:读 + 写 + 双向外键数(自动选焦点与排序用)。
    pub degree: usize,
    /// 与 ERD 焦点的外键跳数;非 ERD 或焦点表自身为 0。
    pub hop: usize,
    /// 表定义所在业务容器(`container:<group>`)。
    pub container_id: String,
    /// 表定义所在顶层分组。
    pub group: String,
}

/// 参与连线的读写方节点(跨表去重)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataPartyNode {
    /// 读还是写。
    pub side: DataPartySide,
    /// 所属模块复合容器 ID(`container:<group>`)。
    pub container_id: String,
    /// 节点稳定 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 节点定义所在文件。
    pub file: String,
    /// 节点定义所在行。
    pub line: u32,
    /// 读/写发生处的行号(边位置,与合作方定义行可能不同);同一定义多处读写时取最靠前的一条。
    pub site_line: u32,
}

/// 一条表关系边(读/写处或外键定义处的 `file:line`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataModelEdge {
    /// 起点:读/写方节点,或子表。
    pub src: NodeId,
    /// 终点:被读写的表,或父表。
    pub dst: NodeId,
    /// 读写、显式外键 / SQL JOIN、或业务协同。
    pub relation: DataModelRelation,
    /// 置信度。
    pub confidence: Confidence,
    /// 源码位置文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 源码位置行号。
    pub line: u32,
    /// 源码列（仅列级 FK / SQL JOIN 存在）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_column: Option<String>,
    /// 目标列（仅列级 FK / SQL JOIN 存在）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_column: Option<String>,
    /// 业务协同的触发函数与精确位置列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<DataEdgeEvidence>,
    /// 同事务共写的事务入口函数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_entry: Option<String>,
}

/// 数据模型完整投影。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataModelView {
    /// 本次投影的模式(回显,便于宿主确认口径)。
    pub mode: DataViewMode,
    /// 归一化后的作用域(回显)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 本次焦点表(Erd 自动选择或显式指定;所有权模式下只在显式给出时存在)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_table: Option<NodeId>,
    /// 本次生效的 ERD 跳数(收敛后)。
    pub erd_hops: usize,
    /// 汇总(过滤后、限量前)。
    pub summary: DataModelSummary,
    /// 读/写方业务容器(Ownership 才有内容)。
    pub containers: Vec<DataContainer>,
    /// 表卡片(Ownership 限量后 / Erd 切片)。
    pub tables: Vec<DataTableNode>,
    /// 读写方节点(Ownership 才有内容)。
    pub parties: Vec<DataPartyNode>,
    /// 输出边,带读/写处与外键定义处位置。
    pub edges: Vec<DataModelEdge>,
    /// 输出是否被预算截断。
    pub truncated: bool,
    /// 过滤后、限量前的表总数。
    pub total_count: usize,
    /// 空结果/焦点缺失/截断时的口径说明(确定性顺序)。
    pub hints: Vec<String>,
}

/// 读/写方节点(视图内部模型)。
#[derive(Debug, Clone)]
struct Party {
    id: NodeId,
    label: String,
    kind: NodeKind,
    file: String,
    line: u32,
    group: String,
    /// 触发这条参与关系的读/写边:位置与置信度都以它为准(同一定义多处读写时保留最靠前的一条)。
    edge: Option<Edge>,
}

impl Party {
    /// 读/写发生处所在文件(边没写文件时退回定义文件)。
    fn site_file(&self) -> String {
        self.edge
            .as_ref()
            .and_then(|edge| edge.file.clone())
            .unwrap_or_else(|| self.file.clone())
    }

    /// 读/写发生处的行号(边没有有效行号时退回定义行)。
    fn site_line(&self) -> u32 {
        self.edge
            .as_ref()
            .map(|edge| edge.line)
            .filter(|line| *line > 0)
            .unwrap_or(self.line)
    }

    /// 真实边的置信度:不把 `INFERRED` 的读写伪装成 AST 直接抽取。
    fn confidence(&self) -> Confidence {
        self.edge
            .as_ref()
            .map_or(Confidence::Extracted, |edge| edge.confidence)
    }
}

/// 表的中间状态(视图内部模型)。
#[derive(Debug)]
struct TableState {
    id: NodeId,
    label: String,
    file: String,
    line: u32,
    signature: Option<String>,
    columns: Vec<DataColumn>,
    column_count: usize,
    is_implicit: bool,
    readers: OrderedMap<NodeId, Party>,
    writers: OrderedMap<NodeId, Party>,
    writer_groups: OrderedSet<String>,
    reader_groups: OrderedSet<String>,
    foreign_key_out_count: usize,
    foreign_key_in_count: usize,
}

impl TableState {
    /// 写入分组数:0 = 只读/未被写,1 = 单域持有,≥2 = 多域共写。
    fn writer_group_count(&self) -> usize {
        self.writer_groups.len()
    }

    /// 是否多域共写(隐式表也保留这条风险)。
    fn is_shared_write(&self) -> bool {
        self.writer_group_count() >= 2
    }

    /// 所有权结论(优先级见模块文档)。
    fn status(&self) -> TableOwnershipStatus {
        if self.is_implicit {
            TableOwnershipStatus::ImplicitOnly
        } else if self.is_shared_write() {
            TableOwnershipStatus::SharedWrite
        } else if self.writer_group_count() == 1 {
            TableOwnershipStatus::SingleOwner
        } else {
            TableOwnershipStatus::ReadOnly
        }
    }

    /// 中心度:读 + 写 + 双向外键。
    fn degree(&self) -> usize {
        self.readers.len()
            + self.writers.len()
            + self.foreign_key_out_count
            + self.foreign_key_in_count
    }

    /// 输出排序的风险权重(越小越先出现)。
    fn risk_rank(&self) -> u8 {
        if self.is_shared_write() {
            0
        } else if self.is_implicit {
            1
        } else if self.writer_group_count() == 1 {
            2
        } else if !self.readers.is_empty() {
            3
        } else {
            // 只有定义、没有任何读写的"死表":诚实排在最后,而不是藏起来。
            4
        }
    }
}

/// 焦点表的解析结果。
#[derive(Debug, Default)]
struct Focus {
    /// 归一化并落在候选池里的焦点表。
    id: Option<NodeId>,
    /// 解析失败时的口径说明(带候选建议)。
    hints: Vec<String>,
    /// 显式指定但解析/命中失败(调用方应返回空投影)。
    failed: bool,
}

/// 一次投影的准备结果(收集 + 过滤完成后)。
#[derive(Debug)]
struct Prepared {
    mode: DataViewMode,
    scope: Option<String>,
    hops: usize,
    limit: usize,
    shared_writes_only: bool,
    focus: Focus,
    tables: OrderedMap<NodeId, TableState>,
    filtered: OrderedSet<NodeId>,
    foreign_keys: Vec<DataModelEdge>,
    /// SQL JOIN 与业务协同边（仅 v2 统一投影填充）。
    extra_relations: Vec<DataModelEdge>,
}

/// 从图内流程事实取出的数据 schema 侧信息（不重读源码）。
#[derive(Debug, Default)]
struct ExtractedData {
    columns: BTreeMap<String, Vec<DataColumnFact>>,
    relations: Vec<DataRelationFact>,
}

impl ExtractedData {
    fn from_graph(graph: &Graph) -> Self {
        let mut extracted = Self::default();
        let Some(flow) = graph.flow_index.as_ref() else {
            return extracted;
        };
        for facts in flow.files.values() {
            for column in &facts.data_columns {
                extracted
                    .columns
                    .entry(column.table.clone())
                    .or_default()
                    .push(column.clone());
            }
            extracted
                .relations
                .extend(facts.data_relations.iter().cloned());
        }
        extracted.relations.sort();
        extracted.relations.dedup();
        for columns in extracted.columns.values_mut() {
            columns.sort_by(|a, b| a.ordinal.cmp(&b.ordinal).then_with(|| a.name.cmp(&b.name)));
            columns.dedup_by(|a, b| a.ordinal == b.ordinal && a.name == b.name);
        }
        extracted
    }

    fn binding(
        &self,
        kind: DataRelationKind,
        src: &str,
        dst: &str,
        file: Option<&str>,
        line: u32,
    ) -> (Option<String>, Option<String>) {
        let matches = |fact: &&DataRelationFact| {
            fact.kind == kind
                && fact.src_table == src
                && fact.dst_table == dst
                && fact.source_column.is_some()
        };
        let exact = self
            .relations
            .iter()
            .filter(matches)
            .find(|fact| fact.line == line && file.is_none_or(|file| fact.file == file));
        exact
            .or_else(|| {
                self.relations
                    .iter()
                    .filter(matches)
                    .find(|fact| fact.line == line)
            })
            .or_else(|| self.relations.iter().find(matches))
            .map_or((None, None), |fact| {
                (fact.source_column.clone(), fact.target_column.clone())
            })
    }
}

/// 计算数据模型投影。
///
/// 流水线:收集表定义 → 挂读/写方 → 收集外键 → 过滤(filters / scope /
/// shared_writes_only / focus_table)→ 稳定排序 → 限量 → 投影容器/参与方/边。
///
/// `scope` 的口径:表的**定义位置**或任一**读/写方位置**的 `file`/`group_of(file)`
/// 以该前缀开头即命中 —— 只看定义会让"在别的模块被读写的表"消失,只看读写方又会漏掉
/// 只有 DDL 的表,两者都是数据模型视图要展示的事实。
pub fn data_model_view(graph: &Graph, options: &DataModelOptions) -> DataModelView {
    data_model_view_impl(graph, None, options, false)
}

/// v2 统一数据模型投影入口：外键 + SQL JOIN + 业务协同三档关联。
///
/// `effects` 为 `None`（例如旧图没有流程摘要）时仍输出列、外键与 SQL JOIN，
/// 同事务共写无从核实则只保留图内可证的 co_access；`spec` 预留给宿主域上下文。
pub fn data_model_view_with_context(
    graph: &Graph,
    effects: Option<&EffectSummaryTable>,
    _spec: Option<&ArchSpec>,
    options: &DataModelOptions,
) -> DataModelView {
    data_model_view_impl(graph, effects, options, true)
}

fn data_model_view_impl(
    graph: &Graph,
    effects: Option<&EffectSummaryTable>,
    options: &DataModelOptions,
    enriched: bool,
) -> DataModelView {
    let graph = canonical_graph(graph);
    let scope = normalize_scope(options.scope.as_deref());
    let hops = options.clamped_hops();
    let extracted = ExtractedData::from_graph(&graph);
    let mut tables = collect_tables(&graph, options, &extracted);
    if tables.is_empty() {
        // 一个表都收不到:分开说清"本仓库没有数据库模型"与"全被过滤器排除了"。
        let hidden = graph
            .nodes()
            .any(|node| node.kind == NodeKind::DbTable && table_label_from_id(&node.id).is_some());
        let hint = if hidden {
            HIDDEN_TABLES_HINT
        } else {
            EMPTY_GRAPH_HINT
        };
        return empty_view(options.mode, scope, hops, vec![hint.to_string()]);
    }
    attach_parties(&graph, options, &mut tables);
    let mut foreign_keys = collect_foreign_keys(&graph, options, &mut tables, &extracted);
    let extra_relations = if enriched {
        collect_extra_relations(&graph, effects, options, &tables, &extracted, &foreign_keys)
    } else {
        Vec::new()
    };
    let filtered = filter_tables(&tables, options, scope.as_deref());
    let focus = resolve_focus(&graph, &tables, &filtered, options.focus_table.as_deref());
    sort_edges(&mut foreign_keys);
    let prepared = Prepared {
        mode: options.mode,
        scope,
        hops,
        limit: options.clamped_limit(),
        shared_writes_only: options.shared_writes_only,
        focus,
        tables,
        filtered,
        foreign_keys,
        extra_relations,
    };
    match prepared.mode {
        DataViewMode::Ownership => ownership_view(&prepared),
        DataViewMode::Erd => erd_view(&prepared),
    }
}

/// 一个表节点都没有时的口径说明(诚实空态)。
const EMPTY_GRAPH_HINT: &str = "当前工作区没有扫描到数据库表:支持 .sql DDL/迁移、Diesel schema.rs、\
Prisma .prisma、SQLAlchemy 模型与源码嵌入式 SQL 的读写;索引时需要制品提取器(data)参与。";

/// 有表节点、但全被 `filters` 排除时的口径说明。
const HIDDEN_TABLES_HINT: &str = "索引里扫描到了数据库表,但全部被 filters 排除(例如 hide_tests);\
请放宽过滤条件后重试。";

// ---------------------------------------------------------------------------
// 收集阶段
// ---------------------------------------------------------------------------

/// 收集规范表节点(只认 `table:` 前缀,派生不出展示名的保守跳过)。
fn collect_tables(
    graph: &Graph,
    options: &DataModelOptions,
    extracted: &ExtractedData,
) -> OrderedMap<NodeId, TableState> {
    let mut tables = OrderedMap::new();
    for node in graph.nodes() {
        if node.kind != NodeKind::DbTable || !options.filters.allows_node(node) {
            continue;
        }
        let Some(label) = table_label_from_id(&node.id) else {
            continue;
        };
        let is_implicit = node.signature.as_deref() == Some(IMPLICIT_TABLE_SIGNATURE);
        let (columns, column_count) = if is_implicit {
            (Vec::new(), 0)
        } else if let Some(facts) = extracted
            .columns
            .get(&node.id)
            .filter(|facts| !facts.is_empty())
        {
            let total = facts
                .iter()
                .map(|fact| fact.total_columns as usize)
                .max()
                .unwrap_or(facts.len())
                .max(facts.len());
            let columns = facts
                .iter()
                .map(|fact| DataColumn {
                    name: fact.name.clone(),
                    ty: fact.ty.clone(),
                    primary_key: fact.primary_key,
                    foreign_key: fact.foreign_key,
                })
                .collect();
            (columns, total)
        } else {
            parse_signature_columns(node.signature.as_deref())
        };
        tables.insert(
            node.id.clone(),
            TableState {
                id: node.id.clone(),
                label,
                file: node.file.clone(),
                line: node.line,
                signature: node.signature.clone(),
                columns,
                column_count,
                is_implicit,
                readers: OrderedMap::new(),
                writers: OrderedMap::new(),
                writer_groups: OrderedSet::new(),
                reader_groups: OrderedSet::new(),
                foreign_key_out_count: 0,
                foreign_key_in_count: 0,
            },
        );
    }
    tables
}

/// 旧图没有结构化列事实时，从签名文本只读回退解析 `name: type PK/FK`。
fn parse_signature_columns(signature: Option<&str>) -> (Vec<DataColumn>, usize) {
    let Some(text) = signature.map(str::trim).filter(|text| !text.is_empty()) else {
        return (Vec::new(), 0);
    };
    let mut columns = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut push = |item: &str| {
        let item = item.trim().trim_end_matches("(+N 列)").trim();
        if item.is_empty() || item.starts_with('+') {
            return;
        }
        let (head, mut flags) = item.split_once(": ").unwrap_or((item, ""));
        if flags.is_empty() {
            // 形如 `name: type PK FK` 已在 head 里拆开；只处理尾部标记。
            let parts: Vec<&str> = item.split_whitespace().collect();
            let marker = parts
                .iter()
                .rposition(|part| *part != "PK" && *part != "FK");
            if let Some(index) = marker {
                flags = "";
                let _ = index;
            }
        }
        let (ty, tail) = if let Some((ty, rest)) = flags.rsplit_once(" PK") {
            (ty.trim().to_string(), format!("PK{rest}"))
        } else if let Some((ty, rest)) = flags.rsplit_once(" FK") {
            (ty.trim().to_string(), format!("FK{rest}"))
        } else {
            (flags.trim().to_string(), String::new())
        };
        let (ty, mut tail) = if let Some((ty, rest)) = ty.rsplit_once(" PK") {
            (ty.trim().to_string(), format!("PK {rest}"))
        } else if let Some((ty, rest)) = ty.rsplit_once(" FK") {
            (ty.trim().to_string(), format!("FK {rest}"))
        } else {
            (ty, tail)
        };
        tail.push_str("");
        columns.push(DataColumn {
            name: head.trim().to_string(),
            ty,
            primary_key: tail.contains("PK"),
            foreign_key: tail.contains("FK") || item.ends_with(" FK"),
        });
    };
    for (index, ch) in text.char_indices() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    push(&text[start..]);
    let count = columns.len();
    (columns, count)
}

/// 挂上读写方:只认真实 `reads_table`/`writes_table` 边,参与方必须是普通节点。
///
/// 边来自 [`canonical_graph`](crate::domain::shared::graph_util::canonical_graph) 的稳定排序,所以同一参与方对同一表的
/// 多次读写里,**最靠前**的 `file:line` 会先入表并被保留(对外 `site_line` 即它)。
fn attach_parties(
    graph: &Graph,
    options: &DataModelOptions,
    tables: &mut OrderedMap<NodeId, TableState>,
) {
    for edge in graph.edges() {
        if !options.filters.allows_edge(edge) || edge.src == edge.dst {
            continue;
        }
        let side = match edge.relation {
            Relation::ReadsTable => DataPartySide::Reader,
            Relation::WritesTable => DataPartySide::Writer,
            _ => continue,
        };
        let Some(party) = party_of(graph, options, edge) else {
            continue;
        };
        let Some(table) = tables.get_mut(&edge.dst) else {
            continue;
        };
        let group = party.group.clone();
        match side {
            DataPartySide::Reader => {
                table.readers.entry(party.id.clone()).or_insert(party);
                table.reader_groups.insert(group);
            }
            DataPartySide::Writer => {
                table.writers.entry(party.id.clone()).or_insert(party);
                table.writer_groups.insert(group);
            }
        }
    }
}

/// 收集两端都是已知表的外键边并回填出入度。
///
/// 端点不是过滤后的表(被 `filters` 排除)时整条边跳过:外键两端都得能核实。
fn collect_foreign_keys(
    graph: &Graph,
    options: &DataModelOptions,
    tables: &mut OrderedMap<NodeId, TableState>,
    extracted: &ExtractedData,
) -> Vec<DataModelEdge> {
    let mut foreign_keys = Vec::new();
    for edge in graph.edges() {
        if edge.relation != Relation::ForeignKey
            || !options.filters.allows_edge(edge)
            || edge.src == edge.dst
        {
            continue;
        }
        if !tables.contains_key(&edge.src) || !tables.contains_key(&edge.dst) {
            continue;
        }
        if let Some(child) = tables.get_mut(&edge.src) {
            child.foreign_key_out_count += 1;
        }
        if let Some(parent) = tables.get_mut(&edge.dst) {
            parent.foreign_key_in_count += 1;
        }
        let mut projected = data_edge(edge);
        let (source_column, target_column) = extracted.binding(
            DataRelationKind::ForeignKey,
            &edge.src,
            &edge.dst,
            edge.file.as_deref(),
            edge.line,
        );
        projected.source_column = source_column;
        projected.target_column = target_column;
        foreign_keys.push(projected);
    }
    sort_edges(&mut foreign_keys);
    foreign_keys.dedup();
    foreign_keys
}

/// v2 附加关系：SQL JOIN 列级实线 + 业务协同（同事务共写 > 同函数共读写）。
fn collect_extra_relations(
    graph: &Graph,
    effects: Option<&EffectSummaryTable>,
    options: &DataModelOptions,
    tables: &OrderedMap<NodeId, TableState>,
    extracted: &ExtractedData,
    foreign_keys: &[DataModelEdge],
) -> Vec<DataModelEdge> {
    let _ = options;
    let mut edges: Vec<DataModelEdge> = Vec::new();
    let mut explicit_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for edge in foreign_keys {
        explicit_pairs.insert(ordered_pair(&edge.src, &edge.dst));
    }
    for fact in &extracted.relations {
        if fact.kind != DataRelationKind::SqlJoin
            || fact.src_table == fact.dst_table
            || !tables.contains_key(&fact.src_table)
            || !tables.contains_key(&fact.dst_table)
        {
            continue;
        }
        explicit_pairs.insert(ordered_pair(&fact.src_table, &fact.dst_table));
        edges.push(DataModelEdge {
            src: fact.src_table.clone(),
            dst: fact.dst_table.clone(),
            relation: DataModelRelation::SqlJoin,
            confidence: Confidence::Extracted,
            file: Some(fact.file.clone()),
            line: fact.line,
            source_column: fact.source_column.clone(),
            target_column: fact.target_column.clone(),
            evidence: Vec::new(),
            transaction_entry: None,
        });
    }
    sort_edges(&mut edges);
    edges.dedup();

    let noise_min_tables = 32usize;
    let filter_noise = tables.len() >= noise_min_tables;
    let noisy = |id: &str| -> bool {
        if !filter_noise {
            return false;
        }
        let Some(table) = tables.get(id) else {
            return false;
        };
        let name = table.label.to_ascii_lowercase();
        let log_like = name.ends_with("_log")
            || name.ends_with("_audit")
            || name.contains("audit_log")
            || name.ends_with("_events");
        (log_like && table.writer_groups.len() >= 2) || table.writer_groups.len() >= 4
    };

    let mut coop: BTreeMap<(String, String), Vec<DataEdgeEvidence>> = BTreeMap::new();
    let mut tx_entries: BTreeMap<(String, String), Vec<DataEdgeEvidence>> = BTreeMap::new();

    // 同事务共写：effects 摘要里同一事务原语作用域写 >=2 张表。
    if let Some(effects) = effects {
        for fn_id in effects.summaries.keys() {
            let items = effects.effects_for(fn_id);
            let has_tx = items.iter().any(|item| item.kind == EffectKind::TxBegin);
            if !has_tx {
                continue;
            }
            let mut written: BTreeSet<String> = BTreeSet::new();
            for item in &items {
                if item.kind != EffectKind::DbWrite {
                    continue;
                }
                let id = if tables.contains_key(&item.resource) {
                    item.resource.clone()
                } else if let Some(id) = table_id(
                    item.resource
                        .strip_prefix("table:")
                        .unwrap_or(&item.resource),
                ) {
                    id
                } else {
                    continue;
                };
                if tables.contains_key(&id) && !noisy(&id) {
                    written.insert(id);
                }
            }
            if written.len() < 2 {
                continue;
            }
            let label = graph
                .node(fn_id)
                .map_or_else(|| fn_id.clone(), |node| node.label.clone());
            let ids: Vec<String> = written.into_iter().collect();
            for i in 0..ids.len() {
                for j in i + 1..ids.len() {
                    let pair = ordered_pair(&ids[i], &ids[j]);
                    if explicit_pairs.contains(&pair) {
                        continue;
                    }
                    let site = evidence_site(tables, &pair.0, fn_id)
                        .or_else(|| evidence_site(tables, &pair.1, fn_id));
                    let Some((file, line)) = site else {
                        continue;
                    };
                    tx_entries.entry(pair).or_default().push(DataEdgeEvidence {
                        function: fn_id.clone(),
                        label: label.clone(),
                        file,
                        line,
                    });
                }
            }
        }
    }

    for (pair, entries) in &mut tx_entries {
        entries.sort();
        entries.dedup_by(|a, b| a.function == b.function);
        if entries.is_empty() {
            continue;
        }
        let first = &entries[0];
        edges.push(DataModelEdge {
            src: pair.0.clone(),
            dst: pair.1.clone(),
            relation: DataModelRelation::CoTransaction,
            confidence: Confidence::Inferred,
            file: Some(first.file.clone()),
            line: first.line,
            source_column: None,
            target_column: None,
            evidence: entries.clone(),
            transaction_entry: Some(first.function.clone()),
        });
    }

    // 同函数共读写：从真实 reads_table/writes_table 边按参与函数聚合多表共现。
    let mut by_function: BTreeMap<NodeId, BTreeMap<NodeId, (String, u32)>> = BTreeMap::new();
    for table in tables.values() {
        if noisy(&table.id) {
            continue;
        }
        for party in table.readers.values().chain(table.writers.values()) {
            let site = (party.site_file(), party.site_line());
            let entry = by_function.entry(party.id.clone()).or_default();
            let slot = entry
                .entry(table.id.clone())
                .or_insert_with(|| site.clone());
            if (site.0.as_str(), site.1) < (slot.0.as_str(), slot.1) {
                *slot = site;
            }
        }
    }
    for (fn_id, accessed) in &by_function {
        if accessed.len() < 2 {
            continue;
        }
        let ids: Vec<NodeId> = accessed.keys().cloned().collect();
        let label = graph
            .node(fn_id)
            .map_or_else(|| fn_id.clone(), |node| node.label.clone());
        for i in 0..ids.len() {
            for j in i + 1..ids.len() {
                let pair = ordered_pair(&ids[i], &ids[j]);
                if explicit_pairs.contains(&pair)
                    || tx_entries.contains_key(&pair)
                    || noisy(&pair.0)
                    || noisy(&pair.1)
                {
                    continue;
                }
                let (file, line) = accessed
                    .get(&ids[i])
                    .cloned()
                    .unwrap_or_else(|| (String::new(), 0));
                coop.entry(pair).or_default().push(DataEdgeEvidence {
                    function: fn_id.clone(),
                    label: label.clone(),
                    file,
                    line,
                });
            }
        }
    }
    for (pair, mut evidence) in coop {
        evidence.sort();
        evidence.dedup_by(|a, b| a.function == b.function);
        if evidence.is_empty() {
            continue;
        }
        let first = &evidence[0];
        edges.push(DataModelEdge {
            src: pair.0.clone(),
            dst: pair.1.clone(),
            relation: DataModelRelation::CoAccess,
            confidence: Confidence::Inferred,
            file: Some(first.file.clone()),
            line: first.line,
            source_column: None,
            target_column: None,
            evidence,
            transaction_entry: None,
        });
    }
    sort_edges(&mut edges);
    edges.dedup();
    edges
}

fn ordered_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

fn evidence_site(
    tables: &OrderedMap<NodeId, TableState>,
    table: &str,
    fn_id: &str,
) -> Option<(String, u32)> {
    let table = tables.get(table)?;
    table
        .writers
        .get(fn_id)
        .or_else(|| table.readers.get(fn_id))
        .map(|party| (party.site_file(), party.site_line()))
}

// ---------------------------------------------------------------------------
// 过滤与汇总
// ---------------------------------------------------------------------------

/// 过滤后的候选表集合(`limit` 不在这里生效)。
///
/// `shared_writes_only` 在两种模式都生效:Ownership 只留共写表,Erd 把邻域限定在
/// 共写表之间 —— 这样同一个过滤参数不会在模式切换时悄悄改变语义。
fn filter_tables(
    tables: &OrderedMap<NodeId, TableState>,
    options: &DataModelOptions,
    scope: Option<&str>,
) -> OrderedSet<NodeId> {
    let mut filtered = OrderedSet::new();
    for (id, table) in tables {
        if options.shared_writes_only && !table.is_shared_write() {
            continue;
        }
        if let Some(scope) = scope
            && !table_in_scope(table, scope)
        {
            continue;
        }
        filtered.insert(id.clone());
    }
    filtered
}

/// 作用域命中:定义位置或任一读/写方位置的前缀。
fn table_in_scope(table: &TableState, scope: &str) -> bool {
    if path_in_scope(&table.file, scope) || path_in_scope(&group_of(&table.file), scope) {
        return true;
    }
    table
        .readers
        .values()
        .chain(table.writers.values())
        .any(|party| path_in_scope(&party.file, scope) || path_in_scope(&party.group, scope))
}

/// 汇总(过滤后、限量前)。
fn summarize(
    tables: &OrderedMap<NodeId, TableState>,
    filtered: &OrderedSet<NodeId>,
    foreign_keys: &[DataModelEdge],
    extra_relations: &[DataModelEdge],
) -> DataModelSummary {
    let mut summary = DataModelSummary {
        total_tables: filtered.len(),
        ..DataModelSummary::default()
    };
    for id in filtered {
        let Some(table) = tables.get(id) else {
            continue;
        };
        match table.status() {
            TableOwnershipStatus::SingleOwner => summary.single_owner_count += 1,
            TableOwnershipStatus::ReadOnly => summary.read_only_count += 1,
            // 共写与隐式两条风险按维度各自计数(见下),避免状态互斥吞掉其中一条。
            TableOwnershipStatus::SharedWrite | TableOwnershipStatus::ImplicitOnly => {}
        }
        if table.is_shared_write() {
            summary.shared_write_count += 1;
        }
        if table.is_implicit {
            summary.implicit_count += 1;
        }
    }
    summary.foreign_key_count = foreign_keys
        .iter()
        .filter(|edge| filtered.contains(&edge.src) && filtered.contains(&edge.dst))
        .count();
    for edge in extra_relations {
        if !filtered.contains(&edge.src) || !filtered.contains(&edge.dst) {
            continue;
        }
        match edge.relation {
            DataModelRelation::SqlJoin => summary.sql_join_count += 1,
            DataModelRelation::CoTransaction => summary.co_transaction_count += 1,
            DataModelRelation::CoAccess => summary.co_access_count += 1,
            _ => {}
        }
    }
    summary
}

// ---------------------------------------------------------------------------
// 焦点表
// ---------------------------------------------------------------------------

/// 把 `table:orders`/`orders` 归一到规范表 ID。
///
/// 带路径/通配等不可能出现在物理表名里的字符直接判为无法归一(否则 `db/**.sql`
/// 会被 [`table_id`] 按点号拆成 `table:sql`,给出一个"看起来归一成功"的假焦点)。
fn normalize_focus(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let name = trimmed.strip_prefix(TABLE_ID_PREFIX).unwrap_or(trimmed);
    if name
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | '*' | '?' | ':' | '=' | ','))
    {
        return None;
    }
    table_id(name)
}

/// 解析焦点表:显式指定就只认它;未指定时 Erd 模式稍后确定性自动选。
///
/// 三种失败各自说清原因,绝不静默换表:归一化不了、图里根本没有、被过滤条件排除。
fn resolve_focus(
    graph: &Graph,
    tables: &OrderedMap<NodeId, TableState>,
    filtered: &OrderedSet<NodeId>,
    requested: Option<&str>,
) -> Focus {
    let Some(raw) = requested.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Focus::default();
    };
    let mut focus = Focus::default();
    let Some(id) = normalize_focus(raw) else {
        focus.failed = true;
        focus.hints.push(format!(
            "焦点表 `{raw}` 无法归一为规范表 ID;请用 `table:<name>` 或裸物理表名(字母数字/下划线)。"
        ));
        return focus;
    };
    if filtered.contains(&id) {
        focus.id = Some(id);
        return focus;
    }
    focus.failed = true;
    if tables.contains_key(&id) {
        focus.hints.push(format!(
            "焦点表 {id} 存在,但被 scope/shared_writes_only 排除;请放宽过滤条件后重试。"
        ));
    } else {
        focus.hints.extend(missing_focus_hints(graph, &id));
    }
    focus
}

/// 焦点表不在候选池时的说明:区分"图里根本没有"与"被过滤器排除"。
fn missing_focus_hints(graph: &Graph, id: &str) -> Vec<String> {
    if graph
        .node(id)
        .is_some_and(|node| node.kind == NodeKind::DbTable)
    {
        return vec![format!(
            "焦点表 {id} 存在,但被 filters/scope/shared_writes_only 排除;请放宽过滤条件后重试。"
        )];
    }
    let mut tables: Vec<&Node> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::DbTable && table_label_from_id(&node.id).is_some())
        .collect();
    tables.sort_by(|left, right| left.id.cmp(&right.id));
    let mut hints = vec![format!(
        "焦点表 {id} 不在索引里;当前图共有 {} 张表。",
        tables.len()
    )];
    let token = id.strip_prefix(TABLE_ID_PREFIX).unwrap_or(id);
    let mut related: Vec<&str> = tables
        .iter()
        .filter(|node| node.id.contains(token) || node.label.to_ascii_lowercase().contains(token))
        .map(|node| node.id.as_str())
        .take(5)
        .collect();
    if related.is_empty() {
        related = tables.iter().take(5).map(|node| node.id.as_str()).collect();
    }
    if !related.is_empty() {
        hints.push(format!("可选表: {}", related.join(", ")));
    }
    hints
}

/// 未指定焦点表时的确定性选择:共写风险 > 写入分组数 > 中心度 > ID。
fn auto_focus(
    tables: &OrderedMap<NodeId, TableState>,
    pool: &OrderedSet<NodeId>,
) -> Option<NodeId> {
    let mut candidates: Vec<&TableState> = pool.iter().filter_map(|id| tables.get(id)).collect();
    candidates.sort_by(|left, right| {
        right
            .is_shared_write()
            .cmp(&left.is_shared_write())
            .then_with(|| right.writer_group_count().cmp(&left.writer_group_count()))
            .then_with(|| right.degree().cmp(&left.degree()))
            .then_with(|| left.id.cmp(&right.id))
    });
    candidates.first().map(|table| table.id.clone())
}

// ---------------------------------------------------------------------------
// Ownership 投影
// ---------------------------------------------------------------------------

/// 所有权模式:过滤后按风险/中心度排序,再限量输出表 + 参与方 + 边。
fn ownership_view(prepared: &Prepared) -> DataModelView {
    // 显式焦点把所有权视图收敛成"单表所有权查询"(MCP query_tables 单表口径)。
    let universe: OrderedSet<NodeId> = match &prepared.focus.id {
        Some(id) => prepared
            .filtered
            .iter()
            .filter(|candidate| *candidate == id)
            .cloned()
            .collect(),
        None if prepared.focus.failed => OrderedSet::new(),
        None => prepared.filtered.clone(),
    };
    let summary = summarize(
        &prepared.tables,
        &universe,
        &prepared.foreign_keys,
        &prepared.extra_relations,
    );
    let mut view = base_view(prepared, summary, universe.len());
    if universe.is_empty() {
        return view;
    }
    let mut selected: Vec<&TableState> = universe
        .iter()
        .filter_map(|id| prepared.tables.get(id))
        .collect();
    selected.sort_by(|left, right| {
        left.risk_rank()
            .cmp(&right.risk_rank())
            .then_with(|| right.degree().cmp(&left.degree()))
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut truncated = selected.len() > prepared.limit;
    selected.truncate(prepared.limit);
    let kept: OrderedSet<NodeId> = selected.iter().map(|table| table.id.clone()).collect();

    view.focus_table = prepared.focus.id.clone();
    view.tables = selected.iter().map(|table| table_node(table, 0)).collect();
    let mut edges: Vec<DataModelEdge> = Vec::new();
    for table in &selected {
        edges.extend(read_write_edges(table));
    }
    edges.extend(
        prepared
            .foreign_keys
            .iter()
            .chain(prepared.extra_relations.iter())
            .filter(|edge| kept.contains(&edge.src) && kept.contains(&edge.dst))
            .cloned(),
    );
    sort_edges(&mut edges);
    edges.dedup();
    if edges.len() > MAX_DATA_EDGES {
        edges.truncate(MAX_DATA_EDGES);
        truncated = true;
    }
    view.parties = parties_for(&prepared.tables, &edges);
    view.containers = containers_for(&view.tables, &view.parties, &edges);
    if truncated {
        view.hints.push(format!(
            "结果已到 limit({});共 {} 张匹配的表;请用 scope/shared_writes_only 缩小范围或提高 limit。",
            prepared.limit, view.total_count
        ));
    }
    view.truncated = truncated;
    view.edges = edges;
    view
}

/// 一张表的 `reads_table`/`writes_table` 输出边(带读/写处位置)。
fn read_write_edges(table: &TableState) -> Vec<DataModelEdge> {
    let mut edges = Vec::new();
    for candidate in [
        (DataPartySide::Reader, &table.readers),
        (DataPartySide::Writer, &table.writers),
    ] {
        let (side, parties) = candidate;
        let relation = match side {
            DataPartySide::Reader => Relation::ReadsTable,
            DataPartySide::Writer => Relation::WritesTable,
        };
        for party in parties.values() {
            edges.push(DataModelEdge {
                src: party.id.clone(),
                dst: table.id.clone(),
                relation: match relation {
                    Relation::ReadsTable => DataModelRelation::ReadsTable,
                    _ => DataModelRelation::WritesTable,
                },
                confidence: party.confidence(),
                file: Some(party.site_file()),
                line: party.site_line(),
                source_column: None,
                target_column: None,
                evidence: Vec::new(),
                transaction_entry: None,
            });
        }
    }
    edges
}

// ---------------------------------------------------------------------------
// ERD 投影
// ---------------------------------------------------------------------------

/// 局部聚合 ERD:焦点 + 1–2 跳无向外键邻域切片,只输出切片内的表与外键。
fn erd_view(prepared: &Prepared) -> DataModelView {
    // summary 用候选池口径(限量前),切片大小看 tables.len()。
    let universe: OrderedSet<NodeId> = if prepared.focus.failed {
        OrderedSet::new()
    } else {
        prepared.filtered.clone()
    };
    let summary = summarize(
        &prepared.tables,
        &universe,
        &prepared.foreign_keys,
        &prepared.extra_relations,
    );
    let mut view = base_view(prepared, summary, universe.len());
    if universe.is_empty() {
        return view;
    }
    let focus_id = match prepared.focus.id.clone() {
        Some(id) => id,
        None => match auto_focus(&prepared.tables, &universe) {
            Some(id) => id,
            None => return view,
        },
    };
    let slice = erd_slice(
        &universe,
        &prepared.foreign_keys,
        &focus_id,
        prepared.hops,
        prepared.limit,
    );
    if slice.tables.is_empty() {
        return view;
    }
    let mut truncated = slice.cut;
    let mut edges = slice.edges;
    if edges.len() > MAX_DATA_EDGES {
        edges.truncate(MAX_DATA_EDGES);
        truncated = true;
    }
    view.focus_table = Some(focus_id);
    view.tables = slice
        .tables
        .iter()
        .filter_map(|(id, hop)| prepared.tables.get(id).map(|table| table_node(table, *hop)))
        .collect();
    view.edges = edges;
    if truncated {
        view.hints.push(format!(
            "{} 跳内可达的表多于 limit({});请降低 erd_hops、用 scope 缩小范围或提高 limit。",
            prepared.hops, prepared.limit
        ));
    }
    view.truncated = truncated;
    view
}

/// ERD 切片结果。
#[derive(Debug, Default)]
struct ErdSlice {
    /// (表 ID, 与焦点的跳数),按 (跳数, ID) 排序。
    tables: Vec<(NodeId, usize)>,
    /// 切片内的外键边(方向仍是子表 → 父表)。
    edges: Vec<DataModelEdge>,
    /// 是否因为 `limit` 截掉了跳内可达的表。
    cut: bool,
}

/// 围绕焦点做无向外键展开,并按 `limit` 预算截断。
///
/// 邻域扩展按无向处理(父表也能展开到子表),但输出边沿用图里的 `子表 → 父表` 方向。
fn erd_slice(
    pool: &OrderedSet<NodeId>,
    foreign_keys: &[DataModelEdge],
    focus: &str,
    hops: usize,
    limit: usize,
) -> ErdSlice {
    let mut adjacency: OrderedMap<&str, OrderedSet<&str>> = OrderedMap::new();
    for edge in foreign_keys {
        if !pool.contains(&edge.src) || !pool.contains(&edge.dst) {
            continue;
        }
        adjacency
            .entry(edge.src.as_str())
            .or_default()
            .insert(edge.dst.as_str());
        adjacency
            .entry(edge.dst.as_str())
            .or_default()
            .insert(edge.src.as_str());
    }

    let mut visited: OrderedMap<NodeId, usize> = OrderedMap::new();
    visited.insert(focus.to_string(), 0);
    let mut frontier: Vec<NodeId> = vec![focus.to_string()];
    let mut cut = false;
    for hop in 1..=hops {
        let mut next: OrderedSet<NodeId> = OrderedSet::new();
        for id in &frontier {
            if let Some(neighbors) = adjacency.get(id.as_str()) {
                for neighbor in neighbors {
                    if !visited.contains_key(*neighbor) {
                        next.insert((*neighbor).to_string());
                    }
                }
            }
        }
        if next.is_empty() {
            break;
        }
        let mut entered: Vec<NodeId> = Vec::new();
        for id in next {
            if visited.len() >= limit {
                cut = true;
                break;
            }
            visited.insert(id.clone(), hop);
            entered.push(id);
        }
        if cut {
            break;
        }
        frontier = entered;
    }

    let mut tables: Vec<(NodeId, usize)> =
        visited.iter().map(|(id, hop)| (id.clone(), *hop)).collect();
    tables.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    let mut edges: Vec<DataModelEdge> = foreign_keys
        .iter()
        .filter(|edge| visited.contains_key(&edge.src) && visited.contains_key(&edge.dst))
        .cloned()
        .collect();
    sort_edges(&mut edges);
    edges.dedup();
    ErdSlice { tables, edges, cut }
}

// ---------------------------------------------------------------------------
// 投影共用
// ---------------------------------------------------------------------------

/// 表卡片投影。
fn table_node(table: &TableState, hop: usize) -> DataTableNode {
    let columns_summary = table
        .signature
        .as_deref()
        .filter(|signature| *signature != IMPLICIT_TABLE_SIGNATURE)
        .map(str::to_string);
    DataTableNode {
        id: table.id.clone(),
        label: table.label.clone(),
        ownership_status: table.status(),
        file: table.file.clone(),
        line: table.line,
        signature: table.signature.clone(),
        columns_summary,
        columns: table.columns.clone(),
        column_count: table.column_count,
        is_implicit: table.is_implicit,
        is_shared_write: table.is_shared_write(),
        read_count: table.readers.len(),
        write_count: table.writers.len(),
        writer_groups: table.writer_groups.iter().cloned().collect(),
        reader_groups: table.reader_groups.iter().cloned().collect(),
        foreign_key_out_count: table.foreign_key_out_count,
        foreign_key_in_count: table.foreign_key_in_count,
        degree: table.degree(),
        hop,
        container_id: format!("container:{}", group_of(&table.file)),
        group: group_of(&table.file),
    }
}

/// 由输出边反推读写方节点(没有边就没有参与方),跨表去重。
fn parties_for(
    tables: &OrderedMap<NodeId, TableState>,
    edges: &[DataModelEdge],
) -> Vec<DataPartyNode> {
    let mut parties: OrderedMap<(DataPartySide, NodeId), DataPartyNode> = OrderedMap::new();
    for edge in edges {
        let (side, party) = match edge.relation {
            DataModelRelation::ReadsTable => (
                DataPartySide::Reader,
                tables
                    .get(&edge.dst)
                    .and_then(|table| table.readers.get(&edge.src)),
            ),
            DataModelRelation::WritesTable => (
                DataPartySide::Writer,
                tables
                    .get(&edge.dst)
                    .and_then(|table| table.writers.get(&edge.src)),
            ),
            _ => continue,
        };
        let Some(party) = party else {
            continue;
        };
        parties
            .entry((side, party.id.clone()))
            .or_insert_with(|| DataPartyNode {
                side,
                container_id: format!("container:{}", party.group),
                id: party.id.clone(),
                label: party.label.clone(),
                kind: party.kind,
                file: party.file.clone(),
                line: party.line,
                site_line: party.site_line(),
            });
    }
    let mut parties: Vec<DataPartyNode> = parties.into_values().collect();
    parties.sort_by(|left, right| {
        left.side
            .cmp(&right.side)
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });
    parties
}

/// 容器聚合的中间状态:读表、写表与参与方集合。
#[derive(Debug, Default)]
struct ContainerAcc<'a> {
    reads: OrderedSet<&'a str>,
    writes: OrderedSet<&'a str>,
    parties: OrderedSet<&'a str>,
}

/// 由输出边反推业务容器(读/写侧合并成同一容器)。
fn containers_for(
    tables: &[DataTableNode],
    parties: &[DataPartyNode],
    edges: &[DataModelEdge],
) -> Vec<DataContainer> {
    let groups: OrderedMap<&str, String> = parties
        .iter()
        .map(|party| (party.id.as_str(), group_of(&party.file)))
        .collect();
    let mut acc: OrderedMap<&str, ContainerAcc<'_>> = OrderedMap::new();
    for edge in edges {
        let (DataModelRelation::ReadsTable | DataModelRelation::WritesTable) = edge.relation else {
            continue;
        };
        let Some(group) = groups.get(edge.src.as_str()) else {
            continue;
        };
        let bucket = acc.entry(group.as_str()).or_default();
        bucket.parties.insert(edge.src.as_str());
        match edge.relation {
            DataModelRelation::ReadsTable => {
                bucket.reads.insert(edge.dst.as_str());
            }
            DataModelRelation::WritesTable => {
                bucket.writes.insert(edge.dst.as_str());
            }
            _ => {}
        }
    }
    let shared: OrderedSet<&str> = tables
        .iter()
        .filter(|table| table.is_shared_write)
        .map(|table| table.id.as_str())
        .collect();
    let mut containers: Vec<DataContainer> = acc
        .into_iter()
        .map(|(path, bucket)| {
            let all: OrderedSet<&str> = bucket.reads.union(&bucket.writes).copied().collect();
            DataContainer {
                id: format!("container:{path}"),
                label: label_of_group(path),
                path: path.to_string(),
                table_count: all.len(),
                read_table_count: bucket.reads.len(),
                write_table_count: bucket.writes.len(),
                shared_write_count: bucket.writes.intersection(&shared).count(),
                party_count: bucket.parties.len(),
            }
        })
        .collect();
    containers.sort_by(|left, right| left.path.cmp(&right.path));
    containers
}

/// 一条图边 → 输出边。
fn data_edge(edge: &Edge) -> DataModelEdge {
    let relation = match edge.relation {
        Relation::ReadsTable => DataModelRelation::ReadsTable,
        Relation::WritesTable => DataModelRelation::WritesTable,
        _ => DataModelRelation::ForeignKey,
    };
    DataModelEdge {
        src: edge.src.clone(),
        dst: edge.dst.clone(),
        relation,
        confidence: edge.confidence,
        file: edge.file.clone(),
        line: edge.line,
        source_column: None,
        target_column: None,
        evidence: Vec::new(),
        transaction_entry: None,
    }
}

/// 输出边的稳定排序。
fn sort_edges(edges: &mut [DataModelEdge]) {
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.confidence.cmp(&right.confidence))
    });
}

/// 参与方节点;节点缺失、被过滤或本身是规范中间节点时返回 `None`。
fn party_of(graph: &Graph, options: &DataModelOptions, edge: &Edge) -> Option<Party> {
    let node = graph.node(&edge.src)?;
    if node.kind.is_canonical() || !options.filters.allows_node(node) {
        return None;
    }
    Some(Party {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        file: node.file.clone(),
        line: node.line,
        group: group_of(&node.file),
        edge: Some(edge.clone()),
    })
}

/// 空投影(带口径说明)。
fn empty_view(
    mode: DataViewMode,
    scope: Option<String>,
    hops: usize,
    hints: Vec<String>,
) -> DataModelView {
    DataModelView {
        mode,
        scope,
        erd_hops: hops,
        hints,
        ..DataModelView::default()
    }
}

/// 过滤/焦点阶段的基础投影:焦点失败或候选为空时补上口径说明。
fn base_view(prepared: &Prepared, summary: DataModelSummary, total_count: usize) -> DataModelView {
    let mut hints = prepared.focus.hints.clone();
    if !prepared.focus.failed && total_count == 0 {
        hints.push(empty_filter_hint(
            prepared.shared_writes_only,
            prepared.scope.as_deref(),
        ));
    }
    DataModelView {
        mode: prepared.mode,
        scope: prepared.scope.clone(),
        focus_table: None,
        erd_hops: prepared.hops,
        summary,
        containers: Vec::new(),
        tables: Vec::new(),
        parties: Vec::new(),
        edges: Vec::new(),
        truncated: false,
        total_count,
        hints,
    }
}

fn empty_filter_hint(shared_writes_only: bool, scope: Option<&str>) -> String {
    let mut parts = vec!["过滤条件没有命中任何数据表".to_string()];
    if let Some(scope) = scope {
        parts.push(format!("scope={scope}"));
    }
    if shared_writes_only {
        parts.push("shared_writes_only=1".into());
    }
    format!(
        "{};请放宽过滤条件(数据来源:sql DDL/迁移、Diesel/Prisma/SQLAlchemy Schema、源码嵌入式 SQL)。",
        parts.join(",")
    )
}

fn normalize_scope(scope: Option<&str>) -> Option<String> {
    scope
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(|scope| {
            scope
                .trim_start_matches("container:")
                .trim_start_matches("group:")
                .trim_start_matches("file:")
                .trim_start_matches("table:")
                .trim_matches('/')
                .to_string()
        })
        .filter(|scope| !scope.is_empty())
}

fn path_in_scope(path: &str, scope: &str) -> bool {
    path == scope
        || path
            .strip_prefix(scope)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests;
