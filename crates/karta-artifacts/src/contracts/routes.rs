//! HTTP 服务端路由扫描:Rust(Axum/Actix/显式 method-path 分支)、JS/TS
//! (Express/Fastify)、Python(FastAPI/Flask)、Go(Gin)、Java(Spring)。
//!
//! 本文件包含:
//! - [`scan`] —按 [`Language`] 分派;
//! - [`emit`]/[`emit_with_expr`] —端点 + `handled_by` 的统一落点(经
//!   [`Builder::route`] 走段前缀 Trie,重复 pattern 去重);
//! - `scan_rust`/`scan_js`/`scan_python`/`scan_go`/`scan_java` —各语言的保守扫描;
//! - 前缀模型 [`super::prefix`] 的接线(`.nest`/`.use`/`Group`/`include_router`)。
//!
//! 保守边界:
//! - 只有"方法 + 路径"都能静态确认才建 `ApiEndpoint`;
//! - 路由挂在动态前缀(`nest(prefix, …)`、`Group(prefix)`、`include_router(prefix=…)`)下时,
//!   整组路由丢弃,不退回局部路径(错误端点比漏端点更有害);
//! - 同一归一 pattern(`/users/:id` 与 `/users/{userId}`)只登记一次,不会产出第二个端点;
//! - handler 只认同文件唯一同名函数/方法;内联闭包/分发分支落到注册处所属函数或文件;
//! - YAML、OpenAPI、`$ref`、运行时注册表、宏生成的路由一律不看。
//!
//! 精度:路由注册表 + 处理函数是源码静态归一化事实,`handled_by` 标
//! [`karta_model::Provenance::StaticNormalized`];只能靠跨文件同名解析的具名 handler
//! 保持默认的启发式档位,不抬精度。

use karta_index::SourceFile;
use karta_model::Language;

use super::prefix::{Prefix, Prefixes};
use crate::support::builder::{Builder, Handler};
use crate::support::methods::{join_path, standard_method};
use crate::support::text;

/// 扫描一个源码文件里的服务端路由。
pub(crate) fn scan(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    match file.language {
        Language::Rust => scan_rust(file, builder),
        Language::TypeScript | Language::JavaScript => scan_js(file, builder),
        Language::Python => scan_python(file, builder),
        Language::Go => scan_go(file, builder),
        Language::Java => scan_java(file, builder),
        _ => {}
    }
}

/// 产出一个端点与 `handled_by` 边。
fn emit(
    builder: &mut Builder<'_>,
    prefix: &str,
    raw_path: &str,
    method: &str,
    line: u32,
    handler: Handler<'_>,
) {
    emit_marked(builder, prefix, raw_path, method, line, handler, false);
}

/// 同 [`emit`],并透传路由注册处可静态确认的废弃标记。
fn emit_marked(
    builder: &mut Builder<'_>,
    prefix: &str,
    raw_path: &str,
    method: &str,
    line: u32,
    handler: Handler<'_>,
    deprecated: bool,
) {
    let full = join_path(prefix, raw_path);
    let Some((id, first)) = builder.route_with_meta(method, &full, line, None, deprecated) else {
        return;
    };
    if first {
        builder.handled_by(&id, line, handler);
    }
}

/// 同 [`emit`],但 handler 是一个表达式文本(标识符链 → 具名,否则内联)。
fn emit_with_expr(
    builder: &mut Builder<'_>,
    prefix: &str,
    raw_path: &str,
    method: &str,
    line: u32,
    expression: &str,
) {
    emit_with_expr_marked(builder, prefix, raw_path, method, line, expression, false);
}

/// 同 [`emit_with_expr`],并透传路由注册处的废弃标记。
fn emit_with_expr_marked(
    builder: &mut Builder<'_>,
    prefix: &str,
    raw_path: &str,
    method: &str,
    line: u32,
    expression: &str,
    deprecated: bool,
) {
    let full = join_path(prefix, raw_path);
    let Some((id, first)) = builder.route_with_meta(method, &full, line, None, deprecated) else {
        return;
    };
    if !first {
        return;
    }
    match text::ident_chain(expression) {
        Some((qualifier, name)) => builder.handled_by(
            &id,
            line,
            Handler::Named {
                qualifier: &qualifier,
                name: &name,
            },
        ),
        None => builder.handled_by(&id, line, Handler::Inline),
    }
}

/// 取参数区间里的整段路径字面量,并把行号落到字面量所在物理行。
fn path_literal(text_line: &str, base_line: u32, span: (usize, usize)) -> Option<(String, u32)> {
    let value = text::literal_arg(text_line, span)?;
    let line = text::line_of_offset(text_line, base_line, span.0);
    Some((value, line))
}

/// 前缀解析结果;`Unknown` 返回 `None`,调用方丢弃该变量上的路由。
fn prefix_of(prefixes: &Prefixes, var: &str) -> Option<String> {
    prefixes.of(var).value().map(str::to_string)
}

// ---------------------------------------------------------------------------
// Rust
// ---------------------------------------------------------------------------

/// 一条待落地的 Axum 路由。
struct AxumRoute {
    line: u32,
    raw_path: String,
    methods: Vec<(String, String)>,
    var: String,
}

