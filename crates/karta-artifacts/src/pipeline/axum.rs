//! Rust Axum / Tower 请求管道静态还原。
//!
//! 本文件包含:
//! - [`scan`] —扫描 `.route`/`.nest`/`.layer`/`.route_layer`/`ServiceBuilder`/`.with_state`;
//! - [`RouteDecl`]/[`NestDecl`]/[`LayerDecl`] —单文件路由、嵌套与中间件声明;
//! - [`LayerSpec`] —一条中间件(标签、续体行、错误处理标记、状态码);
//! - [`layer_spec`] —中间件表达式 → 标签/续体/状态码(`middleware::from_fn*`、
//!   `HandleErrorLayer::new`、`TraceLayer` 等);
//! - [`scan_into_response`] —`impl IntoResponse` 里的状态码分支 → 异常映射;
//! - [`statuses_in_text`] —`StatusCode::NAME` / `StatusCode::from_u16(N)` 归一;
//! - [`is_axum_source`] —框架证据门禁(没有 axum/tower 痕迹的文件不采集管道事实)。
//!
//! 语义依据 Axum/Tower 的真实执行顺序:
//! - 同一 Router 上后调用的 `.layer()` 在外层(反转洋葱序);`ServiceBuilder::new()
//!   .layer(a).layer(b)`/`tower::ServiceBuilder::new()…` 是正序(`a` 外、`b` 内),
//!   构造与 `.layer` 之间的 `.timeout(…)`/`.load_shed()` 等组合方法不进层栈;
//! - `.layer()` 与 `.route_layer()` 都只包住**调用时已经注册**的路由(之后 `route`
//!   注册的路由不被包裹);两者的洋葱序都按声明逆序,`layer` 还会包住 404/405
//!   (`route_layer` 不会),所以同一 Router 上二者按调用先后统一反转,不按类型分组;
//! - 二者进**同一个** `PreRouting` 槽(见 [`PRE_SLOT`]):`route_layer` 的差别用
//!   `matched_routes_only`/`MiddlewareScope::Route` 表达,避免"先按槽位、再按 order"
//!   的消费方把交错声明重排成假洋葱;
//! - 嵌套 router 的中间件沿祖先链由外到内;出栈阶段逐层反转;
//! - `with_state` 是状态注入绑定,`HandleErrorLayer`/`IntoResponse` 是错误到状态码的映射;
//! - 没有 axum/tower 证据的文件里 `.layer(...)`/`.with_state(...)` 是普通业务方法,
//!   一律不采集(否则会以 `Global` 作用域污染全仓端点)。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::{FileFragment, SourceFile, http_endpoint_id};
use karta_model::{
    DiBinding, ExceptionMapping, FlowFileFacts, MiddlewareScope, Node, PipelineSlot,
};

use super::common::{
    CodeStyle, MiddlewareSpec, body_lines, brace_delta, code_only, find_needle, path_literal,
    status_from_http_const, status_from_number, unique_node,
};
use crate::contracts::prefix::{Prefix, Prefixes};
use crate::support::methods::{join_path, standard_method};
use crate::support::text;

/// 一条 Axum `route` 声明。
#[derive(Debug, Clone)]
struct RouteDecl {
    /// 注册所在的 router 变量(链式变量或接收者)。
    var: String,
    /// 全文件递增的调用序号(同一行多个调用也严格有序)。
    seq: usize,
    path: String,
    methods: Vec<String>,
}

/// 一条 `.nest`/`.merge` 声明。
#[derive(Debug, Clone)]
struct NestDecl {
    parent: String,
    child: String,
    seq: usize,
}

/// 中间件的挂载方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LayerKind {
    /// `.layer(...)`:包住整个 Router,路由未命中也执行。
    Router,
    /// `.route_layer(...)`:只包住此前已注册的路由。
    Route,
}

/// 一条中间件规格。
#[derive(Debug, Clone, PartialEq, Eq)]
struct LayerSpec {
    label: String,
    line: u32,
    continuation_line: Option<u32>,
    statuses: Vec<u16>,
}

/// 一条 `.layer`/`.route_layer` 声明(`ServiceBuilder` 展开后可能含多条规格)。
#[derive(Debug, Clone)]
struct LayerDecl {
    var: String,
    kind: LayerKind,
    seq: usize,
    specs: Vec<LayerSpec>,
}

/// 一个端点在本文件里的注册位置。
#[derive(Debug, Clone)]
struct EndpointRef {
    id: String,
    /// 在该 router 下"生效"的注册序号(子路由取挂载点的序号)。
    seq: usize,
}

