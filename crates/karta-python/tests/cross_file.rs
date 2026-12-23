//! 端到端:Python 解析器 + 索引 + 链接阶段在真实目录上的协作。
//!
//! 覆盖 `docs/design.md` §7.1 的跨文件解析顺序:全局唯一 → 导入收窄 → 多义丢弃。
//! 断言迁移自 `karta-langs/tests/cross_file.rs` 里 Python 的部分,夹具只保留 Python。

use std::fs;

use karta_index::{
    Extractor, ExtractorRegistry, GraphFile, IndexCache, IndexOptions, IndexResult, LinkStats,
    Linker, SourceFile, build_index, build_index_cached, display_path,
};
use karta_model::{Confidence, Graph, Language, Node, NodeKind, Relation};
use karta_python::PythonExtractor;

/// 只注册 Python 解析器的注册表。
fn python_registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(PythonExtractor::new()));
    registry
}

/// 建临时工作区并写文件。
fn workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().expect("父目录")).expect("建目录");
        fs::write(&full, source).expect("写文件");
    }
    dir
}

/// 全量索引一批文件。
fn index(files: &[(&str, &str)]) -> (Graph, karta_index::IndexManifest) {
    let dir = workspace(files);
    build_index(dir.path(), &IndexOptions::default(), &python_registry()).expect("索引失败")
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

/// 某个源节点的出边去重集合。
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

/// 一个最小的候选节点(给直接驱动 [`Linker`] 的用例)。
fn symbol(id: &str, file: &str) -> Node {
    Node {
        id: id.to_string(),
        label: id.rsplit("::").next().unwrap_or(id).to_string(),
        kind: NodeKind::Function,
        file: file.to_string(),
        line: 1,
        end_line: 1,
        signature: None,
        language: Some("python".into()),
        doc: None,
        deprecated: false,
    }
}

/// 包内绝对导入:`from pkg.util import helper`。
fn absolute_import_workspace() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "pkg/app.py",
            "from pkg.util import helper\n\ndef run():\n    return helper()\n",
        ),
        ("pkg/util.py", "def helper():\n    return 1\n"),
        ("pkg/__init__.py", ""),
    ]
}

#[test]
fn cross_file_call_resolves_through_import() {
    let (graph, manifest) = index(&absolute_import_workspace());

    assert_eq!(
        targets(&graph, "pkg/app.py::run", Relation::Calls),
        ["pkg/util.py::helper"],
        "Python: 跨文件调用要落 INFERRED 边"
    );
    let edge = graph
        .out_edges("pkg/app.py::run")
        .find(|edge| edge.relation == Relation::Calls)
        .expect("缺少 calls 边");
    assert_eq!(edge.confidence, Confidence::Inferred);
    assert_eq!(edge.line, 4);

    assert!(
        targets(&graph, "file:pkg/app.py", Relation::Imports).contains(&"file:pkg/util.py".into()),
        "`from pkg.util import ...` 要落文件级导入边"
    );
    assert!(graph.validate().is_empty(), "图必须自洽:无悬空边");

    // 覆盖度按语言分别统计:Python 必须全部抽取成功。
    let entry = manifest.coverage.get("python").expect("缺少 python 覆盖度");
    assert!(entry.files > 0);
    assert_eq!(entry.extracted, entry.files);
}

#[test]
fn relative_import_links_package_sibling() {
    let (graph, _) = index(&[
        (
            "pkg/sub/app.py",
            "from .util import helper\n\ndef run():\n    return helper()\n",
        ),
        ("pkg/sub/util.py", "def helper():\n    return 2\n"),
        ("pkg/sub/__init__.py", ""),
    ]);

    assert!(
        targets(&graph, "file:pkg/sub/app.py", Relation::Imports)
            .contains(&"file:pkg/sub/util.py".into()),
        "`from .util import ...` 要从引用方目录算候选"
    );
    assert_eq!(
        targets(&graph, "pkg/sub/app.py::run", Relation::Calls),
        ["pkg/sub/util.py::helper"]
    );
}

