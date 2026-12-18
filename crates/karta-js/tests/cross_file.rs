//! 端到端:JS/TS 解析器 + 索引 + 链接阶段在真实目录上的协作。
//!
//! 覆盖:相对导入 → 文件级 `imports` 边、跨文件调用的 `INFERRED` 解析、
//! `./x.js` → `x.ts` 回退、导入收窄多义名、增量重建。

use std::fs;

use karta_analysis::{
    Confidence, ExtractorRegistry, Graph, GraphFile, IndexCache, IndexOptions, IndexResult,
    Relation, build_index_cached, display_path,
};
use karta_js::extractors;

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    let files: &[(&str, &str)] = &[
        (
            "web/app.js",
            "import { helper } from \"./util\";\n\nexport function main() {\n  return helper(1);\n}\n",
        ),
        (
            "web/util.js",
            "export function helper(value) {\n  return value + 1;\n}\n",
        ),
        (
            "web/app.ts",
            "import { Store } from \"./store\";\n\nexport function boot(): Store {\n  return new Store();\n}\n",
        ),
        ("web/store.ts", "export class Store {\n  size = 0;\n}\n"),
        (
            "web/ui.tsx",
            "export function Panel() {\n  return <Widget />;\n}\n\nfunction Widget() {\n  return null;\n}\n",
        ),
        // TS/ESM 习惯写 `./helper.js` 指代 `helper.ts`:解析器要把两条都给出。
        (
            "web/feat.ts",
            "import { helper } from \"./helper.js\";\n\nexport function useHelper(): number {\n  return helper();\n}\n",
        ),
        (
            "web/helper.ts",
            "export function helper(): number {\n  return 1;\n}\n",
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
    for extractor in extractors() {
        registry.register(extractor);
    }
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

/// 边的目标 → 作用域(同一目标多行时取第一条,测试里都只有一条)。
fn scopes(
    graph: &Graph,
    src: &str,
    relation: Relation,
) -> Vec<(String, karta_analysis::EdgeScope)> {
    let mut edges: Vec<(String, karta_analysis::EdgeScope)> = graph
        .out_edges(src)
        .filter(|edge| edge.relation == relation)
        .map(|edge| (edge.dst.clone(), edge.scope))
        .collect();
    edges.sort();
    edges
}

/// TypeScript barrel / `import type` / 测试文件夹具。
fn barrel_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    let files: &[(&str, &str)] = &[
        (
            "web/lib/index.ts",
            "export * from \"./core\";\nexport type { Model } from \"./types\";\n",
        ),
        (
            "web/lib/core.ts",
            "export function compute(): number {\n  return 1;\n}\n",
        ),
        (
            "web/lib/types.ts",
            "export interface Model {\n  id: string;\n}\n",
        ),
        (
            "web/lib/app.ts",
            "import type { Model } from \"./types\";\nimport { compute } from \"./core\";\n\nexport function run(model: Model): number {\n  return compute();\n}\n",
        ),
        (
            "web/lib/app.test.ts",
            "import { compute } from \"./core\";\n\nexport function checks(): boolean {\n  return compute() === 1;\n}\n",
        ),
    ];
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    dir
}

#[test]
fn barrel_type_only_and_test_scopes_survive_indexing() {
    let dir = barrel_workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    // barrel:`export * from` 是值重导出,`export type { … } from` 是纯类型。
    let barrel = scopes(graph, "file:web/lib/index.ts", Relation::Imports);
    assert!(
        barrel
            .iter()
            .any(|(target, scope)| target == "file:web/lib/core.ts"
                && *scope == karta_analysis::EdgeScope::Production),
        "barrel 值重导出应为 Production:{barrel:?}"
    );
    assert!(
        barrel
            .iter()
            .any(|(target, scope)| target == "file:web/lib/types.ts"
                && *scope == karta_analysis::EdgeScope::TypeOnly),
        "barrel 类型重导出应为 TypeOnly:{barrel:?}"
    );

    // `import type { Model }` 是纯类型导入:导入边与跨文件引用都标 TypeOnly。
    let app_imports = scopes(graph, "file:web/lib/app.ts", Relation::Imports);
    assert!(
        app_imports
            .iter()
            .any(|(target, scope)| target == "file:web/lib/types.ts"
                && *scope == karta_analysis::EdgeScope::TypeOnly),
        "`import type` 的导入边应为 TypeOnly:{app_imports:?}"
    );
    assert!(
        app_imports
            .iter()
            .any(|(target, scope)| target == "file:web/lib/core.ts"
                && *scope == karta_analysis::EdgeScope::Production),
        "普通导入应为 Production:{app_imports:?}"
    );
    assert_eq!(
        scopes(graph, "web/lib/app.ts::run", Relation::References),
        vec![(
            "web/lib/types.ts::Model".to_string(),
            karta_analysis::EdgeScope::TypeOnly
        )],
        "类型注解位置的跨文件引用要标 TypeOnly"
    );
    assert_eq!(
        scopes(graph, "web/lib/app.ts::run", Relation::Calls),
        vec![(
            "web/lib/core.ts::compute".to_string(),
            karta_analysis::EdgeScope::Production
        )]
    );

    // 测试文件:所有引用(含跨文件调用)标 Test。
    assert_eq!(
        scopes(graph, "web/lib/app.test.ts::checks", Relation::Calls),
        vec![(
            "web/lib/core.ts::compute".to_string(),
            karta_analysis::EdgeScope::Test
        )],
        "`*.test.ts` 里的跨文件调用要标 Test"
    );
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn cross_file_calls_resolve_in_js_and_ts() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    assert_eq!(
        targets(graph, "web/app.js::main", Relation::Calls),
        ["web/util.js::helper"],
        "JS: 跨文件调用要落 INFERRED 边"
    );
    assert_eq!(
        targets(graph, "web/app.ts::boot", Relation::References),
        ["web/store.ts::Store"],
        "TS: `new Store()` 是指向类型的引用"
    );
    assert_eq!(
        targets(graph, "web/ui.tsx::Panel", Relation::Calls),
        ["web/ui.tsx::Widget"],
        "TSX: 同文件 JSX 组件是 calls 边"
    );
    let edge = graph
        .out_edges("web/app.js::main")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("缺少 calls 边");
    assert_eq!(edge.confidence, Confidence::Inferred);
    assert!(graph.validate().is_empty(), "图必须自洽");
}

#[test]
fn imports_edges_point_at_sibling_files() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    assert!(
        targets(graph, "file:web/app.js", Relation::Imports).contains(&"file:web/util.js".into()),
        "JS 相对导入要落到具体文件"
    );
    assert!(
        targets(graph, "file:web/app.ts", Relation::Imports).contains(&"file:web/store.ts".into()),
        "TS 相对导入要落到具体文件"
    );
    assert!(
        targets(graph, "file:web/feat.ts", Relation::Imports)
            .contains(&"file:web/helper.ts".into()),
        "`./helper.js` 要能回退到 `helper.ts`"
    );
}

