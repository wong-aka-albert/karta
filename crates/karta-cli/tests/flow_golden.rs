#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, CfgExtractorRegistry, IcfgBuildOptions, SourceReader, SourceSlice,
    build_business_icfg,
};
use karta_index::{ExtractorRegistry, IndexOptions};
use karta_model::{Graph, Language, NodeKind, PipelineSlot, Relation, Result};
use karta_view::{BusinessFlowView, business_flow_view_from_icfg};
use tempfile::TempDir;

const USER_ENDPOINT: &str = "endpoint:http:GET:/api/users/{param}";
const ORDER_ENDPOINT: &str = "endpoint:http:POST:/api/orders";

const TS_CLIENT: &str = r#"
import axios from "axios";
export const apiClient = axios.create({ baseURL: "" });
apiClient.interceptors.request.use(authRequest);
apiClient.interceptors.response.use(mapResponse, mapError);
export async function getUserById(id: string) {
  const response = await apiClient.get(`/api/users/${id}`);
  if (response.status === 401) throw new Error("unauthorized");
  return response.data;
}
export async function createOrder() {
  return apiClient.post("/api/orders", { sku: "book", quantity: 1 });
}
"#;

const AXUM: &str = r#"
use axum::{Router, middleware, routing::{get, post}};

async fn trace(req: Request, next: Next) -> Response { next.run(req).await }
async fn rate_limit(req: Request, next: Next) -> Response {
    if limited() { return (429, "limited").into_response(); }
    next.run(req).await
}
async fn auth_jwt(req: Request, next: Next) -> Response {
    if anonymous() { return (401, "unauthorized").into_response(); }
    next.run(req).await
}
async fn get_user() -> impl IntoResponse {
    let cached = cache.hget("user:42", "profile").await;
    if cached.is_some() { return (200, "cache hit").into_response(); }
    let user = sqlx::query("SELECT id FROM users WHERE id = 42").fetch_optional(&pool).await;
    if user.is_none() { return (404, "missing").into_response(); }
    cache.setex("user:42", 30, "profile").await;
    kafka.send("user.audit").await;
    if failed() { return (500, "boom").into_response(); }
    (200, "db").into_response()
}
async fn create_order() -> impl IntoResponse {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO orders(id) VALUES (42)").execute(&mut *tx).await?;
    kafka.send("orders.created").await;
    if stock_is_empty() { return (409, "stock").into_response(); }
    tx.commit().await?;
    (200, "created").into_response()
}
fn router() -> Router {
    Router::new()
        .route("/api/users/{id}", get(get_user))
        .route("/api/orders", post(create_order))
        .route_layer(middleware::from_fn(rate_limit))
        .route_layer(middleware::from_fn(auth_jwt))
        .layer(middleware::from_fn(trace))
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response { (500, "error").into_response() }
}
"#;

const GIN: &str = r#"
package server
import "github.com/gin-gonic/gin"
func Trace(c *gin.Context) { c.Next() }
func RateLimit(c *gin.Context) {
    if limited() { c.AbortWithStatusJSON(429, gin.H{}) }
    c.Next()
}
func AuthJWT(c *gin.Context) {
    if anonymous() { c.AbortWithStatusJSON(401, gin.H{}) }
    c.Next()
}
func GetUser(c *gin.Context) {
    cached := cache.HGet("user:42", "profile")
    if cached != nil { c.JSON(200, cached); return }
    user := db.QueryRow("SELECT id FROM users WHERE id = 42")
    if user == nil { c.JSON(404, gin.H{}); return }
    cache.SetEx("user:42", 30, "profile")
    kafka.Publish("user.audit")
    c.JSON(200, user)
}
func CreateOrder(c *gin.Context) {
    tx := db.Begin()
    tx.Exec("INSERT INTO orders(id) VALUES (42)")
    kafka.Publish("orders.created")
    if stockIsEmpty() {
        tx.Rollback()
        c.JSON(409, gin.H{})
        return
    }
    tx.Commit()
    c.JSON(200, gin.H{})
}
func Setup() *gin.Engine {
    r := gin.Default()
    api := r.Group("/api")
    api.Use(RateLimit, AuthJWT)
    api.GET("/users/:id", GetUser)
    api.POST("/orders", CreateOrder)
    return r
}
"#;

