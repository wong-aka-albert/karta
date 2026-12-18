//! Python FastAPI 请求管道静态还原。
//!
//! 本文件包含:
//! - [`scan`] —扫描 `add_middleware`/`@app.middleware`、`FastAPI`/`APIRouter` 依赖、
//!   路由装饰器 `dependencies=`、参数 `Depends(...)` 与 `@app.exception_handler`;
//! - [`RouteDecl`]/[`RouterDecl`]/[`MiddlewareDecl`] —单文件路由、依赖与 ASGI 中间件声明;
//! - [`ParamDep`] —参数级依赖及其 `scope`;
//! - [`emit_dependencies`] —应用/路由/参数依赖的作用域传播与请求内去重;
//! - [`emit_dependency`] —单条依赖的入栈绑定与 `HTTPException` 中止状态(清理阶段不带中止);
//! - [`emit_middlewares`] —ASGI **逆序 LIFO** 栈(后添加在最外层);
//! - [`emit_validation`] —Pydantic 校验守卫(`PreTransform`,失败短路 `422`);
//! - [`emit_exception_handlers`]/[`emit_http_exceptions`] —异常到状态码的映射;
//! - [`depends_entries`]/[`python_def`]/[`status_from_keyword`] —静态解析辅助;
//! - [`is_fastapi_source`] —框架证据门禁(没有 FastAPI/Starlette 痕迹的文件不采集)。
//!
//! 语义依据 FastAPI 的真实执行顺序:
//! - `add_middleware` 后注册的包裹先注册的(ASGI LIFO),出栈正序;
//! - `Depends(fn)` 默认 `scope="request"`:清理(yield 之后)在响应发送与中间件出栈
//!   **之后**,落 `TeardownAndAsync`;显式 `scope="function"` 落在 `PostTransform`;
//! - 依赖在进入时按声明顺序展开,清理(yield 之后)是 **LIFO**:后进入的先清理;
//! - 依赖默认按请求缓存:同一请求内同一个 `Depends(fn)` 只执行一次,这里按目标去重;
//! - `Annotated[T, Depends(fn)]` 与 `param=Depends(fn)` 等价;
//! - `Request`/`BackgroundTasks` 等注入型参数不做 Pydantic 校验,不产生 422;
//! - 参数校验失败短路到 `422 Unprocessable Entity`(`PreTransform`)。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::{FileFragment, SourceFile};
use karta_model::{ExceptionMapping, FlowFileFacts, MiddlewareScope, Node, PipelineSlot};

use super::common::{
    CodeStyle, MiddlewareSpec, body_lines, code_only, find_needle, owner_id,
    status_from_http_const, status_from_number, unique_node,
};
use crate::support::methods::standard_method;
use crate::support::text;

/// 一条路由声明(`@app.get(...)` 下方最近的一个 `def`)。
#[derive(Debug, Clone)]
struct RouteDecl {
    var: String,
    /// 路由装饰器所在行(装饰器 `dependencies=` 的锚点)。
    line: u32,
    /// `def` 声明所在行(参数级依赖与校验守卫的锚点)。
    handler_line: u32,
    handler: String,
    /// 装饰器 `dependencies=[Depends(...)]`。
    dependencies: Vec<Dependency>,
    /// 参数级 `Depends(...)`。
    params: Vec<Dependency>,
    /// 是否存在 Pydantic/请求体参数校验。
    validates: bool,
}

/// 一条依赖及其清理作用域。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Dependency {
    name: String,
    /// 显式 `scope="function"`(默认 request)。
    function_scope: bool,
}

/// 一条 ASGI 中间件声明。
#[derive(Debug, Clone)]
struct MiddlewareDecl {
    label: String,
    line: u32,
    continuation_line: Option<u32>,
    after_response: bool,
    /// 中间件体里第一个 4xx/5xx 短路响应(`return JSONResponse(status_code=…)`)。
    ///
    /// 只落在入栈(pre)绑定上;无法唯一识别实现时保守为 `None`。
    abort_status: Option<u16>,
}

/// 一个 `FastAPI()`/`APIRouter()` 实例。
#[derive(Debug, Clone)]
struct RouterDecl {
    parent: Option<String>,
    dependencies: Vec<Dependency>,
    line: u32,
}

/// 待绑定的路由装饰器(等待下方 `def`)。
#[derive(Debug, Clone)]
struct PendingRoute {
    var: String,
    line: u32,
    dependencies: Vec<Dependency>,
}

/// 待绑定的异常处理装饰器。
#[derive(Debug, Clone)]
struct PendingException {
    types: Vec<String>,
    status: Option<u16>,
    line: u32,
}

