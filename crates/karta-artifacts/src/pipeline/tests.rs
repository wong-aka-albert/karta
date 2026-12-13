//! 请求管道提取的模块内单测:五栈顺序、作用域、中止/跳过标记与异常映射。
//!
//! 夹具都是内联"真实框架写法"的最小片段;断言只看**确定性结论**
//! (槽位、序号、作用域、标记、状态码),不依赖 HashMap 迭代序。

use karta_core::{
    ArtifactExtractor, ClientInterceptorFact, DiBinding, ExceptionMapping, FileFragment,
    FlowFileFacts, Language, MiddlewareBinding, Node, NodeKind, PipelineSlot, SourceFile,
};

use super::scan;

/// 构造一个最小 AST 既有节点(函数/方法)。
fn function(id: &str, label: &str, file: &str, line: u32, end_line: u32) -> Node {
    Node {
        id: id.to_string(),
        label: label.to_string(),
        kind: NodeKind::Function,
        file: file.to_string(),
        line,
        end_line,
        signature: None,
        language: None,
    }
}

/// 对一个源码片段跑管道扫描。
fn facts(language: Language, path: &str, source: &str, nodes: Vec<Node>) -> FlowFileFacts {
    let file = SourceFile {
        path,
        source,
        language,
    };
    let existing = FileFragment {
        nodes,
        ..FileFragment::default()
    };
    scan(&file, &existing)
}

/// 按入栈/出栈阶段过滤并按(槽位, 序号, 标签)排序。
fn phase<'a>(facts: &'a FlowFileFacts, phase: &str) -> Vec<&'a MiddlewareBinding> {
    let mut list: Vec<&MiddlewareBinding> = facts
        .middlewares
        .iter()
        .filter(|binding| binding.id.split(':').nth(2) == Some(phase))
        .collect();
    list.sort_by_key(|binding| (binding.slot, binding.order, binding.label.clone()));
    list
}

/// `(槽位, 标签, 序号)`。
fn chain(facts: &FlowFileFacts, stage: &str) -> Vec<(PipelineSlot, String, i32)> {
    phase(facts, stage)
        .into_iter()
        .map(|binding| (binding.slot, binding.label.clone(), binding.order))
        .collect()
}

/// 取某个标签的绑定。
fn binding<'a>(facts: &'a FlowFileFacts, label: &str, stage: &str) -> &'a MiddlewareBinding {
    phase(facts, stage)
        .into_iter()
        .find(|binding| binding.label == label)
        .unwrap_or_else(|| panic!("缺少中间件 {label}/{stage}"))
}

/// 某个端点上的(槽位, 标签, 序号)链(按槽位与序号排序)。
fn endpoint_chain(
    facts: &FlowFileFacts,
    endpoint: &str,
    stage: &str,
) -> Vec<(PipelineSlot, String, i32)> {
    let mut list: Vec<&MiddlewareBinding> = facts
        .middlewares
        .iter()
        .filter(|binding| {
            binding.endpoint_id.as_deref() == Some(endpoint)
                && binding.id.split(':').nth(2) == Some(stage)
        })
        .collect();
    list.sort_by_key(|binding| (binding.slot, binding.order, binding.label.clone()));
    list.into_iter()
        .map(|binding| (binding.slot, binding.label.clone(), binding.order))
        .collect()
}

// ---------------------------------------------------------------------------
// Axum
// ---------------------------------------------------------------------------

/// 同一 Router 上后调用的 `.layer` 在外层;`route_layer` 只对已匹配路由生效。
#[test]
fn axum_layer_onion_is_reversed_and_route_layer_matches_registered_routes() {
    let source = r#"
use axum::{middleware, routing::get, Router};

fn router() -> Router {
    let router = Router::new()
        .route("/items", get(list_items))
        .route_layer(middleware::from_fn(auth))
        .layer(tower_http::trace::TraceLayer::new_for_http());
    router
}

fn auth() {}
fn list_items() {}
"#;
    let nodes = vec![
        function("m::router", "router", "src/main.rs", 4, 10),
        function("m::auth", "auth", "src/main.rs", 12, 12),
        function("m::list_items", "list_items", "src/main.rs", 13, 13),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "TraceLayer".to_string(), 1),
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 2),
        ]
    );
    assert_eq!(
        chain(&facts, "post"),
        vec![
            (PipelineSlot::PostTransform, "from_fn(auth)".to_string(), 1),
            (PipelineSlot::PostTransform, "TraceLayer".to_string(), 2),
        ]
    );
    let auth = binding(&facts, "from_fn(auth)", "pre");
    assert!(auth.matched_routes_only, "route_layer 不参与 404/405");
    assert_eq!(
        auth.endpoint_id.as_deref(),
        Some("endpoint:http:GET:/items")
    );
    assert_eq!(auth.scope, karta_core::MiddlewareScope::Route);
    let trace = binding(&facts, "TraceLayer", "pre");
    assert!(!trace.matched_routes_only, "layer 在路由未命中也执行");
    assert_eq!(trace.scope, karta_core::MiddlewareScope::Router);
}

/// `ServiceBuilder` 正序(a 外、b 内);`with_state` 是状态注入绑定;
/// `IntoResponse` 的 match 分支给出错误类型到状态码的映射。
#[test]
fn axum_service_builder_state_and_into_response_mappings() {
    let source = r#"
use axum::Router;
use tower::ServiceBuilder;

fn app() -> Router {
    let builder = ServiceBuilder::new()
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .layer(middleware::from_fn(auth));
    let router = Router::new()
        .route("/items", get(list_items))
        .layer(builder)
        .with_state(AppState::new());
    router
}

fn auth() {}
fn list_items() {}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match self {
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({}))).into_response()
    }
}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 5, 14),
        function("m::auth", "auth", "src/main.rs", 16, 16),
        function("m::list_items", "list_items", "src/main.rs", 17, 17),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "TraceLayer".to_string(), 1),
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 2),
        ],
        "ServiceBuilder 的 .layer(a).layer(b) 是正序:a 外层、b 内层"
    );
    assert_eq!(
        chain(&facts, "post"),
        vec![
            (PipelineSlot::PostTransform, "from_fn(auth)".to_string(), 1),
            (PipelineSlot::PostTransform, "TraceLayer".to_string(), 2),
        ]
    );
    assert!(
        !binding(&facts, "from_fn(auth)", "pre").matched_routes_only,
        "Router::layer 不是 route_layer"
    );

    let state: Vec<&DiBinding> = facts
        .di_bindings
        .iter()
        .filter(|binding| binding.framework == "axum")
        .collect();
    assert_eq!(state.len(), 1, "{state:?}");
    assert_eq!(state[0].interface, "State");
    assert_eq!(state[0].implementation, "AppState");
    assert_eq!(state[0].qualifier.as_deref(), Some("router:router"));

    let mappings: Vec<(String, u16)> = facts
        .exception_mappings
        .iter()
        .map(|mapping| (mapping.error_type.clone(), mapping.http_status))
        .collect();
    assert!(mappings.contains(&("AppError::NotFound".to_string(), 404)));
    assert!(mappings.contains(&("AppError::Invalid".to_string(), 422)));
    assert!(mappings.contains(&("AppError".to_string(), 500)));
    assert!(
        facts
            .exception_mappings
            .iter()
            .all(|mapping| mapping.global && mapping.priority == 300)
    );
}

/// `HandleErrorLayer` 把 Tower 错误转成响应:错误类型映射来自处理函数的状态码。
#[test]
fn axum_handle_error_layer_maps_error_type_to_status() {
    let source = r#"
use axum::error_handling::HandleErrorLayer;
use axum::Router;
use tower::ServiceBuilder;

fn app() -> Router {
    let middleware = ServiceBuilder::new()
        .layer(HandleErrorLayer::new(handle_error));
    Router::new().route("/items", get(list_items)).layer(middleware)
}

fn handle_error(err: BoxError) -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, err.to_string())
}

fn list_items() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 6, 11),
        function("m::handle_error", "handle_error", "src/main.rs", 13, 15),
        function("m::list_items", "list_items", "src/main.rs", 17, 17),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);
    let mapping: Vec<&ExceptionMapping> = facts
        .exception_mappings
        .iter()
        .filter(|mapping| mapping.error_type == "tower::BoxError")
        .collect();
    assert_eq!(mapping.len(), 1, "{:?}", facts.exception_mappings);
    assert_eq!(mapping[0].http_status, 503);
    assert_eq!(mapping[0].handler, "handle_error");
    assert_eq!(mapping[0].priority, 250);
    assert!(mapping[0].global);
    let labels: Vec<String> = phase(&facts, "pre")
        .into_iter()
        .map(|binding| binding.label.clone())
        .collect();
    assert!(
        labels.iter().any(|label| label.contains("handle_error")),
        "{labels:?}"
    );
}

// ---------------------------------------------------------------------------
// Gin
// ---------------------------------------------------------------------------

/// `gin.Default()` 隐式链 + `Group.Use` 的声明正序与 LIFO 出栈、`Abort` 标记。
#[test]
fn gin_default_chain_group_use_order_and_abort_guard() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func AuthRequired(c *gin.Context) {
    if !valid(c) {
        c.AbortWithStatusJSON(401, gin.H{"error": "unauthorized"})
    }
    c.Next()
}

func Setup() *gin.Engine {
    r := gin.Default()
    api := r.Group("/api")
    api.Use(AuthRequired)
    api.GET("/items", listItems)
    return r
}

func listItems(c *gin.Context) {}
"#;
    let nodes = vec![
        function(
            "server.go::AuthRequired",
            "AuthRequired",
            "server.go",
            5,
            11,
        ),
        function("server.go::Setup", "Setup", "server.go", 13, 19),
        function("server.go::listItems", "listItems", "server.go", 21, 21),
    ];
    let facts = facts(Language::Go, "server.go", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "gin.Logger".to_string(), 1),
            (PipelineSlot::PreGuard, "gin.Recovery".to_string(), 2),
            (PipelineSlot::PreGuard, "AuthRequired".to_string(), 3),
        ]
    );
    assert_eq!(
        chain(&facts, "post"),
        vec![
            (PipelineSlot::PostTransform, "AuthRequired".to_string(), 1),
            (PipelineSlot::PostTransform, "gin.Recovery".to_string(), 2),
            (PipelineSlot::PostTransform, "gin.Logger".to_string(), 3),
        ]
    );
    let auth = binding(&facts, "AuthRequired", "pre");
    assert_eq!(
        auth.endpoint_id.as_deref(),
        Some("endpoint:http:GET:/api/items")
    );
    assert_eq!(auth.handler_id.as_deref(), Some("server.go::listItems"));
    assert_eq!(auth.continuation_line, Some(10));
    assert_eq!(auth.abort_status, Some(401));
    assert!(
        auth.abort_requires_guard,
        "c.AbortWithStatus* 只置位、不自动 return"
    );
    let recovery = binding(&facts, "gin.Recovery", "post");
    assert_eq!(recovery.abort_status, Some(500));
}

/// `Use()` 只作用于其后注册的路由;`Group` 创建后再 `Use` 不影响该组。
#[test]
fn gin_use_after_group_creation_does_not_leak() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func Setup() *gin.Engine {
    r := gin.New()
    api := r.Group("/api")
    r.Use(GlobalMW)
    api.Use(ErrorHandler)
    api.GET("/items", listItems)
    return r
}

func GlobalMW(c *gin.Context) {}
func ErrorHandler(c *gin.Context) {}
func listItems(c *gin.Context) {}
"#;
    let nodes = vec![
        function("server.go::Setup", "Setup", "server.go", 6, 12),
        function("server.go::GlobalMW", "GlobalMW", "server.go", 14, 14),
        function(
            "server.go::ErrorHandler",
            "ErrorHandler",
            "server.go",
            15,
            15,
        ),
        function("server.go::listItems", "listItems", "server.go", 16, 16),
    ];
    let facts = facts(Language::Go, "server.go", source, nodes);
    let labels: Vec<String> = phase(&facts, "pre")
        .into_iter()
        .map(|binding| binding.label.clone())
        .collect();
    assert_eq!(labels, vec!["ErrorHandler".to_string()]);
    assert_eq!(
        binding(&facts, "ErrorHandler", "pre")
            .endpoint_id
            .as_deref(),
        Some("endpoint:http:GET:/api/items")
    );
}

