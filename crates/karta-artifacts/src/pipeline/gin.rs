//! Go Gin 请求管道静态还原。
//!
//! 本文件包含:
//! - [`scan`] —扫描 `gin.Default()/gin.New()`、`Use`、`Group`、单路由中间件与 `wire.Build`;
//! - [`UseDecl`]/[`GroupDecl`]/[`RouteDecl`]/[`EngineDecl`] —单文件 `HandlersChain` 声明;
//! - [`middleware_info`] —中间件体里的 `c.Next()` 续体、`Abort*` 中止与 `IsAborted` 守卫;
//! - [`scan_error_mappings`] —`c.Error`/`errors.Is` 与集中状态码转换 → 异常映射;
//! - [`constructor_returns`] —`func NewX(...) *T` 的构造类型,用于 `wire.Build`/手动装配;
//! - [`statuses_in_line`] —`http.StatusNotFound` / `401` 归一;
//! - [`gin_package_aliases`] —框架证据门禁与包别名(`import g "…/gin"` 的 `g`);
//!   没有 Gin 痕迹的 Go 文件不采集管道事实。
//!
//! 语义依据 Gin 的真实执行顺序:
//! - `gin.Default()` 隐式预置 `[Logger, Recovery]`,`gin.New()` 不预置;
//! - `Use()` 只作用于**其后**注册的路由(含其后创建、继承当前链的 `Group`);
//! - `Group` 在创建时复制父链,`r.Group("/v1", mw1, mw2)` 的内联中间件紧跟父链,
//!   父链之后再 `Use` 不影响该组;
//! - 入栈按声明正序 `Logger → Recovery → auth → handler`,出栈逐层反转;
//! - `c.Abort()` / `AbortWithStatus*()` 只把索引置位、不会自动 `return`,
//!   因此除非调用处显式 `return`(含多行调用的下一行)或后续有 `c.IsAborted()`
//!   守卫,上游 `c.Next()` 之后的代码仍会执行(`abort_requires_guard`)。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::{FileFragment, SourceFile, http_endpoint_id};
use karta_model::{DiBinding, ExceptionMapping, FlowFileFacts, MiddlewareScope, PipelineSlot};

use super::common::{
    CodeStyle, MiddlewareSpec, body_lines, code_only, find_needle, path_literal,
    status_from_http_const, status_from_number, strip_comments, unique_node,
};
use crate::contracts::prefix::{Prefix, Prefixes};
use crate::support::methods::{join_path, standard_method};
use crate::support::text;

/// 一条 `Use(...)` 声明(隐式 `gin.Default()` 预置链也归入此结构)。
#[derive(Debug, Clone)]
struct UseDecl {
    var: String,
    seq: usize,
    line: u32,
    names: Vec<String>,
}

/// 一条 `g := r.Group("/v1", mw1, mw2)` 声明(含内联中间件,创建时进链)。
#[derive(Debug, Clone)]
struct GroupDecl {
    parent: String,
    child: String,
    seq: usize,
    line: u32,
    /// `Group(path, args[1..])` 里的内联中间件(声明正序)。
    middlewares: Vec<String>,
}

/// 一条 Gin 路由声明。
#[derive(Debug, Clone)]
struct RouteDecl {
    var: String,
    seq: usize,
    line: u32,
    path: String,
    method: String,
    /// 单路由内联中间件(声明正序)。
    middlewares: Vec<String>,
    /// 最后一个参数:处理函数表达式。
    handler: String,
}

/// 引擎创建(决定是否隐式预置 Logger/Recovery)。
#[derive(Debug, Clone, Copy)]
struct EngineDecl {
    seq: usize,
    line: u32,
    default_chain: bool,
}

/// 中间件体的静态结论。
#[derive(Debug, Default, Clone)]
struct MwInfo {
    continuation_line: Option<u32>,
    abort_status: Option<u16>,
    abort_requires_guard: bool,
}

/// 一条待落地的链式中间件(名称、声明行、作用域)。
#[derive(Debug, Clone)]
struct ChainEntry {
    name: String,
    line: u32,
    scope: MiddlewareScope,
}

