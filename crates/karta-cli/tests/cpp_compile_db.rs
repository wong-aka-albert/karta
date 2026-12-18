//! 端到端(组装层 `karta-cli/tests/`):引号 `#include` + 编译数据库(`-iquote`)在真实目录上的协作。
//!
//! 跨 crate 联调需要同时装配 C/C++ 解析器与制品/清单提供者，因此归组装层宿主测试，
//! `karta-cpp` 本身不再依赖 `karta-artifacts`。
//!
//! 覆盖三件事:
//! - 引号形式的两条通道都在:相对候选(兜底)照旧落 `HeuristicAst` 边;原始说明符经
//!   `compile_commands.json` 的 `-iquote` 表找到的头文件落 `ExactCompiler` 边;
//! - 没有编译数据库时**不猜**搜索路径:候选覆盖不到的头文件不成边;
//! - 同一语句同时被候选与编译数据库命中时只保留精确边,不重复计数。
//!
//! 只靠相对候选的头文件(`third_party/vendor_api.h`)在这份夹具里是够不着的,所以它的边
//! 只能来自编译数据库。

use std::fs;
use std::path::Path;

use karta_artifacts::{build_index, build_index_cached};
use karta_cpp::CppExtractor;
use karta_index::{
    ExtractorRegistry, GraphFile, IndexCache, IndexManifest, IndexOptions, IndexResult,
    detect_stale, display_path,
};
use karta_model::{Graph, Provenance, Relation};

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
    registry.register(Box::new(CppExtractor::new()));
    build_index(dir, &IndexOptions::default(), &registry).expect("索引失败")
}

/// 某个文件的导入边 → (目标, 精度),按目标排序。
fn imports(graph: &Graph, src: &str) -> Vec<(String, Provenance)> {
    let mut edges: Vec<(String, Provenance)> = graph
        .out_edges(src)
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| (edge.dst.clone(), edge.provenance))
        .collect();
    edges.sort();
    edges
}

/// `-iquote third_party` 是 `vendor_api.h` 唯一能落地的通道。
const COMPILE_COMMANDS: &str = r#"[
  {
    "directory": ".",
    "file": "src/main.cpp",
    "arguments": ["clang++", "-iquote", "third_party", "-c", "src/main.cpp"]
  }
]"#;

fn quote_workspace<'a>(compile_commands: Option<&'a str>) -> Vec<(&'static str, &'a str)> {
    let mut files: Vec<(&'static str, &'a str)> = vec![
        (
            "src/main.cpp",
            "#include \"vendor_api.h\"\n#include \"sibling.h\"\n\nint main() { return 0; }\n",
        ),
        ("src/sibling.h", "int helper(int value);\n"),
        ("third_party/vendor_api.h", "int vendor_call(int value);\n"),
    ];
    if let Some(text) = compile_commands {
        files.push(("compile_commands.json", text));
    }
    files
}

#[test]
fn quoted_include_only_reachable_through_iquote_lands_exact_compiler_edge() {
    let dir = workspace(&quote_workspace(Some(COMPILE_COMMANDS)));
    let (graph, _manifest) = index(dir.path());
    let edges = imports(&graph, "file:src/main.cpp");
    assert!(
        edges.contains(&(
            "file:third_party/vendor_api.h".to_string(),
            Provenance::ExactCompiler
        )),
        "引号 include 要经 `-iquote` 表落 ExactCompiler 边: {edges:?}"
    );
    // 相对候选兜底不变:`sibling.h` 与引用方同目录,不经编译数据库也成边。
    assert!(
        edges.contains(&("file:src/sibling.h".to_string(), Provenance::HeuristicAst)),
        "相对候选兜底必须保留: {edges:?}"
    );
    // 同一目标只有一条来源(`third_party/vendor_api.h` 只来自编译数据库)。
    assert_eq!(
        edges
            .iter()
            .filter(|(dst, _)| dst == "file:third_party/vendor_api.h")
            .count(),
        1,
        "{edges:?}"
    );
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn quoted_include_without_compile_db_does_not_guess_search_roots() {
    let dir = workspace(&quote_workspace(None));
    let (graph, _manifest) = index(dir.path());
    let edges = imports(&graph, "file:src/main.cpp");
    assert!(
        edges
            .iter()
            .all(|(dst, _)| dst != "file:third_party/vendor_api.h"),
        "没有编译数据库时不许按目录名猜: {edges:?}"
    );
    assert!(
        edges.contains(&("file:src/sibling.h".to_string(), Provenance::HeuristicAst)),
        "相对候选仍然落边: {edges:?}"
    );
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn compiler_hit_supersedes_relative_fallback_without_duplicate_edges() {
    let compile_commands = r#"[
      {
        "directory": ".",
        "file": "src/main.cpp",
        "arguments": ["clang++", "-iquote", "third_party", "-I", "src", "-c", "src/main.cpp"]
      }
    ]"#;
    let dir = workspace(&quote_workspace(Some(compile_commands)));
    let (graph, _manifest) = index(dir.path());
    let edges = imports(&graph, "file:src/main.cpp");
    let sibling: Vec<Provenance> = edges
        .iter()
        .filter(|(dst, _)| dst == "file:src/sibling.h")
        .map(|(_, provenance)| *provenance)
        .collect();
    assert_eq!(
        sibling,
        [Provenance::ExactCompiler],
        "编译数据库命中后不能再保留同目标的相对候选边: {edges:?}"
    );
    assert_eq!(
        graph
            .in_edges("file:src/sibling.h")
            .filter(|edge| {
                edge.relation == Relation::Imports && edge.src == "file:src/main.cpp"
            })
            .count(),
        1,
        "合并后反向邻接索引也只能有一条精确导入边"
    );
    assert!(graph.validate().is_empty(), "图必须自洽");
}

fn cache_of(result: &IndexResult, root: &Path) -> IndexCache {
    IndexCache {
        graph: Some(GraphFile::from_parts(
            &result.graph,
            &display_path(root),
            result.unresolved.clone(),
        )),
        manifest: Some(result.manifest.clone()),
        warnings: Vec::new(),
    }
}

fn index_cached(dir: &Path, cache: &IndexCache) -> IndexResult {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(CppExtractor::new()));
    build_index_cached(dir, &IndexOptions::default(), &registry, cache).expect("增量索引失败")
}

