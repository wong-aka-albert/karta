//! 后支配树、控制依赖与 Outcome Matrix。
//!
//! 采用 Cooper–Harvey–Kennedy 迭代 ipdom 与 Ferrante 控制依赖规则；
//! 所有路径均有界，汇合后的布尔条件用轻量 DNF 化简，不做指数级子图复制。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use karta_analysis::icfg::{
    BusinessIcfg, FlowEffect, IcfgEdge, IcfgEdgeKind, IcfgNode, IcfgNodeKind, effect_resources,
    replay_path,
};

/// 最近的早退归因守卫。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlyExitAnchor {
    pub node_id: String,
    pub hops: usize,
    pub label: String,
}

/// 一个按状态码、标签与副作用签名归并的终态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutcomeRow {
    pub id: String,
    pub http_status: u16,
    pub outcome_label: String,
    pub is_early_exit: bool,
    /// 析取范式：外层任一为真，内层全部成立。
    pub guards: Vec<Vec<String>>,
    pub effect_signature: String,
    pub effects: Vec<FlowEffect>,
    pub early_exit_anchor: Option<EarlyExitAnchor>,
    pub path_node_ids: Vec<String>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub differences: Vec<String>,
}

impl Default for OutcomeRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            http_status: 200,
            outcome_label: String::new(),
            is_early_exit: false,
            guards: Vec::new(),
            effect_signature: String::new(),
            effects: Vec::new(),
            early_exit_anchor: None,
            path_node_ids: Vec::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            differences: Vec::new(),
        }
    }
}

/// 只含副作用、终态及控制它们的守卫的精简切片。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideEffectSlice {
    pub nodes: Vec<IcfgNode>,
    pub edges: Vec<IcfgEdge>,
}

/// Outcome 与切片同源输出。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeProjection {
    pub outcomes: Vec<OutcomeRow>,
    pub side_effect_slice: SideEffectSlice,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct GuardTerm {
    text: String,
    controller: String,
    controlled: String,
}

#[derive(Debug, Clone)]
struct TerminalPath {
    terminal: String,
    status: u16,
    label: String,
    early: bool,
    nodes: Vec<String>,
    guards: Vec<GuardTerm>,
    effects: Vec<FlowEffect>,
}