/// 扫描一个 Go 文件的 Gin 请求管道事实。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment, facts: &mut FlowFileFacts) {
    let Some(package_aliases) = gin_package_aliases(file.source) else {
        return;
    };
    let providers = constructor_returns(file.source);
    let mut prefixes = Prefixes::default();
    let mut uses: Vec<UseDecl> = Vec::new();
    let mut groups: Vec<GroupDecl> = Vec::new();
    let mut engines: BTreeMap<String, EngineDecl> = BTreeMap::new();
    let mut routes: Vec<RouteDecl> = Vec::new();
    let mut seq = 0usize;

    for (base, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        for call in text::calls(&line_text) {
            seq = seq.saturating_add(1);
            // 只认顶层调用:参数里的嵌套调用(内联 handler 体、中间件链)不是新声明。
            if call.depth != 0 {
                continue;
            }
            let receiver = call.receiver_tail().map(str::to_string);
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            // 引擎创建:`app := gin.Default()` / `r := g.New()`(`g` 是导入别名)。
            if matches!(call.name.as_str(), "Default" | "New")
                && receiver
                    .as_deref()
                    .is_some_and(|alias| package_aliases.contains(alias))
            {
                let Some(var) = let_var(&line_text) else {
                    continue;
                };
                engines.entry(var).or_insert(EngineDecl {
                    seq,
                    line: base,
                    default_chain: call.name == "Default",
                });
                continue;
            }
            // 装配:`wire.Build(NewRepo, NewService)`。
            if call.name == "Build" && receiver.as_deref() == Some("wire") {
                for name in args
                    .iter()
                    .filter_map(|span| line_text.get(span.0..span.1))
                    .filter_map(middleware_name)
                {
                    let interface = providers
                        .get(&name)
                        .cloned()
                        .unwrap_or_else(|| name.clone());
                    facts.di_bindings.push(DiBinding {
                        interface,
                        implementation: name,
                        qualifier: Some("wire".to_string()),
                        framework: "gin".to_string(),
                        file: file.path.to_string(),
                        line: base,
                        primary: false,
                        self_invocation: false,
                    });
                }
                continue;
            }
            // 手动装配:`svc := NewUserService(repo)`(裸构造函数没有接收者)。
            if receiver.is_none()
                && call.name.starts_with("New")
                && line_text
                    .get(..call.open)
                    .is_some_and(|head| head.contains(":="))
                && let Some(interface) = providers.get(&call.name)
            {
                facts.di_bindings.push(DiBinding {
                    interface: interface.clone(),
                    implementation: call.name.clone(),
                    qualifier: Some("manual".to_string()),
                    framework: "gin".to_string(),
                    file: file.path.to_string(),
                    line: base,
                    primary: false,
                    self_invocation: false,
                });
                continue;
            }
            let Some(var) = receiver else {
                continue;
            };
            match call.name.as_str() {
                "Group" => {
                    let Some(path_span) = args.first().copied() else {
                        continue;
                    };
                    let prefix = path_literal(&line_text, base, path_span)
                        .map_or(Prefix::Unknown, |(path, _)| Prefix::Static(path));
                    let Some(child) = go_assigned_var(&line_text, call.open) else {
                        continue;
                    };
                    // `r.Group("/v1", mw1, mw2)`:内联中间件在创建时直接进入该组链。
                    let middlewares = args
                        .get(1..)
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(|span| line_text.get(span.0..span.1))
                        .filter_map(middleware_name)
                        .collect();
                    prefixes.add_nest(&var, &child, prefix);
                    groups.push(GroupDecl {
                        parent: var,
                        child,
                        seq,
                        line: base,
                        middlewares,
                    });
                }
                "Use" => {
                    let names = args
                        .iter()
                        .filter_map(|span| line_text.get(span.0..span.1))
                        .filter_map(middleware_name)
                        .collect::<Vec<String>>();
                    if names.is_empty() {
                        continue;
                    }
                    uses.push(UseDecl {
                        var,
                        seq,
                        line: base,
                        names,
                    });
                }
                "Handle" => {
                    let Some(method) = args
                        .first()
                        .and_then(|span| text::literal_arg(&line_text, *span))
                        .and_then(|method| standard_method(&method).map(str::to_string))
                    else {
                        continue;
                    };
                    let Some(path_span) = args.get(1).copied() else {
                        continue;
                    };
                    route_decl(
                        &mut routes,
                        &line_text,
                        base,
                        seq,
                        var,
                        method,
                        path_span,
                        args.get(2..).unwrap_or(&[]),
                    );
                }
                _ => {
                    let Some(method) = standard_method(&call.name) else {
                        // 手动装配:`svc := NewUserService(repo)`。
                        if call.name.starts_with("New")
                            && line_text
                                .get(..call.open)
                                .is_some_and(|head| head.contains(":="))
                            && let Some(interface) = providers.get(&call.name)
                        {
                            facts.di_bindings.push(DiBinding {
                                interface: interface.clone(),
                                implementation: call.name.clone(),
                                qualifier: Some("manual".to_string()),
                                framework: "gin".to_string(),
                                file: file.path.to_string(),
                                line: base,
                                primary: false,
                                self_invocation: false,
                            });
                        }
                        continue;
                    };
                    if args.len() < 2 {
                        continue;
                    }
                    route_decl(
                        &mut routes,
                        &line_text,
                        base,
                        seq,
                        var,
                        method.to_string(),
                        args[0],
                        &args[1..],
                    );
                }
            }
        }
    }

    emit_routes(
        file, existing, facts, &prefixes, &engines, &groups, &uses, &routes,
    );
    scan_error_mappings(file, existing, facts, &uses, &routes);
}

