//! 跨文件路由前缀:把 `.nest("/api", routes::public::router())` 落到端点上。
//!
//! 为什么单独一层:路由注册(`.route("/posts", …)`)和挂载(`.nest("/api", …)`)通常
//! 在**不同文件**里(halo-rs:`lib.rs` 挂载、`routes/public/mod.rs` 注册)。制品解析器
//! 只有单文件视野,只能记下"谁挂在哪个前缀下"这一事实;真正的前缀要等全图合并后再算。
//!
//! 本文件包含:
//! - [`MountTable`] — 挂载事实按"目标文件 + 目标函数"归并后的表;
//! - [`collect`] — 汇总本次分片与上一次清单里的挂载,解析成表(顺带给出清单要存的内容);
//! - [`apply`] — 把前缀重写进 `endpoint:` 节点(同一 router 挂多个前缀 → 多个端点);
//! - [`MountStats`] — 本次重写了多少端点、多少挂载没解出来。
//!
//! 纪律:
//! - 前缀必须是静态字面量;动态/多义**不猜**,端点保持未加前缀并计入 `unknown`;
//! - 目标解析只按模块路径约定(`routes::public::router` → `…/routes/public/mod.rs::router`),
//!   并要求目标文件里确实有这个函数;解不出就不动;
//! - 端点归属按**行范围**判定(包含该行的最小函数);归属不明就不动。

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::extract::{Mount, canonical_node, http_endpoint_id};
use karta_model::graph::{Graph, Node, NodeKind};

/// 一个 router 的坐标:(文件, 函数名)。
type NodeKey = (String, String);
/// 一条挂载边:(这一段前缀, 父 router 坐标;`None` = 挂在文件根上)。
type MountEdge = (Option<String>, Option<NodeKey>);
/// 子 router → 它的全部挂载边。
type MountEdges = BTreeMap<NodeKey, Vec<MountEdge>>;

/// 挂载事实表:目标 `(文件, 函数名)` → 前缀集合。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MountTable {
    /// `(目标文件, 目标函数)` → 静态前缀(`None` = 有挂载但前缀不明)。
    entries: BTreeMap<(String, String), BTreeSet<Option<String>>>,
}

impl MountTable {
    /// 表是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 调试用:表里所有条目。
    pub fn debug_entries(
        &self,
    ) -> impl Iterator<Item = (&(String, String), &BTreeSet<Option<String>>)> {
        self.entries.iter()
    }

    /// 某个 `(文件, 函数)` 上的前缀(已去重)。
    pub fn prefixes(&self, file: &str, function: &str) -> Option<&BTreeSet<Option<String>>> {
        self.entries.get(&(file.to_string(), function.to_string()))
    }
}

/// 一次前缀重写的统计。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MountStats {
    /// 被重写/复制成新 ID 的端点节点数。
    pub rewritten: usize,
    /// 因挂载到多个前缀而复制出的额外端点。
    pub duplicated: usize,
    /// 前缀不明(动态/多义)而保持原样的端点。
    pub unknown: usize,
    /// 目标解析不出的挂载条数。
    pub unresolved_targets: usize,
}

/// 端点 ID 重写表:旧 ID → 新 ID(多前缀挂载时会复制出多个)。
pub type EndpointRewrites = BTreeMap<String, Vec<String>>;

