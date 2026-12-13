//! 六语言文件边界角色、胖控制器与封装泄露识别。
//!
//! 主角色严格按 Entrypoint > ExportedApi > DataAccess > Internal 落位；次标签不
//! 覆盖主角色。公开门面同时供领域视图与 `domain::api` 反射规则使用，避免两套答案。

use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{Edge, EdgeScope, Graph, NodeKind, Relation};

use super::super::ArchSpec;
use super::{AffinityData, CandidateAssignment, DomainBoundaryRole, DomainEvidence};

/// 角色计算的内部结果。
#[derive(Debug, Clone, Default)]
pub(crate) struct RoleFacts {
    pub(crate) primary: DomainBoundaryRole,
    pub(crate) secondary_roles: Vec<String>,
    pub(crate) encapsulation_leak: bool,
    pub(crate) leak_evidence: Vec<DomainEvidence>,
    pub(crate) mixed_direct_db_access: bool,
    pub(crate) line: Option<u32>,
}

/// 对全部文件分类；Dock 文件仍保留数据访问等事实，但不参与业务域泄露判定。
pub(crate) fn classify_roles(
    graph: &Graph,
    data: &AffinityData,
    assignments: &[CandidateAssignment],
    spec: Option<&ArchSpec>,
) -> Vec<RoleFacts> {
    let file_ids: BTreeMap<&str, usize> = data
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.as_str(), index))
        .collect();
    let mut incoming = vec![Vec::<(usize, &Edge)>::new(); data.len()];
    let mut outgoing = vec![Vec::<(usize, &Edge)>::new(); data.len()];
    // HandledBy / SubscribesEvent 的端点 → Handler 方向与文件级聚合相反，
    // 单遍建表避免 `entrypoint_line` 逐文件全图扫描；来源无法落文件时同样计入。
    let mut handler_lines = vec![Vec::<&Edge>::new(); data.len()];
    for edge in graph.edges() {
        let dst_index = graph
            .node(&edge.dst)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied();
        if let Some(dst) = dst_index
            && matches!(
                edge.relation,
                Relation::HandledBy | Relation::SubscribesEvent
            )
        {
            handler_lines[dst].push(edge);
        }
        let Some(src) = graph
            .node(&edge.src)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied()
        else {
            continue;
        };
        let dst = dst_index.unwrap_or(usize::MAX);
        outgoing[src].push((dst, edge));
        if let Some(slot) = incoming.get_mut(dst) {
            slot.push((src, edge));
        }
    }
    // 入口函数行号一次建表，替代 `entrypoint_line` 中逐文件的全图节点扫描。
    let mut entry_lines = vec![BTreeSet::<u32>::new(); data.len()];
    for node in graph.nodes() {
        if node.kind != NodeKind::Function
            || !matches!(node.label.as_str(), "main" | "run_cli" | "cli_main")
        {
            continue;
        }
        if let Some(index) = file_ids.get(node.file.as_str()) {
            entry_lines[*index].insert(node.line);
        }
    }

    let mut result = Vec::with_capacity(data.len());
    for file in 0..data.len() {
        let domain = assignments[file].domain;
        let cross_incoming: Vec<(usize, &Edge)> = incoming[file]
            .iter()
            .filter(|(src, edge)| {
                is_cross_domain(assignments, *src, file)
                    && matches!(edge.scope, EdgeScope::Production | EdgeScope::TypeOnly)
            })
            .map(|(src, edge)| (*src, *edge))
            .collect();
        let production_cross_incoming = cross_incoming
            .iter()
            .filter(|(_, edge)| edge.scope == EdgeScope::Production)
            .count();
        let entry_line = entrypoint_line(&outgoing[file], &handler_lines[file], &entry_lines[file]);
        let has_external_code_incoming = cross_incoming.iter().any(|(_, edge)| {
            matches!(
                edge.relation,
                Relation::Imports | Relation::Calls | Relation::References
            ) && edge.scope == EdgeScope::Production
        });
        let entrypoint = entry_line.is_some() && !has_external_code_incoming;
        let configured = spec.and_then(|spec| domain.and_then(|domain| spec.domains.get(domain)));
        let configured_export =
            configured.is_some_and(|domain| domain.is_exported_api(&data.files[file]));
        // 一旦配置了 `exported_api_globs`，它就是唯一对外门面边界：未命中的
        // Go/Java/`mod.rs` 默认公开路径不再自动视为 ExportedApi（P1-4）。
        let explicit_facade_boundary =
            configured.is_some_and(|domain| !domain.exported_api_globs.is_empty());
        let exported = configured_export
            || (!explicit_facade_boundary
                && production_cross_incoming > 0
                && is_public_facade(&data.files[file]));
        let (data_access, direct_db) = data_access_facts(&outgoing[file]);
        let primary = if entrypoint {
            DomainBoundaryRole::Entrypoint
        } else if exported {
            DomainBoundaryRole::ExportedApi
        } else if data_access {
            DomainBoundaryRole::DataAccess
        } else {
            DomainBoundaryRole::Internal
        };
        let mixed = entrypoint && direct_db;
        // 泄露判定的“私有”与角色同源：显式门面域内未导出的文件一律视为私有，
        // 未配置 glob 时才回退到路径约定。
        let private = !exported && (is_private_path(&data.files[file]) || explicit_facade_boundary);
        let mut leak_evidence = Vec::new();
        if private && domain.is_some() {
            for (src, edge) in cross_incoming.iter().filter(|(_, edge)| {
                edge.scope == EdgeScope::Production
                    && matches!(
                        edge.relation,
                        Relation::Imports | Relation::Calls | Relation::References
                    )
            }) {
                leak_evidence.push(DomainEvidence {
                    file: data.files[*src].clone(),
                    line: edge.line,
                    label: Some(edge.relation.as_str().to_string()),
                    target: Some(data.files[file].clone()),
                    kind: Some("encapsulation_leak".to_string()),
                });
            }
            leak_evidence.sort_by(|left, right| {
                left.file
                    .cmp(&right.file)
                    .then_with(|| left.line.cmp(&right.line))
                    .then_with(|| left.target.cmp(&right.target))
            });
            leak_evidence.dedup();
            leak_evidence.truncate(10);
        }
        let mut secondary_roles = Vec::new();
        if mixed {
            secondary_roles.push("mixed_direct_db_access".to_string());
        }
        result.push(RoleFacts {
            primary,
            secondary_roles,
            encapsulation_leak: !leak_evidence.is_empty(),
            leak_evidence,
            mixed_direct_db_access: mixed,
            line: entry_line,
        });
    }
    result
}

