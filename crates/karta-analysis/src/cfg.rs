//! 业务流程控制流图(CFG)的纯数据契约与语言无关降级器。
//!
//! 本文件包含:
//! - [`BranchSemantic`]/[`CfgNodeKind`]/[`CfgEdgeKind`] —稳定枚举(随 JSON 进 UI 与缓存);
//! - [`CfgNode`]/[`CfgEdge`]/[`BusinessCfg`] —单函数的业务 CFG 纯数据;
//! - [`FnCfgTarget`] —按需降级的"哪个函数、哪几行";
//! - [`CfgExtractor`]/[`CfgExtractorRegistry`] —语言 provider 的依赖反转接口;
//! - [`CfgOutline`]/[`CfgStep`]/[`CfgBranch`]/[`CfgLoop`]/[`CfgTry`] —语言无关的
//!   结构化大纲,语言 crate 只负责把 AST 归类成这些条目;
//! - [`CfgBuilder`] —把大纲拼成节点/边(稳定 ID、分支扇出、循环回边、`try`/`finally`
//!   按出口类展开、显式早退终态、未覆盖语法安全落 `OpaqueStep`);
//! - [`split_onion_cfg`] —洋葱中间件按续体拆 `PrePhase`/`PostPhase`;
//! - [`normalize_predicate`]/[`truncate_label`] —语言无关的谓词/标签归一化。
//!
//! 边界:
//! - 本模块**不解析源码**、**不认识任何语言语法节点种类**、不做 I/O、不执行被索引
//!   代码;具体语法判断全部留在 `karta-{rust,go,java,python,js,cpp}` 的 `cfg` 模块;
//! - 只依赖标准库集合(有序 `Vec`/`BTreeSet`)与既有 `serde`,不引入新第三方 crate;
//! - 节点/边 ID 由函数 ID 派生且与构造顺序绑定,同一份源码两次降级逐字段相同。
//!
//! 消费方:Phase 3 Step 6 的 ICFG 只在这层纯数据上做跨过程拼装与路径搜索,
//! 因此全部类型都带 `Serialize`/`Deserialize` 且字段公开。

use std::collections::{BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use karta_index::extract::{Language, SourceFile};
use karta_model::error::Result;
use karta_model::pipeline::EffectKind;

/// 谓词文本的最大长度(超出截断并追加 `...`)。
const PREDICATE_MAX_CHARS: usize = 120;
/// 单步标签的最大长度。
const LABEL_MAX_CHARS: usize = 96;

/// 条件分支的业务语义。
///
/// 归类只影响判定口径与展示(颜色/泳道),不改变控制流形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchSemantic {
    /// 鉴权、Token、权限校验。
    AuthCheck,
    /// 限流、前置卫语句、参数校验。
    Guard,
    /// 缓存命中判断。
    CacheCheck,
    /// 空值判断(`Option`/`nil`/`null`/`None`)。
    NullCheck,
    /// 业务规则(库存、余额、状态机分支)。
    BizRule,
    /// 显式错误检查(`if err != nil`、`catch` 分派)。
    ErrorCheck,
}

impl BranchSemantic {
    /// 固定展示顺序,前端图例与文本协议共用。
    pub const ALL: [Self; 6] = [
        Self::AuthCheck,
        Self::Guard,
        Self::CacheCheck,
        Self::NullCheck,
        Self::BizRule,
        Self::ErrorCheck,
    ];

    /// 稳定短名(进 JSON/图例,不参与 ID)。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthCheck => "auth_check",
            Self::Guard => "guard",
            Self::CacheCheck => "cache_check",
            Self::NullCheck => "null_check",
            Self::BizRule => "biz_rule",
            Self::ErrorCheck => "error_check",
        }
    }

    /// 鉴权/卫语句类分支通常是"失败即早退"的形状。
    pub const fn is_guard(self) -> bool {
        matches!(self, Self::AuthCheck | Self::Guard)
    }
}

/// CFG 节点种类。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CfgNodeKind {
    /// 函数入口(每个 CFG 恰好一个)。
    Entry,
    /// 折叠后的纯局部计算业务操作块(缺省种类)。
    #[default]
    ActionBlock,
    /// 函数/方法/接口调用点。
    CallSite,
    /// 条件分支汇聚点(菱形)。
    BranchHead,
    /// 单入口单出口循环头。
    LoopHeader,
    /// 直接可见的副作用/事务原语(DB/Redis/MQ/HTTP/StateMut)。
    EffectPrim,
    /// 中间件续体点(`next.run` / `Next` / `doFilter` / `call_next` / `yield`)。
    Continuation,
    /// 显式早退(`return` / `raise` / `throw` / `Err(?)`)。
    EarlyExit,
    /// 正常返回终态。
    NormalExit,
    /// 未捕获异常出口。
    ExceptionExit,
    /// 未覆盖复杂语法的安全降级占位节点(永不崩溃、也不静默跳过)。
    OpaqueStep,
}

impl CfgNodeKind {
    /// 稳定短名(进 JSON/图例,不参与 ID)。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::ActionBlock => "action_block",
            Self::CallSite => "call_site",
            Self::BranchHead => "branch_head",
            Self::LoopHeader => "loop_header",
            Self::EffectPrim => "effect_prim",
            Self::Continuation => "continuation",
            Self::EarlyExit => "early_exit",
            Self::NormalExit => "normal_exit",
            Self::ExceptionExit => "exception_exit",
            Self::OpaqueStep => "opaque_step",
        }
    }

    /// 是否是终态节点(不再有后继控制流)。
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::EarlyExit | Self::NormalExit | Self::ExceptionExit
        )
    }

    /// 是否是"调用/副作用"这类可能抛出的节点。
    pub const fn is_call_like(self) -> bool {
        matches!(self, Self::CallSite | Self::EffectPrim)
    }
}

/// CFG 边种类。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CfgEdgeKind {
    /// 顺序落下(缺省种类)。
    #[default]
    Sequential,
    /// 条件为真的分支。
    BranchTrue,
    /// 条件为假的分支(无 `else` 时直连后继语句)。
    BranchFalse,
    /// `switch`/`match` 多路分支中的一路。
    BranchCase,
    /// 循环头 → 循环体。
    LoopEnter,
    /// 循环体末尾 → 循环头(天然回边)。
    LoopBack,
    /// 循环头 → 循环后语句。
    LoopExit,
    /// 可能抛出的节点 → 匹配的 `catch`/`except` 分派或异常出口。
    Exception,
}

impl CfgEdgeKind {
    /// 稳定短名(进 JSON/图例,不参与 ID)。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::BranchTrue => "branch_true",
            Self::BranchFalse => "branch_false",
            Self::BranchCase => "branch_case",
            Self::LoopEnter => "loop_enter",
            Self::LoopBack => "loop_back",
            Self::LoopExit => "loop_exit",
            Self::Exception => "exception",
        }
    }

    /// 是否是回边。
    pub const fn is_back_edge(self) -> bool {
        matches!(self, Self::LoopBack)
    }
}

/// 单个节点上直接可见的副作用线索。
///
/// 只做"这行代码看起来读/写了什么"的提示;权威口径仍以索引期
/// [`karta_model::pipeline::RawEffect`] 与 [`karta_model::effects::EffectSummaryTable`] 为准。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CfgEffect {
    /// 副作用类别。
    pub kind: EffectKind,
    /// 表、缓存键族、事件通道、URL 或字段的规范化文本。
    #[serde(default)]
    pub resource: String,
}

impl CfgEffect {
    /// 新建一条副作用线索。
    pub fn new(kind: EffectKind, resource: impl Into<String>) -> Self {
        Self {
            kind,
            resource: resource.into(),
        }
    }
}

/// CFG 节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgNode {
    /// 稳定 ID:`{fn_id}#entry`、`{fn_id}#exit:normal`、`{fn_id}#n{k}`。
    pub id: String,
    /// 节点种类。
    pub kind: CfgNodeKind,
    /// 起始行(1 基)。
    pub line: u32,
    /// 结束行(1 基,至少等于 `line`)。
    #[serde(default)]
    pub end_line: u32,
    /// 可读标签(折叠空白并截断,绝不带语言语法关键字前缀)。
    #[serde(default)]
    pub label: String,
    /// 仅 [`CfgNodeKind::BranchHead`] 有意义的分支语义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_semantic: Option<BranchSemantic>,
    /// 仅 [`CfgNodeKind::CallSite`] 有意义的目标短名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callee: Option<String>,
    /// 直接可见的副作用线索。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<CfgEffect>,
    /// 该节点可能抛出异常(保守口径:位于 `try` 体内的调用一律为真)。
    #[serde(default)]
    pub may_throw: bool,
    /// 早退是否携带错误向外传播(`?`/`raise`/`throw`/`return err`)。
    #[serde(default)]
    pub propagates_error: bool,
    /// 仅 [`CfgNodeKind::OpaqueStep`] 有意义的降级原因(语言 crate 提供)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opaque_reason: Option<String>,
}

impl Default for CfgNode {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: CfgNodeKind::ActionBlock,
            line: 0,
            end_line: 0,
            label: String::new(),
            branch_semantic: None,
            callee: None,
            effects: Vec::new(),
            may_throw: false,
            propagates_error: false,
            opaque_reason: None,
        }
    }
}

