//! 单元测试:词法工具、各语言路由/客户端、`.proto`、OpenAPI、MCP 与保守边界。
//!
//! 测试夹具刻意使用"真实框架写法"的最小片段,并覆盖动态 URL 不误报、路径归一、
//! 无 handler 的保守回退与结果确定性。

use karta_index::{ArtifactExtractor, FileFragment, SourceFile};
use karta_model::{Confidence, Language, Node, NodeKind, Relation};

use crate::ContractExtractor;
use crate::support::text;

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
        language: Some("rust".to_string()),
        doc: None,
        deprecated: false,
    }
}

/// 对一个源码片段跑 `enrich_source`,返回完整分片。
fn enrich(language: Language, path: &str, source: &str, nodes: Vec<Node>) -> FileFragment {
    let extractor = ContractExtractor::new();
    let file = SourceFile {
        path,
        source,
        language,
    };
    let existing = FileFragment {
        nodes,
        ..FileFragment::default()
    };
    extractor
        .enrich_source(&file, &existing)
        .expect("契约补充扫描不该失败")
}

/// 端点节点按 ID 排序。
fn endpoint_ids(fragment: &FileFragment) -> Vec<String> {
    let mut ids: Vec<String> = fragment
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::ApiEndpoint)
        .map(|node| node.id.clone())
        .collect();
    ids.sort();
    ids
}

/// `handled_by` 边的 (端点, 目标, 行) 排序。
fn handled_edges(fragment: &FileFragment) -> Vec<(String, String, u32)> {
    let mut edges: Vec<(String, String, u32)> = fragment
        .edges
        .iter()
        .filter(|edge| edge.relation == Relation::HandledBy)
        .map(|edge| (edge.src.clone(), edge.dst.clone(), edge.line))
        .collect();
    edges.sort();
    edges
}

/// `calls_endpoint` 引用排序。
fn call_refs(fragment: &FileFragment) -> Vec<(String, String, u32)> {
    let mut refs: Vec<(String, String, u32)> = fragment
        .unresolved
        .iter()
        .filter(|reference| reference.relation == Relation::CallsEndpoint)
        .map(|reference| {
            (
                reference.src.clone(),
                reference.name.clone(),
                reference.line,
            )
        })
        .collect();
    refs.sort();
    refs
}

#[test]
fn contract_extractor_claims_only_proto_and_openapi() {
    let extractor = ContractExtractor::new();
    assert_eq!(extractor.name(), "contracts");
    assert_eq!(
        extractor.detect_artifact("api/service.proto"),
        Some(karta_index::ArtifactFileKind::Proto)
    );
    assert_eq!(
        extractor.detect_artifact("docs/openapi.json"),
        Some(karta_index::ArtifactFileKind::OpenApiJson)
    );
    assert_eq!(extractor.detect_artifact("db/migrations/001.sql"), None);
    assert_eq!(extractor.detect_artifact("prisma/schema.prisma"), None);
    assert_eq!(extractor.detect_artifact("package-lock.json"), None);
}

#[test]
fn registry_registers_contract_and_data_extractors_exactly() {
    let registry = crate::registry();
    assert_eq!(registry.len(), 3);
    assert_eq!(registry.names(), vec!["contracts", "data", "events"]);
    let contracts = registry
        .artifact_for("api/service.proto")
        .expect("proto 归契约提取器");
    assert_eq!(contracts.0.name(), "contracts");
    let sql = registry
        .artifact_for("db/migrations/001.sql")
        .expect("sql 归数据提取器");
    assert_eq!(sql.0.name(), "data");
    assert_eq!(sql.1, karta_index::ArtifactFileKind::Sql);
    let prisma = registry
        .artifact_for("prisma/schema.prisma")
        .expect("prisma 归数据提取器");
    assert_eq!(prisma.0.name(), "data");
    assert_eq!(prisma.1, karta_index::ArtifactFileKind::Prisma);
    let asyncapi = registry
        .artifact_for("docs/asyncapi.json")
        .expect("asyncapi 归事件提取器");
    assert_eq!(asyncapi.0.name(), "events");
    assert_eq!(asyncapi.1, karta_index::ArtifactFileKind::AsyncApiJson);
    // OpenAPI 仍归契约提取器,两者不许抢。
    let openapi = registry
        .artifact_for("docs/openapi.json")
        .expect("openapi 归契约提取器");
    assert_eq!(openapi.0.name(), "contracts");
    assert!(registry.artifact_for("tsconfig.json").is_none());
}

#[test]
fn data_extractor_reports_unparseable_sql_but_keeps_valid_files() {
    let extractor = crate::DataExtractor::new();
    assert!(
        extractor
            .extract_artifact("db/broken.sql", "!!! definitely not sql !!!")
            .is_err(),
        "全部分片解析失败必须明确报错"
    );
    let fragment = extractor
        .extract_artifact("db/ok.sql", "CREATE TABLE t (id INT);")
        .expect("合法 DDL");
    assert!(fragment.nodes.iter().any(|node| node.id == "table:t"));
}

#[test]
fn data_extractor_claims_only_sql_and_prisma() {
    let extractor = crate::DataExtractor::new();
    assert_eq!(extractor.name(), "data");
    assert_eq!(
        extractor.detect_artifact("db/migrations/001.sql"),
        Some(karta_index::ArtifactFileKind::Sql)
    );
    assert_eq!(
        extractor.detect_artifact("prisma/schema.prisma"),
        Some(karta_index::ArtifactFileKind::Prisma)
    );
    assert_eq!(extractor.detect_artifact("api/service.proto"), None);
    assert_eq!(extractor.detect_artifact("docs/openapi.json"), None);
    assert_eq!(extractor.detect_artifact("package-lock.json"), None);
}

#[test]
fn proto_package_service_and_rpc_produce_rpc_endpoints() {
    let extractor = ContractExtractor::new();
    let source = r#"
syntax = "proto3";
package karta.v1;

// 注释里的 service Fake { rpc Nope(A) returns (B); }
service GraphService {
  rpc FindSymbol (FindRequest) returns (FindReply);
  rpc Trace
      (TraceRequest) returns (stream TraceReply);
}
"#;
    let fragment = extractor
        .extract_artifact("proto/graph.proto", source)
        .expect("proto 抽取");
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:rpc:karta.v1.GraphService/FindSymbol",
            "endpoint:rpc:karta.v1.GraphService/Trace",
        ]
    );
    let find = fragment
        .nodes
        .iter()
        .find(|node| node.id.ends_with("FindSymbol"))
        .expect("FindSymbol 节点");
    assert_eq!(find.line, 7);
    assert_eq!(find.file, "proto/graph.proto");
    assert!(fragment.edges.is_empty());
}

