//! 契约与路由制品：HTTP 路由、客户端调用、MCP 工具、OpenAPI、Proto 与路由前缀。
//!
//! 本子系统只通过 `mod.rs` 向 crate 内其他子系统暴露私有实现模块。

pub(crate) mod clients;
pub(crate) mod mcp;
pub(crate) mod openapi;
pub(crate) mod prefix;
pub(crate) mod proto;
pub(crate) mod route_trie;
pub(crate) mod routes;