impl CfgNode {
    /// 是否终态节点。
    pub fn is_terminal(&self) -> bool {
        self.kind.is_terminal()
    }
}

/// CFG 边。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgEdge {
    /// 稳定 ID:`{fn_id}#e{k}`。
    pub id: String,
    /// 起点节点 ID。
    pub src: String,
    /// 终点节点 ID。
    pub dst: String,
    /// 边种类。
    pub kind: CfgEdgeKind,
    /// 是否回边(等价于 `kind == LoopBack`,给前端省一次判断)。
    #[serde(default)]
    pub is_back_edge: bool,
}

/// 单函数的业务 CFG。
///
/// 这是 ICFG 的唯一输入单位:一次降级得到一个函数(或方法)的完整节点/边集合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessCfg {
    /// 函数(方法)的节点 ID,与图模型里的 `NodeId` 一致。
    pub fn_id: String,
    /// 工作区相对路径(`/` 分隔)。
    pub file: String,
    /// 该文件的语言。
    pub language: Language,
    /// 入口节点 ID。
    pub entry: String,
    /// 节点集合(构造顺序稳定)。
    #[serde(default)]
    pub nodes: Vec<CfgNode>,
    /// 边集合(构造顺序稳定)。
    #[serde(default)]
    pub edges: Vec<CfgEdge>,
    /// 正常返回终态;函数所有路径都提前退出时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_exit: Option<String>,
    /// 未捕获异常出口;CFG 里没有异常路径时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_exit: Option<String>,
    /// 中间件续体节点 ID(洋葱拆分的锚点)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub continuation_ids: Vec<String>,
    /// 是否含 [`CfgNodeKind::OpaqueStep`] 降级占位(视图需显式提示精度损失)。
    #[serde(default)]
    pub has_opaque: bool,
    /// 目标函数的行范围(1 基,含两端)。
    #[serde(default)]
    pub source_lines: (u32, u32),
    /// 聚焦降级后保留下来的源码行区间（1 基闭区间，有序不重叠）；为空表示完整函数未裁剪。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focused_spans: Vec<(u32, u32)>,
}

impl BusinessCfg {
    /// 空 CFG(没有任何节点);用于"该函数没有可降级内容"。
    pub fn empty(fn_id: impl Into<String>, file: impl Into<String>, language: Language) -> Self {
        Self {
            fn_id: fn_id.into(),
            file: file.into(),
            language,
            entry: String::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            normal_exit: None,
            exception_exit: None,
            continuation_ids: Vec::new(),
            has_opaque: false,
            source_lines: (0, 0),
            focused_spans: Vec::new(),
        }
    }

    /// 安全降级 CFG:`Entry → OpaqueStep → NormalExit`。
    ///
    /// 用于"目标函数找不到""语言没有 CFG 实现""源码无法解析"等情形:
    /// 宁可显式标注精度损失,也不静默丢弃也不 panic。
    pub fn opaque(
        fn_id: impl Into<String>,
        file: impl Into<String>,
        language: Language,
        line: u32,
        reason: impl Into<String>,
    ) -> Self {
        let reason = reason.into();
        let outline = CfgOutline::opaque(line, reason.clone(), reason);
        CfgBuilder::new(fn_id, file, language, (line, line)).build(&outline)
    }

    /// 按 ID 取节点。
    pub fn node(&self, id: &str) -> Option<&CfgNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// 按 ID 取可变节点。
    pub fn node_mut(&mut self, id: &str) -> Option<&mut CfgNode> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }

    /// 从某节点出发的边(保持构造顺序)。
    pub fn outgoing<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a CfgEdge> + 'a {
        self.edges.iter().filter(move |edge| edge.src == id)
    }

    /// 进入某节点的边(保持构造顺序)。
    pub fn incoming<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a CfgEdge> + 'a {
        self.edges.iter().filter(move |edge| edge.dst == id)
    }

    /// 终态节点:没有任何出边的节点(早退/正常/异常出口)。
    pub fn terminals(&self) -> Vec<&CfgNode> {
        self.nodes
            .iter()
            .filter(|node| !self.edges.iter().any(|edge| edge.src == node.id))
            .collect()
    }

    /// 是否有节点/边。
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// 重算派生字段(`continuation_ids` 与 `has_opaque`)。
    ///
    /// 拆分/裁剪节点后调用,保证派生标记与节点集合一致。
    pub fn refresh(&mut self) {
        self.continuation_ids = self
            .nodes
            .iter()
            .filter(|node| node.kind == CfgNodeKind::Continuation)
            .map(|node| node.id.clone())
            .collect();
        self.has_opaque = self
            .nodes
            .iter()
            .any(|node| node.kind == CfgNodeKind::OpaqueStep);
    }
}

/// 按需降级的目标函数。
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct FnCfgTarget {
    /// 函数(方法)在图模型里的节点 ID。
    pub fn_id: String,
    /// 短名(仅用于标签兜底,不参与匹配)。
    pub name: String,
    /// 起始行(1 基)。
    pub start_line: u32,
    /// 结束行(1 基,含两端)。
    pub end_line: u32,
    /// 可选聚焦行号（1 基）：当 `HandledBy` 边指向大路由分发函数内部的特定分支行时，
    /// 语言降级器只展开命中的分支臂、跳过其余无关路由；默认 `None` 表示完整降级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_line: Option<u32>,
}

impl FnCfgTarget {
    /// 新建一个降级目标。
    pub fn new(
        fn_id: impl Into<String>,
        name: impl Into<String>,
        start_line: u32,
        end_line: u32,
    ) -> Self {
        Self {
            fn_id: fn_id.into(),
            name: name.into(),
            start_line,
            end_line: end_line.max(start_line),
            focus_line: None,
        }
    }

    /// 设置聚焦分支行号；`None` 表示保留完整函数控制流。
    pub fn with_focus_line(mut self, line: Option<u32>) -> Self {
        self.focus_line = line;
        self
    }

    /// 行区间是否覆盖某个行号。
    pub fn covers(&self, line: u32) -> bool {
        self.start_line <= line && line <= self.end_line
    }
}

/// 单语言 CFG 降级器。
///
/// 实现者只做"AST → 结构化大纲 → [`BusinessCfg`]"这一件事:不读盘、不打印、
/// 不做跨文件推断。查找目标函数、归类语句、判定谓词语义都属于语言 crate。
pub trait CfgExtractor: Send + Sync {
    /// 本降级器负责的语言。
    fn language(&self) -> Language;

    /// 按目标函数降级业务 CFG。
    ///
    /// 目标在源码里找不到、或语法超出覆盖面时,**必须**返回
    /// [`BusinessCfg::opaque`] 而不是空结果或错误:调用方据此提示精度损失。
    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>>;
}

/// 语言 → CFG 降级器注册表。
///
/// 与 [`karta_index::extract::ExtractorRegistry`] 同构:宿主(CLI/MCP)负责注入,
/// 核心与 WASM 侧不依赖任何具体语言 crate。
#[derive(Default)]
pub struct CfgExtractorRegistry {
    extractors: HashMap<Language, Box<dyn CfgExtractor>>,
}

impl CfgExtractorRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册(同语言后注册者覆盖先注册者)。
    pub fn register(&mut self, extractor: Box<dyn CfgExtractor>) {
        self.extractors.insert(extractor.language(), extractor);
    }

    /// 按语言取降级器。
    pub fn get(&self, language: Language) -> Option<&dyn CfgExtractor> {
        self.extractors.get(&language).map(AsRef::as_ref)
    }

    /// 是否一个降级器都没有。
    pub fn is_empty(&self) -> bool {
        self.extractors.is_empty()
    }

    /// 已注册的语言数量。
    pub fn len(&self) -> usize {
        self.extractors.len()
    }

    /// 已注册的语言(按短名排序,输出稳定)。
    pub fn languages(&self) -> Vec<Language> {
        let mut languages: Vec<Language> = self.extractors.keys().copied().collect();
        languages.sort_by_key(|language| language.as_str());
        languages
    }

    /// 按文件语言降级;没有对应实现时为每个目标返回安全降级 CFG。
    ///
    /// 这样即便宿主没有注入解析器(WASM/测试),调用方也能拿到带 `has_opaque`
    /// 标记的结果,而不是空列表或崩溃。
    pub fn lower(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        match self.get(file.language) {
            Some(extractor) => extractor.lower_business_cfg(file, targets),
            None => Ok(targets
                .iter()
                .map(|target| {
                    BusinessCfg::opaque(
                        target.fn_id.clone(),
                        file.path,
                        file.language,
                        target.start_line,
                        "no_cfg_extractor",
                    )
                })
                .collect()),
        }
    }
}

/// 语言无关的结构化程序大纲。
///
/// 语言 crate 把 AST 归类成这几种条目后,[`CfgBuilder`] 负责剩下的控制流拼装。
/// 这样分支扇出、循环回边、`try` 单副本、早退终态的口径在六门语言间完全一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CfgOutline {
    /// 顺序块;遇到必然终止的语句后,后续语句不可达,不再连边也不再产出节点。
    Seq(Vec<CfgOutline>),
    /// 单步(纯计算/调用/副作用原语/续体/不透明占位)。
    Step(CfgStep),
    /// 条件分叉。
    Branch(Box<CfgBranch>),
    /// 循环(SESE hammock:单入口单出口)。
    Loop(Box<CfgLoop>),
    /// `try`/`catch`/`finally` 区域(`try` 体单副本,`finally` 按出口类展开)。
    Try(Box<CfgTry>),
    /// 显式早退(`return`/`raise`/`throw`/错误传播)。
    EarlyExit(CfgExit),
}

