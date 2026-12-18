//! 物理包/目录与逻辑业务域的 Alluvial 投影。
//!
//! 左列使用与架构视图相同的 `group_of` 物理口径，右列直接消费图 2 文件事实。
//! Ribbon 的文件与 LOC 从同一批文件累加，保证两侧总高和样本文件完全守恒。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::domain_engine::metrics::alignment_metrics;
use super::domain_engine::{DomainFile, DomainGovernanceView};
use karta_model::hierarchy::group_of;

/// Alluvial 左右节点语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainAlignmentNodeKind {
    /// Crate/Package。
    Package,
    /// 顶层目录。
    TopDir,
    /// 业务域。
    Domain,
    /// SharedKernel。
    SharedKernel,
    /// SharedContract。
    SharedContract,
    /// Infra。
    Infra,
    /// Unassigned。
    Unassigned,
}

/// Alluvial 一列中的节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainAlignmentNode {
    /// 稳定节点 ID。
    pub id: String,
    /// 展示名。
    pub label: String,
    /// 节点语义。
    pub kind: DomainAlignmentNodeKind,
    /// 文件数。
    pub file_count: usize,
    /// LOC 汇总。
    pub loc: u64,
}

/// 物理—逻辑流带。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignmentRibbon {
    /// 左侧节点 ID。
    pub left_id: String,
    /// 右侧节点 ID。
    pub right_id: String,
    /// 文件数。
    pub file_count: usize,
    /// LOC 汇总。
    pub loc: u64,
    /// 是否不是该物理组的主逻辑域。
    pub is_misplaced: bool,
    /// 最多五个样本文件。
    pub sample_files: Vec<String>,
}

/// 物理—逻辑映射与扁平全局指标。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DomainAlignmentView {
    /// 左列物理组。
    pub left_nodes: Vec<DomainAlignmentNode>,
    /// 右列逻辑域/Dock。
    pub right_nodes: Vec<DomainAlignmentNode>,
    /// 流带。
    pub ribbons: Vec<AlignmentRibbon>,
    /// V-measure。
    pub v_measure: f64,
    /// 同质性。
    pub homogeneity: f64,
    /// 完整性。
    pub completeness: f64,
    /// 平均 DoS。
    pub mean_dos: f64,
    /// 平均 DoF。
    pub mean_dof: f64,
    /// 目录纯度。
    pub directory_purity: f64,
}

/// 从统一治理事实源生成映射，不重新计算归属。
pub fn domain_alignment_view(governance: &DomainGovernanceView) -> DomainAlignmentView {
    let labels = governance
        .domains
        .iter()
        .map(|domain| (domain.id.as_str(), domain.label.as_str()))
        .collect::<BTreeMap<_, _>>();
    let files = governance
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(governance.dock.iter().flat_map(|dock| dock.files.iter()))
        .collect::<Vec<_>>();
    let metrics = alignment_metrics(
        &files
            .iter()
            .map(|file| (*file).clone())
            .collect::<Vec<DomainFile>>(),
    );

    #[derive(Default)]
    struct Aggregate {
        file_count: usize,
        loc: u64,
        samples: BTreeSet<String>,
    }
    let mut left = BTreeMap::<String, Aggregate>::new();
    let mut right = BTreeMap::<String, Aggregate>::new();
    let mut ribbons = BTreeMap::<(String, String), Aggregate>::new();
    let mut physical_dominant = BTreeMap::<String, BTreeMap<String, usize>>::new();
    for file in &files {
        let group = group_of(&file.file);
        let left_entry = left.entry(group.clone()).or_default();
        left_entry.file_count += 1;
        left_entry.loc += file.loc;
        let right_entry = right.entry(file.domain_id.clone()).or_default();
        right_entry.file_count += 1;
        right_entry.loc += file.loc;
        let ribbon = ribbons
            .entry((group.clone(), file.domain_id.clone()))
            .or_default();
        ribbon.file_count += 1;
        ribbon.loc += file.loc;
        if ribbon.samples.len() < 5 {
            ribbon.samples.insert(file.file.clone());
        }
        *physical_dominant
            .entry(group)
            .or_default()
            .entry(file.domain_id.clone())
            .or_insert(0) += 1;
    }
    let dominant = physical_dominant
        .into_iter()
        .map(|(group, counts)| {
            let domain = counts
                .into_iter()
                .max_by(|left, right| left.1.cmp(&right.1).then_with(|| right.0.cmp(&left.0)))
                .map(|(domain, _)| domain)
                .unwrap_or_default();
            (group, domain)
        })
        .collect::<BTreeMap<_, _>>();
    let mut left_nodes = left
        .into_iter()
        .map(|(group, aggregate)| DomainAlignmentNode {
            id: physical_id(&group),
            label: group.clone(),
            kind: if group.starts_with("crates/") || group.starts_with("plugins/") {
                DomainAlignmentNodeKind::Package
            } else {
                DomainAlignmentNodeKind::TopDir
            },
            file_count: aggregate.file_count,
            loc: aggregate.loc,
        })
        .collect::<Vec<_>>();
    left_nodes.sort_by(|left, right| {
        right
            .file_count
            .cmp(&left.file_count)
            .then_with(|| right.loc.cmp(&left.loc))
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut right_nodes = right
        .into_iter()
        .map(|(domain, aggregate)| DomainAlignmentNode {
            id: logical_id(&domain),
            label: labels
                .get(domain.as_str())
                .copied()
                .unwrap_or(domain.as_str())
                .to_string(),
            kind: logical_kind(&domain),
            file_count: aggregate.file_count,
            loc: aggregate.loc,
        })
        .collect::<Vec<_>>();
    right_nodes.sort_by(|left, right| {
        right
            .file_count
            .cmp(&left.file_count)
            .then_with(|| right.loc.cmp(&left.loc))
            .then_with(|| left.id.cmp(&right.id))
    });
    let ribbons = ribbons
        .into_iter()
        .map(|((group, domain), aggregate)| AlignmentRibbon {
            left_id: physical_id(&group),
            right_id: logical_id(&domain),
            file_count: aggregate.file_count,
            loc: aggregate.loc,
            is_misplaced: dominant.get(&group).is_some_and(|main| main != &domain),
            sample_files: aggregate.samples.into_iter().collect(),
        })
        .collect();
    DomainAlignmentView {
        left_nodes,
        right_nodes,
        ribbons,
        v_measure: metrics.v_measure,
        homogeneity: metrics.homogeneity,
        completeness: metrics.completeness,
        mean_dos: metrics.mean_dos,
        mean_dof: metrics.mean_dof,
        directory_purity: metrics.directory_purity,
    }
}

fn physical_id(group: &str) -> String {
    if group.starts_with("crates/") || group.starts_with("plugins/") {
        format!("package:{group}")
    } else {
        format!("top_dir:{group}")
    }
}

fn logical_id(domain: &str) -> String {
    if matches!(
        domain,
        "shared_kernel" | "shared_contract" | "infra" | "unassigned"
    ) {
        format!("dock:{domain}")
    } else {
        format!("domain:{domain}")
    }
}

fn logical_kind(domain: &str) -> DomainAlignmentNodeKind {
    match domain {
        "shared_kernel" => DomainAlignmentNodeKind::SharedKernel,
        "shared_contract" => DomainAlignmentNodeKind::SharedContract,
        "infra" => DomainAlignmentNodeKind::Infra,
        "unassigned" => DomainAlignmentNodeKind::Unassigned,
        _ => DomainAlignmentNodeKind::Domain,
    }
}
