//! 本地 HTTP Bridge:图状态、26 条 API 路由、静态资源与源码安全读取。
//!
//! [`Bridge`] 只持有规范根路径、静态资源与写回配置;所有图数据(graph.json、
//! manifest.json、flow-snapshots.json)都收口在一份不可变的 [`VizSnapshot`] 里,
//! 由单一 `RwLock<Arc<VizSnapshot>>` 发布。每次 API 请求只克隆一次快照,图、清单、
//! 未解析盲区与流程快照绝不会跨代撕裂。
//!
//! 热重载:
//! - [`Bridge::open`] 启动装载与后续换代**共用同一把 seqlock**:先在窗口起点读
//!   `manifest.json`(提交标记)、再读 `graph.json`、最后重读 `manifest.json` 并复核图未再变;
//!   合窗时首代的图与清单必然同代,合不上就显式标成未提交(`pair_uncommitted`),由第一次
//!   API 请求重新校验并纠正。此后每个 API 入口先按 `graph.json` + `manifest.json`
//!   (+ `flow-snapshots.json`)的磁盘戳惰性判断是否需要换代;
//! - 新一代图与清单**一起读盘、一起校验、一次发布**;任一失败保留上一代快照,并把
//!   `state: "error"` + `error` 写进 `GET /api/status` 的 `hot_reload` 段(服务保持可读,
//!   但状态诚实);失败后同一磁盘指纹有短暂退避,损坏文件不会让每个请求都重读重解析。
//!   退避复核只比 metadata + **提交标记 `manifest.json` 的内容**,图与流程快照绝不整份
//!   读盘算哈希:同滴答内补齐的清单能被立即识别成新提交,退避窗内又不付整图读盘的代价;
//! - 两端清单必须逐字节相同,否则整段重读。因此解析期间即使写入方提交了新一代,也
//!   **不可能**发布「B 的图 + C 的清单」撕裂对;
//!   解析完成后还会再做一次最终成对复核,期间又换过提交就整轮重来;
//! - 索引产物是「先 graph.json 后 manifest.json」两次原子替换,因此「图变了、清单没变」
//!   视为索引尚未提交,保留上一代并报告原因;反过来「只有 manifest.json 变了、图字节没变」
//!   是合法提交(改动与上一代同字节/同 mtime 滴答时很常见),复用旧图发布新清单;
//! - 换代判据以**内容戳**为真值:把上一代产物原样重写回磁盘不算换代,只刷新记录戳,
//!   不会陷入「戳不同 → 每次请求重读整图」的循环;
//! - 文件 mtime 落在 racy 窗口(2 s)内时,即使 stat 戳未变也用内容 FNV-1a 兜底,覆盖
//!   同滴答等字节重写;窗口外的常规 stat 比较不读文件内容,请求热路径只多两次 `metadata`。
//!
//! Phase 3 追加:
//! - [`WorkspaceSourceReader`] 把「工作区相对路径 → 源码切片」收敛成唯一安全入口
//!   (规范化 + 根包含校验 + 单文件上限 + FNV-1a 内容戳);`GET /api/view/flow` 的完整
//!   ICFG 与源码过期检测都只经它读盘;
//! - `Bridge` 可选持有 [`karta_analysis::CfgExtractorRegistry`] + [`karta_analysis::LazyCfgCache`]
//!   (宿主经 [`Bridge::with_cfg_extractors`] 注入),把业务流视图从纯摘要降级升级到
//!   `full_icfg`;CFG 缓存以源码内容戳为键,换代时再整体清空,旧代的图内摘要不会复活;
//! - 图文件旁的 `flow-snapshots.json` 随代装载为 [`karta_view::FlowSnapshotBundle`],
//!   命中入口直接返回 `cached_snapshot`。

#![forbid(unsafe_code)]

mod api;
mod bridge;
mod server;

pub use bridge::{
    ApiResponse, Bridge, BridgeError, FLOW_SNAPSHOT_FILE, MANIFEST_FILE, VizSnapshot,
    WorkspaceSourceReader, flow_source_stale_warning, fnv1a64_hex,
};
pub use server::ServerHandle;