/// Rust:Axum `.route`/`.nest`、Actix 属性、显式 `match (method, path)` 分支。
fn scan_rust(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut prefixes = Prefixes::default();
    let mut routes: Vec<AxumRoute> = Vec::new();
    let mut chain_var: Option<String> = None;
    let mut current_fn: Option<String> = None;
    for (base, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        if let Some(name) = rust_fn_name(&line_text) {
            current_fn = Some(name);
        }
        if let Some((var, target)) = rust_let_call(&line_text) {
            prefixes.set_alias(&var, &target);
        }
        if line_text.contains("Router::new()") {
            chain_var = let_var(&line_text);
        } else if !line_text.trim_start().starts_with('.') && !line_text.trim().is_empty() {
            chain_var = None;
        }
        let line_var = chain_var
            .clone()
            .or_else(|| current_fn.clone())
            .unwrap_or_default();
        for call in text::calls(&line_text) {
            if call.name == "nest" {
                let parent = call
                    .receiver_tail()
                    .map(str::to_string)
                    .unwrap_or_else(|| line_var.clone());
                let Some(args) = text::split_args(&line_text, call.open) else {
                    continue;
                };
                let Some(child_arg) = args.get(1) else {
                    continue;
                };
                let child_text = line_text.get(child_arg.0..child_arg.1).unwrap_or("");
                let Some(child) = text::last_ident_segment(child_text) else {
                    continue;
                };
                let prefix = args
                    .first()
                    .and_then(|span| path_literal(&line_text, base, *span))
                    .map_or(Prefix::Unknown, |(path, _)| Prefix::Static(path));
                // `.nest("/api", routes::public::router())`:子路由是**另一个文件里的函数**,
                // 单文件解不出前缀,记成挂载事实交给 `karta_index::mount`。
                if let Some(target_text) = mount_target_path(child_text) {
                    builder.mount(
                        prefix.value().map(str::to_string),
                        &target_text,
                        current_fn.as_deref(),
                        base,
                    );
                }
                prefixes.add_nest(&parent, &child, prefix);
            } else if call.name == "merge" {
                // `.merge(child::router())`:不加前缀,但前缀要沿 router 树继续往下传。
                let Some(args) = text::split_args(&line_text, call.open) else {
                    continue;
                };
                let Some(child_arg) = args.first() else {
                    continue;
                };
                let child_text = line_text.get(child_arg.0..child_arg.1).unwrap_or("");
                if let Some(target_text) = mount_target_path(child_text) {
                    builder.mount(
                        Some(String::new()),
                        &target_text,
                        current_fn.as_deref(),
                        base,
                    );
                }
            } else if call.name == "route" {
                let Some(args) = text::split_args(&line_text, call.open) else {
                    continue;
                };
                let Some((raw_path, line)) = args
                    .first()
                    .and_then(|span| path_literal(&line_text, base, *span))
                else {
                    continue;
                };
                let Some(handler_arg) = args.get(1) else {
                    continue;
                };
                let handler_text = line_text.get(handler_arg.0..handler_arg.1).unwrap_or("");
                let mut methods = Vec::new();
                for handler_call in text::calls(handler_text) {
                    if handler_call.depth != 0 {
                        continue;
                    }
                    let Some(method) = standard_method(&handler_call.name) else {
                        continue;
                    };
                    let Some(handler_args) = text::split_args(handler_text, handler_call.open)
                    else {
                        continue;
                    };
                    let Some(expr_span) = handler_args.first() else {
                        continue;
                    };
                    let expression = handler_text.get(expr_span.0..expr_span.1).unwrap_or("");
                    methods.push((method.to_string(), expression.to_string()));
                }
                if methods.is_empty() {
                    continue;
                }
                let route_var = call
                    .receiver_tail()
                    .map(str::to_string)
                    .unwrap_or_else(|| line_var.clone());
                routes.push(AxumRoute {
                    line,
                    raw_path,
                    methods,
                    var: route_var,
                });
            }
        }
    }
    for route in routes {
        let Some(prefix) = prefix_of(&prefixes, &route.var) else {
            continue;
        };
        for (method, expression) in &route.methods {
            emit_with_expr(
                builder,
                &prefix,
                &route.raw_path,
                method,
                route.line,
                expression,
            );
        }
    }
    scan_actix(file, builder);
    scan_match_arms(file, builder);
}

/// `.nest("/api", routes::public::router(…))` 的第二参数 → 挂载目标路径文本。
///
/// 只认 `a::b::c` 这种**模块路径**:纯变量名(`let api = …` 后 `.nest("/v1", api)`)由
/// 同文件的 [`Prefixes`] 处理,不需要跨文件事实。
fn mount_target_path(text: &str) -> Option<String> {
    let head = text.split(['(', '<']).next()?.trim();
    let head = head.trim_start_matches(['&', '*', ' ']).trim();
    if !head.contains("::") {
        return None;
    }
    let parts: Vec<&str> = head.split("::").map(str::trim).collect();
    let valid = parts.iter().all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    });
    valid.then(|| parts.join("::"))
}