/// `errors.Is` + `c.JSON(http.StatusX)` 的集中状态码转换。
#[test]
fn gin_error_middleware_maps_sentinel_to_status() {
    let source = r#"
package server

import "errors"

var ErrNotFound = errors.New("not found")

func ErrorHandler() gin.HandlerFunc {
    return func(c *gin.Context) {
        c.Next()
        if errors.Is(c.Errors.Last(), ErrNotFound) {
            c.JSON(http.StatusNotFound, gin.H{"error": "not found"})
        }
    }
}

func Setup() *gin.Engine {
    r := gin.New()
    r.Use(ErrorHandler)
    r.GET("/items", listItems)
    return r
}

func listItems(c *gin.Context) {}
"#;
    let nodes = vec![
        function(
            "server.go::ErrorHandler",
            "ErrorHandler",
            "server.go",
            8,
            16,
        ),
        function("server.go::Setup", "Setup", "server.go", 18, 23),
        function("server.go::listItems", "listItems", "server.go", 25, 25),
    ];
    let facts = facts(Language::Go, "server.go", source, nodes);
    let mapping: Vec<&ExceptionMapping> = facts
        .exception_mappings
        .iter()
        .filter(|mapping| mapping.error_type == "ErrNotFound")
        .collect();
    assert_eq!(mapping.len(), 1, "{:?}", facts.exception_mappings);
    assert_eq!(mapping[0].http_status, 404);
    assert_eq!(mapping[0].handler, "ErrorHandler");
    assert!(mapping[0].global);
    assert_eq!(mapping[0].line, 12);
}

/// `wire.Build(...)` 与 `New*` 手动装配进入 `DiBinding`(构造返回类型 → 构造函数)。
#[test]
fn gin_wire_and_manual_constructors_become_di_bindings() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func NewUserRepository() *UserRepository {
    return &UserRepository{}
}

func NewUserService(repo *UserRepository) *UserService {
    return &UserService{repo: repo}
}

func wireApp() *UserService {
    return wire.Build(NewUserRepository, NewUserService)
}

func main() {
    service := NewUserService(NewUserRepository())
    _ = service
}

func Router() *gin.Engine {
    return gin.New()
}
"#;
    let facts = facts(Language::Go, "server.go", source, Vec::new());
    let bindings: Vec<(String, String, Option<String>)> = facts
        .di_bindings
        .iter()
        .map(|binding| {
            (
                binding.interface.clone(),
                binding.implementation.clone(),
                binding.qualifier.clone(),
            )
        })
        .collect();
    assert!(
        bindings.contains(&(
            "UserRepository".to_string(),
            "NewUserRepository".to_string(),
            Some("wire".to_string())
        )),
        "{bindings:?}"
    );
    assert!(
        bindings.contains(&(
            "UserService".to_string(),
            "NewUserService".to_string(),
            Some("wire".to_string())
        )),
        "{bindings:?}"
    );
    assert!(
        bindings.contains(&(
            "UserService".to_string(),
            "NewUserService".to_string(),
            Some("manual".to_string())
        )),
        "{bindings:?}"
    );
    assert!(
        facts
            .di_bindings
            .iter()
            .all(|binding| binding.framework == "gin" && !binding.primary),
        "{:?}",
        facts.di_bindings
    );
}

// ---------------------------------------------------------------------------
// Spring
// ---------------------------------------------------------------------------

/// Filter/Interceptor/Aspect/Advice 的七槽位顺序、异常跳过与自调用标记。
#[test]
fn spring_seven_slots_exception_advice_and_self_invocation() {
    let source = r#"
package com.example.web;

@Component
@Order(1)
public class AuthFilter implements Filter {
    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain) {
        chain.doFilter(request, response);
    }
}

@Component
public class AuditInterceptor implements HandlerInterceptor {
    @Override
    public boolean preHandle(HttpServletRequest request, HttpServletResponse response, Object handler) {
        return true;
    }

    @Override
    public void postHandle(HttpServletRequest request, HttpServletResponse response, Object handler, ModelAndView modelAndView) {
    }

    @Override
    public void afterCompletion(HttpServletRequest request, HttpServletResponse response, Object handler, Exception ex) {
    }
}

@Aspect
@Component
public class LoggingAspect {
    @Around("execution(* com.example.web.*Controller.*(..))")
    public Object around(ProceedingJoinPoint joinPoint) throws Throwable {
        return joinPoint.proceed();
    }

    @AfterThrowing(pointcut = "execution(* com.example.*.*(..))", throwing = "ex")
    public void afterThrowing(Throwable ex) {
    }
}

@RestControllerAdvice
public class GlobalExceptionHandler {
    @ExceptionHandler(NotFoundException.class)
    @ResponseStatus(HttpStatus.NOT_FOUND)
    public ResponseEntity<ApiError> handleNotFound(NotFoundException ex) {
        return ResponseEntity.status(HttpStatus.NOT_FOUND).body(new ApiError());
    }

    @ExceptionHandler(IllegalArgumentException.class)
    public ResponseEntity<ApiError> handleBadRequest(IllegalArgumentException ex) {
        return ResponseEntity.status(400).body(new ApiError());
    }
}

@RestController
@RequestMapping("/users")
public class UserController {
    @GetMapping("/{id}")
    public User get(@PathVariable Long id) {
        return service.find(id);
    }

    @Transactional
    public void update(Long id) {
        update(id, true);
        this.update(id, true);
        other.update(id, true);
    }
}
"#;
    let nodes = vec![
        function(
            "UserController.java::get",
            "get",
            "src/main/java/UserController.java",
            60,
            62,
        ),
        function(
            "UserController.java::update",
            "update",
            "src/main/java/UserController.java",
            65,
            67,
        ),
    ];
    let facts = facts(
        Language::Java,
        "src/main/java/UserController.java",
        source,
        nodes,
    );

    let pre = chain(&facts, "pre");
    assert!(
        pre.contains(&(PipelineSlot::PreRouting, "AuthFilter".to_string(), 1_001)),
        "{pre:?}"
    );
    assert!(
        pre.contains(&(
            PipelineSlot::PreGuard,
            "AuditInterceptor.preHandle".to_string(),
            2_000
        )),
        "{pre:?}"
    );
    assert!(
        pre.contains(&(
            PipelineSlot::HandlerCore,
            "LoggingAspect.around".to_string(),
            4_000
        )),
        "{pre:?}"
    );

    let post = chain(&facts, "post");
    assert!(
        post.iter()
            .any(|(slot, label, _)| *slot == PipelineSlot::PostTransform
                && label == "LoggingAspect.afterThrowing"),
        "{post:?}"
    );
    assert!(
        post.iter()
            .any(|(slot, label, _)| *slot == PipelineSlot::PostTransform
                && label == "LoggingAspect.around"),
        "{post:?}"
    );
    let post_handle = binding(&facts, "AuditInterceptor.postHandle", "post");
    assert_eq!(post_handle.slot, PipelineSlot::PostTransform);
    assert!(
        post_handle.skips_post_on_exception,
        "Controller 抛异常时 postHandle 完全跳过"
    );
    let filter_post = binding(&facts, "AuthFilter", "post");
    assert_eq!(filter_post.slot, PipelineSlot::PostTransform);
    assert!(filter_post.after_response);
    let completion = binding(&facts, "AuditInterceptor.afterCompletion", "post");
    assert_eq!(completion.slot, PipelineSlot::TeardownAndAsync);
    assert!(completion.after_response);

    let mappings: Vec<(String, u16, bool)> = facts
        .exception_mappings
        .iter()
        .map(|mapping| {
            (
                mapping.error_type.clone(),
                mapping.http_status,
                mapping.global,
            )
        })
        .collect();
    assert!(
        mappings.contains(&("NotFoundException".to_string(), 404, true)),
        "{mappings:?}"
    );
    assert!(
        mappings.contains(&("IllegalArgumentException".to_string(), 400, true)),
        "{mappings:?}"
    );

    let self_calls: Vec<&DiBinding> = facts
        .di_bindings
        .iter()
        .filter(|binding| binding.self_invocation)
        .collect();
    assert_eq!(self_calls.len(), 2, "{self_calls:?}");
    for binding in &self_calls {
        assert_eq!(binding.interface, "UserController");
        assert_eq!(binding.implementation, "UserController::update");
        assert_eq!(binding.qualifier.as_deref(), Some("self-invocation"));
    }
    assert_eq!(self_calls[0].line, 66);
    assert_eq!(self_calls[1].line, 67);
}

/// `preHandle`/`doFilter` 方法体的中止响应写入 Pre 槽位 `abort_status`;
/// `postHandle`/`afterCompletion` 不伪造中止。
#[test]
fn spring_pre_handle_and_filter_abort_status() {
    let source = r#"
package com.example.web;

@Component
@Order(1)
public class TraceFilter implements Filter {
    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain) {
        response.sendError(401);
        chain.doFilter(request, response);
    }
}

@Component
public class AuthInterceptor implements HandlerInterceptor {
    @Override
    public boolean preHandle(HttpServletRequest request, HttpServletResponse response, Object handler) {
        response.sendError(HttpServletResponse.SC_UNAUTHORIZED);
        return false;
    }

    @Override
    public void postHandle(HttpServletRequest request, HttpServletResponse response, Object handler, ModelAndView modelAndView) {
        response.setStatus(503);
    }

    @Override
    public void afterCompletion(HttpServletRequest request, HttpServletResponse response, Object handler, Exception ex) {
        response.setStatus(500);
    }
}

@Component
public class RateLimitInterceptor implements HandlerInterceptor {
    @Override
    public boolean preHandle(HttpServletRequest request, HttpServletResponse response, Object handler) {
        response.setStatus(429);
        return false;
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/WebConfig.java",
        source,
        Vec::new(),
    );

    let filter = binding(&facts, "TraceFilter", "pre");
    assert_eq!(filter.slot, PipelineSlot::PreRouting);
    assert_eq!(
        filter.abort_status,
        Some(401),
        "Filter doFilter 的 sendError 是入栈中止"
    );

    let auth = binding(&facts, "AuthInterceptor.preHandle", "pre");
    assert_eq!(auth.slot, PipelineSlot::PreGuard);
    assert_eq!(auth.abort_status, Some(401), "SC_UNAUTHORIZED 归一为 401");
    assert_eq!(
        binding(&facts, "RateLimitInterceptor.preHandle", "pre").abort_status,
        Some(429)
    );

    assert_eq!(
        binding(&facts, "AuthInterceptor.postHandle", "post").abort_status,
        None,
        "postHandle 不伪造中止"
    );
    assert_eq!(
        binding(&facts, "AuthInterceptor.afterCompletion", "post").abort_status,
        None,
        "afterCompletion 不伪造中止"
    );
    assert_eq!(
        binding(&facts, "TraceFilter", "post").abort_status,
        None,
        "Filter 退出不是入栈中止"
    );
}

