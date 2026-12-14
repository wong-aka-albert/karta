//! 图文件格式、原子落盘与通用 node-link 导入。
//!
//! 本文件包含:
//! - [`SCHEMA_VERSION`] —本仓图文件 schema 版本;
//! - [`GraphFile`] —可序列化的图文件(节点表 + 边表 + 未解析引用 + 根路径);
//! - [`now_ms`]/[`display_path`] —时间与跨平台路径展示;
//! - [`write_json_atomic`] —通用 JSON 原子写;
//! - [`GraphFile::import_node_link`] —宽容导入外部 `{nodes, links}` 图。
//!
//! 纪律:落盘顺序稳定(节点按 ID、边按端点/关系/位置排序),同一份图重复导出
//! 的节点/边顺序一致;schema 高于本版本时拒绝加载,避免静默读错字段。
//!
//! 图文件同时保存解析器留下的未解析引用([`crate::extract::UnresolvedRef`]):
//! 增量重建时这些是链接阶段的输入,否则未变文件的 `INFERRED` 边会凭空消失。

#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::io::Write;
use std::path::Path;
#[cfg(feature = "fs")]
use std::path::PathBuf;
#[cfg(feature = "fs")]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "fs")]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cochange::CochangeSnapshot;
use crate::error::{KartaError, Result};
use crate::extract::UnresolvedRef;
use crate::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};
use crate::hierarchy::PhysicalUnit;

/// 本仓图文件 schema 版本。
pub const SCHEMA_VERSION: u32 = 3;

/// 当前毫秒时间戳。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 跨平台路径展示:去掉 Windows 的 `\\?\` 前缀,统一用 `/`。
pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .replace('\\', "/")
}

