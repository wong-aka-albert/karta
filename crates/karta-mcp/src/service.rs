//! 图服务:加载图文件、维护**单一不可变发布快照**与查询前同步屏障契约。
//!
//! 本文件包含:
//! - [`GraphService`] —一个 server 进程服务一份图(按 `--graph` 绑定);
//! - [`ServiceSnapshot`] —图、清单、未解析盲区、失败原因与新鲜度永远**同代**;
//!   `reload`/同步器发布一次性替换整个 `Arc`,绝不逐锁写(杜绝跨锁撕裂读);
//! - [`GraphSynchronizer`] —由宿主(`karta-cli`)实现的读屏障契约,
//!   `karta-mcp` 不感知 `notify` 与语言解析器;
//! - [`QuerySyncHint`] / [`SyncMode`] / [`SyncTelemetry`] —屏障入参与摘要;
//! - [`ServiceStatus`] —给 MCP `status` 工具的状态快照。
//!
//! 并发模型:所有读路径只克隆**一次** `Arc<ServiceSnapshot>`,随后用同一代数据回答;
//! `generation` 单调递增,发布只发生在快照写锁内的一次整替换。同步调用(可能读盘、
//! 可能回调 [`GraphService::publish_snapshot`])永远在快照锁**外**执行,避免死锁。
//!
//! 读屏障的同步摘要(**耗时/解析数/删除数/全量回退/降级原因**)是**请求级**的:
//! [`GraphService::sync_before_query_with_telemetry`] 直接把本次 `(快照, 遥测)` 交给
//! 调用方,不再抢全局写锁改写 `ServiceSnapshot::last_sync`。这样 `snapshot` 模式不会
//! 复用上一次查询的摘要,并发查询之间也不会互相覆盖或清掉对方的降级原因。
//!
//! v0.1 是单图服务:多 workspace 路由(`root` 参数分桶)在 P2 接入;
//! 现在工具收到 `root` 会校验是否与当前图一致,避免悄悄查错仓库。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, CfgExtractorRegistry, IcfgBuildOptions, LazyCfgCache, build_business_icfg,
};
use karta_index::{
    GraphFile, IndexManifest, IndexOptions, IndexState, IndexStatus, StaleReport, UnresolvedRef,
    detect_stale,
};
use karta_model::{Graph, KartaError, Result};
use karta_view::{BusinessFlowView, business_flow_view, business_flow_view_from_icfg};
use serde::{Deserialize, Serialize};

use crate::source::WorkspaceSourceReader;

/// 没有注入同步器时的静态脏检间隔:每 3 秒最多扫一次 size+mtime,不读源码内容。
const STATIC_STALE_INTERVAL: Duration = Duration::from_secs(3);

/// 查询期同步模式(工具参数的 `sync_mode`)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// 默认读屏障:有脏文件才同步,经跨平台围栏确认后发布新快照。
    #[default]
    Auto,
    /// 强制一次全量 stat 对账(外部批量改文件、监听不可用时兜底)。
    Strict,
    /// 跳过同步,直接读当前代快照;调用方自担陈旧风险。
    Snapshot,
}

impl SyncMode {
    /// 线上短名(`auto` / `strict` / `snapshot`)。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Strict => "strict",
            Self::Snapshot => "snapshot",
        }
    }

    /// 解析线上短名;未知取值返回 `None`,由调用方报参数错误。
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim() {
            "auto" => Some(Self::Auto),
            "strict" => Some(Self::Strict),
            "snapshot" => Some(Self::Snapshot),
            _ => None,
        }
    }
}

impl std::fmt::Display for SyncMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// 查询入口传给同步器的轻量上下文提示(**构造期零磁盘 I/O**)。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuerySyncHint {
    /// 工具参数里**显式提到**的工作区相对路径(如 `impact.targets`、`scope`、`file`)。
    ///
    /// 语义是"**关注**":只参与读屏障的 L0 核验(元数据没变就不必构建)。只收路径样
    /// 参数,不会把任意符号名当路径;模糊符号/端点键(`query`/`symbol`/`entry`/`focus`/
    /// `from`/`to`)只在取值真的像源码路径时才贡献一项,以 `/` 开头的 HTTP 路由
    /// (如 `/api/orders`)、绝对路径、盘符与 `..` 穿越在这里**不会**出现。
    #[serde(default)]
    pub target_paths: Vec<String>,
    /// 调用方**显式声明已写入**的工作区相对路径(工具参数 `changed_files`)。
    ///
    /// 语义是"**已知的写**",与 [`QuerySyncHint::target_paths`] 严格区分:宿主必须
    /// 无条件把这批路径记脏并强制一次同步,写路径即使与上一代戳 `(size, mtime)` 完全
    /// 一致(同一时钟滴答内的等字节覆写、或被伪造的时间戳)也要读盘复核内容,
    /// 保证"写完 0 ms 即查"可见。
    #[serde(default)]
    pub changed_paths: Vec<String>,
    /// 同步模式。
    #[serde(default)]
    pub mode: SyncMode,
}

/// 同步器执行摘要,注入工具响应的 `freshness` 信封。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTelemetry {
    /// 本次同步发布(或确认)的快照代次。
    ///
    /// 同步器**必须**把它填成自己发布/确认的那一代(通常就是 `publish_snapshot` 之后
    /// 读回的服务代次)。服务用它判断这份摘要能否代表最终回答的那一代:不一致时改用
    /// [`ServiceSnapshot::last_sync`],绝不改写这里冒充新代。
    pub generation: u64,
    /// 本轮重新解析的文件数。
    pub parsed_files: usize,
    /// 本轮删除的文件数。
    pub removed_files: usize,
    /// 同步耗时(毫秒)。
    pub sync_ms: u64,
    /// 是否退化到全量扫描(监听溢出、容器丢事件等)。
    #[serde(default)]
    pub fallback_full_rescan: bool,
    /// 同步失败/降级原因;`Some` 时工具信封必须报 `state: "stale"`,绝不能伪 `ready`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded_reason: Option<String>,
}

impl SyncTelemetry {
    /// 一次诚实的降级摘要:保留旧图可查询,但标明这代数据不再可信。
    pub fn degraded(reason: impl Into<String>) -> Self {
        Self {
            degraded_reason: Some(reason.into()),
            ..Self::default()
        }
    }

    /// 明确「本次请求没有执行任何同步」的零值遥测(只带当前代次)。
    ///
    /// `snapshot` 模式与纯静态图的节流脏检都走这里:耗时、解析/删除文件数、全量回退与
    /// 降级原因一律为零,**绝不**把上一次查询的摘要冒充成本次耗时。
    pub fn untouched(generation: u64) -> Self {
        Self {
            generation,
            ..Self::default()
        }
    }

    /// 以服务当前代次为准改写 `generation`(服务是代次的唯一权威)。
    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    /// 是否处于降级(同步失败)状态。
    pub fn is_degraded(&self) -> bool {
        self.degraded_reason.is_some()
    }
}

/// 由宿主(`karta-cli`)实现的同步屏障;`karta-mcp` 不感知 `notify` 或语言解析器。
///
/// 实现方**必须**通过 [`GraphService::publish_snapshot`] 发布结果(通常持 `Weak`
/// 引用,避免 `Arc<GraphService>` ↔ 同步器循环)。
pub trait GraphSynchronizer: Send + Sync {
    /// 查询前调用:排空监听队列、经跨平台围栏确认变更、同步内存图并原子发布新快照。
    ///
    /// 返回 `Ok(telemetry)` 表示这代数据可用于回答;返回 `Err` 时服务保留上一代快照
    /// 继续可查询,但信封会诚实标 `stale` + `degraded_reason`。
    ///
    /// `telemetry.generation` **必须**是这次同步发布/确认的代次。若它与服务最终回答的
    /// 那一代不一致(同步期间后台又发布了新代),服务会改用那一代的权威摘要,不会把
    /// 旧代耗时/解析数冒充成新代。
    fn sync_before_query(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry>;

    /// 供 `status(operation=refresh)` 调用:强制执行一次全量对账并同步内存图。
    fn force_refresh(&self) -> Result<SyncTelemetry>;
}

/// 单一不可变发布快照:杜绝「图 / 清单 / 未解析盲区 / 状态」之间的跨锁撕裂读。
///
/// 读路径只克隆一次 `Arc<ServiceSnapshot>` 再解锁,因此同一次回答里的图、清单统计与
/// 未解析盲区一定出自同一 `generation`。
#[derive(Debug, Clone)]
pub struct ServiceSnapshot {
    /// 代次,单调递增;同一代内数据不可变。
    pub generation: u64,
    /// 工作区根(展示路径)。
    pub root: String,
    /// 当前图;`None` = 未加载。
    pub graph: Option<Arc<Graph>>,
    /// 索引清单;`None` = 纯内存图或清单缺失。
    pub manifest: Option<Arc<IndexManifest>>,
    /// 链接阶段丢弃的未解析引用(供工具汇报局部盲区)。
    pub dropped: Arc<[UnresolvedRef]>,
    /// 图文件存在但加载失败的原因;`None` = 没失败。
    pub failure: Option<String>,
    /// 上次(静态)脏检结果;`None` = 没检查/不知道。
    pub stale: Option<StaleReport>,
    /// 这一代**发布时**的同步摘要;纯静态图是默认值。
    ///
    /// 读屏障的同步摘要不再回写这里:它只属于发起那次查询的请求
    /// (见 `GraphService::sync_before_query_with_telemetry`)。
    pub last_sync: SyncTelemetry,
}

impl ServiceSnapshot {
    fn new(
        generation: u64,
        root: impl Into<String>,
        graph: Option<Arc<Graph>>,
        manifest: Option<Arc<IndexManifest>>,
        dropped: impl Into<Arc<[UnresolvedRef]>>,
        failure: Option<String>,
    ) -> Self {
        Self {
            generation,
            root: root.into(),
            graph,
            manifest,
            dropped: dropped.into(),
            failure,
            stale: None,
            last_sync: SyncTelemetry {
                generation,
                ..SyncTelemetry::default()
            },
        }
    }