/// 控制器局部 `@ExceptionHandler`:只绑定到本类已映射的处理函数。
#[test]
fn spring_controller_local_exception_handler_binds_mapped_methods() {
    let source = r#"
package com.example.web;

@RestController
public class UserController {
    @GetMapping("/users/{id}")
    public User get(@PathVariable Long id) {
        return service.find(id);
    }

    @ExceptionHandler(NotFoundException.class)
    @ResponseStatus(HttpStatus.NOT_FOUND)
    public ResponseEntity<ApiError> handleNotFound(NotFoundException ex) {
        return ResponseEntity.status(404).body(null);
    }
}
"#;
    let nodes = vec![
        function(
            "UserController.java::get",
            "get",
            "src/main/java/UserController.java",
            7,
            9,
        ),
        function(
            "UserController.java::handleNotFound",
            "handleNotFound",
            "src/main/java/UserController.java",
            13,
            15,
        ),
    ];
    let facts = facts(
        Language::Java,
        "src/main/java/UserController.java",
        source,
        nodes,
    );
    let mapping: Vec<&ExceptionMapping> = facts
        .exception_mappings
        .iter()
        .filter(|mapping| mapping.error_type == "NotFoundException")
        .collect();
    assert_eq!(mapping.len(), 1, "{:?}", facts.exception_mappings);
    assert_eq!(mapping[0].http_status, 404);
    assert!(!mapping[0].global, "控制器局部处理器不是全局映射");
    assert_eq!(
        mapping[0].handler_id.as_deref(),
        Some("UserController.java::get")
    );
    assert_eq!(mapping[0].priority, 0);
}

/// `@Bean`/`@Service implements`/`@Primary`/`@Qualifier` 的装配绑定。
#[test]
fn spring_bean_di_bindings() {
    let source = r#"
package com.example;

@Service
@Primary
public class UserServiceImpl implements UserService, Auditable {
}

@Configuration
public class AppConfig {
    @Bean
    @Qualifier("primaryStore")
    public UserStore userStore() {
        return new JdbcUserStore();
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/AppConfig.java",
        source,
        Vec::new(),
    );
    let implementations: Vec<(String, String, bool, Option<String>)> = facts
        .di_bindings
        .iter()
        .map(|binding| {
            (
                binding.interface.clone(),
                binding.implementation.clone(),
                binding.primary,
                binding.qualifier.clone(),
            )
        })
        .collect();
    assert!(
        implementations.contains(&(
            "UserService".to_string(),
            "UserServiceImpl".to_string(),
            true,
            None
        )),
        "{implementations:?}"
    );
    assert!(
        implementations.contains(&(
            "Auditable".to_string(),
            "UserServiceImpl".to_string(),
            true,
            None
        )),
        "{implementations:?}"
    );
    assert!(
        implementations.contains(&(
            "UserStore".to_string(),
            "userStore".to_string(),
            false,
            Some("primaryStore".to_string())
        )),
        "{implementations:?}"
    );
}

/// 测试目录里的 Bean/自调用不进入事实(避免把测试装配当成生产管道)。
#[test]
fn spring_test_sources_are_ignored_for_di() {
    let source = r#"
package com.example;

@Service
public class FakeUserService implements UserService {
    @Transactional
    public void update(Long id) {
        update(id, true);
    }
}
"#;
    for path in [
        "src/test/java/FakeUserServiceTest.java",
        // 工作区根相对路径(没有前导 `/`)同样不采集。
        "tests/FakeUserService.java",
        "__tests__/FakeUserService.java",
    ] {
        let facts = facts(Language::Java, path, source, Vec::new());
        assert!(
            facts.di_bindings.is_empty(),
            "{path}: {:?}",
            facts.di_bindings
        );
    }
}

// ---------------------------------------------------------------------------
// FastAPI
// ---------------------------------------------------------------------------

/// LIFO 中间件、依赖作用域(request/function)、Pydantic 422 与异常处理映射。
#[test]
fn fastapi_middleware_lifo_dep_scopes_and_validation() {
    let source = r#"
from fastapi import Depends, FastAPI, HTTPException, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel

class Item(BaseModel):
    name: str

app = FastAPI()
router = APIRouter(prefix="/api", dependencies=[Depends(verify_token)])

def get_db():
    db = Session()
    try:
        yield db
    finally:
        db.close()

def get_feature_flag():
    yield True

def verify_token():
    return True

def audit():
    return None

class MiddlewareA:
    async def __call__(self, scope, receive, send):
        await self.app(scope, receive, send)

class MiddlewareB:
    async def __call__(self, scope, receive, send):
        await self.app(scope, receive, send)

app.add_middleware(MiddlewareA)
app.add_middleware(MiddlewareB)

@app.middleware("http")
async def add_process_time(request: Request, call_next):
    response = await call_next(request)
    return response

@app.exception_handler(NotFoundError)
async def not_found_handler(request: Request, exc: NotFoundError):
    return JSONResponse(status_code=404, content={})

@router.get("/items/{item_id}", dependencies=[Depends(audit)])
async def read_item(
    item_id: int,
    item: Item,
    flag: bool = Depends(get_feature_flag, scope="function"),
    db: Session = Depends(get_db),
):
    if item_id == 0:
        raise HTTPException(status_code=404, detail="missing")
    return item

app.include_router(router)
"#;
    let nodes = vec![
        function("main.py::get_db", "get_db", "main.py", 12, 17),
        function(
            "main.py::get_feature_flag",
            "get_feature_flag",
            "main.py",
            19,
            20,
        ),
        function("main.py::verify_token", "verify_token", "main.py", 22, 23),
        function("main.py::audit", "audit", "main.py", 25, 26),
        function(
            "main.py::add_process_time",
            "add_process_time",
            "main.py",
            40,
            42,
        ),
        function(
            "main.py::not_found_handler",
            "not_found_handler",
            "main.py",
            45,
            46,
        ),
        function("main.py::read_item", "read_item", "main.py", 49, 57),
    ];
    let facts = facts(Language::Python, "main.py", source, nodes);

    let pre = chain(&facts, "pre");
    assert_eq!(
        pre.iter()
            .filter(|(slot, _, _)| *slot == PipelineSlot::PreRouting)
            .map(|(_, label, order)| (label.clone(), *order))
            .collect::<Vec<_>>(),
        vec![
            ("add_process_time".to_string(), 1),
            ("MiddlewareB".to_string(), 2),
            ("MiddlewareA".to_string(), 3),
        ],
        "后注册的 ASGI 中间件在最外层"
    );
    let process_time = binding(&facts, "add_process_time", "pre");
    assert_eq!(process_time.continuation_line, Some(41));

    // request 作用域的 yield 依赖:清理在响应之后。
    let db_pre = binding(&facts, "Depends(get_db)", "pre");
    assert_eq!(db_pre.slot, PipelineSlot::PreGuard);
    assert_eq!(
        db_pre.handler_id.as_deref(),
        Some("main.py::read_item"),
        "参数依赖绑定到路由处理函数"
    );
    let db_post = binding(&facts, "Depends(get_db)", "post");
    assert_eq!(db_post.slot, PipelineSlot::TeardownAndAsync);
    assert!(db_post.after_response);

    // 显式 scope="function":清理在响应发送之前。
    let flag_post = binding(&facts, "Depends(get_feature_flag)", "post");
    assert_eq!(flag_post.slot, PipelineSlot::PostTransform);
    assert!(!flag_post.after_response);

    // APIRouter(dependencies=) 与路由装饰器 dependencies= 的层序。
    assert_eq!(binding(&facts, "Depends(verify_token)", "pre").order, 2_000);
    assert_eq!(binding(&facts, "Depends(audit)", "pre").order, 3_000);

    // Pydantic 校验守卫短路 422。
    let validation: Vec<&MiddlewareBinding> = phase(&facts, "pre")
        .into_iter()
        .filter(|binding| binding.slot == PipelineSlot::PreTransform)
        .collect();
    assert_eq!(validation.len(), 1, "{validation:?}");
    assert_eq!(validation[0].abort_status, Some(422));

    let mappings: Vec<(String, u16, bool)> = facts
        .exception_mappings
        .iter()
        .map(|mapping| {
            (
                mapping.error_type.clone(),
                mapping.http_status,
                mapping.global,
            )
        })
        .collect();
    assert!(
        mappings.contains(&("RequestValidationError".to_string(), 422, true)),
        "{mappings:?}"
    );
    assert!(
        mappings.contains(&("NotFoundError".to_string(), 404, true)),
        "{mappings:?}"
    );
    assert!(
        mappings.contains(&("HTTPException".to_string(), 404, false)),
        "{mappings:?}"
    );
    let raised: Vec<&ExceptionMapping> = facts
        .exception_mappings
        .iter()
        .filter(|mapping| mapping.error_type == "HTTPException")
        .collect();
    assert_eq!(raised[0].handler_id.as_deref(), Some("main.py::read_item"));
}

/// `@app.middleware`/`add_middleware` 的短路响应状态落 pre binding;
/// 无法唯一识别实现时保守为 `None`,且 LIFO 顺序不变。
#[test]
fn fastapi_middleware_short_circuit_status_becomes_abort() {
    let source = r#"
from fastapi import FastAPI, Request
from fastapi.responses import JSONResponse

app = FastAPI()

class RateLimitMiddleware:
    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        return JSONResponse(status_code=429, content={})

class PassthroughMiddleware:
    async def __call__(self, scope, receive, send):
        await self.app(scope, receive, send)

app.add_middleware(RateLimitMiddleware)
app.add_middleware(PassthroughMiddleware)
app.add_middleware(ThirdPartyMiddleware)

@app.middleware("http")
async def auth_gate(request: Request, call_next):
    if not token:
        return JSONResponse(status_code=401, content={})
    return await call_next(request)
"#;
    let nodes = vec![function(
        "main.py::auth_gate",
        "auth_gate",
        "main.py",
        23,
        26,
    )];
    let facts = facts(Language::Python, "main.py", source, nodes);

    let rate_limit = binding(&facts, "RateLimitMiddleware", "pre");
    assert_eq!(rate_limit.abort_status, Some(429));
    assert_eq!(rate_limit.order, 4, "后注册的中间件在最外层");

    let gate = binding(&facts, "auth_gate", "pre");
    assert_eq!(gate.abort_status, Some(401));
    assert_eq!(gate.order, 1);
    assert_eq!(gate.continuation_line, Some(26));

    assert_eq!(
        binding(&facts, "PassthroughMiddleware", "pre").abort_status,
        None
    );
    assert_eq!(
        binding(&facts, "ThirdPartyMiddleware", "pre").abort_status,
        None,
        "本文件无法识别的实现保守为 None"
    );
    for label in [
        "RateLimitMiddleware",
        "PassthroughMiddleware",
        "ThirdPartyMiddleware",
        "auth_gate",
    ] {
        assert_eq!(
            binding(&facts, label, "post").abort_status,
            None,
            "出栈阶段不伪造中止"
        );
    }
}

/// `Depends(fn)` 函数体里的 `raise HTTPException(status_code=401)` 写入 PreGuard 的
/// `abort_status`;yield 清理阶段不重复中止。
#[test]
fn fastapi_dependency_http_exception_sets_pre_abort() {
    let source = r#"
from fastapi import Depends, FastAPI, HTTPException

app = FastAPI()

def auth_jwt(token: str = None):
    if not token:
        raise HTTPException(status_code=401, detail="missing token")
    return token

def get_db():
    db = Session()
    try:
        yield db
    finally:
        db.close()

@app.get("/items")
async def read_items(user=Depends(auth_jwt), db: Session = Depends(get_db)):
    return []
"#;
    let nodes = vec![
        function("main.py::auth_jwt", "auth_jwt", "main.py", 6, 9),
        function("main.py::get_db", "get_db", "main.py", 11, 16),
        function("main.py::read_items", "read_items", "main.py", 19, 20),
    ];
    let facts = facts(Language::Python, "main.py", source, nodes);

    let auth = binding(&facts, "Depends(auth_jwt)", "pre");
    assert_eq!(auth.slot, PipelineSlot::PreGuard);
    assert_eq!(
        auth.abort_status,
        Some(401),
        "依赖里的 HTTPException 401 是入栈短路"
    );
    assert!(!auth.abort_requires_guard);
    assert_eq!(
        auth.handler_id.as_deref(),
        Some("main.py::read_items"),
        "依赖仍绑定到路由处理函数"
    );

    // 没有 yield 的依赖没有清理事实。
    assert!(
        phase(&facts, "post")
            .into_iter()
            .all(|binding| !binding.label.starts_with("Depends(auth_jwt)")),
        "{:?}",
        chain(&facts, "post")
    );

    // 带 yield 的依赖有清理事实,但清理阶段不携带 abort。
    let db_pre = binding(&facts, "Depends(get_db)", "pre");
    assert_eq!(db_pre.abort_status, None);
    let db_post = binding(&facts, "Depends(get_db)", "post");
    assert_eq!(db_post.slot, PipelineSlot::TeardownAndAsync);
    assert_eq!(db_post.abort_status, None);
    assert!(
        phase(&facts, "post")
            .into_iter()
            .all(|binding| binding.abort_status.is_none()),
        "出栈/清理阶段不复制中止状态"
    );
}

// ---------------------------------------------------------------------------
// TS / JS 前端
// ---------------------------------------------------------------------------

/// axios 请求拦截器 LIFO、响应拦截器 FIFO、401 提示与 fetch 状态分支。
#[test]
fn ts_axios_interceptors_and_fetch_status_guards() {
    let source = r#"
import axios from 'axios';

const api = axios.create({ baseURL: '/api' });

api.interceptors.request.use((config) => {
  config.headers.Authorization = token;
  return config;
});

api.interceptors.request.use(addTraceId, (error) => Promise.reject(error));

api.interceptors.response.use(
  (response) => response,
  (error) => {
    if (error.response.status === 401) {
      refreshToken();
    }
    return Promise.reject(error);
  },
);

async function loadUsers() {
  const res = await fetch('/api/users');
  if (!res.ok) {
    throw new Error('failed');
  }
  if (res.status === 404) {
    return [];
  }
  return res.json();
}
"#;
    let nodes = vec![function(
        "web/api.ts::loadUsers",
        "loadUsers",
        "web/api.ts",
        21,
        31,
    )];
    let facts = facts(Language::TypeScript, "web/api.ts", source, nodes);

    let mut interceptors: Vec<&ClientInterceptorFact> = facts.frontend_clients.iter().collect();
    interceptors.sort_by_key(|fact| (fact.slot, fact.order, fact.client.clone()));

    let request: Vec<(String, i32)> = interceptors
        .iter()
        .filter(|fact| fact.slot == PipelineSlot::PreGuard)
        .map(|fact| (fact.interceptor.clone(), fact.order))
        .collect();
    assert_eq!(
        request,
        vec![("addTraceId".to_string(), 1), ("anonymous".to_string(), 2)],
        "请求拦截器后注册先执行"
    );
    assert!(
        interceptors
            .iter()
            .any(|fact| fact.slot == PipelineSlot::PreTransform && fact.client == "api"),
        "请求失败回调落在 PreTransform"
    );

    let mut response: Vec<(String, i32, Option<u16>)> = interceptors
        .iter()
        .filter(|fact| fact.slot == PipelineSlot::PostTransform && fact.client == "api")
        .map(|fact| (fact.interceptor.clone(), fact.order, fact.rejected_status))
        .collect();
    response.sort_by_key(|(_, order, status)| (*order, *status));
    assert_eq!(
        response,
        vec![
            ("anonymous".to_string(), 1, None),
            ("anonymous".to_string(), 1, Some(401)),
        ],
        "同一次 use 的成功/失败回调共享登记序号,错误分支带 401 提示"
    );

    let fetch_facts: Vec<&ClientInterceptorFact> = interceptors
        .iter()
        .copied()
        .filter(|fact| fact.client == "fetch")
        .collect();
    assert_eq!(fetch_facts.len(), 2, "{fetch_facts:?}");
    assert_eq!(fetch_facts[0].rejected_status, None);
    assert_eq!(fetch_facts[0].interceptor, "res.ok guard");
    assert_eq!(fetch_facts[1].rejected_status, Some(404));
    assert_eq!(
        fetch_facts[1].owner_fn.as_deref(),
        Some("web/api.ts::loadUsers")
    );
}

/// `ContractExtractor::enrich_source` 把管道事实 merge 进返回分片,注册名保持稳定。
#[test]
fn contract_extractor_merges_pipeline_facts_and_keeps_routes() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func Setup() *gin.Engine {
    r := gin.Default()
    r.GET("/items", listItems)
    return r
}

func listItems(c *gin.Context) {}
"#;
    let nodes = vec![
        function("server.go::Setup", "Setup", "server.go", 6, 10),
        function("server.go::listItems", "listItems", "server.go", 12, 12),
    ];
    let existing = FileFragment {
        nodes: nodes.clone(),
        ..FileFragment::default()
    };
    let file = SourceFile {
        path: "server.go",
        source,
        language: Language::Go,
    };
    let fragment = crate::ContractExtractor::new()
        .enrich_source(&file, &existing)
        .expect("enrich_source 不该失败");
    assert_eq!(crate::ContractExtractor::NAME, "contracts");
    assert!(
        fragment
            .nodes
            .iter()
            .any(|node| node.id == "endpoint:http:GET:/items"),
        "路由节点仍由契约扫描产出"
    );
    assert!(!fragment.flow_facts.is_empty(), "管道事实必须并入返回分片");
    // 同一分片还可能有其它制品提取器(状态副作用)的贡献,这里只比对管道部分。
    assert_eq!(
        fragment.flow_facts.middlewares,
        facts(Language::Go, "server.go", source, nodes).middlewares
    );
}

