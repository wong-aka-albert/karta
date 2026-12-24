//! 跨过程副作用摘要与全仓流程索引。
//!
//! 调用图先经 Tarjan SCC 缩点，再按被调者优先的顺序做单调不动点合并。
//! 这里只处理纯数据；没有 AST、文件系统或异步运行时。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::graph::{EdgeScope, Graph, NodeKind, Relation};
use crate::language::Language;
use crate::pipeline::{
    EffectKind, FlowFileFacts, MiddlewareScope, PipelineSlot, PipelineStep, RequestPipelineIr,
    StateScope,
};

/// 副作用在路径上的模态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectModality {
    Must,
    May,
}

/// 单函数紧凑摘要。资源字符串统一放在 [`EffectSummaryTable::resource_pool`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactEffectSummary {
    pub symbol_id: u32,
    /// 本函数**无条件**出现过的副作用类别位(同一类别下具体资源的模态见
    /// [`EffectSummaryTable::resource_modalities`])。
    pub must_bits: u32,
    /// 本函数**可能**(条件分支/多态)出现的副作用类别位。
    ///
    /// 与 `must_bits` 可以重叠:同一类别下 `Must(orders)` 与 `May(audit_logs)` 并存时
    /// 两位都置位;逐资源模态以 `resource_modalities` 为准,不能只看位掩码。
    pub may_bits: u32,
    pub mutated_params: u16,
    pub tx_flags: u16,
    pub scc_id: u32,
    /// 无副作用且**直接或间接**都不抛错时才算纯工具(可安全折叠)。
    pub is_pure_utility: bool,
    pub resource_range: (u32, u32),
}

/// 查询期展开的副作用项。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SummarizedEffect {
    pub kind: EffectKind,
    pub resource: String,
    pub modality: EffectModality,
    /// `StateMut` 的逃逸范围；非状态写与旧快照为 `Unknown`。
    #[serde(default)]
    pub scope: StateScope,
}

/// 全仓函数摘要表；BTreeMap 只负责稳定索引，不参与输出迭代序假设。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectSummaryTable {
    pub summaries: BTreeMap<String, CompactEffectSummary>,
    pub resource_pool: Vec<String>,
    /// 与 [`EffectSummaryTable::resource_pool`] 一一对应的模态。
    ///
    /// 位掩码只能表达"这个函数里有没有该类副作用",同一 [`EffectKind`] 下不同资源
    /// 可能一个是 `Must`(无条件写 `orders`)、一个是 `May`(条件写 `audit_logs`)。
    /// 旧表没有这一列时退回位掩码口径(degraded but 可反序列化)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_modalities: Vec<EffectModality>,
    /// 与 [`EffectSummaryTable::resource_pool`] 一一对应的 `StateMut` 逃逸范围。
    /// 非状态写与旧表缺列时为 `Unknown`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_scopes: Vec<StateScope>,
}

impl EffectSummaryTable {
    pub fn get(&self, fn_id: &str) -> Option<&CompactEffectSummary> {
        self.summaries.get(fn_id)
    }

    /// 将紧凑位掩码和资源池切片恢复成可展示项。
    ///
    /// 模态按**资源**取,不能按 `EffectKind` 的位掩码取:同一函数既有
    /// `Must(DbWrite, orders)` 又有 `May(DbWrite, audit_logs)` 时,位掩码会
    /// 把后者误升为 `Must`。
    pub fn effects_for(&self, fn_id: &str) -> Vec<SummarizedEffect> {
        let Some(summary) = self.get(fn_id) else {
            return Vec::new();
        };
        let start = summary.resource_range.0 as usize;
        let end = summary.resource_range.1 as usize;
        let Some(resources) = self.resource_pool.get(start..end) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for (offset, resource) in resources.iter().enumerate() {
            let Some((kind, resource)) = resource.split_once(':') else {
                continue;
            };
            let Some(kind) = effect_kind_from_token(kind) else {
                continue;
            };
            let bit = 1_u32 << kind.bit();
            let modality = match self.resource_modalities.get(start + offset).copied() {
                Some(modality) => modality,
                // 旧表(没有逐资源模态):退回按位掩码判断。
                None if summary.must_bits & bit != 0 => EffectModality::Must,
                None if summary.may_bits & bit != 0 => EffectModality::May,
                None => continue,
            };
            effects.push(SummarizedEffect {
                kind,
                resource: resource.to_string(),
                modality,
                scope: self
                    .resource_scopes
                    .get(start + offset)
                    .copied()
                    .unwrap_or(StateScope::Unknown),
            });
        }
        effects.sort();
        effects.dedup();
        effects
    }

    /// 核心定长字段与共享资源的理论字节数，不含 map/字符串容器开销。
    pub fn compact_size_bytes(&self) -> usize {
        self.summaries.len() * 64
            + self.resource_pool.iter().map(String::len).sum::<usize>()
            + self.resource_modalities.len()
            + self.resource_scopes.len()
    }
}

fn effect_kind_from_token(token: &str) -> Option<EffectKind> {
    Some(match token {
        "db_read" => EffectKind::DbRead,
        "db_write" => EffectKind::DbWrite,
        "tx_begin" => EffectKind::TxBegin,
        "tx_commit" => EffectKind::TxCommit,
        "tx_rollback" => EffectKind::TxRollback,
        "tx_savepoint" => EffectKind::TxSavepoint,
        "cache_read" => EffectKind::CacheRead,
        "cache_write" => EffectKind::CacheWrite,
        "cache_invalidate" => EffectKind::CacheInvalidate,
        "event_emit" => EffectKind::EventEmit,
        "external_read" => EffectKind::ExternalRead,
        "external_write" => EffectKind::ExternalWrite,
        "state_mut" => EffectKind::StateMut,
        _ => return None,
    })
}