const SPRING: &str = r#"
package com.example;
@Component @Order(1)
public class TraceFilter implements Filter {
    public void doFilter(ServletRequest req, ServletResponse res, FilterChain chain) {
        chain.doFilter(req, res);
    }
}
@Component @Order(2)
public class RateLimitInterceptor implements HandlerInterceptor {
    public boolean preHandle(HttpServletRequest req, HttpServletResponse res, Object handler) {
        if (limited()) { res.sendError(429); return false; }
        return true;
    }
}
@Component @Order(3)
public class AuthInterceptor implements HandlerInterceptor {
    public boolean preHandle(HttpServletRequest req, HttpServletResponse res, Object handler) {
        if (anonymous()) { res.sendError(401); return false; }
        return true;
    }
    public void postHandle(HttpServletRequest req, HttpServletResponse res, Object handler, ModelAndView mav) {}
    public void afterCompletion(HttpServletRequest req, HttpServletResponse res, Object handler, Exception ex) {}
}
@Aspect @Component
public class AuditAspect {
    @Around("execution(* com.example.UserController.*(..))")
    public Object around(ProceedingJoinPoint p) throws Throwable { return p.proceed(); }
}
@RestControllerAdvice
public class GlobalErrors {
    @ExceptionHandler(Exception.class)
    @ResponseStatus(HttpStatus.INTERNAL_SERVER_ERROR)
    public ApiError onError(Exception ex) { return new ApiError(); }
}
@RestController
@RequestMapping("/api/users")
public class UserController {
    @GetMapping("/{id}")
    public User getUser(Long id) {
        Object cached = redis.hget("user:42", "profile");
        if (cached != null) return new User(cached, 200);
        User user = jdbc.queryForObject("SELECT id FROM users WHERE id = 42", User.class);
        if (user == null) return new User(null, 404);
        redis.setex("user:42", 30, "profile");
        kafka.send("user.audit");
        if (failed()) throw new RuntimeException("boom");
        return new User(user, 200);
    }
}
@Service @Primary
public class PostgresInventoryRepo implements InventoryRepo {
    public boolean reserve(String sku) { return true; }
}
@RestController
public class OrderController {
    @PostMapping("/api/orders")
    @Transactional(rollbackFor = IOException.class)
    public Order createOrder() throws IOException {
        jdbc.update("INSERT INTO orders(id) VALUES (42)");
        kafka.send("orders.created");
        if (stockIsEmpty()) throw new IOException("stock");
        return new Order(200);
    }
    @Transactional
    public Order checkedExceptionCommits() throws IOException {
        jdbc.update("INSERT INTO orders(id) VALUES (43)");
        if (checkedFailure()) throw new IOException("checked");
        return new Order(200);
    }
    @Transactional
    public void innerMethod() {}
    public void outerMethod() {
        this.innerMethod();
    }
}
"#;

const FASTAPI: &str = r#"
from fastapi import FastAPI, Depends, HTTPException
app = FastAPI()
app.add_middleware(TraceMiddleware)
@app.middleware("http")
async def rate_limit(request, call_next):
    if limited():
        return JSONResponse(status_code=429)
    return await call_next(request)
async def auth_jwt():
    if anonymous():
        raise HTTPException(status_code=401)
async def request_scope():
    try:
        yield resource
    finally:
        resource.close()
@app.middleware("http")
async def audit(request, call_next):
    response = await call_next(request)
    return response
@app.exception_handler(Exception)
async def global_error(request, exc):
    return JSONResponse(status_code=500)
@app.get("/api/users/{id}", dependencies=[Depends(auth_jwt)])
async def get_user(id: int, resource=Depends(request_scope, scope="request")):
    cached = await redis.hget("user:42", "profile")
    if cached is not None:
        return JSONResponse(status_code=200, content=cached)
    user = await db.fetch_one("SELECT id FROM users WHERE id = 42")
    if user is None:
        raise HTTPException(status_code=404)
    await redis.setex("user:42", 30, "profile")
    await kafka.send("user.audit")
    if failed():
        raise RuntimeError("boom")
    return JSONResponse(status_code=200, content=user)
@app.post("/api/orders")
async def create_order():
    tx = await db.begin()
    await db.execute("INSERT INTO orders(id) VALUES (42)")
    await kafka.send("orders.created")
    if stock_is_empty():
        await tx.rollback()
        raise HTTPException(status_code=409)
    await tx.commit()
    return JSONResponse(status_code=200, content={"created": True})
"#;

struct Project {
    _dir: TempDir,
    root: PathBuf,
    graph: Graph,
    cfg: CfgExtractorRegistry,
}

struct Reader<'a> {
    root: &'a Path,
}