/// 同一份源码重复扫描结果完全一致(排序与去重确定)。
#[test]
fn pipeline_facts_are_deterministic() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func Setup() *gin.Engine {
    r := gin.Default()
    r.GET("/items", listItems)
    return r
}

func listItems(c *gin.Context) {}
"#;
    let nodes = vec![
        function("server.go::Setup", "Setup", "server.go", 6, 10),
        function("server.go::listItems", "listItems", "server.go", 12, 12),
    ];
    let first = facts(Language::Go, "server.go", source, nodes.clone());
    let second = facts(Language::Go, "server.go", source, nodes);
    assert_eq!(first, second);
    assert!(!first.is_empty());
}

// ---------------------------------------------------------------------------
// P0-8 / P1-ART-1:Axum 框架证据与洋葱序细节
// ---------------------------------------------------------------------------

/// 没有 axum/tower 证据的文件:普通 `.layer(...)`/`.with_state(...)` 不产生任何管道事实。
#[test]
fn axum_requires_framework_evidence_before_collecting_layers() {
    let source = r#"
// 普通业务代码:同名 `.layer(...)`/`.with_state(...)` 不是 Axum 中间件。
fn render(node: &Node) {
    node.topo_layer = source.layer(&node.id);
}

fn stateful(&self) -> Layer {
    topology.layer(&self).with_state(Store::new())
}
"#;
    let facts = facts(Language::Rust, "src/view/arch.rs", source, Vec::new());
    assert!(
        facts.is_empty(),
        "非 Axum 文件的 .layer/.with_state 不能污染全局: {:?}",
        facts
    );
}

/// `let mut app = Router::new()` 的变量名是 `app`;内联 `ServiceBuilder` 展开成正序层栈,
/// 不生成假 `ServiceBuilder` 层、也不反转 A/B。
#[test]
fn axum_mut_router_and_inline_service_builder_expand_in_onion_order() {
    let source = r#"
use axum::{middleware, routing::get, Router};
use tower::ServiceBuilder;

fn app() -> Router {
    let mut app = Router::new()
        .route("/items", get(list_items))
        .layer(
            ServiceBuilder::new()
                .layer(middleware::from_fn(auth))
                .layer(tower_http::trace::TraceLayer::new_for_http()),
        );
    app.with_state(AppState::new())
}

fn auth() {}
fn list_items() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 5, 15),
        function("m::auth", "auth", "src/main.rs", 17, 17),
        function("m::list_items", "list_items", "src/main.rs", 18, 18),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 1),
            (PipelineSlot::PreRouting, "TraceLayer".to_string(), 2),
        ],
        "ServiceBuilder 的 .layer(a).layer(b) 是正序:a 外层、b 内层"
    );
    assert_eq!(
        chain(&facts, "post"),
        vec![
            (PipelineSlot::PostTransform, "TraceLayer".to_string(), 1),
            (PipelineSlot::PostTransform, "from_fn(auth)".to_string(), 2),
        ]
    );
    assert!(
        facts
            .middlewares
            .iter()
            .all(|binding| !binding.label.contains("ServiceBuilder")),
        "{:?}",
        facts.middlewares
    );

    let state: Vec<&DiBinding> = facts
        .di_bindings
        .iter()
        .filter(|binding| binding.framework == "axum")
        .collect();
    assert_eq!(state.len(), 1, "{state:?}");
    assert_eq!(state[0].implementation, "AppState");
    assert_eq!(
        state[0].qualifier.as_deref(),
        Some("router:app"),
        "`let mut app` 的变量名必须是 app,不是 mut"
    );
}

/// 嵌套 `ServiceBuilder` 变量(`.layer(inner)`)按已展开的层栈内联,不生成假 `inner` 层。
#[test]
fn axum_nested_service_builder_variable_expands() {
    let source = r#"
use axum::{middleware, routing::get, Router};
use tower::ServiceBuilder;

fn app() -> Router {
    let inner = ServiceBuilder::new()
        .layer(middleware::from_fn(auth));
    Router::new()
        .route("/items", get(list_items))
        .layer(
            ServiceBuilder::new()
                .layer(inner)
                .layer(tower_http::trace::TraceLayer::new_for_http()),
        )
}

fn auth() {}
fn list_items() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 5, 16),
        function("m::auth", "auth", "src/main.rs", 18, 18),
        function("m::list_items", "list_items", "src/main.rs", 19, 19),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 1),
            (PipelineSlot::PreRouting, "TraceLayer".to_string(), 2),
        ]
    );
    assert!(
        facts
            .middlewares
            .iter()
            .all(|binding| binding.label != "inner"),
        "{:?}",
        facts.middlewares
    );
}

/// `.layer()` 与 `.route_layer()` 都只包裹声明时已注册的路由:之后注册的 `/late`
/// 只经过后声明的 `.layer`;`/early` 两者都经过。
#[test]
fn axum_layers_only_wrap_already_registered_routes() {
    let source = r#"
use axum::{middleware, routing::get, Router};

fn app() -> Router {
    let mut app = Router::new()
        .route("/early", get(early))
        .route_layer(middleware::from_fn(auth))
        .route("/late", get(late));
    app.layer(middleware::from_fn(trace))
}

fn early() {}
fn late() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 4, 10),
        function("m::early", "early", "src/main.rs", 12, 12),
        function("m::late", "late", "src/main.rs", 13, 13),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        endpoint_chain(&facts, "endpoint:http:GET:/early", "pre"),
        vec![
            (PipelineSlot::PreRouting, "from_fn(trace)".to_string(), 1),
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 2),
        ],
        "早注册的路由被 layer 与 route_layer 依次包裹"
    );
    assert_eq!(
        endpoint_chain(&facts, "endpoint:http:GET:/late", "pre"),
        vec![(PipelineSlot::PreRouting, "from_fn(trace)".to_string(), 1)],
        "之后注册的路由只经过在它之前声明的 layer"
    );
}

/// 交错 `.layer`/`.route_layer`:洋葱序就是声明逆序,不按类型分组;
/// 两者共用同一个入栈槽位,跨槽重排不会把 `route_layer`(外层)排到 `layer`(内层)之后。
#[test]
fn axum_interleaved_layer_and_route_layer_follow_declaration_order() {
    let source = r#"
use axum::{middleware, routing::get, Router};

fn app() -> Router {
    Router::new()
        .route("/x", get(x))
        .layer(middleware::from_fn(outer))
        .route_layer(middleware::from_fn(inner))
}

fn outer() {}
fn inner() {}
fn x() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 4, 9),
        function("m::outer", "outer", "src/main.rs", 11, 11),
        function("m::inner", "inner", "src/main.rs", 12, 12),
        function("m::x", "x", "src/main.rs", 13, 13),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "from_fn(inner)".to_string(), 1),
            (PipelineSlot::PreRouting, "from_fn(outer)".to_string(), 2),
        ],
        "后声明的 route_layer 在外层(order 更小)"
    );
    assert_eq!(
        chain(&facts, "post"),
        vec![
            (PipelineSlot::PostTransform, "from_fn(outer)".to_string(), 1),
            (PipelineSlot::PostTransform, "from_fn(inner)".to_string(), 2),
        ]
    );
    assert!(
        binding(&facts, "from_fn(inner)", "pre").matched_routes_only,
        "route_layer 不参与 404/405"
    );
    assert!(!binding(&facts, "from_fn(outer)", "pre").matched_routes_only);
}

