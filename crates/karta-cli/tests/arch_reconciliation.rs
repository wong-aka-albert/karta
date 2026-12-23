//! 架构规则求值、CLI 门禁、Bridge 治理投影与草案生成的跨层对账。
//!
//! 这里只通过对外契约验证：真实 CLI 子进程、真实本地 HTTP Bridge，以及同一份
//! 落盘图/`karta.arch.toml`，避免在测试里复刻生产过滤逻辑。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output};

use karta_index::GraphFile;
use karta_model::graph::{Confidence, Edge, EdgeScope, Node, NodeKind, Provenance};
use karta_model::{Graph, Relation};
use karta_viz_server::{Bridge, ServerHandle};

fn function_node(file: &str, name: &str) -> Node {
    Node {
        id: format!("{file}::{name}"),
        label: name.into(),
        kind: NodeKind::Function,
        file: file.into(),
        line: 1,
        end_line: 2,
        signature: None,
        language: Some("rust".into()),
        doc: None,
        deprecated: false,
    }
}

fn call(src_file: &str, src: &str, dst_file: &str, dst: &str) -> Edge {
    Edge {
        src: format!("{src_file}::{src}"),
        dst: format!("{dst_file}::{dst}"),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some(src_file.into()),
        line: 2,
        scope: EdgeScope::Production,
        provenance: Provenance::StaticNormalized,
    }
}

struct Workspace {
    _dir: tempfile::TempDir,
    graph_path: PathBuf,
    config_path: PathBuf,
}

impl Workspace {
    fn save(graph: &Graph, config: &str) -> Self {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        let root_text = karta_index::display_path(root);
        let graph_path = root.join(".karta/graph.json");
        std::fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        GraphFile::from_graph(graph, &root_text)
            .save_atomic(&graph_path)
            .expect("写图");
        let config_path = root.join("karta.arch.toml");
        std::fs::write(&config_path, config).expect("写规则");
        Self {
            _dir: dir,
            graph_path,
            config_path,
        }
    }

    fn bridge(&self) -> ServerHandle {
        Bridge::open(&self.graph_path, None)
            .expect("打开 Bridge")
            .spawn(0)
            .expect("启动 Bridge")
    }

    fn check(&self, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_karta"))
            .args(["arch", "check", "--graph"])
            .arg(&self.graph_path)
            .arg("--config")
            .arg(&self.config_path)
            .args(extra)
            .output()
            .expect("运行 karta arch check")
    }
}

fn http_json(address: SocketAddr, path: &str) -> serde_json::Value {
    let mut stream = TcpStream::connect(address).expect("连接 Bridge");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .expect("写请求");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("读响应");
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("HTTP 头分隔");
    let headers = String::from_utf8_lossy(&response[..split]);
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
    let body = &response[split + 4..];
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked(body)
    } else {
        body.to_vec()
    };
    serde_json::from_slice(&body).expect("JSON 响应")
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|window| window == b"\r\n")
            .expect("chunk size line");
        let size_text = std::str::from_utf8(&body[..line_end]).expect("hex chunk size");
        let size =
            usize::from_str_radix(size_text.split(';').next().unwrap_or(size_text).trim(), 16)
                .expect("valid chunk size");
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    decoded
}

fn reconcile_graph() -> Graph {
    let mut graph = Graph::new();
    for (file, names) in [
        ("a/src/lib.rs", &["entry"][..]),
        ("b/src/lib.rs", &["run"][..]),
        ("c/src/lib.rs", &["run"][..]),
        ("qa/tests/it.rs", &["check"][..]),
    ] {
        graph.add_node(Node::file_with_meta(file, 12, Some("rust")));
        for name in names {
            graph.add_node(function_node(file, name));
        }
    }
    // 生产直接调用：默认保留。
    graph.add_edge(call("a/src/lib.rs", "entry", "b/src/lib.rs", "run"));
    // 启发式推断边：默认保留，extracted_only 时排除。
    graph.add_edge(Edge {
        confidence: Confidence::Inferred,
        provenance: Provenance::HeuristicAst,
        ..call("a/src/lib.rs", "entry", "c/src/lib.rs", "run")
    });
    // 测试作用域边：默认隐藏，include_tests 时纳入。
    graph.add_edge(Edge {
        scope: EdgeScope::Test,
        ..call("qa/tests/it.rs", "check", "b/src/lib.rs", "run")
    });
    graph
}

