//! 本仓自举链路集成测试(只读真实源码,不跑服务、不写仓库)。
//!
//! 本文件位于组装层 `karta-cli/tests/`：跨 crate 自举需要同时装配制品提取器与
//! Rust/JS 语言解析器，统一由顶层宿主提供，语言/制品 crate 自身不互相依赖。
//!
//! 本文件包含:
//! - [`self_bootstrap_http_contract_links_client_and_server`] —把真实
//!   `web/src/api/client.ts` 与 `crates/karta-viz-server/src/api/` 放进临时工作区索引,
//!   验证 26 个 `/api/...` 端点全部由 `calls_endpoint` + `handled_by` 连通且直达具名 handler;
//! - [`mcp_tools_of_this_repository_are_all_discovered`] —真实 `karta-mcp/src/tools.rs`
//!   的 8 个工具在索引后全部成为 `endpoint:mcp:<name>` 并指向分发器;
//! - [`root_arch_spec_maps_the_real_repository_into_declared_domains`] —用生产索引器
//!   在进程内重建**真实本仓图**,再与工作区根 `karta.arch.toml` 做声明域一致性对照
//!   (未归档、域覆盖、关键文件归属、守恒与确定性)。
//!
//! 前两个测试的真实文件通过 `include_str!` 在编译期嵌入:不依赖当前工作目录,也不读
//! 仓库外路径。第三个测试按 `CARGO_MANIFEST_DIR` 定位本仓根重新索引:仍然只读仓内文件,
//! 不依赖任何预置 `target/` 图、不递归调用 cargo,缺失资源时直接失败而不是静默跳过。

use std::collections::BTreeSet;
use std::path::Path;

use karta_analysis::{DEFAULT_IMPACT_RELATIONS, QueryOptions, impact_many, trace_paths};
use karta_index::{ExtractorRegistry, IndexOptions};
use karta_model::filter::FilterOptions;
use karta_model::{Graph, NodeKind, Relation};
use karta_view::{
    ContractFlowRole, ContractOptions, ContractPortSource, ContractTypeRole, DomainEngineOptions,
    FileGraph, ReflexionOptions, compute_domains_with_spec, contracts_view, parse_arch_spec,
    reflexion_view,
};

