//! Java Spring Boot 请求管道静态还原。
//!
//! 本文件包含:
//! - [`scan`] —按行扫描类/方法声明,组装七槽位中间件、DI 与异常映射;
//! - [`Annotation`]/[`ClassInfo`]/[`MethodFrame`] —注解、类上下文与在扫描的方法体;
//! - [`emit_class`] —`Filter`、`HandlerInterceptor`、`RequestBodyAdvice`、`@Aspect`、
//!   `@ControllerAdvice` 的槽位落点与自调用标记;
//! - [`emit_exception_mapping`] —`@ExceptionHandler` + `@ResponseStatus`/`ResponseEntity`
//!   的状态码,按 `HandlerExceptionResolver` 优先级排序;
//! - [`parse_annotations`]/[`java_class_header`]/[`java_method_declaration`] —静态声明解析。
//!
//! 语义依据 Spring MVC 的真实执行顺序:
//! 1. `PreRouting`:Servlet `Filter`(`OncePerRequestFilter`/`Filter`,`@Order` 排序),退出在响应之后;
//! 2. `PreGuard`:`HandlerInterceptor.preHandle`(注册正序);
//! 3. `PreTransform`:`@InitBinder`/`RequestBodyAdvice`、`@ModelAttribute`;
//! 4. `HandlerCore`:Spring AOP `@Around`(前) → `@Before` → Controller/Service;
//! 5. `PostTransform`:AOP 后置(`@AfterReturning`/`@AfterThrowing`/`@After`/`@Around` 后)
//!    → `postHandle`(逆序,**Controller 抛异常时完全跳过**)→ Filter 退出;
//! 6. `TeardownAndAsync`:`afterCompletion`(逆序,仅针对 preHandle 返回 true 的拦截器).
//!
//! 保守边界:切点表达式不解析,`@Aspect`/`@ControllerAdvice` 按全局挂载展示;
//! 同类 `this.method()` 自调用绕过代理,单独标 `self_invocation`;测试目录不采集 Bean。
//! 文件级门禁 [`is_spring_source`]:没有 Spring/Servlet 证据的文件(例如只用 Dagger
//! `@Component` 或 Jakarta `@Transactional` 的类)一律不采集,避免 `framework: "spring"`
//! 误标。

use std::collections::BTreeSet;

use karta_index::{FileFragment, SourceFile};
use karta_model::{DiBinding, ExceptionMapping, FlowFileFacts, MiddlewareScope, PipelineSlot};

use super::common::{
    CodeStyle, MiddlewareSpec, brace_delta, code_only, is_test_path, status_from_http_const,
    status_from_number, unique_node,
};
use crate::support::text;

/// 各阶段排序带宽(同一槽位内按带 + 组内序号稳定排序)。
const BAND_FILTER: i32 = 1_000;
const BAND_INTERCEPTOR: i32 = 2_000;
const BAND_ADVICE: i32 = 3_000;
const BAND_AOP: i32 = 4_000;
const BAND_POST_AOP: i32 = 1_000;
const BAND_POST_INTERCEPTOR: i32 = 2_000;
const BAND_POST_FILTER: i32 = 3_000;
const BAND_TEARDOWN: i32 = 1_000;
/// 逆序阶段的序号上限(`postHandle`/`afterCompletion` 按注册逆序执行)。
const REVERSE_SPAN: i32 = 1_000;

/// 入栈序号 → 出栈序号(`@Order` 越小越先进入,退出越晚,所以取反)。
fn reverse_order(order: i32) -> i32 {
    REVERSE_SPAN.saturating_sub(order.saturating_add(500))
}

/// 一条注解(只保留简单名与原始参数文本)。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Annotation {
    name: String,
    args: String,
}

impl Annotation {
    /// 参数里的第一个字符串字面量(`@Qualifier("x")`、`@Bean("x")`)。
    fn literal(&self) -> Option<String> {
        text::string_literals(&self.args).into_iter().next()
    }
}

/// 一个类的静态上下文(扫描到类声明时建立,类闭合时统一落地)。
#[derive(Debug, Clone)]
struct ClassInfo {
    name: String,
    line: u32,
    annotations: Vec<Annotation>,
    interfaces: Vec<String>,
    order: Option<i32>,
    is_controller: bool,
    is_advice: bool,
    is_aspect: bool,
    /// 父类/接口是 Spring/Servlet 的 Filter 基类(`OncePerRequestFilter` 等)。
    filter_base: bool,
    /// 父类/接口出现简单名 `Filter`(需要 `@WebFilter` 或 `doFilter` 佐证)。
    plain_filter: bool,
    /// `@WebFilter` 注解。
    web_filter: bool,
    /// 类里声明了 `doFilter`/`doFilterInternal`。
    do_filter: bool,
    is_interceptor: bool,
    is_request_advice: bool,
    is_response_advice: bool,
    primary: bool,
    qualifier: Option<String>,
    /// 控制器映射方法名(本地 `@ExceptionHandler` 据此绑定处理函数)。
    mapped_methods: Vec<String>,
    /// 需要代理的方法(事务/缓存/异步):`(方法名, 声明行)`。
    proxy_methods: Vec<(String, u32)>,
    /// 拦截器已声明的方法名。
    interceptor_methods: BTreeSet<String>,
    /// AOP 通知:`(注解名, 方法名, 行号)`。
    advice_methods: Vec<(String, String, u32)>,
    /// `@ExceptionHandler` 方法。
    exception_handlers: Vec<ExceptionHandler>,
    /// `@InitBinder`/`@ModelAttribute` 方法行。
    pre_transform: Vec<(String, u32)>,
    /// 方法体里第一个 4xx/5xx:`(方法名, 声明行, 状态码)`。
    ///
    /// 只用于 `preHandle`(以及 Filter 的 `doFilter*`)的 `abort_status`;
    /// `postHandle`/`afterCompletion` 不据此伪造中止。
    method_aborts: Vec<(String, u32, Option<u16>)>,
    /// 类体结束行(闭合时回填)。
    end_line: u32,
}