impl CfgOutline {
    /// 顺序块。
    pub fn seq(items: Vec<CfgOutline>) -> Self {
        Self::Seq(items)
    }

    /// 折叠的纯计算操作块。
    pub fn action(line: u32, label: impl Into<String>) -> Self {
        Self::Step(CfgStep::action(line, label))
    }

    /// 调用点。
    pub fn call(line: u32, label: impl Into<String>, callee: Option<String>) -> Self {
        Self::Step(CfgStep::call(line, label, callee))
    }

    /// 副作用原语。
    pub fn effect(line: u32, label: impl Into<String>, effect: CfgEffect) -> Self {
        Self::Step(CfgStep::effect(line, label, effect))
    }

    /// 续体点。
    pub fn continuation(line: u32, label: impl Into<String>) -> Self {
        Self::Step(CfgStep::continuation(line, label))
    }

    /// 未覆盖语法的安全降级占位。
    pub fn opaque(line: u32, label: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Step(CfgStep::opaque(line, label, reason))
    }

    /// 显式早退。
    pub fn early_exit(line: u32, label: impl Into<String>, propagates_error: bool) -> Self {
        Self::EarlyExit(CfgExit {
            line,
            label: label.into(),
            propagates_error,
        })
    }

    /// 条件分叉;`alternatives` 为空表示没有 `else`。
    pub fn branch(
        semantic: BranchSemantic,
        line: u32,
        label: impl Into<String>,
        consequence: CfgOutline,
    ) -> Self {
        Self::Branch(Box::new(CfgBranch::new(semantic, line, label, consequence)))
    }

    /// 循环区域。
    pub fn loop_region(line: u32, label: impl Into<String>, body: CfgOutline) -> Self {
        Self::Loop(Box::new(CfgLoop::new(line, label, body)))
    }

    /// `try`/`catch`/`finally` 区域(直接接收构造好的 [`CfgTry`])。
    pub fn try_region(try_region: CfgTry) -> Self {
        Self::Try(Box::new(try_region))
    }

    /// 是否不产生任何节点(空顺序块)。
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Seq(items) => items.iter().all(Self::is_empty),
            _ => false,
        }
    }
}

/// 大纲里的单步节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgStep {
    /// 节点种类:只允许 `ActionBlock`/`CallSite`/`EffectPrim`/`Continuation`/`OpaqueStep`。
    pub kind: CfgNodeKind,
    /// 起始行(1 基)。
    pub line: u32,
    /// 结束行(1 基,至少等于 `line`)。
    pub end_line: u32,
    /// 可读标签(调用签名/表达式片段)。
    pub label: String,
    /// 调用目标短名。
    pub callee: Option<String>,
    /// 副作用线索。
    pub effects: Vec<CfgEffect>,
    /// 该步是否可能抛出(语言 crate 可显式标注)。
    pub may_throw: bool,
    /// 降级原因(仅 `OpaqueStep`)。
    pub opaque_reason: Option<String>,
}

impl CfgStep {
    /// 折叠的纯计算操作块。
    pub fn action(line: u32, label: impl Into<String>) -> Self {
        Self {
            kind: CfgNodeKind::ActionBlock,
            line,
            end_line: line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            callee: None,
            effects: Vec::new(),
            may_throw: false,
            opaque_reason: None,
        }
    }

    /// 调用点。
    pub fn call(line: u32, label: impl Into<String>, callee: Option<String>) -> Self {
        Self {
            kind: CfgNodeKind::CallSite,
            line,
            end_line: line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            callee,
            effects: Vec::new(),
            may_throw: false,
            opaque_reason: None,
        }
    }

    /// 副作用原语;标签与副作用资源可以不同(如 `tx.begin()` 与 `orders`)。
    pub fn effect(line: u32, label: impl Into<String>, effect: CfgEffect) -> Self {
        Self {
            kind: CfgNodeKind::EffectPrim,
            line,
            end_line: line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            callee: None,
            effects: vec![effect],
            may_throw: false,
            opaque_reason: None,
        }
    }

    /// 中间件续体点。
    pub fn continuation(line: u32, label: impl Into<String>) -> Self {
        Self {
            kind: CfgNodeKind::Continuation,
            line,
            end_line: line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            callee: None,
            effects: Vec::new(),
            may_throw: false,
            opaque_reason: None,
        }
    }

    /// 未覆盖语法的安全降级占位。
    pub fn opaque(line: u32, label: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            kind: CfgNodeKind::OpaqueStep,
            line,
            end_line: line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            callee: None,
            effects: Vec::new(),
            may_throw: false,
            opaque_reason: Some(reason.into()),
        }
    }

    /// 标注"可能抛出"。
    pub fn with_throw(mut self) -> Self {
        self.may_throw = true;
        self
    }

    /// 指定结束行。
    pub fn with_end_line(mut self, end_line: u32) -> Self {
        self.end_line = end_line.max(self.line);
        self
    }
}

/// 条件分叉。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgBranch {
    /// 分支语义。
    pub semantic: BranchSemantic,
    /// 条件所在行(1 基)。
    pub line: u32,
    /// 归一化后的可读谓词。
    pub label: String,
    /// 条件为真时的区域。
    pub consequence: CfgOutline,
    /// 其余分支;标签为空表示普通 `else`,否则是 `switch`/`match` 的一路。
    pub alternatives: Vec<CfgAlternate>,
}

impl CfgBranch {
    /// 创建条件分叉。
    pub fn new(
        semantic: BranchSemantic,
        line: u32,
        label: impl Into<String>,
        consequence: CfgOutline,
    ) -> Self {
        let raw = label.into();
        let label = if semantic == BranchSemantic::ErrorCheck {
            normalize_error_check_predicate(&raw)
        } else {
            normalize_predicate(&raw)
        };
        Self {
            semantic,
            line,
            label,
            consequence,
            alternatives: Vec::new(),
        }
    }

    /// 追加一路 `else`(标签留空)或 `switch` 分支(给出可读标签)。
    pub fn with_alternative(mut self, label: impl Into<String>, body: CfgOutline) -> Self {
        self.alternatives.push(CfgAlternate {
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            body,
        });
        self
    }
}

/// 条件分叉的一路分支。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgAlternate {
    /// 可读标签;空串表示普通 `else`。
    pub label: String,
    /// 该路的分支区域。
    pub body: CfgOutline,
}

/// 循环区域(SESE hammock)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgLoop {
    /// 循环头所在行(1 基)。
    pub line: u32,
    /// 可读循环头文本。
    pub label: String,
    /// 单次展开的循环体。
    pub body: CfgOutline,
}

impl CfgLoop {
    /// 创建循环区域。
    pub fn new(line: u32, label: impl Into<String>, body: CfgOutline) -> Self {
        Self {
            line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            body,
        }
    }
}

/// `try`/`catch`/`finally` 区域。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgTry {
    /// `try` 所在行(1 基)。
    pub line: u32,
    /// 可读标签(资源列表/注释等,可为空)。
    pub label: String,
    /// `try` 块。
    pub body: CfgOutline,
    /// `catch`/`except` 分支(顺序稳定)。
    pub catches: Vec<CfgCatch>,
    /// `finally` 块。
    ///
    /// 拼装时按出口类展开:正常流一份、每个不携带错误的早退各一份、未捕获异常一份。
    /// 这样早退路径在 `finally` 之后重新落成早退终态,不会与正常流汇合后继续执行。
    pub finally: Option<CfgOutline>,
}

impl CfgTry {
    /// 创建 `try` 区域。
    pub fn new(line: u32, label: impl Into<String>, body: CfgOutline) -> Self {
        Self {
            line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            body,
            catches: Vec::new(),
            finally: None,
        }
    }

    /// 追加一个 `catch`/`except` 分支。
    pub fn with_catch(mut self, line: u32, label: impl Into<String>, body: CfgOutline) -> Self {
        self.catches.push(CfgCatch {
            line,
            label: truncate_label(&label.into(), LABEL_MAX_CHARS),
            body,
        });
        self
    }

    /// 追加 `finally` 块。
    pub fn with_finally(mut self, body: CfgOutline) -> Self {
        self.finally = Some(body);
        self
    }
}

/// 一个 `catch`/`except` 分支。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgCatch {
    /// 分支所在行(1 基)。
    pub line: u32,
    /// 异常类型/绑定变量的可读文本。
    pub label: String,
    /// 分支体。
    pub body: CfgOutline,
}

/// 显式早退。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgExit {
    /// 早退所在行(1 基)。
    pub line: u32,
    /// 可读标签(返回值/异常类型线索)。
    pub label: String,
    /// 是否携带错误向外传播。
    pub propagates_error: bool,
}

/// 待连边的悬挂端口:来源节点 + 应使用的边种类。
#[derive(Debug, Clone)]
struct Pending {
    from: String,
    kind: CfgEdgeKind,
}

