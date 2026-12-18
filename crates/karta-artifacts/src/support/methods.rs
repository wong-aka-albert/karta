//! HTTP 方法与路径拼接的共用口径。
//!
//! 本文件包含:
//! - [`STANDARD_METHODS`] —静态可确认的 9 种标准方法;
//! - [`standard_method`] —大小写不敏感的方法识别(非标准方法一律不认);
//! - [`join_path`] —静态前缀 + 局部路径的确定性拼接(去重斜杠)。

use karta_index::normalize_http_method;

/// 允许进入契约图的标准 HTTP 方法。
pub(crate) const STANDARD_METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

/// 识别标准 HTTP 方法;`PROPFIND` 这类扩展方法不在 2A 契约范围内。
pub(crate) fn standard_method(name: &str) -> Option<&'static str> {
    let normalized = normalize_http_method(name)?;
    STANDARD_METHODS
        .iter()
        .copied()
        .find(|method| *method == normalized)
}

/// 拼接静态前缀与局部路径;任一侧为空都原样返回另一侧。
///
/// `("/api/view", "/arch")` → `/api/view/arch`,`("/api", "/")` → `/api`。
pub(crate) fn join_path(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return path.to_string();
    }
    if path.is_empty() || path == "/" {
        return prefix.to_string();
    }
    format!("{prefix}/{}", path.trim_start_matches('/'))
}
