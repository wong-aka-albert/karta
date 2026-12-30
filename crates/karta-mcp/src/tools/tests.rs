//! MCP 工具实现单元测试。
//!
//! 由 `tools.rs` 的 `#[cfg(test)] mod tests;` 挂载;`use super::*` 拿到 `tools.rs`
//! 的契约入口(`definitions` / `call` / `hints` 等)与子模块路径。

use super::views::{MAX_CONTRACT_PARTIES_PER_SIDE, MAX_TABLE_PARTIES};
use super::*;
use karta_analysis::{BusinessCfg, CfgBuilder, CfgExtractor, CfgOutline, FnCfgTarget};
use karta_index::{ExtractorRegistry, GraphFile, IndexOptions, SourceFile, build_index};
use karta_model::{Confidence, Edge, Language, Node, Relation};

const RETIRED_TOOLS: [&str; 12] = [
    "callers",
    "callees",
    "graph_stats",
    "import_cycles",
    "domain_model",
    "export_diagram",
    "code_map",
    "refresh",
    "query_tables",
    "query_domain_files",
    "query_architecture_check",
    "query_events",
];

/// 用服务当前快照构造一次调用的同代上下文(直接调工具实现/助手时用)。
fn qctx(service: &GraphService) -> QueryContext<'_> {
    let snapshot = service.snapshot();
    let telemetry = SyncTelemetry::untouched(snapshot.generation);
    QueryContext::new(service, snapshot, telemetry, SyncMode::Auto)
}

fn service() -> GraphService {
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/lib.rs"));
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::run".into(),
        label: "run".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 3,
        end_line: 4,
        signature: Some("fn run()".into()),
        language: Some("rust".into()),
    });
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::main".into(),
        label: "main".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 1,
        end_line: 2,
        signature: None,
        language: Some("rust".into()),
    });
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::runner".into(),
        label: "runner".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 8,
        end_line: 9,
        signature: None,
        language: Some("rust".into()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "src/lib.rs::main".into(),
        dst: "src/lib.rs::run".into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("src/lib.rs".into()),
        line: 2,
    });
    GraphService::from_graph(graph, "/repo")
}

/// 契约工具夹具:已联通 HTTP、契约漂移占位、孤立 MCP 与 RPC 定义。
fn contracts_service() -> GraphService {
    let mut graph = Graph::new();
    for (id, file, line, signature) in [
        (
            "endpoint:http:GET:/api/view/arch",
            "crates/api/src/api.rs",
            10,
            None,
        ),
        (
            "endpoint:http:POST:/api/missing",
            "web/src/client.ts",
            40,
            Some("unresolved_endpoint"),
        ),
        ("endpoint:rpc:demo.Api/Ping", "proto/routes.proto", 3, None),
        (
            "endpoint:mcp:query_map",
            "crates/mcp/src/tools.rs",
            50,
            None,
        ),
    ] {
        let rest = id.strip_prefix("endpoint:").unwrap_or(id);
        let label = rest.split_once(':').map_or(rest, |(_, tail)| tail);
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.to_string(),
            kind: NodeKind::ApiEndpoint,
            file: file.into(),
            line,
            end_line: line,
            signature: signature.map(str::to_string),
            language: None,
        });
    }
    for (id, label, kind, file, line) in [
        (
            "web/src/client.ts::HttpClient::arch",
            "arch",
            NodeKind::Method,
            "web/src/client.ts",
            30,
        ),
        (
            "web/src/client.ts::HttpClient::callers",
            "callers",
            NodeKind::Method,
            "web/src/client.ts",
            60,
        ),
        (
            "crates/api/src/api.rs::Bridge::api",
            "api",
            NodeKind::Method,
            "crates/api/src/api.rs",
            12,
        ),
        (
            "crates/mcp/src/tools.rs::query_map_tool",
            "query_map_tool",
            NodeKind::Function,
            "crates/mcp/src/tools.rs",
            52,
        ),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.into(),
            kind,
            file: file.into(),
            line,
            end_line: line,
            signature: Some(format!("fn {label}()")),
            language: Some("rust".into()),
        });
    }
    for (src, dst, relation, file, line) in [
        (
            "web/src/client.ts::HttpClient::arch",
            "endpoint:http:GET:/api/view/arch",
            Relation::CallsEndpoint,
            "web/src/client.ts",
            31,
        ),
        (
            "web/src/client.ts::HttpClient::callers",
            "endpoint:http:POST:/api/missing",
            Relation::CallsEndpoint,
            "web/src/client.ts",
            61,
        ),
        (
            "endpoint:http:GET:/api/view/arch",
            "crates/api/src/api.rs::Bridge::api",
            Relation::HandledBy,
            "crates/api/src/api.rs",
            11,
        ),
        (
            "endpoint:mcp:query_map",
            "crates/mcp/src/tools.rs::query_map_tool",
            Relation::HandledBy,
            "crates/mcp/src/tools.rs",
            51,
        ),
    ] {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.into(),
            dst: dst.into(),
            relation,
            confidence: Confidence::Extracted,
            file: Some(file.into()),
            line,
        });
    }
    GraphService::from_graph(graph, "/repo")
}

fn business_service(field_relation: Relation) -> GraphService {
    let service = service();
    let mut graph = (*service.graph().unwrap()).clone();
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/model.rs::Order".into(),
        label: "Order".into(),
        kind: NodeKind::Struct,
        file: "src/model.rs".into(),
        line: 10,
        end_line: 15,
        signature: Some("struct Order".into()),
        language: Some("rust".into()),
    });
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/model.rs::Item".into(),
        label: "Item".into(),
        kind: NodeKind::Struct,
        file: "src/model.rs".into(),
        line: 20,
        end_line: 24,
        signature: Some("struct Item".into()),
        language: Some("rust".into()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "src/model.rs::Order".into(),
        dst: "src/model.rs::Item".into(),
        relation: field_relation,
        confidence: Confidence::Extracted,
        file: Some("src/model.rs".into()),
        line: 12,
    });
    GraphService::from_graph(graph, "/repo")
}

fn text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn callers_tool(service: &GraphService, mut args: Value) -> Result<Value, ToolError> {
    args["operation"] = json!("callers");
    call(service, "symbol_context", &args)
}

fn callees_tool(service: &GraphService, mut args: Value) -> Result<Value, ToolError> {
    args["operation"] = json!("callees");
    call(service, "symbol_context", &args)
}

fn architecture_operation(
    service: &GraphService,
    operation: &str,
    mut args: Value,
) -> Result<Value, ToolError> {
    args["operation"] = json!(operation);
    call(service, "architecture", &args)
}

fn map_call(service: &GraphService, args: Value) -> Result<Value, ToolError> {
    architecture_operation(service, "map", args)
}

fn domains_call(service: &GraphService, args: Value) -> Result<Value, ToolError> {
    architecture_operation(service, "domains", args)
}

fn check_call(service: &GraphService, mut args: Value) -> Result<Value, ToolError> {
    let mode = args["mode"].as_str().unwrap_or("reflexion").to_string();
    if let Some(object) = args.as_object_mut() {
        object.remove("mode");
    }
    let operation = match mode.as_str() {
        "reflexion" => "check",
        "proposed" => "proposed",
        other => other,
    };
    architecture_operation(service, operation, args)
}

fn contracts_kind(service: &GraphService, kind: &str, mut args: Value) -> Result<Value, ToolError> {
    args["kind"] = json!(kind);
    call(service, "query_contracts", &args)
}

fn tables_call(service: &GraphService, args: Value) -> Result<Value, ToolError> {
    contracts_kind(service, "tables", args)
}

fn events_call(service: &GraphService, args: Value) -> Result<Value, ToolError> {
    contracts_kind(service, "events", args)
}

fn refresh_call(service: &GraphService, mut args: Value) -> Result<Value, ToolError> {
    args["operation"] = json!("refresh");
    call(service, "status", &args)
}

#[test]
fn lists_expected_tools() {
    let tools = definitions();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"find_symbol"));
    assert!(names.contains(&"trace_path"));
    assert!(names.contains(&"impact"));
    assert!(names.contains(&"symbol_context"));
    assert!(names.contains(&"architecture"));
    assert!(names.contains(&"entry_flow"));
    assert!(names.contains(&"query_contracts"));
    assert!(names.contains(&"status"));
    for retired in RETIRED_TOOLS {
        assert!(!names.contains(&retired), "旧工具必须退场: {retired}");
    }
    assert_eq!(names.len(), 8);
}

#[test]
fn retired_tools_are_not_callable_and_merged_operations_are_live() {
    for retired in RETIRED_TOOLS {
        let error = call(&service(), retired, &json!({})).expect_err("旧工具名不得暗留别名");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{retired}: {error}");
        assert!(error.message.contains("未知工具"), "{retired}: {error}");
    }

    let cycles = call(&service(), "architecture", &json!({"operation": "cycles"})).unwrap();
    let cycles = json_of(&cycles);
    assert_eq!(cycles["operation"], "cycles");
    assert!(cycles["cycles"].is_array());
    let map = map_call(&service(), json!({"budget": 200})).unwrap();
    assert!(text(&map).contains("Code map"));
    assert_eq!(map["structuredContent"]["kind"], "architecture");
    assert_eq!(map["structuredContent"]["recipe"]["view"], "architecture");
    let stats = call(&service(), "status", &json!({"operation": "stats"})).unwrap();
    let stats = json_of(&stats);
    assert!(
        stats.get("by_relation").is_some(),
        "stats 应保留 core 图统计: {stats}"
    );

    for (name, args) in [
        (
            "symbol_context",
            json!({"symbol": "run", "operation": "bogus"}),
        ),
        ("architecture", json!({"operation": "bogus"})),
        ("query_contracts", json!({"kind": "bogus"})),
        ("status", json!({"operation": "bogus"})),
    ] {
        let error = call(&service(), name, &args).expect_err("未知 operation 必须拒绝");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{name}: {error}");
    }
}

#[test]
fn merged_operations_reject_inapplicable_but_globally_known_parameters() {
    for (name, args) in [
        (
            "symbol_context",
            json!({"symbol": "run", "operation": "callers", "relations": ["calls"]}),
        ),
        (
            "architecture",
            json!({"operation": "map", "src": "crates/a"}),
        ),
        (
            "architecture",
            json!({"operation": "cycles", "expanded": ["src"]}),
        ),
        (
            "query_contracts",
            json!({"kind": "tables", "protocol": "http"}),
        ),
        (
            "query_contracts",
            json!({"kind": "events", "table": "orders"}),
        ),
        (
            "architecture",
            json!({"operation": "proposed", "from": "web"}),
        ),
    ] {
        let error = call(&service(), name, &args).expect_err("操作专属参数不能被静默忽略");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{name}: {args}: {error}");
    }
}

#[test]
fn architecture_domains_lists_budgeted_files_roles_and_shared_docks() {
    let service = service();
    let summary = domains_call(&service, json!({"include_shared":true})).unwrap();
    let summary: Value = serde_json::from_str(&text(&summary)).unwrap();
    assert_eq!(summary["shared"].as_array().map(Vec::len), Some(4));
    let id = summary["domains"][0]["id"]
        .as_str()
        .or_else(|| {
            summary["shared"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|dock| dock["file_count"].as_u64().unwrap_or(0) > 0)
                .and_then(|dock| dock["id"].as_str())
        })
        .expect("自动领域或 Dock ID")
        .to_string();
    let files = domains_call(
        &service,
        json!({"domain":id,"include_roles":false,"include_shared":true,"limit":1}),
    )
    .unwrap();
    let files: Value = serde_json::from_str(&text(&files)).unwrap();
    assert_eq!(files["files"].as_array().map(Vec::len), Some(1));
    assert_eq!(files["files"][0]["file"], "src/lib.rs");
    assert!(files["files"][0].get("boundary_role").is_none());
    assert!(files["files"][0]["signals"].is_array());
    assert!(files["recommended_entries"].is_array());
}

#[test]
fn mcp_app_tools_declare_resource_and_bounded_structured_results() {
    let tools = definitions();
    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap_or_default();
        assert_eq!(
            tool["_meta"]["ui"]["resourceUri"].as_str().is_some(),
            micro::UI_TOOLS.contains(&name),
            "unexpected UI metadata on {name}"
        );
    }
    let result = call(&service(), "impact", &json!({"target":"run"})).unwrap();
    assert!(text(&result).contains("\"sites\""));
    assert_eq!(result["structuredContent"]["kind"], "impact");
    assert!(
        result["structuredContent"]["nodes"]
            .as_array()
            .map(Vec::len)
            .is_some_and(|len| len <= 20)
    );
    assert_eq!(
        result["_meta"]["ui"]["resourceUri"],
        crate::resources::MICRO_VIEW_URI
    );
}