/// 三条交错声明:入栈正序(外→内)与出栈逆序(内→外)必须是同一个洋葱的镜像,
/// 即使 `layer`/`route_layer` 在语义上分属不同挂载方式(STS R2-M7 ①)。
#[test]
fn axum_interleaved_layers_keep_onion_symmetry() {
    let source = r#"
use axum::{middleware, routing::get, Router};

fn app() -> Router {
    Router::new()
        .route("/x", get(x))
        .layer(middleware::from_fn(inner))
        .route_layer(middleware::from_fn(middle))
        .layer(middleware::from_fn(outer))
}

fn inner() {}
fn middle() {}
fn outer() {}
fn x() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 4, 10),
        function("m::inner", "inner", "src/main.rs", 12, 12),
        function("m::middle", "middle", "src/main.rs", 13, 13),
        function("m::outer", "outer", "src/main.rs", 14, 14),
        function("m::x", "x", "src/main.rs", 15, 15),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    let pre = endpoint_chain(&facts, "endpoint:http:GET:/x", "pre");
    let post = endpoint_chain(&facts, "endpoint:http:GET:/x", "post");
    assert_eq!(
        pre,
        vec![
            (PipelineSlot::PreRouting, "from_fn(outer)".to_string(), 1),
            (PipelineSlot::PreRouting, "from_fn(middle)".to_string(), 2),
            (PipelineSlot::PreRouting, "from_fn(inner)".to_string(), 3),
        ],
        "后声明在外层:入栈 order 1..n 就是真实洋葱外→内"
    );
    assert_eq!(
        post,
        vec![
            (PipelineSlot::PostTransform, "from_fn(inner)".to_string(), 1),
            (
                PipelineSlot::PostTransform,
                "from_fn(middle)".to_string(),
                2
            ),
            (PipelineSlot::PostTransform, "from_fn(outer)".to_string(), 3),
        ],
        "出栈是入栈的镜像(内→外)"
    );
    for (index, pre_entry) in pre.iter().enumerate() {
        assert_eq!(
            post.get(post.len().saturating_sub(index.saturating_add(1)))
                .map(|entry| entry.1.clone()),
            Some(pre_entry.1.clone()),
            "洋葱对称:{pre:?} vs {post:?}"
        );
    }
    // `route_layer` 的差异仍可分辨:只对已匹配路由生效,作用域是 Route。
    let middle = binding(&facts, "from_fn(middle)", "pre");
    assert!(middle.matched_routes_only);
    assert_eq!(middle.scope, karta_core::MiddlewareScope::Route);
    assert!(!binding(&facts, "from_fn(outer)", "pre").matched_routes_only);
    assert_eq!(
        binding(&facts, "from_fn(outer)", "pre").scope,
        karta_core::MiddlewareScope::Router
    );
}

/// 状态码识别排除 `Duration::from_millis(500)`、端口 `443` 与注释里的三位数字。
#[test]
fn axum_status_codes_ignore_durations_ports_and_comments() {
    let source = r#"
use axum::{middleware, routing::get, Router};
use std::time::Duration;

fn app() -> Router {
    Router::new()
        .route("/items", get(list_items))
        .layer(middleware::from_fn(limit))
}

async fn limit(next: Next) -> Response {
    // 窗口关闭时返回 404
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _addr = SocketAddr::from(([0, 0, 0, 0], 443));
    if closed() {
        return (429, "too many").into_response();
    }
    next.run(req).await
}

fn list_items() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 5, 10),
        function("m::limit", "limit", "src/main.rs", 11, 19),
        function("m::list_items", "list_items", "src/main.rs", 21, 21),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    let limit = binding(&facts, "from_fn(limit)", "pre");
    assert_eq!(
        limit.abort_status,
        Some(429),
        "500ms/443/注释里的 404 都不是状态码"
    );
}

/// Axum 文件里普通对象上的 `.layer(...)` 不能落成全局中间件。
#[test]
fn axum_layer_on_non_router_is_not_global() {
    let source = r#"
use axum::{routing::get, Router};

fn app() -> Router {
    Router::new().route("/items", get(list_items))
}

fn helper(store: &Store) {
    store.layer(&store.id);
}

fn list_items() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 4, 6),
        function("m::helper", "helper", "src/main.rs", 8, 10),
        function("m::list_items", "list_items", "src/main.rs", 12, 12),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);
    assert!(facts.middlewares.is_empty(), "{:?}", facts.middlewares);
}

// ---------------------------------------------------------------------------
// P1-ART-2:Gin 内联 Group 中间件、框架门禁与 Abort 判定
// ---------------------------------------------------------------------------

/// `r.Group("/v1", mw1, mw2)` 的内联中间件在创建时进链,与后续 `Use` 按声明序合并。
#[test]
fn gin_group_inline_middlewares_join_the_chain() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func Setup() *gin.Engine {
    r := gin.New()
    v1 := r.Group("/v1", Tenant, Trace)
    v1.Use(Auth)
    v1.GET("/items", listItems)
    return r
}

func Tenant(c *gin.Context) {}
func Trace(c *gin.Context) {}
func Auth(c *gin.Context) {}
func listItems(c *gin.Context) {}
"#;
    let nodes = vec![
        function("server.go::Setup", "Setup", "server.go", 6, 12),
        function("server.go::Tenant", "Tenant", "server.go", 14, 14),
        function("server.go::Trace", "Trace", "server.go", 15, 15),
        function("server.go::Auth", "Auth", "server.go", 16, 16),
        function("server.go::listItems", "listItems", "server.go", 17, 17),
    ];
    let facts = facts(Language::Go, "server.go", source, nodes);

    assert_eq!(
        endpoint_chain(&facts, "endpoint:http:GET:/v1/items", "pre"),
        vec![
            (PipelineSlot::PreGuard, "Tenant".to_string(), 1),
            (PipelineSlot::PreGuard, "Trace".to_string(), 2),
            (PipelineSlot::PreGuard, "Auth".to_string(), 3),
        ]
    );
    assert_eq!(
        binding(&facts, "Tenant", "pre").scope,
        karta_core::MiddlewareScope::Group
    );
}

/// 没有 Gin 证据的 Go 文件:.Use()/.Get()/NewFoo() 不产生路由、中间件或 DI 事实。
#[test]
fn gin_requires_framework_evidence() {
    let source = r#"
package store

func Setup() {
    s := NewStore()
    s.Use(cache)
    s.Get("/key")
}

func NewStore() *Store {
    return &Store{}
}
"#;
    let facts = facts(Language::Go, "store.go", source, Vec::new());
    assert!(facts.is_empty(), "{:?}", facts);
}

/// `Abort` 词边界、多行 `AbortWithStatusJSON` 后的 `return`、`IsAborted` 守卫。
#[test]
fn gin_abort_boundary_multiline_and_isaborted_guard() {
    let source = r#"
package server

import "github.com/gin-gonic/gin"

func Aborted(c *gin.Context) {
    if c.IsAborted() {
        return
    }
    c.Next()
}

func MultiLine(c *gin.Context) {
    if !ok(c) {
        c.AbortWithStatusJSON(401, gin.H{
            "error": "unauthorized",
        })
        return
    }
    c.Next()
}

func NoGuard(c *gin.Context) {
    if !ok(c) {
        c.AbortWithError(403, errAbort)
    }
    c.Next()
}

func Boundary(c *gin.Context) {
    handleAbort(401)
    c.Next()
}

func Setup() *gin.Engine {
    r := gin.New()
    r.Use(Aborted)
    r.Use(MultiLine)
    r.Use(NoGuard)
    r.Use(Boundary)
    r.GET("/x", health)
    return r
}

func health(c *gin.Context) {}
"#;
    let nodes = vec![
        function("server.go::Aborted", "Aborted", "server.go", 6, 11),
        function("server.go::MultiLine", "MultiLine", "server.go", 13, 21),
        function("server.go::NoGuard", "NoGuard", "server.go", 23, 28),
        function("server.go::Boundary", "Boundary", "server.go", 30, 33),
        function("server.go::Setup", "Setup", "server.go", 35, 43),
        function("server.go::health", "health", "server.go", 45, 45),
    ];
    let facts = facts(Language::Go, "server.go", source, nodes);

    let aborted = binding(&facts, "Aborted", "pre");
    assert_eq!(aborted.abort_status, None);
    assert!(
        !aborted.abort_requires_guard,
        "只有 IsAborted 守卫、没有 Abort 调用的中间件不应标记"
    );

    let multi = binding(&facts, "MultiLine", "pre");
    assert_eq!(multi.abort_status, Some(401));
    assert!(
        !multi.abort_requires_guard,
        "多行 AbortWithStatusJSON 后的 return 已经挡住后续代码"
    );

    let no_guard = binding(&facts, "NoGuard", "pre");
    assert_eq!(no_guard.abort_status, Some(403));
    assert!(no_guard.abort_requires_guard);

    let boundary = binding(&facts, "Boundary", "pre");
    assert_eq!(
        boundary.abort_status, None,
        "handleAbort(401) 不是 c.Abort*(401)"
    );
    assert!(!boundary.abort_requires_guard);
}

// ---------------------------------------------------------------------------
// P1-ART-3:Spring 继承解析、Filter LIFO、多行注解、局部作用域与自调用
// ---------------------------------------------------------------------------

/// `extends X implements Y` 的 superclass 解析到关键字边界,Filter 基类才能生效。
#[test]
fn spring_extends_implements_parses_superclass() {
    let source = r#"
package com.example.web;

@Component
@Order(2)
public class JwtFilter extends OncePerRequestFilter implements Ordered {
    @Override
    protected void doFilterInternal(HttpServletRequest request, HttpServletResponse response, FilterChain chain) {
        chain.doFilter(request, response);
    }
}

public class UserService extends BaseService implements Auditable {
    public void run() {
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/JwtFilter.java",
        source,
        Vec::new(),
    );
    let pre = chain(&facts, "pre");
    assert!(
        pre.contains(&(PipelineSlot::PreRouting, "JwtFilter".to_string(), 1_002)),
        "{pre:?}"
    );
    assert!(
        pre.iter().all(|(_, label, _)| label != "UserService"),
        "普通业务类不是 Filter: {pre:?}"
    );
}

/// Servlet Filter 出栈是 LIFO:`@Order` 越小越先进入、越后退出。
#[test]
fn spring_filter_post_exit_is_lifo() {
    let source = r#"
package com.example.web;

@Component
@Order(1)
public class FirstFilter implements Filter {
    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain) {
        chain.doFilter(request, response);
    }
}

@Component
@Order(2)
public class SecondFilter implements Filter {
    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain) {
        chain.doFilter(request, response);
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/Filters.java",
        source,
        Vec::new(),
    );
    let first = binding(&facts, "FirstFilter", "post").order;
    let second = binding(&facts, "SecondFilter", "post").order;
    assert!(
        second < first,
        "@Order(2) 后进入先退出: second={second} first={first}"
    );
    assert_eq!(
        binding(&facts, "FirstFilter", "pre").order,
        1_001,
        "入栈仍是 @Order 正序"
    );
}

