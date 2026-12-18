//! 端到端:六门语言在同一个工作区里共存。
//!
//! 覆盖两件只在「平权拆分之后」才有意义的事:
//! 1. `coverage` 每门语言都真的抽取了符号(不是"有文件但 0 extracted");
//! 2. 同名符号**不跨语言误解**:`Duration` 在 Go/TS/Python/Java/C++/Rust 里各有一份,
//!    链接阶段不得把它们连成一条 `INFERRED` 边。

// 只在六门 provider 全部启用时编译(docs/lang-extractors-split-plan.md §2.3 的特性裁剪)。
#![cfg(all(
    feature = "lang-rust",
    feature = "lang-js",
    feature = "lang-python",
    feature = "lang-go",
    feature = "lang-java",
    feature = "lang-cpp"
))]

use std::fs;

use karta_index::{ExtractorRegistry, IndexCache, IndexOptions, IndexResult, build_index_cached};
use karta_model::Confidence;

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    let files: &[(&str, &str)] = &[
        (
            "crates/demo/src/lib.rs",
            "pub struct Duration {\n    pub secs: u64,\n}\n\npub fn tick() -> Duration {\n    Duration { secs: 1 }\n}\n",
        ),
        (
            "web/dur.ts",
            "export interface Duration {\n  secs: number;\n}\n\nexport function tick(): Duration {\n  return { secs: 1 };\n}\n",
        ),
        (
            "pkg/dur/dur.py",
            "class Duration:\n    def __init__(self):\n        self.secs = 1\n\n\ndef tick():\n    return Duration()\n",
        ),
        (
            "pkg/dur/dur.go",
            "package dur\n\ntype Duration struct {\n\tSecs int64\n}\n\nfunc Tick() Duration {\n\treturn Duration{Secs: 1}\n}\n",
        ),
        (
            "src/main/java/com/example/Duration.java",
            "package com.example;\n\npublic class Duration {\n    public long secs;\n}\n",
        ),
        (
            "native/dur.cpp",
            "struct Duration {\n  long secs;\n};\n\nDuration tick() {\n  return Duration{1};\n}\n",
        ),
    ];
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    dir
}

/// 与 CLI 生产注册一致的六个 provider。
fn registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::extractors() {
        registry.register(extractor);
    }
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    registry.register(Box::new(karta_go::GoExtractor::new()));
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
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

#[test]
fn coverage_extracts_every_language() {
    let dir = workspace();
    let result = index(dir.path());
    for language in ["rust", "typescript", "python", "go", "java", "cpp"] {
        let entry = result
            .manifest
            .coverage
            .get(language)
            .unwrap_or_else(|| panic!("coverage 缺少 {language}"));
        assert!(entry.files > 0, "{language} 没有文件");
        assert_eq!(
            entry.files, entry.extracted,
            "{language} 有文件但没抽取符号: {entry:?}"
        );
    }
}

#[test]
fn same_name_symbols_never_link_across_languages() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    let mut cross_language = Vec::new();
    for edge in graph.edges() {
        if edge.confidence != Confidence::Inferred {
            continue;
        }
        let (Some(src), Some(dst)) = (graph.node(&edge.src), graph.node(&edge.dst)) else {
            continue;
        };
        if let (Some(left), Some(right)) = (src.language.as_deref(), dst.language.as_deref())
            && left != right
        {
            cross_language.push(format!("{left} -> {right}: {} -> {}", edge.src, edge.dst));
        }
    }
    assert!(
        cross_language.is_empty(),
        "出现跨语言 INFERRED 边(同名符号被误解):{cross_language:#?}"
    );
}

#[test]
fn duration_exists_once_per_language_and_stays_local() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;
    let durations: Vec<&str> = graph
        .nodes()
        .filter(|node| node.label == "Duration")
        .map(|node| node.id.as_str())
        .collect();
    assert_eq!(
        durations.len(),
        6,
        "六门语言各应有一个 Duration,实际:{durations:?}"
    );
    for id in durations {
        let edges: Vec<&str> = graph
            .out_edges(id)
            .filter(|edge| edge.confidence == Confidence::Inferred)
            .map(|edge| edge.dst.as_str())
            .collect();
        assert!(
            edges.is_empty(),
            "{id} 不该有跨文件推断边(同名字段/类型泛滥),实际:{edges:?}"
        );
    }
}