/// 图文件。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphFile {
    /// schema 版本;必须等于 [`SCHEMA_VERSION`]。
    pub schema: u32,
    /// 图对应的 workspace 根(展示用绝对路径,`/` 分隔)。
    #[serde(default)]
    pub root: String,
    /// 生成时间(毫秒时间戳)。
    #[serde(default)]
    pub generated_at_ms: u64,
    /// 节点表。
    #[serde(default)]
    pub nodes: Vec<Node>,
    /// 边表。
    #[serde(default)]
    pub edges: Vec<Edge>,
    /// 单仓包/目录/文件物理层级；空数组由视图按图回退构建。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hierarchy: Vec<PhysicalUnit>,
    /// 可选 Git 共变快照；旧图或 `--no-git` 构建保持缺省，不改变 schema 版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cochange: Option<CochangeSnapshot>,
    /// 可选流程事实、请求管道与紧凑副作用摘要；不改变 schema 版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_index: Option<crate::effects::FlowIndex>,
    /// 解析器留下的**全部**引用(链接阶段的输入,增量重建要用)。
    ///
    /// 它**不是**盲区报告:里面的绝大部分已经被链接成边了。要表示"没连上的引用"
    /// 用 [`GraphFile::dropped`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<UnresolvedRef>,
    /// 链接阶段**没能落成边**的引用(多义 + 无候选 + 源节点缺失)。
    ///
    /// 这才是"盲区"的真值:`unresolved` 是输入(含已解析),`dropped` 是输出。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<UnresolvedRef>,
    /// 导入/构建过程中的非致命警告。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl GraphFile {
    /// 从内存图导出;排序保证重复导出稳定。
    pub fn from_graph(graph: &Graph, root: &str) -> Self {
        Self::from_parts(graph, root, Vec::new())
    }

    /// 导出图 + 未解析引用(给增量重建留输入)。
    pub fn from_parts(graph: &Graph, root: &str, unresolved: Vec<UnresolvedRef>) -> Self {
        let mut nodes: Vec<Node> = graph.nodes().cloned().collect();
        nodes.sort_by(|left, right| left.id.cmp(&right.id));
        let mut edges: Vec<Edge> = graph.edges().to_vec();
        sort_edges(&mut edges);
        let mut unresolved = unresolved;
        sort_refs(&mut unresolved);
        Self {
            schema: SCHEMA_VERSION,
            root: root.to_string(),
            generated_at_ms: now_ms(),
            nodes,
            edges,
            hierarchy: graph.hierarchy().to_vec(),
            cochange: graph.cochange.clone(),
            flow_index: graph.flow_index.clone(),
            unresolved,
            dropped: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// 记录链接阶段丢弃的引用(盲区真值),按稳定顺序排序。
    pub fn with_dropped(mut self, dropped: Vec<UnresolvedRef>) -> Self {
        let mut dropped = dropped;
        sort_refs(&mut dropped);
        self.dropped = dropped;
        self
    }

    /// 转成内存图;有悬空边时拒绝(索引损坏要响亮,不静默丢边)。
    pub fn to_graph(&self) -> Result<Graph> {
        if self.schema != SCHEMA_VERSION {
            return Err(KartaError::Unsupported(format!(
                "图 schema {} 与本版本 {} 不一致",
                self.schema, SCHEMA_VERSION
            )));
        }
        let mut graph = Graph::new();
        for node in &self.nodes {
            graph.add_node(node.clone());
        }
        let mut dropped = 0usize;
        for edge in &self.edges {
            if graph.node(&edge.src).is_none() || graph.node(&edge.dst).is_none() {
                dropped += 1;
                continue;
            }
            graph.add_edge(edge.clone());
        }
        if dropped > 0 {
            return Err(KartaError::InvalidGraph(format!(
                "{dropped} 条边的端点不存在(节点表与边表不一致)"
            )));
        }
        graph.set_hierarchy(self.hierarchy.clone());
        graph.set_cochange(self.cochange.clone());
        graph.set_flow_index(self.flow_index.clone());
        // 载入的图通常只查询不再加边:顺势回收去重集,省下与边数等量的常驻内存。
        graph.seal();
        Ok(graph)
    }

    /// 从磁盘加载。
    #[cfg(feature = "fs")]
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                KartaError::NotFound(format!("图文件不存在: {}", display_path(path)))
            } else {
                KartaError::Io(error)
            }
        })?;
        let file: Self = serde_json::from_str(&text)?;
        if file.schema != SCHEMA_VERSION {
            return Err(KartaError::Unsupported(format!(
                "图 schema {} 与本版本 {} 不一致",
                file.schema, SCHEMA_VERSION
            )));
        }
        if file.schema == 0 {
            return Err(KartaError::InvalidGraph("图 schema 不能为 0".into()));
        }
        Ok(file)
    }

    /// 原子写盘(先写临时文件再替换;Windows 上先摘旧文件再 rename)。
    #[cfg(feature = "fs")]
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, self)
    }

    /// 宽容导入通用 `{nodes, links}` 图。
    ///
    /// 字段别名:`id`/`label`、`source_file`/`file`/`path`、
    /// `source_location`/`line`、`source`/`_src`/`from`、
    /// `target`/`_tgt`/`to`。未知种类/关系落到 `Unknown`/`References`,
    /// 端点缺失的边丢弃并记入 [`GraphFile::warnings`]。
    pub fn import_node_link(value: &Value) -> Result<Self> {
        let root = value
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or(".")
            .to_string();
        let generated_at_ms = value
            .get("generated_at_ms")
            .and_then(Value::as_u64)
            .unwrap_or_else(now_ms);
        let nodes_value = value
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| KartaError::InvalidGraph("缺少 nodes 数组".into()))?;
        let mut nodes = Vec::with_capacity(nodes_value.len());
        for raw in nodes_value {
            let Some(id) = value_str(raw, &["id", "label", "name"]) else {
                continue;
            };
            let label = value_str(raw, &["label", "name"])
                .unwrap_or_else(|| id.rsplit("::").next().unwrap_or(&id).to_string());
            let kind_token = value_str(raw, &["kind", "type", "file_type"]).unwrap_or_default();
            let mut kind = NodeKind::from_token(&kind_token);
            if kind == NodeKind::Unknown && id.starts_with("file:") {
                kind = NodeKind::File;
            }
            nodes.push(Node {
                id,
                label,
                kind,
                file: value_str(raw, &["source_file", "file", "path"]).unwrap_or_default(),
                line: value_u32(raw, &["line", "source_location", "location"]).unwrap_or(0),
                end_line: value_u32(raw, &["end_line", "end_line_number"]).unwrap_or(0),
                signature: value_str(raw, &["signature", "detail"]),
                language: value_str(raw, &["language"]),
            });
        }

        let mut known: std::collections::HashSet<String> =
            nodes.iter().map(|node| node.id.clone()).collect();
        let edges_value = value
            .get("links")
            .or_else(|| value.get("edges"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut edges = Vec::with_capacity(edges_value.len());
        let mut warnings = Vec::new();
        for raw in &edges_value {
            let Some(src) = value_str(raw, &["source", "_src", "from", "src"]) else {
                continue;
            };
            let Some(dst) = value_str(raw, &["target", "_tgt", "to", "dst"]) else {
                continue;
            };
            if !known.contains(&src) && known.insert(src.clone()) {
                warnings.push(format!("边端点未在 nodes 中出现,已补空节点: {src}"));
            }
            if !known.contains(&dst) && known.insert(dst.clone()) {
                warnings.push(format!("边端点未在 nodes 中出现,已补空节点: {dst}"));
            }
            let relation =
                Relation::from_token(&value_str(raw, &["relation", "type"]).unwrap_or_default());
            let confidence = match value_str(raw, &["confidence"]).as_deref() {
                Some("INFERRED") | Some("inferred") => Confidence::Inferred,
                _ => Confidence::Extracted,
            };
            edges.push(Edge {
                src,
                dst,
                relation,
                confidence,
                scope: Default::default(),
                provenance: Default::default(),
                file: value_str(raw, &["source_file", "file"]),
                line: value_u32(raw, &["line", "source_location", "location"]).unwrap_or(0),
            });
        }
        // 被补出来的空节点也要进节点表,避免 to_graph 因悬空边失败。
        for id in known {
            if !nodes.iter().any(|node| node.id == id) {
                nodes.push(Node {
                    label: id.clone(),
                    id,
                    kind: NodeKind::Unknown,
                    file: String::new(),
                    line: 0,
                    end_line: 0,
                    signature: None,
                    language: None,
                });
            }
        }
        nodes.sort_by(|left, right| left.id.cmp(&right.id));
        sort_edges(&mut edges);
        Ok(Self {
            schema: SCHEMA_VERSION,
            root,
            generated_at_ms,
            nodes,
            edges,
            hierarchy: Vec::new(),
            cochange: None,
            flow_index: None,
            unresolved: Vec::new(),
            dropped: Vec::new(),
            warnings,
        })
    }
}

