//! 端到端:Java 解析器 + 索引 + 链接阶段在真实目录上的协作。
//!
//! 覆盖 `docs/design.md` §7.1 的跨文件解析顺序:导入收窄 → 全局唯一 → 多义丢弃。
//! 夹具刻意只放 Java 文件:本 crate 只注册 `JavaExtractor`,跨语言隔离由宿主的
//! 注册表保证。
//!
//! 注意:`karta_index::link::accepts` 规定**无限定**的 `calls` 引用只匹配自由函数,
//! 方法必须靠限定路径(`Helper.run()`)收窄,所以同包跨文件的可解析目标是类型引用
//! (`new Handler()`),而不是裸方法调用。

use std::fs;

use karta_index::{
    ExtractorRegistry, GraphFile, IndexCache, IndexOptions, IndexResult, build_index_cached,
    display_path,
};
use karta_java::JavaExtractor;
use karta_model::{Confidence, EdgeScope, Graph, Relation};

/// 建一个 Java 工作区:一个跨包静态调用、一个同包跨文件调用。
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    let files: &[(&str, &str)] = &[
        (
            "src/main/java/com/example/util/Helper.java",
            "package com.example.util;\n\npublic class Helper {\n    public static void run() {}\n}\n",
        ),
        (
            "src/main/java/com/example/app/Service.java",
            "package com.example.app;\n\nimport com.example.util.Helper;\n\npublic class Service {\n    public void handle() {\n        Helper.run();\n    }\n}\n",
        ),
        (
            "src/main/java/com/example/app/Handler.java",
            "package com.example.app;\n\npublic class Handler {\n    public void helper() {}\n}\n",
        ),
        (
            "src/main/java/com/example/app/Caller.java",
            "package com.example.app;\n\npublic class Caller {\n    public void go() {\n        new Handler();\n    }\n}\n",
        ),
    ];
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    dir
}

fn registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(JavaExtractor::new()));
    registry
}

fn index(dir: &std::path::Path) -> IndexResult {
    build_index_cached(
        dir,
        &IndexOptions::default(),
        &registry(),
        &IndexCache::default(),
    )
    .expect("索引失败")
}

/// 边的可比对集合(顺序无关)。
fn targets(graph: &Graph, src: &str, relation: Relation) -> Vec<String> {
    let mut targets: Vec<String> = graph
        .out_edges(src)
        .filter(|edge| edge.relation == relation)
        .map(|edge| edge.dst.clone())
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

#[test]
fn java_calls_resolve_across_files() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    assert_eq!(
        targets(
            graph,
            "src/main/java/com/example/app/Service.java::Service::handle",
            Relation::Calls
        ),
        ["src/main/java/com/example/util/Helper.java::Helper::run"],
        "Java: import 收窄后的跨文件调用"
    );
    assert_eq!(
        targets(
            graph,
            "src/main/java/com/example/app/Caller.java::Caller::go",
            Relation::References
        ),
        ["src/main/java/com/example/app/Handler.java::Handler"],
        "Java: 同包跨文件类型引用(`new Handler()` 不需要 import)"
    );
    let edge = graph
        .out_edges("src/main/java/com/example/app/Service.java::Service::handle")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("缺少 calls 边");
    assert_eq!(edge.confidence, Confidence::Inferred);
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn java_imports_edges_point_at_sibling_files() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    assert!(
        targets(
            graph,
            "file:src/main/java/com/example/app/Service.java",
            Relation::Imports
        )
        .contains(&"file:src/main/java/com/example/util/Helper.java".into()),
        "Java import 要落到具体文件"
    );
    // `package com.example.app;` 落成同包目录导入 → 索引归一化成 `dir:` 节点。
    assert!(
        graph.node("dir:src/main/java/com/example/app").is_some(),
        "同包目录节点应存在: {:?}",
        targets(
            graph,
            "file:src/main/java/com/example/app/Service.java",
            Relation::Imports
        )
    );
    assert!(
        targets(
            graph,
            "dir:src/main/java/com/example/app",
            Relation::Contains
        )
        .contains(&"file:src/main/java/com/example/app/Caller.java".into()),
        "包目录节点要 contains 包内文件"
    );
}