impl ClassInfo {
    /// 类声明行 → 上下文。
    fn new(
        header: ClassHeader,
        annotations: Vec<Annotation>,
        line: u32,
        order: Option<i32>,
    ) -> Self {
        let has = |name: &str| annotations.iter().any(|annotation| annotation.name == name);
        let supertypes: Vec<String> = std::iter::once(header.superclass.clone())
            .chain(header.interfaces.iter().cloned())
            .collect();
        let matches_any = |needles: &[&str]| {
            supertypes.iter().any(|supertypes| {
                let simple = simple_type(supertypes);
                needles.iter().any(|needle| simple == *needle)
            })
        };
        let qualified = |needle: &str| {
            supertypes.iter().any(|supertypes| {
                supertypes
                    .trim()
                    .trim_end_matches('{')
                    .trim()
                    .replace(' ', "")
                    == needle
            })
        };
        let qualifier = annotations
            .iter()
            .find(|annotation| annotation.name == "Qualifier")
            .and_then(Annotation::literal)
            .or_else(|| {
                annotations
                    .iter()
                    .find(|annotation| {
                        matches!(
                            annotation.name.as_str(),
                            "Service" | "Repository" | "Component"
                        )
                    })
                    .and_then(Annotation::literal)
            });
        Self {
            name: header.name,
            line,
            is_controller: has("Controller") || has("RestController"),
            is_advice: has("ControllerAdvice") || has("RestControllerAdvice"),
            is_aspect: has("Aspect"),
            filter_base: qualified("javax.servlet.Filter")
                || qualified("jakarta.servlet.Filter")
                || matches_any(&["OncePerRequestFilter", "GenericFilterBean", "HttpFilter"]),
            plain_filter: matches_any(&["Filter"]),
            web_filter: has("WebFilter"),
            do_filter: false,
            is_interceptor: matches_any(&[
                "HandlerInterceptor",
                "AsyncHandlerInterceptor",
                "HandlerInterceptorAdapter",
            ]),
            is_request_advice: matches_any(&["RequestBodyAdvice", "RequestBodyAdviceAdapter"]),
            is_response_advice: matches_any(&["ResponseBodyAdvice"]),
            primary: has("Primary"),
            qualifier,
            interfaces: header.interfaces,
            order,
            annotations,
            mapped_methods: Vec::new(),
            proxy_methods: Vec::new(),
            interceptor_methods: BTreeSet::new(),
            advice_methods: Vec::new(),
            exception_handlers: Vec::new(),
            pre_transform: Vec::new(),
            method_aborts: Vec::new(),
            end_line: line,
        }
    }

    /// Servlet `Filter`:基类证据,或简单名 `Filter` + `@WebFilter`/`doFilter` 佐证。
    fn is_filter(&self) -> bool {
        self.filter_base || (self.plain_filter && (self.web_filter || self.do_filter))
    }

    /// 指定方法里第一个 4xx/5xx(按方法声明序取第一个有状态码的)。
    fn first_method_abort(&self, names: &[&str]) -> Option<u16> {
        for (name, _line, status) in &self.method_aborts {
            if names.contains(&name.as_str())
                && let Some(status) = status
            {
                return Some(*status);
            }
        }
        None
    }

    /// 是否组件(可被注入的 Bean)。
    fn is_component(&self) -> bool {
        self.annotations.iter().any(|annotation| {
            matches!(
                annotation.name.as_str(),
                "Service" | "Repository" | "Component" | "Controller" | "RestController"
            )
        })
    }
}

/// 类声明头。
#[derive(Debug, Clone)]
struct ClassHeader {
    name: String,
    superclass: String,
    interfaces: Vec<String>,
}

/// `@ExceptionHandler` 方法。
#[derive(Debug, Clone)]
struct ExceptionHandler {
    types: Vec<String>,
    status: u16,
    name: String,
    line: u32,
}

/// 正在扫描的方法体(每个方法声明开启一次,收集方法体内的状态码)。
#[derive(Debug, Clone)]
struct MethodFrame {
    name: String,
    line: u32,
    entry_depth: i32,
    /// 是否已经见到方法体的 `{`(声明与 `{` 分行时不能提前收尾)。
    opened: bool,
    statuses: Vec<u16>,
}

