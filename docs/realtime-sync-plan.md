# Karta 实时同步方案：AI 高频改码下的 Sync-on-Read 一致性架构

> 状态：Phase 1 / Phase 2 与查询协议直通已实现；多 Root、Streamable HTTP 仍按各自 P2 路线演进
> 目标：解决 AI Coding Agent 在数十至数百毫秒内连续修改多个文件并立刻发起 MCP 查询时的**陈旧读盲窗**、**磁盘 I/O 放大**与**跨锁撕裂读**问题，确保每次查询均满足 Read-Your-Own-Writes 强一致语义。
> 架构红线（严守 [AGENTS.md](../AGENTS.md) §3–§6）：
> - `karta-core` 零异步运行时、零 `notify` 依赖；`karta-viz-web`（`default-features = false`）保持零 `fs` 与零新增依赖；
> - `notify` 仅限 `karta-cli`；全仓保持 `#![forbid(unsafe_code)]`，生产库代码零 `unwrap`/`expect`；
> - 严格维持 `增量结果 == 全量结果` 的确定性不变量与「多义即丢弃，绝不猜边」精度纪律。

---

## 1. 现状诊断与底层物理约束

### 1.1 现有机制在 AI 高频修改下的六大结构性瓶颈

AI Coding Agent 的编辑模式与人类 IDE 打字不同：它常在 50–300 ms 内连续改写、创建或原子重命名多个跨模块文件，并在文件关闭后数毫秒内立刻通过 MCP 发起 `impact`、`callers`、`symbol_context` 或 `query_domain_files` 查询。对照当前代码库，现有 `--watch` + `STALE_CHECK_INTERVAL` 机制存在六处瓶颈：

| 瓶颈类别 | 当前实现位置 | 高频连续编辑下的具体失效表现 |
|---|---|---|
| **异步防抖盲窗与假阳性信封** | `crates/karta-cli/src/watch.rs`（`debounce_secs.max(1)`，默认 2 s，`MAX_DEBOUNCE = 10 s`）；`crates/karta-mcp/src/tools.rs`（`STALE_CHECK_INTERVAL = 3 s`） | Agent 写完 200 ms 内立刻查询时，后台看守仍在防抖等待，前台脏检又被 3 s 节流跳过；返回旧图的同时，响应信封误报 `freshness: { state: "ready", stale_changed: 0 }`；`refresh` 工具也只做磁盘 `reload()` 而非触发增量重建 |
| **三倍扫描与三倍全图磁盘往返** | `watch::rebuild_if_stale` → `main::run_index` → `GraphService::reload` | 一次热重建依次触发 3 次 `scan_files`（含 `WalkBuilder` 遍历与外部 `git ls-files` 子进程）、2 次全图 `graph.json` 反序列化、3 次 `manifest.json` 读取与 1 次全图 JSON 原子落盘 |
| **监听溢出静默失步与配额风险** | `watch.rs` 仅匹配 `if let Ok(event) = event`、全局 `RecursiveMode::Recursive`、硬编码忽略 `build`/`dist`、未接 `CancelToken` | 忽略 `notify` 错误且未检查 `event.need_rescan()`（队列溢出 `Flag::Rescan` 静默丢事件）；Linux 递归监听会为 `.git`/`target`/`node_modules` 子目录建句柄，易打满默认 `8,192` 配额退回轮询；忽略口径与 `index.rs` 的 `GATED_DIRS`/`include_dirs` 分叉；新写入无法中断陈旧构建 |
| **Racy-Mtime 漏检与半写撕裂** | `crates/karta-core/src/manifest.rs` 与 `index.rs`（`FileStamp` 仅存 `size` + 毫秒截断 `mtime_ms`） | Linux 粗时钟（4–10 ms）或 Windows NTFS（15.6 ms）同一滴答内的等字节原地修改会被永久跳过；先 `metadata` 后 `read_source` 缺少读后一致性核验，半写或 Windows 瞬态 `ERROR_SHARING_VIOLATION`（32）易退回 `reuse_failed` 复用旧分片 |
| **多锁撕裂读与 `edge_keys` 内存翻倍** | `crates/karta-mcp/src/service.rs`（7 把独立 `RwLock`）；`crates/karta-core/src/graph.rs`（永久持有 `edge_keys: HashSet<Edge>`） | `reload()` 逐锁写入，在并发查询场景下可能读到新 `graph` 与旧 `manifest`/`dropped` 组合；仅用于建图去重的 `edge_keys` 永久驻留，导致每条边在内存中保留双份副本 |
| **增量重建仍全量装配与重链** | `crates/karta-core/src/index.rs`（每次重建均新建 `Graph` 并全仓重跑 `Linker` 与 `HttpRoutes`） | 虽保证了全局同名消歧正确性，但在 10k–50k 文件大仓下，改 1–3 个文件也要全量重链数十万引用，延迟线性膨胀 |

### 1.2 跨平台 OS 文件监听与时钟约束

操作系统文件监听本身并非强一致信道，架构设计必须直面以下底层边界：

| 平台与机制 | 事件延迟与粒度 | 缓冲区/配额与溢出行为 | 时间戳与并发写特性 | 对同步设计的硬要求 |
|---|---|---|---|---|
| **Linux `inotify`** | 通常 `< 1 ms`，单文件粒度；`rename` 共享 `cookie` | 非递归，默认 `max_user_watches = 8,192`；溢出产生 `IN_Q_OVERFLOW` 并**丢失全部未读事件** | 内核粗时钟滴答 `4–10 ms`（`HZ=250/100`）；等字节覆写可能同戳 | 剪枝后按需逐目录注册 watch；未溢出可用 Sync Cookie 排空 FIFO；溢出必全扫；须加 `racy` 守卫 |
| **macOS `FSEvents`** | 即使 `latency=0` 仍有约 `50 ms` 批次延迟；目录级合并 | 溢出时进一步合并事件；**高负载下不保证事件顺序** | POSIX `rename` 通常更新父目录 `mtime` 而不改目标文件 `mtime` | **严禁依赖 Sync Cookie 证明同步完成**；读屏障需叠加并行 `stat` 与目录 `mtime` 核验 |
| **Windows `ReadDirectoryChangesW`** | 单文件粒度，NTFS USN 碎片化时延迟可显著放大 | 单句柄递归监听；`notify` 默认 64 KiB 缓冲，溢出返回 `ERROR_NOTIFY_ENUM_DIR` | 系统时钟刷新粒度 **15.6 ms**；并发读写易遇 `ERROR_SHARING_VIOLATION` (32) / `ERROR_ACCESS_DENIED` (5) | `racy` 保护窗须覆盖 `15.6 ms`（取 `25 ms`）；读盘与原子重命名须短退避重试；显式捕获 `Flag::Rescan` |
| **Docker 挂载 / WSL2 / NFS / SMB** | 宿主机编辑在部分挂载下可能**完全不触发**容器内 `inotify` | 锁与原子重命名语义弱化 | 时钟漂移与元数据缓存滞后 | 不可把原生监听视作唯一真相源，保留轮询降级与查询期 `stat` 对账 |