#[test]
fn entry_flow_lists_candidates_then_projects_decision_tree_and_outcome_matrix() {
    let service = business_service(Relation::HasField);
    let candidates = call(&service, "entry_flow", &json!({})).unwrap();
    assert_eq!(candidates["isError"], false);
    assert!(!text(&candidates).contains('\n'));
    let parsed: Value = serde_json::from_str(&text(&candidates)).unwrap();
    assert_eq!(parsed["analysis_mode"], "degraded_summary_only");
    assert!(
        parsed["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["label"] == "main" && entry["entry_kind"] == "binary_main" })
    );
    assert!(parsed.get("steps").is_none());

    let result = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/lib.rs::main","max_depth":2,"max_steps":10,"lane_granularity":"file"}),
    )
    .unwrap();
    assert!(!text(&result).contains('\n'), "输出必须是单行紧凑 JSON");
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["entry"]["label"], "main");
    // 没有 CFG 降级器:显式降级,不倾倒整张节点 JSON。
    assert_eq!(parsed["analysis_mode"], "degraded_summary_only");
    assert!(parsed["decision_tree"].is_string());
    assert!(
        parsed["outcome_matrix"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["status"] == 200)),
        "终态矩阵至少要有 200 出口: {parsed}"
    );
    assert!(parsed.get("steps").is_none());
    assert!(parsed.get("icfg_nodes").is_none());
    assert!(parsed.get("icfg_edges").is_none());
    assert!(parsed["upgrade_hint"].is_string());

    // 显式 full_json 才返回完整节点/边;默认形态体积必须更小。
    let full = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/lib.rs::main","mode":"full_json"}),
    )
    .unwrap();
    let full_parsed: Value = serde_json::from_str(&text(&full)).unwrap();
    assert!(
        full_parsed["icfg_nodes"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|node| node["label"] == "run")),
        "{full_parsed}"
    );
    assert!(
        text(&result).len() < text(&full).len(),
        "默认决策树输出必须比完整 JSON 小"
    );

    let matrix = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/lib.rs::main","mode":"outcome_matrix"}),
    )
    .unwrap();
    let matrix_parsed: Value = serde_json::from_str(&text(&matrix)).unwrap();
    assert!(matrix_parsed["outcome_matrix"].is_array());
    assert!(matrix_parsed.get("decision_tree").is_none());

    let effects = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/lib.rs::main","mode":"side_effects"}),
    )
    .unwrap();
    let effects_parsed: Value = serde_json::from_str(&text(&effects)).unwrap();
    assert!(effects_parsed["side_effects"].is_array());

    let error = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/model.rs::Order"}),
    )
    .unwrap_err();
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert!(error.message.contains("HTTP/RPC/MCP"), "{error}");

    let error = call(&service, "entry_flow", &json!({"mode":"bogus"})).unwrap_err();
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert!(error.message.contains("decision_tree"), "{error}");
}

#[test]
fn entry_flow_accepts_http_endpoint_and_event_channel_entries() {
    let service = flow_service();
    for (entry, kind) in [
        ("endpoint:http:GET:/api/orders", "api_endpoint"),
        ("event:kafka:order.created", "event_channel"),
        ("crates/api/src/handler.rs::handle", "function"),
    ] {
        let result = call(&service, "entry_flow", &json!({"entry": entry})).unwrap();
        let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
        assert_eq!(parsed["entry"]["kind"], kind, "{entry}: {parsed}");
        assert!(
            parsed["decision_tree"]
                .as_str()
                .is_some_and(|tree| tree.contains("handle")),
            "{entry}: {parsed}"
        );
    }
}

/// 业务流夹具:HTTP 端点 + 事件通道 → 处理函数 → 存取函数,外加一个结构体。
fn flow_service() -> GraphService {
    let mut graph = Graph::new();
    graph.add_node(Node::file("crates/api/src/handler.rs"));
    for (id, label, kind, file, line) in [
        (
            "endpoint:http:GET:/api/orders",
            "/api/orders",
            NodeKind::ApiEndpoint,
            "crates/api/src/routes.rs",
            3,
        ),
        (
            "event:kafka:order.created",
            "kafka:order.created",
            NodeKind::EventChannel,
            "crates/api/src/routes.rs",
            9,
        ),
        (
            "crates/api/src/handler.rs::handle",
            "handle",
            NodeKind::Function,
            "crates/api/src/handler.rs",
            5,
        ),
        (
            "crates/api/src/handler.rs::load",
            "load",
            NodeKind::Function,
            "crates/api/src/handler.rs",
            15,
        ),
        (
            "crates/api/src/model.rs::Order",
            "Order",
            NodeKind::Struct,
            "crates/api/src/model.rs",
            1,
        ),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.into(),
            kind,
            file: file.into(),
            line,
            end_line: line + 3,
            signature: None,
            language: Some("rust".into()),
        });
    }
    for (src, dst, relation, line) in [
        (
            "endpoint:http:GET:/api/orders",
            "crates/api/src/handler.rs::handle",
            Relation::HandledBy,
            3,
        ),
        (
            "event:kafka:order.created",
            "crates/api/src/handler.rs::handle",
            Relation::SubscribesEvent,
            9,
        ),
        (
            "crates/api/src/handler.rs::handle",
            "crates/api/src/handler.rs::load",
            Relation::Calls,
            6,
        ),
    ] {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.into(),
            dst: dst.into(),
            relation,
            confidence: Confidence::Extracted,
            file: Some("crates/api/src/handler.rs".into()),
            line,
        });
    }
    GraphService::from_graph(graph, "/repo")
}

/// 最小 Rust CFG 降级器：只把 `handle` 降成对 `load` 的调用。
///
/// 生产环境由宿主注入真实语言解析器；单测只验证“注入后走完整 ICFG”这条链路，
/// 用一个本地测试替身即可，避免 `karta-mcp` 为单测反向依赖 `karta-rust`。
struct HandleCallsLoadCfg;

impl CfgExtractor for HandleCallsLoadCfg {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> karta_model::Result<Vec<BusinessCfg>> {
        Ok(targets
            .iter()
            .map(|target| {
                let outline = if target.name == "handle" {
                    CfgOutline::seq(vec![CfgOutline::call(2, "load()", Some("load".into()))])
                } else {
                    CfgOutline::seq(Vec::new())
                };
                CfgBuilder::new(
                    target.fn_id.clone(),
                    file.path,
                    file.language,
                    (target.start_line, target.end_line),
                )
                .build(&outline)
            })
            .collect())
    }
}

#[test]
fn entry_flow_builds_full_icfg_when_cfg_registry_is_injected() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let source = "pub fn handle() {\n    load();\n}\n\npub fn load() {}\n";
    std::fs::write(dir.path().join("src/lib.rs"), source).unwrap();
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/lib.rs"));
    for (label, line, end_line) in [("handle", 1, 3), ("load", 5, 5)] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: format!("src/lib.rs::{label}"),
            label: label.into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line,
            end_line,
            signature: Some(format!("pub fn {label}()")),
            language: Some("rust".into()),
        });
    }
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "src/lib.rs::handle".into(),
        dst: "src/lib.rs::load".into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("src/lib.rs".into()),
        line: 2,
    });
    let mut cfg = karta_analysis::CfgExtractorRegistry::new();
    cfg.register(Box::new(HandleCallsLoadCfg));
    let service = GraphService::from_graph(
        graph,
        karta_index::display_path(&std::fs::canonicalize(dir.path()).unwrap()),
    )
    .with_cfg_extractors(Arc::new(cfg));
    assert!(service.has_cfg_extractors());

    let result = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/lib.rs::handle","mode":"full_json"}),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["analysis_mode"], "full_icfg", "{parsed}");
    assert!(
        parsed["icfg_nodes"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|node| node["file"] == "src/lib.rs")),
        "{parsed}"
    );
    assert!(
        parsed["decision_tree"]
            .as_array()
            .is_some_and(|tree| !tree.is_empty()),
        "{parsed}"
    );

    // 默认形态(决策树)同样来自完整 ICFG,但不含节点坐标 JSON。
    let compact = call(
        &service,
        "entry_flow",
        &json!({"entry":"src/lib.rs::handle"}),
    )
    .unwrap();
    let compact: Value = serde_json::from_str(&text(&compact)).unwrap();
    assert_eq!(compact["analysis_mode"], "full_icfg");
    assert!(
        compact["decision_tree"]
            .as_str()
            .is_some_and(|tree| tree.contains("handle")),
        "{compact}"
    );
    assert!(compact.get("icfg_nodes").is_none());
}

#[test]
fn query_contracts_reports_health_participants_and_is_single_line() {
    let service = contracts_service();
    let result = call(&service, "query_contracts", &json!({})).unwrap();
    assert_eq!(result["isError"], false);
    // 该工具不声明 structuredContent,保持 content[0].text 契约。
    assert!(result.get("structuredContent").is_none());
    assert_eq!(result["content"][0]["type"], "text");
    let text = text(&result);
    assert!(!text.contains('\n'), "输出必须是单行紧凑 JSON");
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["truncated"], false);
    assert_eq!(parsed["summary"]["total_endpoints"], 4);
    assert_eq!(parsed["summary"]["connected_count"], 1);
    assert_eq!(parsed["summary"]["dangling_client_count"], 1);
    assert_eq!(parsed["summary"]["orphan_server_count"], 2);
    let ids: Vec<&str> = parsed["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|endpoint| endpoint["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "endpoint:http:POST:/api/missing",
            "endpoint:rpc:demo.Api/Ping",
            "endpoint:mcp:query_map",
            "endpoint:http:GET:/api/view/arch",
        ]
    );
    // core 异常优先排序后，健康端点在最后；参与方与源码证据不变。
    let connected = &parsed["endpoints"][3];
    assert_eq!(connected["protocol"], "http");
    assert_eq!(connected["label"], "GET /api/view/arch");
    assert_eq!(connected["health"], "connected");
    assert_eq!(connected["file"], "crates/api/src/api.rs");
    assert_eq!(connected["line"], 10);
    assert_eq!(connected["caller_count"], 1);
    assert_eq!(connected["handler_count"], 1);
    assert_eq!(
        connected["callers"][0]["id"],
        "web/src/client.ts::HttpClient::arch"
    );
    assert_eq!(connected["callers"][0]["label"], "arch");
    assert_eq!(connected["callers"][0]["file"], "web/src/client.ts");
    assert_eq!(connected["callers"][0]["line"], 30);
    assert_eq!(
        connected["handlers"][0]["id"],
        "crates/api/src/api.rs::Bridge::api"
    );
    assert_eq!(connected["handlers"][0]["file"], "crates/api/src/api.rs");
    assert_eq!(connected["handlers"][0]["line"], 12);
    let dangling = &parsed["endpoints"][0];
    assert_eq!(dangling["health"], "dangling_client");
    assert_eq!(dangling["handler_count"], 0);
    assert_eq!(dangling["handlers"].as_array().map(Vec::len), Some(0));
    // 悬空提示会点名漂移原因。
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| { hint.as_str().is_some_and(|hint| hint.contains("契约漂移")) })
    );
}

#[test]
fn query_contracts_filters_by_protocol_health_scope_prefix_and_limit() {
    let service = contracts_service();
    let parsed = |args: Value| -> Value {
        let result = call(&service, "query_contracts", &args).unwrap();
        serde_json::from_str(&text(&result)).unwrap()
    };

    let http = parsed(json!({ "protocol": "http" }));
    assert_eq!(http["summary"]["total_endpoints"], 2);
    let both = parsed(json!({ "protocol": ["mcp", "rpc"] }));
    assert_eq!(both["summary"]["total_endpoints"], 2);
    let merged = parsed(json!({ "protocol": "http,mcp" }));
    assert_eq!(merged["summary"]["total_endpoints"], 3);

    let orphan = parsed(json!({ "health": ["orphan_server"] }));
    assert_eq!(orphan["summary"]["total_endpoints"], 2);
    assert!(
        orphan["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .all(|endpoint| endpoint["health"] == "orphan_server")
    );

    let prefixed = parsed(json!({ "path_prefix": "/api/view/" }));
    assert_eq!(prefixed["summary"]["total_endpoints"], 1);
    assert_eq!(
        prefixed["endpoints"][0]["id"],
        "endpoint:http:GET:/api/view/arch"
    );

    let scoped = parsed(json!({ "scope": "crates/mcp" }));
    assert_eq!(scoped["summary"]["total_endpoints"], 1);
    assert_eq!(scoped["endpoints"][0]["id"], "endpoint:mcp:query_map");

    // limit 默认 40,下界收敛到 10:4 个端点不会被截。
    let clamped = parsed(json!({ "limit": 1 }));
    assert_eq!(clamped["summary"]["total_endpoints"], 4);
    assert_eq!(clamped["truncated"], false);

    let empty = parsed(json!({ "protocol": "mcp", "path_prefix": "/api/" }));
    assert_eq!(empty["summary"]["total_endpoints"], 0);
    assert!(
        empty["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint.as_str().is_some_and(|hint| hint.contains("没有匹配"))),
        "空结果要说明口径: {empty}"
    );
}

#[test]
fn query_contracts_rejects_invalid_arguments() {
    let service = contracts_service();
    for args in [
        json!({ "protocol": "ws" }),
        json!({ "protocol": [3] }),
        json!({ "health": "oops" }),
        json!({ "health": ["connected", false] }),
        json!({ "protocol": 7 }),
        json!({ "unknown": 1 }),
    ] {
        let error = call(&service, "query_contracts", &args).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT", "{args}: {error}");
    }
    // 类型不对的 limit 与其它工具一致:忽略并落回默认预算,而不是报错。
    let result = call(&service, "query_contracts", &json!({ "limit": -1 })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["summary"]["total_endpoints"], 4);
}

#[test]
fn query_contracts_caps_participants_per_side() {
    let service = contracts_service();
    let mut graph = (*service.graph().unwrap()).clone();
    for index in 0..(MAX_CONTRACT_PARTIES_PER_SIDE + 4) {
        let id = format!("web/src/client.ts::HttpClient::call{index:02}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.clone(),
            label: format!("call{index:02}"),
            kind: NodeKind::Method,
            file: "web/src/client.ts".into(),
            line: 100 + index as u32,
            end_line: 101 + index as u32,
            signature: Some("fn call()".into()),
            language: Some("rust".into()),
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: id,
            dst: "endpoint:http:GET:/api/view/arch".into(),
            relation: Relation::CallsEndpoint,
            confidence: Confidence::Extracted,
            file: Some("web/src/client.ts".into()),
            line: 200 + index as u32,
        });
    }
    let service = GraphService::from_graph(graph, "/repo");
    let result = call(&service, "query_contracts", &json!({})).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    let arch = parsed["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|endpoint| endpoint["id"] == "endpoint:http:GET:/api/view/arch")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(
        arch["callers"].as_array().map(Vec::len),
        Some(MAX_CONTRACT_PARTIES_PER_SIDE)
    );
    assert_eq!(
        arch["caller_count"].as_u64(),
        Some((MAX_CONTRACT_PARTIES_PER_SIDE + 5) as u64),
        "count 报完整去重数量"
    );
    assert_eq!(parsed["truncated"], true);
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| { hint.as_str().is_some_and(|hint| hint.contains("最多列")) })
    );
}