const RECONCILE_CONFIG: &str = r#"
version = 2
mode = "denylist"

[domains.a]
include_globs = ["a/src/**"]
locked = true

[domains.b]
include_globs = ["b/src/**"]
locked = true

[domains.c]
include_globs = ["c/src/**"]
locked = true

[domains.tests]
include_globs = ["qa/tests/**"]
locked = true
"#;

#[test]
fn web_domains_and_cli_check_agree_on_summary_and_edge_states_for_both_filter_modes() {
    let workspace = Workspace::save(&reconcile_graph(), RECONCILE_CONFIG);
    let server = workspace.bridge();
    let address = server.local_addr();

    for (cli_flags, web_query, expected_files, expected_edges) in [
        (&[][..], "", 3u64, 2u64),
        (
            &["--include-tests", "--extracted-only"][..],
            "?hide_tests=false&extracted_only=true",
            4,
            2,
        ),
    ] {
        let cli = workspace.check(&[&["--format", "json"][..], cli_flags].concat());
        assert!(
            cli.status.success(),
            "CLI 默认/过滤口径不应有违规: {}",
            String::from_utf8_lossy(&cli.stderr)
        );
        let cli_json: serde_json::Value = serde_json::from_slice(&cli.stdout).expect("CLI JSON");
        let web = http_json(address, &format!("/api/view/domains{web_query}"));
        let web_rules = &web["reflexion"];
        assert_eq!(
            web_rules["summary"], cli_json["summary"],
            "Web 与 CLI 的 summary 必须逐字段全等({web_query})"
        );
        assert_eq!(
            cli_json["summary"]["file_count"], expected_files,
            "{web_query}"
        );
        assert_eq!(
            cli_json["summary"]["convergent_count"], expected_edges,
            "{web_query}"
        );
        assert_eq!(web_rules["truncated"], false);

        let cli_states: std::collections::BTreeMap<(String, String), String> = cli_json["edges"]
            .as_array()
            .expect("CLI edges")
            .iter()
            .map(|edge| {
                (
                    (
                        edge["src"].as_str().unwrap_or_default().to_string(),
                        edge["dst"].as_str().unwrap_or_default().to_string(),
                    ),
                    edge["state"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        assert_eq!(cli_states.len(), expected_edges as usize);
        for edge in web_rules["edges"].as_array().expect("Web 规则边") {
            let key = (
                edge["src"].as_str().unwrap_or_default().to_string(),
                edge["dst"].as_str().unwrap_or_default().to_string(),
            );
            assert_eq!(
                cli_states.get(&key).map(String::as_str),
                edge["state"].as_str(),
                "Web 下发的每条边必须与 CLI 状态一致: {key:?}"
            );
        }
        // 画布实际返回的聚合边也必须命中同一份规则状态，而不是因截断落回 unmapped。
        for edge in web["edges"].as_array().expect("治理画布边") {
            let key = (
                edge["src"].as_str().unwrap_or_default().to_string(),
                edge["dst"].as_str().unwrap_or_default().to_string(),
            );
            assert_eq!(
                cli_states.get(&key).map(String::as_str),
                edge["state"].as_str(),
                "画布边 {key:?} 必须与 CLI 同态"
            );
        }
    }
}

fn over_budget_workspace() -> Workspace {
    let mut graph = Graph::new();
    graph.add_node(Node::file_with_meta("a/src/lib.rs", 10, Some("rust")));
    let mut config = String::from(
        "version = 2\nmode = \"denylist\"\n\n[domains.a]\ninclude_globs = [\"a/**\"]\nlocked = true\n",
    );
    for index in 0..201 {
        let id = format!("m{index:03}");
        let path = format!("{id}/src/lib.rs");
        graph.add_node(Node::file_with_meta(&path, 10, Some("rust")));
        graph.add_edge(Edge {
            src: "file:a/src/lib.rs".into(),
            dst: format!("file:{path}"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("a/src/lib.rs".into()),
            line: 1,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        });
        config.push_str(&format!(
            "\n[domains.{id}]\ninclude_globs = [\"{id}/**\"]\nlocked = true\n"
        ));
    }
    config.push_str(
        "\n[[forbid]]\nfrom = \"a\"\nto = \"m200\"\nreason = \"第 201 条边也必须被 CI 拦截\"\n",
    );
    Workspace::save(&graph, &config)
}

#[test]
fn cli_json_and_sarif_report_the_violation_beyond_the_display_budget() {
    let workspace = over_budget_workspace();

    let json = workspace.check(&["--format", "json"]);
    assert_eq!(
        json.status.code(),
        Some(1),
        "全量违规必须阻断; stderr={}",
        String::from_utf8_lossy(&json.stderr)
    );
    let view: serde_json::Value = serde_json::from_slice(&json.stdout).expect("完整 JSON");
    assert_eq!(view["summary"]["convergent_count"], 200);
    assert_eq!(view["summary"]["divergent_count"], 1);
    let edges = view["edges"].as_array().expect("edges");
    assert_eq!(edges.len(), 201, "CLI 不得吃展示预算的 200 条截断");
    let tail = edges
        .iter()
        .find(|edge| edge["src"] == "a" && edge["dst"] == "m200")
        .expect("第 201 条违规边");
    assert_eq!(tail["state"], "divergent");
    assert_eq!(tail["reason"], "第 201 条边也必须被 CI 拦截");

    let sarif = workspace.check(&["--format", "sarif"]);
    assert_eq!(sarif.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&sarif.stdout).expect("SARIF JSON");
    let results = report["runs"][0]["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "SARIF 必须包含预算点之后的违规");
    assert!(
        results[0]["message"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("a") && text.contains("m200")),
        "{}",
        results[0]
    );

    // Bridge 的规则详情列表可以按预算截断，但摘要与优先保留的违规必须正确。
    let server = workspace.bridge();
    let web = http_json(server.local_addr(), "/api/view/domains");
    assert_eq!(web["reflexion"]["summary"], view["summary"]);
    assert_eq!(web["reflexion"]["truncated"], true);
    assert_eq!(
        web["reflexion"]["edges"].as_array().map(Vec::len),
        Some(200)
    );
    assert_eq!(web["reflexion"]["edges"][0]["dst"], "m200");
    assert_eq!(web["reflexion"]["edges"][0]["state"], "divergent");
    let canvas = web["edges"]
        .as_array()
        .expect("画布边")
        .iter()
        .find(|edge| edge["src"] == "a" && edge["dst"] == "m200")
        .unwrap_or_else(|| panic!("主画布保留违规边; got={web}"));
    assert_eq!(canvas["state"], "divergent");
}

#[test]
fn cli_and_bridge_arch_draft_share_defaults_and_content() {
    let workspace = Workspace::save(&reconcile_graph(), RECONCILE_CONFIG);

    let cli = Command::new(env!("CARGO_BIN_EXE_karta"))
        .args(["arch", "init", "--graph"])
        .arg(&workspace.graph_path)
        .arg("--stdout")
        .output()
        .expect("运行 karta arch init");
    assert!(
        cli.status.success(),
        "arch init 失败: {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli_draft = String::from_utf8(cli.stdout).expect("UTF-8 草案");
    assert!(cli_draft.contains("version = 2"));
    assert!(
        !cli_draft.contains("qa/tests"),
        "CLI 缺省必须隐藏测试文件:\n{cli_draft}"
    );

    let server = workspace.bridge();
    let web = http_json(server.local_addr(), "/api/arch/draft");
    assert_eq!(web["format"], "toml");
    assert_eq!(
        web["content"].as_str().map(str::trim_end),
        Some(cli_draft.trim_end()),
        "CLI 与 Bridge 缺省草案必须逐字节一致"
    );
    assert_eq!(
        web["modules"].as_u64(),
        Some(
            cli_draft
                .lines()
                .filter(|line| line.starts_with("[domains."))
                .count() as u64
        )
    );

    let with_tests = http_json(server.local_addr(), "/api/arch/draft?hide_tests=false");
    assert_ne!(
        with_tests["content"].as_str().map(str::trim_end),
        Some(cli_draft.trim_end()),
        "Bridge hide_tests=false 必须真的纳入测试文件"
    );
}