---

## 2. 方案选型与容量模型

### 2.1 六种工业级方案对比

综合 `clangd`（读打断防抖与串行读屏障）、`gopls`/`Roslyn`（不可变点时快照）、`rust-analyzer`/Salsa（查询驱动记忆化）、`Bazel`/`Watchman`/`Git fsmonitor`（脏集追踪与溢出回退安全阀）与 `Cursor`（Merkle 树异步同步）五类范式，面向 `karta` 选型如下：

| 评估维度 | A. 现状异步防抖 (`--watch`) | B. 无监听查询即全扫 | C. 引入 Salsa 查询引擎 | D. 分层双图叠加 (`MergedIndex`) | E. Merkle 树异步同步 | **F（选定）：事件脏集 + Sync-on-Read 读屏障 + 内存分片缓存与增量重链** |
|---|---|---|---|---|---|---|
| **Read-Your-Writes 一致性** | 弱（1–10 s 防抖 + 3 s 脏检盲窗） | 强（需补 `racy-mtime`） | 极强 | 中（全局消歧与路由 Trie 易与底图分叉） | 弱（后台最终一致） | **极强**（读打断防抖 + 单飞屏障 + 跨平台围栏 + `racy` 守卫） |
| **10k 文件改 3 文件耗时（模型估算）** | ~3,584 ms + 2 s 防抖 | ~250–400 ms | `< 20 ms`（局部） | ~10–30 ms（仅局部） | 百 ms 至分钟级 | **Phase 1: ~205 ms；Phase 2: ~15 ms**（0 磁盘 I/O） |
| **抗高频写入风暴** | 中（无法取消慢重建） | 差（每次查询全量 `stat`） | 强（但并发易频繁取消重试） | 强 | 中 | **极强**（写期零 I/O 仅入 `BTreeSet`，查期一次合并排空 + `CancelToken`） |
| **`增量 == 全量` 确定性** | 满足 | 满足 | 改造成本极高 | **难以满足**（违背多义丢边红线） | 不适用 | **严格满足**（Phase 1 复跑全链；Phase 2 仅在等价守卫下走符号桶） |
| **与 `karta` 架构契合度** | 已落地但不满足高频场景 | 高，但大仓延迟偏高 | **冲突**（重依赖、内存膨胀、破坏 WASM 轻量性） | 中（破坏单一不可变 `Graph`） | 低（面向网络传输） | **高度契合**（零新增重依赖、Trait 控制反转维持 crate DAG 向下） |

### 2.2 资源与延迟容量模型（工程估算，待实机基准校准）

基于 [design.md](design.md) §14.1.1 自举仓密度（165 文件、2,570 节点、8,156 边，即每文件约 15.6 节点、49.4 边、估算 35 条未解析引用）推算：

* **延迟预期（突发修改 3 文件后立即查询）**：
  * 现有磁盘往返路径：1k 文件约 `358 ms`，10k 文件约 `3,584 ms`（不含 2 s 防抖等待）；
  * Phase 1（纯内存分片缓存 + 内存全量重链）：1k 文件约 `20 ms`，10k 文件约 `205 ms`；
  * Phase 2（符号桶增量重链 + 函数体编辑早截断）：10k 文件约 `15 ms`，50k 文件约 `31 ms`。
* **内存预期**：
  * 当前 `Graph` 永久驻留 `edge_keys: HashSet<Edge>`，10k 文件下冗余占用约 `134.9 MB`（50k 文件约 `674.6 MB`）；
  * 引入 `Graph::seal()` 回收 `edge_keys` 后，释放的内存可覆盖约 70% 的 `FragmentCache`（10k 文件约 `193.0 MB`）开销；
  * 在 [design.md](design.md) §12 的 20 万行（约 1k–2k 文件）基线口径下，`Graph(sealed) + FragmentCache` 合计仅约 **40–80 MB**，远低于 `150 MB` 常驻红线；10k 文件大仓合计约 `397 MB`（较现状 `339 MB` 净增约 `58 MB`）。

> 注：以上数据属于基于图密度与典型热缓存系统调用延迟推算的容量模型，非实机压测结果；Phase 1/2 落地后需在真实 1k/10k 文件快照仓库上采集基准校验。

---

## 3. 核心架构与模块设计

核心思想是将**「事件采集（零 I/O）」**、**「查询期内存同步（Sync-on-Read）」**与**「磁盘持久化（异步合并落盘）」**三条链路彻底解耦：

1. **写入期间零解析、零写盘**：OS Watcher 收到文件改动事件，仅将相对路径记入内存 `DirtySet` 并原子递增 `dirty_epoch`；AI 200 ms 内连改 20 次只折叠为去重后的脏路径集合。
2. **查询入口单飞读屏障**：AI 发起任意 MCP 查询前，穿过 `sync_before_query` 屏障；若 `dirty_epoch` 未推进且围栏确认无变更，0 ms 直接读内存快照；若有脏文件，由单飞互斥区合并排空、在内存中完成增量解析与链接并原子发布新快照，其余并发查询搭便车等待同代快照。
3. **静默期异步合并落盘**：独立 `DiskCheckpointer` 线程在静默 1.5 s（封顶 10 s）后将最新一代图与清单原子写回 `.karta/`，进程退出前同步刷盘一次，磁盘 I/O 彻底移出热路径。

### 3.1 遵守 Crate 边界的控制反转（Trait Inversion）

`karta-mcp` 不依赖 `notify` 或六门语言解析器，仅顶层 `karta-cli` 同时聚合语言提取器、`karta-artifacts`、`karta-mcp` 与 `notify`。因此由 `karta-mcp` 定义同步契约、`karta-cli` 实现并注入：

* **`crates/karta-core/src/session.rs`**（`#[cfg(feature = "fs")]` 门控，不进入 `karta-viz-web`）：提供无锁、无异步的纯内存 `IncrementalSession`、`FragmentCache` 与增量重链逻辑。
* **`crates/karta-mcp/src/service.rs`**：将原有 7 把 `RwLock` 收口为单一不可变 `ServiceSnapshot`，定义 `GraphSynchronizer` trait，并在 `tools::call` 中先执行读屏障、再克隆 `Arc<ServiceSnapshot>`（严禁持快照锁同步以防死锁）。
* **`crates/karta-cli/src/sync.rs`**：独占 `notify` 监听、`DirtyTracker`、Singleflight 协调器、跨平台围栏与 `DiskCheckpointer`，实现 `GraphSynchronizer` 并注入 `GraphService`。

核心 trait 与契约结构：