/// 汇总挂载事实并解析成表。
///
/// `fragment_mounts` 是本次重新解析出的挂载;`previous` 是上一次清单里的按文件挂载表;
/// `reused` 是本次复用的文件(它们的挂载原样保留)。
///
/// 返回 (要写进清单的按文件挂载表, 解析后的表, 警告)。
pub fn collect(
    fragment_mounts: &[Mount],
    previous: &BTreeMap<String, Vec<Mount>>,
    reused: &HashSet<String>,
    files: &BTreeSet<String>,
) -> (BTreeMap<String, Vec<Mount>>, MountTable, Vec<String>) {
    let mut by_file: BTreeMap<String, Vec<Mount>> = BTreeMap::new();
    for (file, mounts) in previous {
        if reused.contains(file) {
            by_file.insert(file.clone(), mounts.clone());
        }
    }
    for mount in fragment_mounts {
        by_file
            .entry(mount.file.clone())
            .or_default()
            .push(mount.clone());
    }
    for mounts in by_file.values_mut() {
        mounts.sort_by(|left, right| {
            (
                &left.file,
                left.line,
                &left.target,
                &left.prefix,
                &left.parent,
            )
                .cmp(&(
                    &right.file,
                    right.line,
                    &right.target,
                    &right.prefix,
                    &right.parent,
                ))
        });
        mounts.dedup();
    }

    let mut warnings = Vec::new();
    // 挂载边:子函数 → (这一段前缀, 父函数)。同一子函数被多处挂载就有多条。
    let mut incoming: MountEdges = BTreeMap::new();
    for mounts in by_file.values() {
        for mount in mounts {
            if mount.prefix.is_none() {
                warnings.push(format!(
                    "{}:{}: 路由挂载到动态/多义前缀,按纪律不猜,该组端点保持未加前缀",
                    mount.file, mount.line
                ));
            }
            let Some(child) = resolve_target(mount, files) else {
                warnings.push(format!(
                    "{}:{}: 路由挂载目标 `{}` 解析不到具体函数,该前缀不生效",
                    mount.file, mount.line, mount.target
                ));
                continue;
            };
            let parent = mount
                .parent
                .as_ref()
                .map(|parent| (mount.file.clone(), parent.clone()));
            incoming
                .entry(child)
                .or_default()
                .push((mount.prefix.clone(), parent));
        }
    }
    warnings.dedup();

    // 每个挂载目标的前缀 = compose(父前缀, 这一段前缀),沿 router 树递归;
    // 没被挂载过的函数是根,前缀为 ""(端点保持本地路径)。
    let mut table = MountTable::default();
    let mut memo: BTreeMap<NodeKey, BTreeSet<Option<String>>> = BTreeMap::new();
    let mut visiting: BTreeSet<NodeKey> = BTreeSet::new();
    for child in incoming.keys() {
        let prefixes = compose(child, &incoming, &mut memo, &mut visiting);
        table.entries.insert(child.clone(), prefixes);
    }
    (by_file, table, warnings)
}

/// 一个 `(文件, 函数)` 的完整前缀集合(递归沿 router 树向上拼接)。
fn compose(
    node: &NodeKey,
    incoming: &MountEdges,
    memo: &mut BTreeMap<NodeKey, BTreeSet<Option<String>>>,
    visiting: &mut BTreeSet<NodeKey>,
) -> BTreeSet<Option<String>> {
    if let Some(done) = memo.get(node) {
        return done.clone();
    }
    if !visiting.insert(node.clone()) {
        // 成环:前缀不可静态确定,不猜。
        return BTreeSet::from([None]);
    }
    let mut prefixes: BTreeSet<Option<String>> = BTreeSet::new();
    match incoming.get(node) {
        None => {
            prefixes.insert(Some(String::new()));
        }
        Some(parents) => {
            for (prefix, parent) in parents {
                let parent_prefixes = match parent {
                    Some(parent) => compose(parent, incoming, memo, visiting),
                    None => BTreeSet::from([Some(String::new())]),
                };
                for parent_prefix in parent_prefixes {
                    prefixes.insert(combine(parent_prefix, prefix.clone()));
                }
            }
        }
    }
    visiting.remove(node);
    memo.insert(node.clone(), prefixes.clone());
    prefixes
}

/// 两段前缀拼接;任一侧不明 → 不明。
fn combine(parent: Option<String>, child: Option<String>) -> Option<String> {
    match (parent, child) {
        (Some(parent), Some(child)) => Some(join_path(&parent, &child)),
        _ => None,
    }
}

