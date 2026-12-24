//! 业务流程索引的纯数据契约。
//!
//! 本模块只描述索引期可持久化的事实：七槽位请求管道、DI/异常绑定、
//! 前端拦截器与函数局部副作用。它不读取源码、不依赖任何语言语法，
//! 具体框架的识别规则全部留在 `karta-artifacts`。

use serde::{Deserialize, Serialize};

/// 请求生命周期的七个稳定槽位。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PipelineSlot {
    PreRouting,
    RouteMatch,
    #[default]
    PreGuard,
    PreTransform,
    HandlerCore,
    PostTransform,
    TeardownAndAsync,
}

impl PipelineSlot {
    /// 固定展示顺序，前端与文本协议共用。
    pub const ALL: [Self; 7] = [
        Self::PreRouting,
        Self::RouteMatch,
        Self::PreGuard,
        Self::PreTransform,
        Self::HandlerCore,
        Self::PostTransform,
        Self::TeardownAndAsync,
    ];
}

/// 自动发现的业务入口类别；声明顺序就是候选优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    HttpEndpoint,
    RpcEndpoint,
    McpEndpoint,
    EventChannel,
    HandlerPattern,
    BinaryMain,
    PublicApiRoot,
}

/// 单文件内可直接确定的副作用类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    DbRead,
    DbWrite,
    TxBegin,
    TxCommit,
    TxRollback,
    TxSavepoint,
    CacheRead,
    CacheWrite,
    CacheInvalidate,
    EventEmit,
    ExternalRead,
    ExternalWrite,
    StateMut,
}

impl EffectKind {
    /// 摘要位掩码中的稳定位置；新增类别只能追加，不能重排。
    pub const fn bit(self) -> u32 {
        match self {
            Self::DbRead => 0,
            Self::DbWrite => 1,
            Self::TxBegin => 2,
            Self::TxCommit => 3,
            Self::TxRollback => 4,
            Self::TxSavepoint => 5,
            Self::CacheRead => 6,
            Self::CacheWrite => 7,
            Self::CacheInvalidate => 8,
            Self::EventEmit => 9,
            Self::ExternalRead => 10,
            Self::ExternalWrite => 11,
            Self::StateMut => 12,
        }
    }

    pub const fn is_write(self) -> bool {
        matches!(
            self,
            Self::DbWrite
                | Self::CacheWrite
                | Self::CacheInvalidate
                | Self::EventEmit
                | Self::ExternalWrite
                | Self::StateMut
        )
    }
}

/// Spring 等声明式事务的传播行为；`None` 表示普通本地事务。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TxPropagation {
    #[default]
    None,
    Required,
    RequiresNew,
    Nested,
    Mandatory,
    Never,
    NotSupported,
    Supports,
}

/// 内存写入的逃逸范围。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum StateScope {
    Param,
    SelfField,
    GlobalStatic,
    ReqContext,
    Session,
    #[default]
    Unknown,
}

/// 一条函数局部直接副作用。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct RawEffect {
    pub fn_id: String,
    pub kind: EffectKind,
    /// 表、缓存键族、事件通道、URL 或字段的规范化文本。
    pub resource: String,
    pub file: String,
    pub line: u32,
    /// 位于条件分支时只能进入 May 集。
    pub conditional: bool,
    /// 写操作绕过当前事务执行器，回滚不能抵消。
    pub tx_escaped: bool,
    pub transactional_outbox: bool,
    pub idempotent: bool,
    pub propagation: TxPropagation,
    pub scope: StateScope,
    /// 被写入的入参数位；self 约定为 0，普通参数从 1 起。
    pub mutated_param: Option<u16>,
    /// 显式回滚/提交范围，供 ICFG 的事务栈使用。
    pub transaction_id: Option<String>,
    /// 声明式事务的 `rollbackFor` 规则（简单类名，大小写不敏感）。
    ///
    /// 只在 `TxBegin` 上有意义；Spring 默认只对 `RuntimeException`/`Error` 回滚，
    /// 这里显式声明"连这些类型也回滚"（`rollbackFor = Exception.class` 等）。
    pub rollback_for: Vec<String>,
    /// 声明式事务的 `noRollbackFor` 规则（优先级高于 `rollbackFor`）。
    pub no_rollback_for: Vec<String>,
    /// Spring 默认：未被规则命中的**受检异常**不回滚（事务照常提交）。
    pub checked_exception_commits: bool,
    /// 声明式事务在方法正常返回时由代理提交，`NormalExit` 不能触发隐式回滚。
    pub auto_commit_on_return: bool,
}

impl Default for RawEffect {
    fn default() -> Self {
        Self {
            fn_id: String::new(),
            kind: EffectKind::StateMut,
            resource: String::new(),
            file: String::new(),
            line: 0,
            conditional: false,
            tx_escaped: false,
            transactional_outbox: false,
            idempotent: false,
            propagation: TxPropagation::None,
            scope: StateScope::Unknown,
            mutated_param: None,
            transaction_id: None,
            rollback_for: Vec::new(),
            no_rollback_for: Vec::new(),
            checked_exception_commits: false,
            auto_commit_on_return: false,
        }
    }
}