```rust
/// 查询入口传递给同步器的轻量上下文提示（零磁盘 I/O 构造）。
#[derive(Debug, Default, Clone)]
pub struct QuerySyncHint {
    /// 工具参数中显式提及的工作区相对路径（如 impact.targets、scope、file）：只做 L0 关注核验。
    pub target_paths: Vec<String>,
    /// `changed_files` 声明的已知写入路径：无条件记脏并强制内容复核。
    pub changed_paths: Vec<String>,
    /// 同步模式：Auto（默认读屏障）/ Strict（强制全量 stat 核验）/ Snapshot（跳过同步直读）。
    pub mode: SyncMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SyncMode {
    #[default]
    Auto,
    Strict,
    Snapshot,
}

/// 同步器执行摘要，注入工具响应的 freshness 信封。
#[derive(Debug, Clone, Default)]
pub struct SyncTelemetry {
    pub generation: u64,
    pub parsed_files: usize,
    pub removed_files: usize,
    pub sync_ms: u64,
    pub fallback_full_rescan: bool,
    pub degraded_reason: Option<String>,
}

/// 由宿主（karta-cli）实现的同步屏障接口；karta-mcp 不感知 notify 或语言解析器。
pub trait GraphSynchronizer: Send + Sync {
    /// 查询前调用：排空监听队列、经跨平台围栏确认变更、内存中增量同步并原子发布新快照。
    fn sync_before_query(&self, hint: &QuerySyncHint) -> karta_core::Result<SyncTelemetry>;

    /// 供 `refresh` 工具调用：强制执行一次全量 stat 对账并同步内存图（兼顾外部磁盘重建）。
    fn force_refresh(&self) -> karta_core::Result<SyncTelemetry>;
}
```

### 3.2 脏集追踪、单飞协调与分级跨平台一致性围栏（`karta-cli/src/sync.rs`）

#### 1) `DirtyTracker` 写路径吸收与安全阀

* **按需目录剪枝（修复 Linux 配额与口径分叉）**：Linux 下改用 `RecursiveMode::NonRecursive`，复用与 `karta-core::scan_files` 同口径的排除逻辑（遵守 `IndexOptions::excluded_dirs`、`include_dirs` 与 `GATED_DIRS` 证据保留结果），仅对有效源码目录注册 `inotify` 句柄，收到新建目录事件时动态补挂并标脏。Windows/macOS 维持单句柄 `RecursiveMode::Recursive` + 同口径用户态过滤。
* **溢出安全阀（"trust nothing"）**：监听回调不再忽略 `Err(_)`；凡 `event.need_rescan()` 为真、回调报错或 Watcher 初始化失败，立即置 `rescan_needed = true`，迫使下一次读屏障执行全量对账。
* **事件分类与原子保存识别**：忽略 `.tmp`/`~`/`.swp`/`.swpx`/`4913` 及 `.karta/` 自身产物，但显式保留重命名目标路径（`RenameMode::To | Both`），精准捕获「写临时文件再 `rename` 覆盖」的原子保存。命中工程清单（`Cargo.toml`、`package.json`、`tsconfig.json`、`go.mod`、`compile_commands.json` 等）或 `.gitignore`/`.kartaignore` 时置位 `structural_dirty = true`。
* **热集记录**：有效路径写入 `dirty_paths: BTreeSet<String>` 及容量 64 的近期编辑队列 `hot_files: VecDeque<String>`，原子递增 `dirty_epoch: AtomicU64`。

#### 2) Singleflight 单飞屏障与 `CancelToken` 抢占

* 查询进入 `sync_before_query` 后读取 `entry_epoch = dirty_epoch.load(Acquire)`；若 `synced_epoch >= entry_epoch` 且跨平台围栏无新增变更，立即放行。
* 需要同步时进入 `Mutex + Condvar` 保护的单飞临界区（零外部异步依赖）：
  * 若后台静默预热任务（默认静默 250 ms 后异步提前吸收，让下次查询近似 0 ms 命中）正在跑且期间已有新写入，立即调用 `CancelToken::cancel()` 中止过时任务；
  * 若已有同代或更新代同步任务正在执行，并发查询线程在 `Condvar` 上合流等待，避免重复解析；
  * 同步完成后原子发布新快照并推进 `synced_epoch`；若等待期间 `dirty_epoch` 再次推进，则循环追赶直至 `synced_epoch >= entry_epoch`。

#### 3) 分级跨平台一致性围栏

`sync_before_query` 在非阻塞排空事件通道后，按平台执行最小必要核验（避免事件延迟或丢失）：

| 围栏层级 | 执行策略 | 模型估算耗时 | 覆盖边界 |
|---|---|---|---|
| **L0 必检热集（全平台）** | 对 `dirty_paths ∪ hint.target_paths ∪ hot_files(64) ∪ manifest_files` 同步执行 `fs::metadata` 核验 | `< 1 ms` | 绕开全部 OS 事件延迟，保障高频编辑文件、工程清单与本次直指路径毫秒级可见 |
| **L1-Linux（`inotify` 健康）** | 在同一 `inotify` 监听下的 `.karta/.sync/` 创建并删除唯一 `.cookie-<seq>`，等待通知线程 50 ms 内观测到该事件 | 约 `1–3 ms` | 利用 `inotify` FIFO 保序排空本地滞留队列；超时或只读退化至 L2 |
| **L1-macOS（`FSEvents`）** | 不使用 Sync Cookie（`FSEvents` 不保序）；并行 `stat` 已索引文件表（不启动 `git ls-files`）并核验已索引目录 `mtime` | 10k 文件约 `9 ms` | 彻底绕开 `FSEvents` ~50 ms 批处理延迟，覆盖原地覆写、增删与重命名 |
| **L1-Windows（`ReadDirectoryChangesW`）** | 已索引文件 `≤ 5,000` 时直接并行 `stat`；`> 5,000` 时采用「L0 热集 + 已索引目录 `mtime` 并行扫 + 事件通道排空」 | `≤ 5k`: `≤ 25 ms`；`> 5k`: `3–8 ms` | `> 5k` 文件下若外部进程对非热集冷文件原地覆写且 USN 严重延迟，可通过 `changed_files` 提示或 `sync_mode: "strict"` 兜底 |
| **L2 兜底全扫** | `rescan_needed == true`、Watcher 不可用（Docker/WSL2/NFS）或 `SyncMode::Strict` 时，全量目录扫描 + 并行 `stat` 对账并清零 `rescan_needed` | 10k 文件：Linux ~3.5 ms、macOS ~9 ms、Windows ~50 ms | 兜底队列溢出、容器静默丢事件与外部批量切换分支 |

### 3.3 竞态时间戳（`racy-mtime`）与半写文件防护（`karta-core`）

#### 1) 向后兼容扩展 `FileStamp`