/// 把前缀重写进**单个文件的端点分片**。
///
/// 必须在**合并之前**做:两个 router 在各自文件里都注册了 `/posts`(同一个 ID),
/// 合并了就只剩一个节点,`/api/posts` 与 `/apis/console/posts` 就再也分不开。
///
/// 端点 ID 变化时,分片里的流程事实(`middlewares`/`exception_mappings`/
/// `frontend_clients` 的 `endpoint_id`)跟着重写,否则跨文件 `.nest` 子路由会丢掉
/// 挂在端点上的中间件/拦截器。
pub fn apply_fragment(
    fragment: &mut crate::extract::FileFragment,
    previous: &MountTable,
    current: &MountTable,
) -> MountStats {
    if fragment.nodes.is_empty() {
        return MountStats::default();
    }
    let graph = Graph::from_parts(fragment.nodes.clone(), fragment.edges.clone());
    let (graph, stats, rewrites) = apply_scoped(&graph, previous, current, None);
    let mut nodes: Vec<Node> = graph.nodes().cloned().collect();
    // `Graph` 用 HashMap 存节点:重排回稳定顺序,输出不依赖哈希迭代序。
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    fragment.nodes = nodes;
    fragment.edges = graph.edges().to_vec();
    rewrite_flow_facts(&mut fragment.flow_facts, &rewrites);
    stats
}

/// 把端点重写映射应用到单文件的流程事实。
///
/// 多前缀挂载会把一个端点复制成多个 ID:每个新 ID 各留一份绑定,保证每个挂载副本
/// 都带上原本的中间件/异常映射/拦截器。
pub fn rewrite_flow_facts(
    facts: &mut karta_model::pipeline::FlowFileFacts,
    rewrites: &EndpointRewrites,
) {
    if rewrites.is_empty() {
        return;
    }
    fn remap<T: Clone>(
        items: Vec<T>,
        rewrites: &EndpointRewrites,
        endpoint: impl Fn(&T) -> Option<&str>,
        with_endpoint: impl Fn(&T, String) -> T,
    ) -> Vec<T> {
        let mut output = Vec::with_capacity(items.len());
        for item in items {
            match endpoint(&item).and_then(|id| rewrites.get(id)) {
                Some(ids) => {
                    for id in ids {
                        output.push(with_endpoint(&item, id.clone()));
                    }
                }
                None => output.push(item),
            }
        }
        output
    }
    use karta_model::pipeline::{ClientInterceptorFact, ExceptionMapping, MiddlewareBinding};
    facts.middlewares = remap(
        std::mem::take(&mut facts.middlewares),
        rewrites,
        |binding| binding.endpoint_id.as_deref(),
        |binding: &MiddlewareBinding, id| MiddlewareBinding {
            endpoint_id: Some(id),
            ..binding.clone()
        },
    );
    facts.exception_mappings = remap(
        std::mem::take(&mut facts.exception_mappings),
        rewrites,
        |mapping| mapping.endpoint_id.as_deref(),
        |mapping: &ExceptionMapping, id| ExceptionMapping {
            endpoint_id: Some(id),
            ..mapping.clone()
        },
    );
    facts.frontend_clients = remap(
        std::mem::take(&mut facts.frontend_clients),
        rewrites,
        |fact| fact.endpoint_id.as_deref(),
        |fact: &ClientInterceptorFact, id| ClientInterceptorFact {
            endpoint_id: Some(id),
            ..fact.clone()
        },
    );
    facts.normalize();
}

/// 把前缀重写进端点:返回新图与统计。
///
/// `previous` 用来**先把已有前缀剥掉**,这样重复索引(mount 未变)不会叠加前缀,
/// 修改挂载后旧前缀也能被正确替换。
pub fn apply(graph: &Graph, previous: &MountTable, current: &MountTable) -> (Graph, MountStats) {
    let (graph, stats, _) = apply_scoped(graph, previous, current, None);
    (graph, stats)
}

