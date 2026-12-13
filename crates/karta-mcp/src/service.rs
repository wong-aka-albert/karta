//! 图服务:加载图文件、维护可热重载的内存图与状态。
//!
//! 本文件包含:
//! - [`GraphService`] —一个 server 进程服务一份图(按 `--graph` 绑定);
//! - [`GraphService::refresh_stale_if_older_than`] —按最小间隔节流的轻量脏检
//!   (纯内存图不检查),让"没用 `--watch`"的场景也能在工具结果里反映外部编辑;
//! - [`ServiceStatus`] —给 MCP `status`/`refresh` 工具的状态快照。
//!
//! v0.1 是单图服务:多 workspace 路由(`root` 参数分桶)在 P2 接入;
//! 现在工具收到 `root` 会校验是否与当前图一致,避免悄悄查错仓库。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use karta_core::{
    AnalysisMode, BusinessFlowView, CfgExtractorRegistry, FlowOptions, Graph, GraphFile,
    IcfgBuildOptions, IndexManifest, IndexOptions, IndexStatus, KartaError, LazyCfgCache, Result,
    StaleReport, UnresolvedRef, build_business_icfg, business_flow_view,
    business_flow_view_from_icfg, detect_stale,
};
use serde::Serialize;

use crate::source::WorkspaceSourceReader;

/// 一个 server 进程的图服务。
pub struct GraphService {
    root: RwLock<String>,
    graph_path: Option<PathBuf>,
    graph: RwLock<Option<Arc<Graph>>>,
    manifest: RwLock<Option<IndexManifest>>,
    /// 图文件存在但加载失败的原因;`None` = 没失败。
    failure: RwLock<Option<String>>,
    /// 上次检查时源码相对索引变了多少;`None` = 没检查/不知道。
    stale: RwLock<Option<StaleReport>>,
    /// 未解析引用清单(供工具汇报局部盲区)。
    unresolved: RwLock<Vec<UnresolvedRef>>,
    /// 上次轻量脏检时间;`None` = 还没查过(纯内存图)。
    last_stale_check: RwLock<Option<std::time::Instant>>,
    /// 可选的 CFG 降级器注册表;宿主不注入时业务流只走纯摘要降级。
    cfg_extractors: Option<Arc<CfgExtractorRegistry>>,
    /// 按 `(file_hash, fn_id)` 复用的有界 CFG 片段缓存。
    cfg_cache: LazyCfgCache,
}

/// 服务状态(扁平化索引状态,外加图文件路径)。
#[derive(Debug, Clone, Serialize)]
pub struct ServiceStatus {
    /// 索引状态。
    #[serde(flatten)]
    pub index: IndexStatus,
    /// 图文件路径(展示用);`None` = 纯内存图。
    pub graph_path: Option<String>,
}

impl GraphService {
    /// 打开图文件;文件缺失也成功返回(状态为 `missing`),让 server 能先起来
    /// 并在工具调用时给出明确错误。
    ///
    /// 图文件损坏(JSON 坏、悬空边、schema 不兼容)同样不阻断启动:状态变
    /// `failed`,原因进 `warnings`,查询返回明确错误。宿主不该因为索引坏了就失去
    /// 整个工具面——它应该能读到这个错误然后退回 grep/read。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let manifest = IndexManifest::load(&path.with_file_name("manifest.json")).ok();
        let root = manifest
            .as_ref()
            .map(|manifest| manifest.root.clone())
            .filter(|root| !root.is_empty())
            .or_else(|| path.parent().map(karta_core::store::display_path))
            .unwrap_or_default();