/// 类扫描栈帧。
#[derive(Debug, Clone)]
struct ClassFrame {
    info: ClassInfo,
    entry_depth: i32,
}

/// 扫描一个 Java 文件的 Spring 请求管道事实。
pub(crate) fn scan(file: &SourceFile<'_>, existing: &FileFragment, facts: &mut FlowFileFacts) {
    if !is_spring_source(file.source) {
        return;
    }
    let mut classes: Vec<ClassFrame> = Vec::new();
    let mut pending: Vec<Annotation> = Vec::new();
    let mut method: Option<MethodFrame> = None;
    let mut depth: i32 = 0;
    let mut advice_index: i32 = 0;
    let mut interceptor_index: i32 = 0;

    for (line, line_text) in text::logical_lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
        {
            continue;
        }
        // 多行注解(`@ExceptionHandler({\n A.class,\n B.class\n})`)先按括号配平合并,
        // 否则整段注解参数会被下一行的"非声明"分支清空丢弃。
        let (annotations, rest) = parse_annotations(trimmed);
        if !annotations.is_empty() {
            pending.extend(annotations);
            if rest.is_empty() {
                continue;
            }
        }
        if rest.is_empty() {
            continue;
        }
        if let Some(header) = java_class_header(rest) {
            let order = pending.iter().find_map(annotation_order);
            let info = ClassInfo::new(header, std::mem::take(&mut pending), line, order);
            emit_class_bindings(facts, file, &info);
            classes.push(ClassFrame {
                info,
                entry_depth: depth,
            });
            method = None;
        } else if let Some((name, return_type)) = java_method_declaration(rest) {
            let method_annotations = std::mem::take(&mut pending);
            if let Some(class) = classes.last_mut() {
                handle_method(
                    file,
                    facts,
                    class,
                    &name,
                    &return_type,
                    line,
                    &method_annotations,
                    depth,
                    &mut method,
                );
            }
        } else {
            pending.clear();
        }
        depth = depth.saturating_add(brace_delta(&line_text));
        if let Some(frame) = method.as_mut() {
            if depth > frame.entry_depth || line_text.contains('{') {
                frame.opened = true;
            }
            if frame.opened {
                let code = code_only(&line_text, CodeStyle::SlashChar);
                frame.statuses.extend(statuses_in_text(&code));
            }
        }
        if let Some(frame) = method.as_ref()
            && frame.opened
            && depth <= frame.entry_depth
        {
            if let Some(class) = classes.last_mut() {
                finish_method(frame, class);
            }
            method = None;
        }
        while let Some(frame) = classes.last()
            && depth <= frame.entry_depth
        {
            let mut closed = frame.clone();
            closed.info.end_line = line;
            classes.pop();
            finish_class(
                facts,
                file,
                existing,
                &closed.info,
                &mut advice_index,
                &mut interceptor_index,
            );
            method = None;
        }
    }
    // 文件在类未闭合的情况下结束(截断源码):按已收集事实落地。
    while let Some(frame) = classes.pop() {
        let mut info = frame.info;
        info.end_line = u32::MAX;
        finish_class(
            facts,
            file,
            existing,
            &info,
            &mut advice_index,
            &mut interceptor_index,
        );
    }
}