/// 文件真的是 Gin 应用时的包别名集合;不是 Gin 文件返回 `None`(框架证据门禁)。
///
/// 两条证据链,缺一不可地覆盖真实源码:
/// 1. **导入证据** `github.com/gin-gonic/gin` 写在字符串里,而 [`code_only`] 会把字符串
///    一起遮成空格,所以这条只能在 [`strip_comments`](只去注释、保留字符串)上找;
///    导入别名(`import g "github.com/gin-gonic/gin"` 的 `g`)一并返回,后面的
///    `g.Default()`/`g.New()` 才能认成引擎创建;
/// 2. **限定名证据** `gin.Default(`/`*gin.Context`/`gin.Engine` 等写在代码里,
///    在 `code_only` 后的文本上找(注释里的 `gin.Default(` 不算)。
///
/// 没有证据的 Go 文件里 `.Use()`/`.Get()`/`.Post()`/`NewFoo()` 都是普通方法调用与
/// 构造函数,一律不采集。
fn gin_package_aliases(source: &str) -> Option<BTreeSet<String>> {
    const IMPORT_PATH: &str = "github.com/gin-gonic/gin";
    /// 包别名之后的限定名形态(`gin.X`)。
    const QUALIFIED: [&str; 11] = [
        ".Default(",
        ".New(",
        ".Context",
        ".Engine",
        ".HandlerFunc",
        ".H{",
        ".IRouter",
        ".IRoutes",
        ".Accounts",
        ".BasicAuth(",
        ".RouterGroup",
    ];
    let imported = gin_import_aliases(source, IMPORT_PATH);
    let mut aliases = imported.clone();
    if aliases.is_empty() {
        // 精简夹具/生成代码可能省掉 import 行:退回 `gin.` 限定名证据。
        aliases.insert("gin".to_string());
    }
    let mut evidence = !imported.is_empty();
    if !evidence {
        for (_, line_text) in text::logical_lines(source) {
            let trimmed = line_text.trim_start();
            if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
                continue;
            }
            let code = code_only(&line_text, CodeStyle::SlashChar);
            if aliases.iter().any(|alias| {
                QUALIFIED
                    .iter()
                    .any(|suffix| code.contains(&format!("{alias}{suffix}")))
            }) {
                evidence = true;
                break;
            }
        }
    }
    evidence.then_some(aliases)
}