        match GraphFile::load(&path) {
            Ok(file) => match file.to_graph() {
                Ok(graph) => {
                    let service = Self {
                        root: RwLock::new(if file.root.is_empty() {
                            root
                        } else {
                            file.root
                        }),
                        graph_path: Some(path),
                        graph: RwLock::new(Some(Arc::new(graph))),
                        manifest: RwLock::new(manifest),
                        failure: RwLock::new(None),
                        stale: RwLock::new(None),
                        unresolved: RwLock::new(file.dropped),
                        last_stale_check: RwLock::new(Some(std::time::Instant::now())),
                        cfg_extractors: None,
                        cfg_cache: LazyCfgCache::default(),
                    };
                    service.refresh_stale();
                    Ok(service)
                }
                Err(error) => Ok(Self::degraded(path, root, manifest, None, error)),
            },
            Err(KartaError::NotFound(_)) => Ok(Self {
                root: RwLock::new(root),
                graph_path: Some(path),
                graph: RwLock::new(None),
                manifest: RwLock::new(manifest),
                failure: RwLock::new(None),
                stale: RwLock::new(None),
                unresolved: RwLock::new(Vec::new()),
                last_stale_check: RwLock::new(Some(std::time::Instant::now())),
                cfg_extractors: None,
                cfg_cache: LazyCfgCache::default(),
            }),
            Err(error) => Ok(Self::degraded(path, root, manifest, None, error)),
        }
    }

    /// 起一个"没有图但能报错"的服务。
    fn degraded(
        path: PathBuf,
        root: String,
        manifest: Option<IndexManifest>,
        graph: Option<Arc<Graph>>,
        error: KartaError,
    ) -> Self {
        Self {
            root: RwLock::new(root),
            graph_path: Some(path),
            graph: RwLock::new(graph),
            manifest: RwLock::new(manifest),
            failure: RwLock::new(Some(error.to_string())),
            stale: RwLock::new(None),
            unresolved: RwLock::new(Vec::new()),
            last_stale_check: RwLock::new(Some(std::time::Instant::now())),
            cfg_extractors: None,
            cfg_cache: LazyCfgCache::default(),
        }
    }

    /// 重新检查"源码是否比索引新";扫描口径与索引一致(gitignore、语言过滤)。
    ///
    /// 只比 size+mtime,不读内容,所以可以放心在 open/reload 时跑。
    pub fn refresh_stale(&self) {
        let root = self.root();
        let manifest = self
            .manifest
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        let report = match manifest {
            Some(manifest) if !root.is_empty() => detect_stale(
                std::path::Path::new(&root),
                &IndexOptions::default(),
                &manifest,
            )
            .ok(),
            _ => None,
        };
        if let Ok(mut guard) = self.stale.write() {
            *guard = report;
        }
    }

    /// 按最小间隔节流刷新 stale 状态:纯内存图不检查;距上次检查不足 `min_interval` 直接返回。
    ///
    /// 这条路径只比 size+mtime,不读内容,所以可以在每次工具调用前跑;`--watch` 之外的
    /// 场景也能让 `freshness` 信封反映外部编辑。
    pub fn refresh_stale_if_older_than(&self, min_interval: std::time::Duration) {
        if self.graph_path.is_none() {
            return;
        }
        let due = self
            .last_stale_check
            .read()
            .map(|guard| guard.is_none_or(|last| last.elapsed() >= min_interval))
            .unwrap_or(true);
        if !due {
            return;
        }
        self.refresh_stale();
        if let Ok(mut guard) = self.last_stale_check.write() {
            *guard = Some(std::time::Instant::now());
        }
    }

    /// 从内存图构造(测试/嵌入式使用)。
    pub fn from_graph(graph: Graph, root: impl Into<String>) -> Self {
        Self {
            root: RwLock::new(root.into()),
            graph_path: None,
            graph: RwLock::new(Some(Arc::new(graph))),
            manifest: RwLock::new(None),
            failure: RwLock::new(None),
            stale: RwLock::new(None),
            unresolved: RwLock::new(Vec::new()),
            last_stale_check: RwLock::new(None),
            cfg_extractors: None,
            cfg_cache: LazyCfgCache::default(),
        }
    }

    /// 当前图;未加载时给出可操作错误。
    ///
    /// 加载失败(索引损坏)时报的是**损坏原因**,不是"图不存在"——让 agent 知道该
    /// 重建索引而不是去检查路径。
    pub fn graph(&self) -> Result<Arc<Graph>> {
        if let Some(graph) = self.read_graph() {
            return Ok(graph);
        }
        match self
            .failure
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
        {
            Some(message) => Err(KartaError::InvalidGraph(message)),
            None => Err(KartaError::NotFound(
                "图未加载;先运行 `karta index <path>` 或 `karta import`".into(),
            )),
        }
    }

    /// 当前根(展示路径);空串 = 图未加载。
    pub fn root(&self) -> String {
        self.root
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    /// 图文件路径(展示用)。
    pub fn graph_path(&self) -> Option<String> {
        self.graph_path
            .as_ref()
            .map(|path| karta_core::store::display_path(path))
    }

    /// 注入全语言 CFG 降级器;注入后业务流在源码可读时返回 `full_icfg`。
    pub fn with_cfg_extractors(mut self, registry: Arc<CfgExtractorRegistry>) -> Self {
        self.cfg_extractors = Some(registry);
        self
    }

    /// 是否已注入非空 CFG 降级器(决定业务流能否升到 `full_icfg`)。
    pub fn has_cfg_extractors(&self) -> bool {
        self.cfg_extractors
            .as_deref()
            .is_some_and(|registry| !registry.is_empty())
    }

    /// 业务流视图:有降级器时按需构建完整 ICFG,否则退化为图内摘要投影。
    ///
    /// `entry` 是已解析的节点 ID(HTTP/RPC/MCP 端点、事件通道或函数/方法);
    /// `expanded` 里列出的纯工具函数会被强制展开而不是折叠。源码读取走
    /// [`WorkspaceSourceReader`],工作区外路径与超限文件都被拒绝。
    pub fn business_flow(
        &self,
        entry: Option<&str>,
        options: &FlowOptions,
        expanded: &BTreeSet<String>,
    ) -> Result<BusinessFlowView> {
        let graph = self.graph()?;
        let Some(entry) = entry else {
            return Ok(business_flow_view(&graph, None, options));
        };
        let reader = WorkspaceSourceReader::with_defaults(self.root());
        let Some(registry) = self
            .cfg_extractors
            .as_deref()
            .filter(|registry| !registry.is_empty())
        else {
            let mut view = business_flow_view(&graph, Some(&entry.to_string()), options);
            view.source_stale_warning = self.flow_stale_warning(&reader, &view);
            return Ok(view);
        };
        let icfg = build_business_icfg(
            &graph,
            entry,
            &IcfgBuildOptions {
                flow: options.clone(),
                expanded_fn_ids: expanded.clone(),
            },
            registry,
            &reader,
            &self.cfg_cache,
        );
        let mut view = business_flow_view_from_icfg(
            &graph,
            &entry.to_string(),
            options,
            icfg,
            AnalysisMode::FullIcfg,
        );
        view.source_stale_warning = self.flow_stale_warning(&reader, &view);
        Ok(view)
    }

    /// 按清单内容戳判断业务流涉及的源文件是否在索引后被改动。
    ///
    /// 只有「索引里登记过、且内容戳与磁盘不同(或文件已不可读)」才提示,
    /// 没有清单(纯内存图)时静默——否则会把"还没索引"误报成过期。
    fn flow_stale_warning(
        &self,
        reader: &WorkspaceSourceReader,
        view: &BusinessFlowView,
    ) -> Option<String> {
        let manifest = self
            .manifest
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())?;
        if manifest.files.is_empty() {
            return None;
        }
        let mut files: BTreeSet<&str> = BTreeSet::new();
        for node in &view.icfg_nodes {
            if !node.file.is_empty() {
                files.insert(node.file.as_str());
            }
        }
        let mut changed: Vec<&str> = Vec::new();
        for file in files {
            let Some(stamp) = manifest.files.get(file) else {
                continue;
            };
            if stamp.hash.is_empty() {
                continue;
            }
            match reader.digest(file) {
                Some(hash) if hash == stamp.hash => {}
                // 内容戳不同、文件已删除或超限:都按过期提示,不假装最新。
                _ => changed.push(file),
            }
        }
        if changed.is_empty() {
            return None;
        }
        let sample: Vec<&str> = changed.iter().take(3).copied().collect();
        let more = changed.len().saturating_sub(sample.len());
        Some(format!(
            "源文件在索引后已改动: {}{};当前业务流可能与磁盘不一致,请重新运行 `karta index`",
            sample.join(", "),
            if more > 0 {
                format!(" 等 {} 个文件", changed.len())
            } else {
                String::new()
            }
        ))
    }

    /// 当前状态。
    pub fn status(&self) -> ServiceStatus {
        let graph = self.read_graph();
        let manifest = self
            .manifest
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        let failure = self
            .failure
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        let mut index = match graph {
            Some(graph) => IndexStatus::from_parts(&graph, manifest.as_ref()),
            None => match failure {
                Some(message) => IndexStatus::failed(self.root(), message),
                None => IndexStatus::missing(self.root()),
            },
        };
        if index.root.is_empty() {
            index.root = self.root();
        }
        index.stale = self
            .stale
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        ServiceStatus {
            index,
            graph_path: self.graph_path(),
        }
    }

    /// 从磁盘重载图与清单;文件被删则回到 `missing`。
    pub fn reload(&self) -> Result<ServiceStatus> {
        let Some(path) = self.graph_path.clone() else {
            return Ok(self.status());
        };
        match GraphFile::load(&path) {
            Ok(file) => {
                let graph = file.to_graph()?;
                self.write_graph(Some(Arc::new(graph)));
                self.write_unresolved(file.dropped);
                if !file.root.is_empty()
                    && let Ok(mut root) = self.root.write()
                {
                    *root = file.root;
                }
                // 重载成功说明坏图已经修好:旧的失败原因必须清掉,否则之后图文件
                // 被删还会继续报 `Failed` 而不是 `Missing`。
                self.write_failure(None);
            }
            Err(KartaError::NotFound(_)) => {
                self.write_graph(None);
                self.write_unresolved(Vec::new());
                self.write_failure(None);
            }
            Err(error) => return Err(error),
        }
        self.write_manifest(IndexManifest::load(&path.with_file_name("manifest.json")).ok());
        self.refresh_stale();
        // 刚刚扫过一遍:把节流窗口从此刻起算,避免紧接着的第一次工具调用再扫一次。
        if let Ok(mut guard) = self.last_stale_check.write() {
            *guard = Some(std::time::Instant::now());
        }
        Ok(self.status())
    }

    /// 列出指定工作区相对文件内**没能连上**的引用(稳定排序,供工具汇报局部盲区)。
    ///
    /// 数据源是图文件的 `dropped`(链接输出),不是 `unresolved`(链接输入,含已解析)。
    pub fn unresolved_in_file(&self, file: &str) -> Vec<UnresolvedRef> {
        let mut items: Vec<UnresolvedRef> = self
            .unresolved
            .read()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|item| item.file == file)
                    .cloned()
                    .collect()
            })
            .unwrap_or_else(|poisoned| {
                poisoned
                    .into_inner()
                    .iter()
                    .filter(|item| item.file == file)
                    .cloned()
                    .collect()
            });
        items.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.src.cmp(&right.src))
                .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
                .then_with(|| left.name.cmp(&right.name))
                .then_with(|| left.qualifier.cmp(&right.qualifier))
        });
        items
    }

    fn read_graph(&self) -> Option<Arc<Graph>> {
        self.graph
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    fn write_graph(&self, graph: Option<Arc<Graph>>) {
        match self.graph.write() {
            Ok(mut guard) => *guard = graph,
            Err(poisoned) => *poisoned.into_inner() = graph,
        }
    }

    fn write_unresolved(&self, unresolved: Vec<UnresolvedRef>) {
        match self.unresolved.write() {
            Ok(mut guard) => *guard = unresolved,
            Err(poisoned) => *poisoned.into_inner() = unresolved,
        }
    }

    fn write_failure(&self, failure: Option<String>) {
        match self.failure.write() {
            Ok(mut guard) => *guard = failure,
            Err(poisoned) => *poisoned.into_inner() = failure,
        }
    }

    fn write_manifest(&self, manifest: Option<IndexManifest>) {
        match self.manifest.write() {
            Ok(mut guard) => *guard = manifest,
            Err(poisoned) => *poisoned.into_inner() = manifest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_core::{Confidence, Edge, IndexState, Node, NodeKind, Relation};

    fn graph() -> Graph {
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        graph.add_node(Node {
            id: "src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 3,
            end_line: 4,
            signature: Some("fn run()".into()),
            language: Some("rust".into()),
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/lib.rs".into(),
            dst: "src/lib.rs::run".into(),
            relation: Relation::Contains,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line: 3,
        });
        graph
    }

    #[test]
    fn from_graph_reports_ready() {
        let service = GraphService::from_graph(graph(), "/repo");
        let status = service.status();
        assert_eq!(status.index.state, karta_core::IndexState::Ready);
        assert_eq!(status.index.nodes, 2);
        assert_eq!(status.graph_path, None);
    }

    #[test]
    fn stale_is_detected_after_source_changes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn run() {}
",
        )
        .unwrap();
        let graph_path = dir.path().join(".karta/graph.json");
        std::fs::create_dir_all(graph_path.parent().unwrap()).unwrap();
        let mut registry = karta_core::ExtractorRegistry::new();
        let (graph, manifest) =
            karta_core::build_index(dir.path(), &IndexOptions::default(), &registry).unwrap();
        let _ = &mut registry;
        let root = karta_core::display_path(&std::fs::canonicalize(dir.path()).unwrap());
        GraphFile::from_parts(&graph, &root, Vec::new())
            .save_atomic(&graph_path)
            .unwrap();
        manifest
            .save_atomic(&graph_path.with_file_name("manifest.json"))
            .unwrap();

        let service = GraphService::open(&graph_path).unwrap();
        let stale = service.status().index.stale.expect("应能算出过期状态");
        assert!(!stale.is_stale(), "刚索引完不该过期");

        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn run() {}
fn added() {}
",
        )
        .unwrap();
        service.refresh_stale();
        let stale = service.status().index.stale.expect("应能算出过期状态");
        assert_eq!(stale.changed, 1);
        assert_eq!(stale.sample, vec!["src/lib.rs".to_string()]);
    }

    #[test]
    fn refresh_stale_if_older_than_throttles_checks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn run() {}