/// Rust 函数名(`fn name(`);闭包不算。
fn rust_fn_name(text_line: &str) -> Option<String> {
    let mut index = 0usize;
    while let Some(offset) = text_line.get(index..).and_then(|rest| rest.find("fn ")) {
        let at = index.saturating_add(offset);
        let before_ok = text_line
            .get(..at)
            .and_then(|prefix| prefix.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if before_ok && let Some((name, _)) = text::read_ident(text_line, at + 3) {
            return Some(name.to_string());
        }
        index = at.saturating_add(3);
    }
    None
}

/// `let <var> = …` 的变量名(容忍 `mut` 与类型标注)。
fn let_var(text_line: &str) -> Option<String> {
    let at = text_line.find("let ")?;
    let (name, mut end) = text::read_ident(text_line, at + 4)?;
    let mut index = text::skip_trivia(text_line, end);
    if text_line
        .get(index..)
        .is_some_and(|rest| rest.starts_with("mut "))
    {
        index += 4;
    }
    end = index;
    let between = text_line.get(end..)?;
    let equal = between.find('=')?;
    let annotation = between.get(..equal).unwrap_or("");
    if annotation.contains(';') || annotation.contains('(') {
        return None;
    }
    Some(name.to_string())
}

/// `let <var> = <function>(…)` 的变量名与函数名(路由别名)。
fn rust_let_call(text_line: &str) -> Option<(String, String)> {
    let at = text_line.find("let ")?;
    let (var, ident_end) = text::read_ident(text_line, at + 4)?;
    let mut index = text::skip_trivia(text_line, ident_end);
    if text_line
        .get(index..)
        .is_some_and(|rest| rest.starts_with("mut "))
    {
        index += 4;
    }
    let rest = text_line.get(index..)?;
    let equal = rest.find('=')?;
    let annotation = rest.get(..equal).unwrap_or("");
    if annotation.contains(';') || annotation.contains('(') {
        return None;
    }
    let rhs = rest.get(equal + 1..)?.trim_start();
    let (target, target_end) = text::read_ident(rhs, 0)?;
    let after = text::skip_trivia(rhs, target_end);
    (rhs.as_bytes().get(after) == Some(&b'(')).then(|| (var.to_string(), target.to_string()))
}

/// Actix 待绑定处理函数的路由。
struct PendingRoute {
    line: u32,
    raw_path: String,
    methods: Vec<String>,
    deprecated: bool,
}

/// Rust Actix 属性宏:`#[get("/x")]` / `#[route("/x", method = "GET")]`。
///
/// 同一属性块里显式出现 `#[deprecated…]` 时标记该路由注册的端点;不猜其他属性。
fn scan_actix(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut pending: Vec<PendingRoute> = Vec::new();
    let mut pending_deprecated = false;
    let mut idle = 0u32;
    for (line, text_line) in text::lines(file.source) {
        let trimmed = text_line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('*') {
            if !pending.is_empty() {
                idle = idle.saturating_add(1);
                if idle > 8 {
                    pending.clear();
                    pending_deprecated = false;
                }
            }
            continue;
        }
        if trimmed.starts_with("#[") {
            if let Some((raw_path, methods)) = actix_attribute(trimmed) {
                pending.push(PendingRoute {
                    line,
                    raw_path,
                    methods,
                    deprecated: pending_deprecated,
                });
            } else if rust_deprecated_attribute(trimmed) {
                pending_deprecated = true;
            }
            idle = 0;
            continue;
        }
        if pending.is_empty() {
            pending_deprecated = false;
            continue;
        }
        if let Some(name) = rust_fn_name(text_line) {
            for route in pending.drain(..) {
                let deprecated = route.deprecated || pending_deprecated;
                for method in &route.methods {
                    emit_marked(
                        builder,
                        "",
                        &route.raw_path,
                        method,
                        route.line,
                        Handler::Named {
                            qualifier: "",
                            name: &name,
                        },
                        deprecated,
                    );
                }
            }
            pending_deprecated = false;
            idle = 0;
        } else {
            pending.clear();
            pending_deprecated = false;
        }
    }
}

/// 是否是独立成行的 `#[deprecated]` / `#[deprecated(…)]`(排除 `#[allow(deprecated)]`)。
fn rust_deprecated_attribute(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("#[") else {
        return false;
    };
    let Some(rest) = rest.trim_start().strip_prefix("deprecated") else {
        return false;
    };
    rest.chars()
        .next()
        .is_none_or(|ch| matches!(ch, '(' | '=' | ']') || ch.is_whitespace())
}

/// 解析一行 Actix 属性;非 HTTP 方法属性返回 `None`。
fn actix_attribute(trimmed: &str) -> Option<(String, Vec<String>)> {
    let body = trimmed.strip_prefix("#[")?;
    let (name, end) = text::read_ident(body, 0)?;
    let known = matches!(
        name,
        "get" | "post" | "put" | "delete" | "patch" | "head" | "options" | "trace"
    ) || name == "route";
    if !known {
        return None;
    }
    let open = text::skip_trivia(body, end);
    if body.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let args = text::split_args(body, open)?;
    if name == "route" {
        let mut raw_path: Option<String> = None;
        let mut methods: Vec<String> = Vec::new();
        for span in args {
            let arg = body.get(span.0..span.1)?;
            let positional =
                text::read_string_literal(body, span.0).filter(|literal| literal.end == span.1);
            if let Some(literal) = positional {
                if raw_path.is_none() {
                    raw_path = Some(literal.value);
                }
                continue;
            }
            let Some(key_end) = arg.find('=') else {
                continue;
            };
            let key = arg.get(..key_end).unwrap_or("").trim();
            let value = arg.get(key_end + 1..).unwrap_or("").trim();
            if key == "path"
                && let Some(literal) = text::read_string_literal(value, 0)
                && literal.end == value.len()
            {
                raw_path = Some(literal.value);
            } else if key == "method"
                && let Some(literal) = text::read_string_literal(value, 0)
                && literal.end == value.len()
                && let Some(method) = standard_method(&literal.value)
            {
                methods.push(method.to_string());
            }
        }
        let raw_path = raw_path?;
        return (!methods.is_empty()).then_some((raw_path, methods));
    }
    let first = args.first()?;
    let literal = text::read_string_literal(body, first.0)?;
    if literal.end != first.1 {
        return None;
    }
    let method = standard_method(name)?;
    Some((literal.value, vec![method.to_string()]))
}

/// Rust 显式 `("GET", "/api/x") => …` 分发分支。
///
/// `=>` 右侧是单次直接转发调用时(如 `self.source(...)`、`handle(...)`、
/// `handlers::bar(...)`)绑定到该具名处理方;大括号内联块或复杂表达式没有唯一可核实
/// 的转发目标,保守落到分支所在函数(本仓是 `Bridge::api`)。
fn scan_match_arms(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut line_offset = 0usize;
    for (index, raw_line) in file.source.split('\n').enumerate() {
        let text_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        let trimmed = text_line.trim_start();
        let skip =
            trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*');
        if !skip {
            let mut cursor = 0usize;
            while let Some(offset) = text_line.get(cursor..).and_then(|rest| rest.find('(')) {
                let open = cursor.saturating_add(offset);
                if let Some((method, raw_path, rhs_start)) = match_arm(text_line, open) {
                    match direct_forward_handler(file.source, line_offset.saturating_add(rhs_start))
                    {
                        Some((qualifier, name)) => emit(
                            builder,
                            "",
                            &raw_path,
                            &method,
                            line,
                            Handler::Named {
                                qualifier: &qualifier,
                                name: &name,
                            },
                        ),
                        None => emit(builder, "", &raw_path, &method, line, Handler::Inline),
                    };
                }
                cursor = open.saturating_add(1);
            }
        }
        line_offset = line_offset.saturating_add(raw_line.len()).saturating_add(1);
    }
}

/// 识别 `("<METHOD>", "<path>") =>` / `(Method::GET, "<path>") =>`。
///
/// 返回 `(method, raw_path, rhs_start)`,其中 `rhs_start` 是 `=>` 之后、分支体表达式
/// 之前的行内字节偏移(允许分支体从下一物理行开始)。
fn match_arm(text_line: &str, open: usize) -> Option<(String, String, usize)> {
    let close = text::close_paren(text_line, open)?;
    let rest = text_line.get(close + 1..)?;
    let after = text::skip_trivia(rest, 0);
    let rest = rest.get(after..)?;
    let arrow = if rest.starts_with("=>") {
        0
    } else {
        // 允许 `if <guard> =>`:守卫里出现 `;`/`,` 说明不是 match 分支。
        let arrow = rest.find("=>")?;
        let guard = rest.get(..arrow)?;
        if guard.contains(';') || guard.contains(',') {
            return None;
        }
        arrow
    };
    let args = text::split_args(text_line, open)?;
    if args.len() < 2 {
        return None;
    }
    let method_text = text_line.get(args[0].0..args[0].1)?;
    let method = match text::read_string_literal(method_text, 0) {
        Some(literal) if literal.end == method_text.len() => {
            standard_method(&literal.value)?.to_string()
        }
        _ => {
            let (_, name) = text::ident_chain(method_text)?;
            standard_method(&name)?.to_string()
        }
    };
    let raw_path = text::literal_arg(text_line, args[1])?;
    let rhs_start = close
        .saturating_add(1)
        .saturating_add(after)
        .saturating_add(arrow)
        .saturating_add(2);
    Some((method, raw_path, rhs_start))
}

/// 识别匹配分支右侧的**单次直接转发调用**。
///
/// 只接受 `foo(...)`、`self.foo(...)`、`mod::foo(...)` 这类完整调用表达式:
/// - 允许 `=>` 与调用之间换行/注释;
/// - `self.foo(...)` 剥离字面量 `self`,避免把接收者当成跨文件模块限定符;
/// - `=> { ... }` 内联块、带后缀的链式调用、包装构造函数或其它复杂表达式返回 `None`,
///   由调用方保守回退 [`Handler::Inline`],不猜边。
fn direct_forward_handler(source: &str, start: usize) -> Option<(String, String)> {
    let bytes = source.as_bytes();
    let mut cursor = text::skip_trivia(source, start);
    let (first, end) = text::read_ident(source, cursor)?;
    let mut segments = vec![first.to_string()];
    let mut separators: Vec<u8> = Vec::new();
    cursor = end;
    loop {
        let between = text::skip_trivia(source, cursor);
        if source
            .get(between..)
            .is_some_and(|rest| rest.starts_with("::"))
        {
            let next = text::skip_trivia(source, between.saturating_add(2));
            let (segment, end) = text::read_ident(source, next)?;
            segments.push(segment.to_string());
            separators.push(b':');
            cursor = end;
        } else if bytes.get(between) == Some(&b'.') {
            let next = text::skip_trivia(source, between.saturating_add(1));
            let (segment, end) = text::read_ident(source, next)?;
            segments.push(segment.to_string());
            separators.push(b'.');
            cursor = end;
        } else {
            cursor = between;
            break;
        }
    }
    if bytes.get(cursor) != Some(&b'(') {
        return None;
    }
    let name = segments.last()?.clone();
    if name == "_" || name.starts_with(|ch: char| ch.is_uppercase()) {
        return None;
    }
    if separators.len().saturating_add(1) != segments.len() {
        return None;
    }
    let qualifier = if separators.first() == Some(&b'.') {
        // 只认 `self.method(...)`;更深的字段/方法链或其它接收者无法唯一确认目标。
        if segments.first().map(String::as_str) != Some("self") || segments.len() != 2 {
            return None;
        }
        String::new()
    } else if segments.len() == 1 {
        if is_rust_expression_keyword(&name) {
            return None;
        }
        String::new()
    } else {
        if segments[..segments.len() - 1]
            .iter()
            .any(|segment| segment.starts_with(|ch: char| ch.is_uppercase()))
        {
            return None;
        }
        segments[..segments.len() - 1].join("::")
    };
    let close = text::close_paren(source, cursor)?;
    let after = text::skip_trivia(source, close.saturating_add(1));
    // 转发调用必须是该分支的完整表达式;`?`/`.await`/运算符等后续一律视为复杂表达式。
    if !matches!(bytes.get(after), Some(b',') | Some(b'}') | None) {
        return None;
    }
    Some((qualifier, name))
}

fn is_rust_expression_keyword(name: &str) -> bool {
    matches!(
        name,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "try"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "yield"
    )
}

// ---------------------------------------------------------------------------
// JavaScript / TypeScript
// ---------------------------------------------------------------------------

/// 服务端路由接收者的白名单。
///
/// 刻意不含 `api`/`client`:前端封装客户端也常叫 `api`,`api.get("/x")` 更可能是
/// `HttpBridgeClient` 这类封装调用而不是 Express 路由。
const JS_SERVER_RECEIVERS: [&str; 7] = [
    "app", "router", "server", "routes", "fastify", "express", "route",
];

/// 一条待落地的 JS 路由。
struct JsRoute {
    line: u32,
    raw_path: String,
    method: String,
    expression: String,
    var: String,
    deprecated: bool,
}

/// JS/TS:Express/Fastify `app.get("/x", handler)` + `app.use("/api", router)` 前缀。
fn scan_js(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut prefixes = Prefixes::default();
    let mut routes: Vec<JsRoute> = Vec::new();
    for (base, line_text) in text::logical_lines(file.source) {
        for call in text::calls(&line_text) {
            let Some(receiver) = call.receiver_tail().map(str::to_string) else {
                continue;
            };
            if call.name == "use" {
                let Some(args) = text::split_args(&line_text, call.open) else {
                    continue;
                };
                if args.len() < 2 {
                    continue;
                }
                // 多中间件写法 `app.use("/api", auth, router)`:最后一个参数才是被挂载的路由。
                let Some(child_arg) = args.last() else {
                    continue;
                };
                let Some(child) =
                    text::last_ident_segment(line_text.get(child_arg.0..child_arg.1).unwrap_or(""))
                else {
                    continue;
                };
                let prefix = path_literal(&line_text, base, args[0])
                    .map_or(Prefix::Unknown, |(path, _)| Prefix::Static(path));
                prefixes.add_nest(&receiver, &child, prefix);
                continue;
            }
            if !JS_SERVER_RECEIVERS.contains(&receiver.as_str()) {
                continue;
            }
            let Some(method) = standard_method(&call.name) else {
                continue;
            };
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            if args.len() < 2 {
                continue;
            }
            let Some((raw_path, line)) = path_literal(&line_text, base, args[0]) else {
                continue;
            };
            let Some(handler_arg) = args.last() else {
                continue;
            };
            let expression = line_text
                .get(handler_arg.0..handler_arg.1)
                .unwrap_or("")
                .to_string();
            let deprecated = js_route_deprecated(&line_text, &args);
            routes.push(JsRoute {
                line,
                raw_path,
                method: method.to_string(),
                expression,
                var: receiver,
                deprecated,
            });
        }
    }
    for route in routes {
        let Some(prefix) = prefix_of(&prefixes, &route.var) else {
            continue;
        };
        emit_with_expr_marked(
            builder,
            &prefix,
            &route.raw_path,
            &route.method,
            route.line,
            &route.expression,
            route.deprecated,
        );
    }
}

/// JS/TS 路由注册参数里是否显式写了 `deprecated: true`(Fastify schema 或路由选项)。
///
/// 只检查路径与 handler 之间的选项参数,不扫描 handler 函数体;字符串里的文本不算。
fn js_route_deprecated(line_text: &str, args: &[(usize, usize)]) -> bool {
    if args.len() < 3 {
        return false;
    }
    let last = args.len().saturating_sub(1);
    args[1..last].iter().any(|span| {
        line_text
            .get(span.0..span.1)
            .is_some_and(|options| has_true_property(options, "deprecated"))
    })
}

/// 文本里是否出现顶层/嵌套属性 `deprecated: true`(键可带引号,值为裸 `true`)。
fn has_true_property(text: &str, key: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if matches!(byte, b'"' | b'\'' | b'`') {
            let Some(literal) = text::read_string_literal(text, index) else {
                index += 1;
                continue;
            };
            if literal.value == key && property_value_is_true(text, literal.end) {
                return true;
            }
            index = literal.end;
            continue;
        }
        if byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') {
            let (ident, end) = text::read_ident(text, index).unwrap_or(("", index + 1));
            if ident == key && property_value_is_true(text, end) {
                return true;
            }
            index = end;
            continue;
        }
        index += 1;
    }
    false
}

