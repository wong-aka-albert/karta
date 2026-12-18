//! HTTP 客户端调用扫描:`fetch`、`axios.*`、Rust `reqwest` 与封装型 `request(...)`。
//!
//! 本文件包含:
//! - [`scan`] —按语言分派(JS/TS 与 Rust);
//! - [`scan_js`] —`fetch`/`axios`/`this.request` 等封装调用;
//! - [`scan_rust`] —`reqwest::get`/`reqwest::Client` 变量与 `.send()` 链;
//! - [`wrapped_method`] —从 `{ method: "POST" }` 推断方法,缺省 GET;
//! - 路径门禁:直接客户端接受稳定路径,封装型 `request` 只认 `/api/` 或 `/v<digits>/`
//!   前缀(§6.2「封装型 HTTP Client 漏检或动态 URL 误报」);静态资源后缀直接跳过。
//!
//! 客户端**不建节点**:只产出 `calls_endpoint` 未解析引用,由链接阶段按规范 ID 汇合;
//! 纯动态 URL(`fetch(url)`、`` `${base}${path}` ``)一律跳过。
//!
//! 匹配口径:目标 ID 由 [`Builder::calls_target`] 给出。同文件里已登记的服务端路由
//! 先做**逐段**匹配(`/users/42` 落到 `/users/{param}`),命中就指向真实端点;没有命中
//! 就保留调用处自己的规范路径,不做跨段 substring 猜测。整条引用的精度是
//! [`karta_model::Provenance::StaticNormalized`](路径由字面量静态归一化得到)。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::{SourceFile, canonical_http_path};
use karta_model::Language;

use crate::support::builder::Builder;
use crate::support::methods::standard_method;
use crate::support::text;

/// 封装型请求方法的可能接收者(不含 `axios`,它单独识别)。
const WRAPPED_RECEIVERS: [&str; 6] = ["this", "http", "client", "apiclient", "httpclient", "self"];

/// 浏览器 `fetch` 的常见显式接收者。
const FETCH_RECEIVERS: [&str; 3] = ["window", "globalthis", "self"];

/// 扫描一个源码文件里的 HTTP 客户端调用。
pub(crate) fn scan(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    match file.language {
        Language::TypeScript | Language::JavaScript => scan_js(file, builder),
        Language::Rust => scan_rust(file, builder),
        _ => {}
    }
}

/// JS/TS:`fetch` / `axios.*` / `this.request(...)` 等封装调用。
fn scan_js(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let constants = string_constants(file.source);
    for (base, line_text) in text::logical_lines(file.source) {
        for call in text::calls(&line_text) {
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            let Some(path_span) = args.first() else {
                continue;
            };
            let Some(literal) = text::read_string_literal(&line_text, path_span.0) else {
                continue;
            };
            if literal.end != path_span.1 {
                continue;
            }
            let tail = call.receiver_tail().map(str::to_ascii_lowercase);
            let (method, wrapped) = if call.name == "fetch"
                && tail
                    .as_deref()
                    .is_none_or(|receiver| FETCH_RECEIVERS.contains(&receiver))
            {
                (Some("GET"), false)
            } else if tail.as_deref() == Some("axios") {
                (standard_method(&call.name), false)
            } else {
                let wrapped_receiver = match tail.as_deref() {
                    Some(receiver) => WRAPPED_RECEIVERS.contains(&receiver),
                    None => call.name == "request",
                };
                if !wrapped_receiver {
                    continue;
                }
                (wrapped_method(&call.name, &args, &line_text), true)
            };
            let Some(method) = method else {
                continue;
            };
            let folded = fold_template_constants(&literal.value, &constants);
            let Some(canonical) = canonical_http_path(&folded) else {
                continue;
            };
            if static_asset(&canonical) {
                continue;
            }
            if wrapped && !wrapped_path(&canonical) {
                continue;
            }
            let Some(id) = builder.calls_target(method, &canonical) else {
                continue;
            };
            let line = text::line_of_offset(&line_text, base, literal.start);
            builder.calls_endpoint(&id, line);
        }
    }
}

/// Rust:`reqwest::get`、`reqwest::Client` 变量与 `.send()` 链。
fn scan_rust(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let constants = string_constants(file.source);
    let mut clients: BTreeSet<String> = BTreeSet::new();
    for (base, line_text) in text::logical_lines(file.source) {
        if line_text.contains("reqwest::Client")
            && let Some(var) = rust_let_var(&line_text)
        {
            clients.insert(var);
        }
        for call in text::calls(&line_text) {
            let Some(method) = standard_method(&call.name) else {
                continue;
            };
            let receiver = call.receiver_tail();
            let direct = receiver == Some("reqwest")
                || line_text
                    .get(..call.open)
                    .is_some_and(|head| head.contains("reqwest::Client"))
                || receiver.is_some_and(|tail| clients.contains(tail))
                || line_text
                    .get(call.open..)
                    .is_some_and(|rest| rest.contains(".send()"));
            if !direct {
                continue;
            }
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            let Some(path_span) = args.first() else {
                continue;
            };
            let Some(literal) = text::read_string_literal(&line_text, path_span.0) else {
                continue;
            };
            if literal.end != path_span.1 {
                continue;
            }
            let folded = fold_template_constants(&literal.value, &constants);
            let Some(canonical) = canonical_http_path(&folded) else {
                continue;
            };
            if static_asset(&canonical) {
                continue;
            }
            let Some(id) = builder.calls_target(method, &canonical) else {
                continue;
            };
            let line = text::line_of_offset(&line_text, base, literal.start);
            builder.calls_endpoint(&id, line);
        }
    }
}

