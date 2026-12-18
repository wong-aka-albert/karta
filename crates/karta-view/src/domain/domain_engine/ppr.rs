//! 三通道行归一化融合、稀疏阻尼 PPR 与 ACL 局部残差推送。
//!
//! 每个节点的候选域始终限制为 Top-4，因此传播内存为 O(4·|V|)。通道在每一行
//! 先各自归一化，再按“本行实际存在的通道”重配权重；没有 Git 时不会留下 20% 死权重。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::types::{AffinityData, PprState, SparseMatrix};
use crate::domain::shared::arch_spec::DiscoveryConfig;
use crate::domain::shared::file_graph::FileId;

const TOP_DOMAINS: usize = 4;
const CONVERGENCE_EPSILON: f64 = 1e-5;
const ACL_EPSILON: f64 = 1e-4;
const ACL_MAX_DEPTH: usize = 3;
const ACL_MAX_PUSHES: usize = 100_000;

/// 阻尼系数兜底：非有限值回落到 0.25，越界值夹到 `[0, 1]`。
fn damping(alpha: f64) -> f64 {
    if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.25
    }
}

/// 每行按有效通道归一化后融合结构、词法和共变。
pub(crate) fn fuse_channels(data: &AffinityData, config: &DiscoveryConfig) -> SparseMatrix {
    let mut fused = vec![BTreeMap::new(); data.len()];
    for node in 0..data.len() {
        let channels = [
            (&data.structural[node], config.struct_weight),
            (&data.lexical[node], config.lexical_weight),
            (&data.cochange[node], config.cochange_weight),
        ];
        let denominator: f64 = channels
            .iter()
            .filter(|(row, _)| row.values().any(|weight| *weight > 0.0))
            .map(|(_, weight)| finite_nonnegative(*weight))
            .sum();
        if denominator <= 0.0 {
            continue;
        }
        for (row, channel_weight) in channels {
            let sum: f64 = row
                .values()
                .copied()
                .filter(|weight| weight.is_finite() && *weight > 0.0)
                .sum();
            let channel_weight = finite_nonnegative(channel_weight);
            if sum <= 0.0 || channel_weight <= 0.0 {
                continue;
            }
            for (target, weight) in row {
                if !weight.is_finite() || *weight <= 0.0 {
                    continue;
                }
                let contribution = channel_weight * weight / sum / denominator;
                *fused[node].entry(*target).or_insert(0.0) += contribution;
            }
        }
        // 浮点求和顺序固定；再统一归一化可吸收三通道累加的舍入误差。
        normalize_row(&mut fused[node]);
    }
    fused
}

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn normalize_row(row: &mut BTreeMap<usize, f64>) {
    let sum: f64 = row.values().sum();
    if sum > 0.0 {
        for weight in row.values_mut() {
            *weight /= sum;
        }
    }
}