/// 文件是否真的是 Spring MVC / Servlet 栈(文件级框架证据门禁)。
///
/// 只看代码(注释与字符串已遮蔽)。`@Component`、`@Transactional` 这类"多框架同名"
/// 注解**不算证据**:Dagger(`dagger.Component`)与 Jakarta CDI/JTA
/// (`jakarta.transaction.Transactional`)里的同名注解不能让一个非 Spring 文件产出
/// `framework: "spring"` 事实。证据来自 Spring 专有注解/基类/包名,或 Servlet 栈的
/// 类型名(`FilterChain`/`OncePerRequestFilter` 等,Filter 绑定本来就依赖它们)。
fn is_spring_source(source: &str) -> bool {
    const EVIDENCE: [&str; 33] = [
        "org.springframework",
        "@RestController",
        "@ControllerAdvice",
        "@Controller",
        "@Service",
        "@Repository",
        "@Configuration",
        "@Bean",
        "@Autowired",
        "@RequestMapping",
        "@GetMapping",
        "@PostMapping",
        "@PutMapping",
        "@DeleteMapping",
        "@PatchMapping",
        "@PathVariable",
        "@RequestBody",
        "@RequestParam",
        "@ResponseStatus",
        "@ExceptionHandler",
        "@InitBinder",
        "@ModelAttribute",
        "@SpringBootApplication",
        "@WebFilter",
        "HandlerInterceptor",
        "OncePerRequestFilter",
        "RequestBodyAdvice",
        "DispatcherServlet",
        "WebMvcConfigurer",
        "ModelAndView",
        "WebDataBinder",
        "servlet",
        "FilterChain",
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

/// 处理一条方法声明(只采集与管道/DI/异常相关的注解)。
#[allow(clippy::too_many_arguments)]
fn handle_method(
    file: &SourceFile<'_>,
    facts: &mut FlowFileFacts,
    class: &mut ClassFrame,
    name: &str,
    return_type: &str,
    line: u32,
    annotations: &[Annotation],
    depth: i32,
    method: &mut Option<MethodFrame>,
) {
    let has = |needle: &str| {
        annotations
            .iter()
            .any(|annotation| annotation.name == needle)
    };
    let mapping = annotations.iter().find_map(mapping_method);
    if mapping.is_some() {
        class.info.mapped_methods.push(name.to_string());
    }
    if has("Bean") && !is_test_path(file.path) {
        let bean = annotations
            .iter()
            .find(|annotation| annotation.name == "Bean");
        let qualifier = annotations
            .iter()
            .find(|annotation| annotation.name == "Qualifier")
            .and_then(Annotation::literal)
            .or_else(|| bean.and_then(Annotation::literal));
        facts.di_bindings.push(DiBinding {
            interface: simple_type(return_type),
            implementation: name.to_string(),
            qualifier,
            framework: "spring".to_string(),
            file: file.path.to_string(),
            line,
            primary: has("Primary"),
            self_invocation: false,
        });
    }
    if [
        "Transactional",
        "Async",
        "Cacheable",
        "CacheEvict",
        "CachePut",
        "PreAuthorize",
        "PostAuthorize",
        "Secured",
    ]
    .iter()
    .any(|needle| has(needle))
    {
        class.info.proxy_methods.push((name.to_string(), line));
    }
    for advice in [
        "Around",
        "Before",
        "After",
        "AfterReturning",
        "AfterThrowing",
    ] {
        if has(advice) {
            class
                .info
                .advice_methods
                .push((advice.to_string(), name.to_string(), line));
        }
    }
    if matches!(name, "preHandle" | "postHandle" | "afterCompletion") {
        class.info.interceptor_methods.insert(name.to_string());
    }
    if matches!(name, "doFilter" | "doFilterInternal") {
        // 简单名 `Filter` 的实现类必须真的声明 doFilter,才不是同名业务类。
        class.info.do_filter = true;
    }
    if has("InitBinder") || has("ModelAttribute") {
        class.info.pre_transform.push((name.to_string(), line));
    }
    if has("ExceptionHandler") {
        let handler = annotations
            .iter()
            .find(|annotation| annotation.name == "ExceptionHandler");
        let types = handler.map_or_else(Vec::new, |annotation| class_types(&annotation.args));
        let status = annotations
            .iter()
            .find(|annotation| annotation.name == "ResponseStatus")
            .and_then(annotation_status)
            .unwrap_or(500);
        class.info.exception_handlers.push(ExceptionHandler {
            types,
            status,
            name: name.to_string(),
            line,
        });
    }
    // 每个方法都收集方法体内状态码:preHandle/doFilter 的 abort 与异常处理的响应状态共用。
    if method.is_none() {
        *method = Some(MethodFrame {
            name: name.to_string(),
            line,
            entry_depth: depth,
            opened: false,
            statuses: Vec::new(),
        });
    }
}

/// 方法体闭合:记录首个 4xx/5xx;异常处理方法的响应状态由方法体兜底。
fn finish_method(frame: &MethodFrame, class: &mut ClassFrame) {
    let abort = frame
        .statuses
        .iter()
        .copied()
        .find(|status| (400..=599).contains(status));
    class
        .info
        .method_aborts
        .push((frame.name.clone(), frame.line, abort));
    let Some(handler) = class
        .info
        .exception_handlers
        .iter_mut()
        .find(|handler| handler.name == frame.name && handler.line == frame.line)
    else {
        return;
    };
    if handler.status == 500
        && let Some(status) = frame.statuses.iter().copied().find(|status| *status != 200)
    {
        handler.status = status;
    }
}

/// 类闭合:按七槽位落 Filter/Interceptor/AOP/Advice/异常映射/自调用。
fn finish_class(
    facts: &mut FlowFileFacts,
    file: &SourceFile<'_>,
    existing: &FileFragment,
    class: &ClassInfo,
    advice_index: &mut i32,
    interceptor_index: &mut i32,
) {
    let class_line = class.line;
    if class.is_filter() {
        let order = BAND_FILTER.saturating_add(class.order.unwrap_or(0).clamp(-500, 500));
        facts.middlewares.push(
            MiddlewareSpec::new(
                "spring",
                class.name.clone(),
                PipelineSlot::PreRouting,
                class_line,
            )
            .order(order)
            .scope(MiddlewareScope::Global)
            .abort(
                class.first_method_abort(&["doFilter", "doFilterInternal", "filter"]),
                false,
            )
            .into_binding(file.path, "pre"),
        );
        // Filter 出栈是 LIFO:`@Order` 越小越先进入,退出时越后执行。
        facts.middlewares.push(
            MiddlewareSpec::new(
                "spring",
                class.name.clone(),
                PipelineSlot::PostTransform,
                class_line,
            )
            .order(
                BAND_POST_FILTER
                    .saturating_add(reverse_order(class.order.unwrap_or(0).clamp(-500, 500))),
            )
            .scope(MiddlewareScope::Global)
            .after_response()
            .into_binding(file.path, "post"),
        );
    }
    if class.is_interceptor {
        let index = (*interceptor_index).clamp(0, REVERSE_SPAN - 1);
        *interceptor_index = interceptor_index.saturating_add(1);
        let reverse = REVERSE_SPAN.saturating_sub(index);
        if class.interceptor_methods.contains("preHandle") {
            facts.middlewares.push(
                MiddlewareSpec::new(
                    "spring",
                    format!("{}.preHandle", class.name),
                    PipelineSlot::PreGuard,
                    class_line,
                )
                .order(BAND_INTERCEPTOR.saturating_add(index))
                .scope(MiddlewareScope::Global)
                .abort(class.first_method_abort(&["preHandle"]), false)
                .into_binding(file.path, "pre"),
            );
        }
        if class.interceptor_methods.contains("postHandle") {
            facts.middlewares.push(
                MiddlewareSpec::new(
                    "spring",
                    format!("{}.postHandle", class.name),
                    PipelineSlot::PostTransform,
                    class_line,
                )
                .order(BAND_POST_INTERCEPTOR.saturating_add(reverse))
                .scope(MiddlewareScope::Global)
                .skips_post_on_exception()
                .into_binding(file.path, "post"),
            );
        }
        if class.interceptor_methods.contains("afterCompletion") {
            facts.middlewares.push(
                MiddlewareSpec::new(
                    "spring",
                    format!("{}.afterCompletion", class.name),
                    PipelineSlot::TeardownAndAsync,
                    class_line,
                )
                .order(BAND_TEARDOWN.saturating_add(reverse))
                .scope(MiddlewareScope::Global)
                .after_response()
                .into_binding(file.path, "post"),
            );
        }
    }
    if class.is_request_advice {
        facts.middlewares.push(
            MiddlewareSpec::new(
                "spring",
                format!("{}::RequestBodyAdvice", class.name),
                PipelineSlot::PreTransform,
                class_line,
            )
            .order(BAND_ADVICE)
            .scope(MiddlewareScope::Global)
            .into_binding(file.path, "pre"),
        );
    }
    if class.is_response_advice {
        facts.middlewares.push(
            MiddlewareSpec::new(
                "spring",
                format!("{}::ResponseBodyAdvice", class.name),
                PipelineSlot::PostTransform,
                class_line,
            )
            .order(BAND_POST_AOP)
            .scope(MiddlewareScope::Global)
            .into_binding(file.path, "post"),
        );
    }
    // `@InitBinder`/`@ModelAttribute` 只对声明它的控制器生效(或 `@ControllerAdvice` 的
    // 全局范围);不能标成 `Global` 挂到全仓所有端点上。
    if class.is_advice || class.is_controller {
        let handler_ids: Vec<String> = if class.is_advice {
            Vec::new()
        } else {
            class
                .mapped_methods
                .iter()
                .filter_map(|name| unique_node(existing, file.path, name))
                .map(|node| node.id.clone())
                .collect()
        };
        if class.is_advice || !handler_ids.is_empty() {
            for (name, line) in &class.pre_transform {
                let label = format!("{}.{name}", class.name);
                if handler_ids.is_empty() {
                    facts.middlewares.push(
                        MiddlewareSpec::new("spring", label, PipelineSlot::PreTransform, *line)
                            .order(BAND_ADVICE)
                            .scope(MiddlewareScope::Global)
                            .into_binding(file.path, "pre"),
                    );
                } else {
                    for (index, handler_id) in handler_ids.iter().enumerate() {
                        facts.middlewares.push(
                            MiddlewareSpec::new(
                                "spring",
                                label.clone(),
                                PipelineSlot::PreTransform,
                                *line,
                            )
                            .order(BAND_ADVICE.saturating_add(i32::try_from(index).unwrap_or(0)))
                            .scope(MiddlewareScope::Route)
                            .handler(Some(handler_id.clone()))
                            .into_binding(file.path, "pre"),
                        );
                    }
                }
            }
        }
    }
    if class.is_aspect {
        for (annotation, name, line) in &class.advice_methods {
            let index = (*advice_index).clamp(0, REVERSE_SPAN - 1);
            *advice_index = advice_index.saturating_add(1);
            let label = format!("{}.{name}", class.name);
            match annotation.as_str() {
                "Around" => {
                    facts.middlewares.push(
                        MiddlewareSpec::new(
                            "spring",
                            label.clone(),
                            PipelineSlot::HandlerCore,
                            *line,
                        )
                        .order(BAND_AOP.saturating_add(index))
                        .scope(MiddlewareScope::Global)
                        .into_binding(file.path, "pre"),
                    );
                    facts.middlewares.push(
                        MiddlewareSpec::new("spring", label, PipelineSlot::PostTransform, *line)
                            .order(
                                BAND_POST_AOP
                                    .saturating_add(REVERSE_SPAN)
                                    .saturating_sub(index),
                            )
                            .scope(MiddlewareScope::Global)
                            .into_binding(file.path, "post"),
                    );
                }
                "Before" => {
                    facts.middlewares.push(
                        MiddlewareSpec::new("spring", label, PipelineSlot::HandlerCore, *line)
                            .order(BAND_AOP.saturating_add(index))
                            .scope(MiddlewareScope::Global)
                            .into_binding(file.path, "pre"),
                    );
                }
                _ => {
                    facts.middlewares.push(
                        MiddlewareSpec::new("spring", label, PipelineSlot::PostTransform, *line)
                            .order(
                                BAND_POST_AOP
                                    .saturating_add(REVERSE_SPAN)
                                    .saturating_sub(index),
                            )
                            .scope(MiddlewareScope::Global)
                            .into_binding(file.path, "post"),
                    );
                }
            }
        }
    }
    if class.is_advice || class.is_controller || class.is_filter() {
        let global = class.is_advice;
        for handler in &class.exception_handlers {
            emit_exception_mapping(facts, file, existing, class, handler, global);
        }
    }
    emit_self_invocations(facts, file, class);
}

/// 采集类内 `this.method()`/裸 `method()` 自调用(绕过代理)。
fn emit_self_invocations(facts: &mut FlowFileFacts, file: &SourceFile<'_>, class: &ClassInfo) {
    if class.proxy_methods.is_empty() || is_test_path(file.path) {
        return;
    }
    let end = class.end_line.max(class.line);
    let lines: Vec<(u32, &str)> = text::lines(file.source)
        .filter(|(line, _)| *line >= class.line && *line <= end)
        .collect();
    for (name, declaration_line) in &class.proxy_methods {
        for (line, line_text) in &lines {
            if line == declaration_line || is_declaration_line(line_text) {
                continue;
            }
            // 注释与字符串里的 `update(...)` 不是自调用。
            let code = code_only(line_text, CodeStyle::SlashChar);
            if contains_self_call(&code, name) {
                facts.di_bindings.push(DiBinding {
                    interface: class.name.clone(),
                    implementation: format!("{}::{name}", class.name),
                    qualifier: Some("self-invocation".to_string()),
                    framework: "spring".to_string(),
                    file: file.path.to_string(),
                    line: *line,
                    primary: false,
                    self_invocation: true,
                });
            }
        }
    }
}

/// 是否方法声明行(自调用扫描要跳过声明本身)。
fn is_declaration_line(line_text: &str) -> bool {
    let trimmed = line_text.trim_start();
    const MODIFIERS: [&str; 14] = [
        "public",
        "private",
        "protected",
        "static",
        "final",
        "abstract",
        "synchronized",
        "native",
        "default",
        "void",
        "class",
        "interface",
        "enum",
        "record",
    ];
    MODIFIERS.iter().any(|modifier| {
        trimmed
            .strip_prefix(modifier)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })
}

/// 行内是否出现 `this.name(` 或裸 `name(`。
fn contains_self_call(line_text: &str, name: &str) -> bool {
    let needle = format!("{name}(");
    let mut index = 0usize;
    while let Some(offset) = line_text.get(index..).and_then(|rest| rest.find(&needle)) {
        let at = index.saturating_add(offset);
        let before = line_text
            .get(..at)
            .and_then(|head| head.chars().next_back());
        let boundary = before.is_none_or(|ch| {
            ch.is_whitespace() || matches!(ch, '=' | '(' | ',' | ';' | '!' | '{' | ':')
        });
        let explicit_this = before == Some('.')
            && line_text
                .get(..at)
                .is_some_and(|head| head.trim_end().ends_with("this."));
        if explicit_this || boundary {
            return true;
        }
        index = at.saturating_add(needle.len());
    }
    false
}

/// 异常处理方法 → 异常映射。
fn emit_exception_mapping(
    facts: &mut FlowFileFacts,
    file: &SourceFile<'_>,
    existing: &FileFragment,
    class: &ClassInfo,
    handler: &ExceptionHandler,
    global: bool,
) {
    let types = if handler.types.is_empty() {
        vec!["Exception".to_string()]
    } else {
        handler.types.clone()
    };
    let handler_ids: Vec<String> = if global {
        Vec::new()
    } else {
        class
            .mapped_methods
            .iter()
            .filter_map(|name| unique_node(existing, file.path, name))
            .map(|node| node.id.clone())
            .collect()
    };
    let priority = exception_priority(class, &types, global);
    for error_type in types {
        if handler_ids.is_empty() {
            facts.exception_mappings.push(ExceptionMapping {
                endpoint_id: None,
                handler_id: None,
                error_type,
                http_status: handler.status,
                handler: handler.name.clone(),
                priority,
                global,
                file: file.path.to_string(),
                line: handler.line,
            });
        } else {
            for handler_id in &handler_ids {
                facts.exception_mappings.push(ExceptionMapping {
                    endpoint_id: None,
                    handler_id: Some(handler_id.clone()),
                    error_type: error_type.clone(),
                    http_status: handler.status,
                    handler: handler.name.clone(),
                    priority,
                    global: false,
                    file: file.path.to_string(),
                    line: handler.line,
                });
            }
        }
    }
}

/// `HandlerExceptionResolver` 优先级:局部 0,`@Order` 越小越优先,泛型异常降级。
fn exception_priority(class: &ClassInfo, types: &[String], global: bool) -> i32 {
    let base: i32 = if global { 1_000 } else { 0 };
    let order = class.order.unwrap_or(0).clamp(-500, 500);
    let generic = types.iter().any(|error_type| {
        matches!(
            simple_type(error_type).as_str(),
            "Exception" | "Throwable" | "RuntimeException" | "Error"
        )
    });
    base.saturating_add(order)
        .saturating_add(if generic { 500 } else { 0 })
}

/// 类声明/组件类的装配绑定(`implements` → 实现)。
fn emit_class_bindings(facts: &mut FlowFileFacts, file: &SourceFile<'_>, class: &ClassInfo) {
    if is_test_path(file.path) || !class.is_component() {
        return;
    }
    for interface in &class.interfaces {
        facts.di_bindings.push(DiBinding {
            interface: simple_type(interface),
            implementation: class.name.clone(),
            qualifier: class.qualifier.clone(),
            framework: "spring".to_string(),
            file: file.path.to_string(),
            line: class.line,
            primary: class.primary,
            self_invocation: false,
        });
    }
}

/// 解析行首的全部注解,返回(注解, 剩余声明文本)。
fn parse_annotations(trimmed: &str) -> (Vec<Annotation>, &str) {
    let mut found = Vec::new();
    let mut text = trimmed;
    loop {
        let current = text.trim_start();
        let Some(rest) = current.strip_prefix('@') else {
            text = current;
            break;
        };
        let Some((first, mut end)) = text::read_ident(rest, 0) else {
            text = current;
            break;
        };
        let mut name = first.to_string();
        while rest.as_bytes().get(end) == Some(&b'.')
            && let Some((segment, next)) = text::read_ident(rest, end + 1)
        {
            name = segment.to_string();
            end = next;
        }
        let mut args = String::new();
        let mut index = end;
        let open = text::skip_trivia(rest, index);
        if rest.as_bytes().get(open) == Some(&b'(')
            && let Some(close) = text::close_paren(rest, open)
        {
            args = rest.get(open + 1..close).unwrap_or("").to_string();
            index = close + 1;
        }
        found.push(Annotation { name, args });
        text = rest.get(index..).unwrap_or("");
    }
    (found, text)
}

/// `class <Name> extends A implements B, C {`。
fn java_class_header(rest: &str) -> Option<ClassHeader> {
    if !rest.contains('{') {
        return None;
    }
    let class = word_after(rest, "class")?;
    let after = rest.get(class.name_start.saturating_add(class.name.len())..)?;
    let brace = after.find('{').unwrap_or(after.len());
    let extends = word_after(after, "extends");
    let implements = word_after(after, "implements");
    // 父类区间止于 `implements` 关键字的**起点**(不是接口名,否则会拼进 "implements")。
    let superclass = extends
        .as_ref()
        .map(|extends| {
            let end = implements
                .as_ref()
                .map_or(brace, |implements| implements.keyword_start);
            after
                .get(extends.name_start..end)
                .map_or("", str::trim)
                .to_string()
        })
        .unwrap_or_default();
    let interfaces = implements
        .as_ref()
        .map(|implements| {
            after
                .get(implements.name_start..brace)
                .unwrap_or("")
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(ClassHeader {
        name: class.name,
        superclass,
        interfaces,
    })
}

/// 关键字及其后的标识符位置。
struct KeywordName {
    /// 关键字起点。
    keyword_start: usize,
    /// 标识符起点。
    name_start: usize,
    name: String,
}

/// 关键字之后的标识符及其位置。
fn word_after(text: &str, keyword: &str) -> Option<KeywordName> {
    let mut index = 0usize;
    while let Some(offset) = text.get(index..).and_then(|rest| rest.find(keyword)) {
        let at = index.saturating_add(offset);
        let boundary = text
            .get(..at)
            .and_then(|head| head.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        let after_keyword = at.saturating_add(keyword.len());
        let tail = text.get(after_keyword..).unwrap_or("");
        // 关键字必须被空白或 `<` 终止(`class` 不能匹配 `classifier`)。
        let terminates = tail
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace() || ch == '<');
        let skip = text::skip_trivia(tail, 0);
        if boundary
            && terminates
            && let Some((name, _)) = text::read_ident(tail, skip)
        {
            return Some(KeywordName {
                keyword_start: at,
                name_start: after_keyword.saturating_add(skip),
                name: name.to_string(),
            });
        }
        index = after_keyword.max(index.saturating_add(1));
    }
    None
}

/// Java 方法声明 → (方法名, 返回类型)。控制语句/字段/构造器返回 `None`。
fn java_method_declaration(rest: &str) -> Option<(String, String)> {
    let open = rest.find('(')?;
    let head = rest.get(..open)?.trim_end();
    if head.contains('=') || head.contains(';') {
        return None;
    }
    if rest.contains(';') && !rest.contains('{') {
        return None;
    }
    let tokens: Vec<&str> = head.split_whitespace().collect();
    let name = tokens.last().map_or("", |token| token.trim());
    const KEYWORDS: [&str; 14] = [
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
        "assert",
        "case",
    ];
    if !text::is_ident(name) || KEYWORDS.contains(&name) {
        return None;
    }
    let return_type = tokens
        .iter()
        .rev()
        .nth(1)
        .map_or(name, |token| token.trim());
    Some((name.to_string(), return_type.to_string()))
}

/// 方法上的映射注解 → HTTP 方法(类级 `@RequestMapping` 同样会命中)。
fn mapping_method(annotation: &Annotation) -> Option<&'static str> {
    Some(match annotation.name.as_str() {
        "GetMapping" => "GET",
        "PostMapping" => "POST",
        "PutMapping" => "PUT",
        "DeleteMapping" => "DELETE",
        "PatchMapping" => "PATCH",
        "RequestMapping" => "ANY",
        _ => return None,
    })
}

/// `@Order(...)` 的数值。
fn annotation_order(annotation: &Annotation) -> Option<i32> {
    if annotation.name != "Order" {
        return None;
    }
    let raw = annotation.args.trim();
    if raw.contains("HIGHEST_PRECEDENCE") {
        return Some(-1_000);
    }
    if raw.contains("LOWEST_PRECEDENCE") {
        return Some(1_000);
    }
    raw.trim_matches(|ch: char| !ch.is_ascii_digit() && ch != '-')
        .parse()
        .ok()
}

/// `@ResponseStatus(HttpStatus.NOT_FOUND)` / `@ResponseStatus(code = 404)`。
fn annotation_status(annotation: &Annotation) -> Option<u16> {
    let args = annotation.args.trim();
    let after = args
        .find("HttpStatus.")
        .map(|at| &args[at + "HttpStatus.".len()..]);
    if let Some(after) = after
        && let Some((name, _)) = text::read_ident(after, 0)
    {
        return status_from_http_const(name);
    }
    args.split('=')
        .next_back()
        .and_then(status_from_number)
        .or_else(|| status_from_number(args))
}

/// 文本里出现的状态码(`HttpStatus.*`、Servlet `SC_*`、`sendError/setStatus/.status(N)`)。
fn statuses_in_text(line_text: &str) -> Vec<u16> {
    let mut found = Vec::new();
    for marker in ["HttpStatus.", "HttpStatusCode."] {
        let mut index = 0usize;
        while let Some(offset) = line_text.get(index..).and_then(|rest| rest.find(marker)) {
            let at = index.saturating_add(offset).saturating_add(marker.len());
            if let Some((name, end)) = text::read_ident(line_text, at) {
                if let Some(status) = status_from_http_const(name) {
                    found.push(status);
                }
                index = end;
            } else {
                index = at;
            }
        }
    }
    // `HttpServletResponse.SC_UNAUTHORIZED` 这类常量。
    let mut index = 0usize;
    while let Some(offset) = line_text.get(index..).and_then(|rest| rest.find("SC_")) {
        let at = index.saturating_add(offset);
        let boundary = line_text
            .get(..at)
            .and_then(|head| head.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if !boundary {
            index = at.saturating_add("SC_".len());
            continue;
        }
        let mut end = at.saturating_add("SC_".len());
        while line_text
            .as_bytes()
            .get(end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            end += 1;
        }
        if let Some(status) = status_from_http_const(line_text.get(at..end).unwrap_or("")) {
            found.push(status);
        }
        index = end;
    }
    // `response.sendError(401)` / `response.setStatus(429)` / `.status(HttpStatus.X)`。
    for marker in [".status(", "sendError(", "setStatus("] {
        let mut index = 0usize;
        while let Some(offset) = line_text.get(index..).and_then(|rest| rest.find(marker)) {
            let open = index
                .saturating_add(offset)
                .saturating_add(marker.len())
                .saturating_sub(1);
            if let Some(args) = text::split_args(line_text, open)
                && let Some(first) = args.first()
            {
                let argument = line_text.get(first.0..first.1).map_or("", str::trim);
                if let Some(status) =
                    status_from_number(argument).or_else(|| status_from_http_const(argument))
                {
                    found.push(status);
                }
            }
            index = open.saturating_add(1);
        }
    }
    found
}

/// `@ExceptionHandler({A.class, B.class})` → `["A", "B"]`。
fn class_types(args: &str) -> Vec<String> {
    let mut types = Vec::new();
    let mut index = 0usize;
    while let Some(offset) = args.get(index..).and_then(|rest| rest.find(".class")) {
        let at = index.saturating_add(offset);
        let head = args.get(..at).unwrap_or("").trim_end();
        let start = head
            .char_indices()
            .rev()
            .take_while(|(_, ch)| ch.is_alphanumeric() || matches!(ch, '_' | '.' | '$'))
            .last()
            .map(|(start, _)| start)
            .unwrap_or(at);
        let name = head.get(start..).unwrap_or("").trim();
        if !name.is_empty() {
            types.push(simple_type(name));
        }
        index = at.saturating_add(".class".len());
    }
    types
}

/// 类型简单名(`a.b.Foo<Bar>` → `Foo`)。
fn simple_type(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.split(['<', '[']).next().map_or(raw, str::trim);
    raw.rsplit('.').next().map_or(raw, str::trim).to_string()
}