/// 函数可能抛出的业务异常或 HTTP 状态提示。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct MayThrowFact {
    pub fn_id: String,
    pub error_type: String,
    pub http_status: Option<u16>,
    pub file: String,
    pub line: u32,
    pub conditional: bool,
}

/// 接口/trait 到生产实现的静态绑定。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct DiBinding {
    pub interface: String,
    pub implementation: String,
    pub qualifier: Option<String>,
    pub framework: String,
    pub file: String,
    pub line: u32,
    pub primary: bool,
    /// 同类 `this.foo()` 等绕过代理的自调用。
    pub self_invocation: bool,
}

/// 中间件在框架中的挂载范围。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MiddlewareScope {
    Global,
    Router,
    Route,
    Group,
    #[default]
    Unknown,
}

/// 一个有序中间件/守卫/拦截器绑定。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct MiddlewareBinding {
    pub id: String,
    pub label: String,
    pub endpoint_id: Option<String>,
    pub handler_id: Option<String>,
    pub slot: PipelineSlot,
    pub order: i32,
    pub scope: MiddlewareScope,
    pub framework: String,
    pub file: String,
    pub line: u32,
    /// `next.run` / `c.Next` / `call_next` 等续体位置。
    pub continuation_line: Option<u32>,
    /// 显式中止时产生的状态码。
    pub abort_status: Option<u16>,
    /// 中止只置位、不自动 return，后续代码需要检查 aborted。
    pub abort_requires_guard: bool,
    /// Spring `postHandle` 在 Controller 异常时跳过。
    pub skips_post_on_exception: bool,
    /// FastAPI yield 等清理发生在响应之后。
    pub after_response: bool,
    /// route_layer 等绑定不参与 404/405。
    pub matched_routes_only: bool,
}

impl Default for MiddlewareBinding {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            endpoint_id: None,
            handler_id: None,
            slot: PipelineSlot::PreGuard,
            order: 0,
            scope: MiddlewareScope::Unknown,
            framework: String::new(),
            file: String::new(),
            line: 0,
            continuation_line: None,
            abort_status: None,
            abort_requires_guard: false,
            skips_post_on_exception: false,
            after_response: false,
            matched_routes_only: false,
        }
    }
}

/// 局部或全局异常到响应的映射。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ExceptionMapping {
    pub endpoint_id: Option<String>,
    pub handler_id: Option<String>,
    pub error_type: String,
    pub http_status: u16,
    pub handler: String,
    pub priority: i32,
    pub global: bool,
    pub file: String,
    pub line: u32,
}

/// 前端客户端实例与请求/响应拦截器事实。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientInterceptorFact {
    pub client: String,
    pub owner_fn: Option<String>,
    pub endpoint_id: Option<String>,
    pub slot: PipelineSlot,
    pub interceptor: String,
    pub rejected_status: Option<u16>,
    pub file: String,
    pub line: u32,
    pub order: i32,
}

/// 调用点的模态提示，由语言/制品提取器在可证明时填写。
/// `callee` 同文件边为完整节点 ID；跨文件未解析引用可为短名，链接后按短名回退匹配。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct CallModalityFact {
    pub caller: String,
    pub callee: String,
    pub line: u32,
    pub conditional: bool,
    pub dynamic: bool,
}

/// 数据表列的结构化元数据（schema 定义方产出）。
///
/// 与节点 `signature` 的文本摘要并行保存：摘要给人读，结构化列给数据模型 L3
/// 逐行渲染、行级连线端口和后续查询使用。旧图没有这里的字段时按空数组降级。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct DataColumnFact {
    pub table: String,
    pub name: String,
    pub ty: String,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub foreign_key: bool,
    pub ordinal: u32,
    /// 该表真实列总数（即使只保留了有上限的前若干列结构化事实）。
    pub total_columns: u32,
    pub file: String,
    pub line: u32,
}

/// 数据表之间的显式关系种类（独立于图边，由数据提取器随文件事实保存）。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DataRelationKind {
    /// Schema 声明外键：`src` 子表 → `dst` 父表。
    #[default]
    ForeignKey,
    /// 源码 SQL `JOIN … ON a.x = b.y`：按查询中左表 → 右表保存。
    SqlJoin,
}

/// 一条带列级绑定与精确源码位置的表间关系事实。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct DataRelationFact {
    pub kind: DataRelationKind,
    pub src_table: String,
    pub dst_table: String,
    pub source_column: Option<String>,
    pub target_column: Option<String>,
    pub file: String,
    pub line: u32,
}

