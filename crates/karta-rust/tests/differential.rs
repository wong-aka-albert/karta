//! 差分测试:把「独立真值(AST)」与「图输出」逐项比对,外加夹具基准图快照。
//!
//! 三层:
//! 1. **定义覆盖**:语法树里每个 `fn`/`struct`/`enum`/`trait`/`type`/`const`/`static`/
//!    `macro_rules!` 都必须有对应节点(名字 + 行号一致);
//! 2. **调用完整性**:每个自由函数调用(`f()` / `a::f()`)都必须落成 `calls` 边或
//!    未解析引用——不能凭空消失;
//! 3. **基准图快照**:整仓索引结果与 `tests/fixtures/expected_graph.json` 逐行比对,
//!    差异按"新增/消失"分类解释。用 `KARTA_RECORD=1 cargo test` 重新录制。
//!
//! 夹具源码存放在 `fixtures/corpus.json`(不是 `.rs` 文件),避免被本仓自己的索引
//! 当成源码扫描进去。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use karta_index::{
    Extractor, ExtractorRegistry, FileFragment, IndexCache, IndexOptions, SourceFile,
    build_index_cached,
};
use karta_model::{Graph, Language, NodeKind, Relation};
use karta_rust::RustExtractor;
use serde_json::{Value, json};
use tree_sitter::{Node as TsNode, Parser};

/// 夹具源码包。
const CORPUS: &str = include_str!("fixtures/corpus.json");
/// 基准图快照。
const EXPECTED: &str = include_str!("fixtures/expected_graph.json");

/// 解析夹具包。
fn corpus() -> Vec<(String, String)> {
    let value: Value = serde_json::from_str(CORPUS).expect("corpus.json 不是合法 JSON");
    let files = value
        .get("files")
        .and_then(Value::as_object)
        .expect("corpus.json 缺少 files");
    let mut entries: Vec<(String, String)> = files
        .iter()
        .map(|(path, source)| {
            (
                path.clone(),
                source.as_str().expect("源码必须是字符串").to_string(),
            )
        })
        .collect();
    entries.sort();
    entries
}