#[test]
fn coverage_reports_java() {
    let dir = workspace();
    let result = index(dir.path());
    let coverage = &result.manifest.coverage;
    let entry = coverage
        .get("java")
        .unwrap_or_else(|| panic!("缺少 java 的覆盖度: {coverage:?}"));
    assert_eq!(entry.files, 4, "Java 应有四个文件");
    assert_eq!(entry.extracted, entry.files, "Java 应全部抽取");
}

#[test]
fn incremental_rebuild_matches_full_for_java() {
    let dir = workspace();
    let first = index(dir.path());
    fs::write(
        dir.path().join("src/main/java/com/example/util/Helper.java"),
        "package com.example.util;\n\npublic class Helper {\n    public static void run() {}\n\n    public static void stop() {}\n}\n",
    )
    .expect("改写");
    let root = display_path(&fs::canonicalize(dir.path()).expect("canonicalize"));
    let cache = IndexCache {
        graph: Some(GraphFile::from_parts(
            &first.graph,
            &root,
            first.unresolved.clone(),
        )),
        manifest: Some(first.manifest.clone()),
        warnings: Vec::new(),
    };
    let incremental = build_index_cached(dir.path(), &IndexOptions::default(), &registry(), &cache)
        .expect("增量索引");
    assert_eq!(incremental.manifest.stats.parsed, 1);
    let full = index(dir.path());
    assert_eq!(incremental.graph.node_count(), full.graph.node_count());
    assert_eq!(
        targets(
            &incremental.graph,
            "src/main/java/com/example/app/Service.java::Service::handle",
            Relation::Calls
        ),
        targets(
            &full.graph,
            "src/main/java/com/example/app/Service.java::Service::handle",
            Relation::Calls
        )
    );
}

/// `import static a.b.C.run;` 之后的裸 `run()`:靠「成员名 → 类型短名」事实跨文件收窄。
#[test]
fn static_import_resolves_cross_file_call() {
    let dir = tempfile::tempdir().expect("临时目录");
    let files: &[(&str, &str)] = &[
        (
            "src/main/java/com/example/util/Helper.java",
            "package com.example.util;\n\npublic class Helper {\n    public static void run() {}\n}\n",
        ),
        (
            "src/main/java/com/example/app/Service.java",
            "package com.example.app;\n\nimport static com.example.util.Helper.run;\n\npublic class Service {\n    public void handle() {\n        run();\n    }\n}\n",
        ),
    ];
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    let result = index(dir.path());
    assert_eq!(
        targets(
            &result.graph,
            "src/main/java/com/example/app/Service.java::Service::handle",
            Relation::Calls
        ),
        ["src/main/java/com/example/util/Helper.java::Helper::run"],
        "static 导入的裸调用要落到声明类的方法: {:?}",
        result
            .graph
            .out_edges("src/main/java/com/example/app/Service.java::Service::handle")
            .collect::<Vec<_>>()
    );
}

/// `src/test/**` 的调用边在链接之后仍是 `EdgeScope::Test`。
#[test]
fn java_test_source_calls_stay_in_test_scope() {
    let dir = tempfile::tempdir().expect("临时目录");
    let files: &[(&str, &str)] = &[
        (
            "src/main/java/com/example/util/Helper.java",
            "package com.example.util;\n\npublic class Helper {\n    public static void run() {}\n}\n",
        ),
        (
            "src/test/java/com/example/app/ServiceTest.java",
            "package com.example.app;\n\nimport static com.example.util.Helper.run;\n\npublic class ServiceTest {\n    public void handle() {\n        run();\n    }\n}\n",
        ),
    ];
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    let result = index(dir.path());
    let edge = result
        .graph
        .out_edges("src/test/java/com/example/app/ServiceTest.java::ServiceTest::handle")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("测试源码对生产方法的调用要落边");
    assert_eq!(
        edge.dst,
        "src/main/java/com/example/util/Helper.java::Helper::run"
    );
    assert_eq!(edge.scope, EdgeScope::Test, "链接阶段不得洗掉测试作用域");
}