在 `crates/karta-core/src/manifest.rs` 中保持 `MANIFEST_SCHEMA_VERSION = 1` 不变，新增带 `#[serde(default)]` 的字段：

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub size: u64,
    pub mtime_ms: u64,
    /// 毫秒以下的纳秒余数（0..999_999），消除毫秒截断损失。
    #[serde(default)]
    pub mtime_subms_ns: u32,
    /// 内容戳（FNV-1a 64）。
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub lines: u32,
    /// 参照 Git racy-git：上次同步时若文件处于粗时钟竞态窗内则置 true，
    /// 下次检查跳过 (size, mtime) 短路并强制比对内容哈希。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub racy: bool,
}
```

* 设定保守竞态窗 `RACY_WINDOW_MS = 25`（同时覆盖 Linux `HZ=100` 的 `10 ms` 与 Windows 的 `15.6 ms` 刷新周期）。
* `detect_stale`、`IncrementalSession` 脏检与 `process_file` 凡遇到 `previous.racy == true`、`previous.mtime_ms + RACY_WINDOW_MS >= last_sync_started_ms` 或 `(size, mtime_ms, mtime_subms_ns)` 不等，一律跳过快捷比对而读盘校验内容哈希。
* 新落盘文件的 `mtime_ms` 距同步起点不足 `RACY_WINDOW_MS` 时标记 `racy = true`；重写出新清单时，本轮未读盘复核的既有 `racy` 条目保留 `racy = true`（防清单时间推进后掩盖竞态）。

#### 2) 读前/读后一致性校验与 Windows 锁退避（`read_source_consistent`）

在 `crates/karta-core/src/index.rs` 中替换裸 `fs::read`：

1. 读前 `fs::metadata(path)` 记录 `stat_before = (len, modified)`；
2. 执行 `fs::read(path)`；遇 Windows 瞬态锁错误（`raw_os_error()` 为 `32`/`33`/`5`）执行最多 3 次退避重试（`5 ms → 15 ms → 35 ms`，总上限 `55 ms`）；
3. 读后立刻再 `fs::metadata(path)` 核对 `stat_after`；不一致说明仍在写入，重读最多 3 次。若 3 次后仍活跃写入，采用最后一次 Tree-sitter 容错解析结果（不再退回更旧的 `reuse_failed` 缓存），但强制标 `FileStamp.racy = true` 并回推至 `DirtyTracker`，确保下次查询自动收敛至完整版本。

### 3.4 内存态 `IncrementalSession`、`Graph::seal()` 与两阶段增量链接

#### 1) `Graph::seal()` 回收冗余去重集

在 `crates/karta-core/src/graph.rs` 中新增 `pub fn seal(&mut self)`：在建图与链接完成后释放 `self.edge_keys`（`clear()` + `shrink_to_fit()`）；若后续再次调用 `add_edge` 且 `!self.edges.is_empty() && self.edge_keys.is_empty()`，按需惰性重建去重集以维持既有 API 安全性。

#### 2) Phase 1：纯内存 `IncrementalSession` + 内存全量重链

* `IncrementalSession` 维护 `BTreeMap<String, CachedFragment>`（每文件的 `FileStamp`、AST+制品 `nodes`、仅 `EXTRACTED` 的 `edges`、`unresolved`、`mounts` 与语言覆盖信息）、缓存的 `ManifestModel`、已有 `CochangeSnapshot` 及有序 `file_set`。
* 同步时仅对脏文件集合 `D` 并行抽取并更新 `CachedFragment`；普通源码编辑直接沿用内存已有 `cochange`（避免热路径跑 `git log`，且修复当前 `--watch` 重建清空共变快照的问题），仅当 `.git/HEAD` 或 `.git/logs/HEAD` 变化时后台异步刷新共变快照。
* 在纯内存中执行 `crate::mount::apply`、`link_into_detailed`、`graph.seal()` 与 `graph.validate()`，零磁盘往返，且与全量构建共用同一链接逻辑。

#### 3) Phase 2：符号桶增量重链（`IncrementalLinker`）

面向 10k–50k 文件大仓，设立**严格等价局部守卫**——仅当 `!structural_dirty`、无文件增删、脏文件占比 `< 5%`、且变更前后 `mounts` 与规范中间节点（`ApiEndpoint`/`DbTable`/`EventChannel`）定义集合均无变化时走局部路径，其余自动回退 Phase 1 内存全量重链：

1. 比对脏文件 `f ∈ D` 变更前后的非文件符号签名 `(id, label, kind, language)`，提取增删或变更的符号名集合 `affected_labels`。
2. **函数体编辑早截断（Early Cutoff）**：若 `affected_labels` 为空（AI 仅修改函数实现体，最常见修 Bug 场景），其余全部文件的 `INFERRED` 边与 `dropped` 原样复用，仅重链 `D` 自身发出的 `UnresolvedRef`。
3. 若 `affected_labels` 非空，借助倒排表 `ref_files_by_label: HashMap<String, BTreeSet<String>>` 求出全部受影响引用方集合 `A = D ∪ { 引用了任一 L ∈ affected_labels 的文件 }`，撤销来源属于 `A` 的旧 `INFERRED` 边并对 `A` 重跑 `Linker::resolve`（精确撤销因新增同名符号变为多义的旧推断边）。
4. 增量更新 `Linker.by_label` 与 `ref_files_by_label`，执行 `graph.validate()` 封存发布。

### 3.5 `GraphService` 原子单快照、异步合并落盘与 Viz Bridge 对齐

#### 1) 原子单快照 `ServiceSnapshot`

在 `crates/karta-mcp/src/service.rs` 中将 7 把分散 `RwLock` 收口为单一不可变快照：

```rust
/// 单一不可变发布快照：杜绝图、清单、未解析盲区与状态之间的跨锁撕裂读。
pub struct ServiceSnapshot {
    pub generation: u64,
    pub root: String,
    pub graph: Option<Arc<Graph>>,
    pub manifest: Option<Arc<IndexManifest>>,
    pub dropped: Arc<[UnresolvedRef]>,
    pub failure: Option<String>,
    pub stale: Option<StaleReport>,
    pub last_sync: SyncTelemetry,
}

