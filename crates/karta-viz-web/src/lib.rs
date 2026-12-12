//! 纯计算 WASM 接口：内存图、查询与视图投影。
//!
//! [`VizEngine`] 接收图与可选清单 JSON，不读磁盘、不启动窗口、不依赖 Bevy；
//! 所有返回字符串都是 JSON，由 TypeScript `JSON.parse` 解码。
//!
//! 视图面与 Bridge 对齐:聚类、事件流、导出(`export_diagram`)与四态逻辑反射(`reflexion`)
//! 都是纯内存计算,离线可用。反射的规则文件由宿主解析成 `ArchSpec` JSON 传进来(或前端粘贴
//! `karta.arch.toml` 文本用 TypeScript 子集解析器解析):WASM 依赖树里没有 `toml`,
//! 这里的 `export_diagram` 的 `reflexion` 视图因此仍返回明确错误(它没有 spec 入参)。
//! 包体大小只作为观测指标打印,不再是硬门禁(见 `web/scripts/build-wasm.mjs`)。

#![forbid(unsafe_code)]

use std::path::Path;

use karta_core::{
    ArchSpec, ClusterOptions, ContractOptions, ContributingOptions, DataModelOptions,
    DomainOptions, EventsOptions, ExportFormat, ExportRequest, ExportView, ExportViewOptions,
    FlowOptions, Graph, GraphFile, IndexManifest, IndexStatus, NodeKind, QueryOptions,
    ReflexionOptions, Relation, SymbolQuery, architecture_view, audit_overlay, butterfly_view,
    cluster_view, contracts_view, contributing_view, data_model_view, domain_model_view, dsm_view,
    entry_flow_view, events_view, export_view, impact_overlay, reflexion_view, resolve_target,
    search, symbol_context, trace_paths, treemap_view,
};
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;

/// 一份纯内存图的可复用查询引擎。
#[wasm_bindgen]
pub struct VizEngine {
    graph_file: GraphFile,
    graph: Graph,
    manifest: IndexManifest,
}

#[wasm_bindgen]
impl VizEngine {
    /// 加载 `graph.json` 与可选 `manifest.json`。
    #[wasm_bindgen(constructor)]
    pub fn new(graph_json: &str, manifest_json: Option<String>) -> Result<VizEngine, JsValue> {
        let graph_file: GraphFile = serde_json::from_str(graph_json).map_err(js_error)?;
        let manifest = manifest_json
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(serde_json::from_str)
            .transpose()
            .map_err(js_error)?
            .unwrap_or_else(|| IndexManifest::empty(Path::new(&graph_file.root), "unknown"));
        let graph = graph_file.to_graph().map_err(js_error)?;
        Ok(Self {
            graph_file,
            graph,
            manifest,
        })
    }

    /// 状态与覆盖度。
    pub fn status(&self) -> Result<String, JsValue> {
        to_json(IndexStatus::from_parts(&self.graph, Some(&self.manifest)))
    }

    /// 符号搜索。
    pub fn search(
        &self,
        query: &str,
        kind: Option<String>,
        limit: usize,
    ) -> Result<String, JsValue> {
        let kind = kind
            .as_deref()
            .filter(|kind| !kind.is_empty())
            .map(NodeKind::from_token);
        if kind == Some(NodeKind::Unknown) {
            return Err(JsValue::from_str("未知节点 kind"));
        }
        to_json(
            serde_json::json!({"hits": search(&self.graph, &SymbolQuery {
                text: query.to_string(),
                kind,
                limit: limit.clamp(1, 100),
            })}),
        )
    }

    /// 分层架构图。
    pub fn arch(&self, options_json: &str) -> Result<String, JsValue> {
        to_json(architecture_view(
            &self.graph,
            &parse_or_default(options_json)?,
        ))
    }