/// `from` 处跳过空白后是否为 `: true`(且 `true` 是完整单词)。
fn property_value_is_true(text: &str, from: usize) -> bool {
    let mut index = text::skip_trivia(text, from);
    if text.as_bytes().get(index) != Some(&b':') {
        return false;
    }
    index = text::skip_trivia(text, index + 1);
    let Some(rest) = text.get(index..).and_then(|rest| rest.strip_prefix("true")) else {
        return false;
    };
    rest.chars()
        .next()
        .is_none_or(|ch| !(ch.is_alphanumeric() || matches!(ch, '_' | '$')))
}

// ---------------------------------------------------------------------------
// Python
// ---------------------------------------------------------------------------

/// 一条待绑定 `def` 的 Python 路由。
struct PendingPython {
    line: u32,
    raw_path: String,
    methods: Vec<String>,
    receiver: String,
    deprecated: bool,
}

/// Python:FastAPI/Flask 装饰器 + `APIRouter(prefix=)`/`include_router(prefix=)` 前缀。
fn scan_python(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut prefixes = Prefixes::default();
    let mut pending: Vec<PendingPython> = Vec::new();
    let mut pending_deprecated = false;
    let mut idle = 0u32;
    for (base, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        for call in text::calls(&line_text) {
            if call.name == "include_router" {
                let Some(parent) = call.receiver_tail().map(str::to_string) else {
                    continue;
                };
                let Some(args) = text::split_args(&line_text, call.open) else {
                    continue;
                };
                let Some(child) = args
                    .first()
                    .and_then(|span| text::last_ident_segment(line_text.get(span.0..span.1)?))
                else {
                    continue;
                };
                let prefix = python_keyword_prefix(&line_text, call.open)
                    .unwrap_or(Prefix::Static(String::new()));
                prefixes.add_nest(&parent, &child, prefix);
            }
        }
        if let Some((var, prefix)) = python_router_var(&line_text) {
            prefixes.set_direct(&var, prefix);
        }
        if trimmed.starts_with('@') {
            if let Some(mut route) = python_decorator(&line_text, base) {
                route.deprecated |= pending_deprecated;
                pending.push(route);
            } else if python_deprecation_decorator(trimmed) {
                pending_deprecated = true;
            }
            idle = 0;
            continue;
        }
        if trimmed.is_empty() {
            if !pending.is_empty() {
                idle = idle.saturating_add(1);
                if idle > 8 {
                    pending.clear();
                    pending_deprecated = false;
                }
            }
            continue;
        }
        if let Some(name) = python_def_name(trimmed) {
            for route in pending.drain(..) {
                let Some(prefix) = prefix_of(&prefixes, &route.receiver) else {
                    continue;
                };
                let deprecated = route.deprecated || pending_deprecated;
                for method in &route.methods {
                    emit_marked(
                        builder,
                        &prefix,
                        &route.raw_path,
                        method,
                        route.line,
                        Handler::Named {
                            qualifier: "",
                            name: &name,
                        },
                        deprecated,
                    );
                }
            }
            pending_deprecated = false;
            idle = 0;
            continue;
        }
        pending.clear();
        pending_deprecated = false;
        idle = 0;
    }
}

