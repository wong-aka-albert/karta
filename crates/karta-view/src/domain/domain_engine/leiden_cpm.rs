//! 确定性 Leiden（CPM）无监督兜底聚类。
//!
//! 本文件包含:
//! - `leiden_cpm`:对外唯一入口,把融合亲和矩阵无向化后只对生产文件做 CPM 聚类;
//! - `LevelGraph`:原始层与聚合层共用的无向加权图,记录邻接、自环与所含原始文件;
//! - `fuse_undirected` / `sanitize_gamma` / `cpm_move_gain`:输入预处理与迁移收益;
//! - `local_moving` / `refine` / `aggregate`:Leiden 的三段确定性算子;
//! - `repair_connectivity`:连通性不变量的兜底拆分与重编号。
//!
//! 目标函数是 CPM(Constant Potts Model):`H = Σ_c (e_c - γ·n_c(n_c-1)/2)`,
//! 其中 `e_c` 是社区内部融合权重(每条无向边只计一次)、`n_c` 是社区内原始文件数。
//! 相比模块度,CPM 不会在大仓吞并小业务域、也不会在小仓过度碎裂。
//!
//! 确定性约定:
//! - 输入只依赖 `SparseMatrix` 每行 `BTreeMap` 的键序,节点与边一律按下标升序处理,
//!   因此调用方以任意插入顺序构造矩阵都得到同一结果;
//! - 局部移动按节点下标升序推进,收益相同时选「社区最小成员下标」更小的目标;
//! - 输出社区 ID 按社区内最小文件下标升序重编号。
//!
//! 连通性不变量:每个输出社区在原始正权融合图上必须连通。Leiden 的细化阶段只允许
//! 单点社区并入有边相连的相邻社区,聚合图节点因此始终是一块连通子图;最后再用
//! `repair_connectivity` 兜底拆分(只拆不并,CPM 目标只会因此变好)。

use std::collections::{BTreeMap, BTreeSet};

use super::types::SparseMatrix;

/// CPM 分辨率缺失或非法时使用的默认值,与 `DiscoveryConfig::leiden_gamma` 默认值一致。
const DEFAULT_GAMMA: f64 = 0.05;
/// 收益比较容差:差值小于该值视为平局,交给最小成员下标裁决。
const GAIN_EPS: f64 = 1e-12;
/// 单层局部移动的最大轮数;正常图 2–5 轮收敛,该上限只防浮点抖动导致的死循环。
const MAX_LOCAL_PASSES: usize = 64;
/// 聚合迭代的最大层数。
const MAX_AGGREGATION_ROUNDS: usize = 32;

/// 在融合无向亲和图上对生产文件做确定性 Leiden CPM 聚类。
///
/// - `matrix`:已融合的行稀疏亲和矩阵(行下标即稳定文件字典下标);
/// - `eligible`:生产文件掩码,`false` 的文件不参与聚类并输出 `None`;
/// - `gamma`:CPM 分辨率,越大社区越小;非有限值回落到 `0.05`,负值按 `0` 处理。
///
/// 返回与 `matrix.len()` 等长的社区 ID 列表:生产文件为 `Some(id)`,非生产文件为
/// `None`。社区 ID 按社区内最小文件下标升序重编号。没有正权连边的孤立生产文件
/// 会单独成社区,由主引擎再决定是否归入 `Unassigned`。
pub(crate) fn leiden_cpm(
    matrix: &SparseMatrix,
    eligible: &[bool],
    gamma: f64,
) -> Vec<Option<usize>> {
    let mut output: Vec<Option<usize>> = vec![None; matrix.len()];
    // 1. 只保留 eligible 生产文件,建立稳定稠密字典:file_to_dense ↔ dense_to_file。
    let mut dense_to_file: Vec<usize> = Vec::new();
    let mut file_to_dense: Vec<Option<usize>> = vec![None; matrix.len()];
    for file in 0..matrix.len() {
        if !eligible.get(file).copied().unwrap_or(false) {
            continue;
        }
        if let Some(slot) = file_to_dense.get_mut(file) {
            *slot = Some(dense_to_file.len());
        }
        dense_to_file.push(file);
    }
    if dense_to_file.is_empty() {
        return output;
    }
    // 2. 融合矩阵无向化;自环、非有限值与非正权重一律丢弃。
    let fused = fuse_undirected(matrix, &file_to_dense, dense_to_file.len());
    let gamma = sanitize_gamma(gamma);
    // 3. Leiden 迭代:局部移动 → 连通细化 → 聚合,直到当前层不再有改进。
    let assignment = leiden(LevelGraph::base(fused.clone()), gamma);
    // 4. 连通性兜底拆分,并按社区最小文件下标重编号。
    let repaired = repair_connectivity(&fused, &assignment);
    for (dense, &community) in repaired.iter().enumerate() {
        if let Some(&file) = dense_to_file.get(dense)
            && let Some(slot) = output.get_mut(file)
        {
            *slot = Some(community);
        }
    }
    output
}

