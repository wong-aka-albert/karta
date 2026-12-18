//! 端到端(组装层 `karta-cli/tests/`):Go 工作区根包(`import "example.com/app"`)落稳定包节点 `dir:.`。
//!
//! 跨 crate 联调需要同时装配 Go 解析器与制品/清单提供者，因此归组装层宿主测试，
//! `karta-go` 本身不再依赖 `karta-artifacts`。
//!
//! `go.mod` 的 `module` 目录恰好是工作区根时,包目录归一化后是空串 —— 空串既不是合法
//! 目标、也没法和「没解析到」区分。解析器因此给出规范根目录 token `./`,主线把它映射成
//! `dir:.` 包节点,并 `contains` 根目录下**真实扫描到**的 `.go` 文件。
//!
//! 非根目录的包目标(`pkg/util/` → `dir:pkg/util`)口径不变,同一份夹具里一起断言。

use std::fs;
use std::path::Path;

use karta_artifacts::build_index;
use karta_go::GoExtractor;
use karta_index::{ExtractorRegistry, IndexManifest, IndexOptions};
use karta_model::{Graph, NodeKind, Provenance, Relation};

/// 建一个临时工作区(父目录按需创建)。
fn workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    dir
}

/// 带真实静态清单提供者(`StaticManifestProvider`)的索引。
fn index(dir: &Path) -> (Graph, IndexManifest) {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(GoExtractor::new()));
    build_index(dir, &IndexOptions::default(), &registry).expect("索引失败")
}

fn imports(graph: &Graph, src: &str) -> Vec<(String, Provenance)> {
    let mut edges: Vec<(String, Provenance)> = graph
        .out_edges(src)
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| (edge.dst.clone(), edge.provenance))
        .collect();
    edges.sort();
    edges
}

/// 根包 + 子包的最小 Go module(`module` 目录就是工作区根)。
fn workspace_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("go.mod", "module example.com/app\n\ngo 1.22\n"),
        (
            "app.go",
            "package app\n\nfunc Helper() int {\n\treturn 1\n}\n",
        ),
        (
            "pkg/util/util.go",
            "package util\n\nfunc Wrap() int {\n\treturn 2\n}\n",
        ),
        (
            "cmd/main.go",
            "package main\n\nimport (\n\t\"example.com/app\"\n\t\"example.com/app/pkg/util\"\n)\n\nfunc main() {\n\t_ = app.Helper()\n\t_ = util.Wrap()\n}\n",
        ),
    ]
}

#[test]
fn root_package_import_lands_dir_node_and_contains_root_files() {
    let dir = workspace(&workspace_files());
    let (graph, _manifest) = index(dir.path());

    let edges = imports(&graph, "file:cmd/main.go");
    assert!(
        edges.contains(&("dir:.".to_string(), Provenance::StaticNormalized)),
        "`import \"example.com/app\"` 要落根包节点 `dir:.`: {edges:?}"
    );
    assert!(
        edges.contains(&("dir:pkg/util".to_string(), Provenance::StaticNormalized)),
        "非根目录的包目标口径不变: {edges:?}"
    );

    let node = graph.node("dir:.").expect("根包节点");
    assert_eq!(node.kind, NodeKind::Module);
    assert_eq!(node.label, ".");
    assert_eq!(node.file, "./", "根目录形态用 `./`,不是 `/`");

    let mut contains: Vec<&str> = graph
        .out_edges("dir:.")
        .filter(|edge| edge.relation == Relation::Contains)
        .map(|edge| edge.dst.as_str())
        .collect();
    contains.sort();
    assert_eq!(
        contains,
        ["file:app.go"],
        "根包只 contains 根目录下被索引的文件(这份夹具里只有 `app.go`)"
    );
    // 导入边带上引用行:Go 的 `import (` 声明在第 3 行(整组共用声明行,现有口径)。
    let root_edge = graph
        .out_edges("file:cmd/main.go")
        .find(|edge| edge.dst == "dir:." && edge.relation == Relation::Imports)
        .expect("根包导入边");
    assert_eq!(root_edge.line, 3);

    // 导入 → 包节点 → 根文件 → 根文件里的符号:整条链在图上连通,根包符号可达。
    let root_files: Vec<&str> = graph
        .out_edges("dir:.")
        .filter(|edge| edge.relation == Relation::Contains && edge.dst.starts_with("file:"))
        .map(|edge| edge.dst.as_str())
        .collect();
    let mut symbols: Vec<&str> = Vec::new();
    for file in root_files {
        symbols.extend(
            graph
                .out_edges(file)
                .filter(|edge| edge.relation == Relation::Contains)
                .map(|edge| edge.dst.as_str()),
        );
    }
    assert!(
        symbols.contains(&"app.go::app::Helper"),
        "根包里的符号要经 `dir:.` → `file:app.go` 可达: {symbols:?}"
    );

    let mut calls: Vec<&str> = graph
        .out_edges("cmd/main.go::main::main")
        .filter(|edge| edge.relation == Relation::Calls)
        .map(|edge| edge.dst.as_str())
        .collect();
    calls.sort();
    assert_eq!(
        calls,
        ["app.go::app::Helper", "pkg/util/util.go::util::Wrap"],
        "根包与非根包的限定调用都要真正落边: {calls:?}"
    );
    assert!(graph.validate().is_empty(), "图必须自洽");
}

/// `go.mod` 声明的 module 根不是包:根目录没有 `.go` 源文件时不给目标、不造空包节点。
#[test]
fn module_root_without_go_sources_stays_unresolved() {
    let dir = workspace(&[
        ("go.mod", "module example.com/app\n\ngo 1.22\n"),
        ("cmd/main.go", "package main\n\nfunc main() {}\n"),
    ]);
    let (graph, _manifest) = index(dir.path());
    assert!(
        graph.node("dir:.").is_none(),
        "根目录没有 Go 源文件时不该造出空包节点"
    );
    assert!(imports(&graph, "file:cmd/main.go").is_empty());
}