/// 扫描一个 Rust 文件的 Axum/Tower 请求管道事实。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment, facts: &mut FlowFileFacts) {
    if !is_axum_source(file.source) {
        return;
    }
    let mut prefixes = Prefixes::default();
    let mut routes: Vec<RouteDecl> = Vec::new();
    let mut nests: Vec<NestDecl> = Vec::new();
    let mut layers: Vec<LayerDecl> = Vec::new();
    let mut builders: BTreeMap<String, Vec<LayerSpec>> = BTreeMap::new();
    let mut router_vars: BTreeSet<String> = BTreeSet::new();
    let mut router_chain: Option<String> = None;
    let mut builder_chain: Option<String> = None;
    let mut seq = 0usize;

    for (base, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        let starts_with_dot = trimmed.starts_with('.');
        let binding = let_var(&line_text);
        if creates_router(&line_text) {
            router_chain = binding.clone();
            if let Some(var) = router_chain.clone() {
                router_vars.insert(var);
            }
            builder_chain = None;
        } else if binds_service_builder(&line_text) && binding.is_some() {
            // `let builder = ServiceBuilder::new()…`:右侧确实是 builder 链。
            builder_chain = binding;
            router_chain = None;
        } else if binding.is_some() && rebinds_router_chain(&line_text) {
            // `let app = app.layer(ServiceBuilder::new()…)` 重绑定的仍是同一个 router,
            // 不能因为右侧出现 `ServiceBuilder`(内联层栈)就把 router 变量丢掉。
            router_chain = binding.clone();
            if let Some(var) = binding {
                router_vars.insert(var);
            }
            builder_chain = None;
        } else if continues_bare_chain(&line_text, router_chain.as_deref()) {
            // `app` 单独一行、下一行才是 `.with_state(…)`:链没断,router 变量不变。
        } else if !starts_with_dot && !trimmed.is_empty() {
            router_chain = None;
            builder_chain = None;
        }
        if let Some((var, target)) = rust_let_call(&line_text) {
            prefixes.set_alias(&var, &target);
        }
        // 内联 `ServiceBuilder::new().layer(a).layer(b)` 里的 `.layer` 属于外层
        // `.layer(...)` 的参数,不能当成 Router 上的独立声明重复采集。
        let mut skip_until = 0usize;
        for call in text::calls(&line_text) {
            seq = seq.saturating_add(1);
            if call.open < skip_until {
                continue;
            }
            let var = call
                .receiver_tail()
                .map(str::to_string)
                .or_else(|| router_chain.clone())
                .unwrap_or_default();
            let Some(args) = text::split_args(&line_text, call.open) else {
                continue;
            };
            match call.name.as_str() {
                "route" => route_decl(&mut routes, &line_text, base, seq, &var, &args),
                "nest" => {
                    let Some(child_span) = args.get(1).copied() else {
                        continue;
                    };
                    let child_text = line_text.get(child_span.0..child_span.1).unwrap_or("");
                    let Some(child) = text::last_ident_segment(child_text) else {
                        continue;
                    };
                    let prefix = args
                        .first()
                        .and_then(|span| path_literal(&line_text, base, *span))
                        .map_or(Prefix::Unknown, |(path, _)| Prefix::Static(path));
                    prefixes.add_nest(&var, &child, prefix);
                    router_vars.insert(child.clone());
                    nests.push(NestDecl {
                        parent: var,
                        child,
                        seq,
                    });
                }
                "merge" => {
                    let Some(child_span) = args.first().copied() else {
                        continue;
                    };
                    let child_text = line_text.get(child_span.0..child_span.1).unwrap_or("");
                    let Some(child) = text::last_ident_segment(child_text) else {
                        continue;
                    };
                    let prefix = Prefix::Static(String::new());
                    prefixes.add_nest(&var, &child, prefix);
                    router_vars.insert(child.clone());
                    nests.push(NestDecl {
                        parent: var,
                        child,
                        seq,
                    });
                }
                "layer" | "route_layer" => {
                    let Some(span) = args.first().copied() else {
                        continue;
                    };
                    let arg = line_text.get(span.0..span.1).unwrap_or("").trim();
                    let kind = if call.name == "route_layer" {
                        LayerKind::Route
                    } else {
                        LayerKind::Router
                    };
                    // ServiceBuilder 自身的链:`let b = ServiceBuilder::new().layer(a).layer(b)`。
                    let builder_call = call.name == "layer"
                        && builder_chain.is_some()
                        && call.receiver_tail().is_none();
                    if builder_call {
                        if let Some(name) = builder_chain.clone() {
                            let specs = resolve_layer_specs(
                                arg,
                                base,
                                existing,
                                file.path,
                                file.source,
                                &builders,
                                facts,
                            );
                            builders.entry(name).or_default().extend(specs);
                        }
                        continue;
                    }
                    let specs = match builders.get(arg) {
                        Some(builder) => builder.clone(),
                        None => {
                            if service_builder_layers(arg).is_some()
                                && let Some(close) = text::close_paren(&line_text, call.open)
                            {
                                skip_until = close.saturating_add(1);
                            }
                            resolve_layer_specs(
                                arg,
                                base,
                                existing,
                                file.path,
                                file.source,
                                &builders,
                                facts,
                            )
                        }
                    };
                    layers.push(LayerDecl {
                        var,
                        kind,
                        seq,
                        specs,
                    });
                }
                "with_state" => {
                    let Some(span) = args.first().copied() else {
                        continue;
                    };
                    let expression = line_text.get(span.0..span.1).unwrap_or("").trim();
                    let Some(implementation) = state_type(expression) else {
                        continue;
                    };
                    facts.di_bindings.push(DiBinding {
                        interface: "State".to_string(),
                        implementation,
                        qualifier: (!var.is_empty()).then(|| format!("router:{var}")),
                        framework: "axum".to_string(),
                        file: file.path.to_string(),
                        line: base,
                        primary: false,
                        self_invocation: false,
                    });
                }
                _ => {}
            }
        }
    }

    scan_into_response(file, facts);
    emit_layers(
        file,
        facts,
        &prefixes,
        &nests,
        &routes,
        &layers,
        &router_vars,
    );
}