/// 把双向融合矩阵对称化为无向正权图。
///
/// 一对亲和取两个方向的**均值**:结构通道本身按正向 1.0 / 反向 0.6 写入,共变通道
/// 双向对称,若简单相加会把同一对亲和重复计数。均值让融合权重与单条亲和保持同量纲,
/// 只记录了一个方向时等价于对面补 0 后取均值。
fn fuse_undirected(
    matrix: &SparseMatrix,
    file_to_dense: &[Option<usize>],
    dense_count: usize,
) -> Vec<BTreeMap<usize, f64>> {
    // 用有序 (小, 大) 键累加两个方向的权重,保证与插入顺序无关。
    let mut sums: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for (src, row) in matrix.iter().enumerate() {
        let Some(Some(dense_src)) = file_to_dense.get(src) else {
            continue;
        };
        for (&dst, &weight) in row {
            if src == dst || !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            let Some(Some(dense_dst)) = file_to_dense.get(dst) else {
                continue;
            };
            let key = if dense_src < dense_dst {
                (*dense_src, *dense_dst)
            } else {
                (*dense_dst, *dense_src)
            };
            *sums.entry(key).or_insert(0.0) += weight;
        }
    }
    let mut fused: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); dense_count];
    for ((a, b), total) in sums {
        let weight = total / 2.0;
        if weight <= 0.0 {
            continue;
        }
        if let Some(row) = fused.get_mut(a) {
            row.insert(b, weight);
        }
        if let Some(row) = fused.get_mut(b) {
            row.insert(a, weight);
        }
    }
    fused
}

/// 归一化 CPM 分辨率:非有限值回落到默认值,负值按 0 处理。
///
/// `gamma = 0` 时惩罚项消失,CPM 退化为最大化社区内部权重之和,同一连通分量会被
/// 合并成一个社区;该行为由调用方的配置夹紧负责,这里只保证算法不产生 NaN。
fn sanitize_gamma(gamma: f64) -> f64 {
    if !gamma.is_finite() {
        return DEFAULT_GAMMA;
    }
    gamma.max(0.0)
}

/// 单点迁移收益 `ΔH = k_B - k_A - γ·s·(n_B - n_A + s)`。
///
/// `k_A` / `k_B` 是节点连向原社区 / 目标社区的权重和(不含自环),`s` 是节点代表的
/// 原始文件数,`n_A` / `n_B` 是两个社区当前的原始文件数。节点的自环与自身节点间的
/// `s(s-1)/2` 惩罚项在迁移前后都落在「节点所在社区」内,因此在差值里天然抵消。
fn cpm_move_gain(
    link_target: f64,
    link_current: f64,
    node_size: usize,
    target_size: usize,
    current_size: usize,
    gamma: f64,
) -> f64 {
    let scale = node_size as f64;
    link_target - link_current - gamma * scale * (target_size as f64 - current_size as f64 + scale)
}

/// 某一聚合层的无向加权图。
///
/// 邻接行是 `BTreeMap`,对角线保存自环(聚合节点内部边权和);`originals` 记录每个
/// 聚合节点包含的稠密原始下标。节点 ID 按「所含原始文件最小下标」升序连续分配,
/// 因此比较社区最小成员节点 ID 就等价于比较社区最小原始文件下标。
struct LevelGraph {
    /// 行稀疏无向邻接;对称写入,自环在对角线上。
    adjacency: Vec<BTreeMap<usize, f64>>,
    /// 每个聚合节点包含的稠密原始下标(升序)。
    originals: Vec<Vec<usize>>,
}