#[test]
fn ambiguous_name_is_dropped_not_guessed() {
    let (graph, manifest) = index(&[
        ("pkg/a.py", "def helper():\n    return 1\n"),
        ("pkg/b.py", "def helper():\n    return 2\n"),
        ("pkg/app.py", "def run():\n    return helper()\n"),
    ]);
    assert!(
        targets(&graph, "pkg/app.py::run", Relation::Calls).is_empty(),
        "两个同名候选都不在导入里 → 丢弃,不能挑一个"
    );
    assert!(manifest.link.ambiguous >= 1);
}

#[test]
fn import_narrows_ambiguous_name() {
    let (graph, _) = index(&[
        ("pkg/a.py", "def helper():\n    return 1\n"),
        ("pkg/b.py", "def helper():\n    return 2\n"),
        (
            "pkg/app.py",
            "from pkg.a import helper\n\ndef run():\n    return helper()\n",
        ),
    ]);
    assert_eq!(
        targets(&graph, "pkg/app.py::run", Relation::Calls),
        ["pkg/a.py::helper"],
        "导入收窄后只剩一个候选"
    );
}

#[test]
fn cross_file_field_type_is_inferred_as_has_field() {
    let (graph, _) = index(&[
        ("pkg/models.py", "class Item:\n    pass\n"),
        (
            "pkg/order.py",
            "from pkg.models import Item\n\nclass Order:\n    items: list[Item]\n",
        ),
    ]);
    assert_eq!(
        targets(&graph, "pkg/order.py::Order", Relation::HasField),
        ["pkg/models.py::Item"],
        "类体注解字段的跨文件 `has_field`"
    );
    assert!(
        graph
            .out_edges("pkg/order.py::Order")
            .all(|edge| edge.relation != Relation::References)
    );
}

#[test]
fn stdlib_imports_do_not_become_edges() {
    let (graph, _) = index(&[(
        "pkg/app.py",
        "import os\nfrom typing import Optional\n\n\ndef run() -> Optional[int]:\n    return None\n",
    )]);
    assert!(
        targets(&graph, "file:pkg/app.py", Relation::Imports).is_empty(),
        "外部库的候选文件不存在,不能产生导入边"
    );
}

#[test]
fn linker_resolves_python_reference_by_name() {
    let fragment = PythonExtractor::new()
        .extract(&SourceFile {
            path: "pkg/app.py",
            source: "from pkg.util import helper\n\ndef run():\n    return helper()\n",
            language: Language::Python,
        })
        .expect("解析失败");
    let reference = fragment
        .unresolved
        .iter()
        .find(|reference| reference.name == "helper")
        .expect("`helper` 本文件里没有定义,要留成未解析引用");

    // 候选唯一 + 本文件确有这条导入 → 落边。
    let graph = Graph::from_parts(
        vec![
            symbol("pkg/app.py::run", "pkg/app.py"),
            symbol("pkg/util.py::helper", "pkg/util.py"),
        ],
        vec![karta_model::Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:pkg/app.py".into(),
            dst: "file:pkg/util.py".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("pkg/app.py".into()),
            line: 1,
        }],
    );
    let linker = Linker::new(&graph);
    let mut stats = LinkStats::default();
    assert_eq!(
        linker.resolve(&graph, reference, &mut stats).as_deref(),
        Some("pkg/util.py::helper")
    );
    assert_eq!(stats.resolved, 1);

    // 再补一个同名候选、且没有任何导入可依:只能判多义并丢弃。
    let ambiguous = Graph::from_parts(
        vec![
            symbol("pkg/app.py::run", "pkg/app.py"),
            symbol("pkg/util.py::helper", "pkg/util.py"),
            symbol("pkg/other.py::helper", "pkg/other.py"),
        ],
        Vec::new(),
    );
    let linker = Linker::new(&ambiguous);
    let mut stats = LinkStats::default();
    assert!(linker.resolve(&ambiguous, reference, &mut stats).is_none());
    assert_eq!(stats.ambiguous, 1);
}