pub struct GraphService {
    graph_path: Option<PathBuf>,
    snapshot: RwLock<Arc<ServiceSnapshot>>,
    synchronizer: RwLock<Option<Arc<dyn GraphSynchronizer>>>,
}
```

* 查询读快照仅克隆一次 `Arc<ServiceSnapshot>` 随即解锁；未来 P2 演进至多线程 Streamable HTTP 时，可平滑替换为 `arc-swap`（长耗时查询调用 `load_full()`）。
* 响应信封 `freshness` 保留既有字段，新增 `generation`、`sync_ms` 与 `sync_mode`；同步异常时保留上一代快照并诚实返回 `state: "stale"` 与 `degraded_reason`。
* `refresh` 工具注入了同步器时调用 `force_refresh()`，纯静态图模式回退磁盘 `reload()`。

#### 2) 异步合并落盘（`DiskCheckpointer`）与临时文件卫生

* 每次快照发布仅向 `DiskCheckpointer` 单槽位覆盖写入最新引用句柄（丢弃未落盘的中间代），绝不阻塞查询；
* 后台线程在静默 `1.5 s`（封顶 `10 s`）后通过 `write_json_atomic` 落盘 `graph.json` 与 `manifest.json`，并在 `McpServer::run_stdio()` 收到 EOF 退出前同步刷盘一次；
* 升级 `crates/karta-core/src/store.rs` 的 `write_json_atomic`：临时文件名采用 `.graph.json.<pid>.<seq>.tmp`（`AtomicU64` 递增防并发冲突，继续被 `.tmp` 规则过滤），并在 Windows 替换步骤增加对 `ERROR_SHARING_VIOLATION`/`ERROR_ACCESS_DENIED` 的短退避重试。

#### 3) `karta-viz-server` 对齐

将 `crates/karta-viz-server/src/lib.rs` 中静态冻结的 `graph`/`manifest` 升级为同构 `RwLock<Arc<VizSnapshot>>`，在 API 入口按 `manifest.json` 戳惰性热重载（或复用同一 `GraphSynchronizer`），在不破坏默认只读契约的前提下让本地九视图工作台同步感知 AI 高频编辑。

---

## 4. 分阶段实施路线与风险控制

| 阶段 | 核心改动文件与交付内容 | 预期目标与里程碑 | 主要风险与缓解 |
|---|---|---|---|
| **Phase 1（P0）：读屏障闭环与零磁盘热路径** | 1. `karta-core/src/graph.rs`：`Graph::seal()` 回收 `edge_keys`<br>2. `karta-core/src/manifest.rs`、`index.rs`：`FileStamp` 扩展、`RACY_WINDOW_MS = 25`、`read_source_consistent`<br>3. `karta-core/src/session.rs`：纯内存 `IncrementalSession`（保留 `cochange`）<br>4. `karta-mcp/src/service.rs`、`tools.rs`：`ServiceSnapshot`、`GraphSynchronizer`、读屏障与 `refresh` 升级<br>5. `karta-cli/src/sync.rs`、`main.rs`：`DirtyTracker`（捕获 `need_rescan()`、Linux 按需目录监听、对齐 `GATED_DIRS`）、`Singleflight` + `CancelToken`、跨平台围栏与 `DiskCheckpointer` | 彻底消除 2–3 s 陈旧读盲窗、7 锁撕裂与热重建清零 `cochange`；1k 文件同步压至 ~20 ms、10k 文件 ~205 ms；10k 文件回收 ~135 MB 冗余内存；全量链接口径零分叉 | **风险**：Windows/macOS 超大仓全量 `stat` 开销。<br>**缓解**：Windows `> 5k` 文件默认走「L0 热集 + 目录 `mtime` + 事件排空」，同时预留 `sync_mode: "snapshot"` 与 `"strict"` |
| **Phase 2（P1）：符号桶增量重链与跨进程卫生** | 1. `karta-core/src/link.rs`、`session.rs`：`IncrementalLinker` 倒排索引、函数体编辑早截断与符号桶局部重链<br>2. `karta-core/src/store.rs`：PID+seq 临时文件与 Windows 原子替换退避重试<br>3. `karta-viz-server/src/lib.rs`：`Bridge` 单快照热重载 | 10k–50k 文件改 3 文件同步压至 ~15–31 ms；函数体修改近零跨文件重链；消除跨进程临时文件冲突与 Windows 短锁报错 | **风险**：局部重链在多义消歧/路由挂载/占位覆盖等边缘场景与全量分叉。<br>**缓解**：严守等价守卫，命中结构/清单/增删/挂载变化即自动回退 Phase 1 全链，并以差分测试锁死红线 |
| **Phase 3（P2）：协议直通与多 Root / HTTP 演进** | 1. `docs/protocol.md`、`karta-mcp/src/tools.rs`：开放可选 `sync_mode` 与 `changed_files` 显式写入提示<br>2. 配合 P2 Streamable HTTP 评估引入 `arc-swap`（长查询用 `load_full()`）并在 `docs/design.md` 附录登记许可证<br>3. 配合 P2 多 workspace 路由，按 `root` 分桶维护独立 `IncrementalSession` 与路径隔离 | 支持多 Agent 并发查询与零探测直通同步，平滑承接 Streamable HTTP 与多仓库路由 | **风险**：多 Agent 并发改写同一工作区引起同步排队抖动。<br>**缓解**：Singleflight 批次合并 + 单调 `generation` 供调用方自检 |

---

## 5. 对抗性验证测试矩阵与验收清单

### 5.1 六类对抗性集成测试（必过门禁）

1. **高频连改即查线性化（Burst-Edit Read-Your-Writes）**：在临时多语言仓库内连续 20 次间隔 10 ms 修改、新增并删除跨文件调用，最后一次 `fs::write` 返回后 0 ms 立即通过 `McpServer::handle_value` 查询 `find_symbol` / `callers` / `impact`，断言结果与末次写入完全一致，`freshness.state == "ready"` 且 `generation` 单调递增。
2. **同滴答等字节 `racy-mtime` 对抗**：首次索引后 1 ms 内以相同字节长度原地覆写符号名（如 `pub fn alpha()` → `pub fn omega()`）并保持 `mtime` 不变，立刻查 `find_symbol("omega")`，断言 `racy` 守卫穿透元数据短路并准确检出。
3. **原子保存与半写撕裂**：模拟「写 `.tmp` 后 `rename` 覆盖源码」及「后台线程高频截断覆写」，验证 `DirtyTracker` 准确捕获目标路径，且 `read_source_consistent` 不会退回陈旧缓存并最终收敛至完整图。
4. **监听溢出安全阀注入（Overflow-to-Rescan）**：向同步器注入 `Flag::Rescan` 模拟事件或关闭监听通道，同时绕过监听静默修改深层目录冷文件，验证下次查询自动升级全量对账并检出该变更。
5. **符号桶增量重链差分红线（Phase 2 必过）**：构造复合编辑序列（新增同名符号撤销既有唯一推断边、跨文件 `imports` 增删、路由 `mount` 变更、HTTP 占位节点被真实路由覆盖、`Cargo.toml`/`tsconfig.json` 修改），每一步断言 `IncrementalSession` 产出的 `Graph`、`dropped` 与 `IndexManifest` 与零缓存 `build_index` 逐项等价。
6. **并发快照一致性与实机基准校验**：8 线程并发查询 + 1 线程持续同步压测，断言任一响应的图节点数、清单统计与 `unresolved_in_file` 严格出自同一 `generation`；在真实 1k/10k 文件仓库实测增量耗时与进程 RSS，验证满足 [design.md](design.md) §12 性能红线（20 万行单文件增量 `< 200 ms`、常驻内存 `< 150 MB`）。

### 5.2 合并前工程门禁（Definition of Done）

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features
cargo run -p karta-cli -- export --graph <temp_graph.json> --sync docs/design.md --check
```