/// 同 [`apply`],但只处理 `scope` 内文件的端点,并把端点重写表交回调用方。
///
/// 增量索引里"复用文件"的端点节点已经带旧前缀,需要按旧表剥、按新表加;本轮
/// 重新解析的分片已经在 [`apply_fragment`] 里按当前挂载重写过,不能再按旧挂载
/// 误剥字面前缀。
pub fn apply_scoped(
    graph: &Graph,
    previous: &MountTable,
    current: &MountTable,
    scope: Option<&HashSet<String>>,
) -> (Graph, MountStats, EndpointRewrites) {
    let mut stats = MountStats::default();
    let mut rewrites: BTreeMap<String, Vec<String>> = BTreeMap::new();

    // 函数节点的行范围:端点归属 = 包含该行的最小函数。
    let mut functions: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
    for node in graph.nodes() {
        if matches!(node.kind, NodeKind::Function | NodeKind::Method) {
            functions.entry(node.file.as_str()).or_default().push(node);
        }
    }

    for node in graph.nodes() {
        if node.kind != NodeKind::ApiEndpoint {
            continue;
        }
        if scope.is_some_and(|files| !files.contains(&node.file)) {
            continue;
        }
        let Some((method, path)) = split_endpoint_id(&node.id) else {
            continue;
        };
        let Some(owner) = enclosing_owner(&functions, &node.file, node.line) else {
            continue;
        };
        // 1) 剥掉旧前缀与本次将加的前缀(两者都剥,重复索引才稳定)。
        let mut base = path.to_string();
        let mut candidates: BTreeSet<&Option<String>> = BTreeSet::new();
        if let Some(set) = previous.prefixes(&node.file, owner) {
            candidates.extend(set.iter());
        }
        if let Some(set) = current.prefixes(&node.file, owner) {
            candidates.extend(set.iter());
        }
        for prefix in candidates.into_iter().flatten() {
            if let Some(rest) = strip_prefix_path(&base, prefix) {
                base = rest;
                break;
            }
        }
        // 2) 按本次挂载加前缀。
        let mut targets: BTreeSet<String> = BTreeSet::new();
        match current.prefixes(&node.file, owner) {
            None => {
                if base != path {
                    targets.insert(base);
                }
            }
            Some(set) => {
                for prefix in set {
                    match prefix {
                        Some(prefix) => {
                            targets.insert(join_path(prefix, &base));
                        }
                        None => {
                            stats.unknown += 1;
                            targets.insert(base.clone());
                        }
                    }
                }
            }
        }
        if targets.is_empty() {
            continue;
        }
        let mut ids: Vec<String> = targets
            .iter()
            .filter_map(|target| http_endpoint_id(&method, target))
            .collect();
        ids.sort();
        ids.dedup();
        if ids.len() == 1 && ids[0] == node.id {
            continue;
        }
        stats.rewritten += 1;
        stats.duplicated += ids.len().saturating_sub(1);
        rewrites.insert(node.id.clone(), ids);
    }

    (rebuild(graph, &rewrites, &mut stats), stats, rewrites)
}

/// 按重写表重建图(节点复制/改 ID,边跟着改端点;其余原样)。
fn rebuild(
    graph: &Graph,
    rewrites: &BTreeMap<String, Vec<String>>,
    stats: &mut MountStats,
) -> Graph {
    let mut nodes: Vec<Node> = Vec::new();
    for node in graph.nodes() {
        match rewrites.get(&node.id) {
            None => nodes.push(node.clone()),
            Some(ids) => {
                for id in ids {
                    let Some(mut fresh) = canonical_node(
                        node.kind,
                        id,
                        &node.file,
                        node.line,
                        node.signature.as_deref(),
                    ) else {
                        continue;
                    };
                    fresh.end_line = node.end_line;
                    fresh.language = node.language.clone();
                    fresh.doc = node.doc.clone();
                    fresh.deprecated = node.deprecated;
                    nodes.push(fresh);
                }
            }
        }
    }
    nodes.sort_by(|left, right| left.id.cmp(&right.id));

    let mut edges = Vec::new();
    for edge in graph.edges() {
        let sources = rewrites.get(&edge.src);
        let targets = rewrites.get(&edge.dst);
        match (sources, targets) {
            (None, None) => edges.push(edge.clone()),
            (Some(ids), None) => {
                for id in ids {
                    let mut fresh = edge.clone();
                    fresh.src = id.clone();
                    edges.push(fresh);
                }
            }
            (None, Some(ids)) => {
                for id in ids {
                    let mut fresh = edge.clone();
                    fresh.dst = id.clone();
                    edges.push(fresh);
                }
            }
            (Some(sources), Some(targets)) => {
                for src in sources {
                    for dst in targets {
                        let mut fresh = edge.clone();
                        fresh.src = src.clone();
                        fresh.dst = dst.clone();
                        edges.push(fresh);
                    }
                }
            }
        }
    }
    let _ = stats;
    Graph::from_parts(nodes, edges)
}