#[test]
fn proto_rpc_outside_service_is_ignored() {
    let extractor = ContractExtractor::new();
    let source = "syntax = \"proto3\";\nrpc Orphan (A) returns (B);\n";
    let fragment = extractor
        .extract_artifact("proto/orphan.proto", source)
        .expect("proto 抽取");
    assert!(fragment.nodes.is_empty());
}

#[test]
fn openapi_json_paths_yield_method_endpoints_with_signature() {
    let extractor = ContractExtractor::new();
    let source = r#"{
  "openapi": "3.0.0",
  "paths": {
    "/api/users/{userId}": {
      "get": {
        "operationId": "getUser",
        "summary": "读取用户"
      },
      "post": {
        "summary": "创建用户"
      }
    },
    "/api/health": {
      "get": {}
    }
  }
}"#;
    let fragment = extractor
        .extract_artifact("docs/openapi.json", source)
        .expect("OpenAPI 抽取");
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/health",
            "endpoint:http:GET:/api/users/{param}",
            "endpoint:http:POST:/api/users/{param}",
        ]
    );
    let get_user = fragment
        .nodes
        .iter()
        .find(|node| node.id == "endpoint:http:GET:/api/users/{param}")
        .expect("GET 用户端点");
    assert_eq!(get_user.line, 4);
    assert_eq!(get_user.signature.as_deref(), Some("getUser - 读取用户"));
    let post_user = fragment
        .nodes
        .iter()
        .find(|node| node.id == "endpoint:http:POST:/api/users/{param}")
        .expect("POST 用户端点");
    assert_eq!(post_user.signature.as_deref(), Some("创建用户"));
}

#[test]
fn openapi_without_paths_is_empty() {
    let extractor = ContractExtractor::new();
    let fragment = extractor
        .extract_artifact("docs/swagger.json", "{\"swagger\":\"2.0\"}")
        .expect("OpenAPI 抽取");
    assert!(fragment.nodes.is_empty());
}

#[test]
fn openapi_malformed_json_is_an_error() {
    let extractor = ContractExtractor::new();
    assert!(
        extractor
            .extract_artifact("docs/openapi.json", "{not json")
            .is_err()
    );
}

#[test]
fn cross_file_nest_records_a_mount_fact() {
    // `.nest("/api", routes::public::router())`:被挂载的是**另一个文件里的函数**,
    // 单文件视野解不出前缀,只能记事实,由 `karta_index::mount` 合并后落到端点上。
    let source = r#"
fn app() -> Router {
    Router::new()
        .nest("/api", routes::public::router())
        .nest("/apis/console", routes::console::router())
        .nest(dynamic_prefix(), routes::other::router())
        .route("/health", get(health))
}
"#;
    let nodes = vec![function("f::app", "app", "src/lib.rs", 2, 8)];
    let fragment = enrich(Language::Rust, "src/lib.rs", source, nodes);
    let mut mounts: Vec<(String, String)> = fragment
        .mounts
        .iter()
        .map(|mount| {
            (
                mount.prefix.clone().unwrap_or_else(|| "<dynamic>".into()),
                mount.target.clone(),
            )
        })
        .collect();
    mounts.sort();
    assert_eq!(
        mounts,
        vec![
            ("/api".to_string(), "routes::public::router".to_string()),
            (
                "/apis/console".to_string(),
                "routes::console::router".to_string()
            ),
            ("<dynamic>".to_string(), "routes::other::router".to_string()),
        ]
    );
    // 同文件的 `/health` 不受影响,仍按本地路径产出。
    assert_eq!(endpoint_ids(&fragment), vec!["endpoint:http:GET:/health"]);
}

#[test]
fn axum_routes_and_nested_static_prefixes() {
    let source = r#"
use axum::{routing::{get, post}, Router};

fn api_routes() -> Router {
    Router::new()
        .route("/arch", get(arch_handler))
        .route("/users", get(list_users).post(create_user))
}

fn app() -> Router {
    let api = api_routes();
    Router::new()
        .nest("/api/view", api)
        .route("/health", get(health))
}
"#;
    let nodes = vec![
        function("f::api_routes", "api_routes", "src/router.rs", 4, 8),
        function("f::app", "app", "src/router.rs", 10, 16),
        function("f::arch_handler", "arch_handler", "src/router.rs", 20, 21),
        function("f::list_users", "list_users", "src/router.rs", 22, 23),
        function("f::create_user", "create_user", "src/router.rs", 24, 25),
        function("f::health", "health", "src/router.rs", 26, 27),
    ];
    let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/view/arch",
            "endpoint:http:GET:/api/view/users",
            "endpoint:http:GET:/health",
            "endpoint:http:POST:/api/view/users",
        ]
    );
    let edges = handled_edges(&fragment);
    assert!(edges.iter().any(|(endpoint, dst, _)| {
        endpoint == "endpoint:http:GET:/api/view/users" && dst == "f::list_users"
    }));
    assert!(edges.iter().any(|(endpoint, dst, _)| {
        endpoint == "endpoint:http:POST:/api/view/users" && dst == "f::create_user"
    }));
}

#[test]
fn axum_dynamic_nest_prefix_drops_the_whole_group() {
    let source = r#"
fn app(prefix: &str) -> Router {
    let api = Router::new().route("/arch", get(arch));
    Router::new().nest(prefix, api).route("/health", get(health))
}
"#;
    let nodes = vec![
        function("f::app", "app", "src/router.rs", 2, 5),
        function("f::arch", "arch", "src/router.rs", 10, 11),
        function("f::health", "health", "src/router.rs", 12, 13),
    ];
    let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
    assert_eq!(endpoint_ids(&fragment), vec!["endpoint:http:GET:/health"]);
}

