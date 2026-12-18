//! TS/JS 前端请求管道:axios 实例拦截器与 `fetch` 状态提示。
//!
//! 本文件包含:
//! - [`scan`] —扫描 `axios.create(...)` 实例、`*.interceptors.request|response.use(...)`
//!   与封装 `fetch` 的响应分支;
//! - [`Pending`]/[`Kind`]/[`Which`] —待排序的拦截器登记(按实例与请求/响应分组);
//! - [`emit_interceptors`] —请求拦截器 **LIFO**、响应拦截器 **FIFO** 的稳定编号;
//! - [`emit_fetch_guards`] —`!res.ok` / `res.status === 401|404` 等响应分支;
//! - [`status_in_text`] —`.status === 401` 之类的状态提示归一。
//!
//! 语义依据 Axios 的真实执行顺序:
//! - 请求拦截器按注册逆序执行(后注册先执行),响应拦截器按注册正序执行;
//! - 请求成功回调(`onFulfilled`)负责注入 Auth Header → `PreGuard`;
//!   请求失败回调(`onRejected`)在请求发出前失败 → `PreTransform`;
//! - 响应成功/失败回调统一转译响应与错误(401 刷新 Token 等)→ `PostTransform`;
//! - `fetch` 封装没有拦截器概念,`!res.ok`/`res.status === N` 只作为响应阶段状态提示;
//! - 只认**真正的全局 fetch 调用**(排除 `refetch()`/`store.fetch()`/注释),
//!   `rejected_status` 只收 4xx/5xx,`use(undefined, onErr)` 不是拦截器;
//! - 测试文件(`*.test.*`/`*.spec.*`/`__tests__`)不采集。

use std::collections::BTreeMap;

use karta_index::{FileFragment, SourceFile};
use karta_model::{ClientInterceptorFact, FlowFileFacts, PipelineSlot};

use super::common::{
    CodeStyle, code_only, is_rejected_status, is_test_path, owner_node, status_from_number,
};
use crate::support::text;

/// 拦截器所在链。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Request,
    Response,
}

/// 成功/失败回调。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Which {
    Fulfilled,
    Rejected,
}

/// 待排序的拦截器登记。
#[derive(Debug, Clone)]
struct Pending {
    client: String,
    kind: Kind,
    which: Which,
    /// 同一次 `use(...)` 登记的成功/失败回调共享同一个登记序号。
    registration: usize,
    label: String,
    line: u32,
    rejected_status: Option<u16>,
    owner: Option<String>,
}

/// 扫描一个 TS/JS 文件的前端请求管道事实。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment, facts: &mut FlowFileFacts) {
    // 测试文件里的 fetch 封装与拦截器不是生产请求管道。
    if is_test_path(file.path) {
        return;
    }
    let mut pending: Vec<Pending> = Vec::new();
    let mut registrations: BTreeMap<(String, Kind), usize> = BTreeMap::new();
    for (base, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        for call in text::calls(&line_text) {
            if call.name != "use" {
                continue;
            }
            let Some(receiver) = call.receiver.as_deref() else {
                continue;
            };
            let Some((client, kind)) = interceptor_target(receiver) else {
                continue;
            };
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            let owner = owner_node(existing, file.path, base).map(|node| node.id.clone());
            let registration = registrations
                .get(&(client.clone(), kind))
                .copied()
                .unwrap_or(0);
            registrations.insert((client.clone(), kind), registration.saturating_add(1));
            for (which, span) in [
                (Which::Fulfilled, args.first().copied()),
                (Which::Rejected, args.get(1).copied()),
            ] {
                let Some(span) = span else {
                    continue;
                };
                let expression = line_text.get(span.0..span.1).unwrap_or("").trim();
                // `use(undefined, onRejected)` / `use(null, onRejected)` 没有这一侧回调。
                if expression.is_empty() || is_empty_handler(expression) {
                    continue;
                }
                pending.push(Pending {
                    client: client.clone(),
                    kind,
                    which,
                    registration,
                    label: handler_label(expression),
                    line: text::line_of_offset(&line_text, base, span.0),
                    rejected_status: status_in_text(expression),
                    owner: owner.clone(),
                });
            }
        }
    }
    emit_interceptors(file, facts, pending);
    emit_fetch_guards(file, existing, facts);
}

/// `use` 里占位用的"没有回调"字面量。
fn is_empty_handler(expression: &str) -> bool {
    matches!(
        expression.trim().trim_end_matches(';').trim(),
        "undefined" | "null" | "void 0"
    )
}

/// `api.interceptors.request` → (`api`, Request)。
fn interceptor_target(receiver: &str) -> Option<(String, Kind)> {
    let at = receiver.find(".interceptors")?;
    let client = receiver.get(..at)?.trim();
    if client.is_empty() {
        return None;
    }
    let tail = receiver.get(at + ".interceptors".len()..)?.trim();
    let kind = if tail.starts_with(".request") {
        Kind::Request
    } else if tail.starts_with(".response") {
        Kind::Response
    } else {
        return None;
    };
    Some((client.to_string(), kind))
}

/// 拦截器表达式的可读标签。
fn handler_label(expression: &str) -> String {
    let trimmed = expression.trim();
    if trimmed.starts_with("async") || trimmed.contains("=>") || trimmed.starts_with("function") {
        return "anonymous".to_string();
    }
    text::last_ident_segment(trimmed).unwrap_or_else(|| "anonymous".to_string())
}