    /// 业务入口执行流；入口经统一 resolve 消歧。
    pub fn flow(&self, entry: Option<String>, options_json: &str) -> Result<String, JsValue> {
        let entry = entry
            .as_deref()
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| resolve_target(&self.graph, entry).map_err(js_error))
            .transpose()?;
        if let Some(entry) = &entry
            && self
                .graph
                .node(entry)
                .is_some_and(|node| !matches!(node.kind, NodeKind::Function | NodeKind::Method))
        {
            return Err(JsValue::from_str("entry 必须是函数或方法"));
        }
        let options: FlowOptions = parse_or_default(options_json)?;
        to_json(entry_flow_view(&self.graph, entry.as_ref(), &options))
    }

    /// 全局或指定作用域的领域模型。
    pub fn domain(&self, options_json: &str) -> Result<String, JsValue> {
        let options: DomainOptions = parse_or_default(options_json)?;
        to_json(domain_model_view(&self.graph, &options))
    }

    /// 接口契约与跨端通信图;纯内存投影,不读源码或制品。
    pub fn contracts(&self, options_json: &str) -> Result<String, JsValue> {
        let options: ContractOptions = parse_or_default(options_json)?;
        to_json(contracts_view(&self.graph, &options))
    }

    /// 数据模型与表读写所有权图;纯内存投影,不读 `.sql`/ORM 文件,也不解析 SQL。
    pub fn data_model(&self, options_json: &str) -> Result<String, JsValue> {
        let options: DataModelOptions = parse_or_default(options_json)?;
        to_json(data_model_view(&self.graph, &options))
    }

    /// 按过滤器、树模式与原始边 ID 展开无损证据树。
    pub fn contributing(
        &self,
        src: &str,
        dst: &str,
        options_json: &str,
    ) -> Result<String, JsValue> {
        let options: ContributingOptions = parse_or_default(options_json)?;
        to_json(contributing_view(&self.graph, src, dst, &options))
    }

    /// 焦点蝴蝶流。
    pub fn butterfly(&self, target: Option<String>, options_json: &str) -> Result<String, JsValue> {
        let target = target
            .as_deref()
            .filter(|target| !target.is_empty())
            .map(|target| resolve_target(&self.graph, target).map_err(js_error))
            .transpose()?;
        to_json(butterfly_view(
            &self.graph,
            target.as_ref(),
            &parse_or_default(options_json)?,
        ))
    }

    /// 两点路径子图。
    pub fn path(
        &self,
        from: &str,
        to: &str,
        depth: usize,
        limit: usize,
        relations_json: &str,
    ) -> Result<String, JsValue> {
        let from = resolve_target(&self.graph, from).map_err(js_error)?;
        let to = resolve_target(&self.graph, to).map_err(js_error)?;
        let relations: Vec<Relation> = if relations_json.trim().is_empty() {
            vec![Relation::Calls]
        } else {
            serde_json::from_str(relations_json).map_err(js_error)?
        };
        to_json(trace_paths(
            &self.graph,
            &from,
            &to,
            &relations,
            &QueryOptions {
                depth: depth.clamp(1, 4),
                limit: limit.clamp(1, 200),
                ..QueryOptions::default()
            },
        ))
    }

    /// DSM 矩阵。
    pub fn dsm(&self, options_json: &str) -> Result<String, JsValue> {
        to_json(dsm_view(&self.graph, &parse_or_default(options_json)?))
    }

    /// 业务域聚类:确定性加权 Leiden,纯内存、无随机源。
    pub fn cluster(&self, options_json: &str) -> Result<String, JsValue> {
        let options: ClusterOptions = parse_or_default(options_json)?;
        to_json(cluster_view(&self.graph, &options))
    }

    /// 异步事件流:发布方 → 通道 → 消费方三段投影。
    pub fn events(&self, options_json: &str) -> Result<String, JsValue> {
        let options: EventsOptions = parse_or_default(options_json)?;
        to_json(events_view(&self.graph, &options))
    }

    /// 文件指标 Treemap。
    pub fn treemap(&self, options_json: &str) -> Result<String, JsValue> {
        to_json(treemap_view(
            &self.graph,
            &self.graph_file,
            &parse_or_default(options_json)?,
        ))
    }

    /// 四态逻辑反射:第一个参数是宿主解析好的 `ArchSpec` JSON(TOML 解析留在宿主层)。
    ///
    /// 与宿主侧同一口径:先 `normalize()`(关系 token 小写、去空白)再 `validate()`;
    /// 校验失败返回明确错误,绝不让大小写不匹配静默失效或带病计算。
    pub fn reflexion(&self, spec_json: &str, options_json: &str) -> Result<String, JsValue> {
        let spec = parse_arch_spec(spec_json).map_err(js_error)?;
        let options: ReflexionOptions = parse_or_default(options_json)?;
        to_json(reflexion_view(&self.graph, &spec, &options))
    }

    /// 导出:Mermaid / D2 / LikeC4。
    ///
    /// 入参是 `{ view, format, focus?, to?, scope?, mode?, reduce?, expand?, topic_prefix?,
    /// depth?, hops_in?, hops_out?, max_nodes?, max_edges?, title? }`。`reflexion` 视图需要
    /// 宿主解析好的 `ArchSpec`,这个入口没有 spec 参数,所以返回明确错误;离线反射请调
    /// [`VizEngine::reflexion`](Self::reflexion)。
    pub fn export_diagram(&self, request_json: &str) -> Result<String, JsValue> {
        let (view, request, options) = parse_export_args(request_json).map_err(js_error)?;
        let document = export_view(
            &self.graph,
            &self.graph_file,
            view,
            &request,
            &options,
            None,
        )
        .map_err(js_error)?;
        to_json(document)
    }

    /// Audit Lens；纯 WASM 模式不读取源码，只返回图内覆盖与诊断事实。
    pub fn audit(&self) -> Result<String, JsValue> {
        to_json(audit_overlay(&self.graph, &self.graph_file, &self.manifest))
    }

    /// Blast Radius。
    pub fn impact(
        &self,
        targets_json: &str,
        depth: usize,
        limit: usize,
    ) -> Result<String, JsValue> {
        let targets: Vec<String> = serde_json::from_str(targets_json).map_err(js_error)?;
        let mut resolved = Vec::new();
        for target in targets {
            resolved.push(resolve_target(&self.graph, &target).map_err(js_error)?);
        }
        to_json(impact_overlay(&self.graph, &resolved, depth, limit))
    }

    /// 单个符号的三栏上下文。
    pub fn context(
        &self,
        target: &str,
        hops_in: usize,
        hops_out: usize,
        limit: usize,
    ) -> Result<String, JsValue> {
        let target = resolve_target(&self.graph, target).map_err(js_error)?;
        to_json(symbol_context(
            &self.graph,
            &target,
            hops_in,
            hops_out,
            &QueryOptions {
                depth: hops_in.max(hops_out).max(1),
                limit,
                ..QueryOptions::default()
            },
        ))
    }
}