impl SourceReader for Reader<'_> {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        let path = self.root.join(rel_path);
        let source = std::fs::read_to_string(path)?;
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: format!("{:016x}", fnv(source.as_bytes())),
            language: Language::from_path(rel_path).unwrap_or(Language::Other),
            source,
        }))
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

fn languages() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::extractors() {
        registry.register(extractor);
    }
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    registry.register(Box::new(karta_go::GoExtractor::new()));
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
    registry
}

fn cfg_languages() -> CfgExtractorRegistry {
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::cfg_extractors() {
        registry.register(extractor);
    }
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    registry.register(Box::new(karta_go::GoExtractor::new()));
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
    registry
}

fn project(path: &str, source: &str) -> Project {
    let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("tempdir: {error}"));
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("web")).unwrap_or_else(|error| panic!("web dir: {error}"));
    std::fs::write(root.join("web/apiClient.ts"), TS_CLIENT)
        .unwrap_or_else(|error| panic!("client: {error}"));
    let backend = root.join(path);
    if let Some(parent) = backend.parent() {
        std::fs::create_dir_all(parent).unwrap_or_else(|error| panic!("backend dir: {error}"));
    }
    std::fs::write(backend, source).unwrap_or_else(|error| panic!("backend: {error}"));
    let (graph, _) = karta_artifacts::build_index(&root, &IndexOptions::default(), &languages())
        .unwrap_or_else(|error| panic!("index: {error}"));
    Project {
        _dir: dir,
        root,
        graph,
        cfg: cfg_languages(),
    }
}

impl Project {
    fn view(&self, entry: &str) -> BusinessFlowView {
        let options = IcfgBuildOptions::default();
        let icfg = build_business_icfg(
            &self.graph,
            entry,
            &options,
            &self.cfg,
            &Reader { root: &self.root },
            &karta_analysis::LazyCfgCache::default(),
        );
        business_flow_view_from_icfg(
            &self.graph,
            &entry.to_string(),
            &FlowOptions::default(),
            icfg,
            AnalysisMode::FullIcfg,
        )
    }

    fn assert_client_server_chain(&self, entry: &str) {
        let incoming = self.graph.in_edges(entry).any(|edge| {
            edge.relation == Relation::CallsEndpoint
                && self
                    .graph
                    .node(&edge.src)
                    .is_some_and(|node| node.file == "web/apiClient.ts")
        });
        let handled = self
            .graph
            .out_edges(entry)
            .any(|edge| edge.relation == Relation::HandledBy);
        assert!(incoming, "missing TS CallsEndpoint for {entry}");
        assert!(handled, "missing backend HandledBy for {entry}");
    }
}

fn assert_user_outcomes(view: &BusinessFlowView) {
    let statuses: Vec<u16> = view.outcomes.iter().map(|row| row.http_status).collect();
    for expected in [429, 401, 200, 404, 500] {
        assert!(
            statuses.contains(&expected),
            "missing {expected}: {statuses:?}; outcomes={:#?}",
            view.outcomes
        );
    }
    assert!(
        view.outcomes
            .iter()
            .filter(|row| row.http_status < 400)
            .all(|row| !row.is_early_exit),
        "2xx responses must not be rendered as failure exits"
    );
    let unauthorized = view
        .outcomes
        .iter()
        .find(|row| row.http_status == 401)
        .unwrap_or_else(|| panic!("missing 401 outcome"));
    assert!(
        unauthorized
            .early_exit_anchor
            .as_ref()
            .is_some_and(|anchor| anchor.label.contains("401")),
        "401 anchor must not point at route-match 404: {:?}",
        unauthorized.early_exit_anchor
    );
    assert!(
        view.outcomes.iter().any(|row| {
            row.http_status == 200
                && row
                    .effects
                    .iter()
                    .any(|effect| effect.kind == karta_model::EffectKind::CacheRead)
                && row.effects.iter().all(|effect| {
                    !matches!(
                        effect.kind,
                        karta_model::EffectKind::CacheWrite | karta_model::EffectKind::EventEmit
                    )
                })
        }),
        "cache-hit outcome must stay read-only"
    );
    assert!(
        view.outcomes.iter().any(|row| {
            row.http_status == 200
                && row
                    .effects
                    .iter()
                    .any(|effect| effect.kind == karta_model::EffectKind::CacheWrite)
                && row
                    .effects
                    .iter()
                    .any(|effect| effect.kind == karta_model::EffectKind::EventEmit)
        }),
        "DB success must expose both implicit writes"
    );
    let effects: Vec<_> = view
        .icfg_nodes
        .iter()
        .flat_map(|node| node.effects.iter())
        .collect();
    assert!(
        effects
            .iter()
            .any(|effect| effect.kind == karta_model::EffectKind::CacheWrite),
        "missing implicit cache write"
    );
    assert!(
        effects
            .iter()
            .any(|effect| effect.kind == karta_model::EffectKind::EventEmit),
        "missing audit event"
    );
    assert!(
        view.pipeline.frontend_clients.len() >= 2,
        "axios interceptors must join the pipeline"
    );
}