/// 多行 `@ExceptionHandler({...})` 与 `@ResponseStatus(...)` 都要解析,不能丢注解。
#[test]
fn spring_multiline_annotations_are_parsed() {
    let source = r#"
package com.example.web;

@RestController
@RequestMapping("/users")
public class UserController {
    @GetMapping("/{id}")
    public User get(Long id) {
        return null;
    }

    @ExceptionHandler({
        NotFoundException.class,
        IllegalStateException.class
    })
    @ResponseStatus(
        code = HttpStatus.NOT_FOUND
    )
    public ResponseEntity<ApiError> handle(Exception ex) {
        return null;
    }
}
"#;
    let nodes = vec![
        function(
            "UserController.java::get",
            "get",
            "src/main/java/UserController.java",
            8,
            10,
        ),
        function(
            "UserController.java::handle",
            "handle",
            "src/main/java/UserController.java",
            19,
            21,
        ),
    ];
    let facts = facts(
        Language::Java,
        "src/main/java/UserController.java",
        source,
        nodes,
    );
    let mappings: Vec<(String, u16, Option<String>)> = facts
        .exception_mappings
        .iter()
        .map(|mapping| {
            (
                mapping.error_type.clone(),
                mapping.http_status,
                mapping.handler_id.clone(),
            )
        })
        .collect();
    assert!(
        mappings.contains(&(
            "NotFoundException".to_string(),
            404,
            Some("UserController.java::get".to_string())
        )),
        "{mappings:?}"
    );
    assert!(
        mappings.contains(&(
            "IllegalStateException".to_string(),
            404,
            Some("UserController.java::get".to_string())
        )),
        "{mappings:?}"
    );
}

/// 控制器局部 `@InitBinder` 只绑定本控制器的映射方法;`@ControllerAdvice` 的才是全局。
#[test]
fn spring_init_binder_is_controller_local() {
    let source = r#"
package com.example.web;

@RestController
@RequestMapping("/users")
public class UserController {
    @InitBinder
    public void initBinder(WebDataBinder binder) {
    }

    @GetMapping("/{id}")
    public User get(Long id) {
        return null;
    }
}

@ControllerAdvice
public class GlobalBinder {
    @InitBinder
    public void globalBinder(WebDataBinder binder) {
    }
}
"#;
    let nodes = vec![function(
        "UserController.java::get",
        "get",
        "src/main/java/UserController.java",
        12,
        14,
    )];
    let facts = facts(
        Language::Java,
        "src/main/java/UserController.java",
        source,
        nodes,
    );

    let local = binding(&facts, "UserController.initBinder", "pre");
    assert_eq!(local.slot, PipelineSlot::PreTransform);
    assert_eq!(local.scope, karta_core::MiddlewareScope::Route);
    assert_eq!(
        local.handler_id.as_deref(),
        Some("UserController.java::get"),
        "局部 InitBinder 只作用于本控制器的映射方法"
    );

    let global = binding(&facts, "GlobalBinder.globalBinder", "pre");
    assert_eq!(global.scope, karta_core::MiddlewareScope::Global);
    assert_eq!(global.handler_id, None);
}

/// `is_filter` 需要证据:简单名 `Filter` 必须有 `@WebFilter` 或 `doFilter`,
/// 同名业务类(`filter(List<User>)`、日志 `Filter`)不算 Servlet Filter。
#[test]
fn spring_filter_requires_package_or_annotation_evidence() {
    let source = r#"
package com.example.domain;

public class QueryFilter implements Filter {
    public List<User> filter(List<User> users) {
        return users;
    }
}

public class LogFilter implements java.util.logging.Filter {
    public boolean isLoggable(LogRecord record) {
        return true;
    }
}
"#;
    let domain = facts(
        Language::Java,
        "src/main/java/domain/Filters.java",
        source,
        Vec::new(),
    );
    assert!(domain.middlewares.is_empty(), "{:?}", domain.middlewares);

    let web = r#"
package com.example.web;

@WebFilter("/api/*")
public class LegacyFilter implements Filter {
    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain) {
        chain.doFilter(request, response);
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/web/LegacyFilter.java",
        web,
        Vec::new(),
    );
    assert_eq!(
        binding(&facts, "LegacyFilter", "pre").slot,
        PipelineSlot::PreRouting
    );
}