/// 从 ICFG 自动推导终态矩阵与反向 CDG 副作用切片。
pub fn outcome_projection(icfg: &BusinessIcfg) -> OutcomeProjection {
    let control = control_dependencies(icfg);
    let node_map: BTreeMap<&str, &IcfgNode> = icfg
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    // 被调函数片段也有自己的 Entry，但它们不是请求顶层根。只从 ICFG
    // 声明的入口枚举，避免空调用栈路径抹掉鉴权与事务前提。
    let entries: Vec<&str> = icfg
        .node(&icfg.entry_id)
        .map(|node| vec![node.id.as_str()])
        .unwrap_or_default();
    let mut paths = Vec::new();
    let mut truncated = false;
    for entry in entries {
        enumerate_paths(
            icfg,
            entry,
            &mut Vec::new(),
            &mut BTreeSet::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut paths,
            &mut truncated,
        );
    }

    let transitive_control = transitive_control_dependencies(&control);
    let mut grouped: BTreeMap<(u16, String, String), OutcomeRow> = BTreeMap::new();
    for path in paths {
        let effect_nodes: BTreeSet<&str> = path
            .nodes
            .iter()
            .filter(|id| {
                node_map
                    .get(id.as_str())
                    .is_some_and(|node| !node.effects.is_empty())
            })
            .map(String::as_str)
            .collect();
        let mut guards: Vec<String> = path
            .guards
            .iter()
            .filter(|guard| {
                transitive_control
                    .get(&guard.controller)
                    .is_some_and(|controlled| {
                        controlled.contains(&path.terminal)
                            || effect_nodes
                                .iter()
                                .any(|effect| controlled.contains(*effect))
                    })
            })
            .map(|guard| guard.text.clone())
            .collect();
        guards.sort();
        guards.dedup();
        let signature = effect_signature(&path.effects);
        let key = (path.status, path.label.clone(), signature.clone());
        let row = grouped.entry(key).or_insert_with(|| OutcomeRow {
            http_status: path.status,
            outcome_label: path.label.clone(),
            is_early_exit: path.early,
            effect_signature: signature,
            effects: path.effects.clone(),
            early_exit_anchor: path.early.then(|| early_exit_anchor(icfg, &path)).flatten(),
            ..OutcomeRow::default()
        });
        row.guards.push(guards);
        row.path_node_ids.extend(path.nodes);
    }
    let mut outcomes: Vec<OutcomeRow> = grouped
        .into_values()
        .map(|mut row| {
            row.guards = simplify_dnf(row.guards);
            row.path_node_ids.sort();
            row.path_node_ids.dedup();
            let (reads, writes) = effect_resources(&row.effects);
            row.reads = reads.into_iter().collect();
            row.writes = writes.into_iter().collect();
            row
        })
        .filter(|row| !row.guards.is_empty())
        .collect();
    outcomes.sort_by(|left, right| {
        left.http_status
            .cmp(&right.http_status)
            .then_with(|| left.outcome_label.cmp(&right.outcome_label))
            .then_with(|| left.effect_signature.cmp(&right.effect_signature))
    });
    for index in 0..outcomes.len() {
        let (reads, writes) = (&outcomes[index].reads, &outcomes[index].writes);
        let mut differences = Vec::new();
        for read in reads {
            if outcomes
                .iter()
                .enumerate()
                .any(|(other, row)| other != index && !row.reads.contains(read))
            {
                differences.push(format!("read:{read}"));
            }
        }
        for write in writes {
            if outcomes
                .iter()
                .enumerate()
                .any(|(other, row)| other != index && !row.writes.contains(write))
            {
                differences.push(format!("write:{write}"));
            }
        }
        differences.sort();
        differences.dedup();
        outcomes[index].differences = differences;
        outcomes[index].id = format!("outcome_{:03}", index + 1);
    }
    let side_effect_slice = side_effect_slice(icfg, &control);
    OutcomeProjection {
        outcomes,
        side_effect_slice,
        truncated,
    }
}

fn effect_signature(effects: &[FlowEffect]) -> String {
    let mut values: Vec<String> = effects
        .iter()
        .filter(|effect| {
            !matches!(
                effect.kind,
                karta_model::pipeline::EffectKind::TxBegin
                    | karta_model::pipeline::EffectKind::TxCommit
                    | karta_model::pipeline::EffectKind::TxSavepoint
            )
        })
        .map(|effect| {
            let mut signature = effect.signature();
            if let Some(risk) = &effect.consistency_risk {
                signature.push_str(":consistency_risk=");
                signature.push_str(risk);
            }
            signature
        })
        .collect();
    values.sort();
    values.dedup();
    values.join("|")
}