fn is_cross_domain(assignments: &[CandidateAssignment], src: usize, dst: usize) -> bool {
    match (assignments[src].domain, assignments[dst].domain) {
        (Some(src), Some(dst)) => src != dst,
        (None, Some(_)) | (Some(_), None) => assignments[src].dock != assignments[dst].dock,
        (None, None) => assignments[src].dock != assignments[dst].dock,
    }
}

/// 入口行号：只读本文件已建好的出边、Handler 入边与入口函数行号索引，不再全图扫描。
fn entrypoint_line(
    outgoing: &[(usize, &Edge)],
    handler_lines: &[&Edge],
    entry_lines: &BTreeSet<u32>,
) -> Option<u32> {
    let mut lines = BTreeSet::new();
    for (_, edge) in outgoing {
        if matches!(edge.relation, Relation::SubscribesEvent) {
            lines.insert(edge.line);
        }
    }
    for edge in handler_lines {
        lines.insert(edge.line);
    }
    lines.extend(entry_lines.iter().copied());
    if let Some(line) = lines.into_iter().find(|line| *line > 0) {
        return Some(line);
    }
    // 入口函数位于第 0 行时仍视为入口（行号未知）。
    (!entry_lines.is_empty()).then_some(0)
}

fn data_access_facts(outgoing: &[(usize, &Edge)]) -> (bool, bool) {
    let mut data_access = false;
    let mut direct_db = false;
    for (_, edge) in outgoing {
        if matches!(
            edge.relation,
            Relation::ReadsTable
                | Relation::WritesTable
                | Relation::CallsEndpoint
                | Relation::PublishesEvent
        ) {
            data_access = true;
        }
        if matches!(edge.relation, Relation::ReadsTable | Relation::WritesTable) {
            direct_db = true;
        }
    }
    (data_access, direct_db)
}

/// 语言级公开门面路径约定。调用方还需满足跨域生产入边（显式 glob 除外）。
pub(crate) fn is_public_facade(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if lower.ends_with(".proto") || matches!(name, "openapi.yaml" | "openapi.yml" | "openapi.json")
    {
        return true;
    }
    if matches!(
        name,
        "lib.rs" | "__init__.py" | "index.ts" | "index.tsx" | "index.js" | "index.jsx"
    ) {
        return true;
    }
    if matches!(name, "mod.rs" | "index.mts" | "index.cts") {
        return true;
    }
    if (lower.ends_with(".h") || lower.ends_with(".hh") || lower.ends_with(".hpp"))
        && lower.split('/').any(|segment| segment == "include")
    {
        return true;
    }
    if lower.ends_with(".go") {
        return !is_private_path(&lower);
    }
    if lower.ends_with(".java") {
        return !is_private_path(&lower);
    }
    false
}