impl LevelGraph {
    /// 由稠密融合图构造最底层:每个文件自成一个聚合节点。
    fn base(adjacency: Vec<BTreeMap<usize, f64>>) -> Self {
        let count = adjacency.len();
        let originals = (0..count).map(|node| vec![node]).collect();
        Self {
            adjacency,
            originals,
        }
    }

    /// 聚合节点个数。
    fn len(&self) -> usize {
        self.adjacency.len()
    }

    /// 聚合节点代表的原始文件数,即 CPM 惩罚项里的节点规模。
    fn node_size(&self, node: usize) -> usize {
        self.originals.get(node).map_or(0, Vec::len)
    }
}

/// 逐层执行「局部移动 → 细化 → 聚合」,返回稠密节点到社区 ID 的映射。
///
/// 每层先用局部移动把当前层的分区优化到局部最优;仍有改进时,在当前社区内部做
/// 连通细化并以细化结果为顶点聚合,再把分区投影到聚合图上继续。终止条件为局部
/// 移动不再提升 CPM 目标(或达到聚合层数上限)。
fn leiden(base: LevelGraph, gamma: f64) -> Vec<usize> {
    let base_count = base.len();
    let mut graph = base;
    let mut partition: Vec<usize> = (0..graph.len()).collect();
    let mut rounds = 0;
    loop {
        let before = cpm_quality(&graph, &partition, gamma);
        local_moving(&graph, &mut partition, gamma);
        let after = cpm_quality(&graph, &partition, gamma);
        if after <= before + GAIN_EPS || rounds >= MAX_AGGREGATION_ROUNDS || graph.len() <= 1 {
            break;
        }
        // 细化保证每个聚合节点都是当前层图上的连通子图。
        let mut refined = refine(&graph, &partition, gamma);
        let refined_count = canonicalize(&mut refined);
        let (next_graph, next_partition) = aggregate(&graph, &refined, &partition, refined_count);
        graph = next_graph;
        partition = next_partition;
        rounds += 1;
    }
    // 把最后一层的分区展开回原始稠密节点。
    let mut assignment: Vec<usize> = vec![0; base_count];
    for (node, &community) in partition.iter().enumerate() {
        if let Some(list) = graph.originals.get(node) {
            for &original in list {
                if let Some(slot) = assignment.get_mut(original) {
                    *slot = community;
                }
            }
        }
    }
    assignment
}

/// 计算 CPM 目标值 `Σ_c (e_c - γ·n_c(n_c-1)/2)`;每条无向边只统计一次。
fn cpm_quality(graph: &LevelGraph, partition: &[usize], gamma: f64) -> f64 {
    let mut edges: BTreeMap<usize, f64> = BTreeMap::new();
    let mut sizes: BTreeMap<usize, f64> = BTreeMap::new();
    for (node, &community) in partition.iter().enumerate() {
        *sizes.entry(community).or_insert(0.0) += graph.node_size(node) as f64;
        let Some(row) = graph.adjacency.get(node) else {
            continue;
        };
        for (&target, &weight) in row {
            if target < node || partition.get(target).copied() != Some(community) {
                continue;
            }
            *edges.entry(community).or_insert(0.0) += weight;
        }
    }
    edges
        .iter()
        .map(|(community, weight)| {
            let size = sizes.get(community).copied().unwrap_or(0.0);
            weight - gamma * size * (size - 1.0) / 2.0
        })
        .sum()
}

/// 把任意社区 ID 压缩成按「社区最小成员节点下标」升序排列的 0..k 连续 ID。
fn canonicalize(partition: &mut [usize]) -> usize {
    let mut mapping: BTreeMap<usize, usize> = BTreeMap::new();
    for community in partition.iter_mut() {
        let next = mapping.len();
        let mapped = *mapping.entry(*community).or_insert(next);
        *community = mapped;
    }
    mapping.len()
}

