//! 视图共享的有向图拓扑:SCC 缩点、稳定拓扑层与 DAG 传递冗余识别。

use std::collections::VecDeque;

use karta_model::ordered::{OrderedMap, OrderedSet};

use karta_analysis::query::strongly_connected;

/// 一张已缩点图的确定性拓扑信息。
pub(crate) struct Topology {
    /// 按最小节点 ID 排序的强连通分量。
    pub(crate) components: Vec<Vec<String>>,
    /// 原节点 → 分量下标。
    pub(crate) component_of: OrderedMap<String, usize>,
    /// 缩点 DAG 的拓扑序（依赖方在被依赖方之前）。
    pub(crate) order: Vec<usize>,
    /// 每个分量的最长拓扑层。
    pub(crate) layers: Vec<usize>,
    /// 缩点 DAG 中可由更长的其它路径替代的原始节点对。
    pub(crate) redundant: OrderedSet<(String, String)>,
    /// 含环分量（含单节点自环）。
    cyclic_components: OrderedSet<usize>,
}

impl Topology {
    pub(crate) fn build(adjacency: &OrderedMap<String, OrderedSet<String>>) -> Self {
        let mut list_adjacency: OrderedMap<String, Vec<String>> = adjacency
            .iter()
            .map(|(node, targets)| (node.clone(), targets.iter().cloned().collect()))
            .collect();
        for targets in adjacency.values() {
            for target in targets {
                list_adjacency.entry(target.clone()).or_default();
            }
        }
        let mut components = strongly_connected(&list_adjacency);
        for component in &mut components {
            component.sort();
        }
        components.sort();
        let component_of: OrderedMap<String, usize> = components
            .iter()
            .enumerate()
            .flat_map(|(index, component)| component.iter().map(move |node| (node.clone(), index)))
            .collect();

        let mut dag: OrderedMap<usize, OrderedSet<usize>> = (0..components.len())
            .map(|index| (index, OrderedSet::new()))
            .collect();
        let mut reverse: OrderedMap<usize, OrderedSet<usize>> = dag.clone();
        let mut cyclic_components = OrderedSet::new();
        for (src, targets) in adjacency {
            let Some(&src_component) = component_of.get(src) else {
                continue;
            };
            for dst in targets {
                let Some(&dst_component) = component_of.get(dst) else {
                    continue;
                };
                if src_component == dst_component {
                    if src == dst || components[src_component].len() > 1 {
                        cyclic_components.insert(src_component);
                    }
                    continue;
                }
                dag.entry(src_component).or_default().insert(dst_component);
                reverse
                    .entry(dst_component)
                    .or_default()
                    .insert(src_component);
            }
        }

        let mut indegree: OrderedMap<usize, usize> = (0..components.len())
            .map(|index| (index, reverse.get(&index).map_or(0, OrderedSet::len)))
            .collect();
        let mut ready: VecDeque<usize> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(index, _)| *index)
            .collect();
        let mut order = Vec::with_capacity(components.len());
        while let Some(node) = ready.pop_front() {
            order.push(node);
            for next in dag.get(&node).into_iter().flatten() {
                if let Some(degree) = indegree.get_mut(next) {
                    *degree = degree.saturating_sub(1);
                    if *degree == 0 {
                        ready.push_back(*next);
                    }
                }
            }
        }
        // SCC 缩点后理论上必为 DAG；即使输入异常也保持输出完整且确定。
        if order.len() != components.len() {
            let present: OrderedSet<usize> = order.iter().copied().collect();
            order.extend((0..components.len()).filter(|index| !present.contains(index)));
        }

        let mut layers = vec![0usize; components.len()];
        for node in &order {
            let layer = layers[*node];
            for next in dag.get(node).into_iter().flatten() {
                layers[*next] = layers[*next].max(layer.saturating_add(1));
            }
        }

        // 反向拓扑递推可达闭包；直接边 u→v 冗余当且仅当另一个直接后继能到 v。
        let mut reachable: OrderedMap<usize, OrderedSet<usize>> = OrderedMap::new();
        for node in order.iter().rev() {
            let mut targets = OrderedSet::new();
            for next in dag.get(node).into_iter().flatten() {
                targets.insert(*next);
                if let Some(descendants) = reachable.get(next) {
                    targets.extend(descendants.iter().copied());
                }
            }
            reachable.insert(*node, targets);
        }
        let mut redundant = OrderedSet::new();
        for (src, targets) in adjacency {
            let Some(&src_component) = component_of.get(src) else {
                continue;
            };
            for dst in targets {
                let Some(&dst_component) = component_of.get(dst) else {
                    continue;
                };
                if src_component == dst_component {
                    continue;
                }
                let has_alternative = dag
                    .get(&src_component)
                    .into_iter()
                    .flatten()
                    .filter(|next| **next != dst_component)
                    .any(|next| {
                        reachable
                            .get(next)
                            .is_some_and(|seen| seen.contains(&dst_component))
                    });
                if has_alternative {
                    redundant.insert((src.clone(), dst.clone()));
                }
            }
        }

        Self {
            components,
            component_of,
            order,
            layers,
            redundant,
            cyclic_components,
        }
    }

    pub(crate) fn component(&self, node: &str) -> Option<usize> {
        self.component_of.get(node).copied()
    }

    pub(crate) fn layer(&self, node: &str) -> usize {
        self.component(node)
            .and_then(|component| self.layers.get(component).copied())
            .unwrap_or(0)
    }

    pub(crate) fn has_cycle(&self, node: &str) -> bool {
        self.component(node)
            .is_some_and(|component| self.cyclic_components.contains(&component))
    }

    pub(crate) fn is_feedback_cycle(&self, src: &str, dst: &str) -> bool {
        self.component(src)
            .zip(self.component(dst))
            .is_some_and(|(left, right)| left == right && self.cyclic_components.contains(&left))
    }

    pub(crate) fn is_transitive_redundant(&self, src: &str, dst: &str) -> bool {
        self.redundant.contains(&(src.to_string(), dst.to_string()))
    }
}
