//! 路由段匹配的**制品侧入口**。
//!
//! 段归一与段 Trie 的**唯一实现**在 `karta_index::route`:同一套段语义必须同时服务两处
//! 匹配,各维护一份必然漂移——
//! - 制品侧 [`crate::support::builder::Builder`]:**同文件**路由注册 ↔ 客户端字面量调用;
//! - 核心链接阶段 `karta_index::Linker`:**全仓**真实端点 ↔ 跨文件客户端调用。
//!
//! 本文件把核心的 `Segments` 以 crate 内名字转出给 [`super::prefix`] 做前缀段归一；
//! [`crate::support::builder`] 与核心链接阶段直接消费 `karta_index::route` 的同一套
//! `RouteTrie`/`Segments` 实现，避免公共辅助层反向依赖契约子系统。走真实提取器 → 分片 →
//! 核心链接的端到端回归放在 `tests/route_trie_regression.rs`,不让底层模块的单测反向依赖
//! crate 根门面。

pub(crate) use karta_index::route::Segments;