/// 文件是否真的是 Axum/Tower 应用(框架证据门禁)。
///
/// 只看代码(注释与字符串已遮蔽):`use axum`/`axum::`/`tower::`/`tower_http`、
/// `Router::new`、`ServiceBuilder::new`、`route_layer`、`IntoResponse` 等任一出现即放行。
/// 没有证据的文件里 `.layer(...)`/`.with_state(...)` 是普通业务方法调用。
fn is_axum_source(source: &str) -> bool {
    const EVIDENCE: [&str; 11] = [
        "axum::",
        "use axum",
        "axum_extra",
        "tower::",
        "use tower",
        "tower_http",
        "ServiceBuilder::new",
        "Router::new",
        "Router::<",
        "route_layer",
        "IntoResponse",
    ];
    for (_, line_text) in text::logical_lines(source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        let code = code_only(&line_text, CodeStyle::SlashChar);
        if EVIDENCE.iter().any(|marker| code.contains(marker)) {
            return true;
        }
    }
    false
}

/// 行内是否创建 Router(容忍 `Router::<AppState>::new()` 显式状态参数)。
fn creates_router(line_text: &str) -> bool {
    line_text.contains("Router::new") || line_text.contains("Router::<")
}

/// 行首就是 router 变量本身(`app` 单独一行,下一行才是 `.with_state(…)`):
/// rustfmt 拆行不代表链断开。
fn continues_bare_chain(line_text: &str, router: Option<&str>) -> bool {
    let Some(router) = router else {
        return false;
    };
    let trimmed = line_text.trim();
    let trimmed = trimmed.trim_end_matches(';').trim_end();
    trimmed == router
}

/// `let <var> = …` 的右侧表达式(去掉 `mut`/类型标注)。
fn let_rhs(line_text: &str) -> Option<&str> {
    let at = line_text.find("let ")?;
    let (_, index) = let_binding(line_text, at + 4)?;
    let rest = line_text.get(index..)?;
    let equal = rest.find('=')?;
    let annotation = rest.get(..equal).unwrap_or("");
    if annotation.contains(';') || annotation.contains('(') {
        return None;
    }
    rest.get(equal.saturating_add(1)..).map(str::trim_start)
}

/// 右侧表达式是否以 `ServiceBuilder` 构造开头(`let builder = tower::ServiceBuilder::new()`)。
///
/// `let app = app.layer(ServiceBuilder::new()…)` 的右侧是 router 调用,不是 builder 链。
fn binds_service_builder(line_text: &str) -> bool {
    let_rhs(line_text).is_some_and(|rhs| service_builder_head_end(rhs).is_some())
}

/// `let app = app.<router 方法>(…)` 或 `let app = app`(rustfmt 把长链拆行):同一个
/// router 变量上的重绑定。
fn rebinds_router_chain(line_text: &str) -> bool {
    const METHODS: [&str; 8] = [
        "layer",
        "route_layer",
        "route",
        "nest",
        "merge",
        "with_state",
        "fallback",
        "fallback_service",
    ];
    let Some(var) = let_var(line_text) else {
        return false;
    };
    let Some(rhs) = let_rhs(line_text) else {
        return false;
    };
    let Some((receiver, after)) = text::read_ident(rhs, 0) else {
        return false;
    };
    if receiver != var {
        return false;
    }
    // `let app = app` 是拆行链的开头,下一行的 `.layer(…)` 还属于这个 router。
    let rest = rhs.get(after..).unwrap_or("").trim_start();
    let rest = rest.trim_end_matches(';').trim_end();
    if rest.is_empty() {
        return true;
    }
    let Some(after_dot) = rest.strip_prefix('.') else {
        return false;
    };
    let Some((method, _)) = text::read_ident(after_dot, 0) else {
        return false;
    };
    METHODS.contains(&method)
}

/// 记录一条 `.route` 声明。
fn route_decl(
    routes: &mut Vec<RouteDecl>,
    line_text: &str,
    base: u32,
    seq: usize,
    var: &str,
    args: &[(usize, usize)],
) {
    let Some(span) = args.first().copied() else {
        return;
    };
    let Some((path, _line)) = path_literal(line_text, base, span) else {
        return;
    };
    let Some(handler_span) = args.get(1).copied() else {
        return;
    };
    let handler_text = line_text.get(handler_span.0..handler_span.1).unwrap_or("");
    let mut methods = Vec::new();
    for handler_call in text::calls(handler_text) {
        if handler_call.depth != 0 {
            continue;
        }
        if let Some(method) = standard_method(&handler_call.name) {
            methods.push(method.to_string());
        }
    }
    if methods.is_empty() {
        return;
    }
    routes.push(RouteDecl {
        var: var.to_string(),
        seq,
        path,
        methods,
    });
}