#[test]
fn actix_attribute_routes_bind_the_following_function() {
    let source = r#"
#[get("/api/users")]
async fn list_users() -> String { "ok".into() }

#[route("/api/users", method = "POST")]
async fn create_user() -> String { "ok".into() }
"#;
    let nodes = vec![
        function("f::list_users", "list_users", "src/main.rs", 3, 3),
        function("f::create_user", "create_user", "src/main.rs", 6, 6),
    ];
    let fragment = enrich(Language::Rust, "src/main.rs", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/users",
            "endpoint:http:POST:/api/users"
        ]
    );
    assert_eq!(
        handled_edges(&fragment),
        vec![
            (
                "endpoint:http:GET:/api/users".to_string(),
                "f::list_users".to_string(),
                2
            ),
            (
                "endpoint:http:POST:/api/users".to_string(),
                "f::create_user".to_string(),
                5
            ),
        ]
    );
}

#[test]
fn explicit_method_path_match_arms_bind_direct_forwards_and_keep_inline_fallback() {
    let source = r#"
impl Bridge {
    fn api(&self, method: &str, path: &str) -> Response {
        match (method, path) {
            ("GET", "/api/status") => self.status(),
            ("POST", "/api/overlay/impact") => self.impact(),
            ("GET", "/api/view/arch?x=1") if true => self.arch(),
            ("GET", "/api/inline") => { self.status() },
            ("GET", "/api/wrapped") => Ok(self.status()),
            ("GET", "/api/chain") => self.status().await,
            _ => Response::not_found(),
        }
    }
}
"#;
    let nodes = vec![
        function("f::Bridge::api", "api", "src/api.rs", 3, 13),
        function("f::Bridge::status", "status", "src/api.rs", 20, 21),
        function("f::Bridge::impact", "impact", "src/api.rs", 22, 23),
        function("f::Bridge::arch", "arch", "src/api.rs", 24, 25),
    ];
    let fragment = enrich(Language::Rust, "src/api.rs", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/chain",
            "endpoint:http:GET:/api/inline",
            "endpoint:http:GET:/api/status",
            "endpoint:http:GET:/api/view/arch",
            "endpoint:http:GET:/api/wrapped",
            "endpoint:http:POST:/api/overlay/impact",
        ]
    );
    let edges = handled_edges(&fragment);
    let destinations: Vec<(&str, &str)> = edges
        .iter()
        .map(|(src, dst, _)| (src.as_str(), dst.as_str()))
        .collect();
    assert_eq!(
        destinations,
        vec![
            ("endpoint:http:GET:/api/chain", "f::Bridge::api"),
            ("endpoint:http:GET:/api/inline", "f::Bridge::api"),
            ("endpoint:http:GET:/api/status", "f::Bridge::status"),
            ("endpoint:http:GET:/api/view/arch", "f::Bridge::arch"),
            ("endpoint:http:GET:/api/wrapped", "f::Bridge::api"),
            (
                "endpoint:http:POST:/api/overlay/impact",
                "f::Bridge::impact"
            ),
        ],
        "直接转发绑定具名方法,内联块/包装/链式表达式保守回退分发方法: {edges:?}"
    );
}

#[test]
fn explicit_method_path_match_arms_support_direct_forward_forms_and_multiline_calls() {
    let source = r#"
impl Bridge {
    fn api(&self, method: &str, path: &str) -> Response {
        match (method, path) {
            ("GET", "/api/source") => self.source(snapshot, &query),
            ("GET", "/api/plain") => handle_foo(),
            ("GET", "/api/module") => handlers::bar(req),
            ("POST", "/api/view/flow/batch-snapshots") => self.flow_batch_snapshots(snapshot, body),
            ("GET", "/api/view/flow") =>
                self.flow_view(snapshot, &query),
            ("GET", "/api/inline-block") => { self.source(snapshot, &query) },
            _ => Err(ApiError::new(404, "unknown")),
        }
    }
}
"#;
    let nodes = vec![
        function("f::Bridge::api", "api", "src/api.rs", 3, 13),
        function("f::Bridge::source", "source", "src/api.rs", 20, 21),
        function("f::handle_foo", "handle_foo", "src/api.rs", 22, 23),
        function(
            "f::Bridge::flow_batch_snapshots",
            "flow_batch_snapshots",
            "src/api.rs",
            24,
            25,
        ),
        function("f::Bridge::flow_view", "flow_view", "src/api.rs", 26, 27),
    ];
    let fragment = enrich(Language::Rust, "src/api.rs", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/inline-block",
            "endpoint:http:GET:/api/module",
            "endpoint:http:GET:/api/plain",
            "endpoint:http:GET:/api/source",
            "endpoint:http:GET:/api/view/flow",
            "endpoint:http:POST:/api/view/flow/batch-snapshots",
        ]
    );
    let edges = handled_edges(&fragment);
    let destinations: Vec<(&str, &str, u32)> = edges
        .iter()
        .map(|(src, dst, line)| (src.as_str(), dst.as_str(), *line))
        .collect();
    assert_eq!(
        destinations,
        vec![
            ("endpoint:http:GET:/api/inline-block", "f::Bridge::api", 11),
            ("endpoint:http:GET:/api/plain", "f::handle_foo", 6),
            ("endpoint:http:GET:/api/source", "f::Bridge::source", 5),
            (
                "endpoint:http:GET:/api/view/flow",
                "f::Bridge::flow_view",
                9
            ),
            (
                "endpoint:http:POST:/api/view/flow/batch-snapshots",
                "f::Bridge::flow_batch_snapshots",
                8
            ),
        ],
        "self.method/foo()/跨行 self.method 绑定具名处理方,内联块回退: {edges:?}"
    );
    let cross_file: Vec<&karta_index::UnresolvedRef> = fragment
        .unresolved
        .iter()
        .filter(|reference| reference.relation == Relation::HandledBy)
        .collect();
    assert_eq!(cross_file.len(), 1);
    assert_eq!(cross_file[0].src, "endpoint:http:GET:/api/module");
    assert_eq!(cross_file[0].name, "bar");
    assert_eq!(cross_file[0].qualifier, "handlers");
    assert_eq!(cross_file[0].line, 7);
    assert!(
        fragment
            .edges
            .iter()
            .all(|edge| !edge.src.ends_with("/api/module")),
        "跨模块限定转发不能落回外层分发方法"
    );
}