/// 确定性局部移动:按节点下标升序逐点尝试迁往收益最高的相邻社区(或空白新社区)。
///
/// 只有收益严格大于 [`GAIN_EPS`] 才迁移,因此 CPM 目标单调上升,不会在平局间来回
/// 摆动;平局时选择最小成员下标更小的社区。社区成员用 `BTreeSet` 维护,使「最小
/// 成员下标」可以精确得到,而不是近似跟踪。
fn local_moving(graph: &LevelGraph, partition: &mut [usize], gamma: f64) {
    let count = graph.len();
    if count == 0 {
        return;
    }
    let community_count = canonicalize(partition);
    let mut community_of: Vec<usize> = partition.to_vec();
    let mut members: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); community_count];
    let mut sizes: Vec<usize> = vec![0; community_count];
    for node in 0..count {
        let Some(&community) = community_of.get(node) else {
            continue;
        };
        if let Some(set) = members.get_mut(community) {
            set.insert(node);
        }
        if let Some(size) = sizes.get_mut(community) {
            *size += graph.node_size(node);
        }
    }
    // 空社区 ID 按从小到大复用,避免成员表随迁移次数无限增长。
    let mut free: BTreeSet<usize> = BTreeSet::new();
    for _pass in 0..MAX_LOCAL_PASSES {
        let mut moved = false;
        for node in 0..count {
            let Some(&current) = community_of.get(node) else {
                continue;
            };
            let node_size = graph.node_size(node);
            let current_size = sizes.get(current).copied().unwrap_or(0);
            // 邻居按目标社区聚合权重;行本身有序,累加顺序与调用方插入顺序无关。
            let mut links: BTreeMap<usize, f64> = BTreeMap::new();
            if let Some(row) = graph.adjacency.get(node) {
                for (&target, &weight) in row {
                    if target == node {
                        continue;
                    }
                    let Some(&target_community) = community_of.get(target) else {
                        continue;
                    };
                    *links.entry(target_community).or_insert(0.0) += weight;
                }
            }
            let link_current = links.get(&current).copied().unwrap_or(0.0);
            // 候选一:留在原地(收益 0)。
            let mut best_target = current;
            let mut best_gain = 0.0;
            let mut best_first = members
                .get(current)
                .and_then(BTreeSet::first)
                .copied()
                .unwrap_or(usize::MAX);
            // 候选二:并入相邻社区。
            for (&candidate, &link) in &links {
                if candidate == current {
                    continue;
                }
                let candidate_size = sizes.get(candidate).copied().unwrap_or(0);
                if candidate_size == 0 {
                    continue;
                }
                let gain = cpm_move_gain(
                    link,
                    link_current,
                    node_size,
                    candidate_size,
                    current_size,
                    gamma,
                );
                if gain <= GAIN_EPS {
                    continue;
                }
                let first = members
                    .get(candidate)
                    .and_then(BTreeSet::first)
                    .copied()
                    .unwrap_or(usize::MAX);
                if gain > best_gain + GAIN_EPS
                    || (gain >= best_gain - GAIN_EPS && first < best_first)
                {
                    best_target = candidate;
                    best_gain = gain;
                    best_first = first;
                }
            }
            // 候选三:独立成新的空社区(脱离弱连接社区);其最小成员就是当前节点。
            let empty_gain = cpm_move_gain(0.0, link_current, node_size, 0, current_size, gamma);
            if empty_gain > GAIN_EPS
                && (empty_gain > best_gain + GAIN_EPS
                    || (empty_gain >= best_gain - GAIN_EPS && node < best_first))
            {
                // 先用 usize::MAX 占位,真正迁移时再分配空社区 ID。
                best_target = usize::MAX;
            }
            if best_target == current {
                continue;
            }
            let target = if best_target == usize::MAX {
                match free.pop_first() {
                    Some(id) => id,
                    None => {
                        let id = members.len();
                        members.push(BTreeSet::new());
                        sizes.push(0);
                        id
                    }
                }
            } else {
                best_target
            };
            // 先移出旧社区,再并入目标社区。
            if let Some(set) = members.get_mut(current) {
                set.remove(&node);
            }
            if let Some(size) = sizes.get_mut(current) {
                *size = size.saturating_sub(node_size);
            }
            if members.get(current).is_some_and(BTreeSet::is_empty) {
                free.insert(current);
            }
            if let Some(set) = members.get_mut(target) {
                set.insert(node);
            }
            if let Some(size) = sizes.get_mut(target) {
                *size += node_size;
            }
            if let Some(slot) = community_of.get_mut(node) {
                *slot = target;
            }
            moved = true;
        }
        if !moved {
            break;
        }
    }
    partition.copy_from_slice(&community_of);
}