/// 把本文件的中间件声明按端点洋葱序落成绑定。
fn emit_layers(
    file: &SourceFile<'_>,
    facts: &mut FlowFileFacts,
    prefixes: &Prefixes,
    nests: &[NestDecl],
    routes: &[RouteDecl],
    layers: &[LayerDecl],
    router_vars: &BTreeSet<String>,
) {
    let mut own: BTreeMap<String, Vec<EndpointRef>> = BTreeMap::new();
    let mut owner_of_endpoint: BTreeMap<String, String> = BTreeMap::new();
    for route in routes {
        let Some(prefix) = prefixes.of(&route.var).value().map(str::to_string) else {
            continue;
        };
        let full = join_path(&prefix, &route.path);
        for method in &route.methods {
            let Some(id) = http_endpoint_id(method, &full) else {
                continue;
            };
            own.entry(route.var.clone()).or_default().push(EndpointRef {
                id: id.clone(),
                seq: route.seq,
            });
            owner_of_endpoint
                .entry(id)
                .or_insert_with(|| route.var.clone());
        }
    }
    let mut children: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    let mut parents: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    for nest in nests {
        children
            .entry(nest.parent.clone())
            .or_default()
            .push((nest.child.clone(), nest.seq));
        parents
            .entry(nest.child.clone())
            .or_default()
            .push((nest.parent.clone(), nest.seq));
    }

    // 每个端点:沿祖先链由外到内收集适用的中间件,再统一编号。
    for (endpoint_id, owner) in &owner_of_endpoint {
        let chain = router_chain(owner, &parents);
        let mut stack: Vec<(LayerSpec, LayerKind)> = Vec::new();
        let mut seen: BTreeSet<(String, u32, LayerKind)> = BTreeSet::new();
        for var in &chain {
            let entries = entries_of(var, &own, &children);
            let Some(registered) = entries.get(endpoint_id).copied() else {
                continue;
            };
            for (spec, decl_seq, kind) in decls_in_onion_order(var, layers) {
                // `.layer()` 与 `.route_layer()` 都只包住声明时已注册的路由:
                // 之后才 `route` 注册的端点不经过这一层。
                if registered > decl_seq {
                    continue;
                }
                if seen.insert((spec.label.clone(), spec.line, kind)) {
                    stack.push((spec, kind));
                }
            }
        }
        emit_stack(facts, file.path, Some(endpoint_id.as_str()), &stack);
    }

    // 本文件解析不出端点的 router:保留"全局/路由级"事实,交由装配阶段决定。
    // 只认真正的 router 变量(本文件 `Router::new` 出来的、被 nest/merge 的父子),
    // 其它对象上的同名 `.layer(...)` 不是 Axum 中间件,不能落成 Global 事实。
    let nest_parents: BTreeSet<&str> = nests.iter().map(|nest| nest.parent.as_str()).collect();
    let mut vars: BTreeSet<&str> = BTreeSet::new();
    for decl in layers {
        if router_vars.contains(&decl.var) || nest_parents.contains(decl.var.as_str()) {
            vars.insert(decl.var.as_str());
        }
    }
    for var in vars {
        let entries = entries_of(var, &own, &children);
        if !entries.is_empty() {
            continue;
        }
        let mut seen: BTreeSet<(String, u32, LayerKind)> = BTreeSet::new();
        let stack: Vec<(LayerSpec, LayerKind)> = decls_in_onion_order(var, layers)
            .into_iter()
            .filter_map(|(spec, _seq, kind)| {
                seen.insert((spec.label.clone(), spec.line, kind))
                    .then_some((spec, kind))
            })
            .collect();
        emit_stack(facts, file.path, None, &stack);
    }
}

/// 一个 router 变量上按"由外到内"展开的中间件声明。
///
/// `layer` 与 `route_layer` 都是"调用时包裹已注册路由":后声明的在外层,
/// 两者的相对顺序就是声明先后,不能按类型分组;出栈阶段由调用方整体反转。
fn decls_in_onion_order(var: &str, layers: &[LayerDecl]) -> Vec<(LayerSpec, usize, LayerKind)> {
    let mut decls: Vec<&LayerDecl> = layers.iter().filter(|decl| decl.var == var).collect();
    decls.sort_by_key(|decl| std::cmp::Reverse(decl.seq));
    let mut ordered: Vec<(LayerSpec, usize, LayerKind)> = Vec::new();
    for decl in decls {
        for spec in &decl.specs {
            ordered.push((spec.clone(), decl.seq, decl.kind));
        }
    }
    ordered
}

/// 本 router(含嵌套子路由)下所有端点的"注册序号"。
fn entries_of(
    var: &str,
    own: &BTreeMap<String, Vec<EndpointRef>>,
    children: &BTreeMap<String, Vec<(String, usize)>>,
) -> BTreeMap<String, usize> {
    let mut entries: BTreeMap<String, usize> = BTreeMap::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    collect_entries(var, own, children, None, 0, &mut visited, &mut entries);
    entries
}

/// 递归收集 router 子树里的端点。
fn collect_entries(
    var: &str,
    own: &BTreeMap<String, Vec<EndpointRef>>,
    children: &BTreeMap<String, Vec<(String, usize)>>,
    inherited: Option<usize>,
    depth: usize,
    visited: &mut BTreeSet<String>,
    out: &mut BTreeMap<String, usize>,
) {
    if depth > 16 || !visited.insert(var.to_string()) {
        return;
    }
    if let Some(list) = own.get(var) {
        for entry in list {
            let seq = inherited.unwrap_or(entry.seq);
            out.entry(entry.id.clone()).or_insert(seq);
        }
    }
    if let Some(list) = children.get(var) {
        for (child, seq) in list {
            let next = inherited.map_or(*seq, |current| current.max(*seq));
            collect_entries(child, own, children, Some(next), depth + 1, visited, out);
        }
    }
}

/// 从最外层祖先到 `var` 的 router 变量链(父级多义时停止,不猜)。
fn router_chain(var: &str, parents: &BTreeMap<String, Vec<(String, usize)>>) -> Vec<String> {
    let mut chain: Vec<String> = vec![var.to_string()];
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(var.to_string());
    let mut current = var.to_string();
    for _ in 0..16 {
        let Some(list) = parents.get(&current) else {
            break;
        };
        let mut distinct: Vec<&String> = Vec::new();
        for (parent, _) in list {
            if !distinct.contains(&parent) {
                distinct.push(parent);
            }
        }
        if distinct.len() != 1 {
            break;
        }
        let Some(parent) = distinct.first() else {
            break;
        };
        if !visited.insert((*parent).clone()) {
            break;
        }
        chain.push((*parent).clone());
        current = (*parent).clone();
    }
    chain.reverse();
    chain
}