/// 请求拦截器 LIFO、响应拦截器 FIFO;同一次 `use(...)` 的成功/失败回调共享序号。
fn emit_interceptors(file: &SourceFile<'_>, facts: &mut FlowFileFacts, pending: Vec<Pending>) {
    let mut totals: BTreeMap<(String, Kind), usize> = BTreeMap::new();
    for entry in &pending {
        let total = totals
            .entry((entry.client.clone(), entry.kind))
            .or_insert(0);
        *total = (*total).max(entry.registration.saturating_add(1));
    }
    for entry in pending {
        let total = totals
            .get(&(entry.client.clone(), entry.kind))
            .copied()
            .unwrap_or(1);
        let order = match entry.kind {
            // 请求拦截器后注册先执行。
            Kind::Request => total.saturating_sub(entry.registration).max(1),
            Kind::Response => entry.registration.saturating_add(1),
        };
        let slot = match (entry.kind, entry.which) {
            (Kind::Request, Which::Fulfilled) => PipelineSlot::PreGuard,
            (Kind::Request, Which::Rejected) => PipelineSlot::PreTransform,
            (Kind::Response, _) => PipelineSlot::PostTransform,
        };
        facts.frontend_clients.push(ClientInterceptorFact {
            client: entry.client,
            owner_fn: entry.owner,
            endpoint_id: None,
            slot,
            interceptor: entry.label,
            rejected_status: entry.rejected_status,
            file: file.path.to_string(),
            line: entry.line,
            order: i32::try_from(order).unwrap_or(i32::MAX),
        });
    }
}

/// `fetch` 封装里的响应状态分支。
fn emit_fetch_guards(file: &SourceFile<'_>, existing: &FileFragment, facts: &mut FlowFileFacts) {
    for node in &existing.nodes {
        if node.file != file.path
            || !matches!(
                node.kind,
                karta_model::NodeKind::Function | karta_model::NodeKind::Method
            )
        {
            continue;
        }
        let end = node.end_line.max(node.line);
        let body: Vec<(u32, &str)> = text::lines(file.source)
            .filter(|(line, _)| *line >= node.line && *line <= end)
            .collect();
        if !uses_global_fetch(&body) {
            continue;
        }
        let mut order = 0i32;
        for (line, line_text) in &body {
            // 注释与字符串里的 `fetch(`/`res.ok` 不参与判断。
            let code = code_only(line_text, CodeStyle::Slash);
            let guard = if code.contains(".status") {
                status_in_text(&code)
            } else {
                None
            };
            let ok_guard = ok_guard(&code);
            if guard.is_none() && !ok_guard {
                continue;
            }
            order = order.saturating_add(1);
            facts.frontend_clients.push(ClientInterceptorFact {
                client: "fetch".to_string(),
                owner_fn: Some(node.id.clone()),
                endpoint_id: None,
                slot: PipelineSlot::PostTransform,
                interceptor: if ok_guard {
                    "res.ok guard".to_string()
                } else {
                    "res.status guard".to_string()
                },
                rejected_status: guard,
                file: file.path.to_string(),
                line: *line,
                order,
            });
        }
    }
}

/// 函数体里是否有真正的全局 `fetch(...)` 调用(`refetch()`/`store.fetch()` 不算)。
fn uses_global_fetch(body: &[(u32, &str)]) -> bool {
    body.iter().any(|(_, line_text)| {
        let code = code_only(line_text, CodeStyle::Slash);
        text::calls(&code).into_iter().any(|call| {
            call.name == "fetch"
                && matches!(
                    call.receiver.as_deref(),
                    None | Some("window") | Some("globalThis") | Some("self")
                )
        })
    })
}

/// `!res.ok` / `!(response.ok)` 这类"取反 ok"守卫。
///
/// 只看 `.ok` 前面紧邻的接收者是取反:`a !== b && res.ok` 不是守卫。
fn ok_guard(code: &str) -> bool {
    let mut index = 0usize;
    while let Some(offset) = code.get(index..).and_then(|rest| rest.find(".ok")) {
        let at = index.saturating_add(offset);
        let boundary = code
            .get(at.saturating_add(".ok".len())..)
            .and_then(|tail| tail.chars().next())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if boundary && negated_before(code, at) {
            return true;
        }
        index = at.saturating_add(".ok".len());
    }
    false
}

/// `.ok` 前面的接收者是否被 `!` 取反(容忍 `!(res.ok)`、`!res?.ok`)。
fn negated_before(code: &str, at: usize) -> bool {
    let mut rest = code.get(..at).unwrap_or("").trim_end();
    loop {
        let trimmed = rest.trim_end();
        let Some((index, ch)) = trimmed.char_indices().next_back() else {
            return false;
        };
        if ch == '!' {
            // `res!.ok` 的 `!` 是 TS 非空断言,不是取反。
            let before = trimmed
                .get(..index)
                .and_then(|head| head.trim_end().chars().next_back());
            return !before
                .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | ')' | ']'));
        }
        if ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.' | '?' | ')' | ']' | '(') {
            rest = trimmed.get(..index).unwrap_or("");
            continue;
        }
        return false;
    }
}

/// `.status === 401` / `.status == 404` / `.status >= 400` 的失败状态提示。
///
/// 只收 4xx/5xx:`status === 200` 是成功判断,不是 `rejected_status`。
fn status_in_text(text_block: &str) -> Option<u16> {
    let code = code_only(text_block, CodeStyle::Slash);
    let mut index = 0usize;
    while let Some(offset) = code.get(index..).and_then(|rest| rest.find(".status")) {
        let at = index.saturating_add(offset).saturating_add(".status".len());
        let rest = code.get(at..).unwrap_or("").trim_start();
        for operator in ["===", "==", ">=", ">"] {
            if let Some(after) = rest.strip_prefix(operator) {
                let after = after.trim_start();
                let token: String = after.chars().take_while(char::is_ascii_digit).collect();
                if let Some(status) = status_from_number(&token)
                    && is_rejected_status(status)
                {
                    return Some(status);
                }
            }
        }
        index = at;
    }
    None
}