#[test]
fn fetch_and_axios_clients_emit_calls_endpoint_refs() {
    let source = r#"
export async function status(): Promise<void> {
  await fetch(`/api/status?verbose=1`);
}
export async function save(): Promise<void> {
  await axios.post("/api/users/42", {});
}
export async function dynamic(url: string): Promise<void> {
  await fetch(url);
  await axios.get(`${base}/api/unknown`);
}
"#;
    let nodes = vec![
        function("c::status", "status", "src/client.ts", 2, 4),
        function("c::save", "save", "src/client.ts", 5, 7),
        function("c::dynamic", "dynamic", "src/client.ts", 8, 11),
    ];
    let fragment = enrich(Language::TypeScript, "src/client.ts", source, nodes);
    assert!(fragment.nodes.is_empty(), "客户端不建端点节点");
    assert_eq!(
        call_refs(&fragment),
        vec![
            (
                "c::save".to_string(),
                "endpoint:http:POST:/api/users/42".to_string(),
                6
            ),
            (
                "c::status".to_string(),
                "endpoint:http:GET:/api/status".to_string(),
                3
            ),
        ]
    );
}

#[test]
fn client_folds_same_file_string_constant_in_template() {
    let source = r#"
const BASE = "/api";
export async function users(): Promise<void> {
  await fetch(`${BASE}/users`);
}
"#;
    let nodes = vec![function("c::users", "users", "src/client.ts", 3, 5)];
    let fragment = enrich(Language::TypeScript, "src/client.ts", source, nodes);
    assert_eq!(
        call_refs(&fragment),
        vec![(
            "c::users".to_string(),
            "endpoint:http:GET:/api/users".to_string(),
            4,
        )]
    );
}

#[test]
fn wrapped_request_client_requires_api_or_version_prefix() {
    let source = r#"
class Api {
  status() { return this.request(`/api/status`); }
  impact() {
    return this.request(`/api/overlay/impact`, { method: "POST" });
  }
  loose() { return this.request(`/internal/ping`); }
  dynamic(path: string) { return this.request(path); }
  asset() { return this.request(`/api/graph.json`); }
}
"#;
    let nodes = vec![
        function("w::Api::status", "status", "web/client.ts", 3, 3),
        function("w::Api::impact", "impact", "web/client.ts", 4, 6),
        function("w::Api::loose", "loose", "web/client.ts", 7, 7),
        function("w::Api::dynamic", "dynamic", "web/client.ts", 8, 8),
        function("w::Api::asset", "asset", "web/client.ts", 9, 9),
    ];
    let fragment = enrich(Language::TypeScript, "web/client.ts", source, nodes);
    assert_eq!(
        call_refs(&fragment),
        vec![
            (
                "w::Api::impact".to_string(),
                "endpoint:http:POST:/api/overlay/impact".to_string(),
                5
            ),
            (
                "w::Api::status".to_string(),
                "endpoint:http:GET:/api/status".to_string(),
                3
            ),
        ]
    );
}

#[test]
fn express_and_fastify_routes_cover_common_method_chains() {
    let source = r#"
const app = express();
const router = express.Router();
router.get("/users/:id", getUser);
router.post("/users", createUser);
app.use("/api/v1", authMiddleware, router);
app.delete("/api/sessions/:id", async (req, res) => { res.sendStatus(204); });
"#;
    let nodes = vec![
        function("j::getUser", "getUser", "web/server.ts", 10, 11),
        function("j::createUser", "createUser", "web/server.ts", 12, 13),
    ];
    let fragment = enrich(Language::TypeScript, "web/server.ts", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:DELETE:/api/sessions/{param}",
            "endpoint:http:GET:/api/v1/users/{param}",
            "endpoint:http:POST:/api/v1/users",
        ]
    );
    assert!(handled_edges(&fragment).iter().any(|(endpoint, dst, _)| {
        endpoint == "endpoint:http:GET:/api/v1/users/{param}" && dst == "j::getUser"
    }));
}

#[test]
fn fastapi_decorators_and_router_prefixes() {
    let source = r#"
from fastapi import APIRouter, FastAPI

router = APIRouter(prefix="/api/users")
app = FastAPI()

@router.get("/{user_id}")
async def get_user(user_id: str):
    pass

@app.post("/api/login")
async def login():
    pass

@app.api_route("/api/health", methods=["GET", "HEAD"])
async def health():
    pass
"#;
    let nodes = vec![
        function("p::get_user", "get_user", "svc/main.py", 8, 10),
        function("p::login", "login", "svc/main.py", 12, 14),
        function("p::health", "health", "svc/main.py", 16, 18),
    ];
    let fragment = enrich(Language::Python, "svc/main.py", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/health",
            "endpoint:http:GET:/api/users/{param}",
            "endpoint:http:HEAD:/api/health",
            "endpoint:http:POST:/api/login",
        ]
    );
    let edges = handled_edges(&fragment);
    assert!(edges.iter().any(|(endpoint, dst, _)| {
        endpoint == "endpoint:http:GET:/api/users/{param}" && dst == "p::get_user"
    }));
}

#[test]
fn gin_routes_and_groups_get_static_prefixes() {
    let source = r#"
func main() {
    r := gin.Default()
    api := r.Group("/api/v1")
    api.GET("/users", listUsers)
    api.POST("/users", createUser)
    r.GET("/health", health)
}
"#;
    let nodes = vec![
        function("g::listUsers", "listUsers", "cmd/server/main.go", 10, 11),
        function("g::createUser", "createUser", "cmd/server/main.go", 12, 13),
        function("g::health", "health", "cmd/server/main.go", 14, 15),
    ];
    let fragment = enrich(Language::Go, "cmd/server/main.go", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/v1/users",
            "endpoint:http:GET:/health",
            "endpoint:http:POST:/api/v1/users",
        ]
    );
}

#[test]
fn spring_annotations_combine_class_and_method_paths() {
    let source = r#"
@RestController
@RequestMapping("/api/users")
public class UserController {
    @GetMapping("/{id}")
    public User getUser(@PathVariable long id) { return null; }

    @PostMapping(value = "/list")
    public List<User> list(@RequestBody Filter filter) { return null; }

    @RequestMapping(value = "/health", method = RequestMethod.GET)
    public String health() { return "ok"; }
}
"#;
    let nodes = vec![
        function("j::getUser", "getUser", "src/UserController.java", 6, 6),
        function("j::list", "list", "src/UserController.java", 9, 9),
        function("j::health", "health", "src/UserController.java", 12, 12),
    ];
    let fragment = enrich(Language::Java, "src/UserController.java", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/users/health",
            "endpoint:http:GET:/api/users/{param}",
            "endpoint:http:POST:/api/users/list",
        ]
    );
    let edges = handled_edges(&fragment);
    assert!(edges.iter().any(|(endpoint, dst, line)| {
        endpoint == "endpoint:http:GET:/api/users/{param}" && dst == "j::getUser" && *line == 5
    }));
}