/// 装饰器是否显式废弃:`@deprecated` / `@warnings.deprecated` / `@typing_extensions.deprecated`。
fn python_deprecation_decorator(trimmed: &str) -> bool {
    let Some(body) = trimmed.strip_prefix('@') else {
        return false;
    };
    let end = body
        .find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '.')))
        .unwrap_or(body.len());
    matches!(
        body.get(..end),
        Some("deprecated" | "warnings.deprecated" | "typing_extensions.deprecated")
    )
}

/// `def name(` / `async def name(`。
fn python_def_name(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("async ").unwrap_or(trimmed);
    let rest = rest.strip_prefix("def ")?;
    text::read_ident(rest, 0).map(|(name, _)| name.to_string())
}

/// `router = APIRouter(prefix="/api")` / `bp = Blueprint(..., url_prefix="/api")`。
fn python_router_var(line_text: &str) -> Option<(String, Prefix)> {
    let call_at = line_text
        .find("APIRouter(")
        .or_else(|| line_text.find("Blueprint("))?;
    let equal = line_text.get(..call_at)?.rfind('=')?;
    let head = line_text.get(..equal)?.trim_end();
    let name_start = head
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_')
        .last()
        .map(|(index, _)| index)?;
    let var = head.get(name_start..)?;
    if var.is_empty() {
        return None;
    }
    for keyword in ["url_prefix", "prefix"] {
        if let Some(prefix) = python_keyword_prefix_for(line_text, call_at, keyword) {
            return Some((var.to_string(), prefix));
        }
    }
    Some((var.to_string(), Prefix::Static(String::new())))
}