fn effect_kind_token(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::DbRead => "db_read",
        EffectKind::DbWrite => "db_write",
        EffectKind::TxBegin => "tx_begin",
        EffectKind::TxCommit => "tx_commit",
        EffectKind::TxRollback => "tx_rollback",
        EffectKind::TxSavepoint => "tx_savepoint",
        EffectKind::CacheRead => "cache_read",
        EffectKind::CacheWrite => "cache_write",
        EffectKind::CacheInvalidate => "cache_invalidate",
        EffectKind::EventEmit => "event_emit",
        EffectKind::ExternalRead => "external_read",
        EffectKind::ExternalWrite => "external_write",
        EffectKind::StateMut => "state_mut",
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct FunctionEffects {
    must: BTreeSet<(EffectKind, StateScope, String)>,
    may: BTreeSet<(EffectKind, StateScope, String)>,
    mutated_params: u16,
    tx_flags: u16,
}

impl FunctionEffects {
    fn insert(
        &mut self,
        kind: EffectKind,
        scope: StateScope,
        resource: String,
        modality: EffectModality,
    ) {
        let scope = if kind == EffectKind::StateMut {
            scope
        } else {
            StateScope::Unknown
        };
        match modality {
            EffectModality::Must => {
                self.must.insert((kind, scope, resource.clone()));
                self.may.remove(&(kind, scope, resource));
            }
            EffectModality::May => {
                if !self.must.contains(&(kind, scope, resource.clone())) {
                    self.may.insert((kind, scope, resource));
                }
            }
        }
    }

    fn merge(&mut self, other: &Self, downgrade: bool, same_receiver: bool) {
        for (kind, scope, resource) in &other.must {
            self.insert(
                *kind,
                propagated_scope(*kind, *scope, same_receiver),
                resource.clone(),
                if downgrade {
                    EffectModality::May
                } else {
                    EffectModality::Must
                },
            );
        }
        for (kind, scope, resource) in &other.may {
            self.insert(
                *kind,
                propagated_scope(*kind, *scope, same_receiver),
                resource.clone(),
                EffectModality::May,
            );
        }
        self.mutated_params |= other.mutated_params;
        self.tx_flags |= other.tx_flags;
    }
}

/// `SelfField` 只在同一接收者类型内传播。跨到自由函数或其它类型后，
/// 无法证明 callee 的 `self` 就是 caller 的共享对象，因此保守降级为 `Unknown`，
/// 而不是把请求内局部 builder 的写字段误报成跨请求共享写。
fn propagated_scope(kind: EffectKind, scope: StateScope, same_receiver: bool) -> StateScope {
    if kind == EffectKind::StateMut && scope == StateScope::SelfField && !same_receiver {
        StateScope::Unknown
    } else {
        scope
    }
}

/// 跨文件未解析调用事实使用目标短名；链接后的边可能是 `Type::method` 或 Go 的 `Type.method`。
fn symbol_short_name(id: &str) -> &str {
    let scoped = id.rsplit("::").next().unwrap_or(id);
    scoped.rsplit('.').next().unwrap_or(scoped)
}

/// 从稳定方法 ID 还原接收者类型短名（`file::Type::method` / `file::mod::Type::method`）。
fn receiver_owner(graph: &Graph, fn_id: &str) -> Option<String> {
    let node = graph.node(fn_id)?;
    if node.kind != NodeKind::Method {
        return None;
    }
    let scoped = fn_id.strip_prefix(&format!("{}::", node.file))?;
    let mut segments = scoped.rsplit("::");
    let _method = segments.next()?;
    segments.next().map(str::to_string)
}

/// 可持久化流程索引：逐文件事实、端点管道与跨过程摘要。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowIndex {
    pub files: BTreeMap<String, FlowFileFacts>,
    pub pipelines: BTreeMap<String, RequestPipelineIr>,
    pub effect_summary: EffectSummaryTable,
}

impl FlowIndex {
    /// 从完整文件事实集与当前图重建派生数据。
    pub fn build(graph: &Graph, mut files: BTreeMap<String, FlowFileFacts>) -> Self {
        for facts in files.values_mut() {
            facts.normalize();
        }
        let pipelines = assemble_pipelines(graph, &files);
        let effect_summary = build_effect_summary(graph, &files);
        Self {
            files,
            pipelines,
            effect_summary,
        }
    }

    pub fn pipeline(&self, entry_id: &str) -> Option<&RequestPipelineIr> {
        self.pipelines.get(entry_id)
    }

    pub fn summary(&self, fn_id: &str) -> Option<&CompactEffectSummary> {
        self.effect_summary.get(fn_id)
    }
}

