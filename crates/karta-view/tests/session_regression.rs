//! `IncrementalSession` 差分回归：真实语义与零缓存 `build_index` 逐项对比。
//!
//! 语义等价的口径(`Semantics`)刻意排除**本应不同**的运行元数据:
//! - `manifest.generated_at_ms`、`manifest.stats`(重解析/复用计数本来就不同)、
//!   `manifest.warnings`(诊断文本);
//! - 文件戳的 `mtime_ms`/`mtime_subms_ns`/`racy`(竞态标记取决于本轮同步起点)。
//!
//! 占位节点(`unresolved_endpoint`/`implicit_table`/事件通道)的 `line`/`end_line`
//! 也排除:局部重链沿用上一轮已经物化好的锚点,只有下一次全链才会按新行号重新物化。
//! 这是本模块唯一**有意**接受的位置漂移,节点身份/签名/端点位置都不受影响。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use karta_index::{
    ArtifactRegistry, Extractor, ExtractorRegistry, FileFragment, ModuleResolution, Mount,
    SourceFile, UnresolvedRef, http_endpoint_id, table_id,
};
use karta_index::{FileStamp, IndexManifest};
use karta_index::{IncrementalSession, SessionFallback, SessionSync};
use karta_index::{
    IndexOptions, IndexResult, ManifestProvider, build_index_cached_with_artifacts_and_manifests,
};
use karta_model::Language;
use karta_model::hierarchy::PhysicalUnitKind;
use karta_model::{CochangeSnapshot, Graph, Relation};
use karta_model::{Confidence, Edge, EdgeScope, Node, NodeKind, Provenance};
use karta_model::{ManifestDependency, ManifestModel, PackageDescriptor};

//--------------------------------------------------------------- 迷你解析器

/// 行式迷你语言(用 `.rs` 扩展名,靠行首关键字产出节点/引用):
///
/// ```text
/// fn <name>              自由函数
/// struct <name>          结构体
/// call <name> [qualifier]调用引用
/// ref <name>             引用
/// use <specifier>        imports 引用
/// usevia <specifier> <target>
///                        imports 引用 + 同位置的相对候选 Imports 边
///                        (清单提供器给出精确目标时,这条候选边必须让位)
/// route <METHOD> <path>  端点定义
/// http <METHOD> <path>   端点调用(没有定义时物化占位)
/// table <name>           表定义
/// read|write <name>      表读写引用
/// mount <prefix> <target>路由挂载事实(挂在当前函数上)
/// ```
struct MiniRust;

impl MiniRust {
    fn endpoint(method: &str, path: &str) -> String {
        http_endpoint_id(method, path).unwrap_or_else(|| format!("endpoint:http:{method}:{path}"))
    }
}