#[allow(clippy::too_many_arguments)] // 递归路径状态集中显式传递，避免共享可变全局。
fn enumerate_paths(
    icfg: &BusinessIcfg,
    current: &str,
    nodes: &mut Vec<String>,
    active: &mut BTreeSet<String>,
    guards: &mut Vec<GuardTerm>,
    calls: &mut Vec<String>,
    output: &mut Vec<TerminalPath>,
    truncated: &mut bool,
) {
    const MAX_PATHS: usize = 512;
    if output.len() >= MAX_PATHS {
        *truncated = true;
        return;
    }
    let Some(node) = icfg.node(current) else {
        return;
    };
    nodes.push(current.to_string());
    active.insert(current.to_string());
    let edges: Vec<&IcfgEdge> = icfg
        .edges
        .iter()
        .filter(|edge| {
            edge.src == current
                && (edge.kind != IcfgEdgeKind::Return
                    || edge.converges_to.is_none()
                    || edge.converges_to.as_ref() == calls.last())
        })
        .collect();
    let has_unmatched_scoped_return = edges.is_empty()
        && node.kind == IcfgNodeKind::NormalExit
        && icfg.edges.iter().any(|edge| {
            edge.src == current && edge.kind == IcfgEdgeKind::Return && edge.converges_to.is_some()
        });
    let terminal = edges.is_empty() && !has_unmatched_scoped_return;
    if terminal {
        if !matches!(
            node.kind,
            IcfgNodeKind::NormalExit | IcfgNodeKind::EarlyExit | IcfgNodeKind::ExceptionExit
        ) {
            // 深度/节点预算的 summarized boundary 不是业务终态。保留该节点及
            // 副作用切片并报告截断，但不能默认伪造一个 HTTP 200 Outcome。
            *truncated = true;
        } else {
            let status = node.http_status.unwrap_or(match node.kind {
                IcfgNodeKind::ExceptionExit => 500,
                IcfgNodeKind::EarlyExit => 500,
                _ => 200,
            });
            // 早退不等于失败:Python/Java 的 `return JSONResponse(status_code=200)` 也被降级成
            // EarlyExit 终态。只有异常出口或 4xx/5xx 才是需要红色早退锚点的失败路径。
            let early = match node.kind {
                IcfgNodeKind::ExceptionExit => true,
                IcfgNodeKind::EarlyExit => status >= 400,
                _ => false,
            };
            let mut effects = replay_path(icfg, nodes).0;
            effects.sort();
            effects.dedup();
            output.push(TerminalPath {
                terminal: current.to_string(),
                status,
                label: node.label.clone(),
                early,
                nodes: nodes.clone(),
                guards: guards.clone(),
                effects,
            });
        }
    } else {
        for edge in edges {
            if output.len() >= MAX_PATHS {
                *truncated = true;
                break;
            }
            if active.contains(&edge.dst) || edge.is_back_edge {
                continue;
            }
            let text = edge.label.clone().or_else(|| match edge.kind {
                IcfgEdgeKind::True => node.predicate.clone(),
                IcfgEdgeKind::False => node
                    .predicate
                    .as_ref()
                    .map(|predicate| format!("!({predicate})")),
                _ => None,
            });
            if let Some(text) = text {
                guards.push(GuardTerm {
                    text,
                    controller: edge.src.clone(),
                    controlled: edge.dst.clone(),
                });
            }
            if edge.kind == IcfgEdgeKind::Call {
                calls.push(edge.src.clone());
            }
            let returned = (edge.kind == IcfgEdgeKind::Return && edge.converges_to.is_some())
                .then(|| calls.pop())
                .flatten();
            enumerate_paths(
                icfg, &edge.dst, nodes, active, guards, calls, output, truncated,
            );
            if edge.kind == IcfgEdgeKind::Call {
                calls.pop();
            }
            if let Some(returned) = returned {
                calls.push(returned);
            }
            if !guards.is_empty()
                && guards.last().is_some_and(|guard| {
                    guard.controller == edge.src && guard.controlled == edge.dst
                })
            {
                guards.pop();
            }
        }
    }
    active.remove(current);
    nodes.pop();
}

fn early_exit_anchor(icfg: &BusinessIcfg, path: &TerminalPath) -> Option<EarlyExitAnchor> {
    // 前端响应节点会复制后端终态的 EarlyExit kind；第一个早退才是业务上
    // 真正触发响应的位置。若它由分支边直达，锚到该分支；中间件 abort
    // 等非分支早退则锚到自身，不能借用更前面的 route_match。
    let early_index = path.nodes.iter().position(|id| {
        icfg.node(id).is_some_and(|node| {
            matches!(
                node.kind,
                IcfgNodeKind::EarlyExit | IcfgNodeKind::ExceptionExit
            )
        })
    })?;
    let early = icfg.node(&path.nodes[early_index])?;
    let branch_index = early_index.checked_sub(1).filter(|index| {
        icfg.node(&path.nodes[*index])
            .is_some_and(|node| node.kind == IcfgNodeKind::BranchHead)
    });
    let anchor_index = branch_index.unwrap_or(early_index);
    let anchor_id = path.nodes[anchor_index].clone();
    let branch_label = branch_index.and_then(|index| {
        let branch = icfg.node(&path.nodes[index])?;
        icfg.edges
            .iter()
            .find(|edge| edge.src == anchor_id && edge.dst == early.id)
            .and_then(|edge| edge.label.clone())
            .or_else(|| branch.predicate.clone())
    });
    Some(EarlyExitAnchor {
        node_id: anchor_id,
        hops: path.nodes.len().saturating_sub(anchor_index + 1),
        label: branch_label.unwrap_or_else(|| early.label.clone()),
    })
}