/// 自调用扫描排除 `//` 注释与字符串字面量。
#[test]
fn spring_self_invocation_skips_comments_and_strings() {
    let source = r#"
package com.example;

@Service
public class UserService {
    @Transactional
    public void update(Long id) {
        // update(id, true);
        String note = "update(id, true)";
        update(id, true);
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/UserService.java",
        source,
        Vec::new(),
    );
    let self_calls: Vec<&DiBinding> = facts
        .di_bindings
        .iter()
        .filter(|binding| binding.self_invocation)
        .collect();
    assert_eq!(self_calls.len(), 1, "{self_calls:?}");
    assert_eq!(self_calls[0].line, 10);
}

// ---------------------------------------------------------------------------
// P1-ART-4:FastAPI 括号边界、LIFO 清理、Annotated、注入参数、叠放 handler
// ---------------------------------------------------------------------------

/// `Depends(...)` 的作用域只看自己的右括号:后面的 `scope="function"` 不污染前面。
#[test]
fn fastapi_depends_scope_is_bounded_to_its_own_call() {
    let source = r#"
from fastapi import Depends, FastAPI

app = FastAPI()

def dep_a():
    yield 1

def dep_b():
    yield 2

@app.get("/a", dependencies=[Depends(dep_a), Depends(dep_b, scope="function")])
async def route_a():
    return []

@app.get("/b")
async def route_b(db=Depends(dep_a), flag=Depends(dep_b, scope="function")):
    return []
"#;
    let nodes = vec![
        function("main.py::dep_a", "dep_a", "main.py", 6, 7),
        function("main.py::dep_b", "dep_b", "main.py", 9, 10),
        function("main.py::route_a", "route_a", "main.py", 13, 14),
        function("main.py::route_b", "route_b", "main.py", 17, 18),
    ];
    let facts = facts(Language::Python, "main.py", source, nodes);

    let a_posts: Vec<&MiddlewareBinding> = phase(&facts, "post")
        .into_iter()
        .filter(|binding| binding.label == "Depends(dep_a)")
        .collect();
    assert_eq!(a_posts.len(), 2, "{a_posts:?}");
    assert!(
        a_posts
            .iter()
            .all(|binding| binding.slot == PipelineSlot::TeardownAndAsync),
        "dep_a 是 request 作用域,不受后面 Depends 的 scope= 影响: {a_posts:?}"
    );

    let b_posts: Vec<&MiddlewareBinding> = phase(&facts, "post")
        .into_iter()
        .filter(|binding| binding.label == "Depends(dep_b)")
        .collect();
    assert_eq!(b_posts.len(), 2, "{b_posts:?}");
    assert!(
        b_posts
            .iter()
            .all(|binding| binding.slot == PipelineSlot::PostTransform),
        "dep_b 显式 function 作用域: {b_posts:?}"
    );
}

/// yield 依赖的清理是 LIFO:后进入的先 teardown。
#[test]
fn fastapi_yield_teardown_is_lifo() {
    let source = r#"
from fastapi import Depends, FastAPI

app = FastAPI()

def outer_dep():
    yield 1

def inner_dep():
    yield 2

@app.get("/items")
async def read_items(outer=Depends(outer_dep), inner=Depends(inner_dep)):
    return []
"#;
    let nodes = vec![
        function("main.py::outer_dep", "outer_dep", "main.py", 6, 7),
        function("main.py::inner_dep", "inner_dep", "main.py", 9, 10),
        function("main.py::read_items", "read_items", "main.py", 13, 14),
    ];
    let facts = facts(Language::Python, "main.py", source, nodes);

    assert_eq!(binding(&facts, "Depends(outer_dep)", "pre").order, 4_000);
    assert_eq!(binding(&facts, "Depends(inner_dep)", "pre").order, 4_001);
    assert_eq!(
        binding(&facts, "Depends(inner_dep)", "post").order,
        1,
        "后进入的依赖先清理"
    );
    assert_eq!(binding(&facts, "Depends(outer_dep)", "post").order, 2);
    assert_eq!(
        binding(&facts, "Depends(outer_dep)", "post").slot,
        PipelineSlot::TeardownAndAsync
    );
}

/// `Annotated[T, Depends(fn)]` 是依赖;`Request`/`BackgroundTasks` 等注入参数不产生 422。
#[test]
fn fastapi_annotated_depends_and_injected_params() {
    let source = r#"
from typing import Annotated

from fastapi import BackgroundTasks, Depends, FastAPI, Request

app = FastAPI()

class Session:
    pass

def get_db():
    db = Session()
    try:
        yield db
    finally:
        db.close()

@app.get("/items")
async def read_items(
    request: Request,
    background: BackgroundTasks,
    db: Annotated[Session, Depends(get_db)],
    item_id: int,
):
    return []

@app.get("/health")
async def health(request: Request, background: BackgroundTasks):
    return {}
"#;
    let nodes = vec![
        function("main.py::get_db", "get_db", "main.py", 11, 16),
        function("main.py::read_items", "read_items", "main.py", 19, 25),
        function("main.py::health", "health", "main.py", 28, 29),
    ];
    let facts = facts(Language::Python, "main.py", source, nodes);

    let db = binding(&facts, "Depends(get_db)", "pre");
    assert_eq!(db.handler_id.as_deref(), Some("main.py::read_items"));
    assert_eq!(db.slot, PipelineSlot::PreGuard);
    assert_eq!(
        binding(&facts, "Depends(get_db)", "post").slot,
        PipelineSlot::TeardownAndAsync
    );

    let validation: Vec<(String, Option<String>)> = phase(&facts, "pre")
        .into_iter()
        .filter(|binding| binding.slot == PipelineSlot::PreTransform)
        .map(|binding| (binding.label.clone(), binding.handler_id.clone()))
        .collect();
    assert_eq!(
        validation,
        vec![(
            "Pydantic read_items validation".to_string(),
            Some("main.py::read_items".to_string())
        )],
        "只有 item_id: int 触发校验;Request/BackgroundTasks/Depends 不触发"
    );
}

/// 叠放多个 `@app.exception_handler` 全部保留。
#[test]
fn fastapi_stacked_exception_handlers_are_all_kept() {
    let source = r#"
from fastapi import FastAPI
from fastapi.responses import JSONResponse

app = FastAPI()

class NotFoundError(Exception):
    pass

class ConflictError(Exception):
    pass

@app.exception_handler(NotFoundError)
@app.exception_handler(ConflictError)
async def handle(request, exc):
    return JSONResponse(status_code=409, content={})
"#;
    let nodes = vec![function("main.py::handle", "handle", "main.py", 15, 16)];
    let facts = facts(Language::Python, "main.py", source, nodes);
    let mappings: Vec<(String, u16)> = facts
        .exception_mappings
        .iter()
        .map(|mapping| (mapping.error_type.clone(), mapping.http_status))
        .collect();
    assert!(
        mappings.contains(&("NotFoundError".to_string(), 409)),
        "{mappings:?}"
    );
    assert!(
        mappings.contains(&("ConflictError".to_string(), 409)),
        "{mappings:?}"
    );
}

/// `include_router(..., dependencies=[...])` 的挂载依赖不能丢。
#[test]
fn fastapi_include_router_dependencies_are_kept() {
    let source = r#"
from fastapi import APIRouter, Depends, FastAPI

app = FastAPI()
router = APIRouter(prefix="/api")

def verify_token():
    return True

@router.get("/items")
async def list_items():
    return []

app.include_router(router, dependencies=[Depends(verify_token)])
"#;
    let nodes = vec![
        function("main.py::verify_token", "verify_token", "main.py", 7, 8),
        function("main.py::list_items", "list_items", "main.py", 11, 12),
    ];
    let facts = facts(Language::Python, "main.py", source, nodes);

    let dep = binding(&facts, "Depends(verify_token)", "pre");
    assert_eq!(dep.handler_id.as_deref(), Some("main.py::list_items"));
    assert_eq!(dep.scope, karta_core::MiddlewareScope::Router);
    assert_eq!(dep.order, 2_000);
}

/// 无 FastAPI/Starlette 证据时不采集;注释与字符串里的 `HTTPException` 不算抛出。
#[test]
fn fastapi_requires_framework_evidence_and_ignores_comments() {
    let plain = r#"
class HTTPException(Exception):
    pass

def check(status_code: int = 401):
    raise HTTPException(status_code=401)

def render():
    return "HTTPException(status_code=403)"
"#;
    let worker = facts(Language::Python, "worker.py", plain, Vec::new());
    assert!(worker.is_empty(), "{:?}", worker);

    let source = r#"
from fastapi import FastAPI, HTTPException

app = FastAPI()

@app.get("/items")
async def read_items():
    # raise HTTPException(status_code=401, detail="commented")
    note = "raise HTTPException(status_code=402)"
    raise HTTPException(status_code=409, detail="real")
"#;
    let nodes = vec![function(
        "main.py::read_items",
        "read_items",
        "main.py",
        7,
        10,
    )];
    let facts = facts(Language::Python, "main.py", source, nodes);
    let raised: Vec<(u16, Option<String>)> = facts
        .exception_mappings
        .iter()
        .filter(|mapping| mapping.error_type == "HTTPException")
        .map(|mapping| (mapping.http_status, mapping.handler_id.clone()))
        .collect();
    assert_eq!(
        raised,
        vec![(409, Some("main.py::read_items".to_string()))],
        "注释与字符串里的 HTTPException 不是真实抛出"
    );
}

/// Python 的 `//` 是整除运算符:同一行里整除之后的 `raise HTTPException` 不能被当成
/// "行尾注释"截掉(与 R2-H5 的跨行遮罩同属一个扫描器)。
#[test]
fn fastapi_floor_division_does_not_hide_later_calls() {
    let source = r#"
from fastapi import FastAPI, HTTPException

app = FastAPI()

@app.get("/items")
async def list_items(page: int = 1):
    if page // size > 0: raise HTTPException(status_code=409)
    return []
"#;
    let nodes = vec![function(
        "main.py::list_items",
        "list_items",
        "main.py",
        6,
        8,
    )];
    let facts = facts(Language::Python, "main.py", source, nodes);
    let raised: Vec<u16> = facts
        .exception_mappings
        .iter()
        .filter(|mapping| mapping.error_type == "HTTPException")
        .map(|mapping| mapping.http_status)
        .collect();
    assert_eq!(
        raised,
        vec![409],
        "整除运算符不是注释,后面的 raise 必须被看到: {:?}",
        facts.exception_mappings
    );
}

// ---------------------------------------------------------------------------
// P1-ART-5:TS Client 真实 fetch 调用、ok 守卫、状态方向与测试文件
// ---------------------------------------------------------------------------

/// 只认真正的全局 `fetch(...)`;`refetch()`/`store.fetch()`/注释不算。
#[test]
fn ts_fetch_guard_requires_real_global_fetch() {
    let source = r#"
interface Res { ok: boolean; status: number; json(): Promise<unknown>; }
const store = { fetch: async (_: string) => ({}) };

async function load(): Promise<unknown> {
  // fetch('/commented')
  const again = () => store.fetch('/store');
  again();
  const res = await window.fetch('/api/users');
  if (!res.ok) {
    throw new Error('failed');
  }
  return res.json();
}
"#;
    let nodes = vec![function("web/api.ts::load", "load", "web/api.ts", 5, 14)];
    let facts = facts(Language::TypeScript, "web/api.ts", source, nodes);
    let fetch_facts: Vec<&ClientInterceptorFact> = facts
        .frontend_clients
        .iter()
        .filter(|fact| fact.client == "fetch")
        .collect();
    assert_eq!(fetch_facts.len(), 1, "{fetch_facts:?}");
    assert_eq!(fetch_facts[0].interceptor, "res.ok guard");
    assert_eq!(fetch_facts[0].line, 10);
}

/// `a !== b && res.ok` 不是取反守卫;`!res.ok` 才是。
#[test]
fn ts_ok_guard_ignores_unrelated_bang() {
    let source = r#"
async function load(a: boolean, b: boolean) {
  const res = await fetch('/x');
  if (a !== b && res.ok) {
    return res.json();
  }
  if (!res.ok) {
    throw new Error('failed');
  }
  return res.json();
}
"#;
    let nodes = vec![function("web/api.ts::load", "load", "web/api.ts", 2, 10)];
    let facts = facts(Language::TypeScript, "web/api.ts", source, nodes);
    let fetch_facts: Vec<&ClientInterceptorFact> = facts
        .frontend_clients
        .iter()
        .filter(|fact| fact.client == "fetch")
        .collect();
    assert_eq!(fetch_facts.len(), 1, "{fetch_facts:?}");
    assert_eq!(fetch_facts[0].interceptor, "res.ok guard");
    assert_eq!(fetch_facts[0].line, 7);
}

/// `status === 200` 是成功判断,不进 `rejected_status`;4xx/5xx 才进。
#[test]
fn ts_status_guard_only_rejects_error_status() {
    let source = r#"
async function load() {
  const res = await fetch('/x');
  if (res.status === 200) { return res.json(); }
  if (res.status === 404) { return []; }
  if (res.status >= 500) { throw new Error('server'); }
  return res.json();
}
"#;
    let nodes = vec![function("web/api.ts::load", "load", "web/api.ts", 2, 8)];
    let facts = facts(Language::TypeScript, "web/api.ts", source, nodes);
    let mut rejected: Vec<Option<u16>> = facts
        .frontend_clients
        .iter()
        .filter(|fact| fact.client == "fetch")
        .map(|fact| fact.rejected_status)
        .collect();
    rejected.sort();
    assert_eq!(rejected, vec![Some(404), Some(500)], "200 不是拒绝状态");
}

/// `use(undefined, onErr)` 只有错误回调,不产生 "undefined" 拦截器。
#[test]
fn ts_undefined_handler_is_not_an_interceptor() {
    let source = r#"
import axios from 'axios';

const api = axios.create({ baseURL: '/api' });

function onError(error: unknown) {
  return Promise.reject(error);
}

api.interceptors.response.use(undefined, onError);
"#;
    let facts = facts(Language::TypeScript, "web/api.ts", source, Vec::new());
    let labels: Vec<(String, PipelineSlot, Option<u16>)> = facts
        .frontend_clients
        .iter()
        .map(|fact| (fact.interceptor.clone(), fact.slot, fact.rejected_status))
        .collect();
    assert_eq!(
        labels,
        vec![("onError".to_string(), PipelineSlot::PostTransform, None)],
        "{labels:?}"
    );
}

/// 测试文件不采集前端拦截器与 fetch 守卫。
#[test]
fn ts_test_files_are_ignored() {
    let source = r#"
import axios from 'axios';

const api = axios.create({ baseURL: '/api' });
api.interceptors.response.use(undefined, onError);

async function load() {
  const res = await fetch('/api/users');
  if (!res.ok) {
    throw new Error('failed');
  }
  return res.json();
}
"#;
    for path in [
        "web/src/api/client.test.ts",
        "web/src/api/client.spec.ts",
        "web/src/__tests__/client.ts",
        // 工作区根相对路径(没有前导 `/`)同样不采集。
        "__tests__/client.ts",
        "tests/api/client.ts",
    ] {
        let facts = facts(Language::TypeScript, path, source, Vec::new());
        assert!(
            facts.frontend_clients.is_empty(),
            "{path}: {:?}",
            facts.frontend_clients
        );
    }
}

/// 测试路径判定:TS 测试文件与 Java `*Test.java` 命中,`Latest.java` 不命中。
#[test]
fn test_path_detection_keeps_java_case() {
    assert!(super::is_test_path("web/src/api/client.test.ts"));
    assert!(super::is_test_path("web/src/api/client.spec.tsx"));
    assert!(super::is_test_path("web/src/__tests__/client.ts"));
    assert!(super::is_test_path(
        "src/main/java/com/example/UserTest.java"
    ));
    assert!(super::is_test_path(
        "src/test/java/com/example/UserService.java"
    ));
    assert!(!super::is_test_path(
        "src/main/java/com/example/Latest.java"
    ));
    assert!(!super::is_test_path("web/src/api/client.ts"));
}

/// 工作区根相对路径(`__tests__/…`、`tests/…`)没有前导 `/` 也要命中,
/// 同时 `Latest.java`/`contest/` 这类同形名字不能误报(STS R2-M7 ③)。
#[test]
fn test_path_detection_accepts_workspace_relative_paths() {
    for path in [
        "__tests__/api.ts",
        "tests/handler.go",
        "test/a.py",
        "./tests/a.tsx",
        "web/__tests__/a.ts",
        "src/__mocks__/store.ts",
        "src\\tests\\handler.go",
        "tests/",
    ] {
        assert!(super::is_test_path(path), "应命中测试路径: {path}");
    }
    for path in [
        "Latest.java",
        "src/main/java/com/example/Latest.java",
        "contest/main.ts",
        "src/testing/helpers.ts",
        "app/main.go",
        "src/latest.ts",
        "testing/tests_runner.rs",
    ] {
        assert!(!super::is_test_path(path), "不应命中测试路径: {path}");
    }
}

// ---------------------------------------------------------------------------
// R2-H5:`code_only` 的行尾注释只遮到换行、Gin 导入证据不再被遮成死代码
// ---------------------------------------------------------------------------

/// 逻辑行(多物理行拼接)里的行尾注释只遮到下一个换行,后续物理行照常参与判断。
#[test]
fn code_only_stops_line_comment_at_newline() {
    let logical = "let status = 200; // 注释里的 401 不是语义\n    return 401;";
    let code = super::code_only(logical, super::CodeStyle::SlashChar);
    assert_eq!(code.len(), logical.len(), "遮罩后字节长度必须不变");
    assert!(code.contains("let status = 200;"), "{code:?}");
    assert!(!code.contains("注释"), "行尾注释要被遮掉: {code:?}");
    assert!(
        code.contains("return 401;"),
        "后续物理行不能被抹掉: {code:?}"
    );

    // Python 的 `#` 行注释同样只到行尾。
    let python = "status = 200  # 注释里的 401\nraise HTTPException(status_code=401)";
    let code = super::code_only(python, super::CodeStyle::Hash);
    assert_eq!(code.len(), python.len());
    assert!(
        code.contains("raise HTTPException(status_code=401)"),
        "{code:?}"
    );
    assert!(!code.contains("注释"), "{code:?}");
}

/// 多行块注释与 UTF-8/字符字面量:字节下标与字符边界不变,遮罩后仍是合法 UTF-8。
#[test]
fn code_only_keeps_utf8_bytes_and_masks_block_comments() {
    let line = "let note = \"中文 401\"; // 尾注释 403\nreturn 401;";
    let code = super::code_only(line, super::CodeStyle::SlashChar);
    assert_eq!(code.len(), line.len(), "中文按字节遮罩,长度不变");
    assert!(
        !code.contains("中文"),
        "字符串里的中文按字节遮成空格: {code:?}"
    );
    assert!(
        !code.contains("尾注释"),
        "行尾注释里的中文同样要遮掉: {code:?}"
    );
    assert!(code.contains("let note ="), "{code:?}");
    assert!(code.contains("return 401;"), "{code:?}");

    // 块注释跨行:从 `/*` 遮到 `*/`,后面的代码保留。
    let block = "let a = 1; /* 401\n 402 */ return 403;";
    let code = super::code_only(block, super::CodeStyle::SlashChar);
    assert_eq!(code.len(), block.len());
    assert!(code.contains("return 403;"), "{code:?}");
    assert!(!code.contains("401"), "{code:?}");

    // 字符字面量按 UTF-8 字符遮罩;生命周期 `&'static` 不是字符字面量,不能遮。
    let chars = "let emoji = '中'; let name: &'static str = \"x\"; // 尾";
    let code = super::code_only(chars, super::CodeStyle::SlashChar);
    assert_eq!(code.len(), chars.len());
    assert!(code.contains("&'static str"), "{code:?}");
    assert!(!code.contains("'中'"), "字符字面量要被遮罩: {code:?}");
}

/// Python 口径:`//` 是整除运算符、`/*` 不是注释,只有 `#` 才遮罩;
/// 同一行后续的调用不能被当成"行尾注释"截掉。
#[test]
fn code_only_hash_style_keeps_floor_division_and_block_like_slashes() {
    let line = "pages = total // size  # 分页";
    let code = super::code_only(line, super::CodeStyle::Hash);
    assert_eq!(code.len(), line.len(), "遮罩后字节长度不变");
    assert!(
        code.contains("pages = total // size"),
        "Python 的 // 是整除,不是注释: {code:?}"
    );
    assert!(!code.contains("分页"), "`#` 之后才是注释: {code:?}");

    // 同一物理行:整除之后还有真实调用,不能被截断。
    let call_after = "if page // size > 0: raise HTTPException(status_code=409)";
    let code = super::code_only(call_after, super::CodeStyle::Hash);
    assert!(
        code.contains("raise HTTPException(status_code=409)"),
        "整除后面的调用要保留: {code:?}"
    );

    // `/*` 在 Python 里也不是块注释开头,不能把后面整段遮掉。
    let block_like = "ratio = a /* b // c; cache.set(\"k\", 1)";
    let code = super::code_only(block_like, super::CodeStyle::Hash);
    assert!(
        code.contains("cache.set(\"k\", 1)") || code.contains("cache.set("),
        "`/*` 不是 Python 注释: {code:?}"
    );

    // `#` 行注释仍只遮到换行,后续物理行照常保留。
    let logical = "items = total // size  # 分页\nreturn repo.find(items)";
    let code = super::code_only(logical, super::CodeStyle::Hash);
    assert!(code.contains("return repo.find(items)"), "{code:?}");

    // C 系语言(`Slash`/`SlashChar`)的 `//` 仍然遮到行尾。
    for style in [super::CodeStyle::Slash, super::CodeStyle::SlashChar] {
        let code = super::code_only("let n = a / b; // 注释里的 401", style);
        assert!(!code.contains("401"), "{style:?}: {code:?}");
        assert!(code.contains("let n = a / b;"), "{style:?}: {code:?}");
    }
}

/// `strip_comments` 保留字符串原文(导入路径写在字符串里),只遮注释。
#[test]
fn strip_comments_keeps_string_literals_for_import_evidence() {
    let source = "import g \"github.com/gin-gonic/gin\"\n// import \"github.com/gin-gonic/gin\"\n";
    let stripped = super::strip_comments(source, super::CodeStyle::SlashChar);
    assert_eq!(stripped.len(), source.len(), "去注释后字节长度不变");
    assert_eq!(
        stripped.matches("github.com/gin-gonic/gin").count(),
        1,
        "只有注释外的那条 import 保留: {stripped:?}"
    );
    // 反过来:`code_only` 会把导入路径遮成空格,所以门禁不能对着它找路径。
    let single = "import \"github.com/gin-gonic/gin\"";
    let code = super::code_only(single, super::CodeStyle::SlashChar);
    assert_eq!(code.len(), single.len());
    assert!(!code.contains("gin-gonic"), "{code:?}");
}

/// 别名导入 `import g "…/gin"` + 非默认路由变量名照样能发现路由与默认链;
/// 导入证据写在字符串里,只去注释(不遮字符串)才找得到。
#[test]
fn gin_alias_import_and_custom_router_variables_are_discovered() {
    let source = r#"
package server

import (
    "net/http"

    g "github.com/gin-gonic/gin"
)

func Setup() {
    engine := g.Default()
    api := engine.Group("/api/v1")
    api.GET("/users", listUsers)
    engine.Use(Auth)
}
"#;
    let nodes = vec![
        function("server.go::Setup", "Setup", "server.go", 10, 15),
        function("server.go::listUsers", "listUsers", "server.go", 17, 17),
        function("server.go::Auth", "Auth", "server.go", 18, 18),
    ];
    let facts = facts(Language::Go, "server.go", source, nodes);

    assert_eq!(
        endpoint_chain(&facts, "endpoint:http:GET:/api/v1/users", "pre"),
        vec![
            (PipelineSlot::PreRouting, "gin.Logger".to_string(), 1),
            (PipelineSlot::PreGuard, "gin.Recovery".to_string(), 2),
        ],
        "别名 `g.Default()` 也要展开成隐式 Logger/Recovery 链: {:?}",
        facts.middlewares
    );
}

/// 被注释掉的 Gin import 不算证据;没有证据的普通 Go 文件不产生任何事实。
#[test]
fn gin_commented_import_is_not_evidence() {
    let source = r#"
package store

// import "github.com/gin-gonic/gin"
/*
import "github.com/gin-gonic/gin"
*/

func Setup() {
    s := NewStore()
    s.Use(cache)
    s.Get("/key")
}

func NewStore() *Store {
    return &Store{}
}
"#;
    let facts = facts(Language::Go, "store.go", source, Vec::new());
    assert!(facts.is_empty(), "{facts:?}");
}

/// Spring 文件级证据门禁:Dagger `@Component`、Jakarta `@Transactional` 单独出现
/// 不能产出 `framework: "spring"` 事实;真实 Spring 组合仍然发现(STS R2-M7 ②)。
#[test]
fn spring_requires_file_level_framework_evidence() {
    let dagger = r#"
package com.example.di;

import dagger.Component;
import dagger.Provides;
import jakarta.transaction.Transactional;

@Component
public class AppComponent {
    @Transactional
    public void update(Long id) {
        this.update(id, true);
    }
}
"#;
    let dagger_facts = facts(
        Language::Java,
        "src/main/java/com/example/di/AppComponent.java",
        dagger,
        Vec::new(),
    );
    assert!(
        dagger_facts.is_empty(),
        "Dagger 的 @Component + Jakarta @Transactional 不是 Spring: {dagger_facts:?}"
    );

    let plain_transaction = r#"
package com.example.tx;

import jakarta.transaction.Transactional;

public class TransferService {
    @Transactional
    public void transfer(Long id) {
        this.transfer(id, true);
    }
}
"#;
    let plain_facts = facts(
        Language::Java,
        "src/main/java/com/example/tx/TransferService.java",
        plain_transaction,
        Vec::new(),
    );
    assert!(
        plain_facts.is_empty(),
        "只有 @Transactional 不是 Spring: {plain_facts:?}"
    );

    let spring = r#"
package com.example.service;

import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

@Service
public class UserService {
    @Transactional
    public void update(Long id) {
        this.update(id, true);
    }
}
"#;
    let spring_facts = facts(
        Language::Java,
        "src/main/java/com/example/service/UserService.java",
        spring,
        Vec::new(),
    );
    assert!(
        spring_facts
            .di_bindings
            .iter()
            .any(|binding| binding.self_invocation
                && binding.implementation == "UserService::update"),
        "真实的 Spring 组合仍要发现自调用事实: {:?}",
        spring_facts.di_bindings
    );
}

/// 逻辑行里的行尾注释只遮到换行:被 `(` 合并进来的下一物理行里的状态码仍然生效。
#[test]
fn spring_multiline_comment_does_not_swallow_next_physical_line() {
    let source = r#"
package com.example.web;

@Component
@Order(1)
public class AuthFilter implements Filter {
    @Override
    public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain) {
        response.sendError( // 未认证
            401);
        chain.doFilter(request, response);
    }
}
"#;
    let facts = facts(
        Language::Java,
        "src/main/java/web/AuthFilter.java",
        source,
        Vec::new(),
    );
    assert_eq!(
        binding(&facts, "AuthFilter", "pre").abort_status,
        Some(401),
        "行尾注释不能抹掉下一个物理行的 401: {:?}",
        facts.middlewares
    );
}