/// `import` 声明里的 Gin 包别名(默认包名 `gin`;`_`/`.` 导入返回 `None` 不猜)。
///
/// 按物理行解析 `import "…"`、`import g "…"` 与括号导入块;注释先被
/// [`strip_comments`] 遮掉,所以被注释掉的 import 行不会变成证据。
fn gin_import_aliases(source: &str, import_path: &str) -> BTreeSet<String> {
    let decommented = strip_comments(source, CodeStyle::SlashChar);
    let mut aliases: BTreeSet<String> = BTreeSet::new();
    let mut in_block = false;
    for (_, line_text) in text::lines(&decommented) {
        let trimmed = line_text.trim();
        let spec = if in_block {
            if trimmed.starts_with(')') {
                in_block = false;
                continue;
            }
            trimmed
        } else {
            let Some(rest) = trimmed.strip_prefix("import") else {
                continue;
            };
            let rest = rest.trim_start();
            if rest.starts_with('(') {
                in_block = true;
                continue;
            }
            rest
        };
        if let Some(alias) = import_spec_alias(spec, import_path) {
            aliases.insert(alias);
        }
    }
    aliases
}

/// 一条导入声明(冒号前不带 `import` 关键字)的别名。
fn import_spec_alias(spec: &str, import_path: &str) -> Option<String> {
    let at = spec.find(import_path)?;
    // 路径前面必须紧跟开引号,证明它是一段字符串字面量而不是标识符片段。
    let head = spec.get(..at)?.trim_end().strip_suffix('"')?.trim_end();
    match head.rsplit([' ', '\t', ',', '(']).next().map(str::trim) {
        None | Some("") => Some("gin".to_string()),
        Some(alias) if alias == "_" || alias == "." => None,
        Some(alias) => text::is_ident(alias).then(|| alias.to_string()),
    }
}

/// 记录一条路由(最后参数是处理函数,其余是单路由中间件)。
#[allow(clippy::too_many_arguments)]
fn route_decl(
    routes: &mut Vec<RouteDecl>,
    line_text: &str,
    base: u32,
    seq: usize,
    var: String,
    method: String,
    path_span: (usize, usize),
    tail: &[(usize, usize)],
) {
    let Some((path, line)) = path_literal(line_text, base, path_span) else {
        return;
    };
    let Some(handler_span) = tail.last() else {
        return;
    };
    let handler = line_text
        .get(handler_span.0..handler_span.1)
        .unwrap_or("")
        .to_string();
    let middlewares = tail
        .get(..tail.len().saturating_sub(1))
        .unwrap_or(&[])
        .iter()
        .filter_map(|span| line_text.get(span.0..span.1))
        .map(str::to_string)
        .collect();
    routes.push(RouteDecl {
        var,
        seq,
        line,
        path,
        method,
        middlewares,
        handler,
    });
}