/// 轻量 DNF：矛盾删除、重复项去重、`AB | A!B => A`。
pub fn simplify_dnf(input: Vec<Vec<String>>) -> Vec<Vec<String>> {
    fn outer_parentheses(value: &str) -> Option<&str> {
        if !value.starts_with('(') || !value.ends_with(')') {
            return None;
        }
        let mut depth = 0_usize;
        let mut quote = None;
        let mut escaped = false;
        for (index, character) in value.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if character == '\\' && quote.is_some() {
                escaped = true;
                continue;
            }
            if matches!(character, '\'' | '"') {
                if quote == Some(character) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(character);
                }
                continue;
            }
            if quote.is_some() {
                continue;
            }
            match character {
                '(' => depth += 1,
                ')' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 && index + character.len_utf8() != value.len() {
                        return None;
                    }
                }
                _ => {}
            }
        }
        (depth == 0 && quote.is_none()).then(|| &value[1..value.len() - 1])
    }

    fn atom(term: &str) -> (&str, bool) {
        let original = term.trim();
        let mut current = original;
        let mut negated = false;
        loop {
            if let Some(inner) = outer_parentheses(current) {
                current = inner.trim();
                continue;
            }
            let Some(rest) = current.strip_prefix('!') else {
                break;
            };
            let rest = rest.trim();
            if rest.is_empty() {
                return (original, false);
            }
            if rest.starts_with('(') {
                let Some(inner) = outer_parentheses(rest) else {
                    // `!(a) && (b)` 不是单一否定原子，不能掐头去尾；保留此前
                    // 已剥外层括号或消除双重否定的进度，而不是回退整个原串。
                    break;
                };
                current = inner.trim();
                negated = !negated;
                continue;
            }
            if rest.contains("&&") || rest.contains("||") {
                // 复合布尔表达式保持为一个原子；current/negated 已完成的化简仍有效。
                break;
            }
            current = rest;
            negated = !negated;
        }
        (current, negated)
    }
    let mut terms: Vec<BTreeSet<String>> = input
        .into_iter()
        .filter_map(|term| {
            let mut atoms = BTreeMap::<String, bool>::new();
            for value in term {
                let (atom, negated) = atom(&value);
                if atoms
                    .insert(atom.to_string(), negated)
                    .is_some_and(|old| old != negated)
                {
                    return None;
                }
            }
            Some(
                atoms
                    .into_iter()
                    .map(
                        |(atom, negated)| {
                            if negated { format!("!({atom})") } else { atom }
                        },
                    )
                    .collect(),
            )
        })
        .collect();
    terms.sort_by(|left, right| left.len().cmp(&right.len()).then_with(|| left.cmp(right)));
    terms.dedup();
    loop {
        let mut merged = None;
        'outer: for left in 0..terms.len() {
            for right in left + 1..terms.len() {
                if terms[left].len() != terms[right].len() {
                    continue;
                }
                let left_only: Vec<&String> = terms[left].difference(&terms[right]).collect();
                let right_only: Vec<&String> = terms[right].difference(&terms[left]).collect();
                if left_only.len() != 1 || right_only.len() != 1 {
                    continue;
                }
                let (left_atom, left_negated) = atom(left_only[0]);
                let (right_atom, right_negated) = atom(right_only[0]);
                if left_atom == right_atom && left_negated != right_negated {
                    let common = terms[left]
                        .intersection(&terms[right])
                        .cloned()
                        .collect::<BTreeSet<_>>();
                    merged = Some((left, right, common));
                    break 'outer;
                }
            }
        }
        let Some((keep, remove, common)) = merged else {
            break;
        };
        terms.remove(remove);
        terms[keep] = common;
        terms.sort_by(|left, right| left.len().cmp(&right.len()).then_with(|| left.cmp(right)));
        terms.dedup();
    }
    let mut keep = vec![true; terms.len()];
    for left in 0..terms.len() {
        for right in 0..terms.len() {
            if left != right
                && terms[right].is_subset(&terms[left])
                && terms[right].len() < terms[left].len()
            {
                keep[left] = false;
                break;
            }
        }
    }
    terms
        .into_iter()
        .enumerate()
        .filter(|(index, _)| keep[*index])
        .map(|(_, term)| term.into_iter().collect())
        .collect()
}

