//! 组装层(`karta-cli`)的 MCP 制品注册与契约可见性集成测试。
//!
//! `karta-mcp` 只向下依赖 `karta-view`,不直接依赖 `karta-artifacts`;制品注册表由
//! 组装层 `karta-cli` 统一装配并用于建图,再交给 `GraphService` 消费。本文件包含:
//! - [`artifact_registry_is_the_shared_contract_and_data_extractor`] —注册名与认领口径;
//! - [`index_with_artifacts_makes_contracts_visible_to_graph_service`] —用
//!   `build_index_with_artifacts` + `karta_artifacts::registry()` 建索引,
//!   `GraphService` 能看到 `.proto` 端点;
//! - [`mcp_definitions_match_discovered_tool_contracts`] —真实 `tools.rs` 的
//!   `tools/list` 定义与 `ContractExtractor` 发现的 `endpoint:mcp:*` 一一对应。

use std::collections::BTreeSet;

use karta_artifacts::{ContractExtractor, registry};
use karta_index::{
    ArtifactExtractor, Extractor, ExtractorRegistry, IndexOptions, SourceFile,
    build_index_with_artifacts,
};
use karta_mcp::tools;
use karta_model::{Language, NodeKind};

const MCP_TOOLS_RS: &str = include_str!("../../karta-mcp/src/tools.rs");

#[test]
fn artifact_registry_is_the_shared_contract_and_data_extractor() {
    let registry = registry();
    assert_eq!(registry.len(), 3);
    assert_eq!(registry.names(), vec!["contracts", "data", "events"]);
    assert!(registry.artifact_for("proto/routes.proto").is_some());
    assert!(registry.artifact_for("openapi.json").is_some());
    let sql = registry
        .artifact_for("db/schema.sql")
        .expect("sql 归 data 提取器");
    assert_eq!(sql.0.name(), "data");
}

#[test]
fn index_with_artifacts_makes_contracts_visible_to_graph_service() {
    let dir = tempfile::tempdir().expect("临时目录");
    std::fs::create_dir_all(dir.path().join("proto")).expect("创建目录");
    std::fs::write(
        dir.path().join("proto/routes.proto"),
        "package demo;\nservice Api {\n  rpc Ping (Req) returns (Resp);\n}\n",
    )
    .expect("写入 proto");
    let options = IndexOptions {
        threads: 1,
        ..IndexOptions::default()
    };
    let (graph, manifest) =
        build_index_with_artifacts(dir.path(), &options, &ExtractorRegistry::new(), &registry())
            .expect("带制品索引");
    assert_eq!(
        manifest.extractor,
        "artifact:contracts,artifact:data,artifact:events"
    );
    let node = graph
        .nodes()
        .find(|node| node.id == "endpoint:rpc:demo.Api/Ping")
        .expect("MCP 宿主应能看到 proto 端点");
    assert_eq!(node.kind, NodeKind::ApiEndpoint);
    assert_eq!(node.file, "proto/routes.proto");

    let service = karta_mcp::GraphService::from_graph(graph, dir.path().to_string_lossy());
    let graph = service.graph().expect("图服务可查询");
    assert!(graph.node("endpoint:rpc:demo.Api/Ping").is_some());
}

#[test]
fn mcp_definitions_match_discovered_tool_contracts() {
    let definitions = tools::definitions();
    let names: BTreeSet<String> = definitions
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str())
        .map(str::to_string)
        .collect();
    assert_eq!(names.len(), 8, "最终工具面恰好 8 个: {names:?}");

    let file = SourceFile {
        path: "crates/karta-mcp/src/tools.rs",
        source: MCP_TOOLS_RS,
        language: Language::Rust,
    };
    // 用真实 Rust 解析器产出 AST 分片,再跑契约补充扫描(与生产链路口径一致)。
    let parsed = karta_rust::RustExtractor::new()
        .extract(&file)
        .expect("解析真实 tools.rs");
    let fragment = ContractExtractor::new()
        .enrich_source(&file, &parsed)
        .expect("契约补充扫描");
    let discovered: BTreeSet<String> = fragment
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::ApiEndpoint)
        .filter_map(|node| node.id.strip_prefix("endpoint:mcp:").map(str::to_string))
        .collect();
    assert_eq!(discovered, names, "tools/list 与分发器必须一致");
    for node in fragment
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::ApiEndpoint)
    {
        let handled: Vec<&karta_model::Edge> = fragment
            .edges
            .iter()
            .filter(|edge| edge.src == node.id && edge.relation == karta_model::Relation::HandledBy)
            .collect();
        assert_eq!(handled.len(), 1, "{} 应有一条 handled_by", node.id);
        let handler = parsed
            .nodes
            .iter()
            .find(|candidate| candidate.id == handled[0].dst)
            .unwrap_or_else(|| panic!("{} 的处理方应在 AST 分片里", node.id));
        assert!(
            matches!(handler.kind, NodeKind::Function | NodeKind::Method),
            "{} 的处理方应是函数/方法",
            node.id
        );
        let line = MCP_TOOLS_RS
            .lines()
            .nth(handled[0].line.saturating_sub(1) as usize)
            .unwrap_or("");
        assert!(
            line.contains(handler.label.as_str()),
            "{} 的 handled_by 行 {} 不含处理方名: {line}",
            node.id,
            handler.label
        );
    }
    let trace = fragment
        .nodes
        .iter()
        .find(|node| node.id == "endpoint:mcp:trace_path")
        .expect("trace_path 端点");
    let handled = fragment
        .edges
        .iter()
        .find(|edge| edge.src == trace.id && edge.relation == karta_model::Relation::HandledBy)
        .expect("trace_path 的 handled_by");
    assert!(
        handled.dst.ends_with("::trace_path_tool"),
        "应指向实际处理函数: {}",
        handled.dst
    );
}
