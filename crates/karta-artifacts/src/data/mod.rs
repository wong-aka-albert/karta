//! 数据与缓存制品：SQL/ORM/嵌入式 SQL、数据提取器、缓存命令与状态副作用。
//!
//! 本子系统只通过 `mod.rs` 向 crate 内其他子系统暴露私有实现模块。

pub(crate) mod cache;
#[allow(clippy::module_inception)]
pub(crate) mod data;
pub(crate) mod embedded;
pub(crate) mod orm;
pub(crate) mod sql;
pub(crate) mod state_effects;