fn transitive_control_dependencies(
    control: &BTreeSet<(String, String, Option<String>)>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut direct: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (controller, controlled, _) in control {
        direct
            .entry(controller.clone())
            .or_default()
            .insert(controlled.clone());
    }
    let mut output = BTreeMap::new();
    for controller in direct.keys() {
        let mut reached = BTreeSet::new();
        let mut queue: VecDeque<String> = direct
            .get(controller)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        while let Some(controlled) = queue.pop_front() {
            if !reached.insert(controlled.clone()) {
                continue;
            }
            for next in direct.get(&controlled).into_iter().flatten() {
                queue.push_back(next.clone());
            }
        }
        output.insert(controller.clone(), reached);
    }
    output
}

const VIRTUAL_EXIT: &str = "__karta_virtual_exit__";

/// CHK ipdom + Ferrante CDG，输出 `(controller, controlled, edge_label)`。
fn control_dependencies(icfg: &BusinessIcfg) -> BTreeSet<(String, String, Option<String>)> {
    let ids: BTreeSet<String> = icfg.nodes.iter().map(|node| node.id.clone()).collect();
    if ids.is_empty() {
        return BTreeSet::new();
    }
    let mut successors: BTreeMap<String, Vec<String>> =
        ids.iter().map(|id| (id.clone(), Vec::new())).collect();
    successors.insert(VIRTUAL_EXIT.into(), Vec::new());
    for edge in &icfg.edges {
        if ids.contains(&edge.src) && ids.contains(&edge.dst) && !edge.is_back_edge {
            successors
                .entry(edge.src.clone())
                .or_default()
                .push(edge.dst.clone());
        }
    }
    for node in &icfg.nodes {
        if successors.get(&node.id).is_none_or(Vec::is_empty) {
            successors
                .entry(node.id.clone())
                .or_default()
                .push(VIRTUAL_EXIT.into());
        }
    }
    for targets in successors.values_mut() {
        targets.sort();
        targets.dedup();
    }
    let mut predecessors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (src, targets) in &successors {
        for dst in targets {
            predecessors
                .entry(dst.clone())
                .or_default()
                .push(src.clone());
        }
    }
    for targets in predecessors.values_mut() {
        targets.sort();
    }
    let mut postorder = Vec::new();
    let mut seen = BTreeSet::new();
    reverse_postorder_visit(VIRTUAL_EXIT, &predecessors, &mut seen, &mut postorder);
    postorder.reverse();
    let rpo = postorder;
    let rank: BTreeMap<String, usize> = rpo
        .iter()
        .enumerate()
        .map(|(index, id)| (id.clone(), index))
        .collect();
    let mut ipdom: BTreeMap<String, String> = BTreeMap::new();
    ipdom.insert(VIRTUAL_EXIT.into(), VIRTUAL_EXIT.into());
    let mut changed = true;
    while changed {
        changed = false;
        for id in rpo.iter().filter(|id| id.as_str() != VIRTUAL_EXIT) {
            let mut candidates = successors
                .get(id)
                .into_iter()
                .flatten()
                .filter(|successor| ipdom.contains_key(*successor));
            let Some(first) = candidates.next() else {
                continue;
            };
            let mut new_idom = first.clone();
            for successor in candidates {
                new_idom = intersect_dominators(new_idom, successor.clone(), &ipdom, &rank);
            }
            if ipdom.get(id) != Some(&new_idom) {
                ipdom.insert(id.clone(), new_idom);
                changed = true;
            }
        }
    }
    let mut cdg = BTreeSet::new();
    for edge in &icfg.edges {
        if edge.is_back_edge || !ids.contains(&edge.src) || !ids.contains(&edge.dst) {
            continue;
        }
        let Some(stop) = ipdom.get(&edge.src) else {
            continue;
        };
        if stop == &edge.dst {
            continue;
        }
        let mut current = edge.dst.clone();
        let mut hops = 0_usize;
        while &current != stop && current != VIRTUAL_EXIT && hops <= ids.len() {
            cdg.insert((edge.src.clone(), current.clone(), edge.label.clone()));
            let Some(next) = ipdom.get(&current) else {
                break;
            };
            if next == &current {
                break;
            }
            current = next.clone();
            hops += 1;
        }
    }
    cdg
}