fn is_private_path(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    segments.contains(&"internal")
        || lower.contains(".internal.")
        || segments.contains(&"private")
        || lower
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with('_') && name != "__init__.py")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Confidence, Node, Provenance};
    use crate::view::DomainProvenanceTier;
    use crate::view::domain_engine::weights::build_structural_affinity;
    use crate::view::{ArchDomain, ArchDomainKind, ArchSpec};

    fn node(path: &str, kind: NodeKind, name: &str) -> Node {
        Node {
            id: if kind == NodeKind::File {
                format!("file:{path}")
            } else {
                format!("{path}::{name}")
            },
            label: name.into(),
            kind,
            file: path.into(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("go".into()),
        }
    }

    fn call(src: &str, dst: &str) -> Edge {
        Edge {
            src: format!("{src}::call"),
            dst: format!("{dst}::handle"),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 4,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn spec_with_facades(exported: &[&str]) -> ArchSpec {
        ArchSpec {
            version: crate::view::ARCH_SPEC_VERSION,
            domains: vec![
                ArchDomain {
                    id: "order".into(),
                    kind: ArchDomainKind::Closed,
                    include_globs: vec!["order/**".into()],
                    exported_api_globs: exported.iter().map(|glob| (*glob).to_string()).collect(),
                    ..ArchDomain::default()
                },
                ArchDomain {
                    id: "billing".into(),
                    kind: ArchDomainKind::Closed,
                    include_globs: vec!["billing/**".into()],
                    ..ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        }
    }

    fn roles_fixture(exported: &[&str]) -> (Vec<RoleFacts>, Vec<String>) {
        let mut graph = Graph::new();
        let files = [
            "order/api/public.go",
            "order/service.go",
            "order/mod.rs",
            "billing/client.go",
        ];
        for file in files {
            graph.add_node(node(file, NodeKind::File, file));
            graph.add_node(node(file, NodeKind::Function, "handle"));
            graph.add_node(node(file, NodeKind::Function, "call"));
        }
        for target in ["order/api/public.go", "order/service.go", "order/mod.rs"] {
            graph.add_edge(call("billing/client.go", target));
        }
        let data = build_structural_affinity(&graph, 1.0);
        let assignments = data
            .files
            .iter()
            .map(|file| CandidateAssignment {
                domain: Some(usize::from(file.starts_with("billing/"))),
                scores: vec![(usize::from(file.starts_with("billing/")), 1.0)],
                locked: false,
                anchor_direct: false,
                dock: None,
                tier: DomainProvenanceTier::MultiSignalConsensus,
            })
            .collect::<Vec<_>>();
        let spec = spec_with_facades(exported);
        (
            classify_roles(&graph, &data, &assignments, Some(&spec)),
            data.files,
        )
    }

    #[test]
    fn explicit_exported_api_globs_override_default_language_facades() {
        let (roles, files) = roles_fixture(&["order/api/**"]);
        let role = |path: &str| &roles[files.iter().position(|file| file == path).expect("path")];
        assert_eq!(
            role("order/api/public.go").primary,
            DomainBoundaryRole::ExportedApi
        );
        // Go 非 internal 路径与 mod.rs 都是语言默认公开门面，但显式 glob 未放行。
        assert_eq!(
            role("order/service.go").primary,
            DomainBoundaryRole::Internal
        );
        assert_eq!(role("order/mod.rs").primary, DomainBoundaryRole::Internal);
        // 私有判定与角色同源：未导出即私有，跨域生产入边构成封装泄露。
        assert!(role("order/service.go").encapsulation_leak);
        assert!(role("order/mod.rs").encapsulation_leak);
        assert!(!role("order/api/public.go").encapsulation_leak);
    }

    #[test]
    fn default_language_facades_still_apply_without_explicit_globs() {
        let (roles, files) = roles_fixture(&[]);
        let role = |path: &str| &roles[files.iter().position(|file| file == path).expect("path")];
        assert_eq!(
            role("order/service.go").primary,
            DomainBoundaryRole::ExportedApi
        );
        assert!(!role("order/service.go").encapsulation_leak);
    }

    #[test]
    fn six_language_facades_and_private_paths_are_stable() {
        for path in [
            "rust/src/lib.rs",
            "web/src/index.ts",
            "python/order/__init__.py",
            "go/order/service.go",
            "java/com/acme/order/Api.java",
            "cpp/include/order/api.hpp",
            "proto/order.proto",
        ] {
            assert!(is_public_facade(path), "{path}");
        }
        assert!(!is_public_facade("go/order/internal/store.go"));
        assert!(!is_public_facade("java/com/acme/order/internal/Store.java"));
        assert!(is_private_path("go/order/internal/store.go"));
        assert!(is_private_path("python/order/_store.py"));
        assert!(!is_private_path("python/order/__init__.py"));
    }
}