// ---------------------------------------------------------------------------
// R2-M7:Axum `ServiceBuilder` 形态(模块路径/组合方法/接收者形式)与跨槽洋葱序
// ---------------------------------------------------------------------------

/// `tower::ServiceBuilder::new()` + 非层组合方法(`.timeout`/`.load_shed()`)+
/// `app.layer(…)` 接收者形式:仍是正序层栈,不生成假 `ServiceBuilder` 层。
#[test]
fn axum_qualified_service_builder_with_combinators_expands_in_order() {
    let source = r#"
use axum::{middleware, routing::get, Router};
use std::time::Duration;

fn app() -> Router {
    let app = Router::new().route("/items", get(list_items));
    app.layer(
        tower::ServiceBuilder::new()
            .timeout(Duration::from_secs(5))
            .layer(middleware::from_fn(auth))
            .load_shed()
            .layer(tower_http::trace::TraceLayer::new_for_http()),
    )
}

fn auth() {}
fn list_items() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 5, 14),
        function("m::auth", "auth", "src/main.rs", 16, 16),
        function("m::list_items", "list_items", "src/main.rs", 17, 17),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        chain(&facts, "pre"),
        vec![
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 1),
            (PipelineSlot::PreRouting, "TraceLayer".to_string(), 2),
        ],
        "模块路径与 .timeout/.load_shed 不影响层栈正序: {:?}",
        facts.middlewares
    );
    assert_eq!(
        chain(&facts, "post"),
        vec![
            (PipelineSlot::PostTransform, "TraceLayer".to_string(), 1),
            (PipelineSlot::PostTransform, "from_fn(auth)".to_string(), 2),
        ]
    );
    assert!(
        facts
            .middlewares
            .iter()
            .all(|binding| !binding.label.contains("ServiceBuilder")),
        "不能把 builder 整体当成一层: {:?}",
        facts.middlewares
    );
}

/// `let app = app.layer(ServiceBuilder::new()…)` 重绑定不丢 router 变量:
/// 之后的点号续行(`.layer(…)`、`.route(…)`、`.with_state(…)`)仍属于同一个 router。
#[test]
fn axum_service_builder_through_receiver_layer_keeps_router_chain() {
    let source = r#"
use axum::{middleware, routing::get, Router};
use tower::ServiceBuilder;

fn app() -> Router {
    let app = Router::new().route("/items", get(list_items));
    let app = app.layer(ServiceBuilder::new().layer(middleware::from_fn(trace)));
    let app = app
        .layer(middleware::from_fn(auth));
    let app = app
        .route("/late", get(late));
    app
        .with_state(AppState::new())
}

fn trace() {}
fn auth() {}
fn list_items() {}
fn late() {}
"#;
    let nodes = vec![
        function("m::app", "app", "src/main.rs", 5, 15),
        function("m::trace", "trace", "src/main.rs", 17, 17),
        function("m::auth", "auth", "src/main.rs", 18, 18),
        function("m::list_items", "list_items", "src/main.rs", 19, 19),
        function("m::late", "late", "src/main.rs", 20, 20),
    ];
    let facts = facts(Language::Rust, "src/main.rs", source, nodes);

    assert_eq!(
        endpoint_chain(&facts, "endpoint:http:GET:/items", "pre"),
        vec![
            (PipelineSlot::PreRouting, "from_fn(auth)".to_string(), 1),
            (PipelineSlot::PreRouting, "from_fn(trace)".to_string(), 2),
        ],
        "内联 ServiceBuilder 的层与紧随其后的点号续行都要落在 router app 上: {:?}",
        facts.middlewares
    );
    assert!(
        endpoint_chain(&facts, "endpoint:http:GET:/late", "pre").is_empty(),
        "之后注册的路由不被已有 layer 包裹: {:?}",
        facts.middlewares
    );
    let state: Vec<&DiBinding> = facts
        .di_bindings
        .iter()
        .filter(|binding| binding.framework == "axum")
        .collect();
    assert_eq!(state.len(), 1, "{state:?}");
    assert_eq!(state[0].implementation, "AppState");
    assert_eq!(
        state[0].qualifier.as_deref(),
        Some("router:app"),
        "重绑定后 with_state 仍属于 router app"
    );
}