/// 引用的稳定排序(文件/行/源/关系/名字/限定符)。
fn sort_refs(refs: &mut [UnresolvedRef]) {
    refs.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.src.cmp(&right.src))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.qualifier.cmp(&right.qualifier))
            .then_with(|| left.scope.cmp(&right.scope))
            .then_with(|| left.provenance.cmp(&right.provenance))
    });
}

fn sort_edges(edges: &mut [Edge]) {
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.scope.cmp(&right.scope))
            .then_with(|| left.provenance.cmp(&right.provenance))
    });
}

/// 原子写的短锁重试序列(毫秒)。
///
/// Windows 上并发读写/杀毒扫描会让文件短暂被占用,一次失败不代表真失败;
/// 5 → 15 → 35 ms 的退避足以跨过 NTFS 的 15.6 ms 刷新周期。
#[cfg(feature = "fs")]
const WRITE_BACKOFF_MS: [u64; 3] = [5, 15, 35];

/// 临时文件序号:同进程内并发写同一目标也绝不撞名。
#[cfg(feature = "fs")]
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 是否为"稍后重试就能过去"的瞬态错误。
///
/// Windows 上并发读写与杀毒软件扫描会让文件短暂被占用:5 = `ERROR_ACCESS_DENIED`、
/// 32 = `ERROR_SHARING_VIOLATION`、33 = `ERROR_LOCK_VIOLATION`。其它平台的 errno 5 是
/// `EIO`,绝不能当瞬态重试。
#[cfg(feature = "fs")]
pub(crate) fn is_transient_io(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33)) {
        return true;
    }
    matches!(error.kind(), std::io::ErrorKind::Interrupted)
}