#[test]
fn mcp_tools_require_registration_and_dispatcher() {
    let source = r#"
pub fn definitions() -> Value {
    json!([
        { "name": "find_symbol", "description": "查找", "inputSchema": { "type": "object" } },
        { "name": "only_registered", "description": "没有分发臂", "inputSchema": {} }
    ])
}

// 注释里的 "name": "ghost_tool", 与 "ghost_tool" => 都不该被当成契约。
pub fn call(name: &str) -> Result<Value> {
    match name {
        "find_symbol" => find_symbol(),
        "only_dispatched" => only(),
        _ => Err(unknown()),
    }
}
"#;
    let nodes = vec![
        function("m::definitions", "definitions", "src/tools.rs", 2, 7),
        function("m::call", "call", "src/tools.rs", 10, 16),
        function("m::find_symbol", "find_symbol", "src/tools.rs", 20, 21),
    ];
    let fragment = enrich(Language::Rust, "src/tools.rs", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec!["endpoint:mcp:find_symbol".to_string()]
    );
    assert_eq!(
        handled_edges(&fragment),
        vec![(
            "endpoint:mcp:find_symbol".to_string(),
            "m::find_symbol".to_string(),
            12
        )]
    );
}

#[test]
fn rust_reqwest_clients_cover_get_vars_and_send_chains() {
    let source = r#"
async fn fetch_one() -> Result<()> {
    reqwest::get("/api/status").await?;
    let client = reqwest::Client::new();
    client.get("/api/users/7").send().await?;
    let request = client.post("/v2/orders");
    reqwest::get(url).await?;
    let _ = reqwest::Client::new().get("/api/graph.json").send().await?;
    Ok(())
}
"#;
    let nodes = vec![function("r::fetch_one", "fetch_one", "src/http.rs", 2, 9)];
    let fragment = enrich(Language::Rust, "src/http.rs", source, nodes);
    assert!(fragment.nodes.is_empty());
    assert_eq!(
        call_refs(&fragment),
        vec![
            (
                "r::fetch_one".to_string(),
                "endpoint:http:GET:/api/status".to_string(),
                3
            ),
            (
                "r::fetch_one".to_string(),
                "endpoint:http:GET:/api/users/7".to_string(),
                5
            ),
            (
                "r::fetch_one".to_string(),
                "endpoint:http:POST:/v2/orders".to_string(),
                6
            ),
        ]
    );
}

#[test]
fn fastapi_dynamic_prefix_and_commented_router_are_conservative() {
    let source = r#"
# router = APIRouter(prefix="/ghost")
router = APIRouter(prefix=prefix)

@router.get("/users")
async def users():
    pass

stable = APIRouter()
@stable.get("/health")
async def health():
    pass
"#;
    let nodes = vec![
        function("p::users", "users", "svc/main.py", 5, 7),
        function("p::health", "health", "svc/main.py", 10, 12),
    ];
    let fragment = enrich(Language::Python, "svc/main.py", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec!["endpoint:http:GET:/health".to_string()],
        "动态 prefix 下的路由必须整组丢弃"
    );
}

#[test]
fn fastapi_include_router_without_prefix_keeps_local_paths() {
    let source = r#"
router = APIRouter()
app.include_router(router)

@router.get("/health")
async def health():
    pass
"#;
    let nodes = vec![function("p::health", "health", "svc/main.py", 5, 7)];
    let fragment = enrich(Language::Python, "svc/main.py", source, nodes);
    assert_eq!(endpoint_ids(&fragment), vec!["endpoint:http:GET:/health"]);
}

#[test]
fn gin_handle_and_dynamic_groups_are_conservative() {
    let source = r#"
func routes(prefix string) {
    r := gin.Default()
    r.Handle("GET", "/api/health", health)
    dynamic := r.Group(prefix)
    dynamic.GET("/users", listUsers)
    fixed := r.Group("/api/v2")
    fixed.POST("/users", createUser)
}
"#;
    let nodes = vec![
        function("g::health", "health", "main.go", 10, 11),
        function("g::listUsers", "listUsers", "main.go", 12, 13),
        function("g::createUser", "createUser", "main.go", 14, 15),
    ];
    let fragment = enrich(Language::Go, "main.go", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/health",
            "endpoint:http:POST:/api/v2/users",
        ]
    );
}

#[test]
fn spring_request_mapping_can_list_multiple_methods() {
    let source = r#"
@RestController
public class HealthController {
    @RequestMapping(value = "/api/health", method = {RequestMethod.GET, RequestMethod.HEAD})
    public String health() { return "ok"; }
}
"#;
    let nodes = vec![function(
        "j::health",
        "health",
        "HealthController.java",
        5,
        5,
    )];
    let fragment = enrich(Language::Java, "HealthController.java", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec![
            "endpoint:http:GET:/api/health",
            "endpoint:http:HEAD:/api/health",
        ]
    );
    assert_eq!(handled_edges(&fragment).len(), 2);
}

#[test]
fn mcp_scan_ignores_plain_rust_strings_without_schema() {
    let source = "pub fn call() { println!(\"name\"); }\n";
    let fragment = enrich(Language::Rust, "src/plain.rs", source, vec![]);
    assert!(fragment.nodes.is_empty());
}

#[test]
fn non_route_functions_do_not_create_endpoints() {
    let source = r#"
fn helper() {
    let value = client.get("/api/users");
    map.get("/api/users");
}
"#;
    let nodes = vec![function("h::helper", "helper", "src/lib.rs", 2, 5)];
    let fragment = enrich(Language::Rust, "src/lib.rs", source, nodes);
    assert!(fragment.nodes.is_empty());
    assert!(fragment.unresolved.is_empty());
}

#[test]
fn results_are_deterministic() {
    let source = r#"
fn app() -> Router {
    Router::new()
        .route("/b", get(b))
        .route("/a", get(a).post(a2))
}
"#;
    let nodes = vec![
        function("f::app", "app", "src/r.rs", 2, 6),
        function("f::a", "a", "src/r.rs", 10, 11),
        function("f::a2", "a2", "src/r.rs", 12, 13),
        function("f::b", "b", "src/r.rs", 14, 15),
    ];
    let first = enrich(Language::Rust, "src/r.rs", source, nodes.clone());
    let second = enrich(Language::Rust, "src/r.rs", source, nodes);
    assert_eq!(endpoint_ids(&first), endpoint_ids(&second));
    assert_eq!(handled_edges(&first), handled_edges(&second));
    assert!(
        first
            .edges
            .iter()
            .filter(|edge| edge.relation == Relation::HandledBy)
            .all(|edge| edge.confidence == Confidence::Extracted)
    );
}