同步更新 [docs/design.md](design.md)（索引新鲜度与并发快照章节）及 [docs/protocol.md](docs/protocol.md)（`freshness` 新增 `generation`/`sync_ms` 字段与 `refresh` 语义说明）。

---

### 5.3 本地端到端真进程准确性验证方案（真进程 + 原生监听 + 全量真值对照）

#### 1) 验证目标与补盲定位

现有 `sync::tests` 中的高频测试（如 `burst_edits_are_visible_immediately_and_generation_is_monotonic`）运行在单测进程内，直接调用 `McpServer::handle_value` 且未开启 `start_watcher()`（全程走 `watcher = false` 的 L2 全量对账降级路径），仅覆盖 2 个小 Rust 文件。本方案用于在本地环境（无需依赖外部 Linux/macOS 节点）彻底补齐**真实 `karta mcp` 子进程 + 原生文件监听（Windows `ReadDirectoryChangesW`）+ 真实 stdio JSON-RPC 管道 + 真实多线程后台泵/预热/落盘**场景下的准确性验证：确认 AI Agent 高频改码后 0 ms 立即查询时，每次都能拿到最新一轮准确分析结果，且不靠暗中退化全量扫盘“蒙混过关”。

#### 2) 测试前置与环境构造

1. **隔离副本工作区**：将目标多语言仓库（如本仓 `karta` 副本、多语言夹具仓，以及用于测试大仓冷路径的 5,500 文件合成仓）复制到独立临时目录，避免污染工作区 `.karta/graph.json`。
2. **基线构建**：执行 `karta index <tmp>` 生成基线 `.karta/graph.json` 与 `.karta/manifest.json`。
3. **真实子进程与监听核验**：通过子进程启动 `karta mcp --graph <tmp>/.karta/graph.json`，检查 stderr **不得**出现监听不可用降级提示，确认原生文件监听已真正接管。
4. **JSON-RPC 驱动**：外部测试驱动脚本经 stdin/stdout JSON-RPC 发送 `initialize` 后连续发送 `tools/call`，默认采用 `sync_mode: "auto"`；先**不传** `changed_files` 校验最严苛默认路径，再补充传入 `changed_files` 的对比组。

#### 3) 六组高频写入对抗剧本（写后 0 ms 即查）

| 剧本 | 模拟的真实 Agent 行为 | 验证重点与核心断言（MCP 响应） |
|---|---|---|
| **① 高频突发连改** | 以 5–15 ms 间隔连续改写 20 轮跨文件函数名与调用链，末轮写入返回后 **0 ms** 立刻查询 `find_symbol` / `callers` / `impact` / `symbol_context` | 旧符号全部消失，末轮新增符号与调用关系立刻命中；`freshness.state == "ready"` 且 `generation` 单调递增 |
| **② 同滴答等字节原地覆写** | 在 `< 10 ms` 内（Windows NTFS `15.6 ms` 粗时钟同一滴答内）等字节替换符号名（如 `pub fn alpha_01()` → `pub fn omega_01()`），0 ms 立刻查 MCP | `racy` 守卫穿透元数据短路；查得到 `omega_01`、查不到 `alpha_01` |
| **③ 原子保存与跨目录增删** | 写 `.tmp` 临时文件后 `rename` 覆盖源码；在深层新建子目录新增文件并删除旧文件，0 ms 立刻查 `callers` / `code_map` / `impact` | 新文件符号立刻入图，已删除文件与幽灵符号彻底清除 |
| **④ 歧义消歧准确性** | 在另一文件新增同名函数（使既有唯一推断边变为多义）→ 0 ms 查 `callers` / `impact` → 再删除同名函数 → 0 ms 再查 | 新增同名后旧推断边必须立刻撤销（0 脏边，严守多义即丢弃）；删除同名后立刻恢复 |
| **⑤ 跨边界契约/流程与结构变更** | 修改 HTTP 路由或 handler、SQL 表读写、`.gitignore` 或 `Cargo.toml`，0 ms 立刻查 `query_contracts` / `entry_flow` / `architecture` | 跨边界端点、状态/表所有权与包级依赖图同步更新，无陈旧归属 |
| **⑥ 大仓 `> 5,000` 文件冷文件分支** | 在 5,500 文件临时仓中随机改写从未进入 `hot_files` 的冷文件，0 ms 立刻查 MCP（触发 Windows `> 5k` 跳过全量 `stat` 快路径） | 依赖 `ReadDirectoryChangesW` + 目录 `mtime` 的大仓路径不漏检；记录 `fallback_full_rescan` 与 `sync_ms` |

#### 4) 全量真值对照（Oracle Diff）与通过门槛

每组剧本执行完结（或收尾关闭 stdio 触发退出同步刷盘 `.karta/`）后，在独立进程中对同一工作区副本运行一次**零缓存全新 `karta index`** 产出真值参考图，执行两层比对（仅排除 `generated_at_ms`、复用计数、`mtime`/`racy` 等运行期元数据）：

1. **图结构全量等价校验**：逐项比对退出刷盘后的 `.karta/graph.json` 与全新全量图之间的 `nodes`、`edges` 与 `dropped` 未解析盲区集合。
2. **四条硬性验收门槛**：
   * **0 漏检**：末轮有效改动的全部符号、调用、跨边界契约与表读写必须在 0 ms 首查即全量可见；
   * **0 脏边**：新增歧义导致的撤销边、被删除文件/符号与过期调用链不得在查询结果中残留；
   * **信封一致**：所有有效响应 `freshness.state == "ready"`、`generation` 严格单调不回退；
   * **热路径可观测**：稳态增量编辑下 `fallback_full_rescan == false`（除 L2 预期升级场景外），且无变化二次查询保持近零 `sync_ms`，不得以每次暗中全量扫盘替代热同步。

#### 5) 已落地验证套件

- **Harness**：`crates/karta-cli/tests/support/realtime.rs` 用 `CARGO_BIN_EXE_karta` 启动真实
  `karta mcp --toolset full`，走 NDJSON JSON-RPC；stdout 独立读线程、stderr 环形日志、请求超时，
  EOF 后等待退出刷盘。启动就绪用两次 `status` 判定：首次允许“启动对账”的
  `fallback_full_rescan=true`，第二次无变化查询必须为 false，否则视为监听没有接管；
- **小仓剧本**：`tests/realtime_e2e.rs` 覆盖高频连改（含 `symbol_context` 与
  `changed_files` 对照组）、同滴答等字节覆写（恢复原 mtime）、临时文件+rename/跨目录增删
  （含 `code_map`/`impact`）、歧义撤销与恢复、HTTP+SQL 跨边界（含 `entry_flow`）、
  `.gitignore`+Cargo 清单变化、TS/Python/Go 多语言原地改写；每次写后不 sleep，直接发查询，
  断言符号/关系/端点/表归属与 `freshness`；