fn reverse_postorder_visit(
    node: &str,
    predecessors: &BTreeMap<String, Vec<String>>,
    seen: &mut BTreeSet<String>,
    output: &mut Vec<String>,
) {
    if !seen.insert(node.to_string()) {
        return;
    }
    for predecessor in predecessors.get(node).into_iter().flatten() {
        reverse_postorder_visit(predecessor, predecessors, seen, output);
    }
    output.push(node.to_string());
}

fn intersect_dominators(
    mut left: String,
    mut right: String,
    ipdom: &BTreeMap<String, String>,
    rank: &BTreeMap<String, usize>,
) -> String {
    let mut budget = ipdom.len().saturating_mul(2).max(1);
    while left != right && budget > 0 {
        let left_rank = rank.get(&left).copied().unwrap_or(usize::MAX);
        let right_rank = rank.get(&right).copied().unwrap_or(usize::MAX);
        if left_rank > right_rank {
            let Some(parent) = ipdom.get(&left) else {
                break;
            };
            left = parent.clone();
        } else {
            let Some(parent) = ipdom.get(&right) else {
                break;
            };
            right = parent.clone();
        }
        budget -= 1;
    }
    if left == right {
        left
    } else {
        VIRTUAL_EXIT.into()
    }
}

fn side_effect_slice(
    icfg: &BusinessIcfg,
    control: &BTreeSet<(String, String, Option<String>)>,
) -> SideEffectSlice {
    let mut selected: BTreeSet<String> = icfg
        .nodes
        .iter()
        .filter(|node| {
            !node.effects.is_empty()
                || matches!(
                    node.kind,
                    IcfgNodeKind::NormalExit
                        | IcfgNodeKind::EarlyExit
                        | IcfgNodeKind::ExceptionExit
                )
        })
        .map(|node| node.id.clone())
        .collect();
    let mut queue: VecDeque<String> = selected.iter().cloned().collect();
    while let Some(node) = queue.pop_front() {
        for (controller, controlled, _) in control {
            if controlled == &node && selected.insert(controller.clone()) {
                queue.push_back(controller.clone());
            }
        }
    }
    SideEffectSlice {
        nodes: icfg
            .nodes
            .iter()
            .filter(|node| selected.contains(&node.id))
            .cloned()
            .collect(),
        edges: icfg
            .edges
            .iter()
            .filter(|edge| selected.contains(&edge.src) && selected.contains(&edge.dst))
            .cloned()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_analysis::icfg::{EffectStatus, FlowLaneKind, IcfgNode};
    use karta_model::effects::EffectModality;
    use karta_model::pipeline::EffectKind;

    fn node(id: &str, kind: IcfgNodeKind, predicate: Option<&str>) -> IcfgNode {
        IcfgNode {
            id: id.into(),
            label: id.into(),
            kind,
            lane: FlowLaneKind::Domain,
            predicate: predicate.map(str::to_string),
            http_status: (kind == IcfgNodeKind::NormalExit).then_some(200),
            ..IcfgNode::default()
        }
    }

    fn edge(src: &str, dst: &str, kind: IcfgEdgeKind) -> IcfgEdge {
        IcfgEdge {
            src: src.into(),
            dst: dst.into(),
            kind,
            ..IcfgEdge::default()
        }
    }

    #[test]
    fn contradictory_and_complementary_terms_are_simplified() {
        assert!(simplify_dnf(vec![vec!["P".into(), "!(P)".into()]]).is_empty());
        let simplified = simplify_dnf(vec![
            vec!["A".into(), "B".into()],
            vec!["A".into(), "!(B)".into()],
        ]);
        assert_eq!(simplified, vec![vec!["A".to_string()]]);
        assert_eq!(
            simplify_dnf(vec![vec!["A".into()], vec!["A".into(), "B".into()]]),
            vec![vec!["A".to_string()]]
        );
    }

    #[test]
    fn summarized_boundary_is_truncation_not_a_fake_http_200() {
        let mut boundary = node("summary", IcfgNodeKind::OpaqueStep, None);
        boundary.effects.push(FlowEffect {
            kind: EffectKind::CacheWrite,
            resource: "user:42".into(),
            ..FlowEffect::default()
        });
        let icfg = BusinessIcfg {
            entry_id: "entry".into(),
            nodes: vec![node("entry", IcfgNodeKind::Entry, None), boundary],
            edges: vec![edge("entry", "summary", IcfgEdgeKind::Next)],
            ..BusinessIcfg::default()
        };
        let projection = outcome_projection(&icfg);
        assert!(projection.truncated);
        assert!(projection.outcomes.is_empty());
        assert!(
            projection
                .side_effect_slice
                .nodes
                .iter()
                .any(|node| node.id == "summary" && !node.effects.is_empty())
        );
    }

    #[test]
    fn transaction_effects_are_computed_independently_per_outcome_path() {
        let mut begin = node("begin", IcfgNodeKind::EffectPrim, None);
        begin.effects.push(FlowEffect {
            kind: EffectKind::TxBegin,
            resource: "tx".into(),
            ..FlowEffect::default()
        });
        let mut db = node("db", IcfgNodeKind::EffectPrim, None);
        db.effects.push(FlowEffect {
            kind: EffectKind::DbWrite,
            resource: "orders".into(),
            ..FlowEffect::default()
        });
        let mut event = node("event", IcfgNodeKind::EffectPrim, None);
        event.effects.push(FlowEffect {
            kind: EffectKind::EventEmit,
            resource: "orders.created".into(),
            ..FlowEffect::default()
        });
        let mut commit = node("commit", IcfgNodeKind::EffectPrim, None);
        commit.effects.push(FlowEffect {
            kind: EffectKind::TxCommit,
            resource: "tx".into(),
            ..FlowEffect::default()
        });
        let icfg = BusinessIcfg {
            entry_id: "entry".into(),
            nodes: vec![
                node("entry", IcfgNodeKind::Entry, None),
                begin,
                db,
                event,
                node("stock", IcfgNodeKind::BranchHead, Some("stock_available?")),
                commit,
                node("ok", IcfgNodeKind::NormalExit, None),
                node("early", IcfgNodeKind::EarlyExit, None),
            ],
            edges: vec![
                edge("entry", "begin", IcfgEdgeKind::Next),
                edge("begin", "db", IcfgEdgeKind::Next),
                edge("db", "event", IcfgEdgeKind::Next),
                edge("event", "stock", IcfgEdgeKind::Next),
                edge("stock", "commit", IcfgEdgeKind::True),
                edge("commit", "ok", IcfgEdgeKind::Next),
                edge("stock", "early", IcfgEdgeKind::False),
            ],
            ..BusinessIcfg::default()
        };
        let projection = outcome_projection(&icfg);
        let normal = projection.outcomes.iter().find(|row| !row.is_early_exit);
        let early = projection.outcomes.iter().find(|row| row.is_early_exit);
        assert!(normal.is_some_and(|row| row.effects.iter().any(|effect| {
            effect.kind == EffectKind::DbWrite && effect.status == EffectStatus::Committed
        })));
        let early = early.unwrap_or_else(|| panic!("missing rollback outcome"));
        assert!(early.effects.iter().any(|effect| {
            effect.kind == EffectKind::DbWrite && effect.status == EffectStatus::RolledBack
        }));
        assert!(early.effects.iter().any(|effect| {
            effect.kind == EffectKind::EventEmit
                && effect.status == EffectStatus::Committed
                && effect.consistency_risk.is_some()
        }));
    }

    #[test]
    fn irrelevant_rejoining_debug_branch_does_not_pollute_outcome_guards() {
        let mut ok = node("ok", IcfgNodeKind::NormalExit, None);
        ok.effects.push(FlowEffect {
            kind: EffectKind::DbRead,
            resource: "users".into(),
            modality: EffectModality::Must,
            status: EffectStatus::Committed,
            ..FlowEffect::default()
        });
        let mut unauthorized = node("401", IcfgNodeKind::EarlyExit, None);
        unauthorized.http_status = Some(401);
        let icfg = BusinessIcfg {
            entry_id: "entry".into(),
            nodes: vec![
                node("entry", IcfgNodeKind::Entry, None),
                node("debug", IcfgNodeKind::BranchHead, Some("log_enabled")),
                node("d1", IcfgNodeKind::ActionBlock, None),
                node("d2", IcfgNodeKind::ActionBlock, None),
                node("join", IcfgNodeKind::ActionBlock, None),
                node("auth", IcfgNodeKind::BranchHead, Some("authorized?")),
                unauthorized,
                ok,
            ],
            edges: vec![
                edge("entry", "debug", IcfgEdgeKind::Next),
                edge("debug", "d1", IcfgEdgeKind::True),
                edge("debug", "d2", IcfgEdgeKind::False),
                edge("d1", "join", IcfgEdgeKind::Next),
                edge("d2", "join", IcfgEdgeKind::Next),
                edge("join", "auth", IcfgEdgeKind::Next),
                edge("auth", "ok", IcfgEdgeKind::True),
                edge("auth", "401", IcfgEdgeKind::False),
            ],
            ..BusinessIcfg::default()
        };
        let projection = outcome_projection(&icfg);
        assert_eq!(projection.outcomes.len(), 2);
        assert!(projection.outcomes.iter().all(|row| {
            row.guards
                .iter()
                .flatten()
                .all(|guard| !guard.contains("log_enabled"))
        }));
        assert!(projection.outcomes.iter().any(|row| {
            row.guards
                .iter()
                .flatten()
                .any(|guard| guard.contains("authorized?"))
        }));
    }

    #[test]
    fn outcome_matrix_keeps_early_exit_and_effect_slice() {
        let mut ok = node("ok", IcfgNodeKind::NormalExit, None);
        ok.effects.push(FlowEffect {
            kind: EffectKind::DbRead,
            resource: "users".into(),
            modality: EffectModality::Must,
            status: EffectStatus::Committed,
            ..FlowEffect::default()
        });
        let mut unauthorized = node("401", IcfgNodeKind::EarlyExit, None);
        unauthorized.http_status = Some(401);
        let icfg = BusinessIcfg {
            entry_id: "entry".into(),
            nodes: vec![
                node("entry", IcfgNodeKind::Entry, None),
                node("auth", IcfgNodeKind::BranchHead, Some("authorized?")),
                unauthorized,
                ok,
            ],
            edges: vec![
                edge("entry", "auth", IcfgEdgeKind::Next),
                edge("auth", "ok", IcfgEdgeKind::True),
                edge("auth", "401", IcfgEdgeKind::False),
            ],
            ..BusinessIcfg::default()
        };
        let projection = outcome_projection(&icfg);
        assert_eq!(projection.outcomes.len(), 2);
        let unauthorized = projection
            .outcomes
            .iter()
            .find(|row| row.http_status == 401);
        assert_eq!(
            unauthorized.map(|row| row.guards.clone()),
            Some(vec![vec!["!(authorized?)".into()]])
        );
        assert!(
            unauthorized
                .and_then(|row| row.early_exit_anchor.as_ref())
                .is_some()
        );
        assert!(
            projection
                .side_effect_slice
                .nodes
                .iter()
                .any(|node| node.id == "auth")
        );
        assert!(
            projection
                .side_effect_slice
                .nodes
                .iter()
                .any(|node| node.id == "ok")
        );
    }
}