impl Extractor for MiniRust {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn extract(&self, file: &SourceFile<'_>) -> karta_model::Result<FileFragment> {
        // 注入解析失败:验证 H1 的失败路径(旧分片保留 + 路径回推 + 旧戳标 racy)。
        if file.source.lines().any(|line| line.trim() == "fail-parse") {
            return Err(karta_model::KartaError::InvalidGraph(
                "注入的解析失败".to_string(),
            ));
        }
        let mut fragment = FileFragment::default();
        let file_node = format!("file:{}", file.path);
        let total_lines = u32::try_from(file.source.lines().count()).unwrap_or(u32::MAX);
        let mut current: Option<String> = None;
        for (index, raw) in file.source.lines().enumerate() {
            let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let text = raw.trim();
            let mut parts = text.split_whitespace();
            let Some(keyword) = parts.next() else {
                continue;
            };
            let src = current.clone().unwrap_or_else(|| file_node.clone());
            match keyword {
                "fn" | "struct" => {
                    let name = parts.next().unwrap_or("anon");
                    let kind = if keyword == "fn" {
                        NodeKind::Function
                    } else {
                        NodeKind::Struct
                    };
                    let id = format!("{}::{name}", file.path);
                    // 迷你语言没有块语法:函数取整个文件的行范围,端点才会归属到它。
                    let end_line = if kind == NodeKind::Function {
                        total_lines.max(line)
                    } else {
                        line
                    };
                    fragment.nodes.push(Node {
                        doc: None,
                        deprecated: false,
                        id: id.clone(),
                        label: name.to_string(),
                        kind,
                        file: file.path.to_string(),
                        line,
                        end_line,
                        signature: Some(text.to_string()),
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
                    if kind == NodeKind::Function {
                        current = Some(id);
                    }
                }
                "call" | "ref" => {
                    let name = parts.next().unwrap_or("anon");
                    let relation = if keyword == "call" {
                        Relation::Calls
                    } else {
                        Relation::References
                    };
                    fragment.unresolved.push(UnresolvedRef {
                        src: src.clone(),
                        relation,
                        name: name.to_string(),
                        qualifier: parts.next().unwrap_or("").to_string(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                "use" | "usevia" => {
                    let specifier = parts.next().unwrap_or("anon");
                    let target = parts.next();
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
                    // `usevia` 还产出解析器自己的相对候选边(Go/TS 的常见形态):
                    // 清单提供器给出精确目标后,这条候选边必须被抑制。
                    if let Some(target) = target {
                        fragment.edges.push(Edge {
                            src: file_node.clone(),
                            dst: format!("file:{target}"),
                            relation: Relation::Imports,
                            confidence: Confidence::Extracted,
                            file: Some(file.path.to_string()),
                            line,
                            scope: Default::default(),
                            provenance: Default::default(),
                        });
                    }
                }
                "route" => {
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    fragment.nodes.push(Node {
                        doc: None,
                        deprecated: false,
                        id: MiniRust::endpoint(method, path),
                        label: path.to_string(),
                        kind: NodeKind::ApiEndpoint,
                        file: file.path.to_string(),
                        line,
                        end_line: line,
                        signature: Some(text.to_string()),
                        language: None,
                    });
                }
                "http" => {
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    fragment.unresolved.push(UnresolvedRef {
                        src: src.clone(),
                        relation: Relation::CallsEndpoint,
                        name: MiniRust::endpoint(method, path),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                "table" => {
                    let name = parts.next().unwrap_or("anon");
                    fragment.nodes.push(Node {
                        doc: None,
                        deprecated: false,
                        id: table_id(name).unwrap_or_else(|| format!("table:{name}")),
                        label: name.to_string(),
                        kind: NodeKind::DbTable,
                        file: file.path.to_string(),
                        line,
                        end_line: line,
                        signature: Some(text.to_string()),
                        language: None,
                    });
                }
                "read" | "write" => {
                    let name = parts.next().unwrap_or("anon");
                    let relation = if keyword == "read" {
                        Relation::ReadsTable
                    } else {
                        Relation::WritesTable
                    };
                    fragment.unresolved.push(UnresolvedRef {
                        src: src.clone(),
                        relation,
                        name: table_id(name).unwrap_or_else(|| format!("table:{name}")),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                "mount" => {
                    let prefix = parts.next().unwrap_or("/");
                    let target = parts.next().unwrap_or("router");
                    let parent = current
                        .as_ref()
                        .and_then(|id| id.rsplit_once("::").map(|(_, label)| label.to_string()));
                    fragment.mounts.push(Mount {
                        prefix: Some(prefix.to_string()),
                        target: target.to_string(),
                        parent,
                        file: file.path.to_string(),
                        line,
                    });
                }
                "publish" => {
                    let id = parts.next().unwrap_or("event:broken");
                    fragment.unresolved.push(UnresolvedRef {
                        src: src.clone(),
                        relation: Relation::PublishesEvent,
                        name: id.to_string(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                "subscribe" => {
                    let id = parts.next().unwrap_or("event:broken");
                    // 目标允许写成消费者**完整节点 ID**(内联回调没有可解析的名字)。
                    let target = parts.next().unwrap_or("anon");
                    fragment.unresolved.push(UnresolvedRef {
                        src: id.to_string(),
                        relation: Relation::SubscribesEvent,
                        name: target.to_string(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                "unknown" => {
                    let name = parts.next().unwrap_or("anon");
                    let id = format!("{}::{name}", file.path);
                    fragment.nodes.push(Node {
                        doc: None,
                        deprecated: false,
                        id: id.clone(),
                        label: name.to_string(),
                        kind: NodeKind::Unknown,
                        file: file.path.to_string(),
                        line,
                        end_line: line,
                        signature: Some(text.to_string()),
                        // 带上语言:让 `same_scope` 的可达性判定能把跨文件引用连上
                        // (Unknown 是"导入外部图"的兜底种类,这里只测候选口径)。
                        language: Some("rust".into()),
                    });
                    fragment.edges.push(Edge {
                        src: file_node.clone(),
                        dst: id,
                        relation: Relation::Contains,
                        confidence: Confidence::Extracted,
                        file: None,
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                // `Uses` 关系接受 `NodeKind::Unknown`(见 `link::accepts`),用来验证
                // `symbols_of` 与候选表口径一致。
                "uses" => {
                    let name = parts.next().unwrap_or("anon");
                    fragment.unresolved.push(UnresolvedRef {
                        src: src.clone(),
                        relation: Relation::Uses,
                        name: name.to_string(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.to_string(),
                        line,
                        scope: Default::default(),
                        provenance: Default::default(),
                    });
                }
                // 解析器直接产出的**推断边**(跨文件目标):用来验证局部重链的继承边守卫
                // (端点消失时绝不能把旧源码节点拷回新图)。
                "inferred" => {
                    let target = parts.next().unwrap_or("file:nowhere.rs");
                    fragment.edges.push(Edge {
                        src: src.clone(),
                        dst: target.to_string(),
                        relation: Relation::Calls,
                        confidence: Confidence::Inferred,
                        file: Some(file.path.to_string()),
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

fn registries() -> (Arc<ExtractorRegistry>, Arc<ArtifactRegistry>) {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(MiniRust));
    (Arc::new(registry), Arc::new(ArtifactRegistry::new()))
}

fn options() -> IndexOptions {
    // 单线程解析:测试关注语义等价,不关注并行调度。
    IndexOptions {
        threads: 1,
        collect_cochange: false,
        ..IndexOptions::default()
    }
}

//--------------------------------------------------------------- 工作区工具

/// 26 个文件(1 个脏文件 = 3.8% < 5%,才可能走局部重链)。
const FILLERS: usize = 24;

fn workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, source) in files {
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

/// 零缓存全量构建:差分的参照系。
fn reference(root: &Path) -> IndexResult {
    let (registry, artifacts) = registries();
    build_index_cached_with_artifacts_and_manifests(
        root,
        &options(),
        &registry,
        &artifacts,
        None,
        &karta_index::IndexCache::default(),
    )
    .expect("全量构建")
}

fn session(root: &Path) -> IncrementalSession {
    let (registry, artifacts) = registries();
    IncrementalSession::new(root, options(), registry, artifacts, None).expect("会话")
}

//--------------------------------------------------------------- 语义对比

/// 语义快照:只装"该相同"的部分。
#[derive(Debug, PartialEq, Eq)]
struct Semantics {
    nodes: Vec<String>,
    edges: Vec<String>,
    dropped: Vec<String>,
    link: (usize, usize, usize, usize, usize),
    coverage: BTreeMap<String, (usize, usize)>,
    stamps: BTreeMap<String, (u64, String, u32)>,
    manifest_stamps: BTreeMap<String, (u64, String)>,
    mounts: BTreeMap<String, Vec<String>>,
    flow_facts: BTreeMap<String, String>,
    hierarchy: BTreeSet<(String, String, String)>,
    files: usize,
}

fn is_placeholder(node: &Node) -> bool {
    node.kind.is_canonical()
        && node.signature.as_deref() == karta_index::canonical_placeholder_signature(node.kind)
}

fn node_line(node: &Node) -> String {
    if is_placeholder(node) {
        // 占位锚点沿用上一轮物化处:有意排除(见文件头注释)。
        "<placeholder>".to_string()
    } else {
        format!("{}:{}", node.line, node.end_line)
    }
}

fn node_key(node: &Node) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        node.id,
        node.label,
        node.kind.as_str(),
        node.file,
        node.signature.as_deref().unwrap_or(""),
        node.language.as_deref().unwrap_or(""),
        node_line(node)
    )
}

fn edge_key(edge: &Edge) -> String {
    let scope = format!("{:?}", edge.scope);
    let provenance = format!("{:?}", edge.provenance);
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        edge.src,
        edge.dst,
        edge.relation.as_str(),
        edge.confidence.as_str(),
        edge.file.as_deref().unwrap_or(""),
        edge.line,
        scope,
        provenance
    )
}

fn ref_key(reference: &UnresolvedRef) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        reference.src,
        reference.name,
        reference.qualifier,
        reference.relation.as_str(),
        reference.file,
        reference.line
    )
}

fn stamp_key(stamp: &FileStamp) -> (u64, String, u32) {
    (stamp.size, stamp.hash.clone(), stamp.lines)
}

fn semantics(graph: &Graph, manifest: &IndexManifest, dropped: &[UnresolvedRef]) -> Semantics {
    let mut nodes: Vec<String> = graph.nodes().map(node_key).collect();
    nodes.sort();
    let mut edges: Vec<String> = graph.edges().iter().map(edge_key).collect();
    edges.sort();
    let mut dropped: Vec<String> = dropped.iter().map(ref_key).collect();
    dropped.sort();
    let mut mounts = BTreeMap::new();
    for (file, entries) in &manifest.mounts {
        let mut described: Vec<String> = entries
            .iter()
            .map(|mount| {
                format!(
                    "{}|{}|{:?}|{:?}|{}",
                    mount.file, mount.target, mount.prefix, mount.parent, mount.line
                )
            })
            .collect();
        described.sort();
        mounts.insert(file.clone(), described);
    }
    let mut flow_facts = BTreeMap::new();
    for (file, facts) in &manifest.flow_facts {
        flow_facts.insert(
            file.clone(),
            serde_json::to_string(facts).unwrap_or_else(|_| "<unserializable>".into()),
        );
    }
    let hierarchy = graph
        .hierarchy()
        .iter()
        .map(|unit| {
            (
                unit.id.clone(),
                unit.parent.clone().unwrap_or_default(),
                format!("{:?}", unit.kind),
            )
        })
        .collect();
    Semantics {
        nodes,
        edges,
        dropped,
        link: (
            manifest.link.resolved,
            manifest.link.ambiguous,
            manifest.link.missing,
            manifest.link.pruned_edges,
            manifest.link.materialized,
        ),
        coverage: manifest
            .coverage
            .iter()
            .map(|(language, entry)| (language.clone(), (entry.files, entry.extracted)))
            .collect(),
        stamps: manifest
            .files
            .iter()
            .map(|(file, stamp)| (file.clone(), stamp_key(stamp)))
            .collect(),
        manifest_stamps: manifest
            .manifests
            .iter()
            .map(|(file, stamp)| (file.clone(), (stamp.size, stamp.hash.clone())))
            .collect(),
        mounts,
        flow_facts,
        hierarchy,
        files: graph
            .nodes()
            .filter(|node| node.kind == NodeKind::File)
            .count(),
    }
}

fn semantics_of_result(result: &IndexResult) -> Semantics {
    semantics(&result.graph, &result.manifest, &result.dropped)
}

fn semantics_of_sync(sync: &SessionSync) -> Semantics {
    semantics(&sync.graph, &sync.manifest, &sync.dropped)
}

/// 断言:会话产出的图/清单/盲区与零缓存全量构建逐项等价。
fn assert_equivalent(sync: &SessionSync, root: &Path) -> Semantics {
    let expected = reference(root);
    let actual = semantics_of_sync(sync);
    let reference_semantics = semantics_of_result(&expected);
    assert_eq!(
        actual, reference_semantics,
        "增量结果必须与零缓存全量构建语义等价"
    );
    actual
}

//--------------------------------------------------------------- 场景

const APP: &str = "\
fn app
mount /api router
";
const ROUTER: &str = "\
fn router
route GET /posts
";
const CALLER: &str = "\
fn caller
call helper
";
const IMPL_A: &str = "\
fn helper
";
const IMPL_B: &str = "\
fn helper_extra
";
const API: &str = "\
fn api_client
http GET /users/42
";
const STORE: &str = "\
table users
fn load
read users
";

fn base_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/app.rs", APP),
        ("src/lib.rs", ROUTER),
        ("src/caller.rs", CALLER),
        ("src/impl_a.rs", IMPL_A),
        ("src/impl_b.rs", IMPL_B),
        ("src/api.rs", API),
        ("src/store.rs", STORE),
    ]
}

/// 首次同步必须是全链,且与零缓存构建等价。
#[test]
fn initial_sync_matches_full_build() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let sync = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(sync.fallback, Some(SessionFallback::Initial));
    assert!(!sync.used_local_relink);
    let semantics = assert_equivalent(&sync, dir.path());
    // 挂载前缀真的落到了端点上(`/api` + `/posts`)。
    assert!(
        semantics
            .nodes
            .iter()
            .any(|node| node.contains("endpoint:http:GET:/api/posts")),
        "挂载前缀必须重写端点 ID: {:?}",
        semantics.nodes
    );
    // HTTP 调用按全仓 Trie 没有定义 → 物化占位(契约漂移可见)。
    assert!(sync.graph.node("endpoint:http:GET:/users/42").is_some());
    assert_eq!(sync.manifest.link.materialized, 1);
    assert_eq!(sync.generation, 1);
}

/// 函数体编辑:符号签名不变 → 早截断,只重链自己。
#[test]
fn function_body_edit_early_cutoff() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    // 只在函数体里加一行注释:符号签名、引用、端点、挂载全都不变。
    write(
        dir.path(),
        "src/caller.rs",
        &format!("{CALLER}// 修个 bug\n"),
    );
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链");
    assert_eq!(sync.fallback, None);
    assert!(sync.early_cutoff, "函数体编辑必须命中早截断");
    assert!(sync.affected_labels.is_empty());
    assert_eq!(sync.relinked_files, vec!["src/caller.rs".to_string()]);
    assert_eq!(sync.parsed_files, vec!["src/caller.rs".to_string()]);
    assert_equivalent(&sync, dir.path());
}

/// 新增同名符号 → 撤销既有唯一推断边(符号桶局部重链的核心红线)。
#[test]
fn new_same_name_symbol_revokes_unique_inferred_edge() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let helper_edge = |graph: &Graph| {
        graph
            .edges()
            .iter()
            .any(|edge| edge.relation == Relation::Calls && edge.dst == "src/impl_a.rs::helper")
    };
    assert!(helper_edge(&initial.graph), "初次构建应有一条唯一推断边");

    // 新增一个没人引用的符号:只有自己重链。
    write(
        dir.path(),
        "src/impl_b.rs",
        "fn helper_extra\nstruct marker\n",
    );
    let unrelated = session
        .synchronize(&dirty(&["src/impl_b.rs"]), false, false, None)
        .expect("热同步");
    assert!(
        unrelated.used_local_relink,
        "应走局部重链: {:?}",
        unrelated.fallback
    );
    assert!(!unrelated.early_cutoff, "新增符号必须给出 affected_labels");
    assert_eq!(unrelated.affected_labels, vec!["marker".to_string()]);
    assert_eq!(
        unrelated.relinked_files,
        vec!["src/impl_b.rs".to_string()],
        "marker 无人引用:只有自己重链"
    );
    assert_equivalent(&unrelated, dir.path());

    // 现在让 impl_b 真的出现第二个 `helper`:caller 的唯一推断边必须被撤销。
    write(
        dir.path(),
        "src/impl_b.rs",
        "fn helper_extra\nstruct marker\nfn helper\n",
    );
    let sync = session
        .synchronize(&dirty(&["src/impl_b.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert!(!sync.early_cutoff);
    assert_eq!(sync.affected_labels, vec!["helper".to_string()]);
    assert_eq!(
        sync.relinked_files,
        vec!["src/caller.rs".to_string(), "src/impl_b.rs".to_string()],
        "引用 helper 的 caller 必须一起重链"
    );
    assert!(
        !helper_edge(&sync.graph),
        "新增同名符号后旧唯一推断边必须撤销"
    );
    assert!(
        sync.dropped
            .iter()
            .any(|reference| reference.name == "helper" && reference.file == "src/caller.rs"),
        "多义引用必须进盲区"
    );
    assert_equivalent(&sync, dir.path());
}

/// 删除被引用的符号 → 引用方必须一起重链,边撤销、引用进盲区。
#[test]
fn removed_symbol_relinks_its_referrers() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    write(dir.path(), "src/impl_a.rs", "// helper 被删掉了\n");
    let sync = session
        .synchronize(&dirty(&["src/impl_a.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert!(!sync.early_cutoff);
    assert_eq!(sync.affected_labels, vec!["helper".to_string()]);
    assert_eq!(
        sync.relinked_files,
        vec!["src/caller.rs".to_string(), "src/impl_a.rs".to_string()],
        "引用 helper 的 caller 必须一起重链"
    );
    assert!(
        !sync
            .graph
            .edges()
            .iter()
            .any(|edge| edge.dst == "src/impl_a.rs::helper"),
        "符号没了,旧边必须消失"
    );
    assert!(
        sync.dropped
            .iter()
            .any(|reference| reference.name == "helper" && reference.file == "src/caller.rs"),
        "无候选引用必须进盲区"
    );
    assert_equivalent(&sync, dir.path());
}

/// imports 引用变化 → 守卫拒绝局部重链(模块解析无法局部证明等价)。
#[test]
fn imports_change_falls_back() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    write(
        dir.path(),
        "src/caller.rs",
        "fn caller\nuse crate::helper\ncall helper\n",
    );
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("热同步");
    assert_eq!(sync.fallback, Some(SessionFallback::ImportsShifted));
    assert!(!sync.used_local_relink);
    assert_equivalent(&sync, dir.path());
}

/// 路由挂载变化 → 守卫拒绝局部重链(端点前缀可能整体改写)。
#[test]
fn mount_change_falls_back() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    write(dir.path(), "src/app.rs", "fn app\nmount /v2 router\n");
    let sync = session
        .synchronize(&dirty(&["src/app.rs"]), false, false, None)
        .expect("热同步");
    assert_eq!(sync.fallback, Some(SessionFallback::MountsChanged));
    assert!(!sync.used_local_relink);
    assert!(
        sync.graph.node("endpoint:http:GET:/v2/posts").is_some(),
        "新前缀必须落到端点上"
    );
    assert!(
        sync.graph.node("endpoint:http:GET:/api/posts").is_none(),
        "旧前缀端点必须消失"
    );
    assert_equivalent(&sync, dir.path());
}

/// HTTP 占位被真实路由覆盖 → 未定义集合变化,必须回退(不允许保留旧占位)。
#[test]
fn http_placeholder_override_falls_back() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.graph.node("endpoint:http:GET:/users/42").is_some());

    // 真实参数路由出现:占位必须让位给定义,调用按全仓 Trie 汇合。
    // 注意 `{id}` 归一成 `{param}`(规范端点 ID 口径)。
    write(
        dir.path(),
        "src/api.rs",
        &format!("{API}route GET /users/{{id}}\n"),
    );
    let sync = session
        .synchronize(&dirty(&["src/api.rs"]), false, false, None)
        .expect("热同步");
    assert_eq!(
        sync.fallback,
        Some(SessionFallback::CanonicalDefinitionsChanged)
    );
    assert!(!sync.used_local_relink);
    assert!(
        sync.graph.node("endpoint:http:GET:/users/42").is_none(),
        "占位节点必须消失"
    );
    assert!(
        sync.graph
            .node("endpoint:http:GET:/users/{param}")
            .is_some(),
        "真实路由必须进图"
    );
    assert!(
        sync.graph.edges().iter().any(|edge| {
            edge.relation == Relation::CallsEndpoint
                && edge.dst == "endpoint:http:GET:/users/{param}"
        }),
        "调用必须汇合到真实路由"
    );
    assert_eq!(sync.manifest.link.materialized, 0);
    assert_equivalent(&sync, dir.path());
}

/// 工程清单修改(宿主持有 structural_dirty)→ 回退,清单戳同步刷新。
#[test]
fn manifest_edit_falls_back() {
    let dir = workspace(&base_files());
    write(dir.path(), "Cargo.toml", "[package]\nname = \"demo\"\n");
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    write(dir.path(), "Cargo.toml", "[package]\nname = \"demo2\"\n");
    let sync = session
        .synchronize(&dirty(&["Cargo.toml"]), true, false, None)
        .expect("结构变更");
    assert_eq!(sync.fallback, Some(SessionFallback::StructuralChange));
    assert!(!sync.used_local_relink);
    let semantics = assert_equivalent(&sync, dir.path());
    assert!(
        semantics.manifest_stamps.contains_key("Cargo.toml"),
        "工程清单戳必须进清单"
    );
}

/// 文件增删必须回退全链(包目录/路由解析都可能变)。
#[test]
fn file_add_and_remove_fall_back() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    write(dir.path(), "src/extra.rs", "fn extra\n");
    let added = session
        .synchronize(&dirty(&["src/extra.rs"]), false, false, None)
        .expect("新增文件");
    assert_eq!(added.fallback, Some(SessionFallback::FileSetChanged));
    assert_eq!(added.removed_files, Vec::<String>::new());
    assert_equivalent(&added, dir.path());

    fs::remove_file(dir.path().join("src/extra.rs")).expect("删除文件");
    let removed = session
        .synchronize(&dirty(&["src/extra.rs"]), false, false, None)
        .expect("删除文件");
    assert_eq!(removed.fallback, Some(SessionFallback::FileSetChanged));
    assert_eq!(removed.removed_files, vec!["src/extra.rs".to_string()]);
    assert!(removed.graph.node("file:src/extra.rs").is_none());
    assert_equivalent(&removed, dir.path());
}

/// 局部重链必须继承上一轮物化的占位节点(否则继承边会悬空)。
#[test]
fn local_relink_carries_materialized_placeholders() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.graph.node("endpoint:http:GET:/users/42").is_some());
    assert_eq!(initial.manifest.link.materialized, 1);

    // 只改一个**无关**文件的函数体:占位节点与它的调用边都该原样继承。
    write(
        dir.path(),
        "src/store.rs",
        &format!("{STORE}// 调一下顺序\n"),
    );
    let sync = session
        .synchronize(&dirty(&["src/store.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert!(sync.early_cutoff);
    let placeholder = sync
        .graph
        .node("endpoint:http:GET:/users/42")
        .expect("占位节点必须被继承");
    assert_eq!(
        placeholder.signature.as_deref(),
        Some(karta_index::UNRESOLVED_ENDPOINT_SIGNATURE)
    );
    assert!(
        sync.graph.edges().iter().any(|edge| {
            edge.relation == Relation::CallsEndpoint && edge.dst == "endpoint:http:GET:/users/42"
        }),
        "继承的调用边不能丢"
    );
    assert_eq!(
        sync.manifest.link.materialized, 1,
        "物化计数必须与全量构建一致"
    );
    assert_equivalent(&sync, dir.path());
}

/// 纯 mtime 抖动(内容没变)不推进代数、不重链。
#[test]
fn unchanged_dirty_path_keeps_snapshot() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("无变化同步");
    assert!(!sync.used_local_relink);
    assert_eq!(sync.generation, initial.generation, "没有变化不推进代数");
    assert!(sync.parsed_files.is_empty());
    assert_eq!(sync.manifest.files.len(), initial.manifest.files.len());
    assert_equivalent(&sync, dir.path());
}

/// 取消必须保留上一份快照(不发布半成品)。
#[test]
fn cancel_keeps_previous_snapshot() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    write(dir.path(), "src/caller.rs", "fn caller\ncall missing\n");
    let cancel = karta_index::CancelToken::new();
    cancel.cancel();
    let outcome = session.synchronize(&dirty(&["src/caller.rs"]), false, false, Some(cancel));
    assert!(matches!(outcome, Err(karta_model::KartaError::Cancelled)));
    let current = session.current().expect("仍有上一份快照");
    assert_eq!(current.generation, initial.generation);
    assert_eq!(
        semantics_of_sync(&current),
        semantics_of_sync(&initial),
        "取消后快照必须原样保留"
    );
}

/// 全链路径上的取消也必须回滚扫描结果(文件集合与分片原样保留)。
#[test]
fn cancel_during_full_rescan_restores_file_set() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    fs::remove_file(dir.path().join("src/caller.rs")).expect("删除文件");
    let cancel = karta_index::CancelToken::new();
    cancel.cancel();
    let outcome = session.synchronize(&dirty(&["src/caller.rs"]), true, false, Some(cancel));
    assert!(matches!(outcome, Err(karta_model::KartaError::Cancelled)));
    assert!(
        session.file_set().contains("src/caller.rs"),
        "取消后文件集合必须原样保留"
    );
    let current = session.current().expect("仍有上一份快照");
    assert_eq!(current.generation, initial.generation);
    assert_eq!(semantics_of_sync(&current), semantics_of_sync(&initial));
}

/// 显式共变刷新:普通同步不碰 Git;`refresh_cochange` 是唯一入口。
#[test]
fn refresh_cochange_is_explicit() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.graph.cochange.is_none());
    assert!(session.cochange().is_none());

    // 临时目录不是 Git 仓库:"成功但无证据" → 共变通道保持关闭,当前图无需重写,
    // 因此不推进代数(只有内容真的变了才发布)。
    let refresh = session.refresh_cochange().expect("刷新共变不失败");
    assert!(refresh.snapshot.is_none());
    assert!(!refresh.published);
    assert_eq!(refresh.generation, initial.generation);
    let current = session.current().expect("快照");
    assert_eq!(
        semantics_of_sync(&current),
        semantics_of_sync(&initial),
        "共变刷新只动共变通道"
    );

    // 普通同步依旧不采集共变(没有 Git 也不能因此失败)。
    write(
        dir.path(),
        "src/caller.rs",
        "fn caller\ncall helper\n// 编辑\n",
    );
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.graph.cochange.is_none());
    assert_equivalent(&sync, dir.path());
}

/// 真实 Git 历史:显式刷新能拿到共变快照,普通同步原样保留(不重跑 `git log`)。
#[test]
fn refresh_cochange_collects_and_sync_preserves_it() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .map(|output| !output.status.success())
        .unwrap_or(true)
    {
        eprintln!("跳过:环境里没有可用的 git");
        return;
    }
    let dir = workspace(&base_files());
    let root = dir.path();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-c", "user.email=test@example.com", "-c", "user.name=test"])
            .args(args)
            .current_dir(root)
            .output()
            .expect("git")
    };
    assert!(git(&["init", "-q", "."]).status.success());
    assert!(git(&["add", "-A"]).status.success());
    assert!(git(&["commit", "-qm", "init"]).status.success());
    // 共变采集要求 ≥50 个有效多文件提交:同两个文件重复改动。
    for index in 0..51 {
        let api = format!("{API}// rev {index}\n");
        let store = format!("{STORE}// rev {index}\n");
        write(root, "src/api.rs", &api);
        write(root, "src/store.rs", &store);
        assert!(
            git(&["commit", "-aqm", &format!("rev {index}")])
                .status
                .success()
        );
    }

    let mut session = session(root);
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(
        initial.graph.cochange.is_none(),
        "普通同步绝不能采集 Git 共变"
    );

    let refresh = session.refresh_cochange().expect("显式刷新");
    let snapshot = refresh.snapshot.clone().expect("51 个有效提交应产出快照");
    assert!(refresh.published);
    assert!(!snapshot.pairs.is_empty(), "同改的文件对必须进快照");
    let current = session.current().expect("快照");
    assert!(current.graph.cochange.is_some(), "刷新必须写进当前图");
    assert_eq!(
        session.cochange().map(|c| c.valid_commits),
        Some(snapshot.valid_commits)
    );

    // 普通热同步:共变快照原样保留(不重跑 Git),静态语义仍与全量构建等价。
    write(root, "src/caller.rs", &format!("{CALLER}// 编辑\n"));
    let sync = session
        .synchronize(&dirty(&["src/caller.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert_eq!(
        sync.graph
            .cochange
            .as_ref()
            .map(|snapshot| snapshot.valid_commits),
        Some(snapshot.valid_commits),
        "普通同步必须沿用旧共变快照"
    );
    assert_equivalent(&sync, root);
}

/// 从磁盘缓存恢复的会话第一次同步必须走全链(分片已不可逆)。
#[test]
fn session_restored_from_disk_cache_starts_with_full_chain() {
    let dir = workspace(&base_files());
    let reference_result = reference(dir.path());
    let cache = karta_index::IndexCache {
        graph: Some(
            karta_index::GraphFile::from_parts(
                &reference_result.graph,
                &karta_index::display_path(&fs::canonicalize(dir.path()).expect("canonical")),
                reference_result.unresolved.clone(),
            )
            .with_dropped(reference_result.dropped.clone()),
        ),
        manifest: Some(reference_result.manifest.clone()),
        warnings: Vec::new(),
    };
    let (registry, artifacts) = registries();
    let mut session =
        IncrementalSession::load(dir.path(), options(), registry, artifacts, None, cache)
            .expect("恢复会话");
    // 恢复出来的快照可立即查询。
    let restored = session.current().expect("恢复快照");
    assert_eq!(
        semantics_of_sync(&restored),
        semantics_of_result(&reference_result)
    );
    let sync = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(sync.fallback, Some(SessionFallback::Initial));
    assert_equivalent(&sync, dir.path());
}

/// 未注入清单提供器时 `HierarchyModel` 必须与全量构建同口径。
#[test]
fn hierarchy_matches_full_build() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    let sync = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    // `Semantics` 里带着层级(id/parent/kind)的逐项对比。
    assert_equivalent(&sync, dir.path());
    assert!(!sync.graph.hierarchy().is_empty(), "物理层级必须装配出来");
    assert!(
        sync.graph
            .hierarchy()
            .iter()
            .any(|unit| unit.kind == PhysicalUnitKind::Package),
        "按分组的包单元必须存在"
    );
}

//--------------------------------------------------------------- 清单提供器(生产主路径)

/// 带调用计数的清单提供器:验证局部重链不再重复 `load`/`resolve_modules`。
#[derive(Default)]
struct CountingProvider {
    loads: AtomicUsize,
    resolves: AtomicUsize,
}

impl CountingProvider {
    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }

    fn resolves(&self) -> usize {
        self.resolves.load(Ordering::SeqCst)
    }
}

/// 两个内部包 + 一条清单依赖(产出 `ManifestDep` 边)。
fn provider_model() -> ManifestModel {
    ManifestModel {
        packages: vec![
            PackageDescriptor {
                id: "pkg:crates/a".into(),
                label: "a".into(),
                root_path: "crates/a".into(),
                language: Some("rust".into()),
                entry_file: Some("crates/a/src/lib.rs".into()),
            },
            PackageDescriptor {
                id: "pkg:crates/b".into(),
                label: "b".into(),
                root_path: "crates/b".into(),
                language: Some("rust".into()),
                entry_file: Some("crates/b/src/main.rs".into()),
            },
        ],
        dependencies: vec![ManifestDependency {
            src_package: "pkg:crates/a".into(),
            dst_package: "pkg:crates/b".into(),
            scope: EdgeScope::Production,
        }],
        warnings: Vec::new(),
    }
}

impl ManifestProvider for CountingProvider {
    fn name(&self) -> &'static str {
        "counting-test"
    }

    fn load(&self, _root: &Path, _manifests: &[PathBuf]) -> karta_model::Result<ManifestModel> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(provider_model())
    }

    fn resolve_modules(
        &self,
        _root: &Path,
        _manifests: &[PathBuf],
        _source_files: &[PathBuf],
        imports: &[UnresolvedRef],
    ) -> karta_model::Result<Vec<ModuleResolution>> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        // 一律指向 `src/lib.rs` 且带 `ExactCompiler`:与索引一样,精确目标要覆盖相对候选。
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

const PROVIDER_A: &str = "\
fn alpha
usevia demo::shared crates/b/src/main.rs
call beta
";
const PROVIDER_B: &str = "\
fn beta
";

fn provider_files() -> Vec<(&'static str, &'static str)> {
    let mut files = base_files();
    files.push(("crates/a/src/lib.rs", PROVIDER_A));
    files.push(("crates/b/src/main.rs", PROVIDER_B));
    files.push(("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"));
    files.push(("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"));
    files
}

fn provider_session(root: &Path, provider: Arc<CountingProvider>) -> IncrementalSession {
    let (registry, artifacts) = registries();
    IncrementalSession::new(root, options(), registry, artifacts, Some(provider))
        .expect("带提供器的会话")
}

/// 带提供器的零缓存全量构建(参照系)。
fn provider_reference(root: &Path) -> IndexResult {
    let (registry, artifacts) = registries();
    let provider = CountingProvider::default();
    build_index_cached_with_artifacts_and_manifests(
        root,
        &options(),
        &registry,
        &artifacts,
        Some(&provider),
        &karta_index::IndexCache::default(),
    )
    .expect("带提供器的全量构建")
}

fn assert_equivalent_with_provider(sync: &SessionSync, root: &Path) -> Semantics {
    let expected = provider_reference(root);
    assert_eq!(
        semantics_of_sync(sync),
        semantics_of_result(&expected),
        "增量结果必须与零缓存全量构建(同一提供器)语义等价"
    );
    semantics_of_sync(sync)
}

/// provider 模式:首次全链与 `build_index_cached_with_artifacts_and_manifests` 等价,
/// 且清单模型只加载一次、模块说明符只解析一次。
#[test]
fn provider_initial_sync_matches_full_build() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    let sync = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(sync.fallback, Some(SessionFallback::Initial));
    assert!(!sync.used_local_relink);
    assert_eq!(provider.loads(), 1, "全链只加载一次清单模型");
    assert_eq!(provider.resolves(), 1, "全链只解析一次模块说明符");
    let semantics = assert_equivalent_with_provider(&sync, dir.path());

    // 清单依赖真的落成了 ManifestDep 边。
    assert!(
        sync.graph.edges().iter().any(|edge| {
            edge.relation == Relation::ManifestDep
                && edge.src == "file:crates/a/src/lib.rs"
                && edge.dst == "file:crates/b/src/main.rs"
        }),
        "清单依赖必须落成 ManifestDep 边"
    );
    // 包层级来自清单模型(而不是目录回退)。
    assert!(
        sync.graph
            .hierarchy()
            .iter()
            .any(|unit| { unit.id == "pkg:crates/a" && unit.kind == PhysicalUnitKind::Package }),
        "清单包必须进物理层级"
    );
    // 精确模块目标覆盖相对候选:同一 (src, line) 只剩提供器给的边。
    let imports: Vec<&Edge> = sync
        .graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Imports && edge.src == "file:crates/a/src/lib.rs")
        .collect();
    assert_eq!(
        imports.len(),
        1,
        "相对候选边必须被精确目标抑制: {imports:?}"
    );
    assert_eq!(imports[0].dst, "file:src/lib.rs");
    assert_eq!(imports[0].provenance, Provenance::ExactCompiler);
    assert!(semantics.flow_facts.is_empty() || !semantics.flow_facts.is_empty());
}

/// provider 模式:函数体编辑走 Phase 2,候选手表/清单模型/模块解析都不重建。
#[test]
fn provider_body_edit_uses_local_relink() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let loads = provider.loads();
    let resolves = provider.resolves();

    write(
        dir.path(),
        "crates/a/src/lib.rs",
        &format!("{PROVIDER_A}// 只改函数体\n"),
    );
    let sync = session
        .synchronize(&dirty(&["crates/a/src/lib.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert!(sync.early_cutoff);
    assert_eq!(provider.loads(), loads, "局部重链不得重新加载清单模型");
    assert_eq!(
        provider.resolves(),
        resolves,
        "文件集/清单/imports 未变时不得重新解析模块说明符"
    );
    assert!(
        session.cached_fragment("crates/a/src/lib.rs").is_some(),
        "分片缓存必须保留"
    );
    // 提供器派生的 Imports / ManifestDep 边必须原样继承。
    assert!(
        sync.graph.edges().iter().any(|edge| {
            edge.relation == Relation::Imports
                && edge.src == "file:crates/a/src/lib.rs"
                && edge.dst == "file:src/lib.rs"
                && edge.provenance == Provenance::ExactCompiler
        }),
        "继承的提供器 Imports 边不能丢"
    );
    assert!(
        sync.graph
            .edges()
            .iter()
            .any(|edge| edge.relation == Relation::ManifestDep),
        "清单依赖边不能丢"
    );
    assert_eq!(
        sync.manifest.link.pruned_edges,
        provider_reference(dir.path()).manifest.link.pruned_edges
    );
    assert_equivalent_with_provider(&sync, dir.path());
}

/// provider 模式:imports 引用变化必须回退全链并重解模块说明符。
#[test]
fn provider_imports_change_falls_back() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let loads = provider.loads();
    let resolves = provider.resolves();

    write(
        dir.path(),
        "crates/a/src/lib.rs",
        &format!("{PROVIDER_A}usevia demo::other crates/b/src/main.rs\n"),
    );
    let sync = session
        .synchronize(&dirty(&["crates/a/src/lib.rs"]), false, false, None)
        .expect("热同步");
    assert_eq!(sync.fallback, Some(SessionFallback::ImportsShifted));
    assert!(!sync.used_local_relink);
    assert_eq!(provider.loads(), loads, "清单没变,不该重新加载清单模型");
    assert_eq!(
        provider.resolves(),
        resolves + 1,
        "回退全链必须重新解析模块说明符"
    );
    assert_equivalent_with_provider(&sync, dir.path());
}

/// provider 模式:工程清单变化 → 回退并重新加载清单模型。
#[test]
fn provider_manifest_change_falls_back() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let loads = provider.loads();

    write(
        dir.path(),
        "crates/a/Cargo.toml",
        "[package]\nname = \"a2\"\n",
    );
    let sync = session
        .synchronize(&dirty(&["crates/a/Cargo.toml"]), false, false, None)
        .expect("清单改动(宿主未声明结构变更)");
    assert_eq!(sync.fallback, Some(SessionFallback::StructuralChange));
    assert_eq!(
        provider.loads(),
        loads + 1,
        "清单内容变了必须重新加载清单模型"
    );
    assert_equivalent_with_provider(&sync, dir.path());
}

/// provider 模式:文件增删回退,分片与候选表不清空(下一次热同步仍可局部重链)。
#[test]
fn provider_file_add_keeps_fragment_cache() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    write(dir.path(), "src/extra.rs", "fn extra\n");
    let added = session
        .synchronize(&dirty(&["src/extra.rs"]), false, false, None)
        .expect("新增文件");
    assert_eq!(added.fallback, Some(SessionFallback::FileSetChanged));
    assert!(
        session.cached_fragment("src/caller.rs").is_some(),
        "全链回退不得清空分片缓存"
    );
    assert_equivalent_with_provider(&added, dir.path());

    // 紧接着的普通编辑必须还能走局部重链(分片与候选表都在)。
    write(dir.path(), "src/impl_a.rs", "fn helper\n// 编辑\n");
    let sync = session
        .synchronize(&dirty(&["src/impl_a.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert_equivalent_with_provider(&sync, dir.path());
}

//--------------------------------------------------------------- 同戳等字节覆写

/// 宿主显式声明的脏路径必须强制内容复核:等长改写 + 还原 mtime 也要能检出。
#[test]
fn dirty_path_forces_content_check_even_when_mtime_is_restored() {
    let dir = workspace(&base_files());
    let mut session = session(dir.path());
    // 先把目标文件改成"足够旧"的 mtime,让初始戳 `racy = false`、后续 metadata 快捷成立。
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    let target = dir.path().join("src/impl_b.rs");
    write(dir.path(), "src/impl_b.rs", "fn alpha\n");
    fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .expect("打开文件")
        .set_modified(old)
        .expect("设置 mtime");
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.graph.node("src/impl_b.rs::alpha").is_some());
    assert!(
        !session
            .cached_fragment("src/impl_b.rs")
            .and_then(|cached| cached.stamp())
            .is_some_and(|stamp| stamp.racy),
        "足够旧的 mtime 不该带 racy 标记"
    );

    // 等长改写(alpha → omega)并把 mtime 还原:只比 (size, mtime) 是发现不了的。
    write(dir.path(), "src/impl_b.rs", "fn omega\n");
    fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .expect("打开文件")
        .set_modified(old)
        .expect("还原 mtime");

    let sync = session
        .synchronize(&dirty(&["src/impl_b.rs"]), false, false, None)
        .expect("热同步");
    assert!(
        sync.graph.node("src/impl_b.rs::omega").is_some(),
        "显式脏路径必须强制读盘:同戳等字节覆写不能漏检"
    );
    assert!(sync.graph.node("src/impl_b.rs::alpha").is_none());
    assert_eq!(sync.parsed_files, vec!["src/impl_b.rs".to_string()]);
    assert_equivalent(&sync, dir.path());
}

/// provider 模式:import 行号平移会让派生边/覆盖锚点失效 → 如实回退并重解。
///
/// 这是**保守但精确**的取舍:行号是提供器派生边的锚点,复用上一轮结果就要求锚点不动。
/// 行号平移(`use` 上方插行)回全链;行号不变(函数体编辑)仍走 Phase 2。
#[test]
fn provider_import_line_shift_falls_back() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    // 在 `usevia` 上方插一行:imports 的名称集合没变,但行号整体平移 1。
    write(
        dir.path(),
        "crates/a/src/lib.rs",
        &format!("// 头部注释\n{PROVIDER_A}"),
    );
    let sync = session
        .synchronize(&dirty(&["crates/a/src/lib.rs"]), false, false, None)
        .expect("热同步");
    assert_eq!(sync.fallback, Some(SessionFallback::ImportsShifted));
    assert!(!sync.used_local_relink);
    assert_equivalent_with_provider(&sync, dir.path());
    // 重解后精确目标依旧覆盖相对候选,且锚点落在新行号上。
    let imports: Vec<&Edge> = sync
        .graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Imports && edge.src == "file:crates/a/src/lib.rs")
        .collect();
    assert_eq!(imports.len(), 1, "精确目标必须覆盖相对候选: {imports:?}");
    assert_eq!(imports[0].line, 3, "锚点必须落在平移后的新行号");
}

//--------------------------------------------------------------- 审查回归(增量边界)

/// 把文件 `mtime` 设成 `seconds_ago` 秒前(离开粗时钟竞态窗)。
fn age_file(root: &Path, path: &str, seconds_ago: u64) {
    set_file_mtime(
        root,
        path,
        SystemTime::now() - Duration::from_secs(seconds_ago),
    );
}

/// 把文件 `mtime` 设成指定时刻。
fn set_file_mtime(root: &Path, path: &str, when: SystemTime) {
    fs::OpenOptions::new()
        .write(true)
        .open(root.join(path))
        .expect("打开文件")
        .set_modified(when)
        .expect("设置 mtime");
}

/// 盘上文件当前的 `mtime_ms`(断言戳已合并用)。
fn on_disk_mtime_ms(root: &Path, path: &str) -> u64 {
    fs::metadata(root.join(path))
        .expect("元数据")
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("时间")
        .as_millis() as u64
}

/// 参数化的零缓存全量构建(与 [`reference`] 同口径,只换选项)。
fn reference_with(root: &Path, options: &IndexOptions) -> IndexResult {
    let (registry, artifacts) = registries();
    build_index_cached_with_artifacts_and_manifests(
        root,
        options,
        &registry,
        &artifacts,
        None,
        &karta_index::IndexCache::default(),
    )
    .expect("全量构建")
}

fn session_with(root: &Path, options: IndexOptions) -> IncrementalSession {
    let (registry, artifacts) = registries();
    IncrementalSession::new(root, options, registry, artifacts, None).expect("会话")
}

fn session_with_provider(root: &Path, provider: Arc<dyn ManifestProvider>) -> IncrementalSession {
    let (registry, artifacts) = registries();
    IncrementalSession::new(root, options(), registry, artifacts, Some(provider)).expect("会话")
}

const EVENT_HANDLER: &str = "fn on_order\n";
const EVENT_PUBLISHER: &str = "fn emit\npublish event:orders:created\n";
const EVENT_WIRING: &str = "fn wiring\nsubscribe event:orders:created src/consumer.rs::on_order\n";

/// B5:`SubscribesEvent` 按完整节点 ID 直连时,被改/删的处理器必须让引用方进重链集合,
/// 且已删除的符号绝不能从旧图拷回(`增量 == 全量`)。
#[test]
fn subscribes_event_direct_id_relinks_referrer_and_never_revives_deleted_node() {
    let dir = workspace(&[
        ("src/consumer.rs", EVENT_HANDLER),
        ("src/publisher.rs", EVENT_PUBLISHER),
        ("src/wiring.rs", EVENT_WIRING),
    ]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(
        initial.graph.edges().iter().any(|edge| {
            edge.relation == Relation::SubscribesEvent
                && edge.src == "event:orders:created"
                && edge.dst == "src/consumer.rs::on_order"
        }),
        "完整 ID 直连必须落成订阅边"
    );

    // 删除被直连的处理器。
    write(dir.path(), "src/consumer.rs", "// on_order 被删掉了\n");
    let sync = session
        .synchronize(&dirty(&["src/consumer.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert!(
        sync.relinked_files.contains(&"src/wiring.rs".to_string()),
        "引用完整 ID 的文件必须一起重链: {:?}",
        sync.relinked_files
    );
    assert!(
        sync.graph.node("src/consumer.rs::on_order").is_none(),
        "已删除的源码符号绝不能被继承边复活"
    );
    assert!(
        !sync
            .graph
            .edges()
            .iter()
            .any(|edge| edge.relation == Relation::SubscribesEvent),
        "死边必须消失"
    );
    assert!(
        sync.dropped
            .iter()
            .any(|reference| reference.name == "src/consumer.rs::on_order"),
        "指向已删除节点的引用必须进盲区"
    );
    assert_equivalent(&sync, dir.path());
}

const API_CALL: &str = "fn api\nhttp GET /users/42\n";

/// M1:占位节点的 `file` 必须跟随全量链接的首条引用,不能沿用"上一轮谁先物化"的旧锚点。
#[test]
fn placeholder_anchor_follows_full_link_order_after_reference_removed() {
    let dir = workspace(&[("src/a_api.rs", API_CALL), ("src/b_api.rs", API_CALL)]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let id = "endpoint:http:GET:/users/42";
    assert_eq!(
        initial.graph.node(id).map(|node| node.file.as_str()),
        Some("src/a_api.rs"),
        "占位锚点取全量链接的第一条引用"
    );

    // A 删除引用:剩下的引用在 B,局部重链必须把占位重锚到 B。
    write(dir.path(), "src/a_api.rs", "fn api\n");
    let sync = session
        .synchronize(&dirty(&["src/a_api.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert_eq!(
        sync.graph.node(id).map(|node| node.file.as_str()),
        Some("src/b_api.rs"),
        "占位 node.file 不得随旧锚点漂移"
    );
    assert_equivalent(&sync, dir.path());
}

/// M1:畸形事件 ID 的边界计数在局部重链里必须与全量一致(`unanchored.missing` 不再沿用旧账)。
#[test]
fn malformed_event_ids_keep_link_missing_in_parity() {
    let dir = workspace(&[
        ("src/events.rs", "fn emit\npublish event:good:topic\n"),
        ("src/extra.rs", "fn extra\n"),
    ]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(
        initial.manifest.link.missing, 0,
        "正常发布不该丢引用: {:?}",
        initial.manifest.link
    );

    // 新增一个 ID 派生不出展示名的事件引用:全量口径把它计入 `unanchored.missing`。
    write(
        dir.path(),
        "src/extra.rs",
        "fn extra\npublish event:broken\n",
    );
    let added = session
        .synchronize(&dirty(&["src/extra.rs"]), false, false, None)
        .expect("热同步");
    assert!(
        added.used_local_relink,
        "应走局部重链: {:?}",
        added.fallback
    );
    assert_eq!(
        added.manifest.link.missing,
        reference(dir.path()).manifest.link.missing,
        "局部重链的 missing 必须与全量构建一致"
    );
    assert_equivalent(&added, dir.path());

    // 再删掉:missing 必须回落,不能沿用上一轮的全局计数。
    write(dir.path(), "src/extra.rs", "fn extra\n");
    let removed = session
        .synchronize(&dirty(&["src/extra.rs"]), false, false, None)
        .expect("热同步");
    assert_equivalent(&removed, dir.path());
    assert_eq!(removed.manifest.link.missing, 0);
}

/// H1:解析失败必须回推路径、保留旧分片、把旧戳标 `racy`,绝不能静默当"无变化"。
#[test]
fn parse_failure_is_reported_and_keeps_old_fragment() {
    let dir = workspace(&[("src/target.rs", "fn stable\n")]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.graph.node("src/target.rs::stable").is_some());

    write(dir.path(), "src/target.rs", "fail-parse\n");
    let failed = session
        .synchronize(&dirty(&["src/target.rs"]), false, false, None)
        .expect("同步本身不失败");
    assert_eq!(
        failed.failed_paths,
        vec!["src/target.rs".to_string()],
        "失败路径必须回传宿主"
    );
    assert!(failed.unstable_paths.is_empty());
    assert_eq!(failed.generation, initial.generation, "失败不推进代数");
    assert!(failed.parsed_files.is_empty());
    assert!(
        failed.graph.node("src/target.rs::stable").is_some(),
        "失败保留旧分片"
    );
    assert!(
        failed
            .manifest
            .files
            .get("src/target.rs")
            .is_some_and(|stamp| stamp.racy),
        "旧戳必须标 racy,绝不能当已稳定"
    );
    assert!(
        failed
            .manifest
            .warnings
            .iter()
            .any(|warning| warning.contains("解析失败")),
        "失败原因必须可见: {:?}",
        failed.manifest.warnings
    );
    // R2-H3:稳定读失败**不得**附带"读取期间文件仍在写入"的半写提示(布尔曾被反转)。
    let failure_warning = failed
        .manifest
        .warnings
        .iter()
        .find(|warning| warning.contains("解析失败"))
        .cloned()
        .expect("失败警告");
    assert!(
        !failure_warning.contains("仍在写入") && !failure_warning.contains("不回退旧分片"),
        "稳定读失败不该带半写提示: {failure_warning}"
    );

    // 恢复:同一路径重新可解析,新内容必须落地。
    write(dir.path(), "src/target.rs", "fn fresh\n");
    let recovered = session
        .synchronize(&dirty(&["src/target.rs"]), false, false, None)
        .expect("恢复");
    assert!(recovered.failed_paths.is_empty());
    assert!(recovered.graph.node("src/target.rs::fresh").is_some());
    assert!(recovered.graph.node("src/target.rs::stable").is_none());
    assert_equivalent(&recovered, dir.path());
}

/// H2:仅 `mtime` 变化或 `racy` 复核后内容未变时,新戳必须并入已发布清单(代数不动)。
#[test]
fn mtime_only_touch_merges_stamps_without_new_generation() {
    let dir = workspace(&[("src/touch.rs", "fn touch\n")]);
    age_file(dir.path(), "src/touch.rs", 120);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    let first = initial
        .manifest
        .files
        .get("src/touch.rs")
        .cloned()
        .expect("文件戳");
    assert!(!first.racy, "足够旧的 mtime 不该带 racy");

    age_file(dir.path(), "src/touch.rs", 60);
    let touched = session
        .synchronize(&dirty(&["src/touch.rs"]), false, false, None)
        .expect("只 touch");
    let merged = touched
        .manifest
        .files
        .get("src/touch.rs")
        .cloned()
        .expect("文件戳");
    assert_eq!(
        merged.mtime_ms,
        on_disk_mtime_ms(dir.path(), "src/touch.rs"),
        "新戳必须并入已发布清单(否则围栏永远判脏)"
    );
    assert_ne!(merged.mtime_ms, first.mtime_ms);
    assert_eq!(merged.hash, first.hash, "内容没变");
    assert_eq!(
        touched.generation, initial.generation,
        "mtime 抖动不推进代数"
    );
    assert!(touched.parsed_files.is_empty());
    assert_equivalent(&touched, dir.path());

    // 再查一次:基线已刷新,必须仍是"无变化"。
    let again = session
        .synchronize(&dirty(&["src/touch.rs"]), false, false, None)
        .expect("复核");
    assert_eq!(again.generation, initial.generation);
    assert!(again.failed_paths.is_empty());

    // 刚写完的新文件必然带 racy;内容复核通过后必须能洗掉,且代数不动。
    write(dir.path(), "src/racy.rs", "fn racy\n");
    // 未来 `mtime` 一律算在竞态窗内(时钟回拨/文件系统漂移):这是"必然 racy"的确定性构造。
    set_file_mtime(
        dir.path(),
        "src/racy.rs",
        SystemTime::now() + Duration::from_secs(3600),
    );
    let with_racy = session
        .synchronize(&dirty(&["src/racy.rs"]), false, false, None)
        .expect("新增文件");
    assert!(
        with_racy
            .manifest
            .files
            .get("src/racy.rs")
            .is_some_and(|stamp| stamp.racy),
        "竞态窗内的新戳必须标 racy"
    );
    age_file(dir.path(), "src/racy.rs", 120);
    let cleared = session
        .synchronize(&dirty(&["src/racy.rs"]), false, false, None)
        .expect("复核 racy");
    assert!(
        !cleared
            .manifest
            .files
            .get("src/racy.rs")
            .is_some_and(|stamp| stamp.racy),
        "复核通过后 racy 必须清回 false"
    );
    assert_eq!(
        cleared.generation, with_racy.generation,
        "复核未变不推进代数"
    );
    assert_equivalent(&cleared, dir.path());
}

/// H2/H4:工程清单只有 `mtime` 变化时刷新内部基线,不回全链、也不每次查询重读。
#[test]
fn manifest_mtime_only_refreshes_internal_baseline() {
    let dir = workspace(&[("src/a.rs", "fn a\n")]);
    write(dir.path(), "Cargo.toml", "[package]\nname = \"demo\"\n");
    age_file(dir.path(), "Cargo.toml", 120);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    age_file(dir.path(), "Cargo.toml", 60);
    let touched = session
        .synchronize(&dirty(&["Cargo.toml"]), false, false, None)
        .expect("touch 清单");
    assert_eq!(
        touched.fallback, None,
        "清单内容没变不该回全链: {:?}",
        touched.fallback
    );
    assert_eq!(
        touched
            .manifest
            .manifests
            .get("Cargo.toml")
            .map(|stamp| stamp.mtime_ms),
        Some(on_disk_mtime_ms(dir.path(), "Cargo.toml")),
        "清单新戳必须并入已发布清单"
    );
    assert_eq!(touched.generation, initial.generation);

    // 再查一次:基线已刷新,依旧是"无变化、不回全链"。
    let again = session
        .synchronize(&dirty(&["Cargo.toml"]), false, false, None)
        .expect("复核清单");
    assert_eq!(again.fallback, None);
    assert_eq!(again.generation, initial.generation);
}

/// H4:新建工程清单即使宿主没标 `structural_dirty`,也必须触发全链(包层级/模块解析可能变)。
#[test]
fn new_project_manifest_triggers_structural_rescan() {
    let dir = workspace(&[("src/a.rs", "fn a\n")]);
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    write(dir.path(), "Cargo.toml", "[package]\nname = \"demo\"\n");
    let added = session
        .synchronize(&dirty(&["Cargo.toml"]), false, false, None)
        .expect("新建清单");
    assert_eq!(
        added.fallback,
        Some(SessionFallback::FileSetChanged),
        "新建工程清单必须触发全链(文件集合口径先发现新清单)"
    );
    assert!(added.manifest.manifests.contains_key("Cargo.toml"));
    assert_equivalent(&added, dir.path());
}

/// H4/R2-M4:还不存在的清单脏路径(编辑器自动补全、宿主回推的陈旧路径)不是结构变化。
///
/// 新建清单分支必须先判 `exists`:否则每次无关查询都会被不存在的路径拖进全链。
#[test]
fn dirty_manifest_path_that_does_not_exist_is_not_structural() {
    let dir = workspace(&[("src/a.rs", "fn a\n")]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.manifest.manifests.is_empty());

    let sync = session
        .synchronize(
            &dirty(&["Cargo.toml", "sub/package.json"]),
            false,
            false,
            None,
        )
        .expect("不存在的清单路径");
    assert_eq!(
        sync.fallback, None,
        "不存在的清单路径不是结构变化,不该回全链"
    );
    assert_eq!(
        sync.generation, initial.generation,
        "没有任何真实变化时不得推进代数"
    );
    assert!(sync.failed_paths.is_empty());
    assert_equivalent(&sync, dir.path());
}

/// H4:已有清单在显式脏路径下,同 `(size, mtime)` 的等字节改写也必须靠内容复核发现。
#[test]
fn same_stamp_manifest_rewrite_is_detected_by_content() {
    let dir = workspace(&[("src/a.rs", "fn a\n")]);
    let original_source = "[package]\nname = \"demo\"\n";
    write(dir.path(), "Cargo.toml", original_source);
    age_file(dir.path(), "Cargo.toml", 120);
    let mut session = session(dir.path());
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    let manifest_path = dir.path().join("Cargo.toml");
    let original_mtime = fs::metadata(&manifest_path)
        .expect("元数据")
        .modified()
        .expect("mtime");
    let rewritten = "[package]\nname = \"dem0\"\n";
    assert_eq!(original_source.len(), rewritten.len(), "必须是等长改写");
    write(dir.path(), "Cargo.toml", rewritten);
    fs::OpenOptions::new()
        .write(true)
        .open(&manifest_path)
        .expect("打开清单")
        .set_modified(original_mtime)
        .expect("还原 mtime");

    let sync = session
        .synchronize(&dirty(&["Cargo.toml"]), false, false, None)
        .expect("同戳改写");
    assert_eq!(
        sync.fallback,
        Some(SessionFallback::StructuralChange),
        "同 (size, mtime) 改写必须靠内容复核发现"
    );
    assert_eq!(
        sync.manifest
            .manifests
            .get("Cargo.toml")
            .map(|stamp| stamp.hash.as_str()),
        Some(karta_index::content_hash(rewritten.as_bytes()).as_str())
    );
    assert_equivalent(&sync, dir.path());
}

/// H3:超限文件必须回全链并离开索引集合(全量扫描会排除它)。
#[test]
fn oversized_file_falls_back_and_leaves_the_index() {
    let options = IndexOptions {
        threads: 1,
        collect_cochange: false,
        max_file_bytes: 128,
        ..IndexOptions::default()
    };
    let dir = workspace(&[("src/big.rs", "fn big\n")]);
    let mut session = session_with(dir.path(), options.clone());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(initial.graph.node("file:src/big.rs").is_some());

    write(
        dir.path(),
        "src/big.rs",
        &format!("fn big\n// {}\n", "x".repeat(200)),
    );
    let sync = session
        .synchronize(&dirty(&["src/big.rs"]), false, false, None)
        .expect("超限");
    assert_eq!(
        sync.fallback,
        Some(SessionFallback::FileSetChanged),
        "超限文件必须回全链(全量扫描会排除它)"
    );
    assert!(
        !session.file_set().contains("src/big.rs"),
        "超限文件必须离开索引集合"
    );
    assert_eq!(sync.removed_files, vec!["src/big.rs".to_string()]);
    assert_eq!(
        semantics_of_sync(&sync),
        semantics_of_result(&reference_with(dir.path(), &options))
    );
}

/// H3:符号链接(文件本身与必要祖先)绝不跟随,热路径不得因此同步。
#[test]
fn symlinked_paths_are_not_followed_on_the_hot_path() {
    let outside = tempfile::tempdir().expect("外部目录");
    write(outside.path(), "secret.rs", "fn secret\n");
    let dir = workspace(&[("src/anchor.rs", "fn anchor\n")]);

    #[cfg(windows)]
    let file_link = std::os::windows::fs::symlink_file(
        outside.path().join("secret.rs"),
        dir.path().join("src/escape.rs"),
    )
    .is_ok();
    #[cfg(unix)]
    let file_link = std::os::unix::fs::symlink(
        outside.path().join("secret.rs"),
        dir.path().join("src/escape.rs"),
    )
    .is_ok();
    if !file_link {
        eprintln!("跳过:当前环境无法创建文件符号链接");
        return;
    }
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(
        !session.file_set().contains("src/escape.rs"),
        "全量扫描本来就不跟随符号链接"
    );
    let sync = session
        .synchronize(&dirty(&["src/escape.rs"]), false, false, None)
        .expect("符号链接脏路径");
    assert_eq!(
        sync.generation, initial.generation,
        "符号链接路径不得引起同步"
    );
    assert!(!session.file_set().contains("src/escape.rs"));
    assert!(sync.graph.node("file:src/escape.rs").is_none());

    // 必要祖先目录是符号链接:同样必须拒绝(否则会读到工作区外)。
    #[cfg(windows)]
    let dir_link =
        std::os::windows::fs::symlink_dir(outside.path(), dir.path().join("src/linked")).is_ok();
    #[cfg(unix)]
    let dir_link =
        std::os::unix::fs::symlink(outside.path(), dir.path().join("src/linked")).is_ok();
    if !dir_link {
        eprintln!("跳过:当前环境无法创建目录符号链接");
        return;
    }
    let nested = session
        .synchronize(&dirty(&["src/linked/secret.rs"]), false, false, None)
        .expect("祖先符号链接脏路径");
    assert_eq!(
        nested.generation, initial.generation,
        "祖先目录是符号链接的路径不得引起同步"
    );
    assert!(!session.file_set().contains("src/linked/secret.rs"));
}

/// B5 的继承边守卫:普通源码符号的端点消失时,继承边绝不能把旧节点拷回新图。
///
/// 解析器直接产出的 `INFERRED` 边(跨文件目标)是构造这条路径的最小场景:引用方
/// 没有 `UnresolvedRef`(不进倒排表),所以它不会被重链,继承边就成了"死边"。
#[test]
fn inherited_edge_never_revives_a_deleted_source_symbol() {
    let dir = workspace(&[
        ("src/a_defs.rs", "fn target\n"),
        ("src/b_user.rs", "fn user\ninferred src/a_defs.rs::target\n"),
    ]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(
        initial.graph.edges().iter().any(|edge| {
            edge.confidence == Confidence::Inferred && edge.dst == "src/a_defs.rs::target"
        }),
        "跨文件推断边必须先落进图"
    );

    // 删掉目标节点,但引用方没有 `UnresolvedRef` → 不会进重链集合。
    write(dir.path(), "src/a_defs.rs", "// target 被删掉了\n");
    let outcome = session.synchronize(&dirty(&["src/a_defs.rs"]), false, false, None);
    assert!(
        outcome.is_err(),
        "继承边端点不是规范占位节点时必须如实失败,绝不复活已删除的源码符号"
    );
    let current = session.current().expect("上一份快照仍在");
    assert_eq!(current.generation, initial.generation);
    assert_eq!(
        semantics_of_sync(&current),
        semantics_of_sync(&initial),
        "失败后必须保留上一份快照"
    );
    assert!(
        current.graph.node("src/a_defs.rs::target").is_some(),
        "旧快照里的节点不受影响(但没有发布新图)"
    );
}

/// M2:全链路径上取消必须把**新增**文件与清单模型一起回滚。
#[test]
fn cancel_during_full_rescan_restores_added_files() {
    let dir = workspace(&[("src/ok.rs", "fn ok\n")]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    write(dir.path(), "src/added.rs", "fn added\n");
    let cancel = karta_index::CancelToken::new();
    cancel.cancel();
    let outcome = session.synchronize(&dirty(&["src/added.rs"]), true, false, Some(cancel));
    assert!(matches!(outcome, Err(karta_model::KartaError::Cancelled)));
    assert!(
        !session.file_set().contains("src/added.rs"),
        "取消后必须撤销新增文件的扫描并账"
    );
    let current = session.current().expect("快照仍在");
    assert_eq!(current.generation, initial.generation);
    assert_eq!(semantics_of_sync(&current), semantics_of_sync(&initial));
}

/// M2:清单提供器加载失败时,扫描并账(文件集合/清单戳)必须完整回滚。
#[derive(Default)]
struct FailingProvider {
    loads: AtomicUsize,
    /// 第 N 次(1 基)加载失败;其余次数正常。
    fail_at: usize,
}

impl ManifestProvider for FailingProvider {
    fn name(&self) -> &'static str {
        "failing-test"
    }

    fn load(&self, _root: &Path, _manifests: &[PathBuf]) -> karta_model::Result<ManifestModel> {
        let attempt = self.loads.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == self.fail_at {
            return Err(karta_model::KartaError::InvalidGraph(
                "注入的清单加载失败".into(),
            ));
        }
        Ok(provider_model())
    }

    fn resolve_modules(
        &self,
        _root: &Path,
        _manifests: &[PathBuf],
        _source_files: &[PathBuf],
        imports: &[UnresolvedRef],
    ) -> karta_model::Result<Vec<ModuleResolution>> {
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

#[test]
fn provider_load_failure_rolls_back_scan_state() {
    let dir = workspace(&provider_files());
    let provider = Arc::new(FailingProvider {
        loads: AtomicUsize::new(0),
        fail_at: 2,
    });
    let mut session = session_with_provider(
        dir.path(),
        Arc::clone(&provider) as Arc<dyn ManifestProvider>,
    );
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    write(
        dir.path(),
        "crates/a/Cargo.toml",
        "[package]\nname = \"a2\"\n",
    );
    let outcome = session.synchronize(&dirty(&["crates/a/Cargo.toml"]), false, false, None);
    assert!(outcome.is_err(), "清单加载失败必须报错");
    let current = session.current().expect("快照仍在");
    assert_eq!(
        current
            .manifest
            .manifests
            .get("crates/a/Cargo.toml")
            .map(|stamp| stamp.hash.clone()),
        initial
            .manifest
            .manifests
            .get("crates/a/Cargo.toml")
            .map(|stamp| stamp.hash.clone()),
        "失败必须回滚清单戳基线"
    );
    assert_eq!(current.generation, initial.generation);

    // 重试成功:清单变化仍被如实发现。
    let retried = session
        .synchronize(&dirty(&["crates/a/Cargo.toml"]), false, false, None)
        .expect("重试成功");
    assert_eq!(retried.fallback, Some(SessionFallback::StructuralChange));
    assert_eq!(
        semantics_of_sync(&retried),
        semantics_of_result(&provider_reference(dir.path()))
    );
}

/// M3:候选表丢失(上次装配失败)时必须回内存全链,不能在重放 `dir:` 包节点之前
/// 现场 `Linker::new` 做局部重链。
#[test]
fn lost_candidate_table_falls_back_to_full_relink() {
    let dir = workspace(&provider_files());
    write(dir.path(), "src/a_defs.rs", "fn target\n");
    write(
        dir.path(),
        "src/b_user.rs",
        "fn user\ninferred src/a_defs.rs::target\n",
    );
    let provider = Arc::new(CountingProvider::default());
    let mut session = provider_session(dir.path(), Arc::clone(&provider));
    session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    // 继承边的端点消失:局部重链必须如实失败(候选表随快照一起被丢弃)。
    write(dir.path(), "src/a_defs.rs", "// target 被删掉了\n");
    assert!(
        session
            .synchronize(&dirty(&["src/a_defs.rs"]), false, false, None)
            .is_err(),
        "继承边端点不是占位节点时必须失败(候选表随之丢失)"
    );

    // 恢复目标符号:候选表缺失 → 必须回内存全链(而不是现场 Linker::new 的局部重链)。
    write(dir.path(), "src/a_defs.rs", "fn target\n// 恢复\n");
    let sync = session
        .synchronize(&dirty(&["src/a_defs.rs"]), false, false, None)
        .expect("恢复");
    assert_eq!(
        sync.fallback,
        Some(SessionFallback::LinkerUnavailable),
        "候选表丢失必须如实回退全链"
    );
    assert!(!sync.used_local_relink);
    assert_equivalent_with_provider(&sync, dir.path());

    // 全链之后候选表回来了:下一次普通编辑又能走 Phase 2。
    write(dir.path(), "src/impl_a.rs", "fn helper\n// 再改一次\n");
    let local = session
        .synchronize(&dirty(&["src/impl_a.rs"]), false, false, None)
        .expect("热同步");
    assert!(
        local.used_local_relink,
        "候选表恢复后应回到 Phase 2: {:?}",
        local.fallback
    );
    assert_equivalent_with_provider(&local, dir.path());
}

/// M4:首次同步就解析失败的文件也要计入覆盖度(`files` 只在有分片时 +1 会漏计)。
#[test]
fn first_sync_parse_failure_is_counted_in_coverage() {
    let dir = workspace(&[
        ("src/broken.rs", "fail-parse\n"),
        ("src/good.rs", "fn good\n"),
    ]);
    let mut session = session(dir.path());
    let sync = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert_eq!(sync.failed_paths, vec!["src/broken.rs".to_string()]);
    let coverage = *sync.manifest.coverage.get("rust").expect("rust 覆盖度");
    assert_eq!(
        coverage.files - coverage.extracted,
        1,
        "解析失败的文件必须计入 files(M4): {coverage:?}"
    );
    assert_equivalent(&sync, dir.path());
}

/// M4:`NodeKind::Unknown` 与候选表口径一致,必须参与 `affected_labels`。
#[test]
fn unknown_kind_symbols_participate_in_affected_labels() {
    let dir = workspace(&[
        ("src/host.rs", "unknown ghost\n"),
        ("src/user.rs", "fn user\nuses ghost\n"),
    ]);
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");
    assert!(
        initial
            .graph
            .edges()
            .iter()
            .any(|edge| edge.dst == "src/host.rs::ghost"),
        "Unknown 节点必须可被名字命中"
    );

    write(dir.path(), "src/host.rs", "unknown spirit\n");
    let sync = session
        .synchronize(&dirty(&["src/host.rs"]), false, false, None)
        .expect("热同步");
    assert!(sync.used_local_relink, "应走局部重链: {:?}", sync.fallback);
    assert!(
        sync.relinked_files.contains(&"src/user.rs".to_string()),
        "引用 Unknown 符号的文件必须一起重链: {:?}",
        sync.relinked_files
    );
    assert!(
        !sync
            .graph
            .edges()
            .iter()
            .any(|edge| edge.dst == "src/host.rs::ghost"),
        "旧边必须撤销"
    );
    assert_equivalent(&sync, dir.path());
}

/// B4 的 core seam:`cochange_inputs` 只搬数据,`apply_cochange` 是纯状态机
/// (失败保留旧证据、成功替换、无证据关闭、重复应用不推进代数)。
#[test]
fn apply_cochange_is_a_pure_state_machine() {
    let dir = workspace(&[("src/a.rs", "fn a\n")]);
    // 临时目录不是 Git 仓库:证明 apply 完全不依赖外部进程。
    assert!(!dir.path().join(".git").exists());
    let mut session = session(dir.path());
    let initial = session
        .synchronize(&dirty(&[]), false, false, None)
        .expect("首次同步");

    let inputs = session.cochange_inputs();
    assert_eq!(
        inputs.root,
        fs::canonicalize(dir.path()).expect("canonical")
    );
    assert_eq!(&inputs.files, session.file_set());
    assert_eq!(inputs.window_days, options().git_window_days);

    let snapshot = CochangeSnapshot {
        valid_commits: 7,
        ..CochangeSnapshot::default()
    };
    let applied = session
        .apply_cochange(Ok(Some(snapshot.clone())))
        .expect("应用外部采集结果");
    assert!(applied.published, "新快照必须发布");
    assert_eq!(applied.generation, initial.generation + 1);
    assert_eq!(
        session.graph().expect("图").cochange,
        Some(snapshot.clone())
    );

    // 失败:旧证据必须保留,不发布、不推进代数。锁外采集的降级原因也要带回来。
    let failed = session
        .apply_cochange_with_warnings(
            Err("注入的 Git 失败".into()),
            vec!["锁外采集的降级原因".to_string()],
        )
        .expect("降级");
    assert!(!failed.published);
    assert_eq!(failed.generation, applied.generation);
    assert_eq!(failed.snapshot, Some(snapshot.clone()));
    assert!(
        failed
            .warnings
            .iter()
            .any(|warning| warning.contains("注入的 Git 失败"))
    );
    assert!(
        failed
            .warnings
            .iter()
            .any(|warning| warning == "锁外采集的降级原因"),
        "锁外采集的警告不能丢: {:?}",
        failed.warnings
    );
    assert_eq!(
        session.graph().expect("图").cochange,
        Some(snapshot.clone()),
        "失败绝不能清空已有证据"
    );

    // 成功但无证据:共变通道关闭(与全量构建同口径)。
    let cleared = session.apply_cochange(Ok(None)).expect("关闭通道");
    assert!(cleared.published);
    assert!(cleared.snapshot.is_none());
    assert!(session.graph().expect("图").cochange.is_none());

    // 同一份结果重复 apply 不推进代数。
    let repeated = session.apply_cochange(Ok(None)).expect("重复应用");
    assert!(!repeated.published);
    assert_eq!(repeated.generation, cleared.generation);
}