/// `export_diagram` 的入参:与 TypeScript `ExportParams` 一一对应。
#[derive(Debug, serde::Deserialize)]
struct ExportArgs {
    view: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    focus: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    reduce: bool,
    #[serde(default)]
    expand: Vec<String>,
    #[serde(default)]
    topic_prefix: Option<String>,
    #[serde(default)]
    depth: usize,
    #[serde(default)]
    hops_in: usize,
    #[serde(default)]
    hops_out: usize,
    #[serde(default)]
    max_nodes: usize,
    #[serde(default)]
    max_edges: usize,
}

/// 解析导出参数(纯字符串错误,原生单测可覆盖;`JsValue` 只在 wasm 侧构造)。
fn parse_export_args(
    request_json: &str,
) -> Result<(ExportView, ExportRequest, ExportViewOptions), String> {
    let args: ExportArgs = serde_json::from_str(request_json).map_err(|error| error.to_string())?;
    let view = ExportView::from_token(&args.view).ok_or_else(|| {
        format!(
            "未知视图 {};支持 architecture/flow/domain/butterfly/path/dsm/treemap/contracts/data_model/reflexion/events",
            args.view
        )
    })?;
    let format = ExportFormat::from_token(args.format.as_deref().unwrap_or("mermaid"))
        .ok_or("format 只支持 mermaid / d2 / likec4")?;
    let request = ExportRequest {
        format,
        title: args.title,
        max_nodes: if args.max_nodes == 0 {
            300
        } else {
            args.max_nodes
        },
        max_edges: if args.max_edges == 0 {
            800
        } else {
            args.max_edges
        },
    };
    let options = ExportViewOptions {
        focus: args.focus,
        to: args.to,
        scope: args.scope,
        mode: args.mode,
        reduce: args.reduce,
        expand: args.expand,
        topic_prefix: args.topic_prefix,
        depth: if args.depth == 0 { 4 } else { args.depth },
        hops_in: if args.hops_in == 0 { 2 } else { args.hops_in },
        hops_out: if args.hops_out == 0 { 2 } else { args.hops_out },
    };
    Ok((view, request, options))
}