/// 结构化大纲 → [`BusinessCfg`] 的语言无关拼装器。
///
/// 拼装口径:
/// - 入口固定为 `{fn_id}#entry`,正常/异常出口固定为 `{fn_id}#exit:normal` /
///   `{fn_id}#exit:exception`,其余节点按构造顺序编号,同一份大纲输出逐字段稳定;
/// - 条件分叉从分支头扇出:`consequence` 走 `BranchTrue`,一路 `else` 走
///   `BranchFalse`,多路 `switch`/`match` 走 `BranchCase`;没有 `else` 时分支头
///   直接以 `BranchFalse` 连向后继语句;
/// - 循环为单入口单出口:体内所有未终止的尾部一律以 `LoopBack` 回连循环头,
///   循环头以 `LoopExit` 连向后继语句;
/// - `try` 区域内所有调用保守标记 `may_throw`,并连 `Exception` 边到匹配的
///   `catch` 分派头(无 `catch` 时先经过 `finally` 再连到异常出口);`finally` 按
///   出口类展开(正常流 / 每个早退 / 未捕获异常各一份),早退经过 `finally` 后重新
///   落成早退终态,绝不会贯穿到后续语句或正常出口;
/// - 显式早退落地为终态节点,不伪造"早退 → 正常出口"的边(终态语义留给 ICFG);
/// - 已终止路径之后的语句不可达,不再产出节点,也不伪造入边。
#[derive(Debug)]
pub struct CfgBuilder {
    fn_id: String,
    file: String,
    language: Language,
    source_lines: (u32, u32),
    nodes: Vec<CfgNode>,
    edges: Vec<CfgEdge>,
    seen_edges: BTreeSet<(String, String, CfgEdgeKind)>,
    next_node: usize,
    next_edge: usize,
    normal_exit: Option<String>,
    exception_exit: Option<String>,
}

impl CfgBuilder {
    /// 新建构建器;`source_lines` 为目标函数的行范围(1 基,含两端)。
    pub fn new(
        fn_id: impl Into<String>,
        file: impl Into<String>,
        language: Language,
        source_lines: (u32, u32),
    ) -> Self {
        let (start, end) = source_lines;
        Self {
            fn_id: fn_id.into(),
            file: file.into(),
            language,
            source_lines: (start, end.max(start)),
            nodes: Vec::new(),
            edges: Vec::new(),
            seen_edges: BTreeSet::new(),
            next_node: 0,
            next_edge: 0,
            normal_exit: None,
            exception_exit: None,
        }
    }

    /// 把大纲拼装成 CFG。
    pub fn build(mut self, outline: &CfgOutline) -> BusinessCfg {
        let entry_line = self.source_lines.0;
        let entry = format!("{}#entry", self.fn_id);
        self.nodes.push(CfgNode {
            id: entry.clone(),
            kind: CfgNodeKind::Entry,
            line: entry_line,
            end_line: entry_line,
            label: "entry".to_string(),
            ..CfgNode::default()
        });
        let open = self.emit(
            outline,
            vec![Pending {
                from: entry.clone(),
                kind: CfgEdgeKind::Sequential,
            }],
        );
        if !open.is_empty() {
            let exit = self.ensure_normal_exit();
            for pending in open {
                self.push_edge(&pending.from, &exit, pending.kind);
            }
        }
        let mut cfg = BusinessCfg {
            fn_id: self.fn_id,
            file: self.file,
            language: self.language,
            entry,
            nodes: self.nodes,
            edges: self.edges,
            normal_exit: self.normal_exit,
            exception_exit: self.exception_exit,
            continuation_ids: Vec::new(),
            has_opaque: false,
            source_lines: self.source_lines,
            focused_spans: Vec::new(),
        };
        cfg.refresh();
        cfg
    }

    // ---- 大纲递归 -----------------------------------------------------------

    /// 按大纲展开控制流,返回仍未连边的悬挂端口。
    fn emit(&mut self, outline: &CfgOutline, incoming: Vec<Pending>) -> Vec<Pending> {
        if incoming.is_empty() {
            return Vec::new();
        }
        match outline {
            CfgOutline::Seq(items) => {
                let mut pending = incoming;
                for item in items {
                    if pending.is_empty() {
                        // 前驱路径全部终止:后续语句不可达,不再产出节点。
                        break;
                    }
                    pending = self.emit(item, pending);
                }
                pending
            }
            CfgOutline::Step(step) => {
                let id = self.push_step(step);
                self.connect(&incoming, &id);
                vec![Pending {
                    from: id,
                    kind: CfgEdgeKind::Sequential,
                }]
            }
            CfgOutline::EarlyExit(exit) => {
                let id = self.next_id();
                self.nodes.push(CfgNode {
                    id: id.clone(),
                    kind: CfgNodeKind::EarlyExit,
                    line: exit.line,
                    end_line: exit.line,
                    label: truncate_label(&exit.label, LABEL_MAX_CHARS),
                    propagates_error: exit.propagates_error,
                    ..CfgNode::default()
                });
                self.connect(&incoming, &id);
                Vec::new()
            }
            CfgOutline::Branch(branch) => self.emit_branch(branch, incoming),
            CfgOutline::Loop(loop_region) => self.emit_loop(loop_region, incoming),
            CfgOutline::Try(try_region) => self.emit_try(try_region, incoming),
        }
    }

    /// 条件分叉:分支头扇出,返回各分支的悬挂端口。
    fn emit_branch(&mut self, branch: &CfgBranch, incoming: Vec<Pending>) -> Vec<Pending> {
        let head = self.next_id();
        self.nodes.push(CfgNode {
            id: head.clone(),
            kind: CfgNodeKind::BranchHead,
            line: branch.line,
            end_line: branch.line,
            label: if branch.semantic == BranchSemantic::ErrorCheck {
                truncate_label_preserving_tail(&branch.label, PREDICATE_MAX_CHARS, '?')
            } else {
                truncate_label(&branch.label, PREDICATE_MAX_CHARS)
            },
            branch_semantic: Some(branch.semantic),
            ..CfgNode::default()
        });
        self.connect(&incoming, &head);
        // `switch`/`match` 的多路分支一律 `BranchCase`;普通 `if` 用真/假两路。
        let case_mode = branch.alternatives.iter().any(|alt| !alt.label.is_empty());
        let mut open = self.emit(
            &branch.consequence,
            vec![Pending {
                from: head.clone(),
                kind: if case_mode {
                    CfgEdgeKind::BranchCase
                } else {
                    CfgEdgeKind::BranchTrue
                },
            }],
        );
        match branch.alternatives.len() {
            0 => open.push(Pending {
                from: head,
                kind: CfgEdgeKind::BranchFalse,
            }),
            1 if !case_mode => {
                if let Some(alt) = branch.alternatives.first() {
                    open.extend(self.emit(
                        &alt.body,
                        vec![Pending {
                            from: head,
                            kind: CfgEdgeKind::BranchFalse,
                        }],
                    ));
                }
            }
            _ => {
                for alt in &branch.alternatives {
                    open.extend(self.emit(
                        &alt.body,
                        vec![Pending {
                            from: head.clone(),
                            kind: CfgEdgeKind::BranchCase,
                        }],
                    ));
                }
            }
        }
        open
    }

    /// 循环:体内尾部回连循环头,循环头以 `LoopExit` 挂到后继语句。
    fn emit_loop(&mut self, loop_region: &CfgLoop, incoming: Vec<Pending>) -> Vec<Pending> {
        let header = self.next_id();
        self.nodes.push(CfgNode {
            id: header.clone(),
            kind: CfgNodeKind::LoopHeader,
            line: loop_region.line,
            end_line: loop_region.line,
            label: truncate_label(&loop_region.label, LABEL_MAX_CHARS),
            ..CfgNode::default()
        });
        self.connect(&incoming, &header);
        let tails = self.emit(
            &loop_region.body,
            vec![Pending {
                from: header.clone(),
                kind: CfgEdgeKind::LoopEnter,
            }],
        );
        for tail in tails {
            self.push_edge(&tail.from, &header, CfgEdgeKind::LoopBack);
        }
        vec![Pending {
            from: header,
            kind: CfgEdgeKind::LoopExit,
        }]
    }