fn assemble_pipelines(
    graph: &Graph,
    files: &BTreeMap<String, FlowFileFacts>,
) -> BTreeMap<String, RequestPipelineIr> {
    let middlewares: Vec<_> = files
        .values()
        .flat_map(|facts| facts.middlewares.iter())
        .collect();
    let exceptions: Vec<_> = files
        .values()
        .flat_map(|facts| facts.exception_mappings.iter())
        .collect();
    let clients: Vec<_> = files
        .values()
        .flat_map(|facts| facts.frontend_clients.iter())
        .collect();
    let mut entries: Vec<_> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::ApiEndpoint)
        .map(|node| node.id.clone())
        .collect();
    entries.sort();
    let mut output = BTreeMap::new();
    for entry_id in entries {
        let mut pipeline = RequestPipelineIr::empty(entry_id.clone());
        pipeline.handler_ids = graph
            .out_edges(&entry_id)
            .filter(|edge| edge.relation == Relation::HandledBy)
            .map(|edge| edge.dst.clone())
            .collect();
        pipeline.handler_ids.sort();
        let handler_languages: Vec<Language> = pipeline
            .handler_ids
            .iter()
            .filter_map(|id| graph.node(id))
            .map(|node| Language::from_path(&node.file).unwrap_or(Language::Other))
            .collect();
        let global_applies = |file: &str| {
            handler_languages.is_empty()
                || handler_languages.contains(&Language::from_path(file).unwrap_or(Language::Other))
        };
        pipeline.push(
            PipelineSlot::RouteMatch,
            PipelineStep {
                id: format!("{entry_id}::route_match"),
                label: "Route match".into(),
                order: 0,
                file: graph
                    .node(&entry_id)
                    .map_or_else(String::new, |node| node.file.clone()),
                line: graph.node(&entry_id).map_or(0, |node| node.line),
                framework: "router".into(),
                continuation_line: None,
                abort_status: Some(404),
                abort_requires_guard: false,
                skips_post_on_exception: false,
                after_response: false,
                matched_routes_only: true,
            },
        );
        for binding in &middlewares {
            let applies = binding.endpoint_id.as_deref() == Some(entry_id.as_str())
                || binding
                    .handler_id
                    .as_ref()
                    .is_some_and(|handler| pipeline.handler_ids.contains(handler))
                || (binding.endpoint_id.is_none()
                    && binding.handler_id.is_none()
                    && matches!(binding.scope, MiddlewareScope::Global)
                    && global_applies(&binding.file));
            if applies {
                pipeline.push(binding.slot, PipelineStep::from(*binding));
            }
        }
        for handler_id in pipeline.handler_ids.clone() {
            if let Some(node) = graph.node(&handler_id) {
                pipeline.push(
                    PipelineSlot::HandlerCore,
                    PipelineStep {
                        id: handler_id.clone(),
                        label: node.label.clone(),
                        order: 0,
                        file: node.file.clone(),
                        line: node.line,
                        framework: "handler".into(),
                        continuation_line: None,
                        abort_status: None,
                        abort_requires_guard: false,
                        skips_post_on_exception: false,
                        after_response: false,
                        matched_routes_only: true,
                    },
                );
            }
        }
        pipeline.exceptions = exceptions
            .iter()
            .filter(|mapping| {
                (mapping.global && global_applies(&mapping.file))
                    || mapping.endpoint_id.as_deref() == Some(entry_id.as_str())
                    || mapping
                        .handler_id
                        .as_ref()
                        .is_some_and(|handler| pipeline.handler_ids.contains(handler))
            })
            .map(|mapping| (*mapping).clone())
            .collect();
        pipeline.frontend_clients = clients
            .iter()
            .filter(|fact| {
                fact.endpoint_id.as_deref() == Some(entry_id.as_str())
                    || (fact.endpoint_id.is_none()
                        && fact.owner_fn.as_ref().is_some_and(|owner| {
                            graph.out_edges(owner).any(|edge| {
                                edge.relation == Relation::CallsEndpoint && edge.dst == entry_id
                            })
                        }))
                    // 同文件回退只用于"抽取期没能把拦截器绑到具体端点"的事实:
                    // 已绑定端点 A 的拦截器不能因为同文件另一个调用方调用了 B 就泄漏到 B。
                    || (fact.endpoint_id.is_none()
                        && graph.in_edges(&entry_id).any(|edge| {
                            edge.relation == Relation::CallsEndpoint
                                && graph
                                    .node(&edge.src)
                                    .is_some_and(|caller| caller.file == fact.file)
                        }))
            })
            .map(|fact| (*fact).clone())
            .collect();
        pipeline.normalize();
        output.insert(entry_id, pipeline);
    }
    output
}

#[derive(Debug)]
struct CallSite {
    callee: String,
    line: u32,
    conditional: bool,
    dynamic: bool,
    /// 调用双方是否属于同一接收者类型；只有此时才能把 `SelfField` 视为同一对象。
    same_receiver: bool,
}