fn assert_order_rollback(orders: &BusinessFlowView) {
    assert!(
        orders.outcomes.iter().any(|row| {
            !row.is_early_exit
                && row.effects.iter().any(|effect| {
                    effect.kind == karta_model::EffectKind::DbWrite
                        && effect.status == karta_analysis::EffectStatus::Committed
                })
        }),
        "normal path must commit DB: {:#?}",
        orders.outcomes
    );
    assert!(
        orders.outcomes.iter().any(|row| {
            row.is_early_exit
                && row.effects.iter().any(|effect| {
                    effect.kind == karta_model::EffectKind::DbWrite
                        && effect.status == karta_analysis::EffectStatus::RolledBack
                })
                && row.effects.iter().any(|effect| {
                    effect.kind == karta_model::EffectKind::EventEmit
                        && effect.consistency_risk.is_some()
                })
        }),
        "early path must roll back DB and flag event: {:#?}",
        orders.outcomes
    );
}

#[test]
fn golden_axum_full_user_lifecycle_and_order_rollback() {
    let project = project("src/main.rs", AXUM);
    project.assert_client_server_chain(USER_ENDPOINT);
    project.assert_client_server_chain(ORDER_ENDPOINT);
    let view = project.view(USER_ENDPOINT);
    assert_eq!(view.pipeline.stages.len(), 7);
    assert_user_outcomes(&view);
    assert_order_rollback(&project.view(ORDER_ENDPOINT));
}

#[test]
fn golden_gin_pipeline_order_abort_and_frontend_link() {
    let project = project("server.go", GIN);
    project.assert_client_server_chain(USER_ENDPOINT);
    let pipeline = project
        .graph
        .flow_index
        .as_ref()
        .and_then(|flow| flow.pipeline(USER_ENDPOINT));
    let Some(pipeline) = pipeline else {
        panic!("missing gin pipeline")
    };
    let labels: Vec<&str> = pipeline
        .stages
        .iter()
        .filter(|stage| {
            matches!(
                stage.slot,
                PipelineSlot::PreRouting | PipelineSlot::PreGuard
            )
        })
        .flat_map(|stage| stage.steps.iter().map(|step| step.label.as_str()))
        .collect();
    for expected in ["gin.Logger", "gin.Recovery", "RateLimit", "AuthJWT"] {
        assert!(labels.contains(&expected), "missing {expected}: {labels:?}");
    }
    let aborts: Vec<u16> = pipeline
        .stages
        .iter()
        .flat_map(|stage| stage.steps.iter())
        .filter_map(|step| step.abort_status)
        .collect();
    assert!(aborts.contains(&429));
    assert!(aborts.contains(&401));
    assert!(
        pipeline
            .stages
            .iter()
            .flat_map(|stage| stage.steps.iter())
            .any(|step| step.abort_requires_guard)
    );
    project.assert_client_server_chain(ORDER_ENDPOINT);
    assert_user_outcomes(&project.view(USER_ENDPOINT));
    assert_order_rollback(&project.view(ORDER_ENDPOINT));
}