/// 同目录临时文件路径:`.{目标文件名}.{pid}.{seq}.tmp`。
///
/// 与目标同目录保证 `rename` 落在同一卷上(跨卷 rename 不是原子替换);以 `.` 开头、
/// 以 `.tmp` 结尾的名字会被扫描与监听的 `.tmp` 规则过滤,不会被当成源码或索引产物。
#[cfg(feature = "fs")]
fn tmp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "karta.json".to_string());
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = format!(".{name}.{}.{seq}.tmp", std::process::id());
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(file_name),
        None => PathBuf::from(file_name),
    }
}

/// 用 `WRITE_BACKOFF_MS` 退避重试瞬态错误;非瞬态错误立即返回。
#[cfg(feature = "fs")]
fn retry_transient<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !is_transient_io(&error) || attempt >= WRITE_BACKOFF_MS.len() {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(WRITE_BACKOFF_MS[attempt]));
                attempt += 1;
            }
        }
    }
}

/// 通用 JSON 原子写:同目录临时文件 + 一次 `rename` 覆盖目标。
///
/// - 临时文件名 `.{目标文件名}.{pid}.{seq}.tmp`(全局 `AtomicU64` 递增,并发写不撞名);
/// - 写临时文件与替换目标遇短锁错误按 5/15/35 ms 退避重试;
/// - 首选直接 `rename` 覆盖,绝不先删目标制造"文件不存在"的空窗;只有目标被长期占用、
///   `rename` 反复失败时才退一步"旧文件改名成同目录备份 → 安装新文件 → 删备份",
///   该分支同样重试,安装失败会还原备份,并清理临时文件。
#[cfg(feature = "fs")]
pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(value)?;
    let tmp = tmp_path(path);
    let written = retry_transient(|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(KartaError::Io(error));
    }
    // 首选:同目录 rename 覆盖旧文件(Windows 的 MoveFileEx 也带替换语义),没有空窗。
    match retry_transient(|| fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(error) if is_transient_io(&error) && path.exists() => {
            // 兼容分支:目标被别的进程长期占用(无删除共享)时,`rename` 覆盖会一直失败。
            // 这里**不删**旧文件,而是把它改名成同目录备份再安装新文件:整个过程不丢数据,
            // 安装失败就原样还原。步骤本身仍带重试,失败必清临时文件。
            let backup = tmp_path(path);
            let replaced = retry_transient(|| {
                match fs::rename(path, &backup) {
                    Ok(()) => {}
                    Err(move_error) if move_error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(move_error) => return Err(move_error),
                }
                match fs::rename(&tmp, path) {
                    Ok(()) => {
                        let _ = fs::remove_file(&backup);
                        Ok(())
                    }
                    Err(install_error) => {
                        // 还原旧文件;还原也失败时备份仍留在同目录,数据可人工找回。
                        let _ = fs::rename(&backup, path);
                        Err(install_error)
                    }
                }
            });
            match replaced {
                Ok(()) => Ok(()),
                Err(replace_error) => {
                    let _ = fs::remove_file(&tmp);
                    Err(KartaError::Io(replace_error))
                }
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(KartaError::Io(error))
        }
    }
}