/// 把每条路由的有效 `HandlersChain` 按入栈/出栈落成绑定。
#[allow(clippy::too_many_arguments)]
fn emit_routes(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    prefixes: &Prefixes,
    engines: &BTreeMap<String, EngineDecl>,
    groups: &[GroupDecl],
    uses: &[UseDecl],
    routes: &[RouteDecl],
) {
    let mut parents: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    for group in groups {
        parents
            .entry(group.child.clone())
            .or_default()
            .push((group.parent.clone(), group.seq));
    }
    let mut info_cache: BTreeMap<String, MwInfo> = BTreeMap::new();
    for route in routes {
        let Some(prefix) = prefixes.of(&route.var).value().map(str::to_string) else {
            continue;
        };
        let Some(endpoint_id) = http_endpoint_id(&route.method, &join_path(&prefix, &route.path))
        else {
            continue;
        };
        let handler_id = text::last_ident_segment(&route.handler)
            .and_then(|name| unique_node(existing, file.path, &name))
            .map(|node| node.id.clone());
        let chain = group_chain(&route.var, engines, &parents);
        let mut stack: Vec<ChainEntry> = Vec::new();
        for (index, (var, _creation)) in chain.iter().enumerate() {
            let cutoff = chain
                .get(index + 1)
                .map_or(route.seq, |(_, next_seq)| *next_seq);
            let scope = if engines.contains_key(var) {
                MiddlewareScope::Global
            } else {
                MiddlewareScope::Group
            };
            if let Some(engine) = engines.get(var)
                && engine.default_chain
                && engine.seq < cutoff
            {
                stack.push(ChainEntry {
                    name: "gin.Logger".to_string(),
                    line: engine.line,
                    scope: MiddlewareScope::Global,
                });
                stack.push(ChainEntry {
                    name: "gin.Recovery".to_string(),
                    line: engine.line,
                    scope: MiddlewareScope::Global,
                });
            }
            // 同一变量上"创建时内联中间件"与后续 `Use()` 按声明序号合流:
            // `r.Group("/v1", mw)` 的 `mw` 在组创建时进链,之后的路由都继承。
            let mut declared: Vec<(usize, u32, &str)> = Vec::new();
            for decl in uses
                .iter()
                .filter(|decl| decl.var == *var && decl.seq < cutoff)
            {
                for name in &decl.names {
                    declared.push((decl.seq, decl.line, name.as_str()));
                }
            }
            for group in groups
                .iter()
                .filter(|group| group.child == *var && group.seq < cutoff)
            {
                for name in &group.middlewares {
                    declared.push((group.seq, group.line, name.as_str()));
                }
            }
            // 稳定排序只按声明序号:同一句里的多个中间件保持参数顺序。
            declared.sort_by_key(|(seq, _, _)| *seq);
            for (_, line, name) in declared {
                stack.push(ChainEntry {
                    name: name.to_string(),
                    line,
                    scope,
                });
            }
        }
        for expression in &route.middlewares {
            let Some(name) = middleware_name(expression) else {
                continue;
            };
            stack.push(ChainEntry {
                name,
                line: route.line,
                scope: MiddlewareScope::Route,
            });
        }
        let total = i32::try_from(stack.len()).unwrap_or(i32::MAX);
        for (index, entry) in stack.iter().enumerate() {
            let info = info_cache
                .entry(entry.name.clone())
                .or_insert_with(|| middleware_info(file.source, existing, file.path, &entry.name));
            let pre_slot = if entry.name == "gin.Logger" || entry.name == "Logger" {
                PipelineSlot::PreRouting
            } else {
                PipelineSlot::PreGuard
            };
            let index = i32::try_from(index).unwrap_or(i32::MAX - 1);
            let pre_order = index.saturating_add(1);
            let post_order = total.saturating_sub(index).max(1);
            let (abort_status, requires_guard) =
                if entry.name == "gin.Recovery" || entry.name == "Recovery" {
                    (Some(500), info.abort_requires_guard)
                } else {
                    (info.abort_status, info.abort_requires_guard)
                };
            facts.middlewares.push(
                MiddlewareSpec::new("gin", entry.name.clone(), pre_slot, entry.line)
                    .order(pre_order)
                    .scope(entry.scope)
                    .endpoint(Some(endpoint_id.clone()))
                    .handler(handler_id.clone())
                    .continuation(info.continuation_line)
                    .abort(abort_status, requires_guard)
                    .into_binding(file.path, "pre"),
            );
            facts.middlewares.push(
                MiddlewareSpec::new(
                    "gin",
                    entry.name.clone(),
                    PipelineSlot::PostTransform,
                    entry.line,
                )
                .order(post_order)
                .scope(entry.scope)
                .endpoint(Some(endpoint_id.clone()))
                .handler(handler_id.clone())
                .continuation(info.continuation_line)
                .abort(abort_status, requires_guard)
                .into_binding(file.path, "post"),
            );
        }
    }
}

/// 引擎 → 各层 `Group` 的变量链(由外到内),元素带创建序号。
fn group_chain(
    var: &str,
    engines: &BTreeMap<String, EngineDecl>,
    parents: &BTreeMap<String, Vec<(String, usize)>>,
) -> Vec<(String, usize)> {
    // 由内到外收集 (变量, 创建序号):`parents[child]` 存的是子(组)的创建序号。
    let mut reversed: Vec<(String, usize)> = Vec::new();
    let mut current = var.to_string();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(current.clone());
    for _ in 0..16 {
        let Some(list) = parents.get(&current) else {
            reversed.push((
                current.clone(),
                engines.get(&current).map_or(0, |engine| engine.seq),
            ));
            break;
        };
        let mut distinct: Vec<&(String, usize)> = Vec::new();
        for entry in list {
            if !distinct.iter().any(|seen| seen.0 == entry.0) {
                distinct.push(entry);
            }
        }
        if distinct.len() != 1 {
            reversed.push((
                current.clone(),
                engines.get(&current).map_or(0, |engine| engine.seq),
            ));
            break;
        }
        let Some((parent, creation)) = distinct.first() else {
            break;
        };
        reversed.push((current.clone(), *creation));
        if !visited.insert(parent.clone()) {
            break;
        }
        current = parent.clone();
    }
    reversed.reverse();
    reversed
}