/// 扫描一个 Python 文件的 FastAPI 请求管道事实。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment, facts: &mut FlowFileFacts) {
    if !is_fastapi_source(file.source) {
        return;
    }
    let mut routes: Vec<RouteDecl> = Vec::new();
    let mut routers: BTreeMap<String, RouterDecl> = BTreeMap::new();
    let mut app_dependencies: Vec<(Dependency, u32)> = Vec::new();
    let mut middlewares: Vec<MiddlewareDecl> = Vec::new();
    let mut pending_exceptions: Vec<PendingException> = Vec::new();
    let mut pending_routes: Vec<PendingRoute> = Vec::new();
    let mut pending_middleware: Option<()> = None;

    for (base, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('@') {
            let Some((receiver, name, args)) = parse_decorator(trimmed) else {
                continue;
            };
            if name == "middleware" {
                pending_middleware = Some(());
                continue;
            }
            if name == "exception_handler" {
                let (types, status) = decorator_exception_types(&args);
                if !types.is_empty() {
                    pending_exceptions.push(PendingException {
                        types,
                        status,
                        line: base,
                    });
                }
                continue;
            }
            if let Some(route) = route_decorator(&receiver, &name, &line_text, base) {
                pending_routes.push(route);
            }
            continue;
        }
        if let Some((var, kind)) = fastapi_assignment(trimmed) {
            let dependencies = keyword_dependencies(trimmed);
            if kind == "FastAPI" {
                for dependency in dependencies {
                    app_dependencies.push((dependency, base));
                }
                routers.entry(var).or_insert(RouterDecl {
                    parent: None,
                    dependencies: Vec::new(),
                    line: base,
                });
            } else {
                routers.entry(var).or_insert(RouterDecl {
                    parent: None,
                    dependencies,
                    line: base,
                });
            }
            continue;
        }
        if let Some((parent, child)) = include_router(trimmed) {
            // `include_router(router, dependencies=[Depends(...)])`:挂载时附加的依赖
            // 同样包裹该 router 的全部路由,不能丢。
            let mount = keyword_dependencies(trimmed);
            let entry = routers.entry(child).or_insert(RouterDecl {
                parent: None,
                dependencies: Vec::new(),
                line: base,
            });
            entry.parent = Some(parent);
            for dependency in mount {
                if !entry.dependencies.contains(&dependency) {
                    entry.dependencies.push(dependency);
                }
            }
            pending_routes.clear();
            continue;
        }
        if let Some(decl) = add_middleware(trimmed, base, file, existing) {
            middlewares.push(decl);
            continue;
        }
        if let Some((name, args)) = python_def(trimmed) {
            if pending_middleware.take().is_some() {
                let node = unique_node(existing, file.path, &name);
                middlewares.push(MiddlewareDecl {
                    label: name.clone(),
                    line: base,
                    continuation_line: node
                        .and_then(|node| find_needle(file.source, node, "call_next(")),
                    after_response: node.is_some_and(|node| {
                        body_lines(file.source, node)
                            .iter()
                            .any(|(_, line)| line.contains("finally"))
                    }),
                    abort_status: node.and_then(|node| python_abort_status(file.source, node)),
                });
            }
            if !pending_exceptions.is_empty() {
                // 叠放多个 `@app.exception_handler(...)` 时全部生效,不能只剩最后一个。
                let decorators = std::mem::take(&mut pending_exceptions);
                let fallback_status = node_status(file.source, existing, file.path, &name)
                    .or_else(|| status_from_keyword(&line_text, "status_code"))
                    .unwrap_or(500);
                for decorator in decorators {
                    let status = decorator.status.unwrap_or(fallback_status);
                    for error_type in &decorator.types {
                        facts.exception_mappings.push(ExceptionMapping {
                            endpoint_id: None,
                            handler_id: None,
                            error_type: error_type.clone(),
                            http_status: status,
                            handler: name.clone(),
                            priority: 1_000,
                            global: true,
                            file: file.path.to_string(),
                            line: decorator.line,
                        });
                    }
                }
            }
            if !pending_routes.is_empty() {
                let (params, validates) = parse_params(&args);
                for decorator in pending_routes.drain(..) {
                    routes.push(RouteDecl {
                        var: decorator.var,
                        line: decorator.line,
                        handler_line: base,
                        handler: name.clone(),
                        dependencies: decorator.dependencies,
                        params: params.clone(),
                        validates,
                    });
                }
            }
            continue;
        }
        if !trimmed.is_empty() {
            pending_routes.clear();
            pending_exceptions.clear();
            pending_middleware = None;
        }
    }

    emit_middlewares(file, facts, &middlewares);
    emit_dependencies(file, existing, facts, &routes, &routers, &app_dependencies);
    emit_validation(file, existing, facts, &routes);
    emit_http_exceptions(file, existing, facts, &routes);
}