/// `endpoint:http:GET:/a/b` → (`GET`, `/a/b`)。
fn split_endpoint_id(id: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix("endpoint:http:")?;
    let (method, path) = rest.split_once(':')?;
    Some((method.to_string(), path.to_string()))
}

/// 包含该行的最小函数/方法名。
fn enclosing_owner<'a>(
    functions: &BTreeMap<&'a str, Vec<&'a Node>>,
    file: &str,
    line: u32,
) -> Option<&'a str> {
    let candidates = functions.get(file)?;
    let mut best: Option<&Node> = None;
    for node in candidates {
        let end = node.end_line.max(node.line);
        if node.line <= line && line <= end {
            let better =
                best.is_none_or(|current| end - node.line < current.end_line - current.line);
            if better {
                best = Some(node);
            }
        }
    }
    best.map(|node| node.label.as_str())
}

/// 剥掉前缀:`/api` + `/posts` → `/posts`;前缀不匹配返回 `None`。
fn strip_prefix_path(path: &str, prefix: &str) -> Option<String> {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return None;
    }
    if path == prefix {
        return Some("/".to_string());
    }
    let rest = path.strip_prefix(prefix)?;
    if rest.is_empty() {
        return Some("/".to_string());
    }
    rest.starts_with('/').then(|| rest.to_string())
}

/// 拼接前缀与局部路径;尾部的 `/` 归一化掉(`/api` + `/` = `/api`)。
fn join_path(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return if prefix.is_empty() {
            "/".to_string()
        } else {
            prefix.to_string()
        };
    }
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if prefix.is_empty() {
        return path;
    }
    format!("{prefix}{path}")
}

/// 把 `routes::public::router` 解析成 (`…/routes/public/mod.rs`, `router`)。
///
/// Rust 表达式里的路径按**当前模块**解析(`routes/public/mod.rs` 里的
/// `posts::router()` 指 `routes::public::posts::router`),所以基准是挂载文件所在
/// 的模块目录;`crate::`/`self::`/`super::` 与"首段是 crate 名"这三种写法分别处理。
/// 哪种解释都找不到文件就不解析——不猜。
fn resolve_target(mount: &Mount, files: &BTreeSet<String>) -> Option<(String, String)> {
    let raw: Vec<&str> = mount
        .target
        .split("::")
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    let (first, rest) = raw.split_first()?;
    let module_dir = module_dir(&mount.file)?.to_string();
    let mut interpretations: Vec<(String, Vec<&str>)> = vec![(module_dir.clone(), raw.clone())];
    match *first {
        "crate" => interpretations.insert(0, (src_root(&mount.file)?.to_string(), rest.to_vec())),
        "self" => interpretations.insert(0, (module_dir.clone(), rest.to_vec())),
        "super" => {
            let mut base = module_dir.clone();
            let mut index = 0usize;
            while raw.get(index) == Some(&"super") {
                base = base.rsplit_once('/')?.0.to_string();
                index += 1;
            }
            interpretations.insert(0, (base, raw[index..].to_vec()));
        }
        _ => {}
    }
    if let Some(root) = crate_src_root(first, files) {
        interpretations.push((root, rest.to_vec()));
    }

    for (base, modules) in interpretations {
        let Some((function, modules)) = modules.split_last() else {
            continue;
        };
        let mut base = base;
        let mut modules = modules.to_vec();
        let mut climb = false;
        while let Some(head) = modules.first().copied() {
            match head {
                "self" => {
                    modules.remove(0);
                }
                "super" => {
                    base = base.rsplit_once('/')?.0.to_string();
                    modules.remove(0);
                    climb = true;
                }
                _ => break,
            }
        }
        let _ = climb;
        let candidates = if modules.is_empty() {
            vec![format!("{base}/lib.rs"), format!("{base}/main.rs")]
        } else {
            let dir = format!("{base}/{}", modules.join("/"));
            vec![format!("{dir}.rs"), format!("{dir}/mod.rs")]
        };
        if let Some(target) = candidates
            .into_iter()
            .find(|candidate| files.contains(candidate))
        {
            return Some((target, (*function).to_string()));
        }
    }
    None
}

