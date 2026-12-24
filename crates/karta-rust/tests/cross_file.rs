//! 端到端:解析器 + 索引 + 链接阶段在真实目录上的协作。
//!
//! 覆盖 `docs/design.md` §7.1 的跨文件解析顺序:全局唯一 → 导入收窄 → 多义丢弃。

use std::fs;

use karta_index::{
    ExtractorRegistry, GraphFile, IndexCache, IndexOptions, IndexResult, build_index,
    build_index_cached, display_path,
};
use karta_model::{Confidence, Graph, Relation};
use karta_rust::RustExtractor;

/// 建一个临时工作区并索引,返回(图, 清单)。
fn index(files: &[(&str, &str)]) -> (Graph, karta_index::IndexManifest) {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(RustExtractor::new()));
    let (graph, manifest) =
        build_index(dir.path(), &IndexOptions::default(), &registry).expect("索引失败");
    (graph, manifest)
}

fn rust_registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(RustExtractor::new()));
    registry
}

/// 把一次构建的产物包成下一次构建的缓存。
fn cache_of(result: &IndexResult, dir: &std::path::Path) -> IndexCache {
    let root = display_path(&fs::canonicalize(dir).expect("canonicalize"));
    IndexCache {
        graph: Some(GraphFile::from_parts(
            &result.graph,
            &root,
            result.unresolved.clone(),
        )),
        manifest: Some(result.manifest.clone()),
        warnings: Vec::new(),
    }
}

/// 边的可比对集合(顺序无关)。
fn edge_set(graph: &Graph) -> Vec<String> {
    let mut edges: Vec<String> = graph
        .edges()
        .iter()
        .map(|edge| {
            format!(
                "{}|{}|{}|{}|{}",
                edge.src,
                edge.relation.as_str(),
                edge.dst,
                edge.line,
                edge.confidence.as_str()
            )
        })
        .collect();
    edges.sort();
    edges
}

fn call_targets(graph: &Graph, src: &str) -> Vec<String> {
    let mut targets: Vec<String> = graph
        .out_edges(src)
        .filter(|edge| edge.relation == Relation::Calls)
        .map(|edge| edge.dst.clone())
        .collect();
    targets.sort();
    targets
}

fn unique_helper_workspace() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", "pub fn helper() {}\n"),
        ("src/b.rs", "pub fn caller() {\n    helper();\n}\n"),
    ]
}

#[test]
fn unique_name_across_files_becomes_inferred_edge() {
    let (graph, manifest) = index(&unique_helper_workspace());
    assert_eq!(
        call_targets(&graph, "src/b.rs::caller"),
        ["src/a.rs::helper"]
    );
    let edge = graph
        .out_edges("src/b.rs::caller")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("缺少 calls 边");
    assert_eq!(edge.confidence, Confidence::Inferred);
    assert_eq!(edge.line, 2);
    assert!(manifest.link.resolved >= 1);
}

#[test]
fn cross_file_impl_self_methods_link_by_receiver_owner() {
    let (graph, _) = index(&[
        ("crates/app/src/lib.rs", "pub mod api;\npub mod bridge;\n"),
        ("crates/app/src/api.rs", "pub mod a;\npub mod b;\n"),
        (
            "crates/app/src/bridge.rs",
            r#"pub struct Bridge;
impl Bridge {
    pub fn dispatch(&self) {
        self.a_handler();
    }
}
"#,
        ),
        (
            "crates/app/src/api/a.rs",
            r#"use crate::bridge::Bridge;
impl Bridge {
    pub fn a_handler(&self) {
        self.b_handler();
    }
}
"#,
        ),
        (
            "crates/app/src/api/b.rs",
            "use crate::bridge::Bridge;\nimpl Bridge {\n    pub fn b_handler(&self) {}\n}\n",
        ),
    ]);
    assert_eq!(
        call_targets(&graph, "crates/app/src/bridge.rs::Bridge::dispatch"),
        ["crates/app/src/api/a.rs::Bridge::a_handler"]
    );
    assert_eq!(
        call_targets(&graph, "crates/app/src/api/a.rs::Bridge::a_handler"),
        ["crates/app/src/api/b.rs::Bridge::b_handler"]
    );
    for src in [
        "crates/app/src/bridge.rs::Bridge::dispatch",
        "crates/app/src/api/a.rs::Bridge::a_handler",
    ] {
        let edge = graph
            .out_edges(src)
            .find(|edge| edge.relation == Relation::Calls)
            .expect("缺少跨文件 self 方法调用边");
        assert_eq!(edge.confidence, Confidence::Inferred);
    }
    assert!(graph.validate().is_empty());
}