/// 文件是否真的是 FastAPI/Starlette 应用(框架证据门禁)。
///
/// 只看代码:导入 `fastapi`/`starlette`、`FastAPI(`/`APIRouter(` 等任一出现才采集。
/// 没有证据的 Python 文件里自定义的 `HTTPException(...)`/`Depends(...)` 都不是框架语义。
fn is_fastapi_source(source: &str) -> bool {
    const EVIDENCE: [&str; 8] = [
        "from fastapi",
        "import fastapi",
        "fastapi.",
        "FastAPI(",
        "APIRouter(",
        "from starlette",
        "import starlette",
        "starlette.",
    ];
    for (_, line_text) in text::logical_lines(source) {
        let code = code_only(&line_text, CodeStyle::Hash);
        if EVIDENCE.iter().any(|marker| code.contains(marker)) {
            return true;
        }
    }
    false
}

/// 装饰器 `@a.b.name(args)` → (接收者, 名称, 参数文本)。
fn parse_decorator(trimmed: &str) -> Option<(String, String, String)> {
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
    let name = segments.pop()?;
    let receiver = segments.join(".");
    let open = text::skip_trivia(body, end);
    if body.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let close = text::close_paren(body, open)?;
    Some((receiver, name, body.get(open + 1..close)?.to_string()))
}

/// 路由装饰器 → 待绑定声明。首个参数必须是整段路径字面量(与 `routes.rs` 同口径)。
fn route_decorator(receiver: &str, name: &str, full_line: &str, line: u32) -> Option<PendingRoute> {
    let methods = match name {
        "api_route" => method_list(full_line),
        "route" => {
            let list = method_list(full_line);
            if list.is_empty() {
                vec!["GET".to_string()]
            } else {
                list
            }
        }
        _ => vec![standard_method(name)?.to_string()],
    };
    if methods.is_empty() {
        return None;
    }
    let open = full_line.find('(')?;
    let spans = text::split_args(full_line, open)?;
    let path_span = spans.first()?;
    let literal = text::read_string_literal(full_line, path_span.0)?;
    if literal.end != path_span.1 {
        return None;
    }
    Some(PendingRoute {
        var: receiver.to_string(),
        line,
        dependencies: keyword_dependencies(full_line),
    })
}

/// `methods=["GET", "POST"]` 列表。
fn method_list(full_line: &str) -> Vec<String> {
    let Some(at) = full_line.find("methods") else {
        return Vec::new();
    };
    let rest = full_line.get(at + "methods".len()..).unwrap_or("");
    let Some(equal) = rest.find('=') else {
        return Vec::new();
    };
    let rest = rest.get(equal + 1..).unwrap_or("");
    let Some(start) = rest.find('[') else {
        return Vec::new();
    };
    let tail = rest.get(start + 1..).unwrap_or("");
    let Some(end) = tail.find(']') else {
        return Vec::new();
    };
    text::string_literals(tail.get(..end).unwrap_or(""))
        .iter()
        .filter_map(|method| standard_method(method).map(str::to_string))
        .collect()
}

/// `FastAPI(...)` / `APIRouter(...)` 赋值。
fn fastapi_assignment(trimmed: &str) -> Option<(String, &'static str)> {
    let (kind, at) = if let Some(at) = trimmed.find("FastAPI(") {
        ("FastAPI", at)
    } else {
        let at = trimmed.find("APIRouter(")?;
        ("APIRouter", at)
    };
    let head = trimmed.get(..at)?;
    let equal = head.rfind('=')?;
    let var = head.get(..equal)?.trim();
    (text::is_ident(var) && !var.is_empty()).then(|| (var.to_string(), kind))
}

/// `include_router(child, prefix=…)` → (父, 子)。
fn include_router(trimmed: &str) -> Option<(String, String)> {
    let at = trimmed.find("include_router(")?;
    let head = trimmed.get(..at)?.trim_end();
    let receiver = head.strip_suffix('.')?.trim();
    let parent = receiver
        .rsplit('.')
        .next()
        .filter(|segment| text::is_ident(segment))
        .map(str::to_string)?;
    let open = at + "include_router".len();
    let args = text::split_args(trimmed, open)?;
    let first = args.first()?;
    let child = trimmed
        .get(first.0..first.1)
        .and_then(text::last_ident_segment)?;
    Some((parent, child))
}

/// `app.add_middleware(Middleware, …)` → 声明。
fn add_middleware(
    trimmed: &str,
    line: u32,
    file: &SourceFile<'_>,
    existing: &FileFragment,
) -> Option<MiddlewareDecl> {
    let at = trimmed.find("add_middleware(")?;
    let open = at + "add_middleware".len();
    let args = text::split_args(trimmed, open)?;
    let first = args.first()?;
    let label = trimmed
        .get(first.0..first.1)
        .and_then(text::last_ident_segment)
        .unwrap_or_else(|| "middleware".to_string());
    let abort_status = middleware_abort(file, existing, &label);
    Some(MiddlewareDecl {
        label,
        line,
        continuation_line: None,
        after_response: false,
        abort_status,
    })
}