/// Axum/Tower 中间件统一落在入栈槽位:两种挂载方式(Axum 的 `.layer`/`.route_layer`)
/// 在真实执行里都是路由匹配前后同一段塔式包裹,差别只在"路由未命中时是否执行",
/// 由 `matched_routes_only`/`MiddlewareScope` 表达。拆成两个槽位会让"先按槽位、
/// 再按 order"的消费方把交错的声明顺序重排成假洋葱。
const PRE_SLOT: PipelineSlot = PipelineSlot::PreRouting;

/// 落一条中间件的入栈/出栈绑定(按洋葱序编号)。
///
/// 入栈槽位**不按** `layer`/`route_layer` 分叉:`route_layer` 只是"不参与 404/405",
/// 这一差别已经由 `matched_routes_only` 与 `MiddlewareScope::Route` 表达。若把两者
/// 分别派进 `PreRouting`/`PreGuard`,`ordered_pipeline_steps` 这类"先按槽位、再按
/// `order`"的消费方会把交错声明(外层是 `route_layer`、内层是 `layer`)按槽位重排,
/// 真实的洋葱包裹顺序就被反转了。统一落在 [`PRE_SLOT`]、只用 `order` 排序,
/// 入栈正序(外→内)与出栈逆序(内→外)才真正对称。
fn emit_stack(
    facts: &mut FlowFileFacts,
    file: &str,
    endpoint_id: Option<&str>,
    stack: &[(LayerSpec, LayerKind)],
) {
    let total = i32::try_from(stack.len()).unwrap_or(i32::MAX);
    for (index, (spec, kind)) in stack.iter().enumerate() {
        let index = i32::try_from(index).unwrap_or(i32::MAX - 1);
        let pre_order = index.saturating_add(1);
        let post_order = total.saturating_sub(index).max(1);
        let scope = match kind {
            LayerKind::Router => MiddlewareScope::Router,
            LayerKind::Route => MiddlewareScope::Route,
        };
        let global = endpoint_id.is_none() && *kind == LayerKind::Router;
        let scope = if global {
            MiddlewareScope::Global
        } else {
            scope
        };
        let mut pre = MiddlewareSpec::new("axum", spec.label.clone(), PRE_SLOT, spec.line)
            .order(pre_order)
            .scope(scope)
            .endpoint(endpoint_id.map(str::to_string))
            .continuation(spec.continuation_line)
            .abort(first_error_status(&spec.statuses), false);
        if *kind == LayerKind::Route {
            pre = pre.matched_routes_only();
        }
        facts.middlewares.push(pre.into_binding(file, "pre"));

        let mut post = MiddlewareSpec::new(
            "axum",
            spec.label.clone(),
            PipelineSlot::PostTransform,
            spec.line,
        )
        .order(post_order)
        .scope(scope)
        .endpoint(endpoint_id.map(str::to_string))
        .continuation(spec.continuation_line);
        if *kind == LayerKind::Route {
            post = post.matched_routes_only();
        }
        facts.middlewares.push(post.into_binding(file, "post"));
    }
}

/// 中间件体里第一个 4xx/5xx 状态码(作为中止提示)。
fn first_error_status(statuses: &[u16]) -> Option<u16> {
    statuses
        .iter()
        .copied()
        .find(|status| (400..=599).contains(status))
}

/// 中间件表达式 → 规格。
///
/// `ServiceBuilder::new().layer(a).layer(b)` 展开成 `[a, b]`(外层在前),
/// 不生成假 `ServiceBuilder` 层;其它表达式整体当作一层。
fn resolve_layer_specs(
    expression: &str,
    line: u32,
    existing: &FileFragment,
    file: &str,
    source: &str,
    builders: &BTreeMap<String, Vec<LayerSpec>>,
    facts: &mut FlowFileFacts,
) -> Vec<LayerSpec> {
    // 嵌套 `ServiceBuilder` 变量(`.layer(inner)`):按已展开的层栈内联,
    // 不能当成名字叫 inner 的假中间件。
    if let Some(builder) = builders.get(expression.trim()) {
        return builder.clone();
    }
    let Some(args) = service_builder_layers(expression) else {
        return vec![layer_spec(expression, line, existing, file, source, facts)];
    };
    let mut specs = Vec::new();
    for arg in args {
        specs.extend(resolve_layer_specs(
            arg, line, existing, file, source, builders, facts,
        ));
    }
    specs
}