fn value_str(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn value_u32(value: &Value, keys: &[&str]) -> Option<u32> {
    for key in keys {
        let Some(found) = value.get(*key) else {
            continue;
        };
        if let Some(number) = found.as_u64() {
            return u32::try_from(number).ok();
        }
        if let Some(text) = found.as_str() {
            let digits: String = text
                .trim()
                .trim_start_matches(['L', 'l', ':'])
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if let Ok(number) = digits.parse::<u32>() {
                return Some(number);
            }
        }
    }
    None
}

#[cfg(all(test, feature = "fs"))]
mod tests {
    use super::*;
    use crate::graph::{Node, NodeKind};
    use serde_json::json;

    fn sample_graph() -> Graph {
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        graph.add_node(Node {
            id: "src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 3,
            end_line: 5,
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
    fn roundtrip_preserves_graph_and_is_stable() {
        let graph = sample_graph();
        let file = GraphFile::from_graph(&graph, "/repo");
        let restored = file.to_graph().unwrap();
        assert_eq!(restored.node_count(), graph.node_count());
        assert_eq!(restored.edge_count(), graph.edge_count());
        let first = serde_json::to_string(&file).unwrap();
        let second = serde_json::to_string(&GraphFile::from_graph(&restored, "/repo")).unwrap();
        let first_value: Value = serde_json::from_str(&first).unwrap();
        let second_value: Value = serde_json::from_str(&second).unwrap();
        assert_eq!(first_value["nodes"], second_value["nodes"]);
        assert_eq!(first_value["edges"], second_value["edges"]);
    }

    #[test]
    fn from_parts_sorts_unresolved_references() {
        let reference = |file: &str, line: u32| UnresolvedRef {
            src: format!("file:{file}"),
            relation: Relation::Calls,
            name: "run".into(),
            qualifier: String::new(),
            file: file.into(),
            line,
            scope: Default::default(),
            provenance: Default::default(),
        };
        let a = reference("src/a.rs", 1);
        let b = reference("src/b.rs", 2);
        let forward = GraphFile::from_parts(&sample_graph(), "/repo", vec![a.clone(), b.clone()]);
        let reverse = GraphFile::from_parts(&sample_graph(), "/repo", vec![b, a]);
        assert_eq!(forward.unresolved, reverse.unresolved);
        assert_eq!(forward.unresolved[0].file, "src/a.rs");
        assert_eq!(forward.unresolved[1].file, "src/b.rs");
    }

    #[test]
    fn imports_generic_node_link_shape() {
        let value = json!({
            "root": "/repo",
            "nodes": [
                {"id": "file:src/lib.rs", "label": "lib.rs", "file_type": "code", "source_file": "src/lib.rs", "source_location": "L1"},
                {"id": "src/lib.rs::run", "label": "run", "type": "function", "source_file": "src/lib.rs", "source_location": "L3"}
            ],
            "links": [
                {"source": "file:src/lib.rs", "target": "src/lib.rs::run", "relation": "contains", "confidence": "EXTRACTED", "source_file": "src/lib.rs", "source_location": "L3"}
            ]
        });
        let file = GraphFile::import_node_link(&value).unwrap();
        assert_eq!(file.nodes.len(), 2);
        assert_eq!(file.edges.len(), 1);
        assert_eq!(file.edges[0].relation, Relation::Contains);
        let graph = file.to_graph().unwrap();
        assert_eq!(graph.node("src/lib.rs::run").unwrap().line, 3);
        assert_eq!(graph.node("file:src/lib.rs").unwrap().kind, NodeKind::File);
    }

    #[test]
    fn load_and_save_atomic_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".karta/graph.json");
        let file = GraphFile::from_graph(&sample_graph(), "/repo");
        file.save_atomic(&path).unwrap();
        let loaded = GraphFile::load(&path).unwrap();
        assert_eq!(loaded.nodes.len(), 2);
        assert_eq!(loaded.root, "/repo");
    }

    #[test]
    fn rejects_mismatched_schema_before_query() {
        let mut file = GraphFile::from_graph(&sample_graph(), "/repo");
        file.schema = 2;
        let error = file.to_graph().expect_err("不同 schema 必须拒绝查询");
        assert!(matches!(error, KartaError::Unsupported(_)));
    }

    #[test]
    fn rejects_newer_schema() {
        let mut file = GraphFile::from_graph(&sample_graph(), "/repo");
        file.schema = SCHEMA_VERSION + 1;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.json");
        file.save_atomic(&path).unwrap();
        assert!(matches!(
            GraphFile::load(&path),
            Err(KartaError::Unsupported(_))
        ));
    }

    #[test]
    fn to_graph_seals_edge_dedup_set() {
        let file = GraphFile::from_graph(&sample_graph(), "/repo");
        let graph = file.to_graph().unwrap();
        assert!(graph.is_sealed(), "载入的图必须已回收去重集");
        assert_eq!(graph.edge_count(), 1);
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn atomic_write_temp_names_are_unique_and_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(".karta/graph.json");
        fs::create_dir_all(dir.path().join(".karta")).unwrap();
        let mut names = std::collections::BTreeSet::new();
        for _ in 0..64 {
            let tmp = tmp_path(&target);
            assert_eq!(
                tmp.parent(),
                target.parent(),
                "临时文件必须与目标同目录(跨卷 rename 不原子)"
            );
            let name = tmp.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with(".graph.json."), "{name}");
            assert!(name.ends_with(".tmp"), "{name}");
            assert!(
                name.contains(&format!(".{}.", std::process::id())),
                "临时名要带进程号: {name}"
            );
            assert!(names.insert(name), "并发写的临时文件名撞了");
        }
    }

    /// 并发原子替换窗口里的瞬态"读被拒绝"退避档位(毫秒)。
    ///
    /// 2026-12 复审在 Windows 实测复现:写线程 `Delete`/`Rename` 覆盖目标文件期间,
    /// 读线程会拿到 `5`(`ERROR_ACCESS_DENIED`)、`32`(`ERROR_SHARING_VIOLATION`)或
    /// `33`(`ERROR_LOCK_VIOLATION`)。这几种结论是"这一轮没读到",不是"读到了半截内容";
    /// 替换窗口是亚毫秒级,累计 63 ms 的退避足够跨过去。
    const TRANSIENT_READ_BACKOFF_MS: [u64; 6] = [1, 2, 4, 8, 16, 32];

    /// 是否是原子替换窗口里的瞬态读拒绝(`NotFound` 单独按"还没写出来"处理)。
    ///
    /// 只在 Windows 上成立:其它平台的 errno 5/32/33 分别是 `EIO`/`EPIPE`/`EDOM`,
    /// 当成"稍后重试就过去"会把真实缺陷藏起来(与 [`is_transient_io`] 同一纪律)。
    fn is_transient_replace_denial(error: &std::io::Error) -> bool {
        cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
    }

    /// 读目标文件;瞬态拒绝按 [`TRANSIENT_READ_BACKOFF_MS`] 短退避重试。
    ///
    /// 只放行"读被拒绝"这一种结论:**读到字节之后必须整份解析**——半截 JSON 仍然
    /// 是本测试要抓的真实缺陷,绝不能被重试掩盖。
    fn read_settled(target: &Path) -> std::io::Result<String> {
        let mut attempt = 0usize;
        loop {
            match fs::read_to_string(target) {
                Ok(text) => return Ok(text),
                Err(error)
                    if is_transient_replace_denial(&error)
                        && attempt < TRANSIENT_READ_BACKOFF_MS.len() =>
                {
                    std::thread::sleep(Duration::from_millis(TRANSIENT_READ_BACKOFF_MS[attempt]));
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[test]
    fn concurrent_atomic_writes_never_expose_partial_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".karta/graph.json");
        let target = path.as_path();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut seen = 0usize;
                // 至少读到一次完整内容再退出,避免写线程太快导致"没读到"。
                while !stop.load(Ordering::Relaxed) || seen == 0 {
                    match read_settled(target) {
                        Ok(text) => {
                            let value: Value =
                                serde_json::from_str(&text).expect("读线程不能读到半成品");
                            let writer = value["writer"].as_u64().expect("writer 字段");
                            assert!(writer < 4, "只应读到某个写线程的完整载荷");
                            seen += 1;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => panic!("读取失败: {error}"),
                    }
                    std::thread::yield_now();
                }
                seen
            });
            let writers: Vec<_> = (0..4u64)
                .map(|writer| {
                    scope.spawn(move || {
                        for round in 0..25u64 {
                            // 载荷长度随 writer/round 变化:半写时 JSON 一定解析失败。
                            let value = json!({
                                "writer": writer,
                                "round": round,
                                "pad": "x".repeat((writer * 97 + round) as usize),
                            });
                            write_json_atomic(target, &value).expect("并发原子写必须成功");
                        }
                    })
                })
                .collect();
            for handle in writers {
                handle.join().expect("写线程");
            }
            stop.store(true, Ordering::Relaxed);
            let seen = reader.join().expect("读线程");
            assert!(seen > 0, "读线程必须至少读到一份完整载荷");
        });

        // 收尾:目录里不能留下任何临时文件,目标本身必须是完整 JSON。
        let leftovers: Vec<String> = fs::read_dir(dir.path().join(".karta"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
        let final_value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap())
            .expect("最终内容必须是完整 JSON");
        assert!(final_value["writer"].as_u64().unwrap_or(4) < 4);
    }
}
