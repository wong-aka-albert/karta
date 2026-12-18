//! 端到端:C/C++ 解析器 + 索引 + 链接阶段在真实目录上的协作。
//!
//! 覆盖 `docs/design.md` §7.1 的跨文件解析顺序:全局唯一 → 导入收窄 → 多义丢弃。
//! 用例迁自拆分前 `karta-langs/tests/cross_file.rs` 里 C++ 的三条断言,口径未放宽。

use std::fs;

use karta_cpp::CppExtractor;
use karta_index::{ExtractorRegistry, IndexManifest, IndexOptions, build_index};
use karta_model::{Confidence, Graph, Relation};

/// 建一个临时工作区并索引,返回(图, 清单)。
fn index(files: &[(&str, &str)]) -> (Graph, IndexManifest) {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(CppExtractor::new()));
    build_index(dir.path(), &IndexOptions::default(), &registry).expect("索引失败")
}

/// 头文件 + 同名实现文件 + 引用方:`#include "util.h"` 要能把调用收窄到实现。
fn engine_workspace() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "src/engine.cpp",
            "#include \"util.h\"\n\nint main() {\n  return helper(2);\n}\n",
        ),
        ("src/util.h", "int helper(int value);\n"),
        (
            "src/util.cpp",
            "int helper(int value) {\n  return value * 2;\n}\n",
        ),
    ]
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
fn cross_file_call_through_header_resolves_to_implementation() {
    let (graph, _manifest) = index(&engine_workspace());
    assert_eq!(
        targets(&graph, "src/engine.cpp::main", Relation::Calls),
        ["src/util.cpp::helper"],
        "C++: 跨文件调用要落 INFERRED 边"
    );
    let edge = graph
        .out_edges("src/engine.cpp::main")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("缺少 calls 边");
    assert_eq!(edge.confidence, Confidence::Inferred);
    assert_eq!(edge.line, 4, "行号指向被调用的名字");
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn include_edges_point_at_sibling_header() {
    let (graph, _manifest) = index(&engine_workspace());
    let imports = targets(&graph, "file:src/engine.cpp", Relation::Imports);
    assert!(
        imports.contains(&"file:src/util.h".into()),
        "`#include \"util.h\"` 要落到兄弟目录的头文件: {imports:?}"
    );
    assert_eq!(
        targets(&graph, "src/engine.cpp::main", Relation::Contains).len(),
        0,
        "contains 是文件/类型 → 符号,不该从函数出发"
    );
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn ambiguous_helper_is_dropped_not_guessed() {
    // 两个同名实现,谁都不在导入候选里(不同目录、也没被 include)→ 丢弃。
    let (graph, manifest) = index(&[
        (
            "src/app/main.cpp",
            "int caller() {\n  return helper(1);\n}\n",
        ),
        (
            "src/a/util.cpp",
            "int helper(int value) {\n  return value;\n}\n",
        ),
        (
            "src/b/util.cpp",
            "int helper(int value) {\n  return value;\n}\n",
        ),
    ]);
    assert!(
        targets(&graph, "src/app/main.cpp::caller", Relation::Calls).is_empty(),
        "两个同名候选都不在导入里 → 丢弃,不能挑一个"
    );
    assert!(manifest.link.ambiguous >= 1);
    assert!(graph.validate().is_empty(), "图必须自洽");
}

/// 头文件在别处(`src/core/util.h`)、引用方在 `src/app/main.cpp`:
/// `#include "core/util.h"` 要靠「逐级祖先(同源根)」候选才落得到。
#[test]
fn quoted_include_resolves_through_ancestor_source_roots() {
    let (graph, _manifest) = index(&[
        (
            "src/app/main.cpp",
            "#include \"core/util.h\"\n\nint main() {\n  return helper(2);\n}\n",
        ),
        ("src/core/util.h", "int helper(int value);\n"),
        (
            "src/core/util.cpp",
            "int helper(int value) {\n  return value * 2;\n}\n",
        ),
    ]);
    let imports = targets(&graph, "file:src/app/main.cpp", Relation::Imports);
    assert!(
        imports.contains(&"file:src/core/util.h".into()),
        "`core/util.h` 要按祖先目录找到 `src/core/util.h`: {imports:?}"
    );
    assert!(
        imports.contains(&"file:src/core/util.cpp".into()),
        "头文件 → 实现文件的候选也要跟着同源根走: {imports:?}"
    );
    assert_eq!(
        targets(&graph, "src/app/main.cpp::main", Relation::Calls),
        ["src/core/util.cpp::helper"],
        "调用要收窄到实现文件"
    );
}

/// 尖括号 include 只留原始说明符:不按源码根猜,所以不会连到 `src/internal/core.h`。
#[test]
fn system_include_does_not_guess_source_roots() {
    let (graph, _manifest) = index(&[
        (
            "src/app/main.cpp",
            "#include <internal/core.h>\n\nint main() { return 0; }\n",
        ),
        ("src/internal/core.h", "int helper(int value);\n"),
    ]);
    let imports = targets(&graph, "file:src/app/main.cpp", Relation::Imports);
    assert!(
        imports.is_empty(),
        "尖括号说明符找不到同名文件时不成边,也不许按 `src/` 猜: {imports:?}"
    );
}