/// `ServiceBuilder::new().layer(a).layer(b)` → `[a, b]`(外层在前)。
///
/// 支持真实写法里的三种修饰:
/// - 带模块路径的构造:`tower::ServiceBuilder::new()`、`::tower::ServiceBuilder::<S>::new()`;
/// - 构造与 `.layer` 之间的非层组合方法(`.timeout(…)`、`.concurrency_limit(…)`、
///   `.load_shed()` 等),它们既不是中间件,也不能让后面的 `.layer` 掉出识别范围;
/// - `.layer`/`.option_layer` 交错出现,按声明正序展开(先 `.layer` 的在外层)。
///
/// 不是 `ServiceBuilder` 形态返回 `None`;空 builder 返回 `Some([])`。
fn service_builder_layers(expression: &str) -> Option<Vec<&str>> {
    let trimmed = expression.trim();
    let mut cursor = service_builder_head_end(trimmed)?;
    let mut args: Vec<&str> = Vec::new();
    loop {
        let rest = trimmed.get(cursor..)?.trim_start();
        let Some(after_dot) = rest.strip_prefix('.') else {
            break;
        };
        let name_start = trimmed.len().saturating_sub(after_dot.len());
        let Some((name, after_name)) = text::read_ident(trimmed, name_start) else {
            break;
        };
        let open = text::skip_trivia(trimmed, after_name);
        if trimmed.as_bytes().get(open) != Some(&b'(') {
            break;
        }
        let Some(close) = text::close_paren(trimmed, open) else {
            break;
        };
        if matches!(name, "layer" | "option_layer") {
            let spans = text::split_args(trimmed, open)?;
            // `.layer(a)` 只接受单参数;多参数说明是别的同名方法,整体放弃展开。
            let [(arg_start, arg_end)] = spans.as_slice() else {
                return None;
            };
            args.push(trimmed.get(*arg_start..*arg_end)?);
        } else if !BUILDER_COMBINATORS.contains(&name) {
            // 不认识的调用:保守停在已识别的层栈上,不再猜后面的层。
            break;
        }
        cursor = close.saturating_add(1);
    }
    Some(args)
}

/// `ServiceBuilder` 上不改动层栈的组合方法(既不是中间件,也不截断 `.layer` 链)。
const BUILDER_COMBINATORS: [&str; 14] = [
    "timeout",
    "concurrency_limit",
    "concurrency_limit_per_connection",
    "load_shed",
    "rate_limit",
    "buffer",
    "retry",
    "map_request",
    "map_response",
    "map_err",
    "map_result",
    "then",
    "service",
    "check_service",
];

/// `ServiceBuilder::new()`(可带 `tower::` 这类模块路径与显式泛型)的结束下标。
fn service_builder_head_end(text: &str) -> Option<usize> {
    const NAME: &str = "ServiceBuilder";
    let at = text.find(NAME)?;
    // 名字前只能是空或模块路径:`tower::`、`::tower_a::`、`crate::tower::` 都合法。
    let prefix = text.get(..at)?;
    if !(prefix.is_empty() || prefix.ends_with("::")) {
        return None;
    }
    let path = prefix
        .trim_start_matches("::")
        .trim_end_matches("::")
        .trim_end();
    if !path.is_empty() && !path.split("::").all(text::is_ident) {
        return None;
    }
    let mut cursor = at.saturating_add(NAME.len());
    if text.as_bytes().get(cursor) == Some(&b':')
        && text.as_bytes().get(cursor.saturating_add(1)) == Some(&b':')
        && text.as_bytes().get(cursor.saturating_add(2)) == Some(&b'<')
    {
        cursor = text::skip_generic_args(text, cursor.saturating_add(2))?;
    }
    let rest = text.get(cursor..)?.trim_start();
    let after = rest
        .strip_prefix("::new()")
        .or_else(|| rest.strip_prefix("::default()"))?;
    Some(text.len().saturating_sub(after.len()))
}

/// 中间件表达式 → 规格。
fn layer_spec(
    expression: &str,
    line: u32,
    existing: &FileFragment,
    file: &str,
    source: &str,
    facts: &mut FlowFileFacts,
) -> LayerSpec {
    let mut label = head_label(expression);
    let mut handler: Option<String> = None;
    let mut error_handler = false;
    if let Some(args) = call_args(expression, "middleware::from_fn_with_state") {
        handler = args.get(1).and_then(|arg| text::last_ident_segment(arg));
        label = format!(
            "from_fn_with_state({})",
            handler.as_deref().unwrap_or_default()
        );
    } else if let Some(args) = call_args(expression, "middleware::from_fn") {
        handler = args.first().and_then(|arg| text::last_ident_segment(arg));
        label = format!("from_fn({})", handler.as_deref().unwrap_or_default());
    } else if let Some(args) = call_args(expression, "HandleErrorLayer::new")
        .or_else(|| call_args(expression, "handle_error"))
    {
        error_handler = true;
        handler = args.first().and_then(|arg| text::last_ident_segment(arg));
        label = format!("handle_error({})", handler.as_deref().unwrap_or_default());
    }
    let node = handler
        .as_deref()
        .and_then(|name| unique_node(existing, file, name));
    let continuation_line = node.and_then(|node| find_needle(source, node, "next.run"));
    let statuses = node.map_or_else(Vec::new, |node| statuses_in_node(source, node));
    if error_handler && let Some(name) = handler.as_deref() {
        for status in &statuses {
            facts.exception_mappings.push(ExceptionMapping {
                endpoint_id: None,
                handler_id: None,
                error_type: "tower::BoxError".to_string(),
                http_status: *status,
                handler: name.to_string(),
                priority: 250,
                global: true,
                file: file.to_string(),
                line,
            });
        }
    }
    LayerSpec {
        label,
        line,
        continuation_line,
        statuses,
    }
}

/// 中间件表达式的可读标签(`TraceLayer::new_for_http()` → `TraceLayer`)。
fn head_label(expression: &str) -> String {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return "layer".to_string();
    }
    if trimmed.starts_with('|') || trimmed.starts_with("move |") {
        return "closure".to_string();
    }
    let head = trimmed.split(['(', '{', '|']).next().map_or("", str::trim);
    if head.is_empty() {
        return "closure".to_string();
    }
    let mut chosen: Option<&str> = None;
    for segment in head.split("::") {
        let segment = segment.trim();
        if segment.chars().next().is_some_and(|ch| ch.is_uppercase()) {
            chosen = Some(segment);
        }
    }
    chosen
        .or_else(|| head.rsplit("::").next())
        .unwrap_or(head)
        .to_string()
}