/// 装饰器:`@app.get("/x")` / `@router.post(...)` / `@app.api_route(..., methods=[...])`。
fn python_decorator(line_text: &str, base: u32) -> Option<PendingPython> {
    let trimmed = line_text.trim_start();
    let offset = line_text.len().saturating_sub(trimmed.len());
    let body = trimmed.strip_prefix('@')?;
    let (first, mut end) = text::read_ident(body, 0)?;
    let mut segments: Vec<String> = vec![first.to_string()];
    while body.as_bytes().get(end) == Some(&b'.') {
        let (segment, next) = text::read_ident(body, end + 1)?;
        segments.push(segment.to_string());
        end = next;
    }
    if segments.len() < 2 {
        return None;
    }
    let method_name = segments.pop()?;
    let receiver = segments.join(".");
    let open = text::skip_trivia(body, end);
    if body.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let close = text::close_paren(body, open)?;
    let args = text::split_args(body, open)?;
    let path_span = args.first()?;
    let literal = text::read_string_literal(body, path_span.0)?;
    if literal.end != path_span.1 {
        return None;
    }
    let line = text::line_of_offset(
        line_text,
        base,
        offset.saturating_add(1).saturating_add(literal.start),
    );
    let mut methods: Vec<String> = Vec::new();
    if let Some(method) = standard_method(&method_name) {
        methods.push(method.to_string());
    } else if method_name == "route" {
        match python_methods(body, open, close) {
            Some(list) if !list.is_empty() => methods.extend(list),
            Some(_) => return None,
            None => methods.push("GET".to_string()),
        }
    } else if method_name == "api_route" {
        methods.extend(python_methods(body, open, close)?);
    } else {
        return None;
    }
    if methods.is_empty() {
        return None;
    }
    Some(PendingPython {
        line,
        raw_path: literal.value,
        methods,
        receiver,
        deprecated: python_route_deprecated(body, open),
    })
}

/// 路由装饰器参数里是否显式写了 `deprecated=True`(FastAPI 静态开关)。
fn python_route_deprecated(body: &str, open: usize) -> bool {
    let Some(args) = text::split_args(body, open) else {
        return false;
    };
    args.iter().any(|span| {
        let Some(arg) = body.get(span.0..span.1) else {
            return false;
        };
        let Some((key, value)) = arg.split_once('=') else {
            return false;
        };
        key.trim() == "deprecated" && value.trim() == "True"
    })
}

/// 装饰器 `methods=[...]` 列表。
fn python_methods(body: &str, open: usize, close: usize) -> Option<Vec<String>> {
    let inner = body.get(open + 1..close)?;
    let at = inner.find("methods")?;
    let rest = inner.get(at + "methods".len()..)?;
    let equal = rest.find('=')?;
    let rest = rest.get(equal + 1..)?;
    let start = rest.find('[')?;
    let end = rest.get(start..)?.find(']')? + start;
    let list = text::string_literals(rest.get(start..end)?);
    let methods: Vec<String> = list
        .iter()
        .filter_map(|method| standard_method(method).map(str::to_string))
        .collect();
    (!methods.is_empty()).then_some(methods)
}

/// 从调用参数里取 `prefix=…`:关键字不存在返回 `None`,存在但不是字面量返回 `Unknown`。
fn python_keyword_prefix(body: &str, from: usize) -> Option<Prefix> {
    python_keyword_prefix_for(body, from, "prefix")
}

/// 取指定关键字前缀;关键字不存在返回 `None`。
fn python_keyword_prefix_for(body: &str, from: usize, keyword: &str) -> Option<Prefix> {
    let rest = body.get(from..)?;
    let mut cursor = 0usize;
    while let Some(offset) = rest.get(cursor..).and_then(|text| text.find(keyword)) {
        let at = cursor.saturating_add(offset);
        let boundary = rest
            .get(..at)
            .and_then(|head| head.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || matches!(ch, '_' | '$')));
        if !boundary {
            cursor = at.saturating_add(keyword.len());
            continue;
        }
        let Some(after) = rest.get(at + keyword.len()..) else {
            return Some(Prefix::Unknown);
        };
        let Some(equal) = after.find('=') else {
            return Some(Prefix::Unknown);
        };
        let value = after.get(equal + 1..)?.trim_start();
        return Some(match text::read_string_literal(value, 0) {
            Some(literal) => Prefix::Static(literal.value),
            None => Prefix::Unknown,
        });
    }
    None
}