/// 从生产调用图构建紧凑摘要。公开给核心算法测试和无文件 WASM 使用。
pub fn build_effect_summary(
    graph: &Graph,
    files: &BTreeMap<String, FlowFileFacts>,
) -> EffectSummaryTable {
    let mut functions: BTreeSet<String> = graph
        .nodes()
        .filter(|node| matches!(node.kind, NodeKind::Function | NodeKind::Method))
        .map(|node| node.id.clone())
        .collect();
    for facts in files.values() {
        functions.extend(facts.raw_effects.iter().map(|effect| effect.fn_id.clone()));
        functions.extend(facts.may_throw.iter().map(|fact| fact.fn_id.clone()));
    }

    let modalities: BTreeMap<(String, String, u32), (bool, bool)> = files
        .values()
        .flat_map(|facts| facts.call_modalities.iter())
        .map(|fact| {
            (
                (fact.caller.clone(), fact.callee.clone(), fact.line),
                (fact.conditional, fact.dynamic),
            )
        })
        .collect();
    let mut callsite_counts: BTreeMap<(String, u32), usize> = BTreeMap::new();
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Calls && edge.scope == EdgeScope::Production)
    {
        *callsite_counts
            .entry((edge.src.clone(), edge.line))
            .or_default() += 1;
    }
    let mut adjacency: BTreeMap<String, Vec<CallSite>> = BTreeMap::new();
    for edge in graph.edges().iter().filter(|edge| {
        edge.relation == Relation::Calls
            && edge.scope == EdgeScope::Production
            && functions.contains(&edge.src)
            && functions.contains(&edge.dst)
    }) {
        let (conditional, dynamic) = modalities
            .get(&(edge.src.clone(), edge.dst.clone(), edge.line))
            .or_else(|| {
                modalities.get(&(
                    edge.src.clone(),
                    symbol_short_name(&edge.dst).to_string(),
                    edge.line,
                ))
            })
            .copied()
            .unwrap_or((false, false));
        let same_receiver = match (
            receiver_owner(graph, &edge.src),
            receiver_owner(graph, &edge.dst),
        ) {
            (Some(caller), Some(callee)) => caller == callee,
            _ => false,
        };
        adjacency
            .entry(edge.src.clone())
            .or_default()
            .push(CallSite {
                callee: edge.dst.clone(),
                line: edge.line,
                conditional,
                dynamic: dynamic
                    || callsite_counts
                        .get(&(edge.src.clone(), edge.line))
                        .copied()
                        .unwrap_or(0)
                        > 1,
                same_receiver,
            });
    }
    for sites in adjacency.values_mut() {
        sites.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.callee.cmp(&right.callee))
        });
        sites.dedup_by(|left, right| left.callee == right.callee && left.line == right.line);
    }

    let components = tarjan_scc(&functions, &adjacency);
    let mut scc_of = BTreeMap::new();
    for (scc_id, component) in components.iter().enumerate() {
        for function in component {
            scc_of.insert(function.clone(), scc_id);
        }
    }
    // 抛出事实沿调用图反向传播:被调者会抛错,调用方也可能把错误带出去。
    // 折叠纯工具函数时若忽略这条传播,会把 `validate() -> check_auth()` 的 401 路径吞掉。
    let direct_throwers: BTreeSet<String> = files
        .values()
        .flat_map(|facts| facts.may_throw.iter())
        .map(|fact| fact.fn_id.clone())
        .collect();
    let throwers = transitive_throwers(&functions, &adjacency, &direct_throwers);
    let mut direct: BTreeMap<String, FunctionEffects> = functions
        .iter()
        .map(|function| (function.clone(), FunctionEffects::default()))
        .collect();
    for facts in files.values() {
        for effect in &facts.raw_effects {
            let summary = direct.entry(effect.fn_id.clone()).or_default();
            summary.insert(
                effect.kind,
                effect.scope,
                effect.resource.clone(),
                if effect.conditional {
                    EffectModality::May
                } else {
                    EffectModality::Must
                },
            );
            if let Some(param) = effect.mutated_param.filter(|param| *param < 16) {
                summary.mutated_params |= 1_u16 << param;
            }
            if effect.tx_escaped {
                summary.tx_flags |= 1;
            }
            if effect.transactional_outbox {
                summary.tx_flags |= 2;
            }
        }
    }

    let mut scc_dag: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut indegree: BTreeMap<usize, usize> = BTreeMap::new();
    for (caller, sites) in &adjacency {
        let Some(&from) = scc_of.get(caller) else {
            continue;
        };
        for site in sites {
            let Some(&to) = scc_of.get(&site.callee) else {
                continue;
            };
            if from != to && scc_dag.entry(from).or_default().insert(to) {
                *indegree.entry(to).or_default() += 1;
            }
        }
    }
    let mut queue: VecDeque<usize> = (0..components.len())
        .filter(|scc| indegree.get(scc).copied().unwrap_or(0) == 0)
        .collect();
    let mut topo = Vec::new();
    while let Some(scc) = queue.pop_front() {
        topo.push(scc);
        for next in scc_dag.get(&scc).into_iter().flatten() {
            let degree = indegree.entry(*next).or_default();
            *degree = degree.saturating_sub(1);
            if *degree == 0 {
                queue.push_back(*next);
            }
        }
    }

    let mut resolved: BTreeMap<String, FunctionEffects> = BTreeMap::new();
    for &scc_id in topo.iter().rev() {
        let component = &components[scc_id];
        let mut work: BTreeMap<String, FunctionEffects> = component
            .iter()
            .map(|function| {
                (
                    function.clone(),
                    direct.get(function).cloned().unwrap_or_default(),
                )
            })
            .collect();
        loop {
            let next: BTreeMap<String, FunctionEffects> = component
                .iter()
                .map(|function| {
                    let mut value = direct.get(function).cloned().unwrap_or_default();
                    for site in adjacency.get(function).into_iter().flatten() {
                        let callee = if scc_of.get(&site.callee) == Some(&scc_id) {
                            work.get(&site.callee)
                        } else {
                            resolved.get(&site.callee)
                        };
                        if let Some(callee) = callee {
                            value.merge(
                                callee,
                                site.conditional || site.dynamic,
                                site.same_receiver,
                            );
                        }
                    }
                    (function.clone(), value)
                })
                .collect();
            if next == work {
                break;
            }
            work = next;
        }
        resolved.extend(work);
    }
    // DAG 理论上覆盖所有 SCC；异常输入也保守保留直接事实。
    for (scc_id, component) in components.iter().enumerate() {
        if component
            .iter()
            .any(|function| resolved.contains_key(function))
        {
            continue;
        }
        for function in component {
            resolved.insert(
                function.clone(),
                direct.get(function).cloned().unwrap_or_default(),
            );
        }
        let _ = scc_id;
    }

    let mut table = EffectSummaryTable::default();
    for (symbol_id, function) in functions.iter().enumerate() {
        let effects = resolved.get(function).cloned().unwrap_or_default();
        let mut resources: Vec<(String, EffectModality, StateScope)> = effects
            .must
            .iter()
            .map(|(kind, scope, resource)| {
                (
                    format!("{}:{resource}", effect_kind_token(*kind)),
                    EffectModality::Must,
                    *scope,
                )
            })
            .chain(effects.may.iter().map(|(kind, scope, resource)| {
                (
                    format!("{}:{resource}", effect_kind_token(*kind)),
                    EffectModality::May,
                    *scope,
                )
            }))
            .collect();
        resources.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.2.cmp(&right.2)));
        resources.dedup_by(|left, right| left.0 == right.0 && left.2 == right.2);
        let start = u32::try_from(table.resource_pool.len()).unwrap_or(u32::MAX);
        table
            .resource_pool
            .extend(resources.iter().map(|(resource, _, _)| resource.clone()));
        table
            .resource_modalities
            .extend(resources.iter().map(|(_, modality, _)| *modality));
        table
            .resource_scopes
            .extend(resources.iter().map(|(_, _, scope)| *scope));
        let end = u32::try_from(table.resource_pool.len()).unwrap_or(u32::MAX);
        let bits = |items: &BTreeSet<(EffectKind, StateScope, String)>| {
            items
                .iter()
                .fold(0_u32, |bits, (kind, _, _)| bits | (1_u32 << kind.bit()))
        };
        let must_bits = bits(&effects.must);
        // 位掩码表达"有没有该类副作用",不与 must 相减:同一类别下的 Must/May 可以
        // 并存,真实模态在 `resource_modalities` 里逐资源保存。
        let may_bits = bits(&effects.may);
        let has_throws = throwers.contains(function);
        table.summaries.insert(
            function.clone(),
            CompactEffectSummary {
                symbol_id: u32::try_from(symbol_id).unwrap_or(u32::MAX),
                must_bits,
                may_bits,
                mutated_params: effects.mutated_params,
                tx_flags: effects.tx_flags,
                scc_id: scc_of.get(function).copied().unwrap_or(0) as u32,
                is_pure_utility: must_bits == 0 && may_bits == 0 && !has_throws,
                resource_range: (start, end),
            },
        );
    }
    table
}