/// `add_middleware` 的实现是否是本文件可唯一识别的函数/类,并能取出同样的状态码。
fn middleware_abort(file: &SourceFile<'_>, existing: &FileFragment, label: &str) -> Option<u16> {
    if let Some(node) = unique_node(existing, file.path, label)
        && let Some(status) = python_abort_status(file.source, node)
    {
        return Some(status);
    }
    python_class_abort(file.source, label)
}

/// 函数体里第一个"短路响应"的 4xx/5xx(`return JSONResponse(status_code=…)` 等)。
fn python_abort_status(source: &str, node: &Node) -> Option<u16> {
    body_lines(source, node)
        .into_iter()
        .find_map(|(_, line)| short_circuit_status(line))
}

/// 类体内(`__call__`/`dispatch` 等)的短路响应状态码;按缩进界定类体。
fn python_class_abort(source: &str, name: &str) -> Option<u16> {
    let lines: Vec<(u32, &str)> = text::lines(source).collect();
    let mut start: Option<(usize, usize)> = None;
    for (index, (_, line_text)) in lines.iter().enumerate() {
        let trimmed = line_text.trim_start();
        let Some(rest) = trimmed.strip_prefix("class ") else {
            continue;
        };
        let Some((found, end)) = text::read_ident(rest, 0) else {
            continue;
        };
        if found != name {
            continue;
        }
        let tail = rest.get(end..).unwrap_or("").trim_start();
        if tail.starts_with(':') || tail.starts_with('(') {
            start = Some((index, line_text.len().saturating_sub(trimmed.len())));
            break;
        }
    }
    let (start_index, indent) = start?;
    for (_, line_text) in lines.iter().skip(start_index.saturating_add(1)) {
        if line_text.trim().is_empty() {
            continue;
        }
        let line_indent = line_text.len().saturating_sub(line_text.trim_start().len());
        if line_indent <= indent {
            break;
        }
        if let Some(status) = short_circuit_status(line_text) {
            return Some(status);
        }
    }
    None
}

/// 一行 `status_code=…` 的响应构造/异常,且状态码是 4xx/5xx。
fn short_circuit_status(line_text: &str) -> Option<u16> {
    if !line_text.contains("status_code") {
        return None;
    }
    if !(line_text.contains("Response(") || line_text.contains("HTTPException(")) {
        return None;
    }
    let status = status_from_keyword(line_text, "status_code")?;
    (400..=599).contains(&status).then_some(status)
}

/// `def name(args...)` / `async def name(args...)` → (名字, 参数文本)。
fn python_def(trimmed: &str) -> Option<(String, String)> {
    let rest = trimmed.strip_prefix("async ").unwrap_or(trimmed);
    let rest = rest.strip_prefix("def ")?;
    let (name, end) = text::read_ident(rest, 0)?;
    let open = text::skip_trivia(rest, end);
    if rest.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let close = text::close_paren(rest, open)?;
    Some((name.to_string(), rest.get(open + 1..close)?.to_string()))
}

/// 参数区间 → 参数级依赖与"是否需要请求体校验"。
fn parse_params(args: &str) -> (Vec<Dependency>, bool) {
    let wrapped = format!("({args})");
    let Some(spans) = text::split_args(&wrapped, 0) else {
        return (Vec::new(), false);
    };
    let mut deps: Vec<Dependency> = Vec::new();
    let mut validates = false;
    for (start, end) in spans {
        let Some(raw) = wrapped.get(start..end) else {
            continue;
        };
        let param = raw.trim();
        if param.is_empty() || param == "self" || param == "cls" || param.starts_with('*') {
            continue;
        }
        let (left, default) = split_top_level_assign(param);
        let (_, annotation) = split_top_level_colon(left);
        let annotation = annotation.trim();
        // `param=Depends(fn)` / `param: T = Depends(fn)`。
        if default.starts_with("Depends(") {
            for dependency in depends_entries(default) {
                if !deps.contains(&dependency) {
                    deps.push(dependency);
                }
            }
            continue;
        }
        // `Security(...)` 同样是注入,不做 Pydantic 校验(不在本函数展开成依赖)。
        if default.starts_with("Security(") {
            continue;
        }
        // `Annotated[T, Depends(fn)]`(官方推荐写法)与默认值形式等价。
        if let Some((inner, meta)) = annotated_inner(annotation) {
            let mut injected = false;
            for dependency in depends_entries(meta) {
                if !deps.contains(&dependency) {
                    deps.push(dependency);
                }
                injected = true;
            }
            if injected || meta.contains("Security(") || is_injected_type(inner) {
                continue;
            }
            if !inner.is_empty() {
                validates = true;
            }
            continue;
        }
        if annotation.is_empty() || is_injected_type(annotation) {
            continue;
        }
        // FastAPI/Pydantic 不只校验 Body 模型;路径、查询等带类型注解的参数
        // 同样会在进入 Handler 前产生 422(例如 `id: int`)。
        validates = true;
    }
    (deps, validates)
}