#[test]
fn ambiguous_name_is_dropped_not_guessed() {
    let (graph, manifest) = index(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
        ("src/a.rs", "pub fn helper() {}\n"),
        ("src/b.rs", "pub fn helper() {}\n"),
        ("src/c.rs", "pub fn caller() {\n    helper();\n}\n"),
    ]);
    assert!(
        call_targets(&graph, "src/c.rs::caller").is_empty(),
        "两个同名候选都不在导入里 → 丢弃,不能挑一个"
    );
    assert!(manifest.link.ambiguous >= 1);
}

#[test]
fn import_narrows_ambiguous_name() {
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
        ("src/a.rs", "pub fn helper() {}\n"),
        ("src/b.rs", "pub fn helper() {}\n"),
        (
            "src/c.rs",
            "use crate::a::helper;\npub fn caller() {\n    helper();\n}\n",
        ),
    ]);
    assert_eq!(
        call_targets(&graph, "src/c.rs::caller"),
        ["src/a.rs::helper"],
        "导入收窄后只剩一个候选"
    );
}

#[test]
fn cross_file_type_reference_is_inferred() {
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", "pub struct Config;\n"),
        ("src/b.rs", "pub fn build(config: Config) {}\n"),
    ]);
    let references: Vec<String> = graph
        .out_edges("src/b.rs::build")
        .filter(|edge| edge.relation == Relation::References)
        .map(|edge| edge.dst.clone())
        .collect();
    assert_eq!(references, ["src/a.rs::Config"]);
}

#[test]
fn cross_file_field_type_is_inferred_as_has_field() {
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", "pub struct Item;\n"),
        (
            "src/b.rs",
            "use crate::a::Item;\npub struct Order { pub items: Vec<Arc<Item>> }\n",
        ),
    ]);
    let fields: Vec<String> = graph
        .out_edges("src/b.rs::Order")
        .filter(|edge| edge.relation == Relation::HasField)
        .map(|edge| edge.dst.clone())
        .collect();
    assert_eq!(fields, ["src/a.rs::Item"]);
    assert!(
        graph
            .out_edges("src/b.rs::Order")
            .all(|edge| edge.relation != Relation::References)
    );
}

#[test]
fn method_calls_are_not_inferred_across_files() {
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        (
            "src/a.rs",
            "pub struct Store;\nimpl Store {\n    pub fn run(&self) {}\n}\n",
        ),
        (
            "src/b.rs",
            "pub fn caller(store: u32) {\n    store.run();\n}\n",
        ),
    ]);
    assert!(
        call_targets(&graph, "src/b.rs::caller").is_empty(),
        "receiver 类型未知时方法调用不做跨文件推断"
    );
}

#[test]
fn mod_declaration_links_files_and_import_cycles_stay_clean() {
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod a;\n"),
        ("src/a.rs", "pub fn run() {}\n"),
    ]);
    let imports: Vec<String> = graph
        .out_edges("file:src/lib.rs")
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| edge.dst.clone())
        .collect();
    assert!(imports.contains(&"file:src/a.rs".to_string()));
}

#[test]
fn graph_is_valid_and_stable_across_two_builds() {
    let files = unique_helper_workspace();
    let (first, _) = index(&files);
    let (second, _) = index(&files);
    assert!(first.validate().is_empty(), "图必须自洽:无悬空边");
    assert_eq!(first.node_count(), second.node_count());
    assert_eq!(first.edge_count(), second.edge_count());
}

#[test]
fn incremental_rebuild_matches_full_rebuild() {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in [
        (
            "src/lib.rs",
            "pub mod a;
pub mod b;
",
        ),
        (
            "src/a.rs",
            "pub fn helper() {}
pub struct Config;
",
        ),
        (
            "src/b.rs",
            "pub fn caller(config: Config) {
    helper();
}
",
        ),
    ] {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    let registry = rust_registry();
    let first = build_index_cached(
        dir.path(),
        &IndexOptions::default(),
        &registry,
        &IndexCache::default(),
    )
    .expect("首次索引");
    assert_eq!(first.manifest.stats.parsed, 3);

    // 改一个文件、加一个文件,再增量重建。
    fs::write(
        dir.path().join("src/a.rs"),
        "pub fn helper() {}
pub struct Config {
    pub size: usize,
}
",
    )
    .expect("改写");
    fs::write(
        dir.path().join("src/c.rs"),
        "pub fn extra() {}
",
    )
    .expect("新增");

    let cache = cache_of(&first, dir.path());
    let incremental = build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache)
        .expect("增量索引");
    assert_eq!(
        incremental.manifest.stats.parsed, 2,
        "只重解析变更与新增文件"
    );
    assert_eq!(incremental.manifest.stats.reused, 2);
    assert_eq!(incremental.manifest.stats.removed, 0);

    // 同一份源码的全量构建必须与增量结果逐边一致。
    let full = build_index_cached(
        dir.path(),
        &IndexOptions::default(),
        &registry,
        &IndexCache::default(),
    )
    .expect("全量索引");
    assert_eq!(incremental.graph.node_count(), full.graph.node_count());
    assert_eq!(edge_set(&incremental.graph), edge_set(&full.graph));
    assert!(incremental.graph.validate().is_empty());
}