    /// 当前图;未加载时给出可操作错误。
    ///
    /// 加载失败(索引损坏)时报的是**损坏原因**,不是"图不存在"——让 agent 知道该
    /// 重建索引而不是去检查路径。
    pub fn graph(&self) -> Result<Arc<Graph>> {
        if let Some(graph) = &self.graph {
            return Ok(Arc::clone(graph));
        }
        match &self.failure {
            Some(message) => Err(KartaError::InvalidGraph(message.clone())),
            None => Err(KartaError::NotFound(
                "图未加载;先运行 `karta index <path>` 或 `karta import`".into(),
            )),
        }
    }

    /// 索引可用状态(同代视图)。
    pub fn index_state(&self) -> IndexState {
        match (&self.graph, &self.failure) {
            (Some(_), _) => IndexState::Ready,
            (None, Some(_)) => IndexState::Failed,
            (None, None) => IndexState::Missing,
        }
    }

    /// 同步失败(降级)或源码脏检过期。
    pub fn is_degraded(&self) -> bool {
        self.last_sync.is_degraded()
    }

    /// `freshness.state`:失败 > 缺失 > 过期/降级 > 就绪。
    ///
    /// 同步失败**不伪 ready**:即使静态脏检报告是干净的,只要本次请求的同步遥测降级
    /// (或这一代快照自身带着宿主记录的降级)就是 `stale`。
    pub fn freshness_state(&self) -> &'static str {
        self.freshness_state_with(&self.last_sync)
    }

    /// 以**本次请求的遥测**判定 `freshness.state`(读路径的唯一口径)。
    ///
    /// 请求级遥测优先于快照自身的 `last_sync`:一次查询的失败只影响它自己,不会被后续
    /// 并发查询的成功遥测覆盖,也不会去覆盖别人。
    pub fn freshness_state_with(&self, telemetry: &SyncTelemetry) -> &'static str {
        match self.index_state() {
            IndexState::Failed => "failed",
            IndexState::Missing => "missing",
            IndexState::Ready => {
                if telemetry.is_degraded()
                    || self.is_degraded()
                    || self.stale.as_ref().is_some_and(StaleReport::is_stale)
                {
                    "stale"
                } else {
                    "ready"
                }
            }
        }
    }

    /// 本次请求要展示的降级原因:优先请求级遥测,其次这一代快照自身记录的降级。
    pub fn degraded_reason_with<'a>(&'a self, telemetry: &'a SyncTelemetry) -> Option<&'a str> {
        telemetry
            .degraded_reason
            .as_deref()
            .or(self.last_sync.degraded_reason.as_deref())
    }

    /// 同代 [`IndexStatus`](信封/`status` 工具共用,避免再读一次锁)。
    pub fn index_status(&self) -> IndexStatus {
        let mut index = match &self.graph {
            Some(graph) => IndexStatus::from_parts(graph, self.manifest.as_deref()),
            None => match &self.failure {
                Some(message) => IndexStatus::failed(self.root.as_str(), message.clone()),
                None => IndexStatus::missing(self.root.as_str()),
            },
        };
        if index.root.is_empty() {
            index.root = self.root.clone();
        }
        index.stale = self.stale.clone();
        index
    }

    /// 指定工作区相对文件内**没能连上**的引用(稳定排序,供工具汇报局部盲区)。
    ///
    /// 数据源是图文件的 `dropped`(链接输出),不是 `unresolved`(链接输入,含已解析)。
    pub fn unresolved_in_file(&self, file: &str) -> Vec<UnresolvedRef> {
        let mut items: Vec<UnresolvedRef> = self
            .dropped
            .iter()
            .filter(|item| item.file == file)
            .cloned()
            .collect();
        items.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.src.cmp(&right.src))
                .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
                .then_with(|| left.name.cmp(&right.name))
                .then_with(|| left.qualifier.cmp(&right.qualifier))
        });
        items
    }
}

/// 服务状态(扁平化索引状态,外加图文件路径与同步摘要)。
#[derive(Debug, Clone, Serialize)]
pub struct ServiceStatus {
    /// 索引状态。
    #[serde(flatten)]
    pub index: IndexStatus,
    /// 图文件路径(展示用);`None` = 纯内存图。
    pub graph_path: Option<String>,
    /// 本次状态读到的快照代次(单调递增;同代数据不可变)。
    pub generation: u64,
    /// 本次请求的同步摘要(读路径传请求级遥测;纯静态图是默认值)。
    pub last_sync: SyncTelemetry,
    /// 是否已注入同步屏障(决定 status(refresh) 走强制同步还是磁盘重载)。
    pub synchronizer: bool,
}

/// 一个 server 进程的图服务。
pub struct GraphService {
    /// 图文件路径;`None` = 纯内存图。
    graph_path: Option<PathBuf>,
    /// **唯一**的数据锁:整个快照一次替换,读路径克隆一次即解锁。
    snapshot: RwLock<Arc<ServiceSnapshot>>,
    /// 宿主注入的同步屏障;`None` = 纯静态图(只做节流脏检)。
    synchronizer: RwLock<Option<Arc<dyn GraphSynchronizer>>>,
    /// 静态脏检节流时钟(服务启动以来的微秒数;0 = 还没查过)。
    ///
    /// 它只是节流用的单调计数,**不是**快照数据,所以不参与同代读、也不会撕裂。
    static_check_micros: AtomicU64,
    /// 节流时钟的原点。
    started: Instant,
    /// 可选的 CFG 降级器注册表;宿主不注入时业务流只走纯摘要降级。
    cfg_extractors: Option<Arc<CfgExtractorRegistry>>,
    /// 按 `(file_hash, fn_id)` 复用的有界 CFG 片段缓存。
    cfg_cache: LazyCfgCache,
}

impl GraphService {
    /// 打开图文件;文件缺失也成功返回(状态为 `missing`),让 server 能先起来
    /// 并在工具调用时给出明确错误。
    ///
    /// 图文件损坏(JSON 坏、悬空边、schema 不兼容)同样不阻断启动:状态变
    /// `failed`,原因进 `warnings`,查询返回明确错误。宿主不该因为索引坏了就失去
    /// 整个工具面——它应该能读到这个错误然后退回 grep/read。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let manifest = IndexManifest::load(&path.with_file_name("manifest.json"))
            .ok()
            .map(Arc::new);
        let root = manifest
            .as_ref()
            .map(|manifest| manifest.root.clone())
            .filter(|root| !root.is_empty())
            .or_else(|| path.parent().map(karta_index::store::display_path))
            .unwrap_or_default();

        let snapshot = match GraphFile::load(&path) {
            Ok(file) => {
                let root = if file.root.is_empty() {
                    root
                } else {
                    file.root.clone()
                };
                let dropped = file.dropped.clone();
                match file.to_graph() {
                    Ok(graph) => ServiceSnapshot::new(
                        1,
                        root,
                        Some(Arc::new(graph)),
                        manifest,
                        dropped,
                        None,
                    ),
                    Err(error) => ServiceSnapshot::new(
                        1,
                        root,
                        None,
                        manifest,
                        Vec::new(),
                        Some(error.to_string()),
                    ),
                }
            }
            Err(KartaError::NotFound(_)) => {
                ServiceSnapshot::new(1, root, None, manifest, Vec::new(), None)
            }
            Err(error) => {
                ServiceSnapshot::new(1, root, None, manifest, Vec::new(), Some(error.to_string()))
            }
        };