/// `name(args...)` 的顶层参数文本;名字不匹配或括号不闭合返回 `None`。
fn call_args<'a>(expression: &'a str, name: &str) -> Option<Vec<&'a str>> {
    let trimmed = expression.trim();
    let rest = trimmed.strip_prefix(name)?;
    let open = rest.find('(')?;
    if !rest.get(..open).is_some_and(|head| head.trim().is_empty()) {
        return None;
    }
    let spans = text::split_args(rest, open)?;
    Some(
        spans
            .into_iter()
            .filter_map(|(start, end)| rest.get(start..end))
            .collect(),
    )
}

/// `.with_state(...)` 注入的状态类型(`AppState::new()` → `AppState`)。
fn state_type(expression: &str) -> Option<String> {
    let text = expression.trim().trim_start_matches(['&', '*']).trim();
    let text = text.strip_prefix("mut ").map_or(text, str::trim);
    if text.is_empty() {
        return None;
    }
    let full_head = text.split(['(', '{', '[']).next().map_or("", str::trim);
    if full_head.is_empty() {
        return None;
    }
    let base = full_head.split("::").next().map_or(full_head, str::trim);
    if matches!(base, "Arc" | "Box" | "Rc")
        && let Some(inner) = call_args(text, full_head).and_then(|args| args.first().copied())
        && let Some(inner) = state_type(inner)
    {
        return Some(inner);
    }
    let head = full_head
        .trim_end_matches("::new")
        .trim_end_matches("::default")
        .trim_end_matches("::from")
        .trim();
    let name = head.rsplit("::").next().map_or(head, str::trim);
    (text::is_ident(name) && !name.is_empty()).then(|| name.to_string())
}