/// Leiden 细化:在每个局部移动社区内部,从单点社区出发,只把「仍是单点」的节点并入
/// 有边相连的相邻社区,保证每个细化社区在当前层图上连通。
///
/// 只允许单点社区迁移,是 Leiden 与 Louvain 的关键差异:已被吸收的社区不再整体
/// 移动,因此不会出现「合并后又断开」的伪社区。
fn refine(graph: &LevelGraph, partition: &[usize], gamma: f64) -> Vec<usize> {
    let count = graph.len();
    let mut refined: Vec<usize> = (0..count).collect();
    let mut members: Vec<BTreeSet<usize>> = (0..count).map(|node| BTreeSet::from([node])).collect();
    let mut sizes: Vec<usize> = (0..count).map(|node| graph.node_size(node)).collect();
    for node in 0..count {
        let Some(&current) = refined.get(node) else {
            continue;
        };
        if members.get(current).map_or(0, BTreeSet::len) != 1 {
            continue;
        }
        let Some(&community) = partition.get(node) else {
            continue;
        };
        let node_size = graph.node_size(node);
        let mut links: BTreeMap<usize, f64> = BTreeMap::new();
        if let Some(row) = graph.adjacency.get(node) {
            for (&target, &weight) in row {
                if target == node || partition.get(target).copied() != Some(community) {
                    continue;
                }
                let Some(&target_refined) = refined.get(target) else {
                    continue;
                };
                *links.entry(target_refined).or_insert(0.0) += weight;
            }
        }
        // 当前社区是单点:n_A = s,ΔH = k_B - γ·s·n_B。
        let mut best = current;
        let mut best_gain = 0.0;
        let mut best_first = node;
        for (&candidate, &link) in &links {
            if candidate == current {
                continue;
            }
            let candidate_size = sizes.get(candidate).copied().unwrap_or(0);
            if candidate_size == 0 {
                continue;
            }
            let gain = cpm_move_gain(link, 0.0, node_size, candidate_size, node_size, gamma);
            if gain <= GAIN_EPS {
                continue;
            }
            let first = members
                .get(candidate)
                .and_then(BTreeSet::first)
                .copied()
                .unwrap_or(usize::MAX);
            if gain > best_gain + GAIN_EPS || (gain >= best_gain - GAIN_EPS && first < best_first) {
                best = candidate;
                best_gain = gain;
                best_first = first;
            }
        }
        if best == current {
            continue;
        }
        if let Some(set) = members.get_mut(current) {
            set.remove(&node);
        }
        if let Some(size) = sizes.get_mut(current) {
            *size = 0;
        }
        if let Some(set) = members.get_mut(best) {
            set.insert(node);
        }
        if let Some(size) = sizes.get_mut(best) {
            *size += node_size;
        }
        if let Some(slot) = refined.get_mut(node) {
            *slot = best;
        }
    }
    refined
}