#[test]
fn query_contracts_honours_endpoint_limit_budget() {
    let mut graph = Graph::new();
    for index in 0..14 {
        let id = format!("endpoint:mcp:tool_{index:02}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.clone(),
            label: format!("tool_{index:02}"),
            kind: NodeKind::ApiEndpoint,
            file: "crates/mcp/src/tools.rs".into(),
            line: 10 + index,
            end_line: 10 + index,
            signature: None,
            language: None,
        });
    }
    let service = GraphService::from_graph(graph, "/repo");
    let result = call(&service, "query_contracts", &json!({ "limit": 10 })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["endpoints"].as_array().map(Vec::len), Some(10));
    assert_eq!(parsed["summary"]["total_endpoints"], 14);
    assert_eq!(parsed["summary"]["orphan_server_count"], 14);
    assert_eq!(parsed["truncated"], true);
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint.as_str().is_some_and(|hint| hint.contains("limit(10)"))),
        "截断要说明口径: {parsed}"
    );
}

/// 数据模型夹具:多域共写、单域持有、只读、隐式表与外键链 users ← orders ← order_items。
fn tables_service() -> GraphService {
    use karta_index::{IMPLICIT_TABLE_SIGNATURE, canonical_node, table_id};

    let mut graph = Graph::new();
    for (name, file, line, signature) in [
        (
            "orders",
            "db/migrations/001_init.sql",
            3,
            Some("id: bigint PK, user_id: bigint FK"),
        ),
        (
            "order_items",
            "db/migrations/001_init.sql",
            20,
            Some("id: bigint PK, order_id: bigint FK"),
        ),
        (
            "users",
            "db/migrations/001_init.sql",
            10,
            Some("id: bigint PK, email: text"),
        ),
        (
            "audit_log",
            "db/migrations/002_audit.sql",
            4,
            Some("id: bigint PK"),
        ),
        (
            "legacy_events",
            "web/src/api/client.ts",
            20,
            Some(IMPLICIT_TABLE_SIGNATURE),
        ),
    ] {
        let id = table_id(name).expect("表 ID");
        graph.add_node(
            canonical_node(NodeKind::DbTable, &id, file, line, signature).expect("规范表节点"),
        );
    }
    for (id, label, file, line) in [
        (
            "crates/orders/src/repo.rs::create",
            "create",
            "crates/orders/src/repo.rs",
            12,
        ),
        (
            "crates/billing/src/sync.rs::sync",
            "sync",
            "crates/billing/src/sync.rs",
            30,
        ),
        (
            "crates/auth/src/session.rs::load",
            "load",
            "crates/auth/src/session.rs",
            5,
        ),
        (
            "crates/reporting/src/report.rs::totals",
            "totals",
            "crates/reporting/src/report.rs",
            40,
        ),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.into(),
            kind: NodeKind::Function,
            file: file.into(),
            line,
            end_line: line + 2,
            signature: Some(format!("fn {label}()")),
            language: Some("rust".into()),
        });
    }
    for (src, dst, relation, file, line) in [
        (
            "crates/orders/src/repo.rs::create",
            "table:orders",
            Relation::WritesTable,
            "crates/orders/src/repo.rs",
            13,
        ),
        (
            "crates/billing/src/sync.rs::sync",
            "table:orders",
            Relation::WritesTable,
            "crates/billing/src/sync.rs",
            31,
        ),
        (
            "crates/reporting/src/report.rs::totals",
            "table:orders",
            Relation::ReadsTable,
            "crates/reporting/src/report.rs",
            41,
        ),
        (
            "crates/orders/src/repo.rs::create",
            "table:order_items",
            Relation::WritesTable,
            "crates/orders/src/repo.rs",
            14,
        ),
        (
            "crates/auth/src/session.rs::load",
            "table:users",
            Relation::ReadsTable,
            "crates/auth/src/session.rs",
            6,
        ),
        (
            "crates/reporting/src/report.rs::totals",
            "table:audit_log",
            Relation::ReadsTable,
            "crates/reporting/src/report.rs",
            42,
        ),
        (
            "crates/orders/src/repo.rs::create",
            "table:legacy_events",
            Relation::WritesTable,
            "crates/orders/src/repo.rs",
            15,
        ),
        (
            "crates/reporting/src/report.rs::totals",
            "table:legacy_events",
            Relation::WritesTable,
            "crates/reporting/src/report.rs",
            43,
        ),
        (
            "table:order_items",
            "table:orders",
            Relation::ForeignKey,
            "db/migrations/001_init.sql",
            24,
        ),
        (
            "table:orders",
            "table:users",
            Relation::ForeignKey,
            "db/migrations/001_init.sql",
            7,
        ),
    ] {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.into(),
            dst: dst.into(),
            relation,
            confidence: Confidence::Extracted,
            file: Some(file.into()),
            line,
        });
    }
    GraphService::from_graph(graph, "/repo")
}

#[test]
fn contracts_tables_reports_ownership_participants_and_is_single_line() {
    let service = tables_service();
    let result = tables_call(&service, json!({})).unwrap();
    assert_eq!(result["isError"], false);
    // 与 query_contracts 一致:不声明 structuredContent / _meta。
    assert!(result.get("structuredContent").is_none());
    assert!(result.get("_meta").is_none());
    assert_eq!(result["content"][0]["type"], "text");
    let raw = text(&result);
    assert!(!raw.contains('\n'), "输出必须是单行紧凑 JSON");
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["summary"]["total_tables"], 5);
    assert_eq!(parsed["summary"]["shared_write_count"], 2);
    assert_eq!(parsed["summary"]["implicit_count"], 1);
    assert_eq!(parsed["truncated"], false);
    let ids: Vec<&str> = parsed["tables"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|table| table["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "table:orders",
            "table:legacy_events",
            "table:order_items",
            "table:users",
            "table:audit_log",
        ],
        "风险优先 + 中心度 + ID"
    );
    let orders = &parsed["tables"][0];
    assert_eq!(orders["label"], "orders");
    assert_eq!(orders["ownership_status"], "shared_write");
    assert_eq!(
        orders["writer_groups"],
        json!(["crates/billing", "crates/orders"])
    );
    assert_eq!(orders["file"], "db/migrations/001_init.sql");
    assert_eq!(orders["line"], 3);
    // readers/writers 的 file:line 是读写发生处。
    assert_eq!(
        orders["readers"][0]["id"],
        "crates/reporting/src/report.rs::totals"
    );
    assert_eq!(orders["readers"][0]["label"], "totals");
    assert_eq!(
        orders["readers"][0]["file"],
        "crates/reporting/src/report.rs"
    );
    assert_eq!(orders["readers"][0]["line"], 41);
    assert_eq!(orders["writers"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        orders["writers"][1]["id"],
        "crates/orders/src/repo.rs::create"
    );
    assert_eq!(orders["writers"][1]["line"], 13);
    // 多表模式下外键只列两端都可见的表之间那一条。
    assert_eq!(orders["foreign_keys"][0]["id"], "table:order_items");
    assert_eq!(orders["foreign_keys"][0]["direction"], "child");
    assert_eq!(orders["foreign_keys"][0]["via_line"], 24);
    let legacy = &parsed["tables"][1];
    assert_eq!(legacy["ownership_status"], "implicit_only");
    assert_eq!(legacy["file"], "web/src/api/client.ts");
    assert_eq!(legacy["line"], 20);
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint.as_str().is_some_and(|hint| hint.contains("共写"))),
        "多域共写要给风险提示: {parsed}"
    );
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint.as_str().is_some_and(|hint| hint.contains("隐式表"))),
        "隐式表要给口径提示"
    );
}

#[test]
fn contracts_tables_single_table_adds_one_hop_foreign_keys() {
    let service = tables_service();
    let result = tables_call(&service, json!({ "table": "table:orders" })).unwrap();
    let raw = text(&result);
    assert!(!raw.contains('\n'));
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["summary"]["total_tables"], 1);
    assert_eq!(parsed["tables"].as_array().map(Vec::len), Some(1));
    let orders = &parsed["tables"][0];
    assert_eq!(orders["id"], "table:orders");
    assert_eq!(orders["ownership_status"], "shared_write");
    assert_eq!(orders["readers"].as_array().map(Vec::len), Some(1));
    assert_eq!(orders["writers"].as_array().map(Vec::len), Some(2));
    // 1 跳邻域:父表 users 与子表 order_items 各一条,位置真实。
    let keys = orders["foreign_keys"].as_array().unwrap();
    assert_eq!(keys.len(), 2, "{parsed}");
    assert_eq!(keys[0]["id"], "table:order_items");
    assert_eq!(keys[0]["direction"], "child");
    assert_eq!(keys[0]["label"], "order_items");
    assert_eq!(keys[0]["file"], "db/migrations/001_init.sql");
    assert_eq!(keys[0]["line"], 20);
    assert_eq!(keys[0]["via_file"], "db/migrations/001_init.sql");
    assert_eq!(keys[0]["via_line"], 24);
    assert_eq!(keys[1]["id"], "table:users");
    assert_eq!(keys[1]["direction"], "parent");
    assert_eq!(keys[1]["line"], 10);
    assert_eq!(keys[1]["via_line"], 7);

    // 焦点表归一化:裸表名 / 大小写等价。
    let bare = tables_call(&service, json!({ "table": "Orders" })).unwrap();
    assert_eq!(text(&bare), raw);

    // 焦点不存在:空表 + 明确 hints,不换成随便一张表。
    let missing = tables_call(&service, json!({ "table": "ghosts" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&missing)).unwrap();
    assert_eq!(parsed["summary"]["total_tables"], 0);
    assert_eq!(parsed["tables"].as_array().map(Vec::len), Some(0));
    assert!(parsed["hints"].as_array().unwrap().iter().any(|hint| {
        hint.as_str()
            .is_some_and(|hint| hint.contains("不在索引里"))
    }));
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint.as_str().is_some_and(|hint| hint.contains("可选表")))
    );
}