/// 文件所在模块的目录:`a/b/mod.rs` → `a/b`,`a/lib.rs` → `a`。
fn module_dir(file: &str) -> Option<&str> {
    file.rsplit_once('/').map(|(dir, _)| dir)
}

/// crate 名 → 它的 `src` 根目录(按常见布局找,必须真的存在文件)。
fn crate_src_root(name: &str, files: &BTreeSet<String>) -> Option<String> {
    let hyphenated = name.replace('_', "-");
    [
        format!("crates/{name}/src"),
        format!("crates/{hyphenated}/src"),
        format!("{name}/src"),
        format!("{hyphenated}/src"),
    ]
    .into_iter()
    .find(|candidate| {
        files
            .iter()
            .any(|file| file.starts_with(&format!("{candidate}/")))
    })
}

/// 文件所属 crate 的 `src` 根目录(没有则 None)。
fn src_root(file: &str) -> Option<&str> {
    if let Some(index) = file.rfind("/src/") {
        return Some(&file[..index + "/src".len()]);
    }
    file.starts_with("src/").then_some("src")
}
#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|value| (*value).to_string()).collect()
    }

    fn table(pairs: &[(&str, &str, &str)]) -> MountTable {
        let mut table = MountTable::default();
        for (file, function, prefix) in pairs {
            table
                .entries
                .entry(((*file).to_string(), (*function).to_string()))
                .or_default()
                .insert(Some((*prefix).to_string()));
        }
        table
    }

    fn function(id: &str, file: &str, line: u32, end_line: u32) -> Node {
        Node {
            id: id.to_string(),
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind: NodeKind::Function,
            file: file.to_string(),
            line,
            end_line,
            signature: None,
            language: Some("rust".to_string()),
            doc: None,
            deprecated: false,
        }
    }

    fn endpoint(id: &str, file: &str, line: u32) -> Node {
        canonical_node(NodeKind::ApiEndpoint, id, file, line, None).expect("endpoint node")
    }

    fn fragment(
        path: &str,
        function_name: &str,
        endpoint_id: &str,
        line: u32,
    ) -> crate::extract::FileFragment {
        let owner = format!("{path}::{function_name}");
        crate::extract::FileFragment {
            nodes: vec![
                function(&owner, path, 1, 10),
                endpoint(endpoint_id, path, line),
            ],
            edges: vec![karta_model::graph::Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: endpoint_id.to_string(),
                dst: owner.clone(),
                relation: karta_model::graph::Relation::HandledBy,
                confidence: karta_model::graph::Confidence::Extracted,
                file: Some(path.to_string()),
                line,
            }],
            ..crate::extract::FileFragment::default()
        }
    }

    #[test]
    fn two_routers_sharing_a_local_path_stay_separate() {
        // 两个文件各自注册 `/posts`:必须先按文件加前缀再合并,否则只剩一个节点。
        let current = table(&[
            ("crates/a/src/routes/public/mod.rs", "router", "/api"),
            (
                "crates/a/src/routes/console/mod.rs",
                "router",
                "/apis/console",
            ),
        ]);
        let mut public = fragment(
            "crates/a/src/routes/public/mod.rs",
            "router",
            "endpoint:http:GET:/posts",
            5,
        );
        let mut console = fragment(
            "crates/a/src/routes/console/mod.rs",
            "router",
            "endpoint:http:GET:/posts",
            4,
        );
        let stats = apply_fragment(&mut public, &MountTable::default(), &current);
        assert_eq!(stats.rewritten, 1);
        apply_fragment(&mut console, &MountTable::default(), &current);
        let public_id = public
            .nodes
            .iter()
            .find(|node| node.kind == NodeKind::ApiEndpoint)
            .map(|node| node.id.clone());
        let console_id = console
            .nodes
            .iter()
            .find(|node| node.kind == NodeKind::ApiEndpoint)
            .map(|node| node.id.clone());
        assert_eq!(public_id.as_deref(), Some("endpoint:http:GET:/api/posts"));
        assert_eq!(
            console_id.as_deref(),
            Some("endpoint:http:GET:/apis/console/posts")
        );
        // handled_by 边跟着端点改 ID。
        assert!(public.edges.iter().any(|edge| edge.relation
            == karta_model::graph::Relation::HandledBy
            && edge.src == "endpoint:http:GET:/api/posts"));
    }

    #[test]
    fn unmounted_router_keeps_its_local_path() {
        let mut frag = fragment(
            "crates/a/src/routes/root.rs",
            "router",
            "endpoint:http:GET:/health",
            2,
        );
        let stats = apply_fragment(&mut frag, &MountTable::default(), &MountTable::default());
        assert_eq!(stats.rewritten, 0);
        assert!(
            frag.nodes
                .iter()
                .any(|node| node.id == "endpoint:http:GET:/health")
        );
    }

    #[test]
    fn dynamic_prefix_is_not_guessed() {
        let mut current = MountTable::default();
        current
            .entries
            .entry((
                "crates/a/src/routes/public/mod.rs".to_string(),
                "router".to_string(),
            ))
            .or_default()
            .insert(None);
        let mut frag = fragment(
            "crates/a/src/routes/public/mod.rs",
            "router",
            "endpoint:http:GET:/posts",
            5,
        );
        let stats = apply_fragment(&mut frag, &MountTable::default(), &current);
        assert_eq!(stats.unknown, 1);
        assert!(
            frag.nodes
                .iter()
                .any(|node| node.id == "endpoint:http:GET:/posts")
        );
    }

    #[test]
    fn applying_twice_is_idempotent() {
        // 增量重建会对着已经带前缀的旧节点再跑一遍:剥旧 + 加新必须收敛。
        let current = table(&[("crates/a/src/routes/public/mod.rs", "router", "/api")]);
        let mut frag = fragment(
            "crates/a/src/routes/public/mod.rs",
            "router",
            "endpoint:http:GET:/posts",
            5,
        );
        apply_fragment(&mut frag, &MountTable::default(), &current);
        apply_fragment(&mut frag, &current, &current);
        let ids: Vec<&str> = frag
            .nodes
            .iter()
            .filter(|node| node.kind == NodeKind::ApiEndpoint)
            .map(|node| node.id.as_str())
            .collect();
        assert_eq!(ids, ["endpoint:http:GET:/api/posts"]);
    }

    #[test]
    fn prefix_change_rewrites_reused_prefixed_endpoints() {
        // 增量重建:router 文件没变(节点已带旧前缀),挂载点从 /api 改成 /v2。
        let previous = table(&[("crates/a/src/routes/public/mod.rs", "router", "/api")]);
        let current = table(&[("crates/a/src/routes/public/mod.rs", "router", "/v2")]);
        let mut frag = fragment(
            "crates/a/src/routes/public/mod.rs",
            "router",
            "endpoint:http:GET:/api/posts",
            5,
        );
        apply_fragment(&mut frag, &previous, &current);
        let ids: Vec<&str> = frag
            .nodes
            .iter()
            .filter(|node| node.kind == NodeKind::ApiEndpoint)
            .map(|node| node.id.as_str())
            .collect();
        assert_eq!(ids, ["endpoint:http:GET:/v2/posts"]);
    }

    #[test]
    fn unresolved_target_is_reported_not_guessed() {
        let file_set = files(&["crates/a/src/lib.rs"]);
        let mounts = vec![Mount {
            prefix: Some("/api".into()),
            parent: Some("app".into()),
            target: "routes::missing::router".into(),
            file: "crates/a/src/lib.rs".into(),
            line: 3,
        }];
        let (_, table, warnings) = collect(
            &mounts,
            &std::collections::BTreeMap::new(),
            &HashSet::new(),
            &file_set,
        );
        assert!(table.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("解析不到具体函数"));
    }

    #[test]
    fn resolves_module_path_to_file_and_function() {
        let files = files(&[
            "crates/a/src/lib.rs",
            "crates/a/src/routes/mod.rs",
            "crates/a/src/routes/public/mod.rs",
        ]);
        let mount = Mount {
            prefix: Some("/api".into()),
            parent: Some("app".into()),
            target: "routes::public::router".into(),
            file: "crates/a/src/lib.rs".into(),
            line: 7,
        };
        assert_eq!(
            resolve_target(&mount, &files),
            Some(("crates/a/src/routes/public/mod.rs".into(), "router".into()))
        );
    }
}