#[test]
fn incremental_rebuild_matches_full_after_compile_db_change_and_removal() {
    let compile_with_src = r#"[
      {
        "directory": ".",
        "file": "src/main.cpp",
        "arguments": ["clang++", "-iquote", "third_party", "-I", "src", "-c", "src/main.cpp"]
      }
    ]"#;
    let dir = workspace(&quote_workspace(Some(compile_with_src)));

    let first = index_cached(dir.path(), &IndexCache::default());
    assert_eq!(
        imports(&first.graph, "file:src/main.cpp"),
        vec![
            ("file:src/sibling.h".to_string(), Provenance::ExactCompiler),
            (
                "file:third_party/vendor_api.h".to_string(),
                Provenance::ExactCompiler
            ),
        ]
    );
    let fresh = detect_stale(dir.path(), &IndexOptions::default(), &first.manifest)
        .expect("fresh stale 检测");
    assert!(!fresh.is_stale(), "刚建完不该过期: {fresh:?}");

    // 场景 1：仅修改 compile_commands.json 去掉 `-I src`（`src/main.cpp` 未改）：
    // stale 必须命中，且增量重建结果与全量重建完全一致（相对候选边恢复为 HeuristicAst）。
    fs::write(dir.path().join("compile_commands.json"), COMPILE_COMMANDS)
        .expect("改写 compile_commands.json");
    let stale_after_edit =
        detect_stale(dir.path(), &IndexOptions::default(), &first.manifest).expect("stale 检测");
    assert!(stale_after_edit.is_stale(), "{stale_after_edit:?}");
    assert!(
        stale_after_edit
            .sample
            .contains(&"compile_commands.json".to_string()),
        "{stale_after_edit:?}"
    );

    let inc_after_edit = index_cached(dir.path(), &cache_of(&first, dir.path()));
    let (full_after_edit, _) = index(dir.path());
    assert_eq!(
        imports(&inc_after_edit.graph, "file:src/main.cpp"),
        imports(&full_after_edit, "file:src/main.cpp")
    );
    assert_eq!(
        imports(&inc_after_edit.graph, "file:src/main.cpp"),
        vec![
            ("file:src/sibling.h".to_string(), Provenance::HeuristicAst),
            (
                "file:third_party/vendor_api.h".to_string(),
                Provenance::ExactCompiler
            ),
        ]
    );
    assert!(inc_after_edit.graph.validate().is_empty());

    // 场景 2：删除 compile_commands.json（`src/main.cpp` 未改）：
    // stale 必须报 deleted，且增量重建彻底清除旧 ExactCompiler 幽灵边。
    fs::remove_file(dir.path().join("compile_commands.json")).expect("删除 compile_commands.json");
    let stale_after_remove = detect_stale(
        dir.path(),
        &IndexOptions::default(),
        &inc_after_edit.manifest,
    )
    .expect("stale 检测");
    assert!(stale_after_remove.is_stale(), "{stale_after_remove:?}");
    assert_eq!(stale_after_remove.removed, 1, "{stale_after_remove:?}");

    let inc_after_remove = index_cached(dir.path(), &cache_of(&inc_after_edit, dir.path()));
    let (full_after_remove, _) = index(dir.path());
    assert_eq!(
        imports(&inc_after_remove.graph, "file:src/main.cpp"),
        imports(&full_after_remove, "file:src/main.cpp")
    );
    assert_eq!(
        imports(&inc_after_remove.graph, "file:src/main.cpp"),
        vec![("file:src/sibling.h".to_string(), Provenance::HeuristicAst)]
    );
    assert!(inc_after_remove.graph.validate().is_empty());
}