#[test]
fn golden_spring_pipeline_advice_di_and_exception_mapping() {
    let project = project("src/main/java/com/example/UserController.java", SPRING);
    project.assert_client_server_chain(USER_ENDPOINT);
    let flow = project
        .graph
        .flow_index
        .as_ref()
        .unwrap_or_else(|| panic!("flow index"));
    let pipeline = flow
        .pipeline(USER_ENDPOINT)
        .unwrap_or_else(|| panic!("spring pipeline"));
    assert!(
        pipeline
            .stages
            .iter()
            .any(|stage| stage.slot == PipelineSlot::PreRouting && !stage.steps.is_empty())
    );
    assert!(
        pipeline
            .stages
            .iter()
            .any(|stage| stage.slot == PipelineSlot::PreGuard && !stage.steps.is_empty())
    );
    assert!(
        pipeline
            .stages
            .iter()
            .any(|stage| stage.slot == PipelineSlot::HandlerCore && stage.steps.len() >= 2)
    );
    assert!(
        pipeline
            .stages
            .iter()
            .any(|stage| stage.slot == PipelineSlot::TeardownAndAsync && !stage.steps.is_empty())
    );
    assert!(
        pipeline
            .stages
            .iter()
            .flat_map(|stage| stage.steps.iter())
            .any(|step| step.skips_post_on_exception)
    );
    assert!(
        pipeline
            .exceptions
            .iter()
            .any(|mapping| mapping.http_status == 500)
    );
    assert!(
        flow.files
            .values()
            .flat_map(|facts| facts.di_bindings.iter())
            .any(|binding| {
                binding.framework == "spring"
                    && binding.primary
                    && binding.implementation == "PostgresInventoryRepo"
            })
    );
    assert!(
        flow.files
            .values()
            .flat_map(|facts| facts.di_bindings.iter())
            .any(|binding| binding.self_invocation),
        "missing Spring self-invocation fact: {:#?}",
        flow.files
            .values()
            .flat_map(|facts| facts.di_bindings.iter())
            .collect::<Vec<_>>()
    );
    project.assert_client_server_chain(ORDER_ENDPOINT);
    assert_user_outcomes(&project.view(USER_ENDPOINT));
    assert_order_rollback(&project.view(ORDER_ENDPOINT));
    let checked_id = project
        .graph
        .nodes()
        .find(|node| node.label == "checkedExceptionCommits")
        .map(|node| node.id.clone())
        .unwrap_or_else(|| panic!("missing checked-exception fixture"));
    let checked = project.view(&checked_id);
    assert!(
        checked.outcomes.iter().any(|row| {
            row.is_early_exit
                && row.effects.iter().any(|effect| {
                    effect.kind == karta_model::EffectKind::DbWrite
                        && effect.status == karta_analysis::EffectStatus::Committed
                        && effect.consistency_risk.is_some()
                })
        }),
        "Spring checked exceptions commit by default and must be flagged: {:#?}",
        checked.outcomes
    );
}

#[test]
fn golden_fastapi_lifo_validation_dependency_cleanup_and_frontend_link() {
    let project = project("app.py", FASTAPI);
    project.assert_client_server_chain(USER_ENDPOINT);
    let flow = project
        .graph
        .flow_index
        .as_ref()
        .unwrap_or_else(|| panic!("flow index"));
    let pipeline = flow
        .pipeline(USER_ENDPOINT)
        .unwrap_or_else(|| panic!("fastapi pipeline"));
    let pre: Vec<&str> = pipeline
        .stages
        .iter()
        .filter(|stage| stage.slot == PipelineSlot::PreRouting)
        .flat_map(|stage| stage.steps.iter().map(|step| step.label.as_str()))
        .collect();
    assert!(pre.len() >= 2, "ASGI middleware missing: {pre:?}");
    assert!(pipeline.stages.iter().any(|stage| {
        stage.slot == PipelineSlot::PreTransform
            && stage
                .steps
                .iter()
                .any(|step| step.abort_status == Some(422))
    }));
    assert!(pipeline.stages.iter().any(|stage| {
        stage.slot == PipelineSlot::TeardownAndAsync
            && stage.steps.iter().any(|step| step.after_response)
    }));
    assert!(
        pipeline
            .exceptions
            .iter()
            .any(|mapping| mapping.http_status == 500)
    );
    project.assert_client_server_chain(ORDER_ENDPOINT);
    assert_user_outcomes(&project.view(USER_ENDPOINT));
    assert_order_rollback(&project.view(ORDER_ENDPOINT));
}

#[test]
fn golden_entry_discovery_prioritizes_http_for_every_backend() {
    for (path, source) in [
        ("src/main.rs", AXUM),
        ("server.go", GIN),
        ("src/main/java/com/example/UserController.java", SPRING),
        ("app.py", FASTAPI),
    ] {
        let project = project(path, source);
        let candidates = karta_analysis::flow::discover_entry_points(
            &project.graph,
            &FlowOptions::default().filters,
            15,
        );
        assert_eq!(
            candidates.first().map(|entry| entry.kind),
            Some(NodeKind::ApiEndpoint)
        );
        assert_eq!(
            candidates.first().map(|entry| entry.entry_kind),
            Some(karta_model::EntryKind::HttpEndpoint)
        );
    }
}