/// 全局稀疏传播。`locked` 中的节点每轮强制恢复独热种子。
pub(crate) fn propagate(
    data: &AffinityData,
    domain_ids: Vec<String>,
    seeds: Vec<BTreeMap<usize, f64>>,
    locked: Vec<Option<usize>>,
    config: &DiscoveryConfig,
    max_iterations: usize,
) -> PprState {
    let fused = fuse_channels(data, config);
    let alpha = if config.ppr_alpha.is_finite() {
        config.ppr_alpha.clamp(0.0, 1.0)
    } else {
        0.25
    };
    let mut scores = seeds
        .iter()
        .map(|seed| top_domains(seed.iter().map(|(domain, score)| (*domain, *score))))
        .collect::<Vec<_>>();
    let max_iterations = max_iterations.clamp(1, 100);
    let mut iterations = 0;
    for round in 0..max_iterations {
        let mut next = vec![BTreeMap::<usize, f64>::new(); data.len()];
        for (src, row) in fused.iter().enumerate() {
            if scores.get(src).is_none_or(Vec::is_empty) {
                continue;
            }
            for (dst, weight) in row {
                for (domain, score) in &scores[src] {
                    *next[*dst].entry(*domain as usize).or_insert(0.0) +=
                        (1.0 - alpha) * weight * score;
                }
            }
        }
        let mut max_delta = 0.0f64;
        for node in 0..data.len() {
            if let Some(domain) = locked.get(node).copied().flatten() {
                next[node].clear();
                next[node].insert(domain, 1.0);
            } else {
                for (domain, seed) in &seeds[node] {
                    *next[node].entry(*domain).or_insert(0.0) += alpha * seed;
                }
            }
            let sparse = top_domains(next[node].iter().map(|(domain, score)| (*domain, *score)));
            let previous = scores[node]
                .iter()
                .map(|(domain, score)| (*domain as usize, *score))
                .collect::<BTreeMap<_, _>>();
            let current = sparse
                .iter()
                .map(|(domain, score)| (*domain as usize, *score))
                .collect::<BTreeMap<_, _>>();
            for domain in previous.keys().chain(current.keys()) {
                max_delta = max_delta.max(
                    (previous.get(domain).copied().unwrap_or(0.0)
                        - current.get(domain).copied().unwrap_or(0.0))
                    .abs(),
                );
            }
            scores[node] = sparse;
        }
        iterations = round + 1;
        if max_delta < CONVERGENCE_EPSILON {
            break;
        }
    }
    PprState {
        files: data.files.clone(),
        domains: domain_ids,
        scores,
        iterations,
        fused,
        seeds,
        locked,
        alpha,
    }
}

fn top_domains(values: impl Iterator<Item = (usize, f64)>) -> Vec<(u32, f64)> {
    let mut merged = BTreeMap::<usize, f64>::new();
    for (domain, score) in values {
        if score.is_finite() && score > 0.0 {
            *merged.entry(domain).or_insert(0.0) += score;
        }
    }
    let mut values: Vec<(usize, f64)> = merged.into_iter().collect();
    values.sort_by(|(left_domain, left_score), (right_domain, right_score)| {
        right_score
            .total_cmp(left_score)
            .then_with(|| left_domain.cmp(right_domain))
    });
    values.truncate(TOP_DOMAINS);
    values
        .into_iter()
        .map(|(domain, score)| (domain as u32, score))
        .collect()
}