/// FastAPI/Starlette 自己注入、不做 Pydantic 校验的参数类型。
fn is_injected_type(annotation: &str) -> bool {
    let simple = annotation
        .split(['[', ',', ' '])
        .next()
        .map_or("", str::trim);
    let simple = simple.rsplit('.').next().map_or(simple, str::trim);
    matches!(
        simple,
        "Request"
            | "Response"
            | "HTTPConnection"
            | "WebSocket"
            | "WebSocketDisconnect"
            | "BackgroundTasks"
            | "State"
            | "SecurityScopes"
            | "StreamingResponse"
            | "JSONResponse"
            | "PlainTextResponse"
            | "HTMLResponse"
            | "RedirectResponse"
            | "FileResponse"
    )
}

/// 顶层(不在括号/方括号/字符串内)的 `=` 切分:左值(名字 + 注解)与默认值。
fn split_top_level_assign(param: &str) -> (&str, &str) {
    if let Some(at) = find_top_level(param, b'=') {
        let left = param.get(..at).unwrap_or("");
        let right = param.get(at.saturating_add(1)..).unwrap_or("");
        return (left.trim(), right.trim());
    }
    (param.trim(), "")
}

/// 顶层(不在括号/方括号/字符串内)的 `:` 切分:参数名与类型注解。
fn split_top_level_colon(param: &str) -> (&str, &str) {
    if let Some(at) = find_top_level(param, b':') {
        let left = param.get(..at).unwrap_or("");
        let right = param.get(at.saturating_add(1)..).unwrap_or("");
        return (left.trim(), right.trim());
    }
    (param.trim(), "")
}

/// 第一个不在括号/方括号/花括号/字符串里的目标字节下标。
fn find_top_level(text_block: &str, needle: u8) -> Option<usize> {
    let bytes = text_block.as_bytes();
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' | b'`' => {
                let literal = text::read_string_literal(text_block, index)?;
                index = literal.end;
                continue;
            }
            b'(' | b'[' | b'{' => depth = depth.saturating_add(1),
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            byte if byte == needle && depth == 0 => return Some(index),
            _ => {}
        }
        index += text_block
            .get(index..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8);
    }
    None
}

/// `Annotated[T, ...]` → 内层类型与附加元数据。
fn annotated_inner(annotation: &str) -> Option<(&str, &str)> {
    let rest = annotation.trim().strip_prefix("Annotated")?;
    let rest = rest.trim_start();
    if !rest.starts_with('[') {
        return None;
    }
    let close = close_bracket(rest, 0)?;
    let inner = rest.get(1..close)?;
    let (inner_type, meta) = split_top_level_comma(inner)?;
    Some((inner_type.trim(), meta.trim()))
}

/// 顶层逗号切分(只取第一段与其后的剩余文本)。
fn split_top_level_comma(text_block: &str) -> Option<(&str, &str)> {
    let at = find_top_level(text_block, b',')?;
    Some((
        text_block.get(..at)?,
        text_block.get(at.saturating_add(1)..)?,
    ))
}

/// 与 `[` 配对的 `]` 下标。
fn close_bracket(text_block: &str, open: usize) -> Option<usize> {
    if text_block.as_bytes().get(open) != Some(&b'[') {
        return None;
    }
    let bytes = text_block.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' | b'`' => {
                let literal = text::read_string_literal(text_block, index)?;
                index = literal.end;
                continue;
            }
            b'[' => depth = depth.saturating_add(1),
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += text_block
            .get(index..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8);
    }
    None
}

/// 一段文本里的全部 `Depends(fn[, scope=…])`。
fn depends_entries(text_block: &str) -> Vec<Dependency> {
    let mut found: Vec<Dependency> = Vec::new();
    let mut index = 0usize;
    while let Some(offset) = text_block
        .get(index..)
        .and_then(|rest| rest.find("Depends("))
    {
        let open = index.saturating_add(offset).saturating_add("Depends".len());
        // 截断到**当前** `Depends(...)` 的右括号:后面的 `scope="function"`
        // 不能污染同一列表里靠前的依赖。
        let Some(close) = text::close_paren(text_block, open) else {
            break;
        };
        let call_text = text_block.get(open..close).unwrap_or("");
        if let Some(args) = text::split_args(text_block, open)
            && let Some(first) = args.first()
            && let Some(name) = text_block
                .get(first.0..first.1)
                .and_then(text::last_ident_segment)
        {
            let dependency = Dependency {
                name,
                function_scope: scope_function(call_text),
            };
            if !found.contains(&dependency) {
                found.push(dependency);
            }
        }
        index = close.saturating_add(1);
    }
    found
}

/// `Depends(..., scope="function")` 明确要求函数级清理。
fn scope_function(text_block: &str) -> bool {
    text_block.contains("scope=\"function\"") || text_block.contains("scope='function'")
}