/// 单文件流程事实；可直接随索引清单增量复用。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowFileFacts {
    pub raw_effects: Vec<RawEffect>,
    pub may_throw: Vec<MayThrowFact>,
    pub di_bindings: Vec<DiBinding>,
    pub middlewares: Vec<MiddlewareBinding>,
    pub exception_mappings: Vec<ExceptionMapping>,
    pub frontend_clients: Vec<ClientInterceptorFact>,
    pub call_modalities: Vec<CallModalityFact>,
    /// 本文件定义（或嵌入 SQL 用到）的表结构列事实。
    pub data_columns: Vec<DataColumnFact>,
    /// 本文件声明/使用的外键与 SQL JOIN 列级事实。
    pub data_relations: Vec<DataRelationFact>,
}

impl FlowFileFacts {
    /// 合并多个提取器的事实并稳定去重。
    pub fn merge(&mut self, other: Self) {
        self.raw_effects.extend(other.raw_effects);
        self.may_throw.extend(other.may_throw);
        self.di_bindings.extend(other.di_bindings);
        self.middlewares.extend(other.middlewares);
        self.exception_mappings.extend(other.exception_mappings);
        self.frontend_clients.extend(other.frontend_clients);
        self.call_modalities.extend(other.call_modalities);
        self.data_columns.extend(other.data_columns);
        self.data_relations.extend(other.data_relations);
        self.normalize();
    }

    /// 全量/增量构建共用同一排序与去重口径。
    pub fn normalize(&mut self) {
        macro_rules! normalize {
            ($field:ident) => {{
                self.$field.sort();
                self.$field.dedup();
            }};
        }
        normalize!(raw_effects);
        normalize!(may_throw);
        normalize!(di_bindings);
        normalize!(middlewares);
        normalize!(exception_mappings);
        normalize!(frontend_clients);
        normalize!(call_modalities);
        self.data_columns.sort();
        self.data_columns.dedup();
        self.data_relations.sort();
        self.data_relations.dedup();
    }

    pub fn is_empty(&self) -> bool {
        self.raw_effects.is_empty()
            && self.may_throw.is_empty()
            && self.di_bindings.is_empty()
            && self.middlewares.is_empty()
            && self.exception_mappings.is_empty()
            && self.frontend_clients.is_empty()
            && self.call_modalities.is_empty()
            && self.data_columns.is_empty()
            && self.data_relations.is_empty()
    }
}

/// 请求管道中的一个执行步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStep {
    pub id: String,
    pub label: String,
    pub order: i32,
    pub file: String,
    pub line: u32,
    pub framework: String,
    pub continuation_line: Option<u32>,
    pub abort_status: Option<u16>,
    pub abort_requires_guard: bool,
    pub skips_post_on_exception: bool,
    pub after_response: bool,
    pub matched_routes_only: bool,
}

impl From<&MiddlewareBinding> for PipelineStep {
    fn from(binding: &MiddlewareBinding) -> Self {
        Self {
            id: binding.id.clone(),
            label: binding.label.clone(),
            order: binding.order,
            file: binding.file.clone(),
            line: binding.line,
            framework: binding.framework.clone(),
            continuation_line: binding.continuation_line,
            abort_status: binding.abort_status,
            abort_requires_guard: binding.abort_requires_guard,
            skips_post_on_exception: binding.skips_post_on_exception,
            after_response: binding.after_response,
            matched_routes_only: binding.matched_routes_only,
        }
    }
}

/// 一个槽位内的有序步骤；空槽也保留，便于 UI 完整呈现生命周期。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStage {
    pub slot: PipelineSlot,
    pub steps: Vec<PipelineStep>,
}

/// 某个端点的完整静态请求管道。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestPipelineIr {
    pub entry_id: String,
    pub handler_ids: Vec<String>,
    pub stages: Vec<PipelineStage>,
    pub exceptions: Vec<ExceptionMapping>,
    pub frontend_clients: Vec<ClientInterceptorFact>,
}

impl RequestPipelineIr {
    pub fn empty(entry_id: impl Into<String>) -> Self {
        Self {
            entry_id: entry_id.into(),
            stages: PipelineSlot::ALL
                .into_iter()
                .map(|slot| PipelineStage {
                    slot,
                    steps: Vec::new(),
                })
                .collect(),
            ..Self::default()
        }
    }

    pub fn push(&mut self, slot: PipelineSlot, step: PipelineStep) {
        if let Some(stage) = self.stages.iter_mut().find(|stage| stage.slot == slot) {
            stage.steps.push(step);
        }
    }

    pub fn normalize(&mut self) {
        self.handler_ids.sort();
        self.handler_ids.dedup();
        for stage in &mut self.stages {
            stage.steps.sort_by(|left, right| {
                left.order
                    .cmp(&right.order)
                    .then_with(|| left.file.cmp(&right.file))
                    .then_with(|| left.line.cmp(&right.line))
                    .then_with(|| left.id.cmp(&right.id))
            });
            stage.steps.dedup_by(|left, right| {
                left.id == right.id && left.file == right.file && left.line == right.line
            });
        }
        self.exceptions.sort();
        self.exceptions.dedup();
        self.frontend_clients.sort();
        self.frontend_clients.dedup();
    }
}