#[test]
fn literal_reading_handles_templates_comments_and_escapes() {
    let template = text::read_string_literal("`/api/users/${id}/x?q=${q}`", 0).expect("模板串");
    assert_eq!(template.value, "/api/users/${id}/x?q=${q}");
    let quoted = text::read_string_literal(r#""/api/x\"/y""#, 0).expect("转义引号");
    assert!(quoted.value.contains("\\\""));
    assert!(text::read_string_literal("\"/api/x", 0).is_none());
    assert_eq!(text::skip_trivia("  // c\n  x", 0), 9);
    assert_eq!(
        text::ident_chain("handlers::users::list_users"),
        Some(("handlers::users".to_string(), "list_users".to_string()))
    );
    assert_eq!(text::ident_chain("move || async {}"), None);
}

#[test]
fn logical_lines_join_multi_line_calls_and_keep_real_lines() {
    let source = "fn f() {\n    this.request(\n        `/api/x?${q({ a: 1 })}`,\n    );\n}\n";
    let logical = text::logical_lines(source);
    assert_eq!(logical.len(), 4, "{logical:?}");
    let (base, joined) = &logical[1];
    assert_eq!(*base, 2);
    assert!(joined.contains("this.request("));
    assert_eq!(
        text::line_of_offset(joined, *base, joined.find('`').expect("反引号")),
        3
    );
}

#[test]
fn no_handler_falls_back_to_registration_function_or_file() {
    let source = r#"
fn app() -> Router {
    Router::new().route("/api/x", get(move || async { "ok" }))
}
"#;
    let nodes = vec![function("f::app", "app", "src/router.rs", 2, 4)];
    let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
    assert_eq!(endpoint_ids(&fragment), vec!["endpoint:http:GET:/api/x"]);
    assert_eq!(
        handled_edges(&fragment),
        vec![(
            "endpoint:http:GET:/api/x".to_string(),
            "f::app".to_string(),
            3
        )]
    );
}

#[test]
fn rust_raw_string_fixtures_do_not_become_endpoints() {
    // 这段源码模拟"测试夹具里的示例路由":契约扫描必须先遮蔽原始字符串内容。
    let source = "fn fixture() {\n    let example = r#\"\nfn app() -> Router {\n    Router::new().route(\"/api/fake\", get(fake))\n}\n#[get(\"/api/fake-two\")]\nfn fake_two() {}\n\"#;\n}\nfn real() -> Router {\n    Router::new().route(\"/api/real\", get(real_handler))\n}\n";
    let nodes = vec![
        function("f::fixture", "fixture", "src/router.rs", 1, 9),
        function("f::real", "real", "src/router.rs", 10, 12),
        function("f::real_handler", "real_handler", "src/router.rs", 20, 21),
    ];
    let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
    assert_eq!(
        endpoint_ids(&fragment),
        vec!["endpoint:http:GET:/api/real"],
        "原始字符串里的示例路由不能建端点"
    );
    assert_eq!(
        handled_edges(&fragment),
        vec![(
            "endpoint:http:GET:/api/real".to_string(),
            "f::real_handler".to_string(),
            11
        )]
    );
}

#[test]
fn python_docstring_examples_do_not_become_endpoints() {
    let source = r#"
def documented():
    """示例(不是真实路由):
    @app.get("/api/fake")
    """

@app.get("/api/real")
async def real():
    pass
"#;
    let nodes = vec![function("p::real", "real", "svc/main.py", 7, 9)];
    let fragment = enrich(Language::Python, "svc/main.py", source, nodes);
    assert_eq!(endpoint_ids(&fragment), vec!["endpoint:http:GET:/api/real"]);
}

#[test]
fn javascript_block_comment_examples_do_not_become_endpoints() {
    let source = r#"
/*
app.get("/api/fake", fake);
*/
app.get("/api/real", real);
"#;
    let nodes = vec![function("j::real", "real", "web/server.ts", 5, 5)];
    let fragment = enrich(Language::TypeScript, "web/server.ts", source, nodes);
    assert_eq!(endpoint_ids(&fragment), vec!["endpoint:http:GET:/api/real"]);
}

#[test]
fn masking_preserves_line_numbers() {
    let source = "let a = 1;\nlet raw = r#\"\nline\nline\n\"#;\nlet b = 2;\n";
    let masked = crate::support::mask::mask(Language::Rust, source);
    assert_eq!(masked.lines().count(), source.lines().count());
    assert!(!masked.contains("line\nline"));
    assert!(masked.contains("let b = 2;"));
}

#[test]
fn every_node_edge_and_reference_carries_file_and_line() {
    let source = r#"
fn handler() {}

fn app() -> Router {
    Router::new().route("/api/x", get(handler))
}

async fn call_it() {
    reqwest::get("/api/x").await;
}
"#;
    let nodes = vec![
        function("f::handler", "handler", "src/router.rs", 2, 2),
        function("f::app", "app", "src/router.rs", 4, 6),
        function("f::call_it", "call_it", "src/router.rs", 8, 10),
    ];
    let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
    assert!(!fragment.nodes.is_empty());
    assert!(!fragment.edges.is_empty());
    assert!(!fragment.unresolved.is_empty());
    for node in &fragment.nodes {
        assert_eq!(node.file, "src/router.rs");
        assert!(node.line > 0, "{} 缺行号", node.id);
        assert!(node.end_line >= node.line, "{} 行范围非法", node.id);
    }
    for edge in &fragment.edges {
        assert_eq!(edge.file.as_deref(), Some("src/router.rs"));
        assert!(edge.line > 0, "{} 边缺行号", edge.relation.as_str());
    }
    for reference in &fragment.unresolved {
        assert_eq!(reference.file, "src/router.rs");
        assert!(reference.line > 0, "{} 引用缺行号", reference.name);
        assert!(reference.name.starts_with("endpoint:"));
    }
}

#[test]
fn unresolved_handler_without_enclosing_function_falls_back_to_the_file_node() {
    // 内联闭包没有具名 handler:注册处也不在任何函数里 → 落到文件节点。
    let source = "fn build() -> Router {\n    Router::new().route(\"/api/orphan\", get(move || async {}))\n}\n";
    let fragment = enrich(Language::Rust, "src/routes.rs", source, vec![]);
    assert_eq!(
        endpoint_ids(&fragment),
        vec!["endpoint:http:GET:/api/orphan"]
    );
    assert_eq!(
        handled_edges(&fragment),
        vec![(
            "endpoint:http:GET:/api/orphan".to_string(),
            "file:src/routes.rs".to_string(),
            2
        )]
    );
}

#[test]
fn cross_file_named_handler_becomes_a_handled_by_reference_not_a_guess() {
    // 本文件没有 `list_users`:发 handled_by 引用交给链接阶段,不落到注册函数也不猜。
    let source = "fn app() -> Router {\n    Router::new().route(\"/api/users\", get(handlers::users::list_users))\n}\n";
    let fragment = enrich(Language::Rust, "src/router.rs", source, vec![]);
    assert_eq!(
        endpoint_ids(&fragment),
        vec!["endpoint:http:GET:/api/users"]
    );
    assert!(fragment.edges.is_empty(), "不猜同文件处理器");
    let references: Vec<&karta_index::UnresolvedRef> = fragment
        .unresolved
        .iter()
        .filter(|reference| reference.relation == Relation::HandledBy)
        .collect();
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].name, "list_users");
    assert_eq!(references[0].qualifier, "handlers::users");
    assert_eq!(references[0].src, "endpoint:http:GET:/api/users");
    assert_eq!(references[0].line, 2);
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
    let fragment = ContractExtractor::new()
        .enrich_source(&file, &existing)
        .expect("enrich_source 不该失败");
    assert_eq!(ContractExtractor::NAME, "contracts");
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
        crate::pipeline::scan(&file, &existing).middlewares
    );
}