/// ACL 局部推送：只重算改派点及其最多三跳邻域，残差绝对值低于 1e-4 即停止。
///
/// 调用约定（与全量管线一致）：`state.seeds` / `state.locked` 必须已是改派后的新种子，
/// `state.scores` 仍是改派前的收敛解。这样“旧解 + 新种子”就是全部输入。
///
/// 与旧实现的区别（旧实现会在非锁定节点上把种子增量加两遍）：
/// 1. 改派点本身按全量传播的单轮不动点语义**一次性**替换得分
///    `alpha·seed + (1-alpha)·Σ_s w(s→m)·x_s`，不再先覆盖再累加；
/// 2. 只有“得分增量”被转发给邻居，改派点自身不会被再次累加；
/// 3. 锁定节点是吸收态：得分恒为独热，既不吸收邻居残差也不做 alpha 混洗；
/// 4. 邻居残差按节点聚合后只做一次 Top-4 截断，避免逐域累加时被中间截断吃掉增量；
/// 5. 残差允许为负（撤销旧种子），负值把域压到 0 以下即被稀疏剔除以保持 O(4·|V|)。
pub fn incremental_recompute_around(changed_files: &[FileId], state: &mut PprState) {
    let len = state.files.len();
    if len == 0
        || state.scores.len() != len
        || state.seeds.len() != len
        || state.locked.len() != len
        || state.fused.len() != len
    {
        return;
    }
    // 确定性：改派点去重并按文件字典下标排序，传入顺序不影响结果。
    let mut targets = BTreeSet::<usize>::new();
    for changed in changed_files {
        let node = *changed as usize;
        if node < len {
            targets.insert(node);
        }
    }
    if targets.is_empty() {
        return;
    }
    state.iterations = state.iterations.saturating_add(1);
    // 一次 O(|E|) 扫描取出全部改派点的入流，避免逐个改派点重复扫融合矩阵。
    let inflow = collect_inflow(state, &targets);
    let mut pending = vec![BTreeMap::<usize, f64>::new(); len];
    let mut queued = vec![false; len];
    let mut queue = VecDeque::<(usize, usize)>::new();

    // 阶段 1：改派点得分一次性更新，随后只把得分增量转发给邻居（深度 1 起）。
    for node in targets.iter().copied() {
        let previous = score_map(&state.scores[node]);
        let target = reassigned_scores(state, node, &inflow);
        let applied = score_map(&target);
        state.scores[node] = target;
        let delta = score_delta(&previous, &applied);
        push_to_neighbors(
            state,
            node,
            &delta,
            1,
            &mut pending,
            &mut queued,
            &mut queue,
        );
    }

    // 阶段 2：残差推送，深度上限 3 跳。
    let mut pushes = 0usize;
    while let Some((node, depth)) = queue.pop_front() {
        queued[node] = false;
        if depth > ACL_MAX_DEPTH || pushes >= ACL_MAX_PUSHES {
            continue;
        }
        if state.locked[node].is_some() {
            // 吸收态：锁定节点不吸收任何残差，得分恒等于独热种子。
            pending[node].clear();
            continue;
        }
        if pending[node].is_empty() {
            continue;
        }
        let incoming = std::mem::take(&mut pending[node]);
        let previous = score_map(&state.scores[node]);
        let mut merged = previous.clone();
        for (domain, delta) in incoming {
            *merged.entry(domain).or_insert(0.0) += delta;
        }
        let target = top_domains(merged.into_iter());
        let applied = score_map(&target);
        state.scores[node] = target;
        pushes += 1;
        if depth >= ACL_MAX_DEPTH {
            continue;
        }
        let delta = score_delta(&previous, &applied);
        push_to_neighbors(
            state,
            node,
            &delta,
            depth + 1,
            &mut pending,
            &mut queued,
            &mut queue,
        );
    }

    // 阶段 3：吸收态兜底，任何残差都不得改动锁定节点。
    for (node, locked) in state.locked.iter().enumerate() {
        if let Some(domain) = locked {
            state.scores[node] = vec![(*domain as u32, 1.0)];
        }
    }
}

/// 改派点的目标得分。
///
/// 锁定节点取独热；非锁定节点取全量传播的单轮不动点
/// `alpha·seed + (1-alpha)·Σ_s w(s→m)·x_s`，其中 `x_s` 是改派前的收敛邻居得分。
fn reassigned_scores(
    state: &PprState,
    node: usize,
    inflow: &BTreeMap<usize, BTreeMap<usize, f64>>,
) -> Vec<(u32, f64)> {
    if let Some(domain) = state.locked[node] {
        return vec![(domain as u32, 1.0)];
    }
    let alpha = damping(state.alpha);
    let mut mixed = BTreeMap::<usize, f64>::new();
    for (domain, seed) in &state.seeds[node] {
        *mixed.entry(*domain).or_insert(0.0) += alpha * seed;
    }
    for (domain, value) in inflow.get(&node).into_iter().flatten() {
        *mixed.entry(*domain).or_insert(0.0) += (1.0 - alpha) * value;
    }
    top_domains(mixed.into_iter())
}

