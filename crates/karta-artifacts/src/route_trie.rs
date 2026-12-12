//! 路由段匹配的**制品侧入口** + 走真实 [`crate::ContractExtractor`] 的端到端回归。
//!
//! 段归一与段 Trie 的**唯一实现**在 `karta_core::route`:同一套段语义必须同时服务两处
//! 匹配,各维护一份必然漂移——
//! - 制品侧 [`crate::builder::Builder`]:**同文件**路由注册 ↔ 客户端字面量调用;
//! - 核心链接阶段 `karta_core::Linker`:**全仓**真实端点 ↔ 跨文件客户端调用。
//!
//! 本文件因此只做两件事:
//! - 把核心的 `RouteTrie`/`Segments` 以 crate 内名字转出给 [`crate::builder`] 与
//!   [`crate::prefix`];
//! - 保留"真实提取器 → 分片 → 核心链接"的端到端回归:同文件段级汇合、`method` 隔离、
//!   静态优先,以及跨文件参数路由(`GET /users/42` ↔ 别的文件里定义的 `GET /users/{param}`)。

pub(crate) use karta_core::route::{RouteTrie, Segments};

#[cfg(test)]
mod tests {
    //! 端到端:走真实 [`crate::ContractExtractor`] 的分片产出,以及在核心链接阶段
    //! 跨文件汇合后的边(`calls_endpoint`)、精度与"无字面量占位"。

    use karta_core::{
        ArtifactExtractor, FileFragment, Graph, Language, Node, NodeKind, Provenance, Relation,
        SourceFile, link_into_detailed, merge_fragment,
    };

    use crate::ContractExtractor;