#[test]
fn contracts_tables_filters_by_scope_shared_writes_and_limit() {
    let service = tables_service();
    let parsed = |args: Value| -> Value {
        let result = tables_call(&service, args).unwrap();
        serde_json::from_str(&text(&result)).unwrap()
    };

    let scoped = parsed(json!({ "scope": "crates/auth" }));
    assert_eq!(scoped["summary"]["total_tables"], 1);
    assert_eq!(scoped["tables"][0]["id"], "table:users");
    assert_eq!(
        scoped["tables"][0]["readers"][0]["id"],
        "crates/auth/src/session.rs::load"
    );

    let shared = parsed(json!({ "shared_writes_only": true }));
    let ids: Vec<&str> = shared["tables"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|table| table["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["table:orders", "table:legacy_events"]);
    assert_eq!(shared["summary"]["total_tables"], 2);

    // limit 收敛:下界 10,5 张表不会被截断;上界 200。
    let clamped = parsed(json!({ "limit": 1 }));
    assert_eq!(clamped["summary"]["total_tables"], 5);
    assert_eq!(clamped["truncated"], false);
    assert_eq!(clamped["tables"].as_array().map(Vec::len), Some(5));

    // hide_tests 关掉不会改变本夹具,但口径要能透传(不报未知参数)。
    let with_tests = parsed(json!({ "hide_tests": false }));
    assert_eq!(with_tests["summary"]["total_tables"], 5);
}

#[test]
fn contracts_tables_caps_parties_per_table() {
    let mut graph = (*tables_service().graph().unwrap()).clone();
    for index in 0..(MAX_TABLE_PARTIES + 3) {
        let id = format!("crates/orders/src/repo.rs::write{index:02}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.clone(),
            label: format!("write{index:02}"),
            kind: NodeKind::Function,
            file: "crates/orders/src/repo.rs".into(),
            line: 200 + index as u32,
            end_line: 201 + index as u32,
            signature: Some("fn write()".into()),
            language: Some("rust".into()),
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: id,
            dst: "table:orders".into(),
            relation: Relation::WritesTable,
            confidence: Confidence::Extracted,
            file: Some("crates/orders/src/repo.rs".into()),
            line: 300 + index as u32,
        });
    }
    let service = GraphService::from_graph(graph, "/repo");
    let result = tables_call(&service, json!({ "table": "orders" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    let writers = parsed["tables"][0]["writers"].as_array().unwrap();
    assert_eq!(writers.len(), MAX_TABLE_PARTIES);
    assert_eq!(parsed["truncated"], true);
    assert!(
        parsed["hints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hint| hint.as_str().is_some_and(|hint| hint.contains("最多列")))
    );
}

#[test]
fn contracts_tables_rejects_invalid_arguments() {
    let service = tables_service();
    for args in [
        json!({ "table": 3 }),
        json!({ "scope": ["crates/a"] }),
        json!({ "table": { "id": "orders" } }),
        json!({ "unknown": true }),
    ] {
        let error = tables_call(&service, args.clone()).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT", "{args}: {error}");
    }
    // limit 类型不对与其它工具一致:落回默认预算而不是报错。
    let result = tables_call(&service, json!({ "limit": "many" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["summary"]["total_tables"], 5);
}

#[test]
fn contracts_tables_empty_graph_explains_supported_sources() {
    let service = GraphService::from_graph(Graph::new(), "/repo");
    let result = tables_call(&service, json!({})).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["summary"]["total_tables"], 0);
    assert_eq!(parsed["summary"]["shared_write_count"], 0);
    assert_eq!(parsed["summary"]["implicit_count"], 0);
    assert_eq!(parsed["tables"].as_array().map(Vec::len), Some(0));
    assert_eq!(parsed["truncated"], false);
    assert!(
        parsed["hints"].as_array().unwrap().iter().any(|hint| hint
            .as_str()
            .is_some_and(|hint| hint.contains("没有扫描到数据库表"))),
        "空库要说明支持的数据源: {parsed}"
    );
}

/// 事件工具夹具:一条已联通 Kafka 事件 + 一条孤儿订阅 + 一个未消费的 bus 事件。
fn events_service() -> GraphService {
    let mut graph = Graph::new();
    for (kind, id, file, line) in [
        (
            NodeKind::Function,
            "src/publish.rs::send",
            "src/publish.rs",
            4,
        ),
        (
            NodeKind::Function,
            "src/consume.rs::handle",
            "src/consume.rs",
            8,
        ),
        (
            NodeKind::Function,
            "src/legacy.rs::on_old",
            "src/legacy.rs",
            12,
        ),
        (
            NodeKind::Function,
            "src/audit.rs::emit_audit",
            "src/audit.rs",
            16,
        ),
        (
            NodeKind::EventChannel,
            "event:kafka:order.created",
            "docs/asyncapi.json",
            3,
        ),
        (
            NodeKind::EventChannel,
            "event:kafka:order.cancelled",
            "src/legacy.rs",
            10,
        ),
        (
            NodeKind::EventChannel,
            "event:bus:audit",
            "src/audit.rs",
            14,
        ),
    ] {
        let label = if kind == NodeKind::EventChannel {
            id.strip_prefix("event:").unwrap_or(id).to_string()
        } else {
            id.rsplit("::").next().unwrap_or(id).to_string()
        };
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label,
            kind,
            file: file.into(),
            line,
            end_line: line,
            signature: None,
            language: None,
        });
    }
    for (src, dst, relation, file, line) in [
        (
            "src/publish.rs::send",
            "event:kafka:order.created",
            Relation::PublishesEvent,
            "src/publish.rs",
            5,
        ),
        (
            "event:kafka:order.created",
            "src/consume.rs::handle",
            Relation::SubscribesEvent,
            "src/consume.rs",
            9,
        ),
        (
            "event:kafka:order.cancelled",
            "src/legacy.rs::on_old",
            Relation::SubscribesEvent,
            "src/legacy.rs",
            13,
        ),
        (
            "src/audit.rs::emit_audit",
            "event:bus:audit",
            Relation::PublishesEvent,
            "src/audit.rs",
            17,
        ),
    ] {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.into(),
            dst: dst.into(),
            relation,
            confidence: Confidence::Extracted,
            file: Some(file.into()),
            line,
        });
    }
    GraphService::from_graph(graph, "/repo")
}

#[test]
fn contracts_events_reports_three_columns_and_health() {
    let result = events_call(&events_service(), json!({})).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["summary"]["total_channels"], 3);
    assert_eq!(parsed["summary"]["connected_count"], 1);
    assert_eq!(parsed["summary"]["unconsumed_count"], 1);
    assert_eq!(parsed["summary"]["orphan_consumer_count"], 1);
    assert_eq!(parsed["summary"]["publisher_count"], 2);
    assert_eq!(parsed["summary"]["consumer_count"], 2);
    // 排序:broker 家族 kafka < amqp < nats < redis < bus。
    assert_eq!(parsed["channels"][0]["id"], "event:kafka:order.cancelled");
    assert_eq!(parsed["channels"][0]["health"], "orphan_consumer");
    assert_eq!(parsed["channels"][2]["id"], "event:bus:audit");
    assert_eq!(parsed["channels"][2]["health"], "unconsumed");
    assert_eq!(parsed["publishers"].as_array().map(Vec::len), Some(2));
    assert_eq!(parsed["consumers"].as_array().map(Vec::len), Some(2));
    assert_eq!(parsed["edges"].as_array().map(Vec::len), Some(4));
    assert!(parsed["hints"].as_array().unwrap().iter().any(|hint| {
        hint.as_str()
            .is_some_and(|hint| hint.contains("没有发布方"))
    }));
}

#[test]
fn contracts_events_filters_and_validation() {
    let connected = events_call(&events_service(), json!({ "health": "connected" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&connected)).unwrap();
    assert_eq!(parsed["summary"]["total_channels"], 1);
    assert_eq!(parsed["channels"][0]["id"], "event:kafka:order.created");

    let kafka = events_call(
        &events_service(),
        json!({ "broker": ["kafka"], "topic_prefix": "order." }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&kafka)).unwrap();
    assert_eq!(parsed["summary"]["total_channels"], 2);

    let scoped = events_call(&events_service(), json!({ "scope": "src/legacy.rs" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&scoped)).unwrap();
    assert_eq!(parsed["summary"]["total_channels"], 1);

    for args in [
        json!({ "broker": "sqs" }),
        json!({ "health": "broken" }),
        json!({ "broker": 3 }),
    ] {
        let error = events_call(&events_service(), args.clone()).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT", "{args}");
    }
}

#[test]
fn find_symbol_returns_json_hits() {
    let result = call(&service(), "find_symbol", &json!({ "query": "run" })).unwrap();
    assert_eq!(result["isError"], false);
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["hits"][0]["label"], "run");
}

#[test]
fn callers_reports_call_site() {
    let result = callers_tool(&service(), json!({ "symbol": "run" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["sites"][0]["label"], "main");
    assert_eq!(parsed["sites"][0]["call_line"], 2);
}

#[test]
fn trace_path_returns_located_edges_and_rejects_unknown_arguments() {
    let result = call(
        &service(),
        "trace_path",
        &json!({ "from": "main", "to": "run", "depth": 2 }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["reachable"], true);
    assert_eq!(parsed["paths"][0][0], "src/lib.rs::main");
    assert_eq!(parsed["paths"][0][1], "src/lib.rs::run");
    assert_eq!(parsed["edges"][0]["file"], "src/lib.rs");
    assert_eq!(parsed["edges"][0]["line"], 2);
    assert_eq!(parsed["edges"][0]["confidence"], "EXTRACTED");
    assert_eq!(result["structuredContent"]["recipe"]["view"], "butterfly");
    assert_eq!(result["structuredContent"]["recipe"]["exploreMode"], "path");
    assert_eq!(result["structuredContent"]["recipe"]["pathDepth"], 2);
    assert_eq!(
        result["structuredContent"]["recipe"]["from"],
        "src/lib.rs::main"
    );
    assert_eq!(
        result["structuredContent"]["recipe"]["to"],
        "src/lib.rs::run"
    );

    let error = call(
        &service(),
        "trace_path",
        &json!({ "from": "main", "to": "run", "symbol": "run" }),
    )
    .unwrap_err();
    assert_eq!(error.code, "INVALID_ARGUMENT");
}

#[test]
fn trace_path_preserves_ambiguous_candidates() {
    let error = call(
        &service(),
        "trace_path",
        &json!({ "from": "r", "to": "run" }),
    )
    .unwrap_err();
    assert_eq!(error.code, "AMBIGUOUS");
    assert!(error.message.contains("src/lib.rs:3"));
    assert!(error.message.contains("src/lib.rs:8"));
}

#[test]
fn ambiguous_symbol_returns_tool_error() {
    let error = callers_tool(&service(), json!({ "symbol": "r" })).unwrap_err();
    assert_eq!(error.code, "AMBIGUOUS");
}

#[test]
fn root_mismatch_is_rejected() {
    let error = call(
        &service(),
        "find_symbol",
        &json!({ "query": "run", "root": "/other" }),
    )
    .unwrap_err();
    assert_eq!(error.code, "INVALID_ARGUMENT");
}

#[test]
fn status_is_json() {
    let result = call(&service(), "status", &json!({})).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["state"], "ready");
    assert_eq!(parsed["nodes"], json!(4));
}

#[test]
fn architecture_check_defaults_to_reflexion_and_rejects_cluster_mode() {
    // 默认 mode 已收敛到轻量规则反射；不再提供旧聚类入口。
    let result = check_call(&service(), json!({})).expect("反射应成功");
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["mode"], "reflexion", "{parsed}");

    let error = check_call(&service(), json!({ "mode": "cluster", "limit": 10 }))
        .expect_err("cluster 模式应已删除");
    assert_eq!(error.code, "INVALID_ARGUMENT", "{error:?}");
}

#[test]
fn architecture_check_reads_workspace_spec() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("karta.arch.toml"),
        r#"
version = 2
mode = "allowlist"
[domains.src]
include_globs = ["src/**"]
"#,
    )
    .unwrap();
    let root = karta_index::display_path(&std::fs::canonicalize(directory.path()).unwrap());
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/lib.rs"));
    let service = GraphService::from_graph(graph, root);
    let result = check_call(&service, json!({ "mode": "reflexion" })).expect("反射应成功");
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["configured"], true);
    assert_eq!(parsed["summary"]["mapped_files"], 1);
    assert_eq!(parsed["summary"]["unmapped_files"], 0);
    assert_eq!(parsed["divergences"].as_array().map(Vec::len), Some(0));
    assert!(
        parsed.get("encapsulation_leaks").is_none()
            && parsed.get("low_confidence").is_none()
            && parsed.get("domain_metrics").is_none(),
        "轻量规则反射不再夹带领域归属指标: {parsed}"
    );

    // 没有配置文件的仓库给出明确提示,而不是错误。
    let empty = tempfile::tempdir().unwrap();
    let bare = GraphService::from_graph(
        Graph::new(),
        karta_index::display_path(&std::fs::canonicalize(empty.path()).unwrap()),
    );
    let result = check_call(&bare, json!({ "mode": "reflexion" })).expect("缺配置不是错误");
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(parsed["configured"], false);
    assert!(
        parsed["hints"][0]
            .as_str()
            .is_some_and(|hint| hint.contains("arch init")),
        "{parsed}"
    );
}

/// 建一个只含 Python 文件、但没有 Python 解析器的索引:覆盖度应是 0/N。
fn unbaked_service() -> (tempfile::TempDir, GraphService) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("app.py"), "def run():\n    pass\n").unwrap();
    let registry = ExtractorRegistry::new();
    let (graph, manifest) = build_index(dir.path(), &IndexOptions::default(), &registry).unwrap();
    let root = karta_index::display_path(&std::fs::canonicalize(dir.path()).unwrap());
    let graph_path = dir.path().join(".karta/graph.json");
    std::fs::create_dir_all(graph_path.parent().unwrap()).unwrap();
    GraphFile::from_parts(&graph, &root, Vec::new())
        .save_atomic(&graph_path)
        .unwrap();
    manifest
        .save_atomic(&graph_path.with_file_name("manifest.json"))
        .unwrap();
    let service = GraphService::open(&graph_path).unwrap();
    (dir, service)
}

#[test]
fn impact_accepts_multiple_targets() {
    let service = service();
    let one = call(
        &service,
        "impact",
        &json!({ "target": "src/lib.rs::run", "depth": 1 }),
    )
    .expect("单目标");
    let many = call(
        &service,
        "impact",
        &json!({ "targets": ["src/lib.rs::run"], "depth": 1 }),
    )
    .expect("多目标");
    assert_eq!(one, many, "单目标与单元素数组应等价");
    let empty = call(&service, "impact", &json!({}));
    assert!(empty.is_err(), "没有目标要报参数错误");
}

#[test]
fn empty_result_explains_unparsed_language() {
    let (_dir, service) = unbaked_service();
    let result = call(&service, "find_symbol", &json!({ "query": "run" })).expect("工具应成功");
    let text = result["content"][0]["text"].as_str().expect("文本结果");
    let value: Value = serde_json::from_str(text).expect("JSON");
    assert_eq!(value["hits"], json!([]));
    let note = value["note"].as_str().expect("应带口径提示");
    assert!(note.contains("python"), "提示要点名语言: {note}");
    assert!(note.contains("不代表"), "提示要说清空结果的含义: {note}");
}

#[test]
fn stale_index_is_reported_in_notes() {
    let (dir, service) = unbaked_service();
    std::fs::write(
        dir.path().join("app.py"),
        "def run():\n    pass\n\ndef more():\n    pass\n",
    )
    .unwrap();
    service.refresh_stale();
    let notes = hints(&qctx(&service), false, None);
    assert!(
        notes.iter().any(|note| note.contains("索引已过期")),
        "过期要在提示里说: {notes:?}"
    );
}

#[test]
fn symbol_context_returns_compact_target_and_bidirectional_edges() {
    let result = call(
        &service(),
        "symbol_context",
        &json!({ "symbol": "src/lib.rs::run", "hops_in": 1, "hops_out": 1 }),
    )
    .unwrap();
    let raw = text(&result);
    assert!(!raw.contains("\n  "), "输出应为紧凑 JSON，不含 pretty 缩进");
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["target"]["label"], "run");
    assert_eq!(parsed["target"]["signature"], "fn run()");
    assert_eq!(parsed["inbound"][0]["label"], "main");
    assert_eq!(parsed["inbound"][0]["relation"], "calls");
    assert_eq!(parsed["inbound"][0]["call_line"], 2);
}