/// 中间件表达式的标识(`middleware.Auth()` → `Auth`)。
fn middleware_name(expression: &str) -> Option<String> {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return None;
    }
    let head = trimmed.split(['(', '{']).next().map_or("", str::trim);
    text::last_ident_segment(head)
}

/// 一次 `c.Abort*(...)` 的静态结论。
struct AbortSite {
    status: Option<u16>,
    /// 标记在起始行里的字节位置(`return c.Abort...` 的前缀判断用)。
    marker_start: usize,
    /// 右括号之后、同一物理行内的文本。
    tail: String,
    /// 调用结束所在的物理行下标。
    close_line: usize,
}

/// 中间件体:续体行、中止状态码、是否需要检查 aborted。
fn middleware_info(source: &str, existing: &FileFragment, file: &str, name: &str) -> MwInfo {
    let Some(node) = unique_node(existing, file, name) else {
        return MwInfo::default();
    };
    let continuation_line =
        find_needle(source, node, "c.Next()").or_else(|| find_needle(source, node, ".Next()"));
    let mut info = MwInfo {
        continuation_line,
        ..MwInfo::default()
    };
    let body = body_lines(source, node);
    for index in 0..body.len() {
        let Some(site) = abort_site(&body, index) else {
            continue;
        };
        info.abort_status = site.status;
        info.abort_requires_guard = !abort_guarded(&body, index, &site);
        break;
    }
    info
}

/// 中间件体第 `index` 行开始的 `c.Abort*(...)`(多行调用按括号配平成一条逻辑行)。
///
/// 拼成逻辑行是为了不把 `AbortWithStatusJSON(401, gin.H{\n … \n})` 的续行
/// 误当成"中止后仍然继续执行"。
fn abort_site(body: &[(u32, &str)], index: usize) -> Option<AbortSite> {
    let (_, line_text) = body.get(index)?;
    let code = code_only(line_text, CodeStyle::SlashChar);
    let (marker_start, open) = abort_open(&code)?;
    let mut buffer = code.clone();
    let mut joined = 1usize;
    while text::close_paren(&buffer, open).is_none()
        && index.saturating_add(joined) < body.len()
        && joined < 8
    {
        let (_, next) = body.get(index.saturating_add(joined))?;
        buffer.push('\n');
        buffer.push_str(&code_only(next, CodeStyle::SlashChar));
        joined = joined.saturating_add(1);
    }
    let close = text::close_paren(&buffer, open)?;
    let args = text::split_args(&buffer, open)?;
    let argument = args
        .first()
        .and_then(|(start, end)| buffer.get(*start..*end))
        .unwrap_or("")
        .trim();
    let status = if argument.is_empty() {
        None
    } else {
        status_from_http_const(argument).or_else(|| status_from_number(argument))
    };
    let newlines = buffer
        .get(..close)
        .map_or(0, |head| head.matches('\n').count());
    let tail = buffer
        .get(close.saturating_add(1)..)
        .unwrap_or("")
        .split('\n')
        .next()
        .unwrap_or("")
        .to_string();
    Some(AbortSite {
        status,
        marker_start,
        tail,
        close_line: index.saturating_add(newlines),
    })
}

/// 行内第一个真实的 `…Abort*(` 调用:(标记起点, `(` 下标)。
///
/// 词边界排除 `c.IsAborted()`、`shouldAbortHandler(...)` 这类名字里带 `Abort` 的标识符。
fn abort_open(code: &str) -> Option<(usize, usize)> {
    const MARKERS: [&str; 4] = [
        "AbortWithStatusJSON",
        "AbortWithStatus",
        "AbortWithError",
        "Abort",
    ];
    let mut best: Option<(usize, usize)> = None;
    for marker in MARKERS {
        let mut index = 0usize;
        while let Some(offset) = code.get(index..).and_then(|rest| rest.find(marker)) {
            let at = index.saturating_add(offset);
            let boundary = code
                .get(..at)
                .and_then(|head| head.chars().next_back())
                .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
            let open = text::skip_trivia(code, at.saturating_add(marker.len()));
            if boundary && code.as_bytes().get(open) == Some(&b'(') {
                if best.is_none_or(|(position, _)| at < position) {
                    best = Some((at, open));
                }
                break;
            }
            index = at.saturating_add(marker.len());
        }
    }
    best
}