    /// 构造一个最小 AST 既有函数节点。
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
        }
    }

    /// 跑一遍契约补充扫描,并按索引期顺序把 AST 分片与制品分片合并。
    ///
    /// 合并的方向与 `index.rs` 一致:AST 分片是基础,制品分片只追加——链接阶段要能看到
    /// AST 函数节点(引用的 `src`)与制品端点节点,否则所有 `calls_endpoint` 都会因源节点
    /// 缺失被丢弃。
    fn enrich(language: Language, path: &str, source: &str, nodes: Vec<Node>) -> FileFragment {
        let file = SourceFile {
            path,
            source,
            language,
        };
        let mut base = FileFragment {
            nodes,
            ..FileFragment::default()
        };
        let extra = ContractExtractor::new()
            .enrich_source(&file, &base)
            .expect("契约补充扫描不该失败");
        merge_fragment(&mut base, extra);
        base
    }

    /// 端点节点 ID(排序)。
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

    /// `calls_endpoint` 引用的 (src, name, line, provenance)。
    fn call_refs(fragment: &FileFragment) -> Vec<(String, String, u32, Provenance)> {
        let mut refs: Vec<(String, String, u32, Provenance)> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == Relation::CallsEndpoint)
            .map(|reference| {
                (
                    reference.src.clone(),
                    reference.name.clone(),
                    reference.line,
                    reference.provenance,
                )
            })
            .collect();
        refs.sort();
        refs
    }

    /// 把若干分片合并成一张图并跑核心链接(与索引期同样的顺序:先节点边,再引用)。
    fn link_fragments(fragments: Vec<FileFragment>) -> (Graph, karta_core::LinkOutcome) {
        let mut merged = FileFragment::default();
        for fragment in fragments {
            merge_fragment(&mut merged, fragment);
        }
        let mut graph = Graph::new();
        for node in &merged.nodes {
            graph.add_node(node.clone());
        }
        for edge in &merged.edges {
            graph.add_edge(edge.clone());
        }
        let outcome = link_into_detailed(&mut graph, &merged.unresolved);
        (graph, outcome)
    }

    // -----------------------------------------------------------------------
    // 端到端:同文件路由注册 / 客户端调用
    // -----------------------------------------------------------------------

    #[test]
    fn duplicate_patterns_register_one_endpoint() {
        // 同一 pattern 的两种占位写法:归一后是同一个端点,只留第一次注册。
        let source = r#"
fn app() -> Router {
    Router::new()
        .route("/users/:id", get(user))
        .route("/users/{userId}", get(user))
}
"#;
        let nodes = vec![
            function("f::app", "app", "src/router.rs", 2, 7),
            function("f::user", "user", "src/router.rs", 20, 21),
        ];
        let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
        assert_eq!(
            endpoint_ids(&fragment),
            vec!["endpoint:http:GET:/users/{param}".to_string()]
        );
        let handled: Vec<&karta_core::Edge> = fragment
            .edges
            .iter()
            .filter(|edge| edge.relation == Relation::HandledBy)
            .collect();
        assert_eq!(handled.len(), 1, "重复 pattern 不该补第二条 handled_by");
        assert_eq!(handled[0].provenance, Provenance::StaticNormalized);
    }

    #[test]
    fn express_nested_prefix_and_client_literal_meet_in_the_segment_trie() {
        // JS:前缀拼接后的 `/api/users/:id` 与同文件的 `fetch("/api/users/42")` 段级汇合。
        let source = r#"
const router = express.Router();
router.get("/users/:id", getUser);
app.use("/api", router);

export async function load() {
  await fetch("/api/users/42");
}
"#;
        let nodes = vec![function("j::load", "load", "web/client.js", 6, 8)];
        let fragment = enrich(Language::JavaScript, "web/client.js", source, nodes);
        assert_eq!(
            endpoint_ids(&fragment),
            vec!["endpoint:http:GET:/api/users/{param}".to_string()]
        );
        assert_eq!(
            call_refs(&fragment),
            vec![(
                "j::load".to_string(),
                "endpoint:http:GET:/api/users/{param}".to_string(),
                7,
                Provenance::StaticNormalized,
            )]
        );
    }

    #[test]
    fn client_calls_match_registered_parameter_routes() {
        // 同一文件里:服务端登记 `/users/:id`,客户端用具体 id 调用 → 段级命中参数路由。
        let source = r#"
fn app() -> Router {
    Router::new().route("/users/:id", get(user))
}

async fn fetch_one() -> Result<()> {
    reqwest::get("/users/42").await?;
    Ok(())
}
"#;
        let nodes = vec![
            function("f::app", "app", "src/router.rs", 2, 4),
            function("f::fetch_one", "fetch_one", "src/router.rs", 6, 9),
            function("f::user", "user", "src/router.rs", 20, 21),
        ];
        let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
        assert_eq!(
            call_refs(&fragment),
            vec![(
                "f::fetch_one".to_string(),
                "endpoint:http:GET:/users/{param}".to_string(),
                7,
                Provenance::StaticNormalized,
            )]
        );
    }

    #[test]
    fn overlapping_routes_pick_the_static_branch() {
        let source = r#"
fn app() -> Router {
    Router::new()
        .route("/users/me", get(me))
        .route("/users/:id", get(user))
}

async fn fetch_me() -> Result<()> {
    reqwest::get("/users/me").await?;
    Ok(())
}

async fn fetch_one() -> Result<()> {
    reqwest::get("/users/7").await?;
    Ok(())
}
"#;
        let nodes = vec![
            function("f::app", "app", "src/router.rs", 2, 7),
            function("f::fetch_me", "fetch_me", "src/router.rs", 9, 12),
            function("f::fetch_one", "fetch_one", "src/router.rs", 14, 17),
            function("f::me", "me", "src/router.rs", 30, 31),
            function("f::user", "user", "src/router.rs", 32, 33),
        ];
        let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
        assert_eq!(
            call_refs(&fragment)
                .into_iter()
                .map(|(_, name, _, _)| name)
                .collect::<Vec<String>>(),
            vec![
                "endpoint:http:GET:/users/me".to_string(),
                "endpoint:http:GET:/users/{param}".to_string(),
            ],
            "具体调用按段命中:静态分支优先,其余落到参数路由"
        );
    }

    #[test]
    fn client_method_never_borrows_another_methods_route() {
        let source = r#"
fn app() -> Router {
    Router::new().route("/users", post(create))
}

async fn fetch_one() -> Result<()> {
    reqwest::get("/users").await?;
    Ok(())
}
"#;
        let nodes = vec![
            function("f::app", "app", "src/router.rs", 2, 4),
            function("f::fetch_one", "fetch_one", "src/router.rs", 6, 9),
            function("f::create", "create", "src/router.rs", 20, 21),
        ];
        let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
        assert_eq!(
            call_refs(&fragment),
            vec![(
                "f::fetch_one".to_string(),
                "endpoint:http:GET:/users".to_string(),
                7,
                Provenance::StaticNormalized,
            )],
            "GET 调用不能落到 POST 路由上"
        );
    }

    #[test]
    fn prefix_spellings_do_not_drop_nested_groups() {
        // `/api/` 与 `/api` 是同一个前缀:不该因为写法不同就把整组路由丢掉。
        let source = r#"
fn api_routes() -> Router {
    Router::new().route("/arch", get(arch))
}

fn app() -> Router {
    let api = api_routes();
    Router::new()
        .nest("/api/", api)
        .nest("/api", api)
}
"#;
        let nodes = vec![
            function("f::api_routes", "api_routes", "src/router.rs", 2, 4),
            function("f::app", "app", "src/router.rs", 6, 11),
            function("f::arch", "arch", "src/router.rs", 20, 21),
        ];
        let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
        assert_eq!(
            endpoint_ids(&fragment),
            vec!["endpoint:http:GET:/api/arch".to_string()]
        );
    }

    // -----------------------------------------------------------------------
    // 端到端:跨文件参数路由必须经核心的全仓段 Trie 汇合
    // -----------------------------------------------------------------------

    #[test]
    fn cross_file_parameter_route_meets_in_the_repository_trie() {
        // 分片 1(服务端,`server/src/routes.rs`):静态 `/users/me` + 参数 `/users/:id`。
        let server = enrich(
            Language::Rust,
            "server/src/routes.rs",
            r#"
fn app() -> Router {
    Router::new()
        .route("/users/me", get(me))
        .route("/users/:id", get(user))
}
"#,
            vec![
                function("s::app", "app", "server/src/routes.rs", 2, 6),
                function("s::me", "me", "server/src/routes.rs", 20, 21),
                function("s::user", "user", "server/src/routes.rs", 22, 23),
            ],
        );
        // 分片 2(客户端,`client/src/api.rs`):与注册处**不同文件**的字面量调用。
        let client = enrich(
            Language::Rust,
            "client/src/api.rs",
            r#"
async fn load_user() -> Result<()> {
    reqwest::get("/users/42").await?;
    Ok(())
}

async fn load_me() -> Result<()> {
    reqwest::get("/users/me").await?;
    Ok(())
}
"#,
            vec![
                function("c::load_user", "load_user", "client/src/api.rs", 2, 5),
                function("c::load_me", "load_me", "client/src/api.rs", 7, 10),
            ],
        );

        // 以字面量路径发引用:客户端分片里没有路由表,`calls_target` 只能给字面量 ID。
        assert_eq!(
            call_refs(&client)
                .into_iter()
                .map(|(src, name, _, _)| (src, name))
                .collect::<Vec<(String, String)>>(),
            vec![
                (
                    "c::load_me".to_string(),
                    "endpoint:http:GET:/users/me".to_string()
                ),
                (
                    "c::load_user".to_string(),
                    "endpoint:http:GET:/users/42".to_string()
                ),
            ],
            "单文件视野看不到别的文件的参数路由"
        );

        let (graph, outcome) = link_fragments(vec![server, client]);

        // 参数路由汇合:具体 id 落到 `/users/{param}`,静态分支优先。
        let call = |src: &str| {
            graph
                .out_edges(src)
                .find(|edge| edge.relation == Relation::CallsEndpoint)
                .map(|edge| edge.dst.clone())
        };
        assert_eq!(
            call("c::load_user").as_deref(),
            Some("endpoint:http:GET:/users/{param}"),
            "跨文件 `GET /users/42` 必须连到 `GET /users/{{param}}`"
        );
        assert_eq!(
            call("c::load_me").as_deref(),
            Some("endpoint:http:GET:/users/me"),
            "静态 `/users/me` 优先于参数路由"
        );
        // 命中真实定义 → 不物化字面量占位。
        assert_eq!(outcome.stats.materialized, 0, "不许物化字面量占位");
        assert_eq!(outcome.stats.ambiguous, 0);
        assert!(
            graph.node("endpoint:http:GET:/users/42").is_none(),
            "连上真实端点后不能留下 `/users/42` 占位节点"
        );
        assert!(
            graph
                .node("endpoint:http:GET:/users/{param}")
                .is_some_and(|node| node.signature.is_none()),
            "参数端点必须是真实定义,不是占位"
        );
        assert!(
            graph
                .edges()
                .iter()
                .filter(|edge| edge.relation == Relation::CallsEndpoint)
                .all(|edge| edge.provenance == Provenance::StaticNormalized),
            "调用处的字面量是静态归一化事实,链接阶段不抬精度: {:?}",
            graph
                .edges()
                .iter()
                .filter(|edge| edge.relation == Relation::CallsEndpoint)
                .collect::<Vec<_>>()
        );
        assert!(graph.validate().is_empty(), "占位/定义必须闭合");
    }

    #[test]
    fn cross_file_call_without_any_route_still_materializes_a_placeholder() {
        // 没有路由定义时行为不变:`calls_endpoint` 仍物化契约漂移占位,保证零悬空边。
        let client = enrich(
            Language::Rust,
            "client/src/api.rs",
            r#"
async fn load_org() -> Result<()> {
    reqwest::get("/orgs/7").await?;
    Ok(())
}
"#,
            vec![function(
                "c::load_org",
                "load_org",
                "client/src/api.rs",
                2,
                5,
            )],
        );
        let (graph, outcome) = link_fragments(vec![client]);

        assert_eq!(outcome.stats.materialized, 1);
        let placeholder = graph
            .node("endpoint:http:GET:/orgs/7")
            .expect("无路由时仍要物化占位");
        assert_eq!(
            placeholder.signature.as_deref(),
            Some("unresolved_endpoint"),
            "占位节点必须能被视图识别成契约漂移"
        );
        assert_eq!(placeholder.file, "client/src/api.rs");
        assert!(graph.validate().is_empty());
    }

    // -----------------------------------------------------------------------
    // provenance 精度
    // -----------------------------------------------------------------------

    #[test]
    fn provenance_keeps_name_heuristics_low() {
        // handler 不在本文件(只能靠名字跨文件解析)→ 不抬精度。
        let source = r#"
fn app() -> Router {
    Router::new().route("/users", get(handlers::list))
}
"#;
        let nodes = vec![function("f::app", "app", "src/router.rs", 2, 4)];
        let fragment = enrich(Language::Rust, "src/router.rs", source, nodes);
        let handled: Vec<&karta_core::UnresolvedRef> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == Relation::HandledBy)
            .collect();
        assert_eq!(handled.len(), 1);
        assert_eq!(
            handled[0].provenance,
            Provenance::HeuristicAst,
            "跨文件同名解析是名称启发式,不能标 StaticNormalized"
        );
        assert_eq!(handled[0].qualifier, "handlers");
    }

    #[test]
    fn provenance_marks_schema_contracts_and_static_normalized_facts() {
        // 外键只在 schema 声明里出现 → 数据模型契约锚定。
        let ddl = r#"
CREATE TABLE orgs (id BIGINT PRIMARY KEY);
CREATE TABLE users (
  id BIGINT PRIMARY KEY,
  org_id BIGINT REFERENCES orgs(id)
);
"#;
        let fragment = crate::DataExtractor::new()
            .extract_artifact("db/schema.sql", ddl)
            .expect("解析 DDL");
        let foreign: Vec<&karta_core::UnresolvedRef> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == Relation::ForeignKey)
            .collect();
        assert!(!foreign.is_empty(), "DDL 里的外键必须产出引用");
        assert!(
            foreign
                .iter()
                .all(|reference| reference.provenance == Provenance::ContractAnchored),
            "schema 声明是契约锚定事实: {foreign:?}"
        );

        // 同一份 DDL 里的读写引用是用法,不是契约 → 源码静态归一化。
        let seed = r#"
INSERT INTO orgs (id) VALUES (1);
SELECT id FROM orgs;
"#;
        let fragment = crate::DataExtractor::new()
            .extract_artifact("db/seed.sql", seed)
            .expect("解析迁移");
        let uses: Vec<&karta_core::UnresolvedRef> = fragment
            .unresolved
            .iter()
            .filter(|reference| {
                matches!(
                    reference.relation,
                    Relation::ReadsTable | Relation::WritesTable
                )
            })
            .collect();
        assert!(!uses.is_empty(), "迁移脚本必须产出读写引用");
        assert!(
            uses.iter()
                .all(|reference| reference.provenance == Provenance::StaticNormalized),
            "读写用法是静态归一化事实: {uses:?}"
        );
    }
}