- **大仓剧本**：`tests/realtime_e2e_large.rs` 生成 5,500 文件，改写从未进入热集的冷文件，
  0 ms 查询必须命中新符号且 `fallback_full_rescan=false`；
- **Oracle**：每个剧本 stdin EOF、进程退出后，对同一临时仓执行零缓存全量
  `karta index --full --no-git`，按稳定序列化排序比较 `nodes`/`edges`/`dropped`/
  `hierarchy`/`flow_index`，不比较 `generated_at_ms`、stats/coverage、mtime/racy 等运行期字段；
- **运行方式**（默认 `cargo test --workspace` 不执行）：
  ```bash
  cargo test -p karta-cli --test realtime_e2e -- --ignored --test-threads=1
  cargo test -p karta-cli --test realtime_e2e_large -- --ignored --test-threads=1
  ```
  在 Windows debug 实测：小仓 7 项约 5.7 s，大仓约 11.8 s；两套均通过。大仓用例保持单独
  test target，避免常规 opt-in 小仓套件无意生成 5,500 文件；`.gitignore` 剧本会 `git init`
  空仓（`ignore` 只在 Git 工作树中解释该文件）。大仓剧本刻意不传 `changed_files` 以验证最严
  默认路径，显式 `changed_files` 对照在 burst 剧本中覆盖。

---

## 6. 实施结果与保留边界

### 6.1 已落地能力

- **core 一致性底座**：`FileStamp` 以 serde 默认字段扩展亚毫秒与 `racy`，清单 schema 保持 1；
  `read_source_consistent` 做读前/读后核验和 Windows 短锁退避；半写解析失败不回退更旧分片；
  `Graph::seal()` 回收去重集，原子写临时名包含 PID 与进程内序号；
- **完整内存增量会话**：生产 `StaticManifestProvider` 与无 provider 路径共用索引的模块解析、
  清单层级和包边装配入口；普通热同步不重读图/清单、不跑 Git。文件集、工程清单、imports、
  mount 或规范定义任一变化都会回退内存全链；
- **真实 Phase 2 符号桶**：`Linker` 常驻 `by_label` 并按脏文件刷新，局部路径不调用全图
  `Linker::new`；函数体编辑 early cutoff，新增/删除同名符号会精确撤销受影响引用方的旧边。
  `session_linker_incremental` 用全图候选表构建计数防止性能路径被静默绕过；
- **MCP 同代查询**：所有工具经过 `sync_mode` 读屏障，`changed_files` 与普通关注路径分离；
  同一响应的图、清单、盲区与信封来自同一个 `Arc<ServiceSnapshot>`。后台预热、并发发布与
  `refresh` 均不能制造跨代响应；追赶失败会返回旧图加 `stale/degraded_reason`；
- **CLI 实时宿主**：事件脏集、溢出安全阀、平台围栏、250 ms 静默预热、可取消 singleflight、
  后台共变刷新与单槽异步落盘均已接线。显式写入会强制内容复核；落盘失败保留该代供后续与
  退出 `flush()` 重试；
- **Viz 热重载**：图、清单与流程快照以 `VizSnapshot` 整代发布，清单作为提交标记；半提交、
  损坏或 root 不一致时保留上一代，并在 `/api/status.hot_reload` 暴露原因。失败退避同时比较
  内容指纹，避免同滴答补写清单后被旧退避状态挡住。

### 6.2 对抗性与工程验证

- core：486 个库测试与 139 个集成测试（其中 `session_regression` 42、候选表增量门禁 1）；
- CLI：69 个单元测试，覆盖 20 次突发编辑即查、原子保存、溢出全扫、显式同戳覆写、
  生产 provider 局部重链、racy 同戳内容复核、singleflight panic 收尾、cookie 并发等待、
  冷路径不毒化热集、锁外共变采集、失败/忙写延迟重试、忽略规则同文件数换代、并发冷文件
  发布、预热取消、落盘重试与退出刷盘；
- MCP：102 个库测试、3 个契约注册测试与 8 个公共同步屏障集成测试；读路径不再写全局遥测，
  `snapshot` 模式零值摘要、并发失败不互清、跨代摘要改用最终快照权威值，HTTP 路由查询
  不再被严格路径校验误伤；
- Viz：46 个测试，含真实 HTTP 热重载、启动/热加载成对窗口、同滴答仅清单提交、
  canonicalize 失败拒绝、退避恢复与不退避窗整图读；并发热重载连跑 10 次通过；
- 真进程 E2E（opt-in，不计入默认 1450 项）：`realtime_e2e` 7 项小仓 + `realtime_e2e_large`
  1 项 5,500 文件仓；覆盖 0ms 即查、同滴答、原子替换、歧义、HTTP/SQL、忽略规则/Cargo、
  多语言与 `changed_files` 对照，并在退出后与零缓存全量图的
  `nodes/edges/dropped/hierarchy/flow_index` 对齐；