/// 把夹具写进临时目录。
fn materialize(dir: &Path) {
    for (path, source) in corpus() {
        let full = dir.join(&path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
}

/// 解析成语法树。
fn parse(source: &str) -> tree_sitter::Tree {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .expect("加载 Rust 语法");
    parser.parse(source, None).expect("解析器返回空树")
}

/// 抽取单文件分片。
fn fragment(path: &str, source: &str) -> FileFragment {
    RustExtractor::new()
        .extract(&SourceFile {
            path,
            source,
            language: Language::Rust,
        })
        .expect("抽取失败")
}

fn text<'a>(node: TsNode<'_>, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or_default()
}

/// 语法树里的条目声明(名字, 行号)。
fn ast_items(node: TsNode<'_>, source: &str, out: &mut BTreeSet<(String, u32)>) {
    let keep = matches!(
        node.kind(),
        "function_item"
            | "function_signature_item"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "const_item"
            | "static_item"
            | "macro_definition"
    );
    if keep
        && let Some(name) = node.child_by_field_name("name").or_else(|| {
            node.named_child(0)
                .filter(|child| child.kind() == "identifier")
        })
    {
        out.insert((
            text(name, source).to_string(),
            node.start_position().row as u32 + 1,
        ));
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        ast_items(child, source, out);
    }
}

/// 语法树里的自由函数调用(`f()` / `a::f()` / `f::<T>()`),名字 + 行号。
fn ast_free_calls(node: TsNode<'_>, source: &str, out: &mut BTreeSet<(String, u32)>) {
    if node.kind() == "call_expression"
        && let Some(function) = node.child_by_field_name("function")
    {
        let callee = match function.kind() {
            "identifier" => Some(function),
            "scoped_identifier" => function.child_by_field_name("name"),
            "generic_function" => function.child_by_field_name("function"),
            _ => None,
        };
        if let Some(callee) = callee {
            // `Vec::<u8>::new()` 这类外层 generic_function 需要再剥一层。
            let callee = if callee.kind() == "identifier" || callee.kind() == "scoped_identifier" {
                Some(callee)
            } else {
                callee.child_by_field_name("name")
            };
            if let Some(callee) = callee {
                let name = text(callee, source);
                if let Some(name) = name.rsplit("::").next() {
                    out.insert((name.to_string(), node.start_position().row as u32 + 1));
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        ast_free_calls(child, source, out);
    }
}

#[test]
fn every_ast_item_becomes_a_node() {
    for (path, source) in corpus() {
        let fragment = fragment(&path, &source);
        let actual: BTreeSet<(String, u32)> = fragment
            .nodes
            .iter()
            .filter(|node| node.kind != NodeKind::File)
            .map(|node| (node.label.clone(), node.line))
            .collect();
        let mut expected = BTreeSet::new();
        ast_items(parse(&source).root_node(), &source, &mut expected);

        let missing: Vec<&(String, u32)> = expected.difference(&actual).collect();
        assert!(
            missing.is_empty(),
            "{path}: 语法树里有、图里没有的条目: {missing:?}"
        );
    }
}

#[test]
fn every_free_call_becomes_an_edge_or_reference() {
    for (path, source) in corpus() {
        let fragment = fragment(&path, &source);
        let labels: std::collections::HashMap<&str, &str> = fragment
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.label.as_str()))
            .collect();
        let mut produced: BTreeSet<(String, u32)> = fragment
            .edges
            .iter()
            .filter(|edge| edge.relation == Relation::Calls)
            .filter_map(|edge| {
                labels
                    .get(edge.dst.as_str())
                    .map(|label| ((*label).to_string(), edge.line))
            })
            .collect();
        produced.extend(
            fragment
                .unresolved
                .iter()
                .filter(|reference| reference.relation == Relation::Calls)
                .map(|reference| (reference.name.clone(), reference.line)),
        );

        let mut expected = BTreeSet::new();
        ast_free_calls(parse(&source).root_node(), &source, &mut expected);
        let missing: Vec<&(String, u32)> = expected.difference(&produced).collect();
        assert!(
            missing.is_empty(),
            "{path}: 自由函数调用没有落成边或引用: {missing:?}"
        );
    }
}

/// 图快照:`节点|种类|名字|文件|起行|止行`、`边|关系|置信度|行`、
/// `链接输入|关系|名字|限定|行`(即解析器交给链接阶段的全部引用)。
fn snapshot(result: &karta_index::IndexResult) -> Value {
    let graph: &Graph = &result.graph;
    let mut nodes: Vec<String> = graph
        .nodes()
        .map(|node| {
            format!(
                "{}|{}|{}|{}|{}|{}",
                node.id,
                node.kind.as_str(),
                node.label,
                node.file,
                node.line,
                node.end_line
            )
        })
        .collect();
    nodes.sort();
    let mut edges: Vec<String> = graph
        .edges()
        .iter()
        .map(|edge| {
            format!(
                "{}|{}|{}|{}|{}",
                edge.src,
                edge.relation.as_str(),
                edge.dst,
                edge.confidence.as_str(),
                edge.line
            )
        })
        .collect();
    edges.sort();
    let mut references: Vec<String> = result
        .unresolved
        .iter()
        .map(|reference| {
            format!(
                "{}|{}|{}|{}|{}",
                reference.src,
                reference.relation.as_str(),
                reference.name,
                reference.qualifier,
                reference.line
            )
        })
        .collect();
    references.sort();
    json!({ "nodes": nodes, "edges": edges, "references": references })
}

/// 把差异说清楚:新增了什么、消失了什么。
fn explain(expected: &Value, actual: &Value) -> String {
    let mut lines = vec!["基准图与当前输出不一致:".to_string()];
    for key in ["nodes", "edges", "references"] {
        let expected_items: BTreeSet<String> = expected
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let actual_items: BTreeSet<String> = actual
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for added in actual_items.difference(&expected_items).take(10) {
            lines.push(format!("  + {key}: {added}"));
        }
        for removed in expected_items.difference(&actual_items).take(10) {
            lines.push(format!("  - {key}: {removed}"));
        }
    }
    lines.join("\n")
}

#[test]
fn golden_graph_snapshot() {
    let dir = tempfile::tempdir().expect("临时目录");
    materialize(dir.path());
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(RustExtractor::new()));
    let result = build_index_cached(
        dir.path(),
        &IndexOptions {
            threads: 1,
            ..Default::default()
        },
        &registry,
        &IndexCache::default(),
    )
    .expect("索引失败");
    let actual = snapshot(&result);

    if std::env::var("KARTA_RECORD").is_ok() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/expected_graph.json");
        let mut text = serde_json::to_string_pretty(&actual).expect("序列化快照");
        text.push('\n');
        fs::write(&path, text).expect("写入基准图");
        return;
    }

    let expected: Value =
        serde_json::from_str(EXPECTED).expect("expected_graph.json 不是合法 JSON");
    assert_eq!(expected, actual, "{}", explain(&expected, &actual));
}