/// 关键字 `dependencies=[...]` 里的依赖。
fn keyword_dependencies(text_block: &str) -> Vec<Dependency> {
    let Some(at) = text_block.find("dependencies") else {
        return Vec::new();
    };
    let rest = text_block.get(at + "dependencies".len()..).unwrap_or("");
    let rest = rest.trim_start();
    let Some(rest) = rest.strip_prefix('=') else {
        return Vec::new();
    };
    let Some(start) = rest.find('[') else {
        return Vec::new();
    };
    let tail = rest.get(start + 1..).unwrap_or("");
    let Some(end) = tail.find(']') else {
        return Vec::new();
    };
    depends_entries(tail.get(..end).unwrap_or(""))
}

/// `@app.exception_handler(ExcA, ExcB)` / `@app.exception_handler(404)`。
fn decorator_exception_types(args: &str) -> (Vec<String>, Option<u16>) {
    let mut types = Vec::new();
    let mut status = None;
    for (start, end) in split_top_level(args) {
        let item = args.get(start..end).map_or("", str::trim);
        if item.is_empty() {
            continue;
        }
        if let Some(value) = status_from_number(item) {
            status = Some(value);
            if !types.contains(&"HTTPException".to_string()) {
                types.push("HTTPException".to_string());
            }
            continue;
        }
        if let Some(name) = text::last_ident_segment(item)
            && !types.contains(&name)
        {
            types.push(name);
        }
    }
    (types, status)
}

/// 顶层逗号切分。
fn split_top_level(text_block: &str) -> Vec<(usize, usize)> {
    let wrapped = format!("({text_block})");
    text::split_args(&wrapped, 0)
        .unwrap_or_default()
        .into_iter()
        .map(|(start, end)| (start.saturating_sub(1), end.saturating_sub(1)))
        .collect()
}

/// 异常处理函数体内第一个 `status_code=…`。
fn node_status(source: &str, existing: &FileFragment, file: &str, name: &str) -> Option<u16> {
    let node = unique_node(existing, file, name)?;
    body_lines(source, node)
        .into_iter()
        .find_map(|(_, line)| status_from_keyword(line, "status_code"))
}

/// 函数体里第一个 4xx/5xx 的 `status_code=…`(依赖短路 → `abort_status`)。
///
/// 与 [`node_status`] 共用状态提取口径,但只接受错误状态,避免把正常响应
/// (`status_code=200/201`)当成中止。
fn node_error_status(source: &str, node: &Node) -> Option<u16> {
    body_lines(source, node).into_iter().find_map(|(_, line)| {
        let status = status_from_keyword(line, "status_code")?;
        (400..=599).contains(&status).then_some(status)
    })
}

/// 文本里 `status_code = <数字|HttpStatus.X>` 的状态码。
fn status_from_keyword(line_text: &str, keyword: &str) -> Option<u16> {
    let at = line_text.find(keyword)?;
    let rest = line_text.get(at + keyword.len()..).unwrap_or("");
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let token = rest
        .split([',', ')', '\n', ' '])
        .next()
        .map_or("", str::trim);
    status_from_http_const(token).or_else(|| status_from_number(token))
}

/// ASGI 中间件:后注册的在最外层(逆序 LIFO)。
fn emit_middlewares(
    file: &SourceFile<'_>,
    facts: &mut FlowFileFacts,
    middlewares: &[MiddlewareDecl],
) {
    let total = i32::try_from(middlewares.len()).unwrap_or(i32::MAX);
    for (index, decl) in middlewares.iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(i32::MAX - 1);
        let pre_order = total.saturating_sub(index).max(1);
        let post_order = index.saturating_add(1);
        facts.middlewares.push(
            MiddlewareSpec::new(
                "fastapi",
                decl.label.clone(),
                PipelineSlot::PreRouting,
                decl.line,
            )
            .order(pre_order)
            .scope(MiddlewareScope::Global)
            .continuation(decl.continuation_line)
            .abort(decl.abort_status, false)
            .into_binding(file.path, "pre"),
        );
        let mut post = MiddlewareSpec::new(
            "fastapi",
            decl.label.clone(),
            PipelineSlot::PostTransform,
            decl.line,
        )
        .order(post_order)
        .scope(MiddlewareScope::Global)
        .continuation(decl.continuation_line);
        if decl.after_response {
            post = post.after_response();
        }
        facts.middlewares.push(post.into_binding(file.path, "post"));
    }
}

/// 一条待落地的依赖(入栈事实 + 清理阶段需要的上下文)。
#[derive(Debug, Clone)]
struct PlannedDep {
    dependency: Dependency,
    handler_id: Option<String>,
    scope: MiddlewareScope,
    order: i32,
    line: u32,
}