#[test]
fn architecture_returns_topology_and_contributing_links() {
    let mut graph = Graph::new();
    graph.add_node(Node::file_with_meta(
        "crates/a/src/lib.rs",
        10,
        Some("rust"),
    ));
    graph.add_node(Node::file_with_meta(
        "crates/b/src/lib.rs",
        10,
        Some("rust"),
    ));
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "crates/a/src/lib.rs::foo".into(),
        label: "foo".into(),
        kind: NodeKind::Function,
        file: "crates/a/src/lib.rs".into(),
        line: 1,
        end_line: 3,
        signature: Some("pub fn foo()".into()),
        language: Some("rust".into()),
    });
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "crates/b/src/lib.rs::bar".into(),
        label: "bar".into(),
        kind: NodeKind::Function,
        file: "crates/b/src/lib.rs".into(),
        line: 1,
        end_line: 3,
        signature: Some("pub fn bar()".into()),
        language: Some("rust".into()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "crates/a/src/lib.rs::foo".into(),
        dst: "crates/b/src/lib.rs::bar".into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("crates/a/src/lib.rs".into()),
        line: 2,
    });
    // 反向调用没有 import：旧 CLI import-only 口径会漏报，架构视图会标红。
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "crates/b/src/lib.rs::bar".into(),
        dst: "crates/a/src/lib.rs::foo".into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("crates/b/src/lib.rs".into()),
        line: 2,
    });
    let svc = GraphService::from_graph(graph, "/repo");

    let overview = call(&svc, "architecture", &json!({"cycle_report": true})).unwrap();
    let parsed: Value = serde_json::from_str(&text(&overview)).unwrap();
    assert_eq!(parsed["groups"].as_array().unwrap().len(), 2);
    assert!(parsed["metrics"]["ccd"].as_u64().unwrap() > 0);
    assert!(parsed["scc_attributions"].is_array());
    assert!(parsed["mfas_edges"].is_array());
    assert_eq!(parsed["edges"][0]["src"], "group:crates/a");
    assert_eq!(parsed["edges"][0]["dst"], "group:crates/b");

    let cycles = call(&svc, "architecture", &json!({"operation": "cycles"})).unwrap();
    let cycles = json_of(&cycles);
    assert_eq!(
        cycles["cycles"], parsed["file_cycles"],
        "architecture(cycles) 与 topology 的文件环必须同源"
    );
    assert_eq!(
        cycles["cycles"][0]["files"],
        json!(["crates/a/src/lib.rs", "crates/b/src/lib.rs"])
    );

    let links = call(
        &svc,
        "architecture",
        &json!({ "src": "crates/a", "dst": "crates/b" }),
    )
    .unwrap();
    let parsed_links: Value = serde_json::from_str(&text(&links)).unwrap();
    assert_eq!(parsed_links["total"], 1);
    assert_eq!(
        parsed_links["packages"][0]["file_pairs"][0]["callsites"][0]["line"],
        2
    );
}

#[test]
fn not_found_with_file_prefix_suggests_file_symbols() {
    let error = call(
        &service(),
        "trace_path",
        &json!({ "from": "src/lib.rs::missing", "to": "src/lib.rs::run" }),
    )
    .unwrap_err();
    assert_eq!(error.code, "NOT_FOUND");
    assert!(
        error.message.contains("该文件可用符号") && error.message.contains("main"),
        "未命中应提示同文件可用符号: {}",
        error.message
    );
}