/// 中止之后代码是否已被挡住:同行 `return c.Abort…`、调用后同行 `return` /
/// `IsAborted()`、下一行 `return`,或后续 `if c.IsAborted() { return }` 守卫。
fn abort_guarded(body: &[(u32, &str)], index: usize, site: &AbortSite) -> bool {
    let code = body.get(index).map_or_else(String::new, |(_, line_text)| {
        code_only(line_text, CodeStyle::SlashChar)
    });
    if code
        .get(..site.marker_start)
        .is_some_and(|prefix| contains_word(prefix, "return"))
    {
        return true;
    }
    if contains_word(&site.tail, "return") || site.tail.contains("IsAborted()") {
        return true;
    }
    for (_, line_text) in body.iter().skip(site.close_line.saturating_add(1)) {
        let next = code_only(line_text, CodeStyle::SlashChar);
        let trimmed = next.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("return") {
            return true;
        }
        break;
    }
    body.iter()
        .skip(index)
        .any(|(_, line_text)| code_only(line_text, CodeStyle::SlashChar).contains("IsAborted()"))
}

/// 文本里是否有独立单词 `word`(前后都不是标识符字符)。
fn contains_word(text_block: &str, word: &str) -> bool {
    let mut index = 0usize;
    while let Some(offset) = text_block.get(index..).and_then(|rest| rest.find(word)) {
        let at = index.saturating_add(offset);
        let before = text_block
            .get(..at)
            .and_then(|head| head.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        let after = text_block
            .get(at.saturating_add(word.len())..)
            .and_then(|tail| tail.chars().next())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if before && after {
            return true;
        }
        index = at.saturating_add(word.len());
    }
    false
}

/// 中间件函数体里的 `c.Error` / `errors.Is(err, ErrX)` 与状态码转换。
fn scan_error_mappings(
    file: &SourceFile<'_>,
    existing: &FileFragment,
    facts: &mut FlowFileFacts,
    uses: &[UseDecl],
    routes: &[RouteDecl],
) {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for decl in uses {
        names.extend(decl.names.iter().cloned());
    }
    for route in routes {
        for expression in &route.middlewares {
            if let Some(name) = middleware_name(expression) {
                names.insert(name);
            }
        }
    }
    for name in names {
        let Some(node) = unique_node(existing, file.path, &name) else {
            continue;
        };
        let body = body_lines(file.source, node);
        for (line, line_text) in &body {
            let code = code_only(line_text, CodeStyle::SlashChar);
            let Some(sentinel) = errors_is_target(&code) else {
                continue;
            };
            if let Some((status, status_line)) = status_after(&body, *line, 8) {
                facts.exception_mappings.push(ExceptionMapping {
                    endpoint_id: None,
                    handler_id: None,
                    error_type: sentinel,
                    http_status: status,
                    handler: name.clone(),
                    priority: 200,
                    global: true,
                    file: file.path.to_string(),
                    line: status_line,
                });
            }
        }
        if let Some((error_line, argument)) = body.iter().find_map(|(line, line_text)| {
            let code = code_only(line_text, CodeStyle::SlashChar);
            call_argument(&code, "c.Error").map(|arg| (*line, arg))
        }) && let Some((status, status_line)) = status_after(&body, error_line, 16)
        {
            facts.exception_mappings.push(ExceptionMapping {
                endpoint_id: None,
                handler_id: None,
                error_type: if argument.is_empty() {
                    "error".to_string()
                } else {
                    argument
                },
                http_status: status,
                handler: name.clone(),
                priority: 200,
                global: true,
                file: file.path.to_string(),
                line: status_line,
            });
        }
    }
}

/// `errors.Is(err, ErrX)` 里的哨兵错误名。
fn errors_is_target(line_text: &str) -> Option<String> {
    let at = line_text.find("errors.Is(")?;
    let open = at.saturating_add("errors.Is".len());
    let args = text::split_args(line_text, open)?;
    let sentinel = args.get(1)?;
    text::last_ident_segment(line_text.get(sentinel.0..sentinel.1)?)
}

/// `name(...)` 的第一个参数文本。
fn call_argument(line_text: &str, marker: &str) -> Option<String> {
    let at = line_text.find(marker)?;
    let open = at.saturating_add(marker.len());
    if line_text.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let args = text::split_args(line_text, open)?;
    let first = args.first()?;
    Some(
        line_text
            .get(first.0..first.1)
            .map_or_else(String::new, |arg| arg.trim().to_string()),
    )
}

/// 从 `from` 行之后 `window` 行内找第一个状态码(常量优先,数字兜底)。
fn status_after(lines: &[(u32, &str)], from: u32, window: u32) -> Option<(u16, u32)> {
    let mut number: Option<(u16, u32)> = None;
    for (line, line_text) in lines {
        if *line <= from || *line > from.saturating_add(window) {
            continue;
        }
        let code = code_only(line_text, CodeStyle::SlashChar);
        if let Some((status, _)) = statuses_in_line(&code).into_iter().next() {
            return Some((status, *line));
        }
        if number.is_none()
            && let Some(status) = numeric_status(&code)
        {
            number = Some((status, *line));
        }
    }
    number
}

/// 一行里的 `http.Status*` 常量。
fn statuses_in_line(line_text: &str) -> Vec<(u16, usize)> {
    let mut found = Vec::new();
    let mut index = 0usize;
    while let Some(offset) = line_text.get(index..).and_then(|rest| rest.find("Status")) {
        let at = index.saturating_add(offset);
        let boundary = line_text
            .get(..at)
            .and_then(|head| head.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if !boundary {
            index = at.saturating_add("Status".len());
            continue;
        }
        let after = at.saturating_add("Status".len());
        let Some((name, end)) = text::read_ident(line_text, after) else {
            index = after;
            continue;
        };
        if let Some(status) = status_from_http_const(&format!("Status{name}")) {
            found.push((status, at));
        }
        index = end;
    }
    found
}

/// `c.JSON(404, …)` / `.AbortWithStatus(401)` 里的数字状态码。
fn numeric_status(line_text: &str) -> Option<u16> {
    let mut index = 0usize;
    while let Some(offset) = line_text.get(index..).and_then(|rest| rest.find('(')) {
        let open = index.saturating_add(offset);
        let callee = line_text
            .get(..open)
            .map_or("", |head| {
                head.trim_end()
                    .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                    .next()
                    .unwrap_or("")
            })
            .to_ascii_lowercase();
        let known =
            callee.ends_with("json") || callee.ends_with("status") || callee.contains("abort");
        if known
            && let Some(args) = text::split_args(line_text, open)
            && let Some(first) = args.first()
            && let Some(status) = line_text.get(first.0..first.1).and_then(status_from_number)
        {
            return Some(status);
        }
        index = open.saturating_add(1);
    }
    None
}

/// `func NewX(...) *T` 的构造类型表。
fn constructor_returns(source: &str) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (_, line_text) in text::lines(source) {
        let trimmed = line_text.trim_start();
        let Some(rest) = trimmed.strip_prefix("func ") else {
            continue;
        };
        let Some((name, end)) = text::read_ident(rest, 0) else {
            continue;
        };
        if !name.starts_with("New") {
            continue;
        }
        let open = text::skip_trivia(rest, end);
        if rest.as_bytes().get(open) != Some(&b'(') {
            continue;
        }
        let Some(close) = text::close_paren(rest, open) else {
            continue;
        };
        let tail = rest.get(close + 1..).unwrap_or("").trim();
        let ret = tail.split(['{', '\n']).next().map_or("", str::trim);
        if ret.is_empty() || ret.starts_with('(') || ret.starts_with('{') {
            continue;
        }
        let ret = ret.strip_prefix('*').map_or(ret, str::trim);
        map.entry(name.to_string())
            .or_insert_with(|| ret.to_string());
    }
    map
}

/// `v1 := gin.Default()` 的接收变量名。
fn let_var(line_text: &str) -> Option<String> {
    let head = line_text.split(":=").next().unwrap_or(line_text);
    let head = head.split('=').next().unwrap_or(head);
    let var = head.trim();
    text::is_ident(var).then(|| var.to_string())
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
    text::is_ident(var).then(|| var.to_string())
}