// ---------------------------------------------------------------------------
// Go (Gin)
// ---------------------------------------------------------------------------

/// 一条待落地的 Go 路由。
struct GoRoute {
    line: u32,
    raw_path: String,
    method: String,
    expression: String,
    var: String,
}

/// Go:Gin `r.GET("/x", handler)` / `r.Handle("GET", "/x", handler)` + `Group(prefix)`。
fn scan_go(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut prefixes = Prefixes::default();
    let mut routes: Vec<GoRoute> = Vec::new();
    for (base, line_text) in text::logical_lines(file.source) {
        for call in text::calls(&line_text) {
            let Some(receiver) = call.receiver_tail().map(str::to_string) else {
                continue;
            };
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            if call.name == "Group" {
                let Some(var) = go_assigned_var(&line_text, call.open) else {
                    continue;
                };
                let prefix = args
                    .first()
                    .and_then(|span| path_literal(&line_text, base, *span))
                    .map_or(super::prefix::Prefix::Unknown, |(path, _)| {
                        super::prefix::Prefix::Static(path)
                    });
                prefixes.add_nest(&receiver, &var, prefix);
                continue;
            }
            if call.name == "Handle" {
                let Some(method) = args
                    .first()
                    .and_then(|span| text::literal_arg(&line_text, *span))
                    .and_then(|method| standard_method(&method).map(str::to_string))
                else {
                    continue;
                };
                let Some((raw_path, line)) = args
                    .get(1)
                    .and_then(|span| path_literal(&line_text, base, *span))
                else {
                    continue;
                };
                let Some(handler_arg) = args.last() else {
                    continue;
                };
                let expression = line_text
                    .get(handler_arg.0..handler_arg.1)
                    .unwrap_or("")
                    .to_string();
                routes.push(GoRoute {
                    line,
                    raw_path,
                    method,
                    expression,
                    var: receiver,
                });
                continue;
            }
            let Some(method) = standard_method(&call.name) else {
                continue;
            };
            if args.len() < 2 {
                continue;
            }
            let Some((raw_path, line)) = path_literal(&line_text, base, args[0]) else {
                continue;
            };
            let Some(handler_arg) = args.last() else {
                continue;
            };
            let expression = line_text
                .get(handler_arg.0..handler_arg.1)
                .unwrap_or("")
                .to_string();
            routes.push(GoRoute {
                line,
                raw_path,
                method: method.to_string(),
                expression,
                var: receiver,
            });
        }
    }
    for route in routes {
        let Some(prefix) = prefix_of(&prefixes, &route.var) else {
            continue;
        };
        emit_with_expr(
            builder,
            &prefix,
            &route.raw_path,
            &route.method,
            route.line,
            &route.expression,
        );
    }
}

/// `v1 := r.Group(...)` / `v1 = r.Group(...)` 里的接收变量名。
fn go_assigned_var(line_text: &str, call_open: usize) -> Option<String> {
    let head = line_text.get(..call_open)?;
    let equal = head.rfind(":=").or_else(|| head.rfind('='))?;
    let before = head.get(..equal)?.trim_end();
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_')
        .last()
        .map(|(index, _)| index)?;
    let var = before.get(start..)?;
    (!var.is_empty()).then(|| var.to_string())
}

// ---------------------------------------------------------------------------
// Java (Spring)
// ---------------------------------------------------------------------------

/// 一条 pending 的 Spring 映射注解。
struct JavaMapping {
    /// 注解所在行(端点与 `handled_by` 都以它为 `file:line`)。
    line: u32,
    raw_path: Option<String>,
    methods: Vec<String>,
    /// 是否显式写了 `method = …`;没有则可能是类级 `@RequestMapping`。
    explicit_methods: bool,
    /// 解析该映射时同一注解块里已出现 `@Deprecated`。
    deprecated: bool,
}

/// Java:Spring `@GetMapping`/`@RequestMapping`(类级前缀 + 方法级路径)。
///
/// 方法(或类)上的显式 `@Deprecated` 注解透传给路由注册的端点;不猜注释或其他注解。
fn scan_java(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let mut class_prefix = Prefix::Static(String::new());
    let mut class_deprecated = false;
    let mut pending_deprecated = false;
    let mut pending: Vec<JavaMapping> = Vec::new();
    let mut idle = 0u32;
    for (line, text_line) in text::lines(file.source) {
        let trimmed = text_line.trim_start();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('*')
            || trimmed.starts_with("/*")
        {
            if !pending.is_empty() {
                idle = idle.saturating_add(1);
                if idle > 6 {
                    pending.clear();
                    pending_deprecated = false;
                }
            }
            continue;
        }
        if trimmed.starts_with('@') {
            if java_deprecated_annotation(trimmed) {
                pending_deprecated = true;
            }
            if let Some(mut mapping) = java_mapping(trimmed, line) {
                mapping.deprecated = pending_deprecated;
                pending.push(mapping);
            }
            idle = 0;
            continue;
        }
        if is_java_class_line(trimmed) {
            class_deprecated = pending_deprecated;
            if let Some(class_level) = pending
                .iter()
                .position(|mapping| !mapping.explicit_methods && mapping.methods.is_empty())
            {
                let mapping = pending.remove(class_level);
                class_prefix = match mapping.raw_path {
                    Some(path) => Prefix::Static(path),
                    None => Prefix::Unknown,
                };
            } else {
                class_prefix = Prefix::Static(String::new());
            }
            pending.clear();
            pending_deprecated = false;
            idle = 0;
            continue;
        }
        if let Some(name) = java_method_name(trimmed) {
            let Some(prefix) = class_prefix.value().map(str::to_string) else {
                pending.clear();
                pending_deprecated = false;
                continue;
            };
            for mapping in pending.drain(..) {
                let Some(raw_path) = mapping.raw_path.as_deref() else {
                    continue;
                };
                let deprecated = mapping.deprecated || pending_deprecated || class_deprecated;
                for method in &mapping.methods {
                    emit_marked(
                        builder,
                        &prefix,
                        raw_path,
                        method,
                        mapping.line,
                        Handler::Named {
                            qualifier: "",
                            name: &name,
                        },
                        deprecated,
                    );
                }
            }
            pending_deprecated = false;
            idle = 0;
            continue;
        }
        pending.clear();
        pending_deprecated = false;
        idle = 0;
    }
}