/// 收集目标节点的入流：`inflow[m][d] = Σ_s w(s→m)·x_s(d)`。
fn collect_inflow(
    state: &PprState,
    targets: &BTreeSet<usize>,
) -> BTreeMap<usize, BTreeMap<usize, f64>> {
    let mut inflow = BTreeMap::<usize, BTreeMap<usize, f64>>::new();
    for (src, row) in state.fused.iter().enumerate() {
        let Some(scores) = state.scores.get(src) else {
            continue;
        };
        if scores.is_empty() {
            continue;
        }
        for (dst, weight) in row {
            if !targets.contains(dst) || !weight.is_finite() || *weight <= 0.0 {
                continue;
            }
            let entry = inflow.entry(*dst).or_default();
            for (domain, score) in scores {
                *entry.entry(*domain as usize).or_insert(0.0) += weight * score;
            }
        }
    }
    inflow
}

/// 稀疏得分行转字典，非有限值先丢弃，保证后续比较与差值稳定。
fn score_map(scores: &[(u32, f64)]) -> BTreeMap<usize, f64> {
    scores
        .iter()
        .filter(|(_, score)| score.is_finite())
        .map(|(domain, score)| (*domain as usize, *score))
        .collect()
}

/// 两次稀疏状态之间的逐域差值；零差值不返回，保证推送量与 Top-4 截断一致。
fn score_delta(
    previous: &BTreeMap<usize, f64>,
    current: &BTreeMap<usize, f64>,
) -> BTreeMap<usize, f64> {
    let mut delta = BTreeMap::<usize, f64>::new();
    for domain in previous.keys().chain(current.keys()) {
        let value = current.get(domain).copied().unwrap_or(0.0)
            - previous.get(domain).copied().unwrap_or(0.0);
        if value.is_finite() && value.abs() >= ACL_EPSILON {
            delta.insert(*domain, value);
        }
    }
    delta
}