const CLIENT_TS: &str = include_str!("../../../web/src/api/client.ts");
const VIZ_API_MOD_RS: &str = include_str!("../../../crates/karta-viz-server/src/api/mod.rs");
const VIZ_API_FILES: &[(&str, &str)] = &[
    ("crates/karta-viz-server/src/api/mod.rs", VIZ_API_MOD_RS),
    (
        "crates/karta-viz-server/src/api/arch_spec.rs",
        include_str!("../../../crates/karta-viz-server/src/api/arch_spec.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/domains.rs",
        include_str!("../../../crates/karta-viz-server/src/api/domains.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/export.rs",
        include_str!("../../../crates/karta-viz-server/src/api/export.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/flow.rs",
        include_str!("../../../crates/karta-viz-server/src/api/flow.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/overlay.rs",
        include_str!("../../../crates/karta-viz-server/src/api/overlay.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/params.rs",
        include_str!("../../../crates/karta-viz-server/src/api/params.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/system.rs",
        include_str!("../../../crates/karta-viz-server/src/api/system.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/views_arch.rs",
        include_str!("../../../crates/karta-viz-server/src/api/views_arch.rs"),
    ),
    (
        "crates/karta-viz-server/src/api/views_boundaries.rs",
        include_str!("../../../crates/karta-viz-server/src/api/views_boundaries.rs"),
    ),
];
const MCP_TOOLS_RS: &str = include_str!("../../karta-mcp/src/tools.rs");

/// Rust + 多语言解析器注册表(与 CLI 的生产注册一致)。
fn language_registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::extractors() {
        registry.register(extractor);
    }
    registry
}

/// 把夹具写进临时工作区并索引,返回内存图。
fn index(files: &[(&str, &str)]) -> Graph {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, contents) in files {
        let target = dir.path().join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("创建夹具目录");
        }
        std::fs::write(&target, contents).expect("写入夹具");
    }
    let options = IndexOptions {
        threads: 1,
        ..IndexOptions::default()
    };
    let (graph, _manifest) =
        karta_artifacts::build_index(dir.path(), &options, &language_registry())
            .expect("索引真实夹具");
    graph
}

/// 端点节点(按 ID 排序)。
fn endpoints(graph: &Graph) -> Vec<&karta_model::Node> {
    let mut nodes: Vec<&karta_model::Node> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::ApiEndpoint)
        .collect();
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    nodes
}

/// 取 `file` 中 `line` 行的文本(1 基);越界返回空串。
fn source_line(source: &str, line: u32) -> &str {
    source
        .split('\n')
        .nth(line.saturating_sub(1) as usize)
        .unwrap_or("")
}

#[test]
fn self_bootstrap_http_contract_links_client_and_server() {
    let mut files = vec![("web/src/api/client.ts", CLIENT_TS)];
    files.extend_from_slice(VIZ_API_FILES);
    let graph = index(&files);
    let endpoints = endpoints(&graph);
    let http: Vec<&karta_model::Node> = endpoints
        .iter()
        .copied()
        .filter(|node| node.id.starts_with("endpoint:http:"))
        .collect();
    let actual = http
        .iter()
        .map(|node| node.id.as_str())
        .collect::<BTreeSet<_>>();
    let expected = BTreeSet::from([
        "endpoint:http:GET:/api/arch/draft",
        "endpoint:http:GET:/api/arch/spec",
        "endpoint:http:GET:/api/export",
        "endpoint:http:GET:/api/git-diff",
        "endpoint:http:GET:/api/overlay/audit",
        "endpoint:http:GET:/api/search",
        "endpoint:http:GET:/api/source",
        "endpoint:http:GET:/api/status",
        "endpoint:http:GET:/api/symbol-tree",
        "endpoint:http:GET:/api/view/alignment",
        "endpoint:http:GET:/api/view/arch",
        "endpoint:http:GET:/api/view/butterfly",
        "endpoint:http:GET:/api/view/contracts",
        "endpoint:http:GET:/api/view/contributing",
        "endpoint:http:GET:/api/view/data",
        "endpoint:http:GET:/api/view/domain",
        "endpoint:http:GET:/api/view/domains",
        "endpoint:http:GET:/api/view/dsm",
        "endpoint:http:GET:/api/view/events",
        "endpoint:http:GET:/api/view/flow",
        "endpoint:http:GET:/api/view/path",
        "endpoint:http:GET:/api/view/treemap",
        "endpoint:http:POST:/api/arch/spec/preview-diff",
        "endpoint:http:POST:/api/overlay/impact",
        "endpoint:http:POST:/api/view/flow/batch-snapshots",
        "endpoint:http:PUT:/api/arch/spec",
    ]);
    assert_eq!(actual, expected, "服务端 /api 路由集合: {http:#?}");

    // 每个端点都必须直达自己的具名 handler；路由门面不得再成为任何端点的处理方。
    for node in &http {
        assert_eq!(node.signature, None, "{} 应是真实定义", node.id);
        let handled: Vec<&karta_model::Edge> = graph
            .edges()
            .iter()
            .filter(|edge| edge.relation == Relation::HandledBy && edge.src == node.id)
            .collect();
        assert_eq!(handled.len(), 1, "{} 应恰好一条 handled_by", node.id);
        let (module, handler) = match node.id.as_str() {
            "endpoint:http:GET:/api/status" => ("system", "get_status"),
            "endpoint:http:GET:/api/search" => ("system", "get_search"),
            "endpoint:http:GET:/api/symbol-tree" => ("system", "get_symbol_tree"),
            "endpoint:http:GET:/api/view/arch" => ("views_arch", "get_view_arch"),
            "endpoint:http:GET:/api/view/flow" => ("flow", "get_view_flow"),
            "endpoint:http:POST:/api/view/flow/batch-snapshots" => {
                ("flow", "post_view_flow_batch_snapshots")
            }
            "endpoint:http:GET:/api/view/domain" => ("domains", "get_view_domain"),
            "endpoint:http:GET:/api/view/contracts" => ("views_boundaries", "get_view_contracts"),
            "endpoint:http:GET:/api/view/data" => ("views_boundaries", "get_view_data"),
            "endpoint:http:GET:/api/view/contributing" => ("views_arch", "get_view_contributing"),
            "endpoint:http:GET:/api/view/butterfly" => ("views_arch", "get_view_butterfly"),
            "endpoint:http:GET:/api/view/path" => ("views_arch", "get_view_path"),
            "endpoint:http:GET:/api/view/dsm" => ("views_arch", "get_view_dsm"),
            "endpoint:http:GET:/api/view/treemap" => ("views_arch", "get_view_treemap"),
            "endpoint:http:GET:/api/view/domains" => ("domains", "get_view_domains"),
            "endpoint:http:GET:/api/view/alignment" => ("domains", "get_view_alignment"),
            "endpoint:http:GET:/api/arch/spec" => ("arch_spec", "get_arch_spec"),
            "endpoint:http:POST:/api/arch/spec/preview-diff" => {
                ("arch_spec", "post_arch_spec_preview_diff")
            }
            "endpoint:http:PUT:/api/arch/spec" => ("arch_spec", "put_arch_spec"),
            "endpoint:http:GET:/api/view/events" => ("views_boundaries", "get_view_events"),
            "endpoint:http:GET:/api/export" => ("export", "get_export"),
            "endpoint:http:GET:/api/overlay/audit" => ("overlay", "get_overlay_audit"),
            "endpoint:http:POST:/api/overlay/impact" => ("overlay", "post_overlay_impact"),
            "endpoint:http:GET:/api/git-diff" => ("system", "get_git_diff"),
            "endpoint:http:GET:/api/arch/draft" => ("arch_spec", "get_arch_draft"),
            "endpoint:http:GET:/api/source" => ("system", "get_source"),
            other => panic!("未登记预期 handler 的路由: {other}"),
        };
        let expected = format!("crates/karta-viz-server/src/api/{module}.rs::Bridge::{handler}");
        assert_eq!(handled[0].dst, expected, "{} 的处理方", node.id);
        assert_eq!(
            handled[0].file.as_deref(),
            Some("crates/karta-viz-server/src/api/mod.rs")
        );
        let line = source_line(VIZ_API_MOD_RS, handled[0].line);
        let path = node.id.rsplit(':').next().unwrap_or("");
        assert!(
            line.contains(path),
            "{} 的 handled_by 行 {} 不含路径: {line}",
            node.id,
            handled[0].line
        );
    }

    // 每个端点至少由 client.ts 中的一个真实方法发起调用,且每条调用边的引用行确实写着该路径。
    // 同一方法可以按参数分支产生多个真实调用点（例如 gitDiff 的默认与带查询串请求），
    // 因此这里校验"至少一条"并逐条核验，而不是把边数锁死为 1。
    for node in &http {
        let calls: Vec<&karta_model::Edge> = graph
            .edges()
            .iter()
            .filter(|edge| edge.relation == Relation::CallsEndpoint && edge.dst == node.id)
            .collect();
        assert!(
            !calls.is_empty(),
            "{} 至少应由前端调用一次: {calls:#?}",
            node.id
        );
        let path = node.id.rsplit(':').next().unwrap_or("");
        for edge in calls {
            assert_eq!(edge.file.as_deref(), Some("web/src/api/client.ts"));
            let caller = graph.node(&edge.src).expect("调用方节点");
            assert_eq!(caller.kind, NodeKind::Method, "{}", caller.id);
            assert!(
                caller
                    .id
                    .starts_with("web/src/api/client.ts::HttpBridgeClient::"),
                "调用边应挂在最内层方法上: {}",
                caller.id
            );
            assert!(
                source_line(CLIENT_TS, edge.line).contains(path),
                "{} 的调用行 {} 不含路径: {}",
                node.id,
                edge.line,
                source_line(CLIENT_TS, edge.line)
            );
        }
    }

    // 正向 trace_paths:前端方法 -> endpoint -> 后端具名 handler。
    let arch_endpoint = "endpoint:http:GET:/api/view/arch";
    let arch_handler =
        "crates/karta-viz-server/src/api/views_arch.rs::Bridge::get_view_arch".to_string();
    let arch_call = graph
        .edges()
        .iter()
        .find(|edge| edge.relation == Relation::CallsEndpoint && edge.dst == arch_endpoint)
        .expect("arch 的 calls_endpoint");
    let subgraph = trace_paths(
        &graph,
        &arch_call.src,
        &arch_handler,
        &[Relation::CallsEndpoint, Relation::HandledBy],
        &QueryOptions {
            depth: 3,
            limit: 5,
            max_visited: 500,
        },
    );
    assert!(subgraph.reachable, "trace_paths 应跨端连通: {subgraph:#?}");

    // 反向 impact:改后端端点的处理方,应波及前端调用文件。
    let impact = impact_many(
        &graph,
        std::slice::from_ref(&arch_endpoint.to_string()),
        DEFAULT_IMPACT_RELATIONS,
        &QueryOptions {
            depth: 2,
            limit: 50,
            max_visited: 2_000,
        },
    );
    assert!(
        impact
            .files
            .iter()
            .any(|file| file.file == "web/src/api/client.ts"),
        "impact 应穿透到前端: {impact:#?}"
    );
}

#[test]
fn mcp_tools_of_this_repository_are_all_discovered() {
    let graph = index(&[("crates/karta-mcp/src/tools.rs", MCP_TOOLS_RS)]);
    let mcp: Vec<&karta_model::Node> = endpoints(&graph)
        .into_iter()
        .filter(|node| node.id.starts_with("endpoint:mcp:"))
        .collect();
    let names: BTreeSet<&str> = mcp
        .iter()
        .filter_map(|node| node.id.strip_prefix("endpoint:mcp:"))
        .collect();
    // 独立口径:直接扫 `tools/list` 里的 `"name": "<tool>"`,不抄一份硬编码清单。
    // 这样未来新增工具时,只要注册表与分发器同步,测试自动覆盖。
    let expected: BTreeSet<&str> = MCP_TOOLS_RS
        .lines()
        .filter_map(|line| {
            let at = line.find("\"name\": \"")?;
            let rest = line.get(at + "\"name\": \"".len()..)?;
            let end = rest.find('"')?;
            rest.get(..end)
        })
        .collect();
    assert_eq!(names.len(), 8, "本仓工具收敛后应发现 8 个工具: {names:?}");
    assert_eq!(names, expected, "注册表里的每个工具都应被发现");

    let dispatcher = graph
        .nodes()
        .find(|node| node.kind == NodeKind::Function && node.id.ends_with("::call"))
        .expect("应识别 tools::call 分发器");
    for node in &mcp {
        let name = node.id.strip_prefix("endpoint:mcp:").unwrap_or("");
        let handled: Vec<&karta_model::Edge> = graph
            .edges()
            .iter()
            .filter(|edge| edge.relation == Relation::HandledBy && edge.src == node.id)
            .collect();
        assert_eq!(handled.len(), 1, "{} 应有 handled_by", node.id);
        let handler = graph.node(&handled[0].dst).expect("处理函数节点");
        assert!(
            matches!(handler.kind, NodeKind::Function | NodeKind::Method),
            "{} 的处理方应是函数/方法: {}",
            node.id,
            handler.id
        );
        assert!(source_line(MCP_TOOLS_RS, node.line).contains("\"name\":"));
        assert!(
            source_line(MCP_TOOLS_RS, handled[0].line).contains(&format!("\"{name}\" =>")),
            "{} 的分发臂行不含工具名: {}",
            node.id,
            source_line(MCP_TOOLS_RS, handled[0].line)
        );
        assert!(
            source_line(MCP_TOOLS_RS, handled[0].line).contains(handler.label.as_str()),
            "{} 的处理函数名不在分发臂行上: {}",
            node.id,
            handler.label
        );
    }
    // 分发臂直接调用工具实现时,handled_by 应指向实现而不是总分发器。
    let trace = graph
        .node("endpoint:mcp:trace_path")
        .expect("trace_path 端点");
    let handled = graph
        .edges()
        .iter()
        .find(|edge| edge.relation == Relation::HandledBy && edge.src == trace.id)
        .expect("trace_path 的 handled_by");
    assert!(
        handled.dst.ends_with("::trace_path_tool"),
        "trace_path 应指向实际处理函数: {}",
        handled.dst
    );
    assert_ne!(handled.dst, dispatcher.id);
}

/// 工作区根 `karta.arch.toml` 的 v2 单元清单（33 个领域，声明顺序无关）。
///
/// 组成：18 个仓级/语言/制品/宿主领域、2 个纯分组容器（`core`/`parsers`，无直接文件），以及
/// T5/T6 前端分域后的 11 个新领域（`web_api`/`web_workers`/`web_state`/`web_layout`/`web_shell`
/// 五个底座与各平级 Web 视图域（含 `web_contracts`/`web_data_model`/`web_events`）
/// 六个视图域；`web` 仍是装配壳）。
const EXPECTED_DOMAINS: [&str; 33] = [
    "core",
    "parsers",
    "model",
    "index",
    "analysis",
    "view",
    "treesitter",
    "artifacts",
    "rust",
    "js",
    "python",
    "go",
    "java",
    "cpp",
    "mcp",
    "viz_server",
    "viz_web",
    "cli",
    "web_api",
    "web_workers",
    "web_state",
    "web_layout",
    "web_shell",
    "web_arch",
    "web_dsm",
    "web_contracts",
    "web_data_model",
    "web_events",
    "web_explore",
    "web_domains",
    "web_flow",
    "web",
    "tooling",
];

/// 纯逻辑分组容器:只为子域提供 `parent` 层级，本身不直接匹配文件。
const PURE_CONTAINERS: [&str; 2] = ["core", "parsers"];

/// 根配置的声明域参照(33 个领域);编译期嵌入,配置改动会触发测试重编译。
const ROOT_ARCH_SPEC: &str = include_str!("../../../karta.arch.toml");

/// 真实本仓图 + 根 `karta.arch.toml` 的声明域一致性门禁。
///
/// 这里用生产索引器在进程内重建真实本仓图(只读仓内文件、不跑 git 共变、不递归 cargo),
/// 因而不依赖 `target/` 里可能缺失或过期的图产物;真实文件缺失时测试直接失败,
/// 不会退回合成夹具制造假通过。
#[test]
fn root_arch_spec_maps_the_real_repository_into_declared_domains() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(
        root.join("karta.arch.toml").is_file(),
        "定位不到本仓根目录: {}",
        root.display()
    );
    let spec =
        parse_arch_spec(ROOT_ARCH_SPEC).expect("工作区根 karta.arch.toml 必须是合法 v2 配置");
    assert_eq!(spec.version, 2);
    let declared = spec
        .domains
        .iter()
        .map(|domain| domain.id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        declared,
        EXPECTED_DOMAINS.into_iter().collect::<BTreeSet<_>>(),
        "根配置的领域声明发生变化: {declared:?}"
    );

    // 生产索引器 + 默认排除规则(尊重 .gitignore、剪掉 target/node_modules)。
    let options = IndexOptions {
        threads: 1,
        ..IndexOptions::default()
    };
    let (graph, _manifest) =
        karta_artifacts::build_index(&root, &options, &language_registry()).expect("索引真实本仓");
    let indexed_files = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File)
        .filter(|node| !node.is_test_heuristic())
        .map(|node| node.file.clone())
        .collect::<BTreeSet<_>>();
    assert!(
        indexed_files.len() >= 150,
        "真实本仓图文件数异常({}): 索引根目录可能不对",
        indexed_files.len()
    );

    // 1) 与 `karta arch check` 同口径的未归档必须为 0(隐藏测试文件后逐文件匹配)。
    let reflexion = reflexion_view(&graph, &spec, &ReflexionOptions::default());
    assert!(
        reflexion.unmapped_files.is_empty(),
        "根配置未覆盖这些真实文件: {:#?}",
        reflexion.unmapped_files
    );
    assert_eq!(reflexion.summary.module_count, EXPECTED_DOMAINS.len());

    // 2) 声明的每个域都至少命中一个真实文件,不允许空 glob 蒙混。
    let mut per_domain = std::collections::BTreeMap::<&str, usize>::new();
    for file in &indexed_files {
        let domain = spec
            .domain_of(file)
            .unwrap_or_else(|| panic!("真实文件未归档: {file}"));
        *per_domain.entry(domain.id.as_str()).or_insert(0) += 1;
    }
    for domain in EXPECTED_DOMAINS {
        if PURE_CONTAINERS.contains(&domain) {
            assert_eq!(
                per_domain.get(domain).copied().unwrap_or(0),
                0,
                "纯分组容器 {domain} 不应直接命中文件"
            );
            continue;
        }
        assert!(
            per_domain.get(domain).copied().unwrap_or(0) > 0,
            "领域 {domain} 没有命中任何真实文件: {per_domain:?}"
        );
    }

    // 3) 关键真实文件归属:跨 crate / web / 构建脚本的声明顺序回归会在这里暴露。
    for (file, domain) in [
        ("crates/karta-model/src/graph.rs", "model"),
        ("crates/karta-index/src/link.rs", "index"),
        ("crates/karta-analysis/src/query.rs", "analysis"),
        ("crates/karta-view/src/governance/reflexion.rs", "view"),
        (
            "crates/karta-view/src/domain/domain_engine/engine.rs",
            "view",
        ),
        (
            "crates/karta-artifacts/src/contracts/routes.rs",
            "artifacts",
        ),
        ("crates/karta-cli/src/main.rs", "cli"),
        ("crates/karta-mcp/src/tools.rs", "mcp"),
        ("crates/karta-viz-server/src/api/mod.rs", "viz_server"),
        ("crates/karta-viz-web/src/lib.rs", "viz_web"),
        ("web/src/App.tsx", "web"),
        ("web/src/api/client.ts", "web_api"),
        ("web/src/workers/graphHandler.ts", "web_workers"),
        ("web/src/state/navCategories.ts", "web_state"),
        ("web/src/layout/alluvialLayout.ts", "web_layout"),
        ("web/src/components/shell/GraphStage.tsx", "web_shell"),
        ("web/src/views/arch/ArchView.tsx", "web_arch"),
        ("web/src/views/dsm/DsmView.tsx", "web_dsm"),
        ("web/src/views/contracts/ContractsView.tsx", "web_contracts"),
        (
            "web/src/views/data-model/DataModelView.tsx",
            "web_data_model",
        ),
        ("web/src/views/events/EventsView.tsx", "web_events"),
        ("web/src/views/explore/ButterflyView.tsx", "web_explore"),
        ("web/src/views/explore/PathQueryPane.tsx", "web_explore"),
        (
            "web/src/views/domains/DomainGovernanceView.tsx",
            "web_domains",
        ),
        ("web/src/views/flow/FlowView.tsx", "web_flow"),
        ("web/vite.config.ts", "tooling"),
        ("Cargo.toml", "tooling"),
    ] {
        assert_eq!(
            spec.domain_of(file).map(|domain| domain.id.as_str()),
            Some(domain),
            "关键文件 {file} 归属错误"
        );
    }

    // 4) 领域引擎在真实图上恰好落回全部声明域:无自动域、无空壳域、无 Dock 兜底。
    // `/api/arch/*` 的处理文件已锁入 viz_server，对应自动锚点不得再留下零文件 arch 域。
    let engine_options = DomainEngineOptions {
        include_tests: false,
        ..DomainEngineOptions::default()
    };
    let view = compute_domains_with_spec(&graph, Some(&spec), &engine_options).view;
    assert_eq!(
        view.domains.len(),
        declared.len(),
        "真实图投影不得包含未声明或零文件的自动空壳域: {:#?}",
        view.domains
            .iter()
            .map(|domain| (&domain.id, domain.file_count))
            .collect::<Vec<_>>()
    );
    let populated = view
        .domains
        .iter()
        .filter(|domain| domain.file_count > 0)
        .map(|domain| domain.id.as_str())
        .collect::<BTreeSet<_>>();
    let expected_populated = declared
        .iter()
        .copied()
        .filter(|domain| !PURE_CONTAINERS.contains(domain))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        populated, expected_populated,
        "真实图投影的有文件领域必须恰好是根配置的非容器声明域"
    );
    for domain in &view.domains {
        if PURE_CONTAINERS.contains(&domain.id.as_str()) {
            assert_eq!(
                domain.file_count, 0,
                "纯分组容器 {} 不应直接持有文件",
                domain.id
            );
        } else if declared.contains(domain.id.as_str()) {
            assert!(
                domain.file_count > 0,
                "领域 {} 在真实图里没有文件",
                domain.id
            );
        }
    }
    assert!(
        view.dock.iter().all(|dock| dock.files.is_empty()),
        "真实仓不应有未归属/底座兜底文件: {:#?}",
        view.dock
    );

    // 分母用引擎同款过滤口径推导:FileGraph 双 CSR 的文件字典剔除测试文件。
    let file_graph = FileGraph::build(
        &graph,
        &FilterOptions {
            hide_tests: false,
            include_type_only: true,
            include_build_dev: false,
            ..FilterOptions::default()
        },
    );
    let test_files = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File && node.is_test_heuristic())
        .map(|node| node.file.clone())
        .collect::<BTreeSet<_>>();
    let expected = file_graph
        .files()
        .iter()
        .filter(|file| !test_files.contains(*file))
        .cloned()
        .collect::<BTreeSet<_>>();
    let actual = view
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(view.dock.iter().flat_map(|dock| dock.files.iter()))
        .map(|file| file.file.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, expected, "领域视图与 FileGraph 的文件集合不守恒");
    let total = view
        .domains
        .iter()
        .map(|domain| domain.file_count)
        .sum::<usize>()
        + view.dock.iter().map(|dock| dock.files.len()).sum::<usize>();
    assert_eq!(
        total,
        expected.len(),
        "领域 file_count 汇总与 FileGraph 文件字典不守恒"
    );

    // 5) 确定性:同一张真实图重复投影必须字节一致。
    let second = compute_domains_with_spec(&graph, Some(&spec), &engine_options).view;
    assert_eq!(
        serde_json::to_string(&view).expect("序列化领域视图"),
        serde_json::to_string(&second).expect("序列化领域视图"),
        "真实本仓图的领域投影不稳定"
    );

    // 6) 手写路由器的内部快照不是 HTTP DTO；普通 ApiResponse 仍保留真实响应角色。
    let contracts = contracts_view(
        &graph,
        &ContractOptions {
            limit: 500,
            ..ContractOptions::default()
        },
    );
    let status = contracts
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == "endpoint:http:GET:/api/status")
        .expect("真实本仓应包含 GET /api/status");
    assert!(
        !status
            .referenced_types
            .iter()
            .any(|ty| ty.label == "VizSnapshot"),
        "VizSnapshot 不得作为 HTTP 入参 DTO: {:#?}",
        status.referenced_types
    );
    for internal in [
        "VizSnapshot",
        "GraphFile",
        "IndexManifest",
        "SnapshotStamps",
        "FlowSnapshotBundle",
    ] {
        assert!(
            !status
                .flow
                .nodes
                .iter()
                .any(|node| node.role == ContractFlowRole::Dto && node.label == internal),
            "内部运行时类型不得沿 HasField 展开到 L3: {internal}"
        );
    }
    assert!(
        status
            .referenced_types
            .iter()
            .any(|ty| { ty.label == "ApiResponse" && ty.role == ContractTypeRole::Response }),
        "普通响应 DTO 不得被内部上下文过滤误伤: {:#?}",
        status.referenced_types
    );
    assert!(
        status.handler_ports.iter().all(|handler| {
            handler
                .inputs
                .iter()
                .all(|port| !port.type_text.contains("VizSnapshot"))
        }),
        "VizSnapshot 也必须从主卡结构化入参消失: {:#?}",
        status.handler_ports
    );

    let arch = contracts
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == "endpoint:http:GET:/api/view/arch")
        .expect("真实本仓应包含 GET /api/view/arch");
    let query = arch
        .handler_ports
        .iter()
        .flat_map(|handler| handler.inputs.iter())
        .find(|port| port.binding.as_deref() == Some("query"))
        .expect("裸 &Query 必须保留在主卡入参");
    assert_eq!(query.type_text, "&Query");
    assert_eq!(query.source, ContractPortSource::Param);
    let query_id = query.dto_id.as_ref().expect("Query 应直接链接真实 DTO");
    assert_eq!(query_id, "crates/karta-viz-server/src/api/params.rs::Query");
    assert!(
        arch.referenced_types
            .iter()
            .any(|ty| ty.id == *query_id && ty.role == ContractTypeRole::Request),
        "主卡 Query 与 referenced_types 必须同源: {:#?}",
        arch.referenced_types
    );
    assert!(
        arch.flow
            .nodes
            .iter()
            .any(|node| node.id == *query_id && node.role == ContractFlowRole::Dto),
        "主卡 Query 与左侧 DTO 卡必须同源"
    );
}