/// 封装型调用的方法:显式 HTTP 方法名 → `{ method: "POST" }` → 缺省 GET。
fn wrapped_method(name: &str, args: &[(usize, usize)], line_text: &str) -> Option<&'static str> {
    if let Some(method) = standard_method(name) {
        return Some(method);
    }
    if name != "request" && name != "fetch" {
        return None;
    }
    if let Some(second) = args.get(1)
        && let Some(text) = line_text.get(second.0..second.1)
        && let Some(method) = options_method(text)
    {
        return Some(method);
    }
    Some("GET")
}

/// 从 `{ method: "POST", … }` / `{ method = "POST" }` 里取方法。
fn options_method(options: &str) -> Option<&'static str> {
    let at = options.find("method")?;
    let rest = options.get(at + "method".len()..)?.trim_start();
    let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('='))?;
    let rest = rest.trim_start();
    let literal = text::read_string_literal(rest, 0)?;
    standard_method(&literal.value)
}

/// 封装型 `request(...)` 的路径门禁:首段必须是 `api` 或 `v<digits>`。
fn wrapped_path(canonical: &str) -> bool {
    let first = canonical
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    first.eq_ignore_ascii_case("api") || is_version_segment(first)
}

/// `v1`/`V2` 这类版本前缀。
fn is_version_segment(segment: &str) -> bool {
    let mut chars = segment.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, 'v' | 'V') {
        return false;
    }
    let rest: String = chars.collect();
    !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())
}

/// 静态资源后缀:不是 API 契约,直接跳过(避免 `/manifest.json` 这类假端点)。
fn static_asset(canonical: &str) -> bool {
    let last = canonical.rsplit('/').next().unwrap_or("");
    let extension = last.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "json"
                | "js"
                | "mjs"
                | "cjs"
                | "css"
                | "map"
                | "wasm"
                | "svg"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "ico"
                | "html"
                | "txt"
                | "xml"
                | "webmanifest"
                | "woff"
                | "woff2"
                | "ttf"
        )
    })
}

/// 收集同文件可证明的字符串常量；动态初始化与表达式不求值。
fn string_constants(source: &str) -> BTreeMap<String, String> {
    let mut constants = BTreeMap::new();
    for (_, line) in text::logical_lines(source) {
        if let Some((name, value)) = string_constant(&line, &constants) {
            constants.insert(name, value);
        }
    }
    constants
}

fn string_constant(line: &str, constants: &BTreeMap<String, String>) -> Option<(String, String)> {
    let line = line.trim_start();
    let rest = ["pub(crate) const ", "export const ", "pub const ", "const "]
        .into_iter()
        .find_map(|prefix| line.strip_prefix(prefix))?;
    let (name, end) = text::read_ident(rest, 0)?;
    let rest = rest.get(end..)?;
    let equal = rest.find('=')?;
    let annotation = rest.get(..equal)?.trim();
    if !annotation.is_empty()
        && (!annotation.starts_with(':') || annotation.contains(';') || annotation.contains('('))
    {
        return None;
    }
    let start = text::skip_trivia(rest, equal + 1);
    let literal = text::read_string_literal(rest, start)?;
    let trailing = rest.get(literal.end..)?.trim();
    if !matches!(trailing, "" | ";" | "as const;") {
        return None;
    }
    let value = fold_template_constants(&literal.value, constants);
    if value.contains("${") {
        return None;
    }
    Some((name.to_string(), value))
}

/// 仅替换 `${IDENT}` 形式的已知常量，其它动态段原样交给路径归一化。
fn fold_template_constants(value: &str, constants: &BTreeMap<String, String>) -> String {
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        output.push_str(rest.get(..start).unwrap_or(""));
        let expression = rest.get(start + 2..).unwrap_or("");
        let Some(close) = expression.find('}') else {
            output.push_str(rest);
            return output;
        };
        let name = expression.get(..close).unwrap_or("");
        if let Some(value) = constants.get(name)
            && !name.is_empty()
            && name
                .chars()
                .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
        {
            output.push_str(value);
        } else {
            output.push_str(rest.get(start..start + close + 3).unwrap_or(""));
        }
        rest = expression.get(close + 1..).unwrap_or("");
    }
    output.push_str(rest);
    output
}

/// Rust `let <var> = …` 的变量名。
fn rust_let_var(line_text: &str) -> Option<String> {
    let at = line_text.find("let ")?;
    let (name, mut end) = text::read_ident(line_text, at + 4)?;
    let index = text::skip_trivia(line_text, end);
    if line_text
        .get(index..)
        .is_some_and(|rest| rest.starts_with("mut "))
    {
        end = index + 4;
    } else {
        end = index;
    }
    let between = line_text.get(end..)?;
    let equal = between.find('=')?;
    let annotation = between.get(..equal).unwrap_or("");
    if annotation.contains(';') || annotation.contains('(') {
        return None;
    }
    Some(name.to_string())
}

#[cfg(test)]
mod constant_tests {
    use super::*;

    #[test]
    fn folds_only_same_file_string_constants() {
        let constants = string_constants(
            r#"
const BASE = "/api";
const USERS: string = `${BASE}/users`;
const DYNAMIC = `${host}/api`;
pub const RUST_BASE: &str = "/rust";
"#,
        );
        assert_eq!(constants.get("BASE").map(String::as_str), Some("/api"));
        assert_eq!(
            constants.get("USERS").map(String::as_str),
            Some("/api/users")
        );
        assert_eq!(
            constants.get("RUST_BASE").map(String::as_str),
            Some("/rust")
        );
        assert!(!constants.contains_key("DYNAMIC"));
        assert_eq!(
            fold_template_constants("${BASE}/users/${id}", &constants),
            "/api/users/${id}"
        );
    }
}