/// 直接抛出事实 + 沿调用图反向传播:能（直接或间接）抛错的函数集合。
///
/// 折叠判据必须用这个集合而不是"当前函数自己有没有 throw":`validate()` 里的
/// `check_auth()?` 把 401 交给上层,折叠 `validate()` 会吞掉整条失败路径。
fn transitive_throwers(
    functions: &BTreeSet<String>,
    adjacency: &BTreeMap<String, Vec<CallSite>>,
    direct: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (caller, sites) in adjacency {
        for site in sites {
            if !functions.contains(&site.callee) {
                continue;
            }
            callers
                .entry(site.callee.as_str())
                .or_default()
                .push(caller.as_str());
        }
    }
    let mut reached: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = direct
        .iter()
        .filter(|function| functions.contains(*function))
        .cloned()
        .collect();
    while let Some(callee) = queue.pop_front() {
        if !reached.insert(callee.clone()) {
            continue;
        }
        for caller in callers.get(callee.as_str()).into_iter().flatten() {
            if !reached.contains(*caller) {
                queue.push_back((*caller).to_string());
            }
        }
    }
    reached
}

/// 迭代版 Tarjan，避免深调用链导致递归栈溢出。
fn tarjan_scc(
    functions: &BTreeSet<String>,
    adjacency: &BTreeMap<String, Vec<CallSite>>,
) -> Vec<Vec<String>> {
    #[derive(Debug)]
    struct Frame {
        node: String,
        next_child: usize,
    }
    let mut next_index = 0_usize;
    let mut indices: BTreeMap<String, usize> = BTreeMap::new();
    let mut low: BTreeMap<String, usize> = BTreeMap::new();
    let mut stack = Vec::new();
    let mut on_stack: BTreeSet<String> = BTreeSet::new();
    let mut components = Vec::new();
    for root in functions {
        if indices.contains_key(root) {
            continue;
        }
        let mut frames = vec![Frame {
            node: root.clone(),
            next_child: 0,
        }];
        while let Some(frame) = frames.last_mut() {
            let node = frame.node.clone();
            if !indices.contains_key(&node) {
                indices.insert(node.clone(), next_index);
                low.insert(node.clone(), next_index);
                next_index += 1;
                stack.push(node.clone());
                on_stack.insert(node.clone());
            }
            let children = adjacency.get(&node).map_or(&[][..], Vec::as_slice);
            if frame.next_child < children.len() {
                let child = children[frame.next_child].callee.clone();
                frame.next_child += 1;
                if !indices.contains_key(&child) {
                    frames.push(Frame {
                        node: child,
                        next_child: 0,
                    });
                } else if on_stack.contains(&child) {
                    let child_index = indices.get(&child).copied().unwrap_or(0);
                    let node_low = low.entry(node).or_default();
                    *node_low = (*node_low).min(child_index);
                }
                continue;
            }
            let finished_low = low.get(&node).copied().unwrap_or(0);
            let finished_index = indices.get(&node).copied().unwrap_or(0);
            if finished_low == finished_index {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack.remove(&member);
                    component.push(member.clone());
                    if member == node {
                        break;
                    }
                }
                component.sort();
                components.push(component);
            }
            frames.pop();
            if let Some(parent) = frames.last() {
                let parent_low = low.entry(parent.node.clone()).or_default();
                *parent_low = (*parent_low).min(finished_low);
            }
        }
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Confidence, Edge, Node, Provenance};
    use crate::pipeline::RawEffect;

    fn function(graph: &mut Graph, name: &str) {
        graph.add_node(Node {
            id: name.into(),
            label: name.into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        });
    }

    fn call(graph: &mut Graph, src: &str, dst: &str, line: u32) {
        graph.add_edge(Edge {
            src: src.into(),
            dst: dst.into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        });
    }

    #[test]
    fn conditional_callee_must_becomes_may_without_downgrading_direct_calls() {
        let mut graph = Graph::new();
        for name in ["a", "b", "c", "d"] {
            function(&mut graph, name);
        }
        call(&mut graph, "a", "b", 1);
        call(&mut graph, "b", "c", 2);
        call(&mut graph, "a", "d", 3);
        let facts = FlowFileFacts {
            raw_effects: vec![
                RawEffect {
                    fn_id: "c".into(),
                    kind: EffectKind::DbWrite,
                    resource: "orders".into(),
                    ..RawEffect::default()
                },
                RawEffect {
                    fn_id: "d".into(),
                    kind: EffectKind::CacheRead,
                    resource: "users".into(),
                    ..RawEffect::default()
                },
            ],
            call_modalities: vec![crate::pipeline::CallModalityFact {
                caller: "b".into(),
                callee: "c".into(),
                line: 2,
                conditional: true,
                dynamic: false,
            }],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
        let write_bit = 1_u32 << EffectKind::DbWrite.bit();
        let read_bit = 1_u32 << EffectKind::CacheRead.bit();
        assert_ne!(
            table.get("c").map(|s| s.must_bits).unwrap_or(0) & write_bit,
            0
        );
        assert_ne!(
            table.get("b").map(|s| s.may_bits).unwrap_or(0) & write_bit,
            0
        );
        assert_ne!(
            table.get("a").map(|s| s.may_bits).unwrap_or(0) & write_bit,
            0
        );
        assert_ne!(
            table.get("a").map(|s| s.must_bits).unwrap_or(0) & read_bit,
            0
        );
    }

    #[test]
    fn conditional_short_name_fact_matches_the_linked_method_id() {
        let caller = "src/api.rs::Bridge::get_export";
        let callee = "src/bridge.rs::Bridge::current_spec";
        let mut graph = Graph::new();
        function(&mut graph, caller);
        function(&mut graph, callee);
        call(&mut graph, caller, callee, 55);
        let facts = FlowFileFacts {
            raw_effects: vec![RawEffect {
                fn_id: callee.into(),
                kind: EffectKind::StateMut,
                resource: "arch_spec".into(),
                scope: StateScope::SelfField,
                ..RawEffect::default()
            }],
            call_modalities: vec![crate::pipeline::CallModalityFact {
                caller: caller.into(),
                callee: "current_spec".into(),
                line: 55,
                conditional: true,
                dynamic: false,
            }],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/api.rs".into(), facts)]));
        let bit = 1_u32 << EffectKind::StateMut.bit();
        assert_ne!(table.get(callee).expect("callee").must_bits & bit, 0);
        assert_eq!(table.get(caller).expect("caller").must_bits & bit, 0);
        assert_ne!(table.get(caller).expect("caller").may_bits & bit, 0);
    }

    #[test]
    fn ten_thousand_empty_summaries_fit_compact_budget() {
        let mut graph = Graph::new();
        for index in 0..10_000 {
            function(&mut graph, &format!("fn_{index}"));
        }
        let table = build_effect_summary(&graph, &BTreeMap::new());
        assert_eq!(table.summaries.len(), 10_000);
        assert!(table.compact_size_bytes() <= 5 * 1024 * 1024);
    }

    #[test]
    fn frontend_interceptor_bound_to_another_endpoint_does_not_leak() {
        use crate::pipeline::ClientInterceptorFact;

        let mut graph = Graph::new();
        let left = "endpoint:http:GET:/a";
        let right = "endpoint:http:GET:/b";
        for id in [left, right] {
            graph.add_node(Node {
                id: id.into(),
                label: id.into(),
                kind: NodeKind::ApiEndpoint,
                file: "web/src/api.ts".into(),
                line: 1,
                end_line: 1,
                signature: None,
                language: None,
                doc: None,
                deprecated: false,
            });
        }
        // 同文件里的调用方同时调用 A 与 B(同文件回退会对两个端点都成立)。
        graph.add_node(Node {
            id: "web/src/api.ts::other".into(),
            label: "other".into(),
            kind: NodeKind::Function,
            file: "web/src/api.ts".into(),
            line: 2,
            end_line: 3,
            signature: None,
            language: Some("typescript".into()),
            doc: None,
            deprecated: false,
        });
        for dst in [left, right] {
            graph.add_edge(Edge {
                src: "web/src/api.ts::other".into(),
                dst: dst.into(),
                relation: Relation::CallsEndpoint,
                confidence: Confidence::Extracted,
                file: Some("web/src/api.ts".into()),
                line: 2,
                scope: EdgeScope::Production,
                provenance: Provenance::HeuristicAst,
            });
        }
        let facts = FlowFileFacts {
            frontend_clients: vec![
                ClientInterceptorFact {
                    client: "axios".into(),
                    owner_fn: None,
                    endpoint_id: Some(left.into()),
                    slot: PipelineSlot::PostTransform,
                    interceptor: "401 -> login".into(),
                    rejected_status: Some(401),
                    file: "web/src/api.ts".into(),
                    line: 3,
                    order: 1,
                },
                ClientInterceptorFact {
                    client: "fetch".into(),
                    owner_fn: None,
                    endpoint_id: None,
                    slot: PipelineSlot::PostTransform,
                    interceptor: "unbound guard".into(),
                    rejected_status: Some(500),
                    file: "web/src/api.ts".into(),
                    line: 4,
                    order: 2,
                },
            ],
            ..FlowFileFacts::default()
        };
        let index = FlowIndex::build(&graph, BTreeMap::from([("web/src/api.ts".into(), facts)]));
        let interceptors = |entry: &str| -> Vec<String> {
            index
                .pipeline(entry)
                .map(|pipeline| {
                    pipeline
                        .frontend_clients
                        .iter()
                        .map(|fact| fact.interceptor.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        let left_clients = interceptors(left);
        assert!(left_clients.contains(&"401 -> login".to_string()));
        assert!(left_clients.contains(&"unbound guard".to_string()));
        let right_clients = interceptors(right);
        assert!(
            !right_clients.contains(&"401 -> login".to_string()),
            "绑定在端点 A 的响应拦截器不得泄漏到同文件调用的端点 B: {right_clients:?}"
        );
        assert!(
            right_clients.contains(&"unbound guard".to_string()),
            "未绑定端点的拦截器仍应通过同文件调用方回退挂载"
        );
    }

    #[test]
    fn must_and_may_of_the_same_kind_keep_their_own_modality() {
        let mut graph = Graph::new();
        function(&mut graph, "f");
        let facts = FlowFileFacts {
            raw_effects: vec![
                RawEffect {
                    fn_id: "f".into(),
                    kind: EffectKind::DbWrite,
                    resource: "orders".into(),
                    ..RawEffect::default()
                },
                RawEffect {
                    fn_id: "f".into(),
                    kind: EffectKind::DbWrite,
                    resource: "audit_logs".into(),
                    conditional: true,
                    ..RawEffect::default()
                },
            ],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
        let effects = table.effects_for("f");
        assert_eq!(
            effects,
            vec![
                SummarizedEffect {
                    kind: EffectKind::DbWrite,
                    resource: "audit_logs".into(),
                    modality: EffectModality::May,
                    scope: StateScope::Unknown,
                },
                SummarizedEffect {
                    kind: EffectKind::DbWrite,
                    resource: "orders".into(),
                    modality: EffectModality::Must,
                    scope: StateScope::Unknown,
                },
            ],
            "同一 EffectKind 下的条件写不能被同名 Must 位掩码误升"
        );
        // 位掩码保留"该类副作用存在"的口径,但模态以逐资源为准。
        let summary = table.get("f").expect("缺少摘要");
        assert_ne!(summary.must_bits & (1_u32 << EffectKind::DbWrite.bit()), 0);
        assert_eq!(table.resource_modalities.len(), table.resource_pool.len());
    }

    #[test]
    fn throw_facts_propagate_to_callers_before_folding() {
        let mut graph = Graph::new();
        for name in ["handler", "validate", "check_auth", "pure"] {
            function(&mut graph, name);
        }
        call(&mut graph, "handler", "validate", 1);
        call(&mut graph, "validate", "check_auth", 2);
        let facts = FlowFileFacts {
            may_throw: vec![crate::pipeline::MayThrowFact {
                fn_id: "check_auth".into(),
                error_type: "401".into(),
                http_status: Some(401),
                file: "src/lib.rs".into(),
                line: 3,
                conditional: true,
            }],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
        for name in ["check_auth", "validate", "handler"] {
            assert!(
                !table
                    .get(name)
                    .is_some_and(|summary| summary.is_pure_utility),
                "{name} 会(直接或间接)抛错,不能被折叠成纯工具"
            );
        }
        assert!(
            table
                .get("pure")
                .is_some_and(|summary| summary.is_pure_utility),
            "无副作用且不抛错的函数仍应折叠"
        );
    }

    #[test]
    fn state_mut_scopes_survive_summary_and_json_roundtrip() {
        let mut graph = Graph::new();
        function(&mut graph, "f");
        let raw = |scope, conditional| RawEffect {
            fn_id: "f".into(),
            kind: EffectKind::StateMut,
            resource: "changed".into(),
            scope,
            conditional,
            mutated_param: (scope == StateScope::Param).then_some(1),
            ..RawEffect::default()
        };
        let facts = FlowFileFacts {
            raw_effects: vec![
                raw(StateScope::Param, false),
                raw(StateScope::SelfField, false),
                raw(StateScope::GlobalStatic, true),
                raw(StateScope::ReqContext, false),
                raw(StateScope::Session, false),
            ],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
        let effects = table.effects_for("f");
        assert_eq!(effects.len(), 5, "同名资源的 scope 不得被去重吞掉");
        for scope in [
            StateScope::Param,
            StateScope::SelfField,
            StateScope::GlobalStatic,
            StateScope::ReqContext,
            StateScope::Session,
        ] {
            assert!(effects.iter().any(|effect| effect.scope == scope));
        }
        assert!(effects.iter().any(|effect| {
            effect.scope == StateScope::GlobalStatic && effect.modality == EffectModality::May
        }));
        assert_eq!(table.resource_pool.len(), table.resource_modalities.len());
        assert_eq!(table.resource_pool.len(), table.resource_scopes.len());
        assert!(!table.get("f").expect("摘要").is_pure_utility);
        assert_eq!(table.get("f").expect("摘要").mutated_params, 2);
        let json = serde_json::to_string(&table).expect("序列化失败");
        let restored: EffectSummaryTable = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, table);
    }

    #[test]
    fn self_field_scope_only_propagates_within_the_same_receiver_type() {
        fn method(graph: &mut Graph, file: &str, owner: &str, name: &str) -> String {
            let id = format!("{file}::{owner}::{name}");
            graph.add_node(Node {
                id: id.clone(),
                label: name.into(),
                kind: NodeKind::Method,
                file: file.into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
                doc: None,
                deprecated: false,
            });
            id
        }

        let mut graph = Graph::new();
        let outer = method(&mut graph, "src/api/a.rs", "Bridge", "outer");
        let store = method(&mut graph, "src/api/b.rs", "Bridge", "store");
        let render = {
            function(&mut graph, "render");
            "render".to_string()
        };
        let insert = method(&mut graph, "src/view.rs", "LocalFlowBuilder", "insert");
        call(&mut graph, &outer, &store, 1);
        call(&mut graph, &render, &insert, 2);
        let facts = FlowFileFacts {
            raw_effects: vec![
                RawEffect {
                    fn_id: store.clone(),
                    kind: EffectKind::StateMut,
                    resource: "arch_spec".into(),
                    scope: StateScope::SelfField,
                    ..RawEffect::default()
                },
                RawEffect {
                    fn_id: insert.clone(),
                    kind: EffectKind::StateMut,
                    resource: "edges".into(),
                    scope: StateScope::SelfField,
                    ..RawEffect::default()
                },
            ],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
        assert_eq!(table.effects_for(&store)[0].scope, StateScope::SelfField);
        assert_eq!(table.effects_for(&outer)[0].scope, StateScope::SelfField);
        assert_eq!(table.effects_for(&insert)[0].scope, StateScope::SelfField);
        assert_eq!(table.effects_for(&render)[0].scope, StateScope::Unknown);
        assert!(!table.get(&render).expect("render 摘要").is_pure_utility);
    }

    #[test]
    fn legacy_table_without_resource_modalities_falls_back_to_bits() {
        // 旧图/旧快照没有逐资源模态:按位掩码口径读回,不能丢项也不能 panic。
        let table = EffectSummaryTable {
            summaries: BTreeMap::from([(
                "f".to_string(),
                CompactEffectSummary {
                    symbol_id: 0,
                    must_bits: 1_u32 << EffectKind::DbWrite.bit(),
                    may_bits: 0,
                    mutated_params: 0,
                    tx_flags: 0,
                    scc_id: 0,
                    is_pure_utility: false,
                    resource_range: (0, 1),
                },
            )]),
            resource_pool: vec!["db_write:orders".into()],
            resource_modalities: Vec::new(),
            resource_scopes: Vec::new(),
        };
        assert_eq!(
            table.effects_for("f"),
            vec![SummarizedEffect {
                kind: EffectKind::DbWrite,
                resource: "orders".into(),
                modality: EffectModality::Must,
                scope: StateScope::Unknown,
            }]
        );
        let json = serde_json::to_string(&table).expect("序列化失败");
        let restored: EffectSummaryTable = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, table);
    }

    #[test]
    fn recursive_components_converge_and_keep_both_resources() {
        let mut graph = Graph::new();
        function(&mut graph, "f");
        function(&mut graph, "g");
        call(&mut graph, "f", "g", 1);
        call(&mut graph, "g", "f", 1);
        let facts = FlowFileFacts {
            raw_effects: vec![
                RawEffect {
                    fn_id: "f".into(),
                    kind: EffectKind::DbWrite,
                    resource: "orders".into(),
                    ..RawEffect::default()
                },
                RawEffect {
                    fn_id: "g".into(),
                    kind: EffectKind::DbWrite,
                    resource: "audit_logs".into(),
                    ..RawEffect::default()
                },
            ],
            ..FlowFileFacts::default()
        };
        let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
        assert_eq!(table.effects_for("f").len(), 2);
        assert_eq!(table.effects_for("g").len(), 2);
        assert_eq!(
            table.get("f").map(|summary| summary.scc_id),
            table.get("g").map(|summary| summary.scc_id)
        );
    }
}