/// 依赖树:应用级(全局)→ 路由树 → 路由装饰器 → 参数级,逐层展开并按目标去重。
fn emit_dependencies(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    routes: &[RouteDecl],
    routers: &BTreeMap<String, RouterDecl>,
    app_dependencies: &[(Dependency, u32)],
) {
    let mut app_seen: BTreeSet<&str> = BTreeSet::new();
    let mut app_planned: Vec<PlannedDep> = Vec::new();
    for (index, (dependency, line)) in app_dependencies.iter().enumerate() {
        if !app_seen.insert(dependency.name.as_str()) {
            continue;
        }
        app_planned.push(PlannedDep {
            dependency: dependency.clone(),
            handler_id: None,
            scope: MiddlewareScope::Global,
            order: 1_000 + i32::try_from(index).unwrap_or(0),
            line: *line,
        });
    }
    for plan in &app_planned {
        emit_dependency_pre(file, existing, facts, plan);
    }
    // 应用级 yield 依赖的清理排在本文件路由依赖之后(最外层最后退出)。
    emit_dependency_teardown(file, existing, facts, &app_planned, 1_000);

    for route in routes {
        let handler_id =
            unique_node(existing, file.path, &route.handler).map(|node| node.id.clone());
        // 应用级依赖已经覆盖所有端点;同一请求内 FastAPI 会复用缓存结果。
        let mut seen: BTreeSet<String> = app_dependencies
            .iter()
            .map(|(dependency, _)| dependency.name.clone())
            .collect();
        let chain = router_chain(&route.var, routers);
        let mut planned: Vec<PlannedDep> = Vec::new();
        let mut index = 0i32;
        for var in &chain {
            let Some(router) = routers.get(var) else {
                continue;
            };
            for dependency in &router.dependencies {
                if !seen.insert(dependency.name.clone()) {
                    continue;
                }
                planned.push(PlannedDep {
                    dependency: dependency.clone(),
                    handler_id: handler_id.clone(),
                    scope: MiddlewareScope::Router,
                    order: 2_000 + index,
                    line: router.line,
                });
                index = index.saturating_add(1);
            }
        }
        for (offset, dependency) in route.dependencies.iter().enumerate() {
            if !seen.insert(dependency.name.clone()) {
                continue;
            }
            planned.push(PlannedDep {
                dependency: dependency.clone(),
                handler_id: handler_id.clone(),
                scope: MiddlewareScope::Route,
                order: 3_000 + i32::try_from(offset).unwrap_or(0),
                line: route.line,
            });
        }
        for (offset, dependency) in route.params.iter().enumerate() {
            if !seen.insert(dependency.name.clone()) {
                continue;
            }
            planned.push(PlannedDep {
                dependency: dependency.clone(),
                handler_id: handler_id.clone(),
                scope: MiddlewareScope::Route,
                order: 4_000 + i32::try_from(offset).unwrap_or(0),
                line: route.handler_line,
            });
        }
        for plan in &planned {
            emit_dependency_pre(file, existing, facts, plan);
        }
        emit_dependency_teardown(file, existing, facts, &planned, 0);
    }
}

/// 落一条依赖的入栈事实。
fn emit_dependency_pre(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    plan: &PlannedDep,
) {
    if plan.handler_id.is_none() && plan.scope != MiddlewareScope::Global {
        // 定位不到处理函数:不猜,避免把依赖挂到无关端点上。
        return;
    }
    let node = unique_node(existing, file.path, &plan.dependency.name);
    // 依赖函数体里的 `raise HTTPException(status_code=401)` 是入栈短路;
    // 只有 pre 绑定携带 abort,清理(post)阶段不重复中止。
    let abort = node.and_then(|node| node_error_status(file.source, node));
    facts.middlewares.push(
        MiddlewareSpec::new(
            "fastapi",
            format!("Depends({})", plan.dependency.name),
            PipelineSlot::PreGuard,
            plan.line,
        )
        .order(plan.order)
        .scope(plan.scope)
        .handler(plan.handler_id.clone())
        .abort(abort, false)
        .into_binding(file.path, "pre"),
    );
}