#[test]
fn import_narrows_ambiguous_name() {
    let dir = workspace();
    let result = index(dir.path());
    let graph = &result.graph;

    // `helper` 在 `web/util.js` 与 `web/helper.ts` 各有一个:只能靠导入收窄。
    assert_eq!(
        targets(graph, "web/feat.ts::useHelper", Relation::Calls),
        ["web/helper.ts::helper"],
        "导入收窄后只剩一个候选"
    );
    assert_eq!(
        targets(graph, "web/app.js::main", Relation::Calls),
        ["web/util.js::helper"],
        "不同文件各自收窄到自己的导入"
    );
}

#[test]
fn coverage_reports_both_languages() {
    let dir = workspace();
    let result = index(dir.path());
    let coverage = &result.manifest.coverage;
    for language in ["javascript", "typescript"] {
        let entry = coverage
            .get(language)
            .unwrap_or_else(|| panic!("缺少 {language} 的覆盖度: {coverage:?}"));
        assert!(entry.files > 0, "{language} 应有文件");
        assert_eq!(entry.extracted, entry.files, "{language} 应全部抽取");
    }
}

#[test]
fn incremental_rebuild_matches_full() {
    let dir = workspace();
    let first = index(dir.path());
    fs::write(
        dir.path().join("web/util.js"),
        "export function helper(value) {\n  return value + 2;\n}\n\nexport function extra() {\n  return 3;\n}\n",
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
    assert_eq!(incremental.manifest.stats.parsed, 1, "只该重解析改动的文件");
    let full = index(dir.path());
    assert_eq!(incremental.graph.node_count(), full.graph.node_count());
    assert_eq!(
        targets(&incremental.graph, "web/app.js::main", Relation::Calls),
        targets(&full.graph, "web/app.js::main", Relation::Calls)
    );
}
