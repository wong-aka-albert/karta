//! `karta mcp` 的文件监听兼容层。
//!
//! 监听本身已并入 [`crate::sync`]:事件只进内存脏集,由查询前读屏障触发增量同步。
//! 本文件只保留一个兼容入口,**不再**保留旧的双重重建链
//! (`debounce_secs.max(1)` 静默等待 → `run_index` → `service.reload()`):那条路径会在
//! AI 连续改码的 2–10 s 内返回旧图,还会把内存里的 Git 共变快照清零。
//!
//! 边界:`notify` 只出现在 `karta-cli`;本文件不实现任何监听细节,也不做图算法。

use std::sync::Arc;

use crate::sync::WorkspaceSynchronizer;

/// 启动原生文件监听(兼容 `karta mcp --watch`)。
///
/// 监听现在**默认开启**、只作为读屏障的优化:它把事件折叠成内存脏集,下一次查询穿过
/// 围栏时才做增量同步。启动失败不影响正确性——围栏会退化成 `scan_files` 全量对账。
///
/// 返回 `false` 表示原生监听不可用(权限/配额/容器挂载),调用方只记录日志。
pub(crate) fn spawn_watcher(synchronizer: &Arc<WorkspaceSynchronizer>) -> bool {
    synchronizer.start_watcher()
}