    /// `try`/`catch`/`finally`:catch 单分派头,`finally` 按出口类展开。
    ///
    /// 口径:
    /// - `try` 体内(不含 catch 体)的抛出点先连到各 catch 分派头;没有 catch 时,
    ///   未捕获异常必须先经过 `finally` 再落异常出口;
    /// - 不携带错误的早退(`return 401`)保留在原位作为守卫的受控节点,同时把
    ///   `finally` 走一遍,之后**重新落成同样的早退终态**——既不贯穿到后续语句,
    ///   也不会被接到正常出口;
    /// - `catch` 体里携带错误的早退向 `try` 外传播,同样经过 `finally` 到异常出口;
    /// - `finally` 只在每条实际路径上出现一次:正常流一份、每个早退一份、未捕获异常
    ///   一份;全部路径都提前退出时不再伪造正常出口。
    fn emit_try(&mut self, try_region: &CfgTry, incoming: Vec<Pending>) -> Vec<Pending> {
        let region_start = self.nodes.len();
        let mut open = self.emit(&try_region.body, incoming);
        // `try` 体内的调用一律按"可能抛出"处理(不猜,只保守标注)。
        for node in &mut self.nodes[region_start..] {
            if node.kind.is_call_like() {
                node.may_throw = true;
            }
        }
        // 已有后继的早退/异常出口说明它已经被内层 `try` 接过线,不能重复接线。
        let body_throwers: Vec<String> = self.nodes[region_start..]
            .iter()
            .filter(|node| {
                node.may_throw
                    || (node.kind == CfgNodeKind::EarlyExit
                        && node.propagates_error
                        && !self.has_successor(&node.id))
            })
            .map(|node| node.id.clone())
            .collect();
        let catch_start = self.nodes.len();
        for catch in &try_region.catches {
            let head = self.next_id();
            self.nodes.push(CfgNode {
                id: head.clone(),
                kind: CfgNodeKind::BranchHead,
                line: catch.line,
                end_line: catch.line,
                label: truncate_label(&catch.label, LABEL_MAX_CHARS),
                branch_semantic: Some(BranchSemantic::ErrorCheck),
                ..CfgNode::default()
            });
            for thrower in &body_throwers {
                self.push_edge(thrower, &head, CfgEdgeKind::Exception);
            }
            let ends = self.emit(
                &catch.body,
                vec![Pending {
                    from: head,
                    kind: CfgEdgeKind::Sequential,
                }],
            );
            open.extend(ends);
        }
        // `catch` 体内携带错误的早退向 `try` 外传播(不能再回到本 catch)。
        let catch_throwers: Vec<String> = self.nodes[catch_start..]
            .iter()
            .filter(|node| {
                node.kind == CfgNodeKind::EarlyExit
                    && node.propagates_error
                    && !self.has_successor(&node.id)
            })
            .map(|node| node.id.clone())
            .collect();
        // 不携带错误的早退:必须经过 `finally`,之后仍以同样的终态结束。
        let early_exits: Vec<(String, u32, String)> = self.nodes[region_start..]
            .iter()
            .filter(|node| {
                node.kind == CfgNodeKind::EarlyExit
                    && !node.propagates_error
                    && !self.has_successor(&node.id)
            })
            .map(|node| (node.id.clone(), node.line, node.label.clone()))
            .collect();
        // 逃出本 `try` 的异常:有 catch 时是 catch 体内的抛出点,否则是 try 体内的抛出点。
        let escaping: Vec<String> = if try_region.catches.is_empty() {
            body_throwers
        } else {
            catch_throwers
        };
        let Some(finally) = &try_region.finally else {
            if !escaping.is_empty() {
                let exit = self.ensure_exception_exit();
                for thrower in &escaping {
                    self.push_edge(thrower, &exit, CfgEdgeKind::Exception);
                }
            }
            return open;
        };
        // 1) 未捕获异常:先经过 `finally`,再落异常出口(全部抛出点共用一份)。
        if !escaping.is_empty() {
            let pending: Vec<Pending> = escaping
                .iter()
                .map(|id| Pending {
                    from: id.clone(),
                    kind: CfgEdgeKind::Exception,
                })
                .collect();
            let tails = self.emit(finally, pending);
            if !tails.is_empty() {
                let exit = self.ensure_exception_exit();
                for tail in tails {
                    self.push_edge(&tail.from, &exit, CfgEdgeKind::Exception);
                }
            }
        }
        // 2) 早退:每个早退单独走一遍 `finally`,然后重新落成同一终态。
        for (id, line, label) in &early_exits {
            let pending = vec![Pending {
                from: id.clone(),
                kind: CfgEdgeKind::Sequential,
            }];
            let tails = self.emit(finally, pending);
            if tails.is_empty() {
                // `finally` 自己也提前退出:以 `finally` 内的出口为准。
                continue;
            }
            let terminal = self.next_id();
            self.nodes.push(CfgNode {
                id: terminal.clone(),
                kind: CfgNodeKind::EarlyExit,
                line: *line,
                end_line: *line,
                label: label.clone(),
                ..CfgNode::default()
            });
            for tail in tails {
                self.push_edge(&tail.from, &terminal, CfgEdgeKind::Sequential);
            }
        }
        // 3) 正常流:try/catch 的汇合点走一遍 `finally`,再继续后续语句。
        if open.is_empty() {
            return Vec::new();
        }
        self.emit(finally, open)
    }

    // ---- 节点/边写入 -------------------------------------------------------

    /// 该节点是否已经有后继边(被内层 `try` 接过线的早退/抛出点不再重复接线)。
    fn has_successor(&self, id: &str) -> bool {
        self.edges.iter().any(|edge| edge.src == id)
    }

    fn next_id(&mut self) -> String {
        self.next_node += 1;
        format!("{}#n{}", self.fn_id, self.next_node)
    }

    fn push_step(&mut self, step: &CfgStep) -> String {
        let id = self.next_id();
        self.nodes.push(CfgNode {
            id: id.clone(),
            kind: step.kind,
            line: step.line,
            end_line: step.end_line.max(step.line),
            label: step.label.clone(),
            callee: step.callee.clone(),
            effects: step.effects.clone(),
            may_throw: step.may_throw,
            opaque_reason: step.opaque_reason.clone(),
            ..CfgNode::default()
        });
        id
    }

    fn connect(&mut self, pending: &[Pending], to: &str) {
        for edge in pending {
            self.push_edge(&edge.from, to, edge.kind);
        }
    }

    fn push_edge(&mut self, from: &str, to: &str, kind: CfgEdgeKind) {
        if from == to || from.is_empty() || to.is_empty() {
            return;
        }
        let key = (from.to_string(), to.to_string(), kind);
        if !self.seen_edges.insert(key) {
            return;
        }
        self.next_edge += 1;
        self.edges.push(CfgEdge {
            id: format!("{}#e{}", self.fn_id, self.next_edge),
            src: from.to_string(),
            dst: to.to_string(),
            kind,
            is_back_edge: kind.is_back_edge(),
        });
    }

    fn ensure_normal_exit(&mut self) -> String {
        if let Some(id) = &self.normal_exit {
            return id.clone();
        }
        let id = format!("{}#exit:normal", self.fn_id);
        let line = self.source_lines.1;
        self.nodes.push(CfgNode {
            id: id.clone(),
            kind: CfgNodeKind::NormalExit,
            line,
            end_line: line,
            label: "return".to_string(),
            ..CfgNode::default()
        });
        self.normal_exit = Some(id.clone());
        id
    }

    fn ensure_exception_exit(&mut self) -> String {
        if let Some(id) = &self.exception_exit {
            return id.clone();
        }
        let id = format!("{}#exit:exception", self.fn_id);
        let line = self.source_lines.1;
        self.nodes.push(CfgNode {
            id: id.clone(),
            kind: CfgNodeKind::ExceptionExit,
            line,
            end_line: line,
            label: "uncaught exception".to_string(),
            propagates_error: true,
            ..CfgNode::default()
        });
        self.exception_exit = Some(id.clone());
        id
    }
}

/// 洋葱拆分结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnionSplit {
    /// 续体之前的阶段(含续体节点本身与短路早退)。
    pub pre: BusinessCfg,
    /// 续体之后的阶段(接收上游响应/异常回流的后续审计等节点)。
    pub post: BusinessCfg,
    /// 原始 CFG 里出现的续体节点 ID(按构造顺序)。
    #[serde(default)]
    pub continuation_ids: Vec<String>,
    /// 是否存在续体之后的阶段(无续体或续体后无节点时为 `false`)。
    #[serde(default)]
    pub has_post_phase: bool,
}

/// 按续体把中间件 CFG 拆成 `PrePhase` / `PostPhase`。
///
/// 口径:
/// - 拆分锚点取"从入口可达的第一个续体节点";没有可达续体时退回构造顺序第一个;
/// - `PrePhase` = 入口侧可达集,**不穿过**续体节点(续体本身留在 `PrePhase` 作为阶段终点),
///   因此续体前的鉴权早退分叉与短路出口完整保留在 `PrePhase`;
/// - `PostPhase` = 续体全部后继的可达集,续体后的审计日志等节点完整保留在 `PostPhase`;
/// - 两阶段都按原构造顺序过滤节点/边,ID 不变,便于与完整 CFG 对账。
pub fn split_onion_cfg(cfg: &BusinessCfg) -> OnionSplit {
    let continuations: Vec<String> = cfg
        .nodes
        .iter()
        .filter(|node| node.kind == CfgNodeKind::Continuation)
        .map(|node| node.id.clone())
        .collect();
    let empty_post = BusinessCfg::empty(cfg.fn_id.clone(), cfg.file.clone(), cfg.language);
    if continuations.is_empty() || cfg.entry.is_empty() {
        return OnionSplit {
            pre: cfg.clone(),
            post: empty_post,
            continuation_ids: continuations,
            has_post_phase: false,
        };
    }
    let split = first_reachable_continuation(cfg, &continuations);
    let pre_ids = reachable_from(cfg, &cfg.entry, Some(&split));
    let post_ids = reachable_after(cfg, &split);
    let post_entry = cfg
        .edges
        .iter()
        .filter(|edge| edge.src == split && post_ids.contains(&edge.dst))
        .map(|edge| edge.dst.clone())
        .next()
        .or_else(|| {
            cfg.nodes
                .iter()
                .find(|node| post_ids.contains(&node.id))
                .map(|node| node.id.clone())
        });
    let pre = project(cfg, &pre_ids, cfg.entry.clone());
    let post = match post_entry {
        Some(entry) if !post_ids.is_empty() => project(cfg, &post_ids, entry),
        _ => empty_post,
    };
    let has_post_phase = !post.nodes.is_empty();
    OnionSplit {
        pre,
        post,
        continuation_ids: continuations,
        has_post_phase,
    }
}

