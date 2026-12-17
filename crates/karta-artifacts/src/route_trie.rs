//! 路由段匹配的**制品侧入口**。
//!
//! 段归一与段 Trie 的**唯一实现**在 `karta_core::route`:同一套段语义必须同时服务两处
//! 匹配,各维护一份必然漂移——
//! - 制品侧 [`crate::builder::Builder`]:**同文件**路由注册 ↔ 客户端字面量调用;
//! - 核心链接阶段 `karta_core::Linker`:**全仓**真实端点 ↔ 跨文件客户端调用。
//!
//! 本文件只把核心的 `RouteTrie`/`Segments` 以 crate 内名字转出给 [`crate::builder`] 与
//! [`crate::prefix`]。走真实提取器 → 分片 → 核心链接的端到端回归放在
//! `tests/route_trie_regression.rs`,不让底层模块的单测反向依赖 crate 根门面。

pub(crate) use karta_core::route::{RouteTrie, Segments};
