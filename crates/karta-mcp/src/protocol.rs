//! MCP/JSON-RPC 协议常量与响应构造。
//!
//! 本文件包含:
//! - [`PROTOCOL_VERSION`]/[`SERVER_NAME`] —握手与 serverInfo;
//! - [`initialize_result`] —`initialize` 的 result;
//! - [`success`]/[`error`] —JSON-RPC 响应;
//! - [`text_result`] —MCP `tools/call` 的文本结果(含 `isError`)。

use serde_json::{Value, json};

/// 声明的 MCP 协议版本。
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// 服务名(出现在 `serverInfo.name`)。
pub const SERVER_NAME: &str = "karta";

/// `initialize` 的 result。
pub fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {
            "tools": {},
            "resources": { "subscribe": false, "listChanged": false },
            "extensions": { "io.modelcontextprotocol/ui": {} }
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": "Prefer find_symbol, symbol_context, impact, architecture, and query_contracts over blind grep for symbol lookup, dependency tracing, architecture/maps/domains/checks, and contracts/tables/events. Use architecture.operation and query_contracts.kind for those subtasks. Use grep/ripgrep for literal strings, config keys, comments, or uncovered languages. Every result cites file:line; verify before editing."
    })
}

/// JSON-RPC 成功响应。
pub fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// JSON-RPC 错误响应。
pub fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() }
    })
}

/// MCP 工具结果:文本内容 + `isError`。
pub fn text_result(text: impl Into<String>, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text.into() }],
        "isError": is_error
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_declares_tools_capability() {
        let result = initialize_result();
        assert_eq!(result["protocolVersion"], PROTOCOL_VERSION);
        assert!(result["capabilities"]["tools"].is_object());
        assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
    }

    #[test]
    fn initialize_declares_mcp_apps_resources() {
        let result = initialize_result();
        assert!(result["capabilities"]["resources"].is_object());
        assert!(result["capabilities"]["extensions"]["io.modelcontextprotocol/ui"].is_object());
    }

    #[test]
    fn error_shape_is_jsonrpc() {
        let response = error(json!(1), -32601, "nope");
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["error"]["code"], -32601);
        assert_eq!(response["error"]["message"], "nope");
    }
}