",
        )
        .unwrap();
        let graph_path = dir.path().join(".karta/graph.json");
        std::fs::create_dir_all(graph_path.parent().unwrap()).unwrap();
        let (graph, manifest) = karta_core::build_index(
            dir.path(),
            &IndexOptions::default(),
            &karta_core::ExtractorRegistry::new(),
        )
        .unwrap();
        let root = karta_core::display_path(&std::fs::canonicalize(dir.path()).unwrap());
        GraphFile::from_parts(&graph, &root, Vec::new())
            .save_atomic(&graph_path)
            .unwrap();
        manifest
            .save_atomic(&graph_path.with_file_name("manifest.json"))
            .unwrap();
        let service = GraphService::open(&graph_path).unwrap();

        // 距上次检查不足 min_interval:不重扫,变化先看不到。
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn run() {}
fn added() {}
",
        )
        .unwrap();
        service.refresh_stale_if_older_than(std::time::Duration::from_secs(60));
        let stale = service.status().index.stale.expect("有 stale 快照");
        assert!(!stale.is_stale(), "节流窗口内不该重扫");

        // Duration::ZERO 一定到期:重扫后能看到变化。
        service.refresh_stale_if_older_than(std::time::Duration::ZERO);
        let stale = service.status().index.stale.expect("有 stale 快照");
        assert_eq!(stale.changed, 1, "到期后应重扫");

        // 纯内存图没有图文件:永远不检查,也不该 panic。
        let memory = GraphService::from_graph(Graph::new(), "/repo");
        memory.refresh_stale_if_older_than(std::time::Duration::ZERO);
        assert!(memory.status().index.stale.is_none());
    }

    #[test]
    fn reload_clears_previous_failure_and_resets_stale_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        // 先摆一个损坏的图:启动不阻断,状态为 Failed。
        std::fs::write(&path, "{ broken").unwrap();
        let service = GraphService::open(&path).expect("损坏不阻断启动");
        assert_eq!(service.status().index.state, IndexState::Failed);

        // 修好后重载:状态回到 Ready,且不再残留失败原因。
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        GraphFile::from_parts(&graph, "/repo", Vec::new())
            .save_atomic(&path)
            .unwrap();
        let status = service.reload().expect("重载");
        assert_eq!(status.index.state, IndexState::Ready, "{status:?}");
        assert!(
            status.index.warnings.is_empty(),
            "重载成功后不该再带旧的失败原因: {status:?}"
        );

        // 图文件被删:应回到 Missing(而不是继续报 Failed)。
        std::fs::remove_file(&path).unwrap();
        let status = service.reload().expect("重载");
        assert_eq!(
            status.index.state,
            IndexState::Missing,
            "删掉图文件后应是 Missing: {status:?}"
        );

        // 节流窗口被重置:紧接着的零间隔检查不会白重扫(时长上界只做粗校验)。
        let started = std::time::Instant::now();
        service.refresh_stale_if_older_than(std::time::Duration::from_secs(60));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "节流窗口应已重置"
        );
    }

    #[test]
    fn corrupt_graph_degrades_to_failed_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        std::fs::write(
            &path,
            format!(
                r#"{{"schema":{},"root":"/tmp/x","nodes":[{{"id":"a","label":"a","kind":"function","file":"x.rs","line":1}}],"edges":[{{"src":"a","dst":"ghost","relation":"calls","confidence":"EXTRACTED","line":1}}]}}"#,
                karta_core::SCHEMA_VERSION
            ),
        )
        .unwrap();
        let service = GraphService::open(&path).expect("损坏的图不该阻断启动");
        let status = service.status();
        assert_eq!(status.index.state, IndexState::Failed);
        assert!(
            status
                .index
                .warnings
                .iter()
                .any(|warning| warning.contains("端点")),
            "失败原因要进 warnings: {:?}",
            status.index.warnings
        );
        let error = service.graph().expect_err("没有图时查询要给明确错误");
        assert!(
            error.to_string().contains("端点"),
            "错误文本要说清损坏原因: {error}"
        );
    }

    #[test]
    fn missing_graph_is_not_an_open_error() {
        let dir = tempfile::tempdir().unwrap();
        let service = GraphService::open(dir.path().join("graph.json")).unwrap();
        assert_eq!(
            service.status().index.state,
            karta_core::IndexState::Missing
        );
        assert!(service.graph().is_err());
    }
}