#[test]
fn incremental_rebuild_matches_full_build() {
    let files = absolute_import_workspace();
    let dir = workspace(&files);
    let registry = python_registry();
    let first = build_index_cached(
        dir.path(),
        &IndexOptions::default(),
        &registry,
        &IndexCache::default(),
    )
    .expect("首次索引");
    assert_eq!(first.manifest.stats.parsed, files.len());

    fs::write(
        dir.path().join("pkg/util.py"),
        "def helper():\n    return 2\n\ndef extra():\n    return 3\n",
    )
    .expect("改写");

    let cache = cache_of(&first, dir.path());
    let incremental = build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache)
        .expect("增量索引");
    assert_eq!(incremental.manifest.stats.parsed, 1, "只重解析变更文件");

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

/// `__init__.py` 的重导出事实:门面文件到被重导出模块的导入边,以及
/// `from pkg import Thing` 到包门面的导入边(跨文件传播由链接阶段做)。
#[test]
fn init_reexport_facts_are_recorded() {
    let (graph, _) = index(&[
        (
            "pkg/__init__.py",
            "from .core import Thing\nfrom . import util\n",
        ),
        ("pkg/core.py", "class Thing:\n    pass\n"),
        ("pkg/util.py", "def helper():\n    return 1\n"),
        (
            "pkg/app.py",
            "from pkg import Thing\n\n\ndef run():\n    pass\n",
        ),
    ]);
    assert!(
        targets(&graph, "file:pkg/__init__.py", Relation::Imports)
            .contains(&"file:pkg/core.py".into()),
        "重导出要落成包门面 → 被重导出模块的导入边"
    );
    assert!(
        targets(&graph, "file:pkg/__init__.py", Relation::Imports)
            .contains(&"file:pkg/util.py".into())
    );
    assert!(
        targets(&graph, "file:pkg/app.py", Relation::Imports)
            .contains(&"file:pkg/__init__.py".into()),
        "`from pkg import Thing` 要连到包门面(后续再导出传播的输入事实)"
    );
}

/// 包内相对导入(`.` / `..`)+ 模块别名:`util.helper()` 要落到 `pkg/util.py`。
#[test]
fn relative_import_and_module_alias_resolve_calls() {
    let (graph, _) = index(&[
        ("pkg/util.py", "def helper():\n    return 1\n"),
        (
            "pkg/sub/app.py",
            "from .. import util\nfrom . import local\n\n\ndef run():\n    util.helper()\n    local.helper()\n",
        ),
        ("pkg/sub/local.py", "def helper():\n    return 2\n"),
    ]);
    assert!(
        targets(&graph, "file:pkg/sub/app.py", Relation::Imports)
            .contains(&"file:pkg/util.py".into()),
        "`from .. import util` 要落到上一级包的模块"
    );
    assert!(
        targets(&graph, "file:pkg/sub/app.py", Relation::Imports)
            .contains(&"file:pkg/sub/local.py".into()),
        "`from . import local` 要落到同级模块"
    );
    assert_eq!(
        targets(&graph, "pkg/sub/app.py::run", Relation::Calls),
        ["pkg/sub/local.py::helper", "pkg/util.py::helper"],
        "模块别名收窄后两条调用都要落边"
    );
}

/// L3 局部构造赋值的跨文件推导:`svc = UserService()` + `svc.save()`。
#[test]
fn local_constructor_inference_resolves_cross_file_method() {
    let (graph, _) = index(&[
        (
            "pkg/services.py",
            "class UserService:\n    def save(self):\n        return 1\n",
        ),
        (
            "pkg/app.py",
            "from pkg.services import UserService\n\n\ndef run():\n    svc = UserService()\n    return svc.save()\n",
        ),
    ]);
    assert_eq!(
        targets(&graph, "pkg/app.py::run", Relation::Calls),
        ["pkg/services.py::UserService::save"],
        "构造赋值的 receiver 类型要能跨文件收窄"
    );
}