/// 从入口可达的第一个续体(按 BFS 访问顺序)。
fn first_reachable_continuation(cfg: &BusinessCfg, continuations: &[String]) -> String {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    seen.insert(cfg.entry.clone());
    queue.push_back(cfg.entry.clone());
    while let Some(id) = queue.pop_front() {
        if continuations.iter().any(|candidate| candidate == &id) {
            return id;
        }
        for edge in cfg.edges.iter().filter(|edge| edge.src == id) {
            if seen.insert(edge.dst.clone()) {
                queue.push_back(edge.dst.clone());
            }
        }
    }
    continuations
        .first()
        .cloned()
        .unwrap_or_else(|| cfg.entry.clone())
}

/// 入口侧可达集;`stop` 节点计入集合但不再展开其后继。
fn reachable_from(cfg: &BusinessCfg, entry: &str, stop: Option<&str>) -> BTreeSet<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    if entry.is_empty() {
        return seen;
    }
    seen.insert(entry.to_string());
    queue.push_back(entry.to_string());
    while let Some(id) = queue.pop_front() {
        if stop.is_some_and(|stop| stop == id) {
            continue;
        }
        for edge in cfg.edges.iter().filter(|edge| edge.src == id) {
            if seen.insert(edge.dst.clone()) {
                queue.push_back(edge.dst.clone());
            }
        }
    }
    seen
}

/// 某节点全部后继的可达集。
fn reachable_after(cfg: &BusinessCfg, from: &str) -> BTreeSet<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for edge in cfg.edges.iter().filter(|edge| edge.src == from) {
        if seen.insert(edge.dst.clone()) {
            queue.push_back(edge.dst.clone());
        }
    }
    while let Some(id) = queue.pop_front() {
        for edge in cfg.edges.iter().filter(|edge| edge.src == id) {
            if seen.insert(edge.dst.clone()) {
                queue.push_back(edge.dst.clone());
            }
        }
    }
    seen
}

/// 按节点集合投影出子 CFG(节点/边顺序与 ID 保持不变)。
fn project(cfg: &BusinessCfg, keep: &BTreeSet<String>, entry: String) -> BusinessCfg {
    let nodes: Vec<CfgNode> = cfg
        .nodes
        .iter()
        .filter(|node| keep.contains(&node.id))
        .cloned()
        .collect();
    let edges: Vec<CfgEdge> = cfg
        .edges
        .iter()
        .filter(|edge| keep.contains(&edge.src) && keep.contains(&edge.dst))
        .cloned()
        .collect();
    let mut projected = BusinessCfg {
        fn_id: cfg.fn_id.clone(),
        file: cfg.file.clone(),
        language: cfg.language,
        entry,
        nodes,
        edges,
        normal_exit: cfg.normal_exit.clone().filter(|id| keep.contains(id)),
        exception_exit: cfg.exception_exit.clone().filter(|id| keep.contains(id)),
        continuation_ids: Vec::new(),
        has_opaque: false,
        source_lines: cfg.source_lines,
        focused_spans: cfg.focused_spans.clone(),
    };
    projected.refresh();
    projected
}

/// 归一化谓词文本:折叠空白、剥离多余外层括号、按上限截断。
///
/// 只做纯文本整理(不含任何语言关键字),语言 crate 负责把各自语法归一化后
/// 再交给本函数收口。
pub fn normalize_predicate(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let stripped = strip_redundant_parens(collapsed.trim());
    truncate_label(stripped, PREDICATE_MAX_CHARS)
}

/// `ErrorCheck` 谓词先归一化，再截断时保留行尾 `?`：长表达式仍明确是错误传播检查。
fn normalize_error_check_predicate(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let stripped = strip_redundant_parens(collapsed.trim());
    truncate_label_preserving_tail(stripped, PREDICATE_MAX_CHARS, '?')
}

fn truncate_label_preserving_tail(text: &str, max_chars: usize, tail: char) -> String {
    let trimmed = text.trim_end();
    let Some(core) = trimmed.strip_suffix(tail) else {
        return truncate_label(trimmed, max_chars);
    };
    let core = core.trim_end();
    if max_chars == 0 {
        return tail.to_string();
    }
    let mut chars = core.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...{tail}")
    } else {
        format!("{head}{tail}")
    }
}