/// 以细化分区为顶点构造聚合图,并把当前层分区投影到聚合节点上。
///
/// 同一细化社区内部的边累加成自环(下一层计算 `e_c` 时仍然只算一次),跨社区的边
/// 双向累加。`refined` 已完成 `canonicalize`,所以聚合节点 ID 仍按最小原始下标升序。
fn aggregate(
    graph: &LevelGraph,
    refined: &[usize],
    partition: &[usize],
    refined_count: usize,
) -> (LevelGraph, Vec<usize>) {
    let mut adjacency: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); refined_count];
    let mut originals: Vec<Vec<usize>> = vec![Vec::new(); refined_count];
    let mut projected: Vec<Option<usize>> = vec![None; refined_count];
    for node in 0..graph.len() {
        let Some(&target) = refined.get(node) else {
            continue;
        };
        if target >= refined_count {
            continue;
        }
        if let Some(list) = originals.get_mut(target)
            && let Some(source) = graph.originals.get(node)
        {
            list.extend_from_slice(source);
        }
        if let Some(slot) = projected.get_mut(target)
            && slot.is_none()
        {
            *slot = Some(partition.get(node).copied().unwrap_or(0));
        }
        let Some(row) = graph.adjacency.get(node) else {
            continue;
        };
        for (&other, &weight) in row {
            // 邻接对称写入,只在小端点上处理一次。
            if other < node {
                continue;
            }
            let Some(&other_target) = refined.get(other) else {
                continue;
            };
            if other_target >= refined_count {
                continue;
            }
            if other_target == target {
                if let Some(entry) = adjacency.get_mut(target) {
                    *entry.entry(target).or_insert(0.0) += weight;
                }
                continue;
            }
            if let Some(entry) = adjacency.get_mut(target) {
                *entry.entry(other_target).or_insert(0.0) += weight;
            }
            if let Some(entry) = adjacency.get_mut(other_target) {
                *entry.entry(target).or_insert(0.0) += weight;
            }
        }
    }
    let projected: Vec<usize> = projected
        .into_iter()
        .map(|slot| slot.unwrap_or(0))
        .collect();
    (
        LevelGraph {
            adjacency,
            originals,
        },
        projected,
    )
}