        let service = Self {
            graph_path: Some(path),
            snapshot: RwLock::new(Arc::new(snapshot)),
            synchronizer: RwLock::new(None),
            static_check_micros: AtomicU64::new(0),
            started: Instant::now(),
            cfg_extractors: None,
            cfg_cache: LazyCfgCache::default(),
        };
        // 图加载成功才有必要算过期:坏图/缺失时清单口径不构成"可用但过期"的结论。
        if service.snapshot().graph.is_some() {
            service.refresh_stale();
        }
        // 刚刚扫过一遍:把节流窗口从此刻起算,避免紧接着的第一次工具调用再扫一次。
        service.mark_static_check();
        Ok(service)
    }

    /// 从内存图构造(测试/嵌入式使用)。
    pub fn from_graph(graph: Graph, root: impl Into<String>) -> Self {
        Self {
            graph_path: None,
            snapshot: RwLock::new(Arc::new(ServiceSnapshot::new(
                1,
                root,
                Some(Arc::new(graph)),
                None,
                Vec::new(),
                None,
            ))),
            synchronizer: RwLock::new(None),
            static_check_micros: AtomicU64::new(0),
            started: Instant::now(),
            cfg_extractors: None,
            cfg_cache: LazyCfgCache::default(),
        }
    }

    /// 注入同步屏障(handler 风格构造;宿主也可以在 `Arc::new` 之后用
    /// [`GraphService::set_synchronizer`])。
    pub fn with_synchronizer(self, synchronizer: Arc<dyn GraphSynchronizer>) -> Self {
        self.set_synchronizer(synchronizer);
        self
    }

    /// 在 `Arc<GraphService>` 建好之后注入同步屏障。
    ///
    /// CLI 的同步器需要 `Weak<GraphService>` 回调 `publish_snapshot`,所以注入通常发生在
    /// `Arc::new` 之后;同步器只持 `Weak`,不会与服务形成循环引用。
    pub fn set_synchronizer(&self, synchronizer: Arc<dyn GraphSynchronizer>) {
        let mut guard = write_lock(&self.synchronizer);
        *guard = Some(synchronizer);
    }

    /// 当前同步屏障(未注入时 `None`)。
    pub fn synchronizer(&self) -> Option<Arc<dyn GraphSynchronizer>> {
        read_lock(&self.synchronizer).clone()
    }

    /// 是否已注入同步屏障。
    pub fn has_synchronizer(&self) -> bool {
        self.synchronizer().is_some()
    }

    /// 当前发布快照(读路径唯一入口:克隆 `Arc` 后立刻解锁)。
    pub fn snapshot(&self) -> Arc<ServiceSnapshot> {
        read_lock(&self.snapshot).clone()
    }

    /// 当前图;未加载时给出可操作错误。
    pub fn graph(&self) -> Result<Arc<Graph>> {
        self.snapshot().graph()
    }

    /// 当前根(展示路径);空串 = 未加载。
    pub fn root(&self) -> String {
        self.snapshot().root.clone()
    }

    /// 图文件路径(展示用)。
    pub fn graph_path(&self) -> Option<String> {
        self.graph_path
            .as_ref()
            .map(|path| karta_index::store::display_path(path))
    }

    /// 注入全语言 CFG 降级器;注入后业务流在源码可读时返回 `full_icfg`。
    pub fn with_cfg_extractors(mut self, registry: Arc<CfgExtractorRegistry>) -> Self {
        self.cfg_extractors = Some(registry);
        self
    }

    /// 是否已注入非空 CFG 降级器(决定业务流能否升到 `full_icfg`)。
    pub fn has_cfg_extractors(&self) -> bool {
        self.cfg_extractors
            .as_deref()
            .is_some_and(|registry| !registry.is_empty())
    }

    // -----------------------------------------------------------------------
    // 发布 API(宿主/CLI 与测试共用)
    // -----------------------------------------------------------------------

    /// 发布一代新快照:整个 `Arc<ServiceSnapshot>` 一次替换,`generation` 自增。
    ///
    /// * `root` 为空时沿用上一代根(同步器通常不关心根);
    /// * `graph` / `manifest` / `dropped` 必须来自**同一次**同步结果,否则会把撕裂读
    ///   重新引进来;
    /// * `telemetry` 的 `generation` 会被服务改写为本次发布的代次(服务是代次的唯一
    ///   权威),其余字段原样保留;
    /// * 发布成功意味着"刚同步过":`stale` 置为空报告(0 变更/0 删除),`failure` 清空。
    ///
    /// 返回已发布的快照(宿主可读代次做日志/自检)。
    pub fn publish_snapshot(
        &self,
        root: impl Into<String>,
        graph: Option<Arc<Graph>>,
        manifest: Option<Arc<IndexManifest>>,
        dropped: impl Into<Arc<[UnresolvedRef]>>,
        telemetry: SyncTelemetry,
    ) -> Arc<ServiceSnapshot> {
        self.publish_inner(
            root.into(),
            graph,
            manifest,
            dropped.into(),
            telemetry,
            Some(StaleReport::default()),
        )
    }

    /// 记录一次同步失败:**保留旧图可查询**,但这一代必须诚实标降级。
    ///
    /// 只改 `last_sync.degraded_reason`(以及 `failure` 若要一并记),不动图/清单/盲区,
    /// 所以 `generation` 保持不变——「同一代 = 同一批数据」的不变量不被破坏。
    ///
    /// 这是**宿主显式记账**的兼容入口(例如批量落盘失败)。读屏障本身不再走它:同步失败
    /// 只影响发起那次查询(见 [`GraphService::sync_before_query_with_telemetry`])。
    /// 写回带代次守卫:并发中已经发布了新代时,这次失败不再覆盖新代的数据。
    pub fn record_sync_failure(&self, reason: impl Into<String>) {
        let base = self.snapshot();
        let telemetry = SyncTelemetry::degraded(reason).with_generation(base.generation);
        self.install_if_generation(base.generation, self.degraded_snapshot(&base, &telemetry));
    }

    /// 用当前代数据 + 本次降级原因派生一份**请求级**快照(不落全局、不换代)。
    ///
    /// 图/清单/盲区/过期结论都原样取自 `base`,只有 `last_sync` 换成这次遥测:
    /// 旧图仍可查询,但 `freshness.state` 会如实变成 `stale`。
    fn degraded_snapshot(
        &self,
        base: &ServiceSnapshot,
        telemetry: &SyncTelemetry,
    ) -> Arc<ServiceSnapshot> {
        Arc::new(ServiceSnapshot {
            generation: base.generation,
            root: base.root.clone(),
            graph: base.graph.clone(),
            manifest: base.manifest.clone(),
            dropped: Arc::clone(&base.dropped),
            failure: base.failure.clone(),
            stale: base.stale.clone(),
            last_sync: telemetry.clone().with_generation(base.generation),
        })
    }

    /// 代次没变才安装(把请求级快照/显式失败记账写回全局),否则放弃以免旧代盖新代。
    fn install_if_generation(
        &self,
        generation: u64,
        next: Arc<ServiceSnapshot>,
    ) -> Option<Arc<ServiceSnapshot>> {
        self.mutate_if(
            |current| current.generation == generation,
            move |_| Some((*next).clone()),
        )
    }

    /// 发布一代新快照(整替换;`failure` 清空——能发布说明图已成功载入)。
    fn publish_inner(
        &self,
        root: String,
        graph: Option<Arc<Graph>>,
        manifest: Option<Arc<IndexManifest>>,
        dropped: Arc<[UnresolvedRef]>,
        telemetry: SyncTelemetry,
        stale: Option<StaleReport>,
    ) -> Arc<ServiceSnapshot> {
        self.mutate(|current| {
            let generation = current.generation.saturating_add(1);
            let root = if root.is_empty() {
                current.root.clone()
            } else {
                root.clone()
            };
            Some(ServiceSnapshot {
                generation,
                root,
                graph: graph.clone(),
                manifest: manifest.clone(),
                dropped: Arc::clone(&dropped),
                failure: None,
                stale: stale.clone(),
                last_sync: SyncTelemetry {
                    generation,
                    ..telemetry.clone()
                },
            })
        })
        .unwrap_or_else(|| self.snapshot())
    }

    // -----------------------------------------------------------------------
    // 同步屏障与刷新
    // -----------------------------------------------------------------------

    /// 查询前读屏障:按模式调用宿主同步器,返回(可能已更新的)当前快照。
    ///
    /// 兼容入口:只返回本次请求该读的那一代。工具层请用
    /// [`GraphService::sync_before_query_with_telemetry`]——同步摘要是**请求级**的,
    /// 不再写回全局快照。
    pub fn sync_before_query(&self, hint: &QuerySyncHint) -> Arc<ServiceSnapshot> {
        self.sync_before_query_with_telemetry(hint).0
    }

    /// 查询前读屏障:返回**本次请求级** `(快照, 遥测)`,全程不取快照写锁。
    ///
    /// * [`SyncMode::Snapshot`]:直接读当前代,遥测是明确的零值(只有 `generation`);
    /// * 注入了同步器:由它排空事件、增量同步并 `publish_snapshot`,这里只读一次最新代;
    /// * 没有同步器:退回静态脏检——`strict` **不受节流**(每次都扫),其余模式沿用
    ///   [`STATIC_STALE_INTERVAL`] 节流;
    /// * 同步失败**不阻断查询**:用当前代数据 + 本次降级原因派生一份请求级快照
    ///   (旧图仍可查询、信封报 `stale`),不写全局快照,所以并发查询不会互相覆盖或
    ///   清掉对方的降级原因。
    ///
    /// 摘要**严格同代**:同步器返回的 `generation` 与最终回答的快照代次一致才采用它;
    /// 若同步期间后台又发布了新代,就改用这一代的权威摘要
    /// ([`ServiceSnapshot::last_sync`],即发布时写入的那份),绝不改写旧遥测的
    /// `generation` 冒充新代。
    ///
    /// 整个过程不持快照锁(同步器会回调 `publish_snapshot`),因此不会自锁。
    pub fn sync_before_query_with_telemetry(
        &self,
        hint: &QuerySyncHint,
    ) -> (Arc<ServiceSnapshot>, SyncTelemetry) {
        if hint.mode == SyncMode::Snapshot {
            let snapshot = self.snapshot();
            return (
                Arc::clone(&snapshot),
                SyncTelemetry::untouched(snapshot.generation),
            );
        }
        let Some(synchronizer) = self.synchronizer() else {
            if hint.mode == SyncMode::Strict {
                // 纯静态图的 strict:调用方明确要求对账,不能被 3 s 节流吞掉。
                self.refresh_stale();
            } else {
                self.refresh_stale_if_older_than(STATIC_STALE_INTERVAL);
            }
            let snapshot = self.snapshot();
            return (
                Arc::clone(&snapshot),
                SyncTelemetry::untouched(snapshot.generation),
            );
        };
        match synchronizer.sync_before_query(hint) {
            Ok(telemetry) => {
                let snapshot = self.snapshot();
                let telemetry = same_generation_telemetry(&snapshot, telemetry);
                (snapshot, telemetry)
            }
            Err(error) => {
                let telemetry = SyncTelemetry::degraded(error.to_string());
                let base = self.snapshot();
                let telemetry = telemetry.with_generation(base.generation);
                let snapshot = self.degraded_snapshot(&base, &telemetry);
                (snapshot, telemetry)
            }
        }
    }

    /// `status(operation=refresh)` 入口:有同步器时**强制同步**,纯静态图才回退磁盘重载。
    ///
    /// 同步失败不会让调用方失去状态:失败原因进本次遥测与返回的快照,
    /// 图仍是旧的那一代(可查询但诚实标 stale)。
    pub fn refresh(&self) -> Result<ServiceStatus> {
        let (snapshot, telemetry) = self.refresh_with_telemetry()?;
        Ok(self.status_of_with(&snapshot, &telemetry))
    }

    /// `status(operation=refresh)` 的工具层入口:返回**本次刷新产出的那一份**快照与遥测。
    ///
    /// 快照只读一次(同步器发布后立刻取),不会二次读取而丢掉当次降级原因;
    /// 摘要同样严格同代(规则见 [`GraphService::sync_before_query_with_telemetry`])。
    pub fn refresh_with_telemetry(&self) -> Result<(Arc<ServiceSnapshot>, SyncTelemetry)> {
        let Some(synchronizer) = self.synchronizer() else {
            return self.reload_with_telemetry();
        };
        match synchronizer.force_refresh() {
            Ok(telemetry) => {
                let snapshot = self.snapshot();
                let telemetry = same_generation_telemetry(&snapshot, telemetry);
                Ok((snapshot, telemetry))
            }
            Err(error) => {
                let base = self.snapshot();
                let telemetry =
                    SyncTelemetry::degraded(error.to_string()).with_generation(base.generation);
                let snapshot = self.degraded_snapshot(&base, &telemetry);
                Ok((snapshot, telemetry))
            }
        }
    }

    /// 重新检查"源码是否比索引新";扫描口径与索引一致(gitignore、语言过滤)。
    ///
    /// 只比 size+mtime,不读内容,所以可以放心在 open/reload 时跑。
    pub fn refresh_stale(&self) {
        let base = self.snapshot();
        let report = stale_report(&base.root, base.manifest.as_deref());
        // 快照在扫盘期间被发布过:新一代自带权威 stale 结论,这次结果直接丢弃。
        self.mutate_if(
            |current| current.generation == base.generation,
            |current| {
                Some(ServiceSnapshot {
                    stale: report.clone(),
                    ..current.clone()
                })
            },
        );
    }

    /// 按最小间隔节流刷新 stale 状态:纯内存图不检查;距上次检查不足 `min_interval` 直接返回。
    ///
    /// 这条路径只比 size+mtime,不读内容;没有注入同步器时它就是"静态兼容"的读前脏检。
    pub fn refresh_stale_if_older_than(&self, min_interval: Duration) {
        if self.graph_path.is_none() {
            return;
        }
        if !self.static_check_due(min_interval) {
            return;
        }
        self.refresh_stale();
        self.mark_static_check();
    }

    /// 从磁盘重载图与清单;文件被删则回到 `missing`。
    ///
    /// 图/清单/盲区/根/失败原因与 stale 结论在**一次**整快照替换里发布,
    /// 不存在"新图 + 旧清单"的中间态;重载成功即"刚同步过",上一代的历史
    /// `degraded_reason` 一并清掉。
    pub fn reload(&self) -> Result<ServiceStatus> {
        let (snapshot, telemetry) = self.reload_with_telemetry()?;
        Ok(self.status_of_with(&snapshot, &telemetry))
    }

    /// 磁盘重载的工具层入口:返回**本次发布的那一份**快照与(零值)遥测。
    ///
    /// 成对读取:先读 `graph.json`、再读 `manifest.json`(与写序一致),然后复核图文件
    /// 未被重写;被重写就整对重读,避免把「新图 + 旧清单」或「旧图 + 新清单」发布出去。
    pub fn reload_with_telemetry(&self) -> Result<(Arc<ServiceSnapshot>, SyncTelemetry)> {
        let Some(path) = self.graph_path.clone() else {
            let snapshot = self.snapshot();
            return Ok((
                Arc::clone(&snapshot),
                SyncTelemetry::untouched(snapshot.generation),
            ));
        };
        let previous = self.snapshot();
        let (file, manifest) = load_graph_pair(&path)?;
        let manifest = manifest.map(Arc::new);
        let (root, graph, dropped) = match file {
            Some(file) => {
                // 损坏的图保持上一代可用快照,并把错误交给调用方。
                let graph = Arc::new(file.to_graph()?);
                let root = if file.root.is_empty() {
                    previous.root.clone()
                } else {
                    file.root
                };
                (root, Some(graph), file.dropped)
            }
            None => (previous.root.clone(), None, Vec::new()),
        };
        let stale = stale_report(&root, manifest.as_deref());
        // 重载等于刚同步过:遥测归零,历史 degraded_reason 不延续。
        let snapshot = self.publish_inner(
            root,
            graph,
            manifest,
            dropped.into(),
            SyncTelemetry::default(),
            stale,
        );
        // 刚刚扫过一遍:把节流窗口从此刻起算。
        self.mark_static_check();
        let telemetry = snapshot.last_sync.clone();
        Ok((snapshot, telemetry))
    }

    /// 列出指定工作区相对文件内**没能连上**的引用(稳定排序,供工具汇报局部盲区)。
    pub fn unresolved_in_file(&self, file: &str) -> Vec<UnresolvedRef> {
        self.snapshot().unresolved_in_file(file)
    }

    /// 当前状态(同一次快照克隆得出,图与清单统计不会错代)。
    pub fn status(&self) -> ServiceStatus {
        self.status_of(&self.snapshot())
    }

    /// 用给定快照组装状态(工具层的同代读入口:一次调用只认一个 `Arc`)。
    pub fn status_of(&self, snapshot: &ServiceSnapshot) -> ServiceStatus {
        self.status_of_with(snapshot, &snapshot.last_sync)
    }

    /// 用**本次请求**的快照与遥测组装状态(读路径唯一入口)。
    ///
    /// `last_sync` 取自请求级遥测,不是全局快照里可能属于别的查询的摘要。
    pub fn status_of_with(
        &self,
        snapshot: &ServiceSnapshot,
        telemetry: &SyncTelemetry,
    ) -> ServiceStatus {
        ServiceStatus {
            index: snapshot.index_status(),
            graph_path: self.graph_path(),
            generation: snapshot.generation,
            last_sync: telemetry.clone(),
            synchronizer: self.has_synchronizer(),
        }
    }

    /// 业务流视图:有降级器时按需构建完整 ICFG,否则退化为图内摘要投影。
    ///
    /// `entry` 是已解析的节点 ID(HTTP/RPC/MCP 端点、事件通道或函数/方法);
    /// `expanded` 里列出的纯工具函数会被强制展开而不是折叠。源码读取走
    /// [`WorkspaceSourceReader`],工作区外路径与超限文件都被拒绝。
    ///
    /// 图与清单取自**同一个**快照克隆:业务流及其"源文件是否过期"提示不会错代。
    pub fn business_flow(
        &self,
        entry: Option<&str>,
        options: &FlowOptions,
        expanded: &BTreeSet<String>,
    ) -> Result<BusinessFlowView> {
        self.business_flow_in(&self.snapshot(), entry, options, expanded)
    }

    /// 用**给定快照**构建业务流视图(工具层用它锁定本次调用那一代,不跨代读)。
    pub fn business_flow_in(
        &self,
        snapshot: &ServiceSnapshot,
        entry: Option<&str>,
        options: &FlowOptions,
        expanded: &BTreeSet<String>,
    ) -> Result<BusinessFlowView> {
        let graph = snapshot.graph()?;
        let Some(entry) = entry else {
            return Ok(business_flow_view(&graph, None, options));
        };
        let reader = WorkspaceSourceReader::with_defaults(snapshot.root.clone());
        let Some(registry) = self
            .cfg_extractors
            .as_deref()
            .filter(|registry| !registry.is_empty())
        else {
            let mut view = business_flow_view(&graph, Some(&entry.to_string()), options);
            view.source_stale_warning =
                flow_stale_warning(&reader, snapshot.manifest.as_deref(), &view);
            return Ok(view);
        };
        let icfg = build_business_icfg(
            &graph,
            entry,
            &IcfgBuildOptions {
                flow: options.clone(),
                expanded_fn_ids: expanded.clone(),
            },
            registry,
            &reader,
            &self.cfg_cache,
        );
        let mut view = business_flow_view_from_icfg(
            &graph,
            &entry.to_string(),
            options,
            icfg,
            AnalysisMode::FullIcfg,
        );
        view.source_stale_warning =
            flow_stale_warning(&reader, snapshot.manifest.as_deref(), &view);
        Ok(view)
    }

    // -----------------------------------------------------------------------
    // 内部:快照读写
    // -----------------------------------------------------------------------

    /// 读-改-写一次快照:整个过程在写锁内,读路径看到的永远是完整的代。
    fn mutate<F>(&self, update: F) -> Option<Arc<ServiceSnapshot>>
    where
        F: FnOnce(&ServiceSnapshot) -> Option<ServiceSnapshot>,
    {
        let mut guard = write_lock(&self.snapshot);
        let next = Arc::new(update(&guard)?);
        *guard = Arc::clone(&next);
        Some(next)
    }

    /// 条件式读-改-写:条件不成立(期间有新代发布)时放弃,避免旧代结论盖新代数据。
    fn mutate_if<F, G>(&self, allowed: F, update: G) -> Option<Arc<ServiceSnapshot>>
    where
        F: FnOnce(&ServiceSnapshot) -> bool,
        G: FnOnce(&ServiceSnapshot) -> Option<ServiceSnapshot>,
    {
        let mut guard = write_lock(&self.snapshot);
        if !allowed(&guard) {
            return None;
        }
        let next = Arc::new(update(&guard)?);
        *guard = Arc::clone(&next);
        Some(next)
    }

    fn static_check_due(&self, min_interval: Duration) -> bool {
        let last = self.static_check_micros.load(Ordering::Relaxed);
        if last == 0 {
            return true;
        }
        let now = self.elapsed_micros();
        now.saturating_sub(last) >= min_interval.as_micros().min(u64::MAX as u128) as u64
    }

    fn mark_static_check(&self) {
        self.static_check_micros
            .store(self.elapsed_micros().max(1), Ordering::Relaxed);
    }

    fn elapsed_micros(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

/// 把同步器返回的摘要**对齐到最终回答的那一代**。
///
/// 只有同步器明确声明「这份摘要是第 N 代」且最终回答的也正是第 N 代时才采用它;
/// 若同步/刷新期间后台又发布了新代,则改用这一代的权威摘要
/// ([`ServiceSnapshot::last_sync`]——发布时写入的那份)。绝不把旧代的
/// `parsed_files`/`removed_files`/`sync_ms` 改个 `generation` 冒充新代。
fn same_generation_telemetry(
    snapshot: &ServiceSnapshot,
    telemetry: SyncTelemetry,
) -> SyncTelemetry {
    if telemetry.generation == snapshot.generation {
        telemetry
    } else {
        snapshot.last_sync.clone()
    }
}

/// 成对读取 `graph.json` 与 `manifest.json`,并确认两者来自同一代。
///
/// 写序固定是「**先图、后清单**」,所以读取也先图后清单,再用两条独立证据确认这一对
/// 属于同一代:
/// 1. **图在「读清单」窗口里没有被换掉**(前后两次读到的字节相同):否则可能是
///    「旧图 + 新清单」;
/// 2. **清单不比图旧**(`mtime` 顺序):否则说明正落在写家的两个写之间——图已经换代、
///    清单还没跟上,也就是「新图 + 旧清单」。
///
/// 任一条件不成立就整对重读。真实写入方(索引/后台落盘)两次写之间有明显的安静窗,
/// 有限次重读足以命中一致的一对;图文件缺失返回 `(None, 清单)`——那是 `missing` 状态。
///
/// 边界:文件系统时间戳分辨率粗于两次写的间隔时(例如 Windows 的 15.6 ms 文件时间),
/// 第 2 条证据无法分辨,此时只能尽力而为。彻底消除需要写侧配合(seqlock 或图与清单
/// 单文件提交),超出 `karta-mcp` 的只读边界。
fn load_graph_pair(path: &Path) -> Result<(Option<GraphFile>, Option<IndexManifest>)> {
    const PAIR_READ_ATTEMPTS: usize = 16;
    let manifest_path = path.with_file_name("manifest.json");
    let mut pair: Option<(Option<Vec<u8>>, Option<IndexManifest>)> = None;
    for _ in 0..PAIR_READ_ATTEMPTS {
        let graph_before = read_optional(path)?;
        let manifest = IndexManifest::load(&manifest_path).ok();
        let graph_after = read_optional(path)?;
        let stable =
            graph_before == graph_after && !manifest_is_older_than_graph(&manifest_path, path);
        pair = Some((graph_after, manifest));
        if stable {
            break;
        }
    }
    // 循环体至少执行一次(`PAIR_READ_ATTEMPTS >= 1`),所以 `pair` 一定有值。
    let Some((bytes, manifest)) = pair else {
        return Ok((None, None));
    };
    let file = match bytes {
        Some(bytes) => Some(serde_json::from_slice::<GraphFile>(&bytes)?),
        None => None,
    };
    Ok((file, manifest))
}

/// 清单是否比图更旧:一致的一对里清单(后写)不会比图(先写)旧。
///
/// 拿不到时间戳(文件刚好不在、文件系统不提供)时不据此否决,交给字节复核兜底。
fn manifest_is_older_than_graph(manifest_path: &Path, graph_path: &Path) -> bool {
    match (modified_time(manifest_path), modified_time(graph_path)) {
        (Some(manifest), Some(graph)) => manifest < graph,
        _ => false,
    }
}

/// 文件的修改时间(取不到时 `None`)。
fn modified_time(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// 读一个可选文件:不存在返回 `Ok(None)`(缺失是状态,不是错误)。
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(KartaError::Io(error)),
    }
}