fn parse_or_default<T: DeserializeOwned + Default>(text: &str) -> Result<T, JsValue> {
    if text.trim().is_empty() {
        Ok(T::default())
    } else {
        serde_json::from_str(text).map_err(js_error)
    }
}

/// 宿主/前端给的 `ArchSpec` JSON:先归一化再结构校验。
///
/// 用纯 `String` 错误是为了能在原生 `cargo test` 里直接断言(构造 `JsValue` 只在 wasm32 可用)。
fn parse_arch_spec(spec_json: &str) -> Result<ArchSpec, String> {
    let mut spec: ArchSpec = serde_json::from_str(spec_json).map_err(|error| error.to_string())?;
    spec.normalize();
    let problems = spec.validate();
    if !problems.is_empty() {
        return Err(format!(
            "karta.arch.toml 校验失败:\n{}",
            problems.join("\n")
        ));
    }
    Ok(spec)
}

fn to_json<T: serde::Serialize>(value: T) -> Result<String, JsValue> {
    serde_json::to_string(&value).map_err(js_error)
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_projects_in_memory_graph() {
        let graph = Graph::new();
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(
            &serde_json::to_string(&file).unwrap(),
            Some(serde_json::to_string(&IndexManifest::empty(Path::new(""), "none")).unwrap()),
        )
        .unwrap();
        let arch: serde_json::Value = serde_json::from_str(&engine.arch("").unwrap()).unwrap();
        assert!(arch["nodes"].is_array());
        let status: serde_json::Value = serde_json::from_str(&engine.status().unwrap()).unwrap();
        assert_eq!(status["state"], "ready");
    }

    #[test]
    fn engine_projects_flow_and_domain_without_host_services() {
        use karta_core::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        for (id, label, kind, line) in [
            ("src/main.rs::main", "main", NodeKind::Function, 1),
            ("src/lib.rs::run", "run", NodeKind::Function, 1),
            ("src/lib.rs::Order", "Order", NodeKind::Struct, 3),
            ("src/lib.rs::Item", "Item", NodeKind::Struct, 7),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind,
                file: id.split("::").next().unwrap_or_default().into(),
                line,
                end_line: line + 1,
                signature: Some(format!("pub {label}")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation) in [
            ("src/main.rs::main", "src/lib.rs::run", Relation::Calls),
            ("src/lib.rs::Order", "src/lib.rs::Item", Relation::HasField),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some(src.split("::").next().unwrap_or_default().into()),
                line: 2,
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let candidates: serde_json::Value =
            serde_json::from_str(&engine.flow(None, "").unwrap()).unwrap();
        assert_eq!(candidates["candidates"][0]["label"], "main");
        let flow: serde_json::Value = serde_json::from_str(
            &engine
                .flow(Some("main".into()), "{\"max_depth\":4}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(flow["steps"][0]["dst"], "src/lib.rs::run");
        let domain: serde_json::Value = serde_json::from_str(&engine.domain("").unwrap()).unwrap();
        assert_eq!(domain["edges"][0]["kind"], "has_field");
        assert_eq!(domain["fallback_from_references"], false);
    }

    #[test]
    fn arch_and_dsm_support_scope_and_unlimited_matrix() {
        use karta_core::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        for path in ["src/a/one.rs", "src/b/two.rs", "deploy/run.sh"] {
            graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
        }
        for (id, label, file) in [
            ("src/a/one.rs::one", "one", "src/a/one.rs"),
            ("src/b/two.rs::two", "two", "src/b/two.rs"),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line: 1,
                end_line: 2,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "src/a/one.rs::one".into(),
            dst: "src/b/two.rs::two".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("src/a/one.rs".into()),
            line: 3,
        });

        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let arch: serde_json::Value =
            serde_json::from_str(&engine.arch("{\"scope\":\"src\"}").unwrap()).unwrap();
        assert_eq!(arch["scope"], "src");
        let ids: Vec<&str> = arch["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"group:src/a") && ids.contains(&"group:src/b"));
        assert!(!ids.iter().any(|id| id.contains("deploy")));
        assert!(arch["nodes"][0]["direct_child_count"].is_number());

        let dsm: serde_json::Value = serde_json::from_str(
            &engine
                .dsm("{\"granularity\":\"directory\",\"scope\":\"src\",\"limit\":0}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(dsm["scope"], "src");
        let mut item_ids: Vec<&str> = dsm["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        item_ids.sort_unstable();
        assert_eq!(item_ids, vec!["dir:src/a", "dir:src/b"]);
        assert_eq!(dsm["truncated"], false);
    }

    #[test]
    fn engine_projects_contracts_purely_in_memory() {
        use karta_core::{
            Confidence, ContractHealth, ContractProtocol, Edge, Node, Relation,
            UNRESOLVED_ENDPOINT_SIGNATURE, contracts_view, endpoint_label_from_id,
        };

        let mut graph = Graph::new();
        let endpoints = [
            (
                "endpoint:http:GET:/api/view/arch",
                "server/api.rs",
                10,
                None,
            ),
            (
                "endpoint:http:POST:/api/missing",
                "web/src/api/client.ts",
                40,
                Some(UNRESOLVED_ENDPOINT_SIGNATURE),
            ),
            ("endpoint:mcp:query_contracts", "server/tools.rs", 20, None),
        ];
        for (id, file, line, signature) in endpoints {
            graph.add_node(Node {
                id: id.into(),
                label: endpoint_label_from_id(id).unwrap_or_default(),
                kind: NodeKind::ApiEndpoint,
                file: file.into(),
                line,
                end_line: line,
                signature: signature.map(str::to_string),
                language: None,
            });
        }
        for (id, label, file, line) in [
            (
                "web/src/api/client.ts::arch",
                "arch",
                "web/src/api/client.ts",
                38,
            ),
            ("server/api.rs::api", "api", "server/api.rs", 12),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation, file, line) in [
            (
                "web/src/api/client.ts::arch",
                "endpoint:http:GET:/api/view/arch",
                Relation::CallsEndpoint,
                "web/src/api/client.ts",
                39,
            ),
            (
                "web/src/api/client.ts::arch",
                "endpoint:http:POST:/api/missing",
                Relation::CallsEndpoint,
                "web/src/api/client.ts",
                41,
            ),
            (
                "endpoint:http:GET:/api/view/arch",
                "server/api.rs::api",
                Relation::HandledBy,
                "server/api.rs",
                11,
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

        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let view: serde_json::Value = serde_json::from_str(&engine.contracts("").unwrap()).unwrap();
        assert_eq!(view["summary"]["total_endpoints"], 3);
        assert_eq!(view["summary"]["connected_count"], 1);
        assert_eq!(
            view["summary"]["dangling_client_count"], 1,
            "占位端点=契约漂移"
        );
        assert_eq!(view["summary"]["orphan_server_count"], 1);
        assert_eq!(view["truncated"], false);
        assert_eq!(view["endpoints"][0]["protocol"], "http");
        assert_eq!(view["parties"][0]["side"], "client");

        // 纯内存口径:options_json 就是 ContractOptions,与宿主解析无关。
        let filtered: serde_json::Value = serde_json::from_str(
            &engine
                .contracts("{\"protocols\":[\"mcp\"],\"scope\":\"server\"}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(filtered["summary"]["total_endpoints"], 1);
        assert_eq!(filtered["endpoints"][0]["protocol"], "mcp");

        // 与直接调用核心投影逐字节一致:WASM 只做 JSON 适配,不加自己的口径。
        let direct = contracts_view(
            &engine.graph,
            &ContractOptions {
                protocols: vec![ContractProtocol::Mcp],
                scope: Some("server".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(direct.endpoints[0].health, ContractHealth::OrphanServer);
        assert_eq!(
            engine
                .contracts("{\"protocols\":[\"mcp\"],\"scope\":\"server\"}")
                .unwrap(),
            serde_json::to_string(&direct).unwrap()
        );
    }

    #[test]
    fn engine_projects_data_model_purely_in_memory() {
        use karta_core::{Confidence, DataViewMode, Edge, Node, data_model_view, table_id};

        let mut graph = Graph::new();
        let mut add_table = |name: &str, file: &str, line: u32, signature: Option<&str>| {
            let id = table_id(name).expect("表 ID");
            graph.add_node(Node {
                id: id.clone(),
                label: name.to_string(),
                kind: NodeKind::DbTable,
                file: file.into(),
                line,
                end_line: line,
                signature: signature.map(str::to_string),
                language: None,
            });
            id
        };
        let orders = add_table(
            "orders",
            "db/migrations/001_init.sql",
            3,
            Some("id: bigint PK"),
        );
        let users = add_table(
            "users",
            "db/migrations/001_init.sql",
            9,
            Some("id: bigint PK, email: text"),
        );
        let legacy = add_table(
            "legacy_events",
            "web/src/api/client.ts",
            20,
            Some("implicit_table"),
        );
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
                "crates/reporting/src/report.rs::emit",
                "emit",
                "crates/reporting/src/report.rs",
                40,
            ),
        ] {
            graph.add_node(Node {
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
                orders.as_str(),
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                13,
            ),
            (
                "crates/billing/src/sync.rs::sync",
                orders.as_str(),
                Relation::WritesTable,
                "crates/billing/src/sync.rs",
                31,
            ),
            (
                "crates/orders/src/repo.rs::create",
                legacy.as_str(),
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                14,
            ),
            (
                "crates/reporting/src/report.rs::emit",
                legacy.as_str(),
                Relation::WritesTable,
                "crates/reporting/src/report.rs",
                41,
            ),
            (
                orders.as_str(),
                users.as_str(),
                Relation::ForeignKey,
                "db/migrations/001_init.sql",
                5,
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

        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&engine.data_model("").unwrap()).unwrap();
        assert_eq!(view["mode"], "ownership");
        assert_eq!(view["summary"]["total_tables"], 3);
        assert_eq!(view["summary"]["shared_write_count"], 2);
        assert_eq!(view["summary"]["implicit_count"], 1);
        assert_eq!(view["tables"][0]["id"], "table:orders");
        assert_eq!(view["tables"][1]["id"], "table:legacy_events");
        assert_eq!(view["tables"][1]["is_shared_write"], true);
        assert_eq!(view["truncated"], false);

        // 纯内存口径:options_json 就是 DataModelOptions,与宿主解析无关。
        let filtered: serde_json::Value = serde_json::from_str(
            &engine
                .data_model("{\"mode\":\"erd\",\"focus_table\":\"users\",\"erd_hops\":1}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(filtered["mode"], "erd");
        assert_eq!(filtered["focus_table"], "table:users");
        assert_eq!(filtered["parties"].as_array().map(Vec::len), Some(0));
        assert_eq!(filtered["edges"].as_array().map(Vec::len), Some(1));

        // 与直接调用核心投影逐字节一致:WASM 只做 JSON 适配,不加自己的口径。
        let options = "{\"mode\":\"erd\",\"focus_table\":\"users\",\"erd_hops\":1}";
        let direct = data_model_view(
            &engine.graph,
            &DataModelOptions {
                mode: DataViewMode::Erd,
                focus_table: Some("users".into()),
                erd_hops: 1,
                ..DataModelOptions::default()
            },
        );
        assert_eq!(direct.tables[0].id, "table:users");
        assert_eq!(
            engine.data_model(options).unwrap(),
            serde_json::to_string(&direct).unwrap()
        );
    }

    #[test]
    fn reflexion_takes_host_parsed_spec_and_reports_four_states() {
        use karta_core::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        for (id, file, line) in [
            ("a/src/lib.rs::run", "a/src/lib.rs", 3),
            ("b/src/lib.rs::call", "b/src/lib.rs", 7),
        ] {
            graph.add_node(Node::file(file));
            graph.add_node(Node {
                id: id.into(),
                label: id.rsplit("::").next().unwrap_or(id).into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line,
                signature: None,
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a/src/lib.rs::run".into(),
            dst: "b/src/lib.rs::call".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("a/src/lib.rs".into()),
            line: 4,
        });
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        // 宿主给的 ArchSpec:allowlist 下 a → b 没被允许,应判违规。
        let spec = r#"{"version":1,"mode":"allowlist","modules":[
            {"id":"a","label":"A","include":["a/**"],"exclude":[]},
            {"id":"b","label":"B","include":["b/**"],"exclude":[]}
        ],"allow":[],"forbid":[]}"#;
        let view: serde_json::Value =
            serde_json::from_str(&engine.reflexion(spec, "").unwrap()).unwrap();
        assert_eq!(view["summary"]["divergent_count"], 1);
        assert_eq!(view["edges"][0]["state"], "divergent");
        assert_eq!(view["modules"].as_array().map(Vec::len), Some(2));

        // 大写关系名先归一化再判定(宿主与前端粘贴的 TOML 都可能带大小写)。
        let allowed = r#"{"version":1,"mode":"allowlist","modules":[
            {"id":"a","label":"A","include":["a/**"],"exclude":[]},
            {"id":"b","label":"B","include":["b/**"],"exclude":[]}
        ],"allow":[{"from":"a","to":"b","relations":["CALLS"]}],"forbid":[]}"#;
        let parsed = parse_arch_spec(allowed).unwrap();
        assert_eq!(parsed.allow[0].relations, vec!["calls".to_string()]);
        let view: serde_json::Value =
            serde_json::from_str(&engine.reflexion(allowed, "").unwrap()).unwrap();
        assert_eq!(view["summary"]["divergent_count"], 0);

        // 结构错误的配置在入口就被拒(未声明模块的规则),不会带病算出一张图。
        let broken = allowed.replace("\"to\":\"b\"", "\"to\":\"missing\"");
        let error = parse_arch_spec(&broken).expect_err("未声明模块必须报错");
        assert!(error.contains("missing"), "{error}");

        // 非法 spec JSON 也是错误,不静默当成空规则。
        assert!(parse_arch_spec("{").is_err());
    }

    #[test]
    fn export_diagram_renders_every_wired_view() {
        use karta_core::{Confidence, Edge, Node};

        // 最小图:一个文件 + 发布方/消费方 + 一条事件通道,足够验证导出链路。
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        for (id, file, line) in [
            ("src/lib.rs::send", "src/lib.rs", 4),
            ("src/lib.rs::handle", "src/lib.rs", 9),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: id.rsplit("::").next().unwrap_or(id).into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line,
                signature: None,
                language: Some("rust".into()),
            });
        }
        graph.add_node(Node {
            id: "event:kafka:order.created".into(),
            label: "kafka:order.created".into(),
            kind: NodeKind::EventChannel,
            file: "docs/asyncapi.json".into(),
            line: 3,
            end_line: 3,
            signature: None,
            language: None,
        });
        for (src, dst, relation, line) in [
            (
                "src/lib.rs::send",
                "event:kafka:order.created",
                Relation::PublishesEvent,
                6,
            ),
            (
                "event:kafka:order.created",
                "src/lib.rs::handle",
                Relation::SubscribesEvent,
                10,
            ),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some("src/lib.rs".into()),
                line,
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        let events = engine
            .export_diagram("{\"view\":\"events\",\"format\":\"mermaid\"}")
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&events).unwrap();
        assert_eq!(parsed["format"], "mermaid");
        assert_eq!(parsed["view"], "events");
        assert!(
            parsed["content"]
                .as_str()
                .unwrap_or_default()
                .starts_with("%% karta export"),
            "{}",
            parsed["content"]
        );

        let d2 = engine
            .export_diagram("{\"view\":\"events\",\"format\":\"d2\",\"max_nodes\":1}")
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&d2).unwrap();
        assert_eq!(parsed["node_count"], 1);
        assert_eq!(parsed["truncated"], true);

        // 反射导出需要宿主解析好的 TOML:导出器明确报错,不返回空图。
        let (view, request, options) =
            parse_export_args("{\"view\":\"reflexion\",\"format\":\"mermaid\"}").unwrap();
        let error = export_view(
            &engine.graph,
            &engine.graph_file,
            view,
            &request,
            &options,
            None,
        )
        .unwrap_err();
        assert!(error.contains("arch.toml"), "{error}");
        // 未知视图/格式同样是错误,不是默认值。
        assert!(
            parse_export_args("{\"view\":\"nope\"}")
                .unwrap_err()
                .contains("未知视图")
        );
        assert!(
            parse_export_args("{\"view\":\"events\",\"format\":\"svg\"}")
                .unwrap_err()
                .contains("format 只支持")
        );
    }
}