fn endpoint_node<'a>(fragment: &'a FileFragment, id: &str) -> &'a Node {
    fragment
        .nodes
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("缺少端点 {id}"))
}

#[test]
fn openapi_extracts_doc_deprecated_and_typed_signature() {
    let extractor = ContractExtractor::new();
    let source = r##"{
  "openapi": "3.0.0",
  "paths": {
    "/api/posts/{id}": {
      "get": {
        "operationId": "getPost",
        "summary": "Reads a post by id.",
        "description": "long description",
        "deprecated": true,
        "parameters": [
          { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } },
          { "name": "verbose", "in": "query", "schema": { "type": "boolean" } }
        ],
        "responses": {
          "200": {
            "description": "ok",
            "content": {
              "application/json": {
                "schema": { "$ref": "#/components/schemas/PostResp" }
              }
            }
          },
          "404": { "description": "missing" }
        }
      },
      "post": {
        "operationId": "createPost",
        "summary": "Creates a post.",
        "parameters": [
          { "name": "id", "in": "path", "schema": { "type": "string" } }
        ],
        "requestBody": {
          "required": true,
          "content": {
            "application/json": {
              "schema": { "$ref": "#/components/schemas/CreatePostReq" }
            }
          }
        },
        "responses": {
          "201": {
            "description": "created",
            "content": {
              "application/json": {
                "schema": { "$ref": "#/components/schemas/PostResp" }
              }
            }
          }
        }
      },
      "delete": {
        "description": "Deletes a post.\nSecond line is not doc."
      }
    }
  }
}"##;
    let fragment = extractor
        .extract_artifact("docs/openapi.json", source)
        .expect("OpenAPI 抽取");
    let get = endpoint_node(&fragment, "endpoint:http:GET:/api/posts/{param}");
    assert_eq!(get.doc.as_deref(), Some("Reads a post by id."));
    assert!(get.deprecated);
    assert_eq!(
        get.signature.as_deref(),
        Some("getPost (id: string, verbose: boolean) -> 200 PostResp")
    );
    let post = endpoint_node(&fragment, "endpoint:http:POST:/api/posts/{param}");
    assert_eq!(post.doc.as_deref(), Some("Creates a post."));
    assert!(!post.deprecated);
    assert_eq!(
        post.signature.as_deref(),
        Some("createPost (id: string, body: CreatePostReq) -> 201 PostResp")
    );
    let delete = endpoint_node(&fragment, "endpoint:http:DELETE:/api/posts/{param}");
    assert_eq!(delete.doc.as_deref(), Some("Deletes a post."));
    assert!(!delete.deprecated);
    assert_eq!(
        delete.signature, None,
        "只有 description 不编造 signature(legacy 只保留 operationId/summary)"
    );
}

#[test]
fn openapi_compact_signature_without_operation_id_matches_example_shape() {
    let extractor = ContractExtractor::new();
    let source = r##"{
  "openapi": "3.0.0",
  "paths": {
    "/api/posts": {
      "post": {
        "parameters": [
          { "name": "id", "in": "query", "schema": { "type": "string" } }
        ],
        "requestBody": {
          "content": {
            "application/json": {
              "schema": { "title": "CreatePostReq", "type": "object" }
            }
          }
        },
        "responses": {
          "200": {
            "content": {
              "application/json": {
                "schema": { "$ref": "#/components/schemas/PostResp" }
              }
            }
          }
        }
      }
    }
  }
}"##;
    let fragment = extractor
        .extract_artifact("docs/openapi.json", source)
        .expect("OpenAPI 抽取");
    let post = endpoint_node(&fragment, "endpoint:http:POST:/api/posts");
    assert_eq!(
        post.signature.as_deref(),
        Some("(id: string, body: CreatePostReq) -> 200 PostResp")
    );
    assert_eq!(post.doc, None, "没有 summary/description 不得编造 doc");
    assert!(!post.deprecated);
}