/// 注解行是否是 `@Deprecated`(含 `@java.lang.Deprecated` 等限定名)。
fn java_deprecated_annotation(trimmed: &str) -> bool {
    let Some(body) = trimmed.strip_prefix('@') else {
        return false;
    };
    let end = body
        .find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '.' | '$')))
        .unwrap_or(body.len());
    body.get(..end).and_then(|path| path.rsplit('.').next()) == Some("Deprecated")
}

/// 解析一行 Spring 映射注解;其他注解返回 `None`。
fn java_mapping(trimmed: &str, line: u32) -> Option<JavaMapping> {
    let body = trimmed.strip_prefix('@')?;
    let (name, end) = text::read_ident(body, 0)?;
    let implicit = match name {
        "GetMapping" => Some("GET"),
        "PostMapping" => Some("POST"),
        "PutMapping" => Some("PUT"),
        "DeleteMapping" => Some("DELETE"),
        "PatchMapping" => Some("PATCH"),
        "RequestMapping" => None,
        _ => return None,
    };
    let open = text::skip_trivia(body, end);
    if body.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let close = text::close_paren(body, open)?;
    let inner = body.get(open + 1..close)?;
    let raw_path = java_annotation_path(inner);
    let (methods, explicit_methods) = match implicit {
        Some(method) => (vec![method.to_string()], true),
        None => java_request_methods(inner),
    };
    Some(JavaMapping {
        line,
        raw_path,
        methods,
        explicit_methods,
        deprecated: false,
    })
}

/// 注解里的路径:首个位置参数,或 `value =` / `path =` 的整段字面量。
///
/// 数组形式 `value = {"/a", "/b"}` 不在 2A 覆盖内:读不全就不产出,绝不挑一个。
fn java_annotation_path(inner: &str) -> Option<String> {
    let mut segments: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut index = 0usize;
    let bytes = inner.as_bytes();
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => {
                let literal = text::read_string_literal(inner, index)?;
                index = literal.end;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                index += 1;
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b',' if depth == 0 => {
                segments.push((start, index));
                start = index + 1;
                index += 1;
            }
            _ => index += 1,
        }
    }
    segments.push((start, inner.len()));
    for (start, end) in segments {
        let segment = inner.get(start..end)?.trim();
        if segment.is_empty() {
            continue;
        }
        if let Some(equal) = segment.find('=') {
            let key = segment.get(..equal).unwrap_or("").trim();
            let value = segment.get(equal + 1..).unwrap_or("").trim();
            if matches!(key, "value" | "path") {
                let literal = text::read_string_literal(value, 0)?;
                if literal.end == value.len() {
                    return Some(literal.value);
                }
            }
        } else {
            let literal = text::read_string_literal(segment, 0)?;
            if literal.end == segment.len() {
                return Some(literal.value);
            }
        }
    }
    None
}

/// `@RequestMapping(method = …)` 的方法集合与"是否显式写了 `method`"。
fn java_request_methods(inner: &str) -> (Vec<String>, bool) {
    let Some(value) = java_method_value(inner) else {
        return (Vec::new(), false);
    };
    let mut methods: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    while let Some(offset) = value
        .get(cursor..)
        .and_then(|text| text.find("RequestMethod."))
    {
        let at = cursor
            .saturating_add(offset)
            .saturating_add("RequestMethod.".len());
        let Some((name, next)) = text::read_ident(value, at) else {
            break;
        };
        if let Some(method) = standard_method(name)
            && !methods.iter().any(|existing| existing == method)
        {
            methods.push(method.to_string());
        }
        cursor = next;
    }
    for literal in text::string_literals(value) {
        if let Some(method) = standard_method(&literal)
            && !methods.iter().any(|existing| existing == method)
        {
            methods.push(method.to_string());
        }
    }
    (methods, true)
}

/// 注解里 `method = …` 的值部分;键必须是独立单词(排除 `methods` 之类)。
fn java_method_value(inner: &str) -> Option<&str> {
    let mut cursor = 0usize;
    while let Some(offset) = inner.get(cursor..).and_then(|text| text.find("method")) {
        let at = cursor.saturating_add(offset);
        let boundary = inner
            .get(..at)
            .and_then(|head| head.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || matches!(ch, '_' | '$')));
        let mut index = text::skip_trivia(inner, at + "method".len());
        if boundary && inner.as_bytes().get(index) == Some(&b'=') {
            index = text::skip_trivia(inner, index + 1);
            return inner.get(index..);
        }
        cursor = at.saturating_add("method".len());
    }
    None
}

/// 是否类/接口声明行(`public class Foo {`)。
fn is_java_class_line(trimmed: &str) -> bool {
    if !trimmed.contains('{') {
        return false;
    }
    trimmed
        .split(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '$')))
        .any(|token| matches!(token, "class" | "interface"))
}

/// Java 方法声明里的方法名;控制语句/字段/调用返回 `None`。
fn java_method_name(trimmed: &str) -> Option<String> {
    let open = trimmed.find('(')?;
    let head = trimmed.get(..open)?.trim_end();
    if head.contains('=') || head.contains(';') {
        return None;
    }
    if trimmed.contains(';') && !trimmed.contains('{') {
        return None;
    }
    let name_start = head
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$'))
        .last()
        .map(|(index, _)| index)?;
    let name = head.get(name_start..)?;
    if name.is_empty() {
        return None;
    }
    const KEYWORDS: [&str; 12] = [
        "if",
        "for",
        "while",
        "switch",
        "catch",
        "synchronized",
        "return",
        "new",
        "throw",
        "else",
        "do",
        "try",
    ];
    if KEYWORDS.contains(&name) {
        return None;
    }
    Some(name.to_string())
}
