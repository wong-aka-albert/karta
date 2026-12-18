//! `karta-mcp`:把 karta 的查询能力暴露成 MCP 工具。
//!
//! 本文件包含:
//! - 模块导出;
//! - 传输边界声明:服务器只走 stdio(NDJSON JSON-RPC),stdout 只写协议帧,
//!   日志一律走 stderr。
//!
//! 边界:本 crate 只做协议适配与工具调度,不实现图算法;业务流 ICFG 的按需源码读取
//! 走 [`source::WorkspaceSourceReader`](受控:路径逃逸/超限文件都被拒绝),构建本身由
//! `karta_view` 完成。图加载与状态在 [`service`],查询在 `karta-view`（下层查询定义在 `karta-analysis`）。
//!
//! 实时同步的**契约**也在这里(实现留给宿主 `karta-cli`):[`service::GraphSynchronizer`]
//! 是查询前读屏障,宿主实现它并通过 [`GraphService::with_synchronizer`] /
//! [`GraphService::set_synchronizer`] 注入,同步结果经 [`GraphService::publish_snapshot`]
//! 一次性发布为新的不可变快照。

#![forbid(unsafe_code)]

pub mod micro;
pub mod protocol;
pub mod resources;
pub mod server;
pub mod service;
pub mod source;
pub mod tools;

pub use server::McpServer;
pub use service::{
    GraphService, GraphSynchronizer, QuerySyncHint, ServiceSnapshot, ServiceStatus, SyncMode,
    SyncTelemetry,
};
pub use tools::Toolset;