/// `let <var> = <function>(…)` 的变量名与函数名(路由别名)。
fn rust_let_call(line_text: &str) -> Option<(String, String)> {
    let at = line_text.find("let ")?;
    let (var, index) = let_binding(line_text, at + 4)?;
    let rest = line_text.get(index..)?;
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

/// `let <var> = …` 的变量名(容忍 `mut` 与类型标注)。
fn let_var(line_text: &str) -> Option<String> {
    let at = line_text.find("let ")?;
    let (name, index) = let_binding(line_text, at + 4)?;
    let rest = line_text.get(index..)?;
    let equal = rest.find('=')?;
    let annotation = rest.get(..equal).unwrap_or("");
    if annotation.contains(';') || annotation.contains('(') {
        return None;
    }
    Some(name.to_string())
}

/// 读取 `let` 绑定名,返回(名字, `mut` 与类型标注之后的字节下标)。
///
/// `let mut app = Router::new()` 的变量名是 `app` 而不是 `mut`。
fn let_binding(line_text: &str, start: usize) -> Option<(&str, usize)> {
    let mut index = text::skip_trivia(line_text, start);
    // `mut` 在变量名之前,必须先跳过再读名字。
    if line_text
        .get(index..)
        .is_some_and(|rest| rest.starts_with("mut "))
    {
        index = text::skip_trivia(line_text, index.saturating_add(4));
    }
    let (name, end) = text::read_ident(line_text, index)?;
    Some((name, text::skip_trivia(line_text, end)))
}

/// 文本里出现的状态码(`StatusCode::NOT_FOUND` / `StatusCode::from_u16(404)` /
/// 元组首元素的 `(429, …)`)。
///
/// 只看代码:注释与字符串先被遮蔽;三位数字还必须是"响应构造"上下文,
/// `Duration::from_millis(500)`、`SocketAddr::from(([0, 0, 0, 0], 443))`、
/// `const PORT: u16 = 443` 这类普通数字不会被当成 HTTP 状态码。
fn statuses_in_text(line_text: &str) -> Vec<u16> {
    let code = code_only(line_text, CodeStyle::SlashChar);
    let mut found = Vec::new();
    let mut index = 0usize;
    while let Some(offset) = code.get(index..).and_then(|rest| rest.find("StatusCode::")) {
        let at = index.saturating_add(offset);
        let after = at.saturating_add("StatusCode::".len());
        let Some((name, end)) = text::read_ident(&code, after) else {
            index = after;
            continue;
        };
        if name == "from_u16" {
            let inner = code
                .get(end..)
                .and_then(|rest| rest.split_once('('))
                .map(|(_, inner)| inner);
            if let Some(status) =
                inner.and_then(|inner| status_from_number(inner.split(')').next().unwrap_or("")))
            {
                found.push(status);
            }
        } else if let Some(status) = status_from_http_const(name) {
            found.push(status);
        }
        index = end;
    }
    found.extend(numeric_statuses(&code));
    found
}

/// 代码文本里的三位 HTTP 状态码字面量(只认响应构造上下文)。
fn numeric_statuses(code: &str) -> Vec<u16> {
    let mut found = Vec::new();
    let mut index = 0usize;
    while index < code.len() {
        let Some(ch) = code.get(index..).and_then(|rest| rest.chars().next()) else {
            break;
        };
        if !ch.is_ascii_digit() {
            index += ch.len_utf8();
            continue;
        }
        let start = index;
        while code.as_bytes().get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        let end = index;
        let attached = code
            .get(..start)
            .and_then(|head| head.chars().next_back())
            .is_some_and(|head| head.is_alphanumeric() || head == '_');
        if attached {
            continue;
        }
        if let Some(status) = numeric_status_literal(code, start, end) {
            found.push(status);
        }
    }
    found
}

/// 已知"第一个数字参数是 HTTP 状态码"的调用。
const STATUS_SINKS: [&str; 9] = [
    "from_u16",
    "status",
    "set_status",
    "setStatus",
    "send_error",
    "sendError",
    "abort_with_status",
    "AbortWithStatus",
    "AbortWithStatusJSON",
];

/// 出现在 `(` 前但不是调用名的表达式关键字(`return (429, …)` 是元组)。
const EXPR_KEYWORDS: [&str; 16] = [
    "return", "match", "if", "else", "while", "for", "loop", "let", "in", "await", "yield", "move",
    "self", "Some", "Ok", "Err",
];

/// 一个三位数字是否处在"状态码"位置。
fn numeric_status_literal(code: &str, start: usize, end: usize) -> Option<u16> {
    let raw = code.get(start..end)?;
    if raw.len() != 3 {
        return None;
    }
    let status: u16 = raw.parse().ok()?;
    if !(400..=599).contains(&status) {
        return None;
    }
    let open = enclosing_paren(code, start)?;
    if let Some(name) = callee_before(code, open) {
        if STATUS_SINKS.contains(&name) {
            return Some(status);
        }
        if !EXPR_KEYWORDS.contains(&name) {
            // 普通调用参数:`Duration::from_millis(500)`、`bind(443)` 等。
            return None;
        }
    }
    // 纯元组:`(429, body)` 的**首元素**,且后面还有别的元素。
    let after = code.get(end..)?.trim_start().chars().next()?;
    let first = code
        .get(open.saturating_add(1)..start)
        .is_none_or(|between| between.trim().is_empty());
    (first && after == ',').then_some(status)
}

/// 从 `at` 往前找未配对的 `(`(字符串已遮蔽,不会踩到括号)。
fn enclosing_paren(code: &str, at: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut index = at;
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b')' => depth = depth.saturating_add(1),
            b'(' => {
                if depth == 0 {
                    return Some(index);
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    None
}

/// `(` 前面紧邻的调用名最后一段;前面不是标识符(元组/字面量)返回 `None`。
fn callee_before(code: &str, open: usize) -> Option<&str> {
    let head = code.get(..open)?.trim_end();
    let end = head.len();
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
        .last()
        .map(|(index, _)| index)?;
    head.get(start..end).filter(|name| !name.is_empty())
}

/// 函数体内出现的全部状态码(按行序)。
fn statuses_in_node(source: &str, node: &Node) -> Vec<u16> {
    let mut statuses = Vec::new();
    for (_, line_text) in body_lines(source, node) {
        statuses.extend(statuses_in_text(line_text));
    }
    statuses
}

/// `impl IntoResponse for <类型>` 的状态码分支 → 异常映射。
fn scan_into_response(file: &SourceFile<'_>, facts: &mut FlowFileFacts) {
    let mut current: Option<String> = None;
    let mut depth = 0i32;
    let mut seen_brace = false;
    let mut arm: Option<String> = None;
    for (line, line_text) in text::lines(file.source) {
        let trimmed = line_text.trim();
        if let Some(type_name) = into_response_type(trimmed) {
            if is_error_type(&type_name) {
                current = Some(type_name);
                depth = 0;
                seen_brace = false;
                arm = None;
            }
            continue;
        }
        let Some(type_name) = current.as_deref() else {
            continue;
        };
        if trimmed.contains("=>") {
            arm = arm_variant(trimmed, type_name);
        }
        for status in statuses_in_text(line_text) {
            facts.exception_mappings.push(ExceptionMapping {
                endpoint_id: None,
                handler_id: None,
                error_type: arm.clone().unwrap_or_else(|| type_name.to_string()),
                http_status: status,
                handler: "IntoResponse".to_string(),
                priority: 300,
                global: true,
                file: file.path.to_string(),
                line,
            });
        }
        depth = depth.saturating_add(brace_delta(line_text));
        if line_text.contains('{') {
            seen_brace = true;
        }
        if seen_brace && depth <= 0 {
            current = None;
            arm = None;
        }
    }
}

/// `impl IntoResponse for AppError {` → `AppError`。
fn into_response_type(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("impl")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("IntoResponse")?;
    let rest = rest.trim_start().strip_prefix("for")?;
    let rest = rest.trim_start();
    let head = rest.split(['{', '<', ' ']).next().map_or("", str::trim);
    let name = head.rsplit("::").next().map_or(head, str::trim);
    (text::is_ident(name) && !name.is_empty()).then(|| name.to_string())
}

/// 错误类型名(避免把普通响应类型也当成异常映射)。
fn is_error_type(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    lowered.contains("error") || lowered.contains("exception") || lowered.contains("failure")
}

/// match 分支 `AppError::NotFound =>` / `Self::NotFound { .. } =>` 的限定名。
fn arm_variant(trimmed: &str, type_name: &str) -> Option<String> {
    let arrow = trimmed.find("=>")?;
    let head = trimmed.get(..arrow)?.trim();
    let head = head.split(['{', '(']).next().map_or("", str::trim);
    let (qualifier, variant) = head.split_once("::")?;
    let qualifier = qualifier.trim();
    if qualifier != type_name && qualifier != "Self" {
        return None;
    }
    let variant = variant.trim();
    text::is_ident(variant).then(|| format!("{type_name}::{variant}"))
}