#[test]
fn core_toolset_exposes_8_tools_within_budget() {
    let tools = definitions_for(Toolset::Core);
    let names: Vec<&str> = tools
        .as_array()
        .map(|all| {
            all.iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    // 档位只做过滤,顺序必须跟随 definitions() 的声明顺序(不是 CORE_TOOLS 的书写顺序)。
    let mut sorted = names.clone();
    sorted.sort_unstable();
    let mut expected = CORE_TOOLS.to_vec();
    expected.sort_unstable();
    assert_eq!(sorted, expected, "core 档位暴露最终 8 个任务工具");
    let full = definitions();
    let declared: Vec<&str> = full
        .as_array()
        .map(|all| {
            all.iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    let mut cursor = 0usize;
    for name in &names {
        let found = declared[cursor..]
            .iter()
            .position(|candidate| candidate == name)
            .map(|offset| cursor + offset);
        cursor = found.unwrap_or_else(|| panic!("{name} 不在声明顺序里"));
    }
    for tool in tools.as_array().into_iter().flatten() {
        assert_eq!(
            tool["annotations"]["readOnlyHint"], true,
            "{} 应标只读",
            tool["name"]
        );
        assert_eq!(
            tool["annotations"]["idempotentHint"], true,
            "{} 应标幂等",
            tool["name"]
        );
        assert_eq!(tool["annotations"]["destructiveHint"], false);
    }
    let bytes = serde_json::to_string(&tools)
        .expect("core 档位可序列化")
        .len();
    assert!(bytes < 16_000, "core 档位 schema 超过 16 KB: {bytes}");
}

#[test]
fn full_toolset_exposes_8_tools_with_annotations() {
    let tools = definitions_for(Toolset::Full);
    let all = tools.as_array().expect("工具数组");
    assert_eq!(all.len(), 8, "full 档位保留当前全部工具");
    for tool in all {
        assert_eq!(
            tool["annotations"]["readOnlyHint"], true,
            "{} 应标只读",
            tool["name"]
        );
        assert_eq!(tool["annotations"]["openWorldHint"], false);
    }
    // Full 与默认 definitions() 同构:档位只过滤,不改写条目。
    assert_eq!(tools, definitions());
    // 顺序以声明顺序为准,不是按名字排序。
    assert_eq!(all[0]["name"], "find_symbol");
}

/// 一个带调用边 + 未解析引用的真实图文件服务(`detailed` 模式需要 `unresolved` 清单)。
fn service_with_unresolved() -> (tempfile::TempDir, GraphService) {
    let dir = tempfile::tempdir().unwrap();
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/lib.rs"));
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::run".into(),
        label: "run".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 3,
        end_line: 7,
        signature: Some("fn run()".into()),
        language: Some("rust".into()),
    });
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::main".into(),
        label: "main".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 1,
        end_line: 2,
        signature: Some("fn main()".into()),
        language: Some("rust".into()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "src/lib.rs::main".into(),
        dst: "src/lib.rs::run".into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("src/lib.rs".into()),
        line: 2,
    });
    let unresolved = vec![karta_index::UnresolvedRef {
        scope: Default::default(),
        provenance: Default::default(),
        src: "src/lib.rs::run".into(),
        relation: Relation::Calls,
        name: "missing_fn".into(),
        qualifier: String::new(),
        method_owner: None,
        file: "src/lib.rs".into(),
        line: 9,
    }];
    let root = karta_index::display_path(&std::fs::canonicalize(dir.path()).unwrap());
    let graph_path = dir.path().join(".karta/graph.json");
    std::fs::create_dir_all(graph_path.parent().unwrap()).unwrap();
    GraphFile::from_parts(&graph, &root, unresolved.clone())
        .with_dropped(unresolved)
        .save_atomic(&graph_path)
        .unwrap();
    (dir, GraphService::open(&graph_path).unwrap())
}

#[test]
fn envelope_reports_freshness_and_stale_counts() {
    let (dir, service) = unbaked_service();
    let status = call(&service, "status", &json!({})).unwrap();
    let parsed: Value = serde_json::from_str(&text(&status)).unwrap();
    assert_eq!(parsed["freshness"]["state"], "ready", "{parsed}");
    assert_eq!(parsed["freshness"]["stale_changed"], 0);
    assert_eq!(parsed["freshness"]["stale_removed"], 0);

    // 源码变化后同一个信封要翻成 stale,并给出变更/删除计数。
    std::fs::write(
        dir.path().join("app.py"),
        "def run():\n    pass\n\ndef added():\n    pass\n",
    )
    .unwrap();
    service.refresh_stale();
    // 空 registry 只产文件节点:这里以文件为目标,验证信封与查询结果无关。
    let callers = callers_tool(&service, json!({ "symbol": "app.py" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&callers)).unwrap();
    assert_eq!(parsed["freshness"]["state"], "stale", "{parsed}");
    assert!(
        parsed["freshness"]["stale_changed"].as_u64().unwrap_or(0) >= 1,
        "{parsed}"
    );

    // 视图类工具也要带信封。
    let arch = call(&service, "architecture", &json!({ "limit": 5 })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&arch)).unwrap();
    assert_eq!(parsed["freshness"]["state"], "stale");
    assert!(parsed["freshness"].get("stale_removed").is_some());
}

#[test]
fn zero_callers_emits_blindspot_warning() {
    // `runner` 没有任何调用方:静态零调用方不能被读成"可以安全删除"。
    let callers = callers_tool(&service(), json!({ "symbol": "src/lib.rs::runner" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&callers)).unwrap();
    assert_eq!(callers["isError"], false);
    assert_eq!(parsed["sites"].as_array().map(Vec::len), Some(0));
    assert!(
        parsed["blindspot_warning"]
            .as_str()
            .is_some_and(|warning| warning.contains("不构成可安全删除的充分证明")),
        "{parsed}"
    );

    let context = call(
        &service(),
        "symbol_context",
        &json!({ "symbol": "src/lib.rs::runner" }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&context)).unwrap();
    assert!(parsed["blindspot_warning"].is_string(), "{parsed}");
    // 有调用方的符号不应被误挂盲区警示。
    let run = callers_tool(&service(), json!({ "symbol": "run" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&run)).unwrap();
    assert!(parsed.get("blindspot_warning").is_none(), "{parsed}");
}

#[test]
fn detailed_format_includes_end_line_and_unresolved_refs() {
    let (_dir, service) = service_with_unresolved();
    let concise = call(&service, "symbol_context", &json!({ "symbol": "run" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&concise)).unwrap();
    assert!(
        parsed.get("unresolved_refs").is_none(),
        "concise 默认不膨胀: {parsed}"
    );
    assert_eq!(parsed["inbound"][0]["label"], "main");
    assert!(parsed["inbound"][0].get("end_line").is_none());

    let detailed = call(
        &service,
        "symbol_context",
        &json!({ "symbol": "run", "format": "detailed" }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&detailed)).unwrap();
    assert_eq!(parsed["inbound"][0]["end_line"], 2, "{parsed}");
    assert_eq!(parsed["inbound"][0]["language"], "rust", "{parsed}");
    assert_eq!(
        parsed["unresolved_refs"][0]["name"], "missing_fn",
        "{parsed}"
    );
    assert_eq!(parsed["unresolved_refs"][0]["line"], 9);

    // walk 系列同样支持 detailed,并且只认这两个取值。
    let walk = callers_tool(&service, json!({ "symbol": "run", "format": "detailed" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&walk)).unwrap();
    assert_eq!(parsed["sites"][0]["end_line"], 2, "{parsed}");
    assert!(parsed["unresolved_refs"].is_array(), "{parsed}");

    let error = callers_tool(&service, json!({ "symbol": "run", "format": "xml" }))
        .expect_err("未知粒度要报参数错误");
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert!(error.message.contains("concise"), "{}", error.message);
}

#[test]
fn callers_prioritizes_production_over_tests() {
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/lib.rs"));
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::run".into(),
        label: "run".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 3,
        end_line: 4,
        signature: Some("fn run()".into()),
        language: Some("rust".into()),
    });
    // 测试文件按文件名排在前面:不排序的话它会先出现。
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "a/check_test.rs::check".into(),
        label: "check".into(),
        kind: NodeKind::Function,
        file: "a/check_test.rs".into(),
        line: 5,
        end_line: 6,
        signature: Some("fn check()".into()),
        language: Some("rust".into()),
    });
    // Rust 同文件内联单测:只有按真实节点 ID 判定才能认出 `::tests::`。
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/lib.rs::tests::case".into(),
        label: "case".into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 20,
        end_line: 21,
        signature: Some("fn case()".into()),
        language: Some("rust".into()),
    });
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "z/app.rs::handler".into(),
        label: "handler".into(),
        kind: NodeKind::Function,
        file: "z/app.rs".into(),
        line: 40,
        end_line: 41,
        signature: Some("fn handler()".into()),
        language: Some("rust".into()),
    });
    for (src, file, line) in [
        ("a/check_test.rs::check", "a/check_test.rs", 1u32),
        ("z/app.rs::handler", "z/app.rs", 40u32),
        ("src/lib.rs::tests::case", "src/lib.rs", 22u32),
    ] {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.into(),
            dst: "src/lib.rs::run".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(file.into()),
            line,
        });
    }
    let service = GraphService::from_graph(graph, "/repo");
    let result = callers_tool(&service, json!({ "symbol": "src/lib.rs::run" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&result)).unwrap();
    let labels: Vec<&str> = parsed["sites"]
        .as_array()
        .map(|sites| {
            sites
                .iter()
                .filter_map(|site| site["label"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        labels,
        vec!["handler", "check", "case"],
        "生产代码调用方必须排在测试之前(含同文件内联 #[cfg(test)] mod tests)"
    );

    // impact 同一口径。
    let impact = call(&service, "impact", &json!({ "target": "src/lib.rs::run" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&impact)).unwrap();
    let labels: Vec<&str> = parsed["sites"]
        .as_array()
        .map(|sites| {
            sites
                .iter()
                .filter_map(|site| site["label"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(labels, vec!["handler", "check", "case"]);
}

#[test]
fn architecture_proposed_reports_verdict_and_bridges() {
    let directory = tempfile::tempdir().unwrap();
    // web 只能经 bridge 访问 core;web → core 被 forbid 明确禁止。
    std::fs::write(
        directory.path().join("karta.arch.toml"),
        r#"
version = 2
mode = "allowlist"
[domains.web]
include_globs = ["web/**"]
allowed_dependencies = ["bridge"]
[domains.core]
include_globs = ["core/**"]
[domains.bridge]
include_globs = ["bridge/**"]
allowed_dependencies = ["core"]
[[forbid]]
from = "web"
to = "core"
relations = ["calls"]
reason = "前端不得直接调用核心"
"#,
    )
    .unwrap();
    let root = karta_index::display_path(&std::fs::canonicalize(directory.path()).unwrap());
    let mut graph = Graph::new();
    for file in ["web/src/app.ts", "core/src/lib.rs", "bridge/src/lib.rs"] {
        graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
    }
    // 现状:core → web 已存在,所以"拟议 web → core"会闭合成环。
    for (id, label, file, line) in [
        ("web/src/app.ts::caller", "caller", "web/src/app.ts", 2u32),
        ("core/src/lib.rs::run", "run", "core/src/lib.rs", 2),
        ("bridge/src/lib.rs::hop", "hop", "bridge/src/lib.rs", 2),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.into(),
            kind: NodeKind::Function,
            file: file.into(),
            line,
            end_line: line + 1,
            signature: Some(format!("fn {label}()")),
            language: Some("rust".into()),
        });
    }
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: "core/src/lib.rs::run".into(),
        dst: "web/src/app.ts::caller".into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("core/src/lib.rs".into()),
        line: 5,
    });
    let service = GraphService::from_graph(graph, root);

    // 1) 合法:web → bridge。
    let allowed = check_call(
        &service,
        json!({ "mode": "proposed", "from": "web", "to": "bridge" }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&allowed)).unwrap();
    assert_eq!(parsed["mode"], "proposed");
    assert_eq!(parsed["configured"], true);
    assert_eq!(parsed["verdict"], "allowed", "{parsed}");
    assert_eq!(parsed["from_module"], "web");
    assert_eq!(parsed["to_module"], "bridge");
    assert!(parsed["freshness"].is_object(), "视图工具也要带信封");

    // 2) 被 forbid 拒绝 + 推荐合法中转 bridge。
    let denied = check_call(
        &service,
        json!({ "mode": "proposed", "from": "web", "to": "core", "relation": "calls" }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&denied)).unwrap();
    assert_eq!(parsed["verdict"], "denied_by_forbid", "{parsed}");
    assert_eq!(parsed["reason"], "前端不得直接调用核心");
    assert_eq!(parsed["suggested_bridges"][0], "bridge", "{parsed}");
    // 现有 core → web 边让这条拟议成环。
    assert_eq!(parsed["creates_module_cycle"], true, "{parsed}");

    // 3) 文件路径入参同样可用;未命中模块时给出引导而不是 isError。
    let by_file = check_call(
        &service,
        json!({ "mode": "proposed", "from": "web/src/app.ts", "to": "nonexistent/x.rs" }),
    )
    .unwrap();
    let parsed: Value = serde_json::from_str(&text(&by_file)).unwrap();
    assert_eq!(parsed["verdict"], "unmapped_endpoint", "{parsed}");
    assert_eq!(by_file["isError"], false);

    // 4) 未知关系名直接报参数错误。
    let bad = check_call(
        &service,
        json!({ "mode": "proposed", "from": "web", "to": "bridge", "relation": "teleports" }),
    )
    .expect_err("未知关系应报错");
    assert_eq!(bad.code, "INVALID_ARGUMENT");

    // 5) 未配置规则文件:isError=false + configured=false 引导。
    let bare = GraphService::from_graph(Graph::new(), "/repo-without-spec");
    let unconfigured = check_call(
        &bare,
        json!({ "mode": "proposed", "from": "web", "to": "core" }),
    )
    .unwrap();
    assert_eq!(unconfigured["isError"], false);
    let parsed: Value = serde_json::from_str(&text(&unconfigured)).unwrap();
    assert_eq!(parsed["configured"], false, "{parsed}");
    assert!(
        parsed["hints"]
            .as_array()
            .is_some_and(|hints| hints.iter().any(|hint| hint
                .as_str()
                .is_some_and(|text| text.contains("karta arch init")))),
        "{parsed}"
    );
}

/// 结果里的 `note` / `notes` 原文(按出现顺序)。
fn notes_of(parsed: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(note) = parsed.get("note").and_then(Value::as_str) {
        notes.push(note.to_string());
    }
    if let Some(list) = parsed.get("notes").and_then(Value::as_array) {
        notes.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
    }
    notes
}

#[test]
fn envelope_does_not_broadcast_uncovered_language_on_non_empty_results() {
    let (dir, service) = unbaked_service();
    // 非空结果:不该带「空结果」语言覆盖率提示(本仓 python 0/1 与这次查询无关)。
    let arch = call(&service, "architecture", &json!({ "limit": 5 })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&arch)).unwrap();
    assert!(parsed["freshness"].is_object(), "{parsed}");
    assert!(
        notes_of(&parsed)
            .iter()
            .all(|note| !note.contains("空结果")),
        "非空结果不该广播语言覆盖率缺口: {parsed}"
    );

    // 索引过期时仍必须提醒。
    std::fs::write(
        dir.path().join("app.py"),
        "def run():\n    pass\n\ndef more():\n    pass\n",
    )
    .unwrap();
    service.refresh_stale();
    let arch = call(&service, "architecture", &json!({ "limit": 5 })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&arch)).unwrap();
    let notes = notes_of(&parsed);
    assert!(
        notes.iter().any(|note| note.contains("索引已过期")),
        "过期提醒不能一起被过滤掉: {parsed}"
    );
    assert!(
        notes.iter().all(|note| !note.contains("空结果")),
        "过期 + 非空也不能带覆盖率噪声: {parsed}"
    );

    // 真的空结果才提示覆盖率缺口。
    let empty = callers_tool(&service, json!({ "symbol": "app.py" })).unwrap();
    let parsed: Value = serde_json::from_str(&text(&empty)).unwrap();
    assert!(
        notes_of(&parsed).iter().any(|note| note.contains("空结果")),
        "空结果应说明未覆盖语言: {parsed}"
    );
}

// ---------------------------------------------------------------------------
// 读屏障 / 同步器 / 同代快照回归
// ---------------------------------------------------------------------------

/// 起一个注入了假同步器的服务;返回 `(服务, 假同步器)`。
fn synchronized_service() -> (
    Arc<GraphService>,
    Arc<crate::service::test_support::FakeSynchronizer>,
) {
    let service = Arc::new(service());
    let fake = Arc::new(crate::service::test_support::FakeSynchronizer::default());
    fake.attach(&service);
    service.set_synchronizer(fake.clone());
    (service, fake)
}

fn json_of(result: &Value) -> Value {
    serde_json::from_str(&text(result)).expect("工具结果是 JSON 文本")
}

#[test]
fn sync_barrier_runs_before_every_query_and_collects_only_explicit_paths() {
    let (service, fake) = synchronized_service();

    // 一次 impact:targets 里既有路径样取值(含节点 ID)也有符号名。
    let result = call(
        &service,
        "impact",
        &json!({
            "targets": ["src/lib.rs::run", "src/lib.rs", "run"],
            "changed_files": ["crates/karta-mcp/src/tools.rs"],
        }),
    )
    .unwrap();
    assert_eq!(result["isError"], false);

    // 再查两次:每次查询都必须先过屏障。
    call(&service, "find_symbol", &json!({ "query": "run" })).unwrap();
    call(&service, "status", &json!({})).unwrap();

    let hints = fake.hints();
    assert_eq!(hints.len(), 3, "除 refresh 外每个查询都要过屏障");
    let first = &hints[0];
    assert_eq!(first.mode, SyncMode::Auto, "缺省是 auto");
    assert_eq!(
        first.target_paths,
        vec!["src/lib.rs".to_string()],
        "只收显式路径样参数:节点 ID 只留文件部分,符号名 `run` 不能当路径"
    );
    assert_eq!(
        first.changed_paths,
        vec!["crates/karta-mcp/src/tools.rs".to_string()],
        "changed_files 是显式写入声明,必须与普通路径 hint 分开"
    );
    assert!(hints[1].target_paths.is_empty());
    assert!(hints[1].changed_paths.is_empty());
    assert!(hints[2].target_paths.is_empty());
    assert!(hints[2].changed_paths.is_empty());
}

/// 符号类工具的位置参数既可能是符号名也可能是路径:`src/lib.rs` / `file::symbol`
/// 要进 `target_paths`,纯符号名(`run`)不能进(否则同步器会去 stat 不存在的路径)。
#[test]
fn symbol_arguments_enter_target_paths_only_when_they_look_like_paths() {
    let (service, fake) = synchronized_service();

    // `find_symbol.query` 也可以直接写文件路径。
    let _ = call(&service, "find_symbol", &json!({ "query": "src/lib.rs" }));
    // 带 `::` 的节点 ID:只留文件部分。
    let _ = callers_tool(&service, json!({ "symbol": "src/lib.rs::run" }));
    let _ = callees_tool(&service, json!({ "symbol": "src/main.ts" }));
    let _ = call(&service, "symbol_context", &json!({ "symbol": "run" }));
    // `entry_flow.entry` 接受"任意函数/方法、端点、路径":路径样才收。
    let _ = call(
        &service,
        "entry_flow",
        &json!({ "entry": "src/handlers.rs::list" }),
    );
    // HTTP 路由前缀不是源码路径,绝不能被当成 hint 路径。
    let _ = call(
        &service,
        "query_contracts",
        &json!({ "path_prefix": "/api/", "scope": "crates/karta-mcp" }),
    );

    let hints = fake.hints();
    assert_eq!(hints.len(), 6);
    assert_eq!(hints[0].target_paths, vec!["src/lib.rs".to_string()]);
    assert_eq!(hints[1].target_paths, vec!["src/lib.rs".to_string()]);
    assert_eq!(hints[2].target_paths, vec!["src/main.ts".to_string()]);
    assert!(
        hints[3].target_paths.is_empty(),
        "纯符号名 `run` 不是路径: {:?}",
        hints[3].target_paths
    );
    assert_eq!(hints[4].target_paths, vec!["src/handlers.rs".to_string()]);
    assert_eq!(
        hints[5].target_paths,
        vec!["crates/karta-mcp".to_string()],
        "只有 scope 是路径;path_prefix(/api/)不能被当源码路径"
    );
    assert!(hints.iter().all(|hint| hint.changed_paths.is_empty()));
}

#[test]
fn sync_modes_reach_the_synchronizer_except_snapshot() {
    let (service, fake) = synchronized_service();

    call(
        &service,
        "find_symbol",
        &json!({ "query": "run", "sync_mode": "strict" }),
    )
    .unwrap();
    call(&service, "find_symbol", &json!({ "query": "run" })).unwrap();
    // Snapshot:一次同步都不该发生。
    let snapshot_before = fake.hint_count();
    call(
        &service,
        "find_symbol",
        &json!({ "query": "run", "sync_mode": "snapshot" }),
    )
    .unwrap();

    let hints = fake.hints();
    assert_eq!(hints.len(), snapshot_before, "Snapshot 必须跳过同步");
    assert_eq!(hints[0].mode, SyncMode::Strict);
    assert_eq!(hints[1].mode, SyncMode::Auto);

    // 非法取值要报参数错误,且不触发同步。
    let error = call(
        &service,
        "find_symbol",
        &json!({ "query": "run", "sync_mode": "turbo" }),
    )
    .expect_err("未知 sync_mode 必须拒绝");
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert_eq!(fake.hint_count(), hints.len(), "校验失败不该触发同步");
}

#[test]
fn status_refresh_forces_the_synchronizer_and_never_falls_back_to_disk_reload() {
    let (service, fake) = synchronized_service();
    let result = refresh_call(&service, json!({})).unwrap();
    let parsed = json_of(&result);
    assert_eq!(fake.forces(), 1, "有同步器时必须 force_refresh");
    assert_eq!(fake.hint_count(), 0, "refresh 不走读前屏障");
    assert_eq!(parsed["freshness"]["sync_mode"], "strict");
    assert_eq!(parsed["freshness"]["sync_ms"], 11);
    assert_eq!(parsed["freshness"]["parsed_files"], 3);
    assert_eq!(parsed["freshness"]["fallback_full_rescan"], true);
    assert_eq!(parsed["freshness"]["state"], "ready");
    // `sync_mode` 在 refresh 上只校验取值,不改变行为。
    let error = refresh_call(&service, json!({ "sync_mode": "nope" }))
        .expect_err("refresh 也要校验 sync_mode 取值");
    assert_eq!(error.code, "INVALID_ARGUMENT");
}

#[test]
fn synchronizer_published_snapshot_is_visible_in_the_same_query() {
    let (service, fake) = synchronized_service();
    // 同步器发布一代带 `synchronized_fn` 的图:本次查询必须直接看到它。
    fake.publish_on_sync(crate::service::test_support::generation_fixture(4));

    let result = call(&service, "find_symbol", &json!({ "query": "synchronized" })).unwrap();
    let parsed = json_of(&result);
    assert_eq!(parsed["freshness"]["state"], "ready");
    assert_eq!(
        parsed["freshness"]["generation"], 2,
        "同步器发布的是第 2 代"
    );
    assert_eq!(parsed["freshness"]["sync_ms"], 7);
}

#[test]
fn sync_failure_degrades_freshness_but_keeps_answers_queryable() {
    let (service, fake) = synchronized_service();
    fake.set_fail(true);

    let result = call(&service, "find_symbol", &json!({ "query": "run" })).unwrap();
    let parsed = json_of(&result);
    assert_eq!(result["isError"], false, "同步失败不能让查询失败");
    assert!(
        parsed["hits"]
            .as_array()
            .is_some_and(|hits| !hits.is_empty()),
        "旧图仍要能回答: {parsed}"
    );
    assert_eq!(parsed["freshness"]["state"], "stale", "失败不能伪 ready");
    assert!(
        parsed["freshness"]["degraded_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("模拟错误")),
        "{parsed}"
    );

    // status 也要诚实:同一次调用里的状态同样标 stale。
    let status = json_of(&call(&service, "status", &json!({})).unwrap());
    assert_eq!(status["freshness"]["state"], "stale");
    assert_eq!(status["state"], "ready", "图本身仍是 ready,只是同步降级");
}

#[test]
fn snapshot_mode_reads_the_current_generation_without_syncing() {
    let (service, fake) = synchronized_service();
    fake.set_fail(true);
    let result = call(
        &service,
        "find_symbol",
        &json!({ "query": "run", "sync_mode": "snapshot" }),
    )
    .unwrap();
    let parsed = json_of(&result);
    assert_eq!(fake.hint_count(), 0);
    // 没有同步 → 没有降级原因;模式如实回显。
    assert_eq!(parsed["freshness"]["state"], "ready");
    assert_eq!(parsed["freshness"]["sync_mode"], "snapshot");
    assert!(
        parsed["freshness"].get("degraded_reason").is_none(),
        "没降级就不带 degraded_reason(协议里的可选项)"
    );
}

#[test]
fn freshness_carries_generation_sync_and_mode_fields() {
    let result = call(&service(), "status", &json!({"operation": "stats"})).unwrap();
    let freshness = &json_of(&result)["freshness"];
    for key in [
        "state",
        "stale_changed",
        "stale_removed",
        "generation",
        "sync_mode",
        "sync_ms",
        "parsed_files",
        "removed_files",
        "fallback_full_rescan",
    ] {
        assert!(
            freshness.get(key).is_some(),
            "freshness 缺字段 {key}: {freshness}"
        );
    }
    assert_eq!(freshness["sync_mode"], "auto");
    assert_eq!(
        freshness["generation"], 1,
        "纯静态图从第 1 代开始且不伪造同步"
    );
}

#[test]
fn every_tool_schema_accepts_sync_mode_and_changed_files() {
    let definitions = definitions();
    for tool in definitions.as_array().into_iter().flatten() {
        let name = tool["name"].as_str().unwrap_or_default();
        let properties = &tool["inputSchema"]["properties"];
        assert_eq!(
            properties["sync_mode"]["enum"],
            json!(["auto", "strict", "snapshot"]),
            "{name} 应接受 sync_mode"
        );
        assert_eq!(
            properties["changed_files"]["type"], "array",
            "{name} 应接受 changed_files"
        );
        // `check_arguments` 不拒绝这两个参数(包括 refresh)。
        let args = json!({ "sync_mode": "auto", "changed_files": ["src/lib.rs"] });
        let accepted = check_arguments(name, &args);
        assert!(accepted.is_ok(), "{name}: {accepted:?}");
    }
}

/// 回归:一次工具调用里的图、清单统计、未解析盲区与 `freshness` 必须同代。
///
/// 后台线程持续发布新代,读者只通过 `tools::call` 观察;撕裂实现会在
/// 「文件数 / 清单时间戳 / dropped 条数 / generation 奇偶」之间露馅。
#[test]
fn concurrent_publish_never_tears_a_tool_response() {
    use crate::service::test_support::generation_fixture;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SMALL: usize = 300;
    const LARGE: usize = 500;

    let service = Arc::new(GraphService::from_graph(Graph::new(), "/repo"));
    let small = generation_fixture(SMALL);
    let large = generation_fixture(LARGE);
    // 偶数代 = SMALL,奇数代 = LARGE(初始快照是第 1 代,没有图)。
    service.publish_snapshot(
        "/repo",
        Some(Arc::clone(&small.0)),
        Some(Arc::clone(&small.1)),
        small.2.clone(),
        crate::service::SyncTelemetry::default(),
    );

    let stop = Arc::new(AtomicBool::new(false));
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let writer = {
        let service = Arc::clone(&service);
        let stop = Arc::clone(&stop);
        let writes = Arc::clone(&writes);
        let small = small.clone();
        let large = large.clone();
        std::thread::spawn(move || {
            let mut use_large = true;
            while !stop.load(Ordering::Relaxed) {
                let (graph, manifest, dropped) = if use_large { &large } else { &small };
                use_large = !use_large;
                service.publish_snapshot(
                    "/repo",
                    Some(Arc::clone(graph)),
                    Some(Arc::clone(manifest)),
                    dropped.clone(),
                    crate::service::SyncTelemetry::default(),
                );
                writes.fetch_add(1, Ordering::Relaxed);
            }
        })
    };

    let mut readers = Vec::new();
    for _ in 0..3 {
        let service = Arc::clone(&service);
        readers.push(std::thread::spawn(move || {
            for _ in 0..120 {
                // status:文件数(图)、清单时间戳与 generation 必须同代。
                let status = json_of(&call(&service, "status", &json!({})).unwrap());
                let files = status["files"].as_u64().unwrap_or_default();
                let generation = status["freshness"]["generation"]
                    .as_u64()
                    .unwrap_or_default();
                assert_eq!(
                    status["generated_at_ms"].as_u64().unwrap_or_default(),
                    files,
                    "status 跨代撕裂: {status}"
                );
                let expected = if generation.is_multiple_of(2) {
                    SMALL
                } else {
                    LARGE
                };
                assert_eq!(
                    files, expected as u64,
                    "status 的图与 generation 不符: {status}"
                );

                // symbol_context:dropped 条数(未解析盲区)与 generation 同代。
                let context = json_of(
                    &call(
                        &service,
                        "symbol_context",
                        &json!({ "symbol": "src/lib.rs::run" }),
                    )
                    .unwrap(),
                );
                let generation = context["freshness"]["generation"]
                    .as_u64()
                    .unwrap_or_default();
                let count = context["unresolved_in_file"]["count"]
                    .as_u64()
                    .unwrap_or_default();
                let expected = if generation.is_multiple_of(2) {
                    SMALL
                } else {
                    LARGE
                };
                assert_eq!(
                    count, expected as u64,
                    "unresolved_in_file 与 generation 不符: gen={generation}"
                );
            }
        }));
    }
    for reader in readers {
        reader.join().expect("读者线程");
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().expect("写者线程");
    assert!(
        writes.load(Ordering::Relaxed) > 100,
        "写者必须真的在查询途中发布过一批新代"
    );
}

/// 回归(确定性):`QueryContext` 一旦建立,后续发布不会污染本次调用的任何字段。
#[test]
fn query_context_keeps_one_generation_when_a_new_one_is_published() {
    use crate::service::test_support::generation_fixture;

    let first = generation_fixture(5);
    let second = generation_fixture(9);
    let service = GraphService::from_graph(Graph::new(), "/repo");
    service.publish_snapshot(
        "/repo",
        Some(Arc::clone(&first.0)),
        Some(Arc::clone(&first.1)),
        first.2.clone(),
        crate::service::SyncTelemetry::default(),
    );

    // 屏障后的唯一快照克隆。
    let qctx = qctx(&service);
    let generation = qctx.snapshot().generation;
    let graph_files = graph(&qctx).unwrap().stats().files;
    let dropped = qctx.unresolved_in_file("src/lib.rs").len();
    let status_files = qctx.status().index.files;

    // 中途发布一代完全不同的数据(模拟后台同步)。
    service.publish_snapshot(
        "/repo",
        Some(second.0),
        Some(second.1),
        second.2,
        crate::service::SyncTelemetry::default(),
    );
    assert_eq!(service.snapshot().generation, generation + 1, "服务已换代");

    // 上下文里的每项数据仍出自旧代。
    assert_eq!(qctx.snapshot().generation, generation);
    assert_eq!(graph(&qctx).unwrap().stats().files, graph_files);
    assert_eq!(qctx.unresolved_in_file("src/lib.rs").len(), dropped);
    assert_eq!(qctx.status().index.files, status_files);
    assert_eq!(qctx.status().generation, generation);
    assert_eq!(qctx.status().last_sync.generation, generation);

    let mut payload = json!({ "hits": [] });
    attach_envelope(
        &qctx,
        &mut payload,
        EnvelopeContext {
            zero_callers: false,
            target_file: Some("src/lib.rs"),
            target_lang: None,
        },
    );
    assert_eq!(payload["freshness"]["generation"], generation);
    assert_eq!(payload["unresolved_in_file"], dropped);
    assert_eq!(
        payload["freshness"]["state"], "ready",
        "旧代自己是干净的就算 ready"
    );
}

// ---------------------------------------------------------------------------
// H9 / M7:公共边界(未知工具、路径规范化、参数类型、tools/list 描述)
// ---------------------------------------------------------------------------

/// M7 回归:未知工具必须在**任何**同步/全扫之前被拒绝。
#[test]
fn unknown_tool_is_rejected_before_any_sync_or_scan() {
    let (service, fake) = synchronized_service();
    for args in [json!({}), json!({ "sync_mode": "strict" })] {
        let error = call(&service, "no_such_tool", &args).expect_err("未知工具必须报错");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{error:?}");
        assert!(error.message.contains("未知工具"), "{error:?}");
        assert!(
            error.message.contains("find_symbol"),
            "要给出可用工具清单: {error:?}"
        );
    }
    assert_eq!(fake.hint_count(), 0, "未知工具绝不能触发读屏障同步");
    assert_eq!(fake.forces(), 0, "未知工具绝不能触发强制全扫");
}

/// H9 回归:绝对路径、盘符与 `..` 穿越在 MCP 边界就被拒绝,不透传给宿主同步器。
#[test]
fn path_arguments_reject_absolute_drive_and_parent_dir_escapes() {
    let (service, fake) = synchronized_service();
    for bad in [
        "../etc/passwd",
        "../../etc/passwd",
        "/etc/passwd",
        "C:/Windows/System32/config.rs",
        "c:relative.rs",
        r"\server\share\a.rs",
        "src/../../outside.rs",
        "./../outside.rs",
        "src/foo/..",
    ] {
        let error =
            call(&service, "impact", &json!({ "targets": [bad] })).expect_err("逃逸路径必须拒绝");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{bad}: {error:?}");

        let error = call(
            &service,
            "find_symbol",
            &json!({ "query": "run", "changed_files": [bad] }),
        )
        .expect_err("changed_files 里的逃逸路径必须拒绝");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{bad}: {error:?}");
    }
    assert_eq!(fake.hint_count(), 0, "非法路径不该触发任何同步");
}

/// H9 回归:`file:` 规范节点 ID 必须剥离前缀后进 hint(否则含 `:` 会被宿主静默丢弃)。
#[test]
fn file_scheme_node_ids_enter_hints_as_relative_paths() {
    let (service, fake) = synchronized_service();
    call(
        &service,
        "impact",
        &json!({ "targets": ["file:src/lib.rs"] }),
    )
    .expect("impact 可用");
    callers_tool(&service, json!({ "symbol": "file:src/lib.rs" })).expect("callers 可用");

    let hints = fake.hints();
    assert_eq!(hints.len(), 2);
    assert_eq!(
        hints[0].target_paths,
        vec!["src/lib.rs".to_string()],
        "`file:` 前缀必须剥离后才交给同步器"
    );
    assert_eq!(hints[1].target_paths, vec!["src/lib.rs".to_string()]);
}

/// M7 回归:视图类工具的路径样参数也要参与 L0 核验(只收路径样取值)。
#[test]
fn view_path_arguments_feed_the_barrier() {
    let (service, fake) = synchronized_service();
    let _ = call(
        &service,
        "architecture",
        &json!({
            "src": "crates/a/src/lib.rs",
            "dst": "crates/b/src/lib.rs",
            "expanded": ["crates/c"],
        }),
    );
    let _ = call(
        &service,
        "entry_flow",
        &json!({ "expanded": ["src/lib.rs::run"] }),
    );

    let hints = fake.hints();
    assert_eq!(hints.len(), 2);
    assert_eq!(
        hints[0].target_paths,
        vec![
            "crates/a/src/lib.rs".to_string(),
            "crates/b/src/lib.rs".to_string(),
            "crates/c".to_string()
        ],
        "architecture.src/dst/expanded 都要收"
    );
    assert_eq!(
        hints[1].target_paths,
        vec!["src/lib.rs".to_string()],
        "entry_flow.expanded 里的节点 ID 只留文件部分"
    );
}

/// H9 回归:`refresh` 的 `changed_files` 类型非法必须报 INVALID_ARGUMENT,不能静默成功。
#[test]
fn status_refresh_rejects_malformed_changed_files_instead_of_silently_succeeding() {
    let (service, fake) = synchronized_service();
    for args in [
        json!({ "changed_files": 123 }),
        json!({ "changed_files": true }),
        json!({ "changed_files": { "path": "src/lib.rs" } }),
        json!({ "changed_files": ["src/lib.rs", 7] }),
    ] {
        let error = refresh_call(&service, args.clone()).expect_err("非法 changed_files 必须报错");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{args}: {error:?}");
    }
    assert_eq!(fake.forces(), 0, "参数非法不该触发强制同步");

    // 合法形态仍然可用:`refresh` 只校验类型,取值不参与核验。
    let result =
        refresh_call(&service, json!({ "changed_files": "src/lib.rs" })).expect("refresh 应当可用");
    assert_eq!(result["isError"], false);
    assert_eq!(fake.forces(), 1);
}

/// M8 回归:`tools/list` 的 `refresh` 描述与实际行为一致,注入参数描述不再声称生效。
#[test]
fn tool_list_descriptions_match_the_real_sync_semantics() {
    let definitions = definitions();
    let find = |name: &str| -> Value {
        definitions
            .as_array()
            .and_then(|all| all.iter().find(|tool| tool["name"] == name))
            .cloned()
            .unwrap_or_else(|| panic!("缺少工具定义: {name}"))
    };
    let refresh = find("status");
    let description = refresh["description"].as_str().unwrap_or_default();
    assert!(
        !description.contains("从磁盘重新加载"),
        "refresh 描述不能还是旧的「从磁盘重新加载」: {description}"
    );
    assert!(description.contains("强制"), "{description}");

    let sync_mode = refresh["inputSchema"]["properties"]["sync_mode"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        sync_mode.contains("operation=refresh") && sync_mode.contains("强制"),
        "refresh 的 sync_mode 只校验取值,描述必须说清: {sync_mode}"
    );
    let changed_files = refresh["inputSchema"]["properties"]["changed_files"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        changed_files.contains("只校验类型"),
        "refresh 的 changed_files 不参与核验,描述必须说清: {changed_files}"
    );

    // 其它工具仍然是真正的读前屏障语义。
    let find_symbol = find("find_symbol");
    let sync_mode = find_symbol["inputSchema"]["properties"]["sync_mode"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(sync_mode.contains("读前同步档位"), "{sync_mode}");
    let changed_files = find_symbol["inputSchema"]["properties"]["changed_files"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(changed_files.contains("绝对路径"), "{changed_files}");
}

/// 分发校验清单与 `tools/list` 的声明顺序必须一一对应。
#[test]
fn tool_names_match_tool_list_order() {
    let names: Vec<String> = definitions()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str())
        .map(str::to_string)
        .collect();
    let expected: Vec<String> = TOOL_NAMES.iter().map(|name| name.to_string()).collect();
    assert_eq!(names, expected);
}

/// H8 回归(信封层):同步器连发两代却返回**旧代**遥测时,`freshness` 必须严格同代。
///
/// 断言三件事:代次等于最终返回的快照代次;`sync_ms`/`parsed_files`/`removed_files`
/// 与该快照的 `last_sync`(发布时的权威摘要)完全一致;绝不是旧遥测的数值。
#[test]
fn freshness_never_mixes_an_older_sync_summary_into_a_newer_generation() {
    use crate::service::test_support::{
        DoublePublishSynchronizer, FINAL_TELEMETRY, STALE_TELEMETRY, generation_fixture,
    };

    let service = Arc::new(service());
    let synchronizer = Arc::new(DoublePublishSynchronizer::default());
    synchronizer.attach(&service);
    synchronizer.script(generation_fixture(4), generation_fixture(5));
    service.set_synchronizer(synchronizer);

    let parsed = json_of(&call(&service, "status", &json!({})).expect("status 可用"));
    let snapshot = service.snapshot();

    assert_eq!(
        parsed["freshness"]["generation"].as_u64(),
        Some(snapshot.generation),
        "freshness 代次必须等于返回快照的代次: {parsed}"
    );
    assert_eq!(snapshot.generation, 3, "初始 1 代 + 同步器连发两代");
    assert_eq!(
        parsed["freshness"]["sync_ms"].as_u64(),
        Some(snapshot.last_sync.sync_ms),
        "sync_ms 必须与这一代的权威摘要一致: {parsed}"
    );
    assert_eq!(
        parsed["freshness"]["parsed_files"].as_u64(),
        Some(snapshot.last_sync.parsed_files as u64)
    );
    assert_eq!(
        parsed["freshness"]["removed_files"].as_u64(),
        Some(snapshot.last_sync.removed_files as u64)
    );
    assert_eq!(
        parsed["freshness"]["sync_ms"].as_u64(),
        Some(FINAL_TELEMETRY.2),
        "必须是最终那一代的摘要,不能是旧代的 {}ms",
        STALE_TELEMETRY.2
    );
    assert_eq!(parsed["freshness"]["parsed_files"], FINAL_TELEMETRY.0);
    assert_eq!(parsed["freshness"]["removed_files"], FINAL_TELEMETRY.1);
    // 状态体的 last_sync 与信封同源(不是旧代的)。
    assert_eq!(
        parsed["last_sync"]["sync_ms"].as_u64(),
        Some(FINAL_TELEMETRY.2)
    );
    assert_eq!(
        parsed["last_sync"]["generation"].as_u64(),
        Some(snapshot.generation)
    );
}

// ---------------------------------------------------------------------------
// R2-H1 / Low:严格路径键 vs 模糊符号/端点键
// ---------------------------------------------------------------------------

/// 带假同步器的业务流夹具(HTTP 端点标签就是 `/api/orders`)。
fn synchronized_flow_service() -> (
    Arc<GraphService>,
    Arc<crate::service::test_support::FakeSynchronizer>,
) {
    let service = Arc::new(flow_service());
    let fake = Arc::new(crate::service::test_support::FakeSynchronizer::default());
    fake.attach(&service);
    service.set_synchronizer(fake.clone());
    (service, fake)
}

/// R2-H1 回归:Karta 的 HTTP 端点标签本身以 `/` 开头(`/api/orders`),不是绝对路径。
///
/// `find_symbol.query`、`entry_flow.entry`、`callers`/`callees.symbol`、
/// `trace_path.from`/`to` 都接受"端点标签 / 节点 ID / 符号名 / 路径";把路由当逃逸路径
/// 拒绝会让这些**正常查询**整体失败(`INVALID_ARGUMENT`),宿主因此以为工具不可用。
#[test]
fn http_route_queries_are_not_rejected_as_absolute_paths() {
    let (service, fake) = synchronized_flow_service();

    // find_symbol:路由标签要能直接命中端点节点。
    let parsed = json_of(
        &call(&service, "find_symbol", &json!({ "query": "/api/orders" }))
            .expect("find_symbol 不能把 HTTP 路由当绝对路径拒绝"),
    );
    assert!(
        parsed["hits"].as_array().is_some_and(|hits| hits
            .iter()
            .any(|hit| hit["id"] == "endpoint:http:GET:/api/orders")),
        "路由应命中端点: {parsed}"
    );

    // entry_flow:路由本身就能当业务流入口。
    let parsed = json_of(
        &call(&service, "entry_flow", &json!({ "entry": "/api/orders" }))
            .expect("entry_flow 不能把 HTTP 路由当绝对路径拒绝"),
    );
    assert_eq!(
        parsed["entry"]["id"], "endpoint:http:GET:/api/orders",
        "{parsed}"
    );
    assert_eq!(parsed["entry"]["kind"], "api_endpoint", "{parsed}");

    // callers / callees:路由同样能当符号查。
    let parsed = json_of(
        &callers_tool(&service, json!({ "symbol": "/api/orders" }))
            .expect("callers 不能把 HTTP 路由当绝对路径拒绝"),
    );
    assert_eq!(
        parsed["target"], "endpoint:http:GET:/api/orders",
        "{parsed}"
    );
    let parsed = json_of(
        &callees_tool(&service, json!({ "symbol": "/api/orders" }))
            .expect("callees 不能把 HTTP 路由当绝对路径拒绝"),
    );
    assert_eq!(
        parsed["target"], "endpoint:http:GET:/api/orders",
        "{parsed}"
    );

    // trace_path:起点写路由、终点写源码节点都要能走通。
    let parsed = json_of(
        &call(
            &service,
            "trace_path",
            &json!({
                "from": "/api/orders",
                "to": "crates/api/src/handler.rs::load",
                "relations": ["handled_by", "calls"],
            }),
        )
        .expect("trace_path 不能把 HTTP 路由当绝对路径拒绝"),
    );
    assert!(
        parsed["paths"]
            .as_array()
            .is_some_and(|paths| !paths.is_empty()),
        "路由 → 处理函数 → 存取函数应有一条路径: {parsed}"
    );

    // 路由一律不进 hint;只有真正的源码路径(终点)进。
    let hints = fake.hints();
    assert_eq!(hints.len(), 5);
    for (index, hint) in hints.iter().take(4).enumerate() {
        assert!(
            hint.target_paths.is_empty(),
            "第 {index} 次查询的路由取值不是源码路径: {:?}",
            hint.target_paths
        );
    }
    assert_eq!(
        hints[4].target_paths,
        vec!["crates/api/src/handler.rs".to_string()],
        "终点是源码节点 ID,只留文件部分"
    );
    assert!(hints.iter().all(|hint| hint.changed_paths.is_empty()));
}

/// R2-H1 回归(hint 层):模糊符号/端点键遇到非源码路径形态一律**跳过**;
/// 同样取值放在严格路径键上仍然是 `INVALID_ARGUMENT`。
#[test]
fn fuzzy_symbol_keys_skip_non_path_values_while_strict_keys_still_reject() {
    let hint = query_sync_hint(&json!({
        "query": "/api/orders",
        "symbol": [
            "/api/orders",
            r"\\server\share\a.rs",
            "C:/Windows/a.rs",
            "c:relative.rs",
            "../../etc/passwd",
            "src/../../outside.rs",
            "run",
            "src/lib.rs",
        ],
        "entry": "/api/orders",
        "focus": "/api/orders",
        "from": "/api/orders",
        "to": "crates/api/src/handler.rs::load",
    }))
    .expect("模糊键里的路由/绝对路径只是'不是路径',绝不能中止工具调用");
    assert_eq!(
        hint.target_paths,
        vec![
            "src/lib.rs".to_string(),
            "crates/api/src/handler.rs".to_string()
        ],
        "只有真正的相对源码路径进 hint:路由/绝对路径/盘符/`..` 跳过,短符号 `run` 也跳过"
    );

    // 严格路径键:同样的逃逸形态必须报错(不能因为换了键就静默放过)。
    for args in [
        json!({ "targets": ["/api/orders"] }),
        json!({ "scope": "/api" }),
        json!({ "file": "/etc/passwd" }),
        json!({ "path": "C:/Windows/a.rs" }),
        json!({ "src": "../outside.rs" }),
        json!({ "dst": "./../outside.rs" }),
        json!({ "expanded": ["src/../../outside.rs"] }),
        json!({ "expand": r"crates/a,\\server\share" }),
    ] {
        let error = query_sync_hint(&args).expect_err("严格路径键必须拒绝逃逸路径");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{args}: {error:?}");
    }

    // 严格键上的普通相对路径照常进 hint。
    let hint = query_sync_hint(&json!({
        "target": "src/lib.rs",
        "targets": ["src/lib.rs::run", "run"],
        "scope": "crates/karta-mcp",
    }))
    .expect("普通相对路径可用");
    assert_eq!(
        hint.target_paths,
        vec!["crates/karta-mcp".to_string(), "src/lib.rs".to_string()],
        "相对路径按键顺序去重后进 hint,纯符号名 `run` 不进"
    );
}

/// R2-H1 回归:显式 `file:` 前缀在模糊键上仍是**严格**路径声明。
#[test]
fn file_scheme_prefix_in_symbol_keys_still_extracts_relative_paths() {
    let hint = query_sync_hint(&json!({ "symbol": "file:src/lib.rs" }))
        .expect("`file:` 前缀应被剥成相对路径");
    assert_eq!(hint.target_paths, vec!["src/lib.rs".to_string()]);

    let service = service();
    for bad in [
        "file:/etc/passwd",
        "file:../../etc/passwd",
        "file:C:/Windows/a.rs",
    ] {
        let error = query_sync_hint(&json!({ "query": bad }))
            .expect_err("`file:` 前缀下的逃逸路径必须拒绝");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{bad}: {error:?}");

        // 端到端一致:`callers.symbol` 走公共边界时也必须是硬错误,而不是静默查不到。
        let error = callers_tool(&service, json!({ "symbol": bad }))
            .expect_err("`file:` 前缀下的逃逸路径必须拒绝");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{bad}: {error:?}");
    }
}

/// Low 回归:`changed_files` 含 NUL(`\0`)必须报 `INVALID_ARGUMENT`,不能静默成功。
#[test]
fn changed_files_rejects_nul_bytes_instead_of_silently_succeeding() {
    let (service, fake) = synchronized_service();
    for changed in [
        json!(["src/lib.rs\u{0}"]),
        json!("src/\u{0}.rs"),
        json!(["src/ok.rs", "src/bad\u{0}.rs"]),
    ] {
        let error = call(
            &service,
            "find_symbol",
            &json!({ "query": "run", "changed_files": changed.clone() }),
        )
        .expect_err("changed_files 含 NUL 必须报错");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{changed}: {error:?}");

        // `refresh` 只校验类型/形态,同样不能把坏数据当成功。
        let error = refresh_call(&service, json!({ "changed_files": changed.clone() }))
            .expect_err("refresh 的 changed_files 含 NUL 也必须报错");
        assert_eq!(error.code, "INVALID_ARGUMENT", "{changed}: {error:?}");
    }
    assert_eq!(fake.hint_count(), 0, "坏参数不该触发读屏障同步");
    assert_eq!(fake.forces(), 0, "坏参数不该触发强制同步");

    let hint = query_sync_hint(&json!({ "changed_files": ["src/lib.rs", "Makefile"] }))
        .expect("合法 changed_files 仍可用");
    assert_eq!(
        hint.changed_paths,
        vec!["src/lib.rs".to_string(), "Makefile".to_string()],
        "没有后缀的写入也要原样收下"
    );

    // 契约文案也要如实:客户端能从 schema 看出 NUL 会被拒绝。
    let description = definitions()
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "find_symbol"))
        .and_then(|tool| tool["inputSchema"]["properties"]["changed_files"]["description"].as_str())
        .unwrap_or_default()
        .to_string();
    assert!(
        description.contains("NUL"),
        "changed_files 描述应说明含 NUL 的路径会被拒绝: {description}"
    );
}