/// 连通性不变量兜底:把每个社区按原始融合图里的连通分量拆开,并按最小成员下标重编号。
///
/// 拆分不会减少社区内部边权和,只会降低 `γ·n_c(n_c-1)/2` 惩罚,因此 CPM 目标只会
/// 因此变好;社区 ID 按各分量最小节点下标升序分配。`assignment` 的值只用于判定
/// 「是否同一社区」,不要求连续。
fn repair_connectivity(adjacency: &[BTreeMap<usize, f64>], assignment: &[usize]) -> Vec<usize> {
    let count = adjacency.len();
    let mut result: Vec<usize> = vec![usize::MAX; count];
    let mut next = 0usize;
    for start in 0..count {
        if result.get(start).copied() != Some(usize::MAX) {
            continue;
        }
        let community = assignment.get(start).copied().unwrap_or(0);
        let id = next;
        next += 1;
        // 从社区内最小未访问节点出发,沿同社区正权边遍历整个连通分量。
        if let Some(slot) = result.get_mut(start) {
            *slot = id;
        }
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            let Some(row) = adjacency.get(node) else {
                continue;
            };
            for (&target, &weight) in row {
                if weight <= 0.0 || assignment.get(target).copied() != Some(community) {
                    continue;
                }
                if result.get(target).copied() != Some(usize::MAX) {
                    continue;
                }
                if let Some(slot) = result.get_mut(target) {
                    *slot = id;
                }
                stack.push(target);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 以无向边(每条写两个方向)构造对称融合矩阵,模拟共变 / 结构通道的双向写入。
    fn symmetric(edges: &[(usize, usize, f64)], count: usize) -> SparseMatrix {
        let mut matrix: SparseMatrix = vec![BTreeMap::new(); count];
        for &(a, b, weight) in edges {
            if let Some(row) = matrix.get_mut(a) {
                row.insert(b, weight);
            }
            if let Some(row) = matrix.get_mut(b) {
                row.insert(a, weight);
            }
        }
        matrix
    }

    /// 把结果压缩成「社区 ID → 文件下标列表」,便于断言分组。
    fn groups(result: &[Option<usize>]) -> BTreeMap<usize, Vec<usize>> {
        let mut map: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, community) in result.iter().enumerate() {
            if let Some(community) = community {
                map.entry(*community).or_default().push(index);
            }
        }
        map
    }

    /// 断言每个社区在给定的原始正权融合图上都是单个连通分量。
    fn assert_connected(matrix: &SparseMatrix, result: &[Option<usize>]) {
        for (community, nodes) in groups(result) {
            let Some(&root) = nodes.first() else {
                continue;
            };
            let mut seen: BTreeSet<usize> = BTreeSet::new();
            seen.insert(root);
            let mut stack = vec![root];
            while let Some(node) = stack.pop() {
                let mut neighbors: BTreeSet<usize> = BTreeSet::new();
                if let Some(row) = matrix.get(node) {
                    for (&target, &weight) in row {
                        if weight > 0.0 {
                            neighbors.insert(target);
                        }
                    }
                }
                for (src, row) in matrix.iter().enumerate() {
                    if row.get(&node).is_some_and(|weight| *weight > 0.0) {
                        neighbors.insert(src);
                    }
                }
                for target in neighbors {
                    if result.get(target).copied().flatten() == Some(community)
                        && seen.insert(target)
                    {
                        stack.push(target);
                    }
                }
            }
            assert_eq!(
                seen.len(),
                nodes.len(),
                "社区 {community} 在融合图上不连通: {nodes:?}"
            );
        }
    }

    /// 两个三角形只由一条弱边相连:CPM 必须保持两个社区,不能合并。
    #[test]
    fn two_dense_communities_stay_separate() {
        let matrix = symmetric(
            &[
                (0, 1, 1.0),
                (1, 2, 1.0),
                (0, 2, 1.0),
                (3, 4, 1.0),
                (4, 5, 1.0),
                (3, 5, 1.0),
                (2, 3, 0.05),
            ],
            6,
        );
        let result = leiden_cpm(&matrix, &[true; 6], 0.5);
        assert_eq!(
            result,
            vec![Some(0), Some(0), Some(0), Some(1), Some(1), Some(1)]
        );
        assert_eq!(groups(&result).len(), 2);
        assert_connected(&matrix, &result);
    }

    /// 同一张图:低分辨率把两个社团并成一个,高分辨率把它们拆开。
    #[test]
    fn gamma_controls_resolution() {
        let matrix = symmetric(
            &[
                (0, 1, 1.0),
                (1, 2, 1.0),
                (0, 2, 1.0),
                (3, 4, 1.0),
                (4, 5, 1.0),
                (3, 5, 1.0),
                (2, 3, 1.0),
            ],
            6,
        );
        let coarse = leiden_cpm(&matrix, &[true; 6], 0.05);
        assert_eq!(groups(&coarse).len(), 1, "低 gamma 应合并: {coarse:?}");
        let fine = leiden_cpm(&matrix, &[true; 6], 0.5);
        assert_eq!(groups(&fine).len(), 2, "高 gamma 应拆分: {fine:?}");
        assert_connected(&matrix, &coarse);
        assert_connected(&matrix, &fine);
    }

    /// 一对亲和取两方向均值:单向 2.0 与双向各 1.0 必须得到完全相同的融合与分区。
    #[test]
    fn mean_fusion_is_direction_invariant() {
        let mut one_way: SparseMatrix = vec![BTreeMap::new(); 2];
        if let Some(row) = one_way.get_mut(0) {
            row.insert(1, 2.0);
        }
        let two_way = symmetric(&[(0, 1, 1.0)], 2);
        let from_one = leiden_cpm(&one_way, &[true, true], 0.3);
        let from_two = leiden_cpm(&two_way, &[true, true], 0.3);
        assert_eq!(from_one, from_two);
        assert_eq!(from_one, vec![Some(0), Some(0)]);
    }

    /// 输入边顺序与行内键插入顺序都不影响结果(BTreeMap 键序天然稳定)。
    #[test]
    fn input_order_does_not_change_partition() {
        let edges = [
            (0, 1, 1.0),
            (1, 2, 1.0),
            (0, 2, 1.0),
            (2, 3, 0.3),
            (3, 4, 1.0),
            (4, 5, 1.0),
            (3, 5, 1.0),
            (5, 6, 0.4),
            (6, 7, 1.0),
            (7, 8, 1.0),
            (6, 8, 1.0),
        ];
        let forward = symmetric(&edges, 9);
        let mut reversed_edges = edges.to_vec();
        reversed_edges.reverse();
        let reversed = symmetric(&reversed_edges, 9);
        // 同一批边,但每行按目标下标降序插入。
        let mut descending: SparseMatrix = vec![BTreeMap::new(); 9];
        for &(a, b, weight) in edges.iter().rev() {
            if let Some(row) = descending.get_mut(a) {
                row.insert(b, weight);
            }
            if let Some(row) = descending.get_mut(b) {
                row.insert(a, weight);
            }
        }
        let first = leiden_cpm(&forward, &[true; 9], 0.2);
        assert_eq!(first, leiden_cpm(&reversed, &[true; 9], 0.2));
        assert_eq!(first, leiden_cpm(&descending, &[true; 9], 0.2));
        assert_connected(&forward, &first);
    }

    /// 非生产文件返回 None;孤立生产文件自成一个社区;eligible 较短时按 false 处理。
    #[test]
    fn ineligible_and_isolated_files() {
        let matrix = symmetric(&[(0, 1, 1.0)], 5);
        let result = leiden_cpm(&matrix, &[true, true, true, false, false], 0.5);
        assert_eq!(result.first(), Some(&Some(0)));
        assert_eq!(result.get(1), Some(&Some(0)));
        assert_eq!(result.get(2), Some(&Some(1)));
        assert_eq!(result.get(3), Some(&None));
        assert_eq!(result.get(4), Some(&None));
        // eligible 只覆盖前两个下标:其余位置按非生产处理。
        let truncated = leiden_cpm(&matrix, &[true, true], 0.5);
        assert_eq!(truncated, vec![Some(0), Some(0), None, None, None]);
    }

    /// 社区 ID 按社区最小文件下标升序重编号,而不是按发现顺序。
    #[test]
    fn community_ids_follow_minimum_file_index() {
        let matrix = symmetric(&[(2, 3, 1.0), (0, 1, 1.0)], 5);
        let result = leiden_cpm(&matrix, &[true; 5], 0.05);
        assert_eq!(result, vec![Some(0), Some(0), Some(1), Some(1), Some(2)]);
        assert_connected(&matrix, &result);
    }

    /// 兜底修复必须把「被强行放进同一社区」的多个连通块拆开并重新编号。
    #[test]
    fn connectivity_repair_splits_disconnected_communities() {
        let adjacency = symmetric(&[(0, 1, 1.0), (2, 3, 1.0)], 5);
        let assignment = vec![0, 0, 0, 0, 0];
        let repaired = repair_connectivity(&adjacency, &assignment);
        assert_eq!(repaired, vec![0, 0, 1, 1, 2]);
    }

    /// 非有限与非正权重被丢弃;空输入与全非生产输入返回全 None。
    #[test]
    fn invalid_weights_and_empty_inputs() {
        assert!(leiden_cpm(&Vec::new(), &[], 0.05).is_empty());
        let matrix = symmetric(&[(0, 1, 1.0)], 2);
        assert_eq!(leiden_cpm(&matrix, &[false, false], 0.05), vec![None, None]);
        let mut invalid: SparseMatrix = vec![BTreeMap::new(); 3];
        if let Some(row) = invalid.get_mut(0) {
            row.insert(0, 5.0); // 自环:忽略
            row.insert(1, f64::NAN);
            row.insert(2, -1.0);
            row.insert(99, 3.0); // 越界列:忽略
        }
        if let Some(row) = invalid.get_mut(1) {
            row.insert(0, f64::INFINITY);
        }
        assert_eq!(
            leiden_cpm(&invalid, &[true, true, true], 0.05),
            vec![Some(0), Some(1), Some(2)]
        );
    }

    /// 确定性伪随机图上,任意 gamma 都要满足连通性不变量,且重复运行结果一致。
    #[test]
    fn connectivity_invariant_on_pseudo_random_graph() {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize
        };
        let nodes = 14;
        let mut edges: Vec<(usize, usize, f64)> = Vec::new();
        for _ in 0..28 {
            let a = next() % nodes;
            let b = next() % nodes;
            if a == b
                || edges
                    .iter()
                    .any(|&(x, y, _)| (x, y) == (a, b) || (x, y) == (b, a))
            {
                continue;
            }
            let weight = 0.2 + (next() % 9) as f64 * 0.1;
            edges.push((a, b, weight));
        }
        let matrix = symmetric(&edges, nodes);
        for gamma in [0.0, 0.01, 0.1, 0.5, 2.0] {
            let eligible = vec![true; nodes];
            let first = leiden_cpm(&matrix, &eligible, gamma);
            let second = leiden_cpm(&matrix, &eligible, gamma);
            assert_eq!(first, second, "gamma={gamma} 结果不稳定");
            assert_connected(&matrix, &first);
            // 每个生产文件都必须被分配到某个社区。
            assert!(first.iter().all(Option::is_some), "gamma={gamma} 有 None");
        }
    }
}