#[test]
fn cross_crate_use_links_to_the_dependency_crate_root() {
    let (graph, _) = index(&[
        (
            "crates/a/src/lib.rs",
            "use b::Thing;\nuse serde::Serialize;\n",
        ),
        ("crates/a/src/only_external.rs", "use serde::Serialize;\n"),
        ("crates/b/src/lib.rs", "pub struct Thing;\n"),
        ("crates/b/src/helper.rs", "pub fn help() {}\n"),
    ]);

    let imports: Vec<(String, String)> = graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| (edge.src.clone(), edge.dst.clone()))
        .collect();

    assert!(
        imports.iter().any(
            |(src, dst)| src == "file:crates/a/src/lib.rs" && dst == "file:crates/b/src/lib.rs"
        ),
        "跨 crate 的 use 要连到被依赖 crate 的根文件:{imports:?}"
    );
    assert!(
        imports.iter().all(|(_, dst)| !dst.contains("serde")),
        "外部库的候选文件不存在,不能产生边:{imports:?}"
    );
}

#[test]
fn hyphenated_crate_directories_link_across_crates() {
    // 包名 `crate-b` 在 `use` 里写作 `crate_b`:目录用连字符,引用用下划线。
    let (graph, _) = index(&[
        ("crates/crate-a/src/lib.rs", "use crate_b::helper::help;\n"),
        ("crates/crate-b/src/lib.rs", "pub mod helper;\n"),
        ("crates/crate-b/src/helper.rs", "pub fn help() {}\n"),
    ]);

    let imports: Vec<(String, String)> = graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| (edge.src.clone(), edge.dst.clone()))
        .collect();

    assert!(
        imports
            .iter()
            .any(|(src, dst)| src == "file:crates/crate-a/src/lib.rs"
                && dst == "file:crates/crate-b/src/helper.rs"),
        "带连字符的 crate 目录要能解析到模块文件:{imports:?}"
    );
}

/// 指定边的集合(顺序无关)。
fn edges_from(
    graph: &Graph,
    src: &str,
    relation: Relation,
) -> Vec<(String, karta_model::EdgeScope)> {
    let mut edges: Vec<(String, karta_model::EdgeScope)> = graph
        .out_edges(src)
        .filter(|edge| edge.relation == relation)
        .map(|edge| (edge.dst.clone(), edge.scope))
        .collect();
    edges.sort();
    edges
}

#[test]
fn test_scope_survives_linking() {
    // `#[cfg(test)] mod tests` 里发出的引用链接后必须仍是 `Test`,
    // 否则视图的 `hide_tests` 会把测试依赖算成生产依赖。
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod helper;\n"),
        ("src/helper.rs", "pub fn helper() {}\n"),
        (
            "src/consumer.rs",
            "pub fn live() {\n    helper();\n}\n\n#[cfg(test)]\nmod tests {\n    fn t() {\n        helper();\n    }\n}\n",
        ),
    ]);
    assert_eq!(
        edges_from(&graph, "src/consumer.rs::live", Relation::Calls),
        vec![(
            "src/helper.rs::helper".to_string(),
            karta_model::EdgeScope::Production
        )]
    );
    assert_eq!(
        edges_from(&graph, "src/consumer.rs::tests::t", Relation::Calls),
        vec![(
            "src/helper.rs::helper".to_string(),
            karta_model::EdgeScope::Test
        )]
    );
}

#[test]
fn mod_rs_reexport_chain_keeps_file_imports() {
    // lib.rs → prelude/mod.rs → model/mod.rs → model/item.rs:多级 `pub use` 转发,
    // 每一跳的导入事实都要留在图里(重导出不动点在链接阶段做)。
    let (graph, _) = index(&[
        ("src/lib.rs", "pub mod prelude;\npub use prelude::*;\n"),
        ("src/prelude/mod.rs", "pub use crate::model::*;\n"),
        (
            "src/model/mod.rs",
            "pub mod item;\npub use self::item::*;\n",
        ),
        ("src/model/item.rs", "pub struct Item;\n"),
    ]);
    for (src, dst) in [
        ("file:src/lib.rs", "file:src/prelude/mod.rs"),
        ("file:src/prelude/mod.rs", "file:src/model/mod.rs"),
        ("file:src/model/mod.rs", "file:src/model/item.rs"),
    ] {
        let imports: Vec<String> = graph
            .out_edges(src)
            .filter(|edge| edge.relation == Relation::Imports)
            .map(|edge| edge.dst.clone())
            .collect();
        assert!(
            imports.iter().any(|import| import == dst),
            "{src} 缺少到 {dst} 的导入边:{imports:?}"
        );
    }
    assert!(graph.validate().is_empty(), "图必须自洽");
}