/// 落 yield 依赖的清理事实。
///
/// 依赖进入是声明正序,清理是 **LIFO**(后进入先清理):同一槽位内把入栈序号
/// 反转成出栈序号,保证"最后进入的依赖先执行 teardown"。
fn emit_dependency_teardown(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    planned: &[PlannedDep],
    base: i32,
) {
    let generated: Vec<&PlannedDep> = planned
        .iter()
        // 入栈事实都落不下去(定位不到处理函数)的依赖,清理阶段同样不猜。
        .filter(|plan| plan.handler_id.is_some() || plan.scope == MiddlewareScope::Global)
        .filter(|plan| {
            unique_node(existing, file.path, &plan.dependency.name).is_some_and(|node| {
                body_lines(file.source, node)
                    .iter()
                    .any(|(_, text)| has_yield(text))
            })
        })
        .collect();
    let functions = i32::try_from(
        generated
            .iter()
            .filter(|plan| plan.dependency.function_scope)
            .count(),
    )
    .unwrap_or(i32::MAX);
    let requests = i32::try_from(
        generated
            .iter()
            .filter(|plan| !plan.dependency.function_scope)
            .count(),
    )
    .unwrap_or(i32::MAX);
    let mut function_index = 0i32;
    let mut request_index = 0i32;
    for plan in generated {
        let function_scope = plan.dependency.function_scope;
        let order = if function_scope {
            function_index = function_index.saturating_add(1);
            base.saturating_add(functions.saturating_sub(function_index).saturating_add(1))
        } else {
            request_index = request_index.saturating_add(1);
            base.saturating_add(requests.saturating_sub(request_index).saturating_add(1))
        };
        let (slot, after_response) = if function_scope {
            (PipelineSlot::PostTransform, false)
        } else {
            (PipelineSlot::TeardownAndAsync, true)
        };
        let mut post = MiddlewareSpec::new(
            "fastapi",
            format!("Depends({})", plan.dependency.name),
            slot,
            plan.line,
        )
        .order(order)
        .scope(plan.scope)
        .handler(plan.handler_id.clone());
        if after_response {
            post = post.after_response();
        }
        facts.middlewares.push(post.into_binding(file.path, "post"));
    }
}

/// `yield` 语句。
fn has_yield(line_text: &str) -> bool {
    let trimmed = line_text.trim_start();
    trimmed.starts_with("yield ") || trimmed == "yield" || trimmed.contains(" yield ")
}

/// 路由所属的 router/app 链(由外到内)。
fn router_chain(var: &str, routers: &BTreeMap<String, RouterDecl>) -> Vec<String> {
    let mut chain = vec![var.to_string()];
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(var.to_string());
    let mut current = var.to_string();
    for _ in 0..16 {
        let Some(parent) = routers
            .get(&current)
            .and_then(|router| router.parent.clone())
        else {
            break;
        };
        if !visited.insert(parent.clone()) {
            break;
        }
        chain.push(parent.clone());
        current = parent;
    }
    chain.reverse();
    chain
}

/// Pydantic 校验守卫:失败短路到 422。
fn emit_validation(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    routes: &[RouteDecl],
) {
    let mut any = false;
    for route in routes {
        if !route.validates {
            continue;
        }
        any = true;
        let handler_id =
            unique_node(existing, file.path, &route.handler).map(|node| node.id.clone());
        facts.middlewares.push(
            MiddlewareSpec::new(
                "fastapi",
                format!("Pydantic {} validation", route.handler),
                PipelineSlot::PreTransform,
                route.handler_line,
            )
            .order(1_000)
            .scope(MiddlewareScope::Route)
            .handler(handler_id)
            .abort(Some(422), false)
            .into_binding(file.path, "pre"),
        );
    }
    if any {
        facts.exception_mappings.push(ExceptionMapping {
            endpoint_id: None,
            handler_id: None,
            error_type: "RequestValidationError".to_string(),
            http_status: 422,
            handler: "fastapi".to_string(),
            priority: 1_000,
            global: true,
            file: file.path.to_string(),
            line: 0,
        });
    }
}

/// `raise HTTPException(status_code=…)` → 异常映射(能定位到路由处理函数时局部绑定)。
fn emit_http_exceptions(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    routes: &[RouteDecl],
) {
    let handlers: BTreeSet<String> = routes.iter().map(|route| route.handler.clone()).collect();
    for (line, line_text) in text::lines(file.source) {
        // `# raise HTTPException(status_code=401)` 与字符串里的示例不是真实抛出。
        let code = code_only(line_text, CodeStyle::Hash);
        if !code.contains("HTTPException(") {
            continue;
        }
        let Some(status) =
            status_from_keyword(&code, "status_code").or_else(|| status_from_http_status(&code))
        else {
            continue;
        };
        let owner = owner_id(existing, file.path, line);
        let handler_id = if handlers
            .iter()
            .any(|name| owner.as_str() == name.as_str() || owner.ends_with(&format!("::{name}")))
        {
            Some(owner)
        } else {
            None
        };
        facts.exception_mappings.push(ExceptionMapping {
            endpoint_id: None,
            handler_id,
            error_type: "HTTPException".to_string(),
            http_status: status,
            handler: "HTTPException".to_string(),
            priority: 0,
            global: false,
            file: file.path.to_string(),
            line,
        });
    }
}

/// `HTTPException(HttpStatus.NOT_FOUND, …)` 位置参数形式。
fn status_from_http_status(line_text: &str) -> Option<u16> {
    let at = line_text.find("HTTPException(")?;
    let open = at + "HTTPException".len();
    let args = text::split_args(line_text, open)?;
    let first = args.first()?;
    let token = line_text.get(first.0..first.1)?.trim();
    status_from_http_const(token).or_else(|| status_from_number(token))
}