/// 把得分增量按融合矩阵行推送一跳；低于阈值的残差直接丢弃。
#[allow(clippy::too_many_arguments)]
fn push_to_neighbors(
    state: &PprState,
    node: usize,
    delta: &BTreeMap<usize, f64>,
    depth: usize,
    pending: &mut [BTreeMap<usize, f64>],
    queued: &mut [bool],
    queue: &mut VecDeque<(usize, usize)>,
) {
    if delta.is_empty() || depth > ACL_MAX_DEPTH {
        return;
    }
    let Some(row) = state.fused.get(node) else {
        return;
    };
    let damping = damping(state.alpha);
    for (neighbor, weight) in row {
        if *neighbor >= pending.len() || !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        for (domain, value) in delta {
            let pushed = (1.0 - damping) * weight * value;
            if !pushed.is_finite() || pushed.abs() < ACL_EPSILON {
                continue;
            }
            *pending[*neighbor].entry(*domain).or_insert(0.0) += pushed;
            if !queued[*neighbor] {
                queued[*neighbor] = true;
                queue.push_back((*neighbor, depth));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::weights::build_structural_affinity;
    use karta_model::graph::Graph;
    use std::collections::BTreeSet;

    fn data() -> AffinityData {
        let mut data = build_structural_affinity(&Graph::new(), 1.0);
        data.files = vec!["a.rs".into(), "b.rs".into(), "c.rs".into()];
        data.production = vec![true; 3];
        data.structural = vec![BTreeMap::new(); 3];
        data.structural[0].insert(1, 2.0);
        data.structural[1].insert(0, 2.0);
        data.structural[1].insert(2, 1.0);
        data.structural[2].insert(1, 1.0);
        data.lexical = vec![BTreeMap::new(); 3];
        data.cochange = vec![BTreeMap::new(); 3];
        data.loc = vec![1; 3];
        data.languages = vec!["rust".into(); 3];
        data.churn_score = vec![0.0; 3];
        data.revision_count = vec![0.0; 3];
        data.lexical_terms = vec![BTreeMap::new(); 3];
        data.incoming_production = vec![BTreeSet::new(); 3];
        data.outgoing_production = vec![BTreeSet::new(); 3];
        data
    }

    #[test]
    fn ppr_is_sparse_deterministic_and_locked() {
        let data = data();
        let mut seeds = vec![BTreeMap::new(); 3];
        seeds[0].insert(0, 1.0);
        seeds[2].insert(1, 1.0);
        let locked = vec![Some(0), None, Some(1)];
        let first = propagate(
            &data,
            vec!["a".into(), "b".into()],
            seeds.clone(),
            locked.clone(),
            &DiscoveryConfig::default(),
            25,
        );
        let second = propagate(
            &data,
            vec!["a".into(), "b".into()],
            seeds,
            locked,
            &DiscoveryConfig::default(),
            25,
        );
        assert_eq!(first, second);
        assert_eq!(first.scores[0], vec![(0, 1.0)]);
        assert_eq!(first.scores[2], vec![(1, 1.0)]);
        assert!(first.scores.iter().all(|scores| scores.len() <= 4));
    }

    #[test]
    fn missing_git_row_is_renormalized_not_left_as_dead_weight() {
        let data = data();
        let fused = fuse_channels(&data, &DiscoveryConfig::default());
        let sum: f64 = fused[0].values().sum();
        assert!((sum - 1.0).abs() < 1e-12);
        assert!(data.cochange[0].is_empty());
    }

    #[test]
    fn acl_reassignment_changes_only_local_state_and_stays_bounded() {
        let data = data();
        let mut seeds = vec![BTreeMap::new(); 3];
        seeds[0].insert(0, 1.0);
        let mut state = propagate(
            &data,
            vec!["a".into(), "b".into()],
            seeds,
            vec![Some(0), None, None],
            &DiscoveryConfig::default(),
            25,
        );
        state.seeds[0].clear();
        state.seeds[0].insert(1, 1.0);
        state.locked[0] = Some(1);
        incremental_recompute_around(&[0], &mut state);
        assert_eq!(state.scores[0], vec![(1, 1.0)]);
        assert!(state.scores.iter().all(|scores| scores.len() <= 4));
    }

    /// 单向链 `f0 → f1 → … → f(n-1)`：只有上一跳给下一跳入流，便于精确断言推送范围。
    fn chain(len: usize) -> AffinityData {
        let mut data = build_structural_affinity(&Graph::new(), 1.0);
        data.files = (0..len).map(|index| format!("f{index}.rs")).collect();
        data.production = vec![true; len];
        data.structural = vec![BTreeMap::new(); len];
        let chain = (0..len.saturating_sub(1))
            .map(|index| (index, index + 1))
            .collect::<Vec<_>>();
        for (src, dst) in chain {
            data.structural[src].insert(dst, 1.0);
        }
        data.lexical = vec![BTreeMap::new(); len];
        data.cochange = vec![BTreeMap::new(); len];
        data.loc = vec![1; len];
        data.languages = vec!["rust".into(); len];
        data.churn_score = vec![0.0; len];
        data.revision_count = vec![0.0; len];
        data.lexical_terms = vec![BTreeMap::new(); len];
        data.incoming_production = vec![BTreeSet::new(); len];
        data.outgoing_production = vec![BTreeSet::new(); len];
        data
    }

    fn two_domains() -> Vec<String> {
        vec!["alpha".into(), "beta".into()]
    }

    fn chain_state(len: usize, seeded: &[usize], locked: &[Option<usize>]) -> PprState {
        let data = chain(len);
        let mut seeds = vec![BTreeMap::new(); len];
        for file in seeded {
            seeds[*file].insert(0, 1.0);
        }
        let mut locked = locked.to_vec();
        locked.resize(len, None);
        for (file, domain) in locked.iter().enumerate() {
            if let Some(domain) = domain {
                seeds[file].clear();
                seeds[file].insert(*domain, 1.0);
            }
        }
        propagate(
            &data,
            two_domains(),
            seeds,
            locked,
            &DiscoveryConfig::default(),
            25,
        )
    }

    #[test]
    fn acl_seed_change_applies_alpha_exactly_once_on_unlocked_node() {
        let mut state = chain_state(3, &[0], &[]);
        // 无入流的改派点：得分恰好是 alpha·seed，旧实现会得到 (1 + alpha)·seed。
        assert_eq!(state.scores[0], vec![(0, 0.25)]);
        state.seeds[0].clear();
        state.seeds[0].insert(1, 1.0);
        incremental_recompute_around(&[0], &mut state);
        assert_eq!(state.scores[0], vec![(1, 0.25)]);
        // 旧域被撤销：改派点不再残留 domain 0。
        assert!(
            state.scores[0].iter().all(|(domain, _)| *domain != 0),
            "旧域必须撤销:{:?}",
            state.scores[0]
        );
    }

    #[test]
    fn acl_seed_removal_clears_previous_domain() {
        let mut state = chain_state(3, &[0], &[]);
        state.seeds[0].clear();
        incremental_recompute_around(&[0], &mut state);
        assert!(state.scores[0].is_empty(), "{:?}", state.scores[0]);
    }

    #[test]
    fn acl_push_reaches_three_hops_only() {
        let mut state = chain_state(6, &[0], &[]);
        let before = state.scores.clone();
        state.seeds[0].clear();
        state.seeds[0].insert(1, 1.0);
        incremental_recompute_around(&[0], &mut state);
        for hop in 1..=3 {
            let gained = state.scores[hop]
                .iter()
                .any(|(domain, _)| *domain == 1 && *domain != 0);
            assert!(gained, "第 {hop} 跳应收到新域残差:{:?}", state.scores[hop]);
            assert_ne!(before[hop], state.scores[hop]);
        }
        // depth <= 3：第 4、5 跳不得被触碰。
        assert_eq!(before[4], state.scores[4]);
        assert_eq!(before[5], state.scores[5]);
        assert!(state.scores.iter().all(|scores| scores.len() <= 4));
    }

    #[test]
    fn acl_locked_nodes_stay_one_hot_and_absorb_residual() {
        // f0、f2 锁定在 alpha：改派 f0 的残差会经过 f1 流向 f2，但 f2 必须不动。
        let mut state = chain_state(4, &[], &[Some(0), None, Some(0), None]);
        let locked_before = state.scores[2].clone();
        assert_eq!(locked_before, vec![(0, 1.0)]);
        state.seeds[0].clear();
        state.seeds[0].insert(1, 1.0);
        state.locked[0] = Some(1);
        incremental_recompute_around(&[0], &mut state);
        assert_eq!(state.scores[0], vec![(1, 1.0)]);
        assert_eq!(state.scores[2], locked_before, "锁定节点必须保持吸收态");
    }

    #[test]
    fn acl_negative_residual_removes_old_domain_from_neighbor() {
        let mut state = chain_state(2, &[], &[Some(0), None]);
        assert_eq!(state.scores[1], vec![(0, 0.75)]);
        state.seeds[0].clear();
        state.seeds[0].insert(1, 1.0);
        state.locked[0] = Some(1);
        incremental_recompute_around(&[0], &mut state);
        // 旧域残差为 -0.75，邻居的 domain 0 被压到 0 后稀疏剔除。
        assert_eq!(state.scores[1], vec![(1, 0.75)]);
    }

    #[test]
    fn acl_reassignment_is_order_independent_and_repeatable() {
        let mut first = chain_state(4, &[0, 1], &[]);
        let mut second = first.clone();
        let mut third = first.clone();
        for state in [&mut first, &mut second, &mut third] {
            state.seeds[0].clear();
            state.seeds[0].insert(1, 1.0);
            state.seeds[1].clear();
            state.seeds[1].insert(1, 1.0);
        }
        incremental_recompute_around(&[0, 1], &mut first);
        incremental_recompute_around(&[1, 0], &mut second);
        incremental_recompute_around(&[0, 1], &mut third);
        assert_eq!(first.scores, second.scores);
        assert_eq!(first.scores, third.scores);
        assert!(first.scores.iter().all(|scores| scores.len() <= 4));
    }
}
