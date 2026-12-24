//! Phase 2 的性能红线:局部重链**不得**重建全图候选表(`Linker::new`)。
//!
//! 这条断言依赖进程内的全局计数([`karta_index::link::linker_build_count`]),所以本文件
//! 只放**一个**测试函数、按阶段顺序测量增量:同一个测试二进制里没有别的用例并发调用
//! `Linker::new`,差值才可信(测试内的参照构建会先测基线与自身增量)。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use karta_index::link::linker_build_count;
use karta_index::session::IncrementalSession;
use karta_index::{
    ArtifactRegistry, Extractor, ExtractorRegistry, FileFragment, ModuleResolution, SourceFile,
    UnresolvedRef,
};
use karta_index::{
    IndexOptions, ManifestProvider, build_index_cached_with_artifacts_and_manifests,
};
use karta_model::Language;
use karta_model::Relation;
use karta_model::hierarchy::ManifestModel;
use karta_model::{Confidence, Edge, Node, NodeKind, Provenance};

//--------------------------------------------------------------- 迷你解析器

/// `fn <name>` / `call <name>` / `use <specifier>` 三行语法。
struct MiniRust;

impl Extractor for MiniRust {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn extract(&self, file: &SourceFile<'_>) -> karta_model::Result<FileFragment> {
        let mut fragment = FileFragment::default();
        let file_node = format!("file:{}", file.path);
        let mut current: Option<String> = None;
        for (index, raw) in file.source.lines().enumerate() {
            let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let mut parts = raw.split_whitespace();
            let Some(keyword) = parts.next() else {
                continue;
            };
            match keyword {
                "fn" => {
                    let name = parts.next().unwrap_or("anon");
                    let id = format!("{}::{name}", file.path);
                    fragment.nodes.push(Node {
                        doc: None,
                        deprecated: false,
                        id: id.clone(),
                        label: name.to_string(),
                        kind: NodeKind::Function,
                        file: file.path.to_string(),
                        line,
                        end_line: line,
                        signature: Some(raw.trim().to_string()),
                        language: Some("rust".into()),
                    });
                    fragment.edges.push(Edge {
                        src: file_node.clone(),
                        dst: id.clone(),
                        relation: Relation::Contains,
                        confidence: Confidence::Extracted,
                        file: None,
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                    current = Some(id);
                }
                "call" => {
                    let name = parts.next().unwrap_or("anon");
                    fragment.unresolved.push(UnresolvedRef {
                        src: current.clone().unwrap_or_else(|| file_node.clone()),
                        relation: Relation::Calls,
                        name: name.to_string(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                "use" => {
                    let specifier = parts.next().unwrap_or("anon");
                    fragment.unresolved.push(UnresolvedRef {
                        src: file_node.clone(),
                        relation: Relation::Imports,
                        name: specifier.to_string(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                _ => {}
            }
        }
        Ok(fragment)
    }
}

/// 带计数的清单提供器(证明局部重链不重复 `load`/`resolve_modules`)。
#[derive(Default)]
struct CountingProvider {
    loads: AtomicUsize,
    resolves: AtomicUsize,
}

impl ManifestProvider for CountingProvider {
    fn name(&self) -> &'static str {
        "counting-linker-test"
    }

    fn load(&self, _root: &Path, _manifests: &[PathBuf]) -> karta_model::Result<ManifestModel> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(ManifestModel::default())
    }

    fn resolve_modules(
        &self,
        _root: &Path,
        _manifests: &[PathBuf],
        _source_files: &[PathBuf],
        imports: &[UnresolvedRef],
    ) -> karta_model::Result<Vec<ModuleResolution>> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        Ok(imports
            .iter()
            .map(|import| ModuleResolution {
                importer: import.src.clone(),
                specifier: import.name.clone(),
                target: "src/lib.rs".into(),
                provenance: Provenance::ExactCompiler,
            })
            .collect())
    }
}

//--------------------------------------------------------------- 工具

const FILLERS: usize = 24;

fn options() -> IndexOptions {
    IndexOptions {
        threads: 1,
        collect_cochange: false,
        ..IndexOptions::default()
    }
}

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in [
        ("src/lib.rs", "fn router\n"),
        ("src/caller.rs", "fn caller\ncall helper\n"),
        ("src/impl_a.rs", "fn helper\n"),
        ("src/app.rs", "fn app\nuse demo::shared\n"),
    ] {
        write(dir.path(), path, source);
    }
    for index in 0..FILLERS {
        write(
            dir.path(),
            &format!("src/filler_{index:02}.rs"),
            &format!("fn filler_{index:02}\n"),
        );
    }
    dir
}

fn write(root: &Path, path: &str, source: &str) {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("创建目录");
    }
    fs::write(full, source).expect("写入源码");
}

fn dirty(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|path| (*path).to_string()).collect()
}

fn registry() -> Arc<ExtractorRegistry> {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(MiniRust));
    Arc::new(registry)
}

fn open_session(root: &Path, provider: Option<Arc<CountingProvider>>) -> IncrementalSession {
    match provider {
        Some(provider) => IncrementalSession::new(
            root,
            options(),
            registry(),
            Arc::new(ArtifactRegistry::new()),
            Some(provider),
        ),
        None => IncrementalSession::new(
            root,
            options(),
            registry(),
            Arc::new(ArtifactRegistry::new()),
            None,
        ),
    }
    .expect("会话")
}

/// 无 provider 的参照构建(只用来核对语义,不参与计数断言)。
fn reference(root: &Path) -> BTreeMap<String, String> {
    let result = build_index_cached_with_artifacts_and_manifests(
        root,
        &options(),
        &registry(),
        &ArtifactRegistry::new(),
        None,
        &karta_index::IndexCache::default(),
    )
    .expect("全量构建");
    let mut edges: Vec<String> = result
        .graph
        .edges()
        .iter()
        .map(|edge| {
            format!(
                "{}|{}|{}|{:?}",
                edge.src,
                edge.dst,
                edge.relation.as_str(),
                edge.confidence
            )
        })
        .collect();
    edges.sort();
    let mut nodes: Vec<String> = result
        .graph
        .nodes()
        .map(|node| format!("{}|{}", node.id, node.kind.as_str()))
        .collect();
    nodes.sort();
    let mut described = BTreeMap::new();
    described.insert("nodes".to_string(), nodes.join("\n"));
    described.insert("edges".to_string(), edges.join("\n"));
    described
}

fn session_semantics(sync: &karta_index::session::SessionSync) -> BTreeMap<String, String> {
    let mut edges: Vec<String> = sync
        .graph
        .edges()
        .iter()
        .map(|edge| {
            format!(
                "{}|{}|{}|{:?}",
                edge.src,
                edge.dst,
                edge.relation.as_str(),
                edge.confidence
            )
        })
        .collect();
    edges.sort();
    let mut nodes: Vec<String> = sync
        .graph
        .nodes()
        .map(|node| format!("{}|{}", node.id, node.kind.as_str()))
        .collect();
    nodes.sort();
    let mut described = BTreeMap::new();
    described.insert("nodes".to_string(), nodes.join("\n"));
    described.insert("edges".to_string(), edges.join("\n"));
    described
}

//--------------------------------------------------------------- 唯一测试

/// 顺序测量三段:全链必须建一次候选表,局部重链必须零次,回退必须再建一次。
#[test]
fn local_relink_never_rebuilds_the_whole_candidate_table() {
    // 阶段 1:无 provider。
    let dir = workspace();
    let mut session = open_session(dir.path(), None);
    let before = linker_build_count();
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(
        linker_build_count(),
        before + 1,
        "全链必须重建一次全图候选表"
    );

    write(
        dir.path(),
        "src/caller.rs",
        "fn caller\ncall helper\n// 编辑\n",
    );
    let before = linker_build_count();
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert_eq!(
        linker_build_count(),
        before,
        "局部重链不得重建全图候选表(Linker::new)"
    );
    assert_eq!(session_semantics(&sync), reference(dir.path()));

    // imports 变化 → 回退全链,候选表必须重建。
    write(dir.path(), "src/app.rs", "fn app\nuse demo::other\n");
    let before = linker_build_count();
    let sync = session
        .synchronize(&dirty(&["src/app.rs"]), false, false, None)
        .expect("热同步");
    assert!(!sync.used_local_relink);
    assert_eq!(
        linker_build_count(),
        before + 1,
        "回退全链必须重建一次全图候选表"
    );
    assert_eq!(session_semantics(&sync), reference(dir.path()));

    // 阶段 2:provider(生产主路径)。
    let dir = workspace();
    let provider = Arc::new(CountingProvider::default());
    let mut session = open_session(dir.path(), Some(Arc::clone(&provider)));
    let before = linker_build_count();
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(provider.loads.load(Ordering::SeqCst), 1);
    assert_eq!(provider.resolves.load(Ordering::SeqCst), 1);
    assert_eq!(linker_build_count(), before + 1);

    write(
        dir.path(),
        "src/caller.rs",
        "fn caller\ncall helper\n// 编辑\n",
    );
    let before = linker_build_count();
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert_eq!(
        linker_build_count(),
        before,
        "provider 模式的局部重链同样不得重建全图候选表"
    );
    assert_eq!(
        provider.loads.load(Ordering::SeqCst),
        1,
        "局部重链不得重新加载清单模型"
    );
    assert_eq!(
        provider.resolves.load(Ordering::SeqCst),
        1,
        "局部重链不得重新解析模块说明符"
    );
    // 精确模块边仍由继承得到(provider 给的目标是 `src/lib.rs`)。
    assert!(
        sync.graph.edges().iter().any(|edge| {
            edge.relation == Relation::Imports
                && edge.src == "file:src/app.rs"
                && edge.dst == "file:src/lib.rs"
                && edge.provenance == Provenance::ExactCompiler
        }),
        "继承的提供器 Imports 边不能丢"
    );
}