/// 按清单口径算出过期报告;没有清单或没有根时返回 `None`(不知道 ≠ 过期)。
fn stale_report(root: &str, manifest: Option<&IndexManifest>) -> Option<StaleReport> {
    let manifest = manifest?;
    if root.is_empty() {
        return None;
    }
    detect_stale(Path::new(root), &IndexOptions::default(), manifest).ok()
}

/// 按清单内容戳判断业务流涉及的源文件是否在索引后被改动。
///
/// 只有「索引里登记过、且内容戳与磁盘不同(或文件已不可读)」才提示,
/// 没有清单(纯内存图)时静默——否则会把"还没索引"误报成过期。
fn flow_stale_warning(
    reader: &WorkspaceSourceReader,
    manifest: Option<&IndexManifest>,
    view: &BusinessFlowView,
) -> Option<String> {
    let manifest = manifest?;
    if manifest.files.is_empty() {
        return None;
    }
    let mut files: BTreeSet<&str> = BTreeSet::new();
    for node in &view.icfg_nodes {
        if !node.file.is_empty() {
            files.insert(node.file.as_str());
        }
    }
    let mut changed: Vec<&str> = Vec::new();
    for file in files {
        let Some(stamp) = manifest.files.get(file) else {
            continue;
        };
        if stamp.hash.is_empty() {
            continue;
        }
        match reader.digest(file) {
            Some(hash) if hash == stamp.hash => {}
            // 内容戳不同、文件已删除或超限:都按过期提示,不假装最新。
            _ => changed.push(file),
        }
    }
    if changed.is_empty() {
        return None;
    }
    let sample: Vec<&str> = changed.iter().take(3).copied().collect();
    let more = changed.len().saturating_sub(sample.len());
    Some(format!(
        "源文件在索引后已改动: {}{};当前业务流可能与磁盘不一致,请重新运行 `karta index`",
        sample.join(", "),
        if more > 0 {
            format!(" 等 {} 个文件", changed.len())
        } else {
            String::new()
        }
    ))
}