/// 折叠空白成单行并按字符上限截断(超出追加 `...`)。
pub fn truncate_label(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

/// 剥离整段被一对括号完整包住的外层括号(`((a && b))` → `a && b`)。
fn strip_redundant_parens(text: &str) -> &str {
    let mut current = text.trim();
    loop {
        if !(current.starts_with('(') && current.ends_with(')')) {
            return current;
        }
        let mut depth = 0_i32;
        let mut wraps_all = true;
        for (index, ch) in current.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && index + 1 < current.len() {
                        wraps_all = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !wraps_all || depth != 0 {
            return current;
        }
        current = current
            .get(1..current.len().saturating_sub(1))
            .unwrap_or_default()
            .trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "src/handler.rs";
    const FN: &str = "src/handler.rs::handler";

    fn builder() -> CfgBuilder {
        CfgBuilder::new(FN, FILE, Language::Rust, (1, 12))
    }

    fn kinds(cfg: &BusinessCfg) -> Vec<CfgNodeKind> {
        cfg.nodes.iter().map(|node| node.kind).collect()
    }

    fn node_with_label<'a>(cfg: &'a BusinessCfg, label: &str) -> &'a CfgNode {
        cfg.nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("缺少标签为 {label} 的节点:{:?}", kinds(cfg)))
    }

    #[test]
    fn linear_steps_use_stable_ids_and_order() {
        let outline = CfgOutline::seq(vec![
            CfgOutline::action(2, "x += 1"),
            CfgOutline::call(3, "repo.save(x)", Some("save".to_string())),
        ]);
        let cfg = builder().build(&outline);
        assert_eq!(
            kinds(&cfg),
            vec![
                CfgNodeKind::Entry,
                CfgNodeKind::ActionBlock,
                CfgNodeKind::CallSite,
                CfgNodeKind::NormalExit
            ]
        );
        assert_eq!(cfg.entry, format!("{FN}#entry"));
        assert_eq!(cfg.nodes[1].id, format!("{FN}#n1"));
        assert_eq!(cfg.nodes[2].id, format!("{FN}#n2"));
        assert_eq!(
            cfg.normal_exit.as_deref(),
            Some(format!("{FN}#exit:normal").as_str())
        );
        assert_eq!(cfg.edges.len(), 3);
        assert!(
            cfg.edges
                .iter()
                .all(|edge| edge.kind == CfgEdgeKind::Sequential)
        );
        assert_eq!(cfg.nodes[2].callee.as_deref(), Some("save"));
        assert!(!cfg.has_opaque);
        // 同一份大纲两次构建逐字段相同(稳定 ID)。
        assert_eq!(cfg, builder().build(&outline));
    }

    #[test]
    fn branch_fans_out_and_keeps_early_exit_terminal() {
        let outline = CfgOutline::seq(vec![
            CfgOutline::branch(
                BranchSemantic::AuthCheck,
                2,
                "((token.is_none()))",
                CfgOutline::early_exit(2, "return unauthorized", false),
            ),
            CfgOutline::call(3, "handle(req)", Some("handle".to_string())),
        ]);
        let cfg = builder().build(&outline);
        let head = node_with_label(&cfg, "token.is_none()");
        assert_eq!(head.kind, CfgNodeKind::BranchHead);
        assert_eq!(head.branch_semantic, Some(BranchSemantic::AuthCheck));
        let early = node_with_label(&cfg, "return unauthorized");
        assert_eq!(early.kind, CfgNodeKind::EarlyExit);
        assert!(early.is_terminal());
        assert!(cfg.outgoing(&early.id).next().is_none());
        let handle = node_with_label(&cfg, "handle(req)");
        let edge_kinds: Vec<CfgEdgeKind> = cfg.outgoing(&head.id).map(|edge| edge.kind).collect();
        assert_eq!(
            edge_kinds,
            vec![CfgEdgeKind::BranchTrue, CfgEdgeKind::BranchFalse]
        );
        let false_edge = cfg
            .outgoing(&head.id)
            .find(|edge| edge.kind == CfgEdgeKind::BranchFalse)
            .map(|edge| edge.dst.clone());
        assert_eq!(false_edge.as_deref(), Some(handle.id.as_str()));
    }

    #[test]
    fn switch_like_branches_fan_out_as_cases() {
        let branch = CfgBranch::new(
            BranchSemantic::BizRule,
            3,
            "switch (code)",
            CfgOutline::early_exit(3, "return one", false),
        )
        .with_alternative("case 2", CfgOutline::early_exit(4, "return two", false))
        .with_alternative(
            "default",
            CfgOutline::early_exit(5, "return default", false),
        );
        let cfg = builder().build(&CfgOutline::Branch(Box::new(branch)));
        assert_eq!(
            cfg.edges
                .iter()
                .filter(|edge| edge.kind == CfgEdgeKind::BranchCase)
                .count(),
            3
        );
        // 三路都早退,不该伪造"落到正常出口"的边。
        assert!(cfg.normal_exit.is_none());
    }

    #[test]
    fn loop_has_back_edge_and_single_exit() {
        let outline = CfgOutline::loop_region(
            4,
            "for item in items",
            CfgOutline::call(5, "tx.execute(item)", Some("execute".to_string())),
        );
        let cfg = builder().build(&outline);
        let header = node_with_label(&cfg, "for item in items");
        assert_eq!(header.kind, CfgNodeKind::LoopHeader);
        let body = node_with_label(&cfg, "tx.execute(item)");
        let back = cfg
            .edges
            .iter()
            .find(|edge| edge.src == body.id && edge.dst == header.id)
            .expect("缺少循环回边");
        assert_eq!(back.kind, CfgEdgeKind::LoopBack);
        assert!(back.is_back_edge);
        assert!(
            cfg.outgoing(&header.id)
                .any(|edge| edge.kind == CfgEdgeKind::LoopEnter)
        );
        assert!(
            cfg.outgoing(&header.id)
                .any(|edge| edge.kind == CfgEdgeKind::LoopExit)
        );
    }

    #[test]
    fn try_body_stays_single_copy_across_catch_and_finally() {
        let outline = CfgOutline::try_region(
            CfgTry::new(
                3,
                "",
                CfgOutline::seq(vec![
                    CfgOutline::call(4, "repo.find(id)", Some("find".to_string())),
                    CfgOutline::call(5, "audit.log()", Some("log".to_string())),
                ]),
            )
            .with_catch(
                7,
                "NotFound",
                CfgOutline::call(8, "map(cause)", Some("map".to_string())),
            )
            .with_finally(CfgOutline::call(
                10,
                "metrics.inc()",
                Some("inc".to_string()),
            )),
        );
        let cfg = builder().build(&outline);
        // `try` 体只展开一次(无指数膨胀)。
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.label == "repo.find(id)")
                .count(),
            1
        );
        assert_eq!(
            cfg.nodes
                .iter()
                .filter(|node| node.label == "audit.log()")
                .count(),
            1
        );
        let call = node_with_label(&cfg, "repo.find(id)");
        assert!(call.may_throw, "try 体内调用必须保守标记可能抛出");
        let catch_head = node_with_label(&cfg, "NotFound");
        assert_eq!(catch_head.kind, CfgNodeKind::BranchHead);
        assert_eq!(catch_head.branch_semantic, Some(BranchSemantic::ErrorCheck));
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == catch_head.id && edge.kind == CfgEdgeKind::Exception),
            "缺少调用点到 catch 的异常边"
        );
        // 没有早退:正常流只需要一份 finally。
        let finally = cfg
            .nodes
            .iter()
            .filter(|node| node.label == "metrics.inc()")
            .collect::<Vec<_>>();
        assert_eq!(finally.len(), 1, "正常流汇合点只该有一份 finally");
        let exit = cfg.normal_exit.as_deref().expect("缺少正常出口");
        assert!(cfg.outgoing(&finally[0].id).any(|edge| edge.dst == exit));
    }

    #[test]
    fn early_exit_runs_finally_then_terminates_without_falling_through() {
        let outline = CfgOutline::seq(vec![
            CfgOutline::try_region(
                CfgTry::new(
                    3,
                    "",
                    CfgOutline::seq(vec![
                        CfgOutline::branch(
                            BranchSemantic::Guard,
                            4,
                            "!ok",
                            CfgOutline::early_exit(4, "return 401", false),
                        ),
                        CfgOutline::call(5, "write_db()", Some("write_db".to_string())),
                    ]),
                )
                .with_finally(CfgOutline::call(
                    6,
                    "unlock()",
                    Some("unlock".to_string()),
                )),
            ),
            CfgOutline::call(7, "after()", Some("after".to_string())),
        ]);
        let cfg = builder().build(&outline);
        let early = node_with_label(&cfg, "return 401");
        let after = node_with_label(&cfg, "after()");
        // 早退路径绝不能继续到后续语句。
        assert!(
            cfg.outgoing(&early.id).all(|edge| edge.dst != after.id),
            "早退路径不能贯穿 finally 落到后续语句"
        );
        let finally_id = cfg
            .outgoing(&early.id)
            .next()
            .map(|edge| edge.dst.clone())
            .expect("早退必须先经过 finally");
        assert_eq!(
            cfg.node(&finally_id).map(|node| node.label.as_str()),
            Some("unlock()")
        );
        let replica = cfg
            .outgoing(&finally_id)
            .next()
            .map(|edge| edge.dst.clone())
            .expect("finally 之后应重新落成早退终态");
        let replica_node = cfg.node(&replica).expect("缺少早退终态");
        assert_eq!(replica_node.kind, CfgNodeKind::EarlyExit);
        assert_eq!(replica_node.label, "return 401");
        assert!(
            cfg.outgoing(&replica).next().is_none(),
            "早退终态不得再有后继"
        );
        // 正常流仍然经过自己的 finally 副本继续到 after(写库调用本身还带异常副本)。
        let write = node_with_label(&cfg, "write_db()");
        let normal_finally = cfg
            .outgoing(&write.id)
            .map(|edge| edge.dst.clone())
            .find(|dst| cfg.outgoing(dst).any(|edge| edge.dst == after.id))
            .expect("正常流也要经过自己的 finally 副本");
        assert_eq!(
            cfg.node(&normal_finally).map(|node| node.label.as_str()),
            Some("unlock()")
        );
        assert_ne!(
            normal_finally, finally_id,
            "早退与正常流不能共用同一个 finally 节点"
        );
        assert!(
            cfg.outgoing(&normal_finally)
                .any(|edge| edge.dst == after.id)
        );
    }

    #[test]
    fn all_early_exits_with_finally_never_connect_normal_exit() {
        let outline = CfgOutline::try_region(
            CfgTry::new(3, "", CfgOutline::early_exit(4, "throw NotFound", true))
                .with_finally(CfgOutline::call(5, "unlock()", Some("unlock".to_string()))),
        );
        let cfg = builder().build(&outline);
        assert!(
            cfg.normal_exit.is_none(),
            "全部路径提前退出时不得伪造正常出口"
        );
        assert!(
            !cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::NormalExit),
            "不该出现任何正常出口节点"
        );
        let exit = cfg.exception_exit.clone().expect("缺少异常出口");
        let thrower = node_with_label(&cfg, "throw NotFound");
        let finally_id = cfg
            .outgoing(&thrower.id)
            .next()
            .map(|edge| edge.dst.clone())
            .expect("未捕获异常必须先经过 finally");
        assert_eq!(
            cfg.node(&finally_id).map(|node| node.label.as_str()),
            Some("unlock()")
        );
        assert!(
            cfg.outgoing(&finally_id)
                .any(|edge| { edge.dst == exit && edge.kind == CfgEdgeKind::Exception })
        );
    }

    #[test]
    fn uncaught_exception_passes_through_finally_before_exception_exit() {
        let outline = CfgOutline::try_region(
            CfgTry::new(
                3,
                "",
                CfgOutline::call(4, "risky()", Some("risky".to_string())),
            )
            .with_finally(CfgOutline::call(5, "unlock()", Some("unlock".to_string()))),
        );
        let cfg = builder().build(&outline);
        let exit = cfg.exception_exit.clone().expect("缺少异常出口");
        let risky = node_with_label(&cfg, "risky()");
        let finally = cfg
            .nodes
            .iter()
            .find(|node| {
                node.label == "unlock()"
                    && cfg
                        .outgoing(&node.id)
                        .any(|edge| edge.dst == exit && edge.kind == CfgEdgeKind::Exception)
            })
            .unwrap_or_else(|| panic!("异常路径必须先经过 finally:{:?}", kinds(&cfg)));
        assert!(
            cfg.outgoing(&risky.id).any(|edge| edge.dst == finally.id),
            "调用点异常边要先落到 finally"
        );
        assert!(
            !cfg.outgoing(&risky.id)
                .any(|edge| edge.dst == exit && edge.kind == CfgEdgeKind::Exception),
            "未捕获异常不能绕过 finally"
        );
    }

    #[test]
    fn catch_early_exit_still_runs_finally_and_terminates() {
        let outline = CfgOutline::try_region(
            CfgTry::new(
                3,
                "",
                CfgOutline::call(4, "repo.find(id)", Some("find".to_string())),
            )
            .with_catch(
                6,
                "NotFound",
                CfgOutline::early_exit(7, "return not found", false),
            )
            .with_finally(CfgOutline::call(9, "unlock()", Some("unlock".to_string()))),
        );
        let cfg = builder().build(&outline);
        let early = node_with_label(&cfg, "return not found");
        let finally_id = cfg
            .outgoing(&early.id)
            .next()
            .map(|edge| edge.dst.clone())
            .expect("catch 里的早退也要经过 finally");
        let replica = cfg
            .outgoing(&finally_id)
            .next()
            .map(|edge| edge.dst.clone())
            .expect("finally 之后应重新落成早退终态");
        assert_eq!(
            cfg.node(&replica).map(|node| node.kind),
            Some(CfgNodeKind::EarlyExit)
        );
        assert!(cfg.outgoing(&replica).next().is_none());
        // 正常流(call 未抛出)继续到正常出口。
        let exit = cfg.normal_exit.as_deref().expect("缺少正常出口");
        assert!(
            cfg.nodes.iter().any(|node| {
                node.label == "unlock()" && cfg.outgoing(&node.id).any(|edge| edge.dst == exit)
            }),
            "正常流仍需自己的 finally 副本接到正常出口"
        );
    }

    #[test]
    fn try_without_catch_reaches_exception_exit() {
        let outline = CfgOutline::try_region(CfgTry::new(
            3,
            "",
            CfgOutline::call(4, "risky()", Some("risky".to_string())),
        ));
        let cfg = builder().build(&outline);
        let exit = cfg.exception_exit.clone().expect("缺少异常出口");
        let call = node_with_label(&cfg, "risky()");
        assert!(
            cfg.outgoing(&call.id)
                .any(|edge| edge.dst == exit && edge.kind == CfgEdgeKind::Exception)
        );
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::ExceptionExit)
        );
    }

    #[test]
    fn split_onion_cfg_keeps_pre_early_exit_and_post_audit() {
        let outline = CfgOutline::seq(vec![
            CfgOutline::branch(
                BranchSemantic::AuthCheck,
                2,
                "token.is_none()",
                CfgOutline::early_exit(2, "return unauthorized", false),
            ),
            CfgOutline::continuation(4, "next.run(request)"),
            CfgOutline::call(6, "audit.log(user)", Some("log".to_string())),
        ]);
        let cfg = builder().build(&outline);
        assert_eq!(cfg.continuation_ids.len(), 1);
        let split = split_onion_cfg(&cfg);
        assert!(split.has_post_phase);
        assert_eq!(split.continuation_ids.len(), 1);
        // PrePhase:入口 + 分支头 + 早退 + 续体,且不含续体后的审计节点。
        assert!(
            split
                .pre
                .nodes
                .iter()
                .any(|node| node.label == "return unauthorized")
        );
        assert!(
            split
                .pre
                .nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::Continuation)
        );
        assert!(
            !split
                .pre
                .nodes
                .iter()
                .any(|node| node.label == "audit.log(user)"),
            "续体之后的节点不应留在 PrePhase"
        );
        // PostPhase:审计节点 + 正常出口,且不含续体节点本身。
        assert!(
            split
                .post
                .nodes
                .iter()
                .any(|node| node.label == "audit.log(user)")
        );
        assert!(
            !split
                .post
                .nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::Continuation)
        );
        assert_eq!(
            split.post.entry,
            node_with_label(&cfg, "audit.log(user)").id
        );
        assert_eq!(
            split.post.normal_exit.as_deref(),
            Some(format!("{FN}#exit:normal").as_str())
        );
    }

    #[test]
    fn split_without_continuation_is_identity() {
        let cfg = builder().build(&CfgOutline::action(2, "x += 1"));
        let split = split_onion_cfg(&cfg);
        assert!(!split.has_post_phase);
        assert_eq!(split.pre, cfg);
        assert!(split.post.is_empty());
    }

    #[test]
    fn opaque_cfg_is_flagged_and_never_empty() {
        let cfg = BusinessCfg::opaque(FN, FILE, Language::Go, 7, "unsupported_syntax");
        assert!(cfg.has_opaque);
        assert!(
            cfg.nodes
                .iter()
                .any(|node| node.kind == CfgNodeKind::OpaqueStep)
        );
        assert_eq!(
            cfg.nodes.first().map(|node| node.kind),
            Some(CfgNodeKind::Entry)
        );
        assert!(cfg.normal_exit.is_some());
        assert_eq!(cfg.source_lines, (7, 7));
    }

    #[test]
    fn business_cfg_round_trips_through_json() {
        let cfg = builder().build(&CfgOutline::seq(vec![
            CfgOutline::branch(
                BranchSemantic::CacheCheck,
                2,
                "cache.get(id).is_some()",
                CfgOutline::early_exit(2, "return cached", false),
            ),
            CfgOutline::effect(
                4,
                "tx.commit()",
                CfgEffect::new(EffectKind::TxCommit, "orders"),
            ),
        ]));
        let json = serde_json::to_string(&cfg).expect("序列化失败");
        let restored: BusinessCfg = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, cfg);
    }

    #[test]
    fn registry_keeps_languages_sorted_and_degrades_without_extractor() {
        struct Dummy;
        impl CfgExtractor for Dummy {
            fn language(&self) -> Language {
                Language::Go
            }

            fn lower_business_cfg(
                &self,
                file: &SourceFile<'_>,
                targets: &[FnCfgTarget],
            ) -> Result<Vec<BusinessCfg>> {
                Ok(targets
                    .iter()
                    .map(|target| {
                        BusinessCfg::opaque(
                            target.fn_id.clone(),
                            file.path,
                            file.language,
                            target.start_line,
                            "dummy",
                        )
                    })
                    .collect())
            }
        }

        struct OtherDummy;
        impl CfgExtractor for OtherDummy {
            fn language(&self) -> Language {
                Language::JavaScript
            }

            fn lower_business_cfg(
                &self,
                _file: &SourceFile<'_>,
                _targets: &[FnCfgTarget],
            ) -> Result<Vec<BusinessCfg>> {
                Ok(Vec::new())
            }
        }

        let mut registry = CfgExtractorRegistry::new();
        assert!(registry.is_empty());
        registry.register(Box::new(Dummy));
        registry.register(Box::new(OtherDummy));
        assert_eq!(registry.len(), 2);
        assert_eq!(
            registry.languages(),
            vec![Language::Go, Language::JavaScript]
        );
        assert!(registry.get(Language::Go).is_some());
        assert!(registry.get(Language::Rust).is_none());

        let source = SourceFile {
            path: "svc.go",
            source: "func f() {}",
            language: Language::Go,
        };
        let targets = vec![FnCfgTarget::new("svc.go::f", "f", 1, 1)];
        let cfgs = registry.lower(&source, &targets).expect("降级失败");
        assert_eq!(cfgs.len(), 1);
        assert!(cfgs[0].has_opaque);

        let python = SourceFile {
            path: "svc.py",
            source: "def f(): pass",
            language: Language::Python,
        };
        let degraded = registry.lower(&python, &targets).expect("降级失败");
        assert_eq!(degraded.len(), 1);
        assert!(degraded[0].has_opaque);
    }

    #[test]
    fn predicate_normalization_strips_parens_and_whitespace() {
        assert_eq!(normalize_predicate("((user == null))"), "user == null");
        assert_eq!(normalize_predicate("  a  &&\n  b  "), "a && b");
        assert_eq!(normalize_predicate("(a) && (b)"), "(a) && (b)");
        let long = "x".repeat(PREDICATE_MAX_CHARS + 10);
        let normalized = normalize_predicate(&long);
        assert!(normalized.ends_with("..."));
        assert_eq!(normalized.chars().count(), PREDICATE_MAX_CHARS + 3);
        assert_eq!(truncate_label("a\n b\tc", 32), "a b c");
        assert_eq!(truncate_label("abcdef", 3), "abc...");
    }

    #[test]
    fn error_check_predicates_keep_trailing_question_mark_when_truncated() {
        let long = format!("query.usize(\"{}\")?", "x".repeat(PREDICATE_MAX_CHARS));
        let branch = CfgBranch::new(
            BranchSemantic::ErrorCheck,
            7,
            &long,
            CfgOutline::early_exit(7, "? query.usize", true),
        );
        assert!(branch.label.ends_with("...?"));
        let cfg = builder().build(&CfgOutline::Branch(Box::new(branch)));
        let head = cfg
            .nodes
            .iter()
            .find(|node| node.kind == CfgNodeKind::BranchHead)
            .expect("缺少 ErrorCheck 分支头");
        assert!(head.label.ends_with("...?"));
        assert_eq!(head.branch_semantic, Some(BranchSemantic::ErrorCheck));
        let short = CfgBranch::new(
            BranchSemantic::ErrorCheck,
            3,
            "repo.find(id)?",
            CfgOutline::seq(Vec::new()),
        );
        assert_eq!(short.label, "repo.find(id)?");
    }

    #[test]
    fn opaque_and_unsupported_steps_are_kept_visible() {
        let cfg = builder().build(&CfgOutline::seq(vec![
            CfgOutline::opaque(2, "weird!(x)", "macro"),
            CfgOutline::action(3, "y = 1"),
        ]));
        assert!(cfg.has_opaque);
        let opaque = node_with_label(&cfg, "weird!(x)");
        assert_eq!(opaque.kind, CfgNodeKind::OpaqueStep);
        assert_eq!(opaque.opaque_reason.as_deref(), Some("macro"));
        // 复杂语法之后仍继续连边,绝不静默跳过。
        assert!(
            cfg.outgoing(&opaque.id)
                .any(|edge| edge.dst == node_with_label(&cfg, "y = 1").id)
        );
    }

    #[test]
    fn terminals_are_exits_without_successors() {
        let cfg = builder().build(&CfgOutline::seq(vec![
            CfgOutline::early_exit(2, "return early", false),
            CfgOutline::action(3, "unreachable"),
        ]));
        let terminals = cfg.terminals();
        assert_eq!(terminals.len(), 1);
        assert_eq!(terminals[0].kind, CfgNodeKind::EarlyExit);
        // 终态之后不可达的语句不再产出节点。
        assert!(!cfg.nodes.iter().any(|node| node.label == "unreachable"));
        assert!(cfg.normal_exit.is_none());
    }
}
