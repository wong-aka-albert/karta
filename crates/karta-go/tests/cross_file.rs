//! 端到端:Go 解析器 + 索引 + 链接阶段在真实目录上的协作。
//!
//! 覆盖 Go 的两条跨文件纪律:
//! - `import "example.com/mod/pkg/util"` 按后缀落到包目录节点 `dir:pkg/util`,
//!   再由包节点 `contains` 包内文件;
//! - 跨文件调用(`util.Helper()` 的包限定、同包 `Helper()` 的隐式包名)在链接阶段
//!   落成 `INFERRED` 边。

use std::fs;

use karta_go::GoExtractor;
use karta_index::{ExtractorRegistry, IndexCache, IndexOptions, IndexResult, build_index_cached};
use karta_model::{Confidence, EdgeScope, Graph, Relation};

/// 一个最小的 Go 工作区:两个包、三个文件。
fn workspace() -> tempfile::TempDir {
    workspace_of(&[
        (
            "pkg/util/util.go",
            "package util\n\nfunc Helper() int {\n\treturn 1\n}\n",
        ),
        (
            "pkg/util/other.go",
            "package util\n\nfunc Wrap() int {\n\treturn Helper()\n}\n",
        ),
        (
            "pkg/app/app.go",
            "package app\n\nimport \"example.com/mod/pkg/util\"\n\nfunc Run() int {\n\treturn util.Helper()\n}\n",
        ),
    ])
}

/// 按给定文件清单建临时工作区。
fn workspace_of(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    dir
}

fn registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(GoExtractor::new()));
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
fn cross_file_calls_resolve_through_package() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    assert_eq!(
        targets(graph, "pkg/app/app.go::app::Run", Relation::Calls),
        ["pkg/util/util.go::util::Helper"],
        "Go: 包限定调用"
    );
    assert_eq!(
        targets(graph, "pkg/util/other.go::util::Wrap", Relation::Calls),
        ["pkg/util/util.go::util::Helper"],
        "Go: 同包跨文件调用"
    );
    let edge = graph
        .out_edges("pkg/app/app.go::app::Run")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("缺少 calls 边");
    assert_eq!(edge.confidence, Confidence::Inferred);
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn package_import_becomes_directory_node() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    assert!(
        targets(graph, "file:pkg/app/app.go", Relation::Imports).contains(&"dir:pkg/util".into()),
        "Go 包导入要落成包节点(文件由包节点 contains): {:?}",
        targets(graph, "file:pkg/app/app.go", Relation::Imports)
    );
    assert!(
        targets(graph, "dir:pkg/util", Relation::Contains)
            .contains(&"file:pkg/util/util.go".into()),
        "包节点要 contains 包内文件"
    );
}

#[test]
fn coverage_reports_go_files() {
    let dir = workspace();
    let result = index(dir.path());
    let coverage = &result.manifest.coverage;
    let entry = coverage
        .get("go")
        .unwrap_or_else(|| panic!("缺少 go 的覆盖度: {coverage:?}"));
    assert_eq!(entry.files, 3, "三个 .go 文件都要被 Go 解析器接手");
    assert_eq!(entry.extracted, entry.files, "go 应全部抽取");
}

/// 同包跨文件的接收者方法调用:`c.Save()` 的限定名是类型 `Cache`,按它收窄。
#[test]
fn same_package_receiver_method_resolves_across_files() {
    let dir = workspace_of(&[
        (
            "pkg/util/cache.go",
            "package util\n\ntype Cache struct{}\n\nfunc (c *Cache) Save() int {\n\treturn 1\n}\n",
        ),
        (
            "pkg/util/bump.go",
            "package util\n\nfunc (c *Cache) Bump() int {\n\treturn c.Save()\n}\n",
        ),
    ]);
    let result = index(dir.path());
    assert_eq!(
        targets(
            &result.graph,
            "pkg/util/bump.go::util::Cache::Bump",
            Relation::Calls
        ),
        ["pkg/util/cache.go::util::Cache::Save"],
        "同包接收者方法要靠类型限定名收窄: {:?}",
        result
            .graph
            .out_edges("pkg/util/bump.go::util::Cache::Bump")
            .collect::<Vec<_>>()
    );
}

/// 别名导入:`u "example.com/mod/pkg/util"` 的 `u.Helper()` 要落到 `util` 包。
#[test]
fn alias_import_resolves_cross_package_call() {
    let dir = workspace_of(&[
        (
            "pkg/util/util.go",
            "package util\n\nfunc Helper() int {\n\treturn 1\n}\n",
        ),
        (
            "pkg/app/app.go",
            "package app\n\nimport u \"example.com/mod/pkg/util\"\n\nfunc Run() int {\n\treturn u.Helper()\n}\n",
        ),
    ]);
    let result = index(dir.path());
    assert_eq!(
        targets(&result.graph, "pkg/app/app.go::app::Run", Relation::Calls),
        ["pkg/util/util.go::util::Helper"],
        "别名导入的跨包调用: {:?}",
        result
            .graph
            .out_edges("pkg/app/app.go::app::Run")
            .collect::<Vec<_>>()
    );
}

/// 测试文件的调用边在链接之后仍然是 `EdgeScope::Test`(默认视图据此隔离)。
#[test]
fn test_file_calls_stay_in_test_scope_after_linking() {
    let dir = workspace_of(&[
        (
            "pkg/util/util.go",
            "package util\n\nfunc Helper() int {\n\treturn 1\n}\n",
        ),
        (
            "pkg/util/util_test.go",
            "package util\n\nfunc TestHelper(t *T) int {\n\treturn Helper()\n}\n",
        ),
    ]);
    let result = index(dir.path());
    let edge = result
        .graph
        .out_edges("pkg/util/util_test.go::util::TestHelper")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("测试文件对生产函数的调用要落边");
    assert_eq!(edge.dst, "pkg/util/util.go::util::Helper");
    assert_eq!(
        edge.scope,
        EdgeScope::Test,
        "链接阶段不得把测试作用域洗成 Production"
    );
    let production = result
        .graph
        .out_edges("file:pkg/util/util.go")
        .find(|edge| edge.relation == Relation::Contains)
        .expect("生产文件仍有 contains 边");
    assert_eq!(production.scope, EdgeScope::Production);
}