/// 读锁(中毒不致命:快照是 `Arc`,内容仍然完整可用)。
fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 写锁(中毒不致命:发布就是整替换,旧值无需回滚)。
fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 测试夹具:同代自洽快照 + 假同步器(服务层与工具层测试共用)。
///
/// 只在 `cfg(test)` 下编译,不进入生产代码。
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, Weak};

    use karta_index::{IndexManifest, UnresolvedRef};
    use karta_model::{Graph, Node, NodeKind, Relation, Result};

    use super::{GraphService, GraphSynchronizer, QuerySyncHint, SyncTelemetry};

    /// 一代自洽的夹具:文件节点数、清单时间戳与 `dropped` 长度都等于同一个 `count`。
    pub(crate) type GenerationFixture = (Arc<Graph>, Arc<IndexManifest>, Vec<UnresolvedRef>);

    /// 指定文件里的 `count` 条未解析引用。
    pub(crate) fn dropped_refs(file: &str, count: usize) -> Vec<UnresolvedRef> {
        (0..count)
            .map(|index| UnresolvedRef {
                src: format!("{file}::caller{index}"),
                relation: Relation::Calls,
                name: format!("missing_{index}"),
                qualifier: String::new(),
                method_owner: None,
                file: file.into(),
                line: u32::try_from(index + 1).unwrap_or(u32::MAX),
                scope: Default::default(),
                provenance: Default::default(),
            })
            .collect()
    }

    /// 造一代自洽的数据:`count` 个文件节点 + 固定的 `src/lib.rs::run`,
    /// 清单时间戳与 `dropped` 长度都等于 `count`(撕裂读一眼就能测出来)。
    pub(crate) fn generation_fixture(count: usize) -> GenerationFixture {
        let mut graph = Graph::new();
        for index in 0..count {
            graph.add_node(Node::file(&format!("src/f{index}.rs")));
        }
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("rust".into()),
        });
        let mut manifest = IndexManifest::empty(Path::new("/repo"), "test");
        manifest.root = "/repo".into();
        manifest.generated_at_ms = u64::try_from(count).unwrap_or(u64::MAX);
        (
            Arc::new(graph),
            Arc::new(manifest),
            dropped_refs("src/lib.rs", count),
        )
    }

    /// 假同步器:记录提示/次数,按剧本发布或失败。
    ///
    /// 它像 CLI 实现一样只持 `Weak<GraphService>`,通过 `publish_snapshot` 发布结果,
    /// 因此测试同时验证了"同步器不会与服务形成 `Arc` 环"。
    #[derive(Default)]
    pub(crate) struct FakeSynchronizer {
        hints: Mutex<Vec<QuerySyncHint>>,
        forces: AtomicUsize,
        fail: AtomicBool,
        publish: Mutex<Option<GenerationFixture>>,
        service: Mutex<Option<Weak<GraphService>>>,
    }

    impl FakeSynchronizer {
        /// 绑定服务(弱引用),之后每次同步都会用 `publish_snapshot` 发布。
        pub(crate) fn attach(&self, service: &Arc<GraphService>) {
            *self.service.lock().unwrap() = Some(Arc::downgrade(service));
        }

        /// 剧本:每次同步都发布这一代。
        pub(crate) fn publish_on_sync(&self, fixture: GenerationFixture) {
            *self.publish.lock().unwrap() = Some(fixture);
        }

        /// 剧本:让同步/强制同步返回错误。
        pub(crate) fn set_fail(&self, fail: bool) {
            self.fail.store(fail, Ordering::Relaxed);
        }

        /// 已收到的读屏障提示(按调用顺序)。
        pub(crate) fn hints(&self) -> Vec<QuerySyncHint> {
            self.hints.lock().unwrap().clone()
        }

        /// 读屏障调用次数。
        pub(crate) fn hint_count(&self) -> usize {
            self.hints.lock().unwrap().len()
        }

        /// `force_refresh` 调用次数。
        pub(crate) fn forces(&self) -> usize {
            self.forces.load(Ordering::Relaxed)
        }

        fn publish_fixture(&self, telemetry: &SyncTelemetry) {
            let fixture = self.publish.lock().unwrap().clone();
            let Some((graph, manifest, dropped)) = fixture else {
                return;
            };
            let service = self.service.lock().unwrap().clone();
            let Some(service) = service.and_then(|service| service.upgrade()) else {
                return;
            };
            service.publish_snapshot(
                "/repo",
                Some(graph),
                Some(manifest),
                dropped,
                telemetry.clone(),
            );
        }

        /// 像真实同步器那样,把摘要的 `generation` 标成"这次同步确认/发布的代次"。
        ///
        /// 服务会拿它与最终回答的快照代次比对:一致才采用这份遥测。
        fn stamp(&self, telemetry: SyncTelemetry) -> SyncTelemetry {
            let generation = self
                .service
                .lock()
                .unwrap()
                .clone()
                .and_then(|service| service.upgrade())
                .map(|service| service.snapshot().generation)
                .unwrap_or_default();
            telemetry.with_generation(generation)
        }
    }

    impl GraphSynchronizer for FakeSynchronizer {
        fn sync_before_query(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry> {
            self.hints.lock().unwrap().push(hint.clone());
            if self.fail.load(Ordering::Relaxed) {
                return Err(karta_model::KartaError::Unsupported(
                    "同步失败:模拟错误".into(),
                ));
            }
            let telemetry = SyncTelemetry {
                parsed_files: 1,
                sync_ms: 7,
                ..SyncTelemetry::default()
            };
            self.publish_fixture(&telemetry);
            Ok(self.stamp(telemetry))
        }

        fn force_refresh(&self) -> Result<SyncTelemetry> {
            self.forces.fetch_add(1, Ordering::Relaxed);
            if self.fail.load(Ordering::Relaxed) {
                return Err(karta_model::KartaError::Unsupported(
                    "强制同步失败:模拟错误".into(),
                ));
            }
            let telemetry = SyncTelemetry {
                parsed_files: 3,
                removed_files: 1,
                sync_ms: 11,
                fallback_full_rescan: true,
                ..SyncTelemetry::default()
            };
            self.publish_fixture(&telemetry);
            Ok(self.stamp(telemetry))
        }
    }

    /// 剧本:一次同步里**连发两代**,然后返回**旧代**的遥测(最大的跨代陷阱)。
    ///
    /// 服务必须让这份旧摘要让位给最终那一代的权威摘要,绝不改 `generation` 冒充新代。
    #[derive(Default)]
    pub(crate) struct DoublePublishSynchronizer {
        service: Mutex<Option<Weak<GraphService>>>,
        fixtures: Mutex<Option<(GenerationFixture, GenerationFixture)>>,
    }

    /// 第一代(会被第二次发布盖掉)的遥测:数值刻意与第二代完全不同。
    pub(crate) const STALE_TELEMETRY: (usize, usize, u64) = (111, 222, 333);
    /// 最终那代的遥测:`(parsed_files, removed_files, sync_ms)`。
    pub(crate) const FINAL_TELEMETRY: (usize, usize, u64) = (44, 55, 66);

    impl DoublePublishSynchronizer {
        /// 绑定服务(弱引用),同步时通过 `publish_snapshot` 连发两代。
        pub(crate) fn attach(&self, service: &Arc<GraphService>) {
            *self.service.lock().unwrap() = Some(Arc::downgrade(service));
        }

        /// 剧本:两代各自的图/清单/盲区。
        pub(crate) fn script(&self, first: GenerationFixture, second: GenerationFixture) {
            *self.fixtures.lock().unwrap() = Some((first, second));
        }

        fn run(&self) -> SyncTelemetry {
            let fixture = self.fixtures.lock().unwrap().clone();
            let Some((first, second)) = fixture else {
                return SyncTelemetry::default();
            };
            let service = self.service.lock().unwrap().clone();
            let Some(service) = service.and_then(|service| service.upgrade()) else {
                return SyncTelemetry::default();
            };
            let (stale_parsed, stale_removed, stale_ms) = STALE_TELEMETRY;
            service.publish_snapshot(
                "/repo",
                Some(first.0),
                Some(first.1),
                first.2,
                SyncTelemetry {
                    parsed_files: stale_parsed,
                    removed_files: stale_removed,
                    sync_ms: stale_ms,
                    ..SyncTelemetry::default()
                },
            );
            let first_generation = service.snapshot().generation;
            let (final_parsed, final_removed, final_ms) = FINAL_TELEMETRY;
            service.publish_snapshot(
                "/repo",
                Some(second.0),
                Some(second.1),
                second.2,
                SyncTelemetry {
                    parsed_files: final_parsed,
                    removed_files: final_removed,
                    sync_ms: final_ms,
                    ..SyncTelemetry::default()
                },
            );
            // 故意返回旧代(第一次发布)的摘要。
            SyncTelemetry {
                generation: first_generation,
                parsed_files: stale_parsed,
                removed_files: stale_removed,
                sync_ms: stale_ms,
                ..SyncTelemetry::default()
            }
        }
    }

    impl GraphSynchronizer for DoublePublishSynchronizer {
        fn sync_before_query(&self, _hint: &QuerySyncHint) -> Result<SyncTelemetry> {
            Ok(self.run())
        }

        fn force_refresh(&self) -> Result<SyncTelemetry> {
            Ok(self.run())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use karta_index::{ExtractorRegistry, IndexState, build_index};
    use karta_model::{Confidence, Edge, Node, NodeKind, Relation};

    fn graph() -> Graph {
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 3,
            end_line: 4,
            signature: Some("fn run()".into()),
            language: Some("rust".into()),
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/lib.rs".into(),
            dst: "src/lib.rs::run".into(),
            relation: Relation::Contains,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line: 3,
        });
        graph
    }

    #[test]
    fn from_graph_reports_ready() {
        let service = GraphService::from_graph(graph(), "/repo");
        let status = service.status();
        assert_eq!(status.index.state, IndexState::Ready);
        assert_eq!(status.index.nodes, 2);
        assert_eq!(status.graph_path, None);
        assert_eq!(status.generation, 1, "初始快照是第 1 代");
        assert!(!status.synchronizer);
    }

    #[test]
    fn stale_is_detected_after_source_changes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn run() {}\n").unwrap();
        let graph_path = dir.path().join(".karta/graph.json");
        std::fs::create_dir_all(graph_path.parent().unwrap()).unwrap();
        let registry = ExtractorRegistry::new();
        let (graph, manifest) =
            build_index(dir.path(), &IndexOptions::default(), &registry).unwrap();
        let root = karta_index::display_path(&std::fs::canonicalize(dir.path()).unwrap());
        GraphFile::from_parts(&graph, &root, Vec::new())
            .save_atomic(&graph_path)
            .unwrap();
        manifest
            .save_atomic(&graph_path.with_file_name("manifest.json"))
            .unwrap();

        let service = GraphService::open(&graph_path).unwrap();
        let stale = service.status().index.stale.expect("应能算出过期状态");
        assert!(!stale.is_stale(), "刚索引完不该过期");

        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn run() {}\nfn added() {}\n",
        )
        .unwrap();
        service.refresh_stale();
        let stale = service.status().index.stale.expect("应能算出过期状态");
        assert_eq!(stale.changed, 1);
        assert_eq!(stale.sample, vec!["src/lib.rs".to_string()]);
        assert_eq!(service.status().index.state, IndexState::Ready);
    }

    #[test]
    fn refresh_stale_if_older_than_throttles_checks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn run() {}\n").unwrap();
        let graph_path = dir.path().join(".karta/graph.json");
        std::fs::create_dir_all(graph_path.parent().unwrap()).unwrap();
        let (graph, manifest) = build_index(
            dir.path(),
            &IndexOptions::default(),
            &ExtractorRegistry::new(),
        )
        .unwrap();
        let root = karta_index::display_path(&std::fs::canonicalize(dir.path()).unwrap());
        GraphFile::from_parts(&graph, &root, Vec::new())
            .save_atomic(&graph_path)
            .unwrap();
        manifest
            .save_atomic(&graph_path.with_file_name("manifest.json"))
            .unwrap();
        let service = GraphService::open(&graph_path).unwrap();

        // 距上次检查不足 min_interval:不重扫,变化先看不到。
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn run() {}\nfn added() {}\n",
        )
        .unwrap();
        service.refresh_stale_if_older_than(Duration::from_secs(60));
        let stale = service.status().index.stale.expect("有 stale 快照");
        assert!(!stale.is_stale(), "节流窗口内不该重扫");

        // Duration::ZERO 一定到期:重扫后能看到变化。
        service.refresh_stale_if_older_than(Duration::ZERO);
        let stale = service.status().index.stale.expect("有 stale 快照");
        assert_eq!(stale.changed, 1, "到期后应重扫");

        // 纯内存图没有图文件:永远不检查,也不该 panic。
        let memory = GraphService::from_graph(Graph::new(), "/repo");
        memory.refresh_stale_if_older_than(Duration::ZERO);
        assert!(memory.status().index.stale.is_none());
    }

    #[test]
    fn reload_clears_previous_failure_and_resets_stale_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        // 先摆一个损坏的图:启动不阻断,状态为 Failed。
        std::fs::write(&path, "{ broken").unwrap();
        let service = GraphService::open(&path).expect("损坏不阻断启动");
        assert_eq!(service.status().index.state, IndexState::Failed);

        // 修好后重载:状态回到 Ready,且不再残留失败原因。
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        GraphFile::from_parts(&graph, "/repo", Vec::new())
            .save_atomic(&path)
            .unwrap();
        let status = service.reload().expect("重载");
        assert_eq!(status.index.state, IndexState::Ready, "{status:?}");
        assert!(
            status.index.warnings.is_empty(),
            "重载成功后不该再带旧的失败原因: {status:?}"
        );

        // 图文件被删:应回到 Missing(而不是继续报 Failed)。
        std::fs::remove_file(&path).unwrap();
        let status = service.reload().expect("重载");
        assert_eq!(
            status.index.state,
            IndexState::Missing,
            "删掉图文件后应是 Missing: {status:?}"
        );

        // 节流窗口被重置:紧接着的零间隔检查不会白重扫(时长上界只做粗校验)。
        let started = Instant::now();
        service.refresh_stale_if_older_than(Duration::from_secs(60));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "节流窗口应已重置"
        );
    }

    #[test]
    fn corrupt_graph_degrades_to_failed_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        std::fs::write(
            &path,
            format!(
                r#"{{"schema":{},"root":"/tmp/x","nodes":[{{"id":"a","label":"a","kind":"function","file":"x.rs","line":1}}],"edges":[{{"src":"a","dst":"ghost","relation":"calls","confidence":"EXTRACTED","line":1}}]}}"#,
                karta_index::SCHEMA_VERSION
            ),
        )
        .unwrap();
        let service = GraphService::open(&path).expect("损坏的图不该阻断启动");
        let status = service.status();
        assert_eq!(status.index.state, IndexState::Failed);
        assert_eq!(service.snapshot().freshness_state(), "failed");
        assert!(
            status
                .index
                .warnings
                .iter()
                .any(|warning| warning.contains("端点")),
            "失败原因要进 warnings: {:?}",
            status.index.warnings
        );
        let error = service.graph().expect_err("没有图时查询要给明确错误");
        assert!(
            error.to_string().contains("端点"),
            "错误文本要说清损坏原因: {error}"
        );
    }

    #[test]
    fn missing_graph_is_not_an_open_error() {
        let dir = tempfile::tempdir().unwrap();
        let service = GraphService::open(dir.path().join("graph.json")).unwrap();
        assert_eq!(service.status().index.state, IndexState::Missing);
        assert!(service.graph().is_err());
    }

    #[test]
    fn publish_snapshot_bumps_generation_monotonically() {
        let (graph, manifest, dropped) = generation_fixture(3);
        let service = GraphService::from_graph(Graph::new(), "/repo");
        let first = service.publish_snapshot(
            "/repo",
            Some(Arc::clone(&graph)),
            Some(Arc::clone(&manifest)),
            dropped.clone(),
            SyncTelemetry {
                generation: 99,
                parsed_files: 2,
                ..SyncTelemetry::default()
            },
        );
        assert_eq!(first.generation, 2, "服务是代次的唯一权威");
        assert_eq!(first.last_sync.generation, 2);
        assert_eq!(first.last_sync.parsed_files, 2);
        assert_eq!(
            first.graph.as_ref().map(|graph| graph.node_count()),
            Some(4)
        );
        assert_eq!(first.dropped.len(), 3);

        let second = service.publish_snapshot(
            "",
            Some(graph),
            Some(manifest),
            dropped,
            SyncTelemetry::default(),
        );
        assert_eq!(second.generation, 3);
        assert_eq!(second.root, "/repo", "空 root 沿用上一代");
        // 发布成功 = 刚同步过:没有变更/删除。
        assert_eq!(second.stale, Some(StaleReport::default()));
        assert_eq!(service.status().generation, 3);
    }

    #[test]
    fn record_sync_failure_keeps_graph_queryable_but_marks_degraded() {
        let service = GraphService::from_graph(graph(), "/repo");
        let generation = service.snapshot().generation;
        service.record_sync_failure("watch overflow");
        let snapshot = service.snapshot();
        assert_eq!(snapshot.generation, generation, "数据没变就不换代");
        assert_eq!(snapshot.freshness_state(), "stale", "失败不能伪 ready");
        assert_eq!(
            snapshot.last_sync.degraded_reason.as_deref(),
            Some("watch overflow")
        );
        assert!(service.graph().is_ok(), "旧图仍可查询");
        assert!(service.status().index.stale.is_none());
    }

    #[test]
    fn snapshot_mode_never_calls_the_synchronizer() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let fake = Arc::new(FakeSynchronizer::default());
        fake.attach(&service);
        service.set_synchronizer(fake.clone());

        let (snapshot, telemetry) = service.sync_before_query_with_telemetry(&QuerySyncHint {
            target_paths: vec!["src/lib.rs".into()],
            changed_paths: Vec::new(),
            mode: SyncMode::Snapshot,
        });
        assert_eq!(fake.hint_count(), 0, "Snapshot 必须完全跳过同步");
        assert_eq!(snapshot.generation, 1);
        assert_eq!(telemetry.sync_ms, 0);
        assert!(!telemetry.is_degraded());

        let (snapshot, telemetry) = service.sync_before_query_with_telemetry(&QuerySyncHint {
            target_paths: Vec::new(),
            changed_paths: Vec::new(),
            mode: SyncMode::Strict,
        });
        assert_eq!(fake.hint_count(), 1);
        assert_eq!(snapshot.generation, 1, "假同步器没有发布就不换代");
        assert_eq!(telemetry.sync_ms, 7, "摘要只属于这次请求");
        assert_eq!(
            service.snapshot().last_sync.sync_ms,
            0,
            "读路径不得把遥测写回全局快照"
        );
        assert_eq!(
            fake.hints()[0].mode,
            SyncMode::Strict,
            "模式要原样传给同步器"
        );
    }

    /// H8 回归:`snapshot` 模式的遥测是明确的零值,绝不复用上一次查询的摘要。
    #[test]
    fn snapshot_mode_telemetry_is_zero_and_never_reuses_the_previous_sync() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let fake = Arc::new(FakeSynchronizer::default());
        fake.attach(&service);
        fake.publish_on_sync(generation_fixture(3));
        service.set_synchronizer(fake.clone());

        let (published, synced) = service.sync_before_query_with_telemetry(&QuerySyncHint {
            mode: SyncMode::Strict,
            ..QuerySyncHint::default()
        });
        assert_eq!(synced.parsed_files, 1);
        assert_eq!(synced.removed_files, 0);
        assert_eq!(synced.sync_ms, 7);
        assert_eq!(synced.generation, published.generation);

        let (snapshot, telemetry) = service.sync_before_query_with_telemetry(&QuerySyncHint {
            mode: SyncMode::Snapshot,
            ..QuerySyncHint::default()
        });
        assert_eq!(fake.hint_count(), 1, "snapshot 模式 0 次同步");
        assert_eq!(snapshot.generation, published.generation);
        assert_eq!(telemetry.generation, snapshot.generation);
        assert_eq!(telemetry.sync_ms, 0, "绝不能冒充上一次查询的耗时");
        assert_eq!(telemetry.parsed_files, 0);
        assert_eq!(telemetry.removed_files, 0);
        assert!(!telemetry.fallback_full_rescan);
        assert!(telemetry.degraded_reason.is_none());
    }

    /// H8 回归:同步失败只影响发起它的那次查询,不写全局快照;
    /// 别的查询的成功也不会清掉宿主记录的降级原因。
    #[test]
    fn failed_sync_is_request_scoped_and_never_clears_another_degradation() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let fake = Arc::new(FakeSynchronizer::default());
        fake.attach(&service);
        fake.set_fail(true);
        service.set_synchronizer(fake.clone());

        let before = service.snapshot();
        let (failed, telemetry) =
            service.sync_before_query_with_telemetry(&QuerySyncHint::default());
        assert_eq!(failed.freshness_state_with(&telemetry), "stale");
        assert!(
            telemetry
                .degraded_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("模拟错误")),
            "{telemetry:?}"
        );
        assert_eq!(failed.generation, before.generation);
        assert!(failed.graph.is_some(), "同步失败保留旧图");

        // 读路径不改写全局快照:并发查询不会互相覆盖或清掉降级原因。
        let global = service.snapshot();
        assert_eq!(global.generation, before.generation);
        assert!(global.last_sync.degraded_reason.is_none());
        assert_eq!(global.freshness_state(), "ready");

        // 宿主显式记录的降级不会被另一条查询的成功同步清掉。
        service.record_sync_failure("checkpoint 写盘失败");
        fake.set_fail(false);
        let (snapshot, telemetry) =
            service.sync_before_query_with_telemetry(&QuerySyncHint::default());
        assert!(telemetry.degraded_reason.is_none());
        assert_eq!(
            snapshot.degraded_reason_with(&telemetry),
            Some("checkpoint 写盘失败")
        );
        assert_eq!(snapshot.freshness_state_with(&telemetry), "stale");
    }

    /// M7 回归:纯静态图的 `strict` 不受 3 s 节流,`auto` 仍然节流。
    #[test]
    fn static_strict_mode_bypasses_the_throttle_window() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn run() {}\n").unwrap();
        let graph_path = dir.path().join("graph.json");
        let (graph, manifest) = build_index(
            dir.path(),
            &IndexOptions::default(),
            &ExtractorRegistry::new(),
        )
        .unwrap();
        let root = karta_index::display_path(&std::fs::canonicalize(dir.path()).unwrap());
        GraphFile::from_parts(&graph, &root, Vec::new())
            .save_atomic(&graph_path)
            .unwrap();
        manifest
            .save_atomic(&graph_path.with_file_name("manifest.json"))
            .unwrap();
        let service = GraphService::open(&graph_path).unwrap();
        assert!(!service.has_synchronizer());

        // open() 刚扫过:新增文件在节流窗口内先看不到(auto)。
        std::fs::write(dir.path().join("src/added.rs"), "fn added() {}\n").unwrap();
        let (snapshot, telemetry) = service.sync_before_query_with_telemetry(&QuerySyncHint {
            mode: SyncMode::Auto,
            ..QuerySyncHint::default()
        });
        assert_eq!(
            snapshot.stale.as_ref().map(|report| report.changed),
            Some(0),
            "auto 在节流窗口内不重扫"
        );
        assert_eq!(telemetry.sync_ms, 0, "静态脏检不报告同步耗时");

        // strict:调用方明确要求对账,窗口内也必须重扫。
        let (snapshot, _) = service.sync_before_query_with_telemetry(&QuerySyncHint {
            mode: SyncMode::Strict,
            ..QuerySyncHint::default()
        });
        assert_eq!(
            snapshot.stale.as_ref().map(|report| report.changed),
            Some(1),
            "strict 不能被 3 s 节流吞掉"
        );
    }

    /// M7 回归:静态 `reload()` 成对发布图与清单,并清掉历史降级原因。
    #[test]
    fn reload_clears_historical_degradation_and_pairs_graph_with_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        let manifest_path = path.with_file_name("manifest.json");
        write_generation(&path, &manifest_path, 1, 11);
        let service = GraphService::open(&path).expect("打开图");
        service.record_sync_failure("上一代的落盘失败");
        assert_eq!(service.snapshot().freshness_state(), "stale");

        for generation in [2u64, 3, 4] {
            write_generation(&path, &manifest_path, generation, generation);
            let status = service.reload().expect("重载");
            assert_eq!(
                status.index.files as u64, generation,
                "图与清单必须成对发布(写序:先图后清单): {status:?}"
            );
            assert!(
                status.last_sync.degraded_reason.is_none(),
                "重载成功必须清掉历史 degraded_reason: {status:?}"
            );
            assert_eq!(service.snapshot().freshness_state(), "ready");
        }
    }

    /// 按真实写序(先图、后清单)落一代数据;清单时间戳标记这一代。
    fn write_generation(path: &Path, manifest_path: &Path, count: u64, generated_at_ms: u64) {
        write_graph(path, count);
        write_manifest(manifest_path, generated_at_ms);
    }

    /// 只写图文件(调 `write_generation` 的两半时用)。
    fn write_graph(path: &Path, count: u64) {
        let mut graph = Graph::new();
        for index in 0..count {
            graph.add_node(Node::file(&format!("src/f{index}.rs")));
        }
        GraphFile::from_parts(&graph, "/repo", Vec::new())
            .save_atomic(path)
            .unwrap();
    }

    /// 只写清单文件;`generated_at_ms` 标记这一代。
    fn write_manifest(manifest_path: &Path, generated_at_ms: u64) {
        let mut manifest = IndexManifest::empty(Path::new("/repo"), "test");
        manifest.root = "/repo".into();
        manifest.generated_at_ms = generated_at_ms;
        manifest.save_atomic(manifest_path).unwrap();
    }

    /// M7 回归:成对读取的「清单不比图旧」证据本身要正确。
    #[test]
    fn manifest_older_than_graph_marks_the_pair_as_unverified() {
        let dir = tempfile::tempdir().unwrap();
        let graph_path = dir.path().join("graph.json");
        let manifest_path = path_manifest(&graph_path);
        write_generation(&graph_path, &manifest_path, 1, 1);
        assert!(
            !manifest_is_older_than_graph(&manifest_path, &graph_path),
            "先图、后清单写出来的一对不该被判为不一致"
        );

        // 只换图(模拟写家正落在两个写之间)。Windows 文件时间粒度约 15.6 ms,
        // 等过一个滴答再写,保证时间戳可分辨。
        std::thread::sleep(Duration::from_millis(40));
        write_graph(&graph_path, 2);
        assert!(
            manifest_is_older_than_graph(&manifest_path, &graph_path),
            "图已换代而清单还没跟上 ⇒ 这一对必须判为不可信"
        );

        // 清单补上之后又回到一致。
        write_manifest(&manifest_path, 2);
        assert!(!manifest_is_older_than_graph(&manifest_path, &graph_path));
    }

    fn path_manifest(graph_path: &Path) -> std::path::PathBuf {
        graph_path.with_file_name("manifest.json")
    }

    /// M7 回归:并发落盘时 `reload()` 不能挂死/报错,写者停稳后必须发布一致的一对。
    ///
    /// 写者按真实写序(先图、后清单)代代提交;读侧只在写者**停稳后**断言图文件数
    /// 与清单 `generated_at_ms`(两代用同一个标记)一致——读写交错期间无法从磁盘侧
    /// 区分「写家正落在两个写之间」与「一致的一对」,那需要写侧配合(见 `load_graph_pair`
    /// 的注释)。旧实现的顺序问题在停稳后不会暴露,所以这里主要守的是并发生存性。
    #[test]
    fn concurrent_reload_survives_a_writer_and_settles_on_one_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        let manifest_path = path.with_file_name("manifest.json");
        write_generation(&path, &manifest_path, 1, 1);
        let service = Arc::new(GraphService::open(&path).expect("打开图"));

        let writer = {
            let path = path.clone();
            let manifest_path = manifest_path.clone();
            std::thread::spawn(move || {
                for generation in 2..=100u64 {
                    write_generation(&path, &manifest_path, generation, generation);
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };

        let mut ready = 0usize;
        while !writer.is_finished() {
            let status = service.reload().expect("并发重载不该报错");
            // Windows 的原子替换会短暂摘掉旧文件:那是 `missing`,不是错误。
            if status.index.state == IndexState::Ready {
                ready += 1;
            }
        }
        writer.join().expect("写者线程");
        assert!(ready > 0, "必须真的在写者运行期间重载过一批快照");

        // 停稳后:这一对必须来自同一代。
        let status = service.reload().expect("重载");
        assert_eq!(status.index.state, IndexState::Ready, "{status:?}");
        assert_eq!(
            status.index.files as u64, status.index.generated_at_ms,
            "写者停稳后图与清单必须来自同一代: {status:?}"
        );
        assert_eq!(status.index.files, 100, "必须读到最后一整代");
    }

    /// H8 回归:同步器内部连发两代却返回**旧代**遥测时,摘要必须严格同代。
    ///
    /// 这是最容易漏掉的跨代点:若把旧遥测的 `generation` 强行改成新代,响应就会带着
    /// 新代的图 + 旧代的 `parsed/removed/sync_ms`。正确做法是改用最终那一代的权威摘要
    /// (`publish_snapshot` 写进 `last_sync` 的那份)。
    #[test]
    fn telemetry_from_an_older_generation_is_replaced_by_the_published_summary() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let synchronizer = Arc::new(DoublePublishSynchronizer::default());
        synchronizer.attach(&service);
        synchronizer.script(generation_fixture(2), generation_fixture(3));
        service.set_synchronizer(synchronizer);

        let (snapshot, telemetry) =
            service.sync_before_query_with_telemetry(&QuerySyncHint::default());
        assert_eq!(snapshot.generation, 3, "初始 1 代 + 同步器连发两代");
        assert_eq!(
            telemetry.generation, snapshot.generation,
            "摘要必须与快照同代"
        );
        assert_eq!(
            telemetry, snapshot.last_sync,
            "旧代遥测必须让位给这一代发布时的权威摘要"
        );
        assert_eq!(
            (
                telemetry.parsed_files,
                telemetry.removed_files,
                telemetry.sync_ms
            ),
            (FINAL_TELEMETRY.0, FINAL_TELEMETRY.1, FINAL_TELEMETRY.2),
            "数值必须来自最终那一代,而不是被改代次的旧遥测"
        );
        assert_ne!(telemetry.sync_ms, STALE_TELEMETRY.2);

        // `refresh` 走同一条规则。
        let (snapshot, telemetry) = service.refresh_with_telemetry().expect("刷新");
        assert_eq!(snapshot.generation, 5, "再连发两代");
        assert_eq!(telemetry.generation, snapshot.generation);
        assert_eq!(telemetry, snapshot.last_sync);
        assert_eq!(telemetry.sync_ms, FINAL_TELEMETRY.2);
    }

    /// 同步器明确声明了**最终那一代**时,它的遥测要原样采用(不能被权威摘要顶掉)。
    #[test]
    fn telemetry_for_the_answered_generation_is_used_verbatim() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let fake = Arc::new(FakeSynchronizer::default());
        fake.attach(&service);
        service.set_synchronizer(fake);

        let (snapshot, telemetry) =
            service.sync_before_query_with_telemetry(&QuerySyncHint::default());
        assert_eq!(snapshot.generation, 1, "假同步器这次没有发布");
        assert_eq!(telemetry.generation, snapshot.generation);
        assert_eq!(telemetry.sync_ms, 7, "同代遥测必须原样采用");
        assert_eq!(telemetry.parsed_files, 1);
    }

    #[test]
    fn sync_failure_is_reported_and_graph_survives() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let fake = Arc::new(FakeSynchronizer::default());
        fake.attach(&service);
        fake.set_fail(true);
        service.set_synchronizer(fake);

        let snapshot = service.sync_before_query(&QuerySyncHint::default());
        assert_eq!(snapshot.freshness_state(), "stale");
        assert!(
            snapshot
                .last_sync
                .degraded_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("模拟错误")),
            "{:?}",
            snapshot.last_sync
        );
        assert_eq!(
            snapshot.graph.as_ref().map(|graph| graph.node_count()),
            Some(2),
            "同步失败保留旧图"
        );
    }

    #[test]
    fn refresh_forces_synchronizer_instead_of_disk_reload() {
        let service = Arc::new(GraphService::from_graph(graph(), "/repo"));
        let fake = Arc::new(FakeSynchronizer::default());
        fake.attach(&service);
        service.set_synchronizer(fake.clone());

        let status = service.refresh().expect("刷新不该失败");
        assert_eq!(fake.forces(), 1, "必须走 force_refresh");
        assert_eq!(fake.hint_count(), 0, "刷新不走读前屏障");
        assert_eq!(status.last_sync.sync_ms, 11);
        assert_eq!(status.last_sync.parsed_files, 3);
        assert!(status.last_sync.fallback_full_rescan);
        assert!(status.index.stale.is_none(), "纯内存图没有静态脏检");
    }

    #[test]
    fn static_service_keeps_reload_on_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        let service = GraphService::open(&path).expect("缺失图也能起服务");
        assert!(!service.has_synchronizer());
        let status = service.refresh().expect("纯静态图走磁盘重载");
        assert_eq!(status.index.state, IndexState::Missing);
    }

    /// 回归:发布必须整体替换 —— 读者永远看不到「新图 + 旧清单/旧 dropped」。
    #[test]
    fn concurrent_publish_never_tears_graph_manifest_and_dropped() {
        let service = Arc::new(GraphService::from_graph(Graph::new(), "/repo"));
        let small = generation_fixture(700);
        let large = generation_fixture(1100);
        service.publish_snapshot(
            "/repo",
            Some(Arc::clone(&small.0)),
            Some(Arc::clone(&small.1)),
            small.2.clone(),
            SyncTelemetry::default(),
        );

        let stop = Arc::new(AtomicBool::new(false));
        let writes = Arc::new(AtomicUsize::new(0));
        let writer = {
            let service = Arc::clone(&service);
            let stop = Arc::clone(&stop);
            let writes = Arc::clone(&writes);
            let small = small.clone();
            let large = large.clone();
            std::thread::spawn(move || {
                let mut use_large = true;
                while !stop.load(Ordering::Relaxed) {
                    let (graph, manifest, dropped) = if use_large { &large } else { &small };
                    use_large = !use_large;
                    service.publish_snapshot(
                        "/repo",
                        Some(Arc::clone(graph)),
                        Some(Arc::clone(manifest)),
                        dropped.clone(),
                        SyncTelemetry::default(),
                    );
                    writes.fetch_add(1, Ordering::Relaxed);
                }
            })
        };

        let mut readers = Vec::new();
        for _ in 0..4 {
            let service = Arc::clone(&service);
            readers.push(std::thread::spawn(move || {
                for _ in 0..400 {
                    let snapshot = service.snapshot();
                    let files = snapshot
                        .graph
                        .as_ref()
                        .map(|graph| graph.stats().files)
                        .unwrap_or_default();
                    let manifest_ms = snapshot
                        .manifest
                        .as_ref()
                        .map(|manifest| manifest.generated_at_ms)
                        .unwrap_or_default();
                    assert_eq!(
                        files,
                        usize::try_from(manifest_ms).unwrap(),
                        "同一代里图与清单必须自洽: gen={}",
                        snapshot.generation
                    );
                    assert_eq!(
                        snapshot.dropped.len(),
                        files,
                        "同一代里 dropped 必须自洽: gen={}",
                        snapshot.generation
                    );
                    // 两个夹具各自自洽:要么 700,要么 1100。
                    assert!(files == 700 || files == 1100, "出现撕裂的中间态: {files}");
                    assert_eq!(snapshot.index_status().files, files);
                }
            }));
        }
        for reader in readers {
            reader.join().expect("读者线程");
        }
        stop.store(true, Ordering::Relaxed);
        writer.join().expect("写者线程");
        assert!(
            writes.load(Ordering::Relaxed) > 100,
            "写者至少要真的发布过一批新代"
        );
    }
}