- 全仓：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace`（1450 项）通过；`karta-viz-web` WASM no-default-features 与 core
  no-default-features 检查通过，`karta export --sync docs/design.md --check` 围栏一致。

### 6.3 诚实边界

- Windows 超过 5,000 个已索引文件时，Auto 对非热集冷文件仍依赖事件与目录 mtime；容器、
  网络盘或严重事件延迟下应传 `changed_files` 或使用 `sync_mode:"strict"`。伪造到竞态窗外且
  完全相同的 size/mtime 又无事件、无显式提示，本就不可能被元数据围栏识别。真进程大仓剧本
  刻意不带 `changed_files` 验证最严默认路径；若 USN 事件晚于查询到达，带显式提示是设计上的
  可靠兜底；
- 无原生监听时 Auto 每次查询执行全量对账，这是正确性优先的降级，不是零 I/O 快路径；
- 局部重链仍重建整张图；占位锚点与事件通道 `missing`/`materialized` 计数已按全量规则重放，
  身份、边与盲区按差分口径等价，但不把这部分称为零拷贝图存储；
- import 仅行号平移也会保守回退全链，以保住精确模块解析的覆盖锚点；
- 多 Root、Streamable HTTP 与 `arc-swap` 评估没有借本次同步改造偷渡进协议，仍由原 P2 路线承接。

### 6.4 实测记录（Windows，release，合成 Rust 工作区）

工作区中每个文件是一个函数和 17 条局部自增语句（源码约 21 行/文件），经真实
`karta index` + MCP stdio 查询；每轮都覆盖修改一个函数体并立即带 `changed_files` 查询。
共享进程 RSS 为 PowerShell `WorkingSet64`，不是分配器峰值。

| 文件数 | 热同步（6 轮） | 无变化查询 | RSS |
|---:|---:|---:|---:|
| 1,000 | 47–51 ms（中位 49 ms） | 14 ms 墙钟 / 10 ms `sync_ms` | 21.8 MB |
| 10,000（约 21 万行） | 228–253 ms（中位 248 ms） | 29 ms 墙钟 / 0 ms `sync_ms` | 105.0 MB |

热查询的 `freshness.sync_ms` 分别约 44–48 / 199–223 ms，均只重新解析 1 个文件、
`fallback_full_rescan=false`；10k 无变化查询不构建。进程首查墙钟包含进程启动、图装载与
GraphService 的静态 stale 扫描，不计作 CLI 增量同步耗时。
10k 的 RSS 与“无变化零同步开销”达到容量模型；但 **1k/10k 热同步仍未达到模型表中的
15 ms 目标**。1k 的剩余开销来自 Windows 小仓 L1 全量 `stat`（已并行化）与局部图装配，10k 的
主要成本是当前仍重建整张不可变 Graph 与清单（候选符号桶已经局部刷新）。因此这里只记录实测值，
不宣称已达到 15 ms 容量目标；持久化增量图/节点级共享是后续独立优化，不属于本方案已落地能力。

真进程 E2E 与上面的性能基准分开记录：
`cargo test -p karta-cli --test realtime_e2e -- --ignored --test-threads=1` 为 7 项、约 5.7 s；
`cargo test -p karta-cli --test realtime_e2e_large -- --ignored --test-threads=1` 为 1 项、
约 11.8 s。
两者都走真实 `karta mcp` 子进程和原生监听，后者含 5,500 文件基线、全量 Oracle 与冷改
即时查询，不等同于常规单测耗时。

### 6.5 代码审查反馈闭环

`review.md` 的 Blocker 与 High 已逐项处理：

- **B1**：L0 按 `(清单戳, 磁盘状态)` 四象限判定；目录/README/不存在路径不再进入热集，
  真实新增源码仍然可发现；
- **B2**：Linux cookie 改由事件泵在吸收前置事件后推进 `AtomicU64 + Condvar`，围栏干净后
  复查 `DirtyTracker`；并发等待者不互窃 cookie；
- **B3**：`FlightGuard` 的 RAII `Drop` 清 running 并广播，panic 注入测试覆盖；
- **B4**：所有 `publish` 经发布锁与源版本守卫；共变采集改为短锁取输入、锁外 `git log`、
  短锁应用；旧图不能覆盖新图，`git log` 不阻塞前台；
- **B5**：受影响集合包含完整 node ID；继承边只允许恢复规范占位节点，已删除源码符号不会被复活；
- **H1**：`SessionSync.failed_paths/unstable_paths` 回传 CLI；失败/忙写路径延迟到下一次查询，
  当次响应标 `stale`，不丢更新也不当场追赶空转；
- **H2/H4**：mtime-only/racy 复核后刷新已发布清单戳与工程清单基线；新建和同戳改写工程清单
  都能触发正确路径；无发布的围栏基线刷新由 CLI `adopt_refreshed_stamps` 完成；
- **H3**：热路径补 `max_file_bytes`、逐段符号链接拒绝、`Component::ParentDir` 与展示根段边界；
- **H5/H6/H7**：空结果 reconcile 刷新目录基线；Linux 递归补挂嵌套/空目录并传播 watch 失败；
  导入图默认纯静态，非 `.karta` 图仅在显式 `--root`/同源清单下挂同步器；
- **H8/H9/H10**：MCP 请求级遥测与严格同代摘要、路径边界与 `file:` 规范化、未知工具零同步；
  Viz 启动/热加载均用成对 seqlock，支持合法“仅清单更新”的同滴答提交；
- **M1–M8**：占位重锚与 `missing` 计数、全链取消/装配失败回滚、候选表缺失回退、0 字节快路径、
  pump 生命周期/重复扫盘/并行 stat、Viz 退避与 root 校验、MCP 静态 strict/描述、协议与帮助
  文案均已同步。

**仍未闭合的边界**：H6 的 Linux 监听只在 Windows 上编译与跑平台无关单测，未做 Linux 实机；
Windows/macOS 的目录基线仍只包含已索引文件的祖先目录，在新建空目录中创建首个文件要等目录事件
或下一次全量对账；Viz 图窗口使用 metadata（清单两端逐字节）而非整图哈希；静态图 `reload` 的
mtime 写序证据受文件时间分辨率限制；`Linker::refresh_files` 仍遍历全图节点（O(V)）；多 Root 与
Streamable HTTP 仍属后续 P2。

### 6.6 第二轮复审闭环（R2）

- **R2-B1**：`real_change` 现在覆盖 `rescan/structural/parsed/removed`，并逐项比较 files/manifests
  影响查询字段、pruned/kept dirs、mounts、flow facts 与 link 摘要；`.gitignore` 同文件数换代和
  rescan 期间并发冷文件修改都会发布新图，图有任何实质重建时绝不走 adopt-only；
- **R2-H1**：MCP 严格路径键与模糊符号/端点键分流；`/api/...` 可继续用于 `find_symbol.query`、
  `entry_flow.entry`、`callers.symbol`、`trace_path.from/to`，显式 `file:` 仍严格校验；
- **R2-H2**：`SyncCore::attach` 对齐 `GraphService` 初始 generation；干净/未构建查询的
  `parsed_files`/`removed_files` 归零，首次忙写降级原因不会再因 0/1 代失配被丢弃；
- **R2-H3**：`half_written_note` 改为接收 `read.stable`，稳定失败与半写失败提示极性正确，
  制品解析 panic 分支也补上提示；
- **R2-M1–M4**：单飞拆成 Completed/Coalesced/Preempted/Skipped，长构建合流不再误判抢占；
  H5 回归测试固定 Windows 平台；Windows 并发原子写瞬态拒绝在测试侧短退避；忽略/剪枝/符号链接
  候选不再毒化热集，Linux watch 不跟随符号链接、瞬时 NotFound 不永久禁用监听，清单失败标
  racy/failed，Windows verbatim 前缀与大小写边界、Viz 退避不再整图读盘、共变过时发布日志
  等 Low 项均已收口；
- **文档**：`core` 10 工具补齐 `query_domain_files`，协议中的 `--watch`、失败文件语义、
  freshness 示例与 README 帮助同步。

第二轮复审时全仓 **1450** 项测试通过；MCP 同步屏障与 Viz 并发热重载各连续 10 次通过，
Windows 并发原子写测试连续 15 次通过。仍未闭合的边界沿用 §6.3/§6.5，其中 Viz 退避窗内的
“同长度同 mtime 非原子图改写”最多延迟到 500ms 窗口结束才被注意，但该状态在清单未更新时
本来就不能作为已提交代发布。