#[test]
fn proto_rpc_extracts_signature_doc_and_deprecated_option() {
    let extractor = ContractExtractor::new();
    let source = r#"
syntax = "proto3";
package karta.v1;

service GraphService {
  // Finds a symbol by name.
  // Second comment line stays out of doc.
  rpc FindSymbol (FindRequest) returns (FindReply);

  // Old lookup.
  rpc OldLookup (stream OldRequest) returns (stream OldReply) {
    option deprecated = true;
  }

  rpc Plain (Req) returns (Resp) {
    option (google.api.http) = { get: "/v1/plain" };
  }
}
"#;
    let fragment = extractor
        .extract_artifact("proto/graph.proto", source)
        .expect("proto 抽取");
    let find = endpoint_node(&fragment, "endpoint:rpc:karta.v1.GraphService/FindSymbol");
    assert_eq!(
        find.signature.as_deref(),
        Some("(FindRequest) -> FindReply")
    );
    assert_eq!(find.doc.as_deref(), Some("Finds a symbol by name."));
    assert!(!find.deprecated);
    let old = endpoint_node(&fragment, "endpoint:rpc:karta.v1.GraphService/OldLookup");
    assert_eq!(old.signature.as_deref(), Some("(OldRequest) -> OldReply"));
    assert_eq!(old.doc.as_deref(), Some("Old lookup."));
    assert!(old.deprecated);
    let plain = endpoint_node(&fragment, "endpoint:rpc:karta.v1.GraphService/Plain");
    assert_eq!(plain.signature.as_deref(), Some("(Req) -> Resp"));
    assert_eq!(plain.doc, None);
    assert!(!plain.deprecated);
}

#[test]
fn mcp_tool_description_and_input_schema_become_doc_and_signature() {
    let source = r#"
pub fn definitions() -> Value {
    json!([
        {
            "name": "find_symbol",
            "description": "Finds symbols by name.\nSecond line ignored.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "file path" },
                    "limit": { "type": "integer" },
                    "scope": { "type": "string" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "status",
            "description": "Shows status.",
            "inputSchema": { "type": "object" }
        },
        {
            "name": "no_description",
            "inputSchema": {
                "type": "object",
                "properties": { "query": { "type": "string" } }
            }
        }
    ])
}

pub fn call(name: &str) -> Result<Value> {
    match name {
        "find_symbol" => find_symbol(),
        "status" => status(),
        "no_description" => no_description(),
        _ => Err(unknown()),
    }
}
"#;
    let fragment = enrich(Language::Rust, "src/tools.rs", source, vec![]);
    let find = endpoint_node(&fragment, "endpoint:mcp:find_symbol");
    assert_eq!(find.doc.as_deref(), Some("Finds symbols by name."));
    assert_eq!(find.signature.as_deref(), Some("{ path*, limit, scope }"));
    assert!(!find.deprecated);
    let status = endpoint_node(&fragment, "endpoint:mcp:status");
    assert_eq!(status.doc.as_deref(), Some("Shows status."));
    assert_eq!(status.signature, None, "无 properties 不编造签名");
    let plain = endpoint_node(&fragment, "endpoint:mcp:no_description");
    assert_eq!(plain.doc, None);
    assert_eq!(plain.signature.as_deref(), Some("{ query }"));
}

#[test]
fn route_registration_deprecated_attributes_and_decorators_are_propagated() {
    // Rust Actix:同一属性块里的 #[deprecated] 透传;#[allow(deprecated)] 不算。
    let rust = r#"
#[deprecated(note = "old")]
#[get("/api/old")]
async fn old() -> String { "old".into() }

#[allow(deprecated)]
#[get("/api/allowed")]
async fn allowed() -> String { "ok".into() }

#[get("/api/new")]
async fn new() -> String { "new".into() }
"#;
    let rust_nodes = vec![
        function("f::old", "old", "src/main.rs", 4, 4),
        function("f::allowed", "allowed", "src/main.rs", 8, 8),
        function("f::new", "new", "src/main.rs", 11, 11),
    ];
    let rust_fragment = enrich(Language::Rust, "src/main.rs", rust, rust_nodes);
    assert!(endpoint_node(&rust_fragment, "endpoint:http:GET:/api/old").deprecated);
    assert!(
        !endpoint_node(&rust_fragment, "endpoint:http:GET:/api/allowed").deprecated,
        "#[allow(deprecated)] 不得被当成废弃声明"
    );
    assert!(!endpoint_node(&rust_fragment, "endpoint:http:GET:/api/new").deprecated);

    // JS/Fastify:选项对象里的 deprecated: true 透传;hander 不在扫描范围内。
    let js = r#"
const app = express();
app.get("/api/old", { schema: { deprecated: true } }, oldHandler);
app.get("/api/new", newHandler);
"#;
    let js_nodes = vec![
        function("j::oldHandler", "oldHandler", "web/server.ts", 3, 4),
        function("j::newHandler", "newHandler", "web/server.ts", 4, 5),
    ];
    let js_fragment = enrich(Language::TypeScript, "web/server.ts", js, js_nodes);
    assert!(endpoint_node(&js_fragment, "endpoint:http:GET:/api/old").deprecated);
    assert!(!endpoint_node(&js_fragment, "endpoint:http:GET:/api/new").deprecated);

    // Python:FastAPI deprecated=True 参数与 @deprecated/@warnings.deprecated 装饰器。
    let python = r#"
router = APIRouter()

@router.get("/api/old", deprecated=True)
async def old():
    pass

@deprecated("use new")
@router.get("/api/old2")
async def old2():
    pass

@router.get("/api/old3")
@warnings.deprecated
async def old3():
    pass

@router.get("/api/new")
async def new():
    pass
"#;
    let python_nodes = vec![
        function("p::old", "old", "svc/main.py", 5, 6),
        function("p::old2", "old2", "svc/main.py", 10, 11),
        function("p::old3", "old3", "svc/main.py", 15, 16),
        function("p::new", "new", "svc/main.py", 19, 20),
    ];
    let python_fragment = enrich(Language::Python, "svc/main.py", python, python_nodes);
    for id in [
        "endpoint:http:GET:/api/old",
        "endpoint:http:GET:/api/old2",
        "endpoint:http:GET:/api/old3",
    ] {
        assert!(endpoint_node(&python_fragment, id).deprecated, "{id}");
    }
    assert!(!endpoint_node(&python_fragment, "endpoint:http:GET:/api/new").deprecated);

    // Java:Spring 方法上的 @Deprecated 注解透传。
    let java = r#"
@RestController
public class UserController {
    @Deprecated
    @GetMapping("/api/old")
    public String old() { return "old"; }

    @GetMapping("/api/new")
    public String fresh() { return "new"; }
}
"#;
    let java_nodes = vec![
        function("j::old", "old", "src/UserController.java", 6, 6),
        function("j::fresh", "fresh", "src/UserController.java", 9, 9),
    ];
    let java_fragment = enrich(Language::Java, "src/UserController.java", java, java_nodes);
    assert!(endpoint_node(&java_fragment, "endpoint:http:GET:/api/old").deprecated);
    assert!(!endpoint_node(&java_fragment, "endpoint:http:GET:/api/new").deprecated);
}
