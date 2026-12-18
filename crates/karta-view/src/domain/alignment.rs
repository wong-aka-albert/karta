//! 物理包/目录与逻辑业务域的 Alluvial 投影。
//!
//! 左列默认使用与架构视图相同的 `group_of` 物理口径；传入可选 `scope` 时只保留该
//! 目录作用域下的文件，并把左列细分为作用域下一级的直接子目录/文件。右列始终是
//! 当前作用域内实际关联的逻辑域，指标在当前作用域列联表上重算。
//!
//! 错放判定按**文件真实直属父目录**的纯度：同一物理目录内混有多种逻辑域时，只把
//! 少数派文件计为错放；干净的多级子目录不会因上层包是单容器而被连坐。Ribbon 的文件、
//! LOC 与错放计数从同一批文件累加，保证两侧总高和样本文件完全守恒。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::domain_engine::DomainGovernanceView;
use super::domain_engine::metrics::v_measure_from_contingency;
use karta_model::hierarchy::group_of;

/// Alluvial 左右节点语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainAlignmentNodeKind {
    /// Crate/Package。
    Package,
    /// 顶层目录。
    TopDir,
    /// 当前 `scope` 下的直接子目录。
    Directory,
    /// 当前 `scope` 下的直接文件。
    File,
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
    /// 是否含至少一个错放文件。
    pub is_misplaced: bool,
    /// 当前流带中按真实直属父目录判定为错放的文件数（`k/n` 的精确 `k`）。
    #[serde(default)]
    pub misplaced_file_count: usize,
    /// 最多五个样本文件；优先收录错放文件，不足再由正常文件补齐。
    pub sample_files: Vec<String>,
}

/// 物理—逻辑映射与当前作用域的扁平对齐指标。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DomainAlignmentView {
    /// 当前作用域；`None` 表示全局顶层口径。
    pub scope: Option<String>,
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

/// 从统一治理事实源生成全仓顶层 Alluvial 映射，不重新计算归属。
pub fn domain_alignment_view(governance: &DomainGovernanceView) -> DomainAlignmentView {
    domain_alignment_view_scoped(governance, None)
}

/// `scope = None` 时右列按 `parent` 链折叠到顶层根域，`scope = Some(_)` 时保留叶子域。
///
/// 契约：父链直接读取治理投影中保留的纯分组容器（`core` / `parsers` 等，可能 0 文件）及其 `parent`；
/// 领域引擎在投影阶段不得裁剪这些容器，前端画布/大纲展示层自行过滤空壳项。
fn domain_parent_map(governance: &DomainGovernanceView) -> BTreeMap<String, String> {
    let ids = governance
        .domains
        .iter()
        .map(|domain| domain.id.as_str())
        .collect::<BTreeSet<_>>();
    governance
        .domains
        .iter()
        .filter_map(|domain| {
            let parent = domain.parent.as_deref()?;
            (domain.id != parent && ids.contains(parent))
                .then(|| (domain.id.clone(), parent.to_string()))
        })
        .collect()
}

fn projected_domain(
    domain_id: &str,
    fold_to_root: bool,
    parents: &BTreeMap<String, String>,
) -> String {
    if !fold_to_root {
        return domain_id.to_string();
    }
    let mut current = domain_id.to_string();
    let mut visited = BTreeSet::new();
    while visited.insert(current.clone()) {
        let Some(parent) = parents.get(&current) else {
            return current;
        };
        if visited.contains(parent) {
            // 未校验治理输入里的环：忽略整条父链，回退自身。
            return domain_id.to_string();
        }
        current = parent.clone();
    }
    domain_id.to_string()
}

/// 生成可选 `scope` 下的 Alluvial 映射。
///
/// `scope` 为 `None`、空串或只含 `/`/`.` 时退回全局 `group_of` 口径，右列按治理域的
/// `parent` 链折叠到顶层根域（无 `parent` 的扁平夹具回退叶子域）；非空时按路径前缀
/// 边界过滤文件（`web` 不会匹配 `website`），左列按下一级直接子目录或直接文件分组，
/// 右列保留叶子域。错放判定始终按当前作用域内每个文件的真实直属父目录（`parent_dir`）
/// 在当前右列投影域粒度上计算：只有同目录混入非主投影域文件才计入
/// `misplaced_file_count`，干净的多级子目录不会因上层包被聚合而被误报。
pub fn domain_alignment_view_scoped(
    governance: &DomainGovernanceView,
    scope: Option<&str>,
) -> DomainAlignmentView {
    let selected_scope = scope.and_then(normalize_scope);
    let domain_parents = domain_parent_map(governance);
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

    struct SelectedFile<'a> {
        file: &'a super::domain_engine::DomainFile,
        group: PhysicalGroup,
        projected_domain: String,
        parent_dir: String,
    }

    let selected = files
        .iter()
        .copied()
        .filter_map(|file| {
            let group = physical_group(&file.file, selected_scope.as_deref())?;
            Some(SelectedFile {
                file,
                group,
                projected_domain: projected_domain(
                    &file.domain_id,
                    selected_scope.is_none(),
                    &domain_parents,
                ),
                parent_dir: parent_dir(&file.file),
            })
        })
        .collect::<Vec<_>>();

    let mut parent_counts = BTreeMap::<String, BTreeMap<String, usize>>::new();
    for item in &selected {
        *parent_counts
            .entry(item.parent_dir.clone())
            .or_default()
            .entry(item.projected_domain.clone())
            .or_insert(0) += 1;
    }
    let parent_dominant = parent_counts
        .iter()
        .map(|(dir, counts)| {
            (
                dir.clone(),
                dominant_domain_for_dir(dir, counts).unwrap_or_default(),
            )
        })
        .collect::<BTreeMap<_, _>>();

    #[derive(Default)]
    struct Aggregate {
        file_count: usize,
        loc: u64,
    }
    #[derive(Default)]
    struct RibbonAggregate {
        file_count: usize,
        loc: u64,
        misplaced_file_count: usize,
        misplaced_samples: BTreeSet<String>,
        other_samples: BTreeSet<String>,
    }
    struct LeftAggregate {
        label: String,
        kind: DomainAlignmentNodeKind,
        file_count: usize,
        loc: u64,
    }
    let mut left = BTreeMap::<String, LeftAggregate>::new();
    let mut right = BTreeMap::<String, Aggregate>::new();
    let mut ribbons = BTreeMap::<(String, String), RibbonAggregate>::new();
    let mut contingency = BTreeMap::<(String, String), usize>::new();
    for item in &selected {
        let SelectedFile {
            file,
            group,
            projected_domain,
            parent_dir,
        } = item;
        let group_id = group.id.clone();
        let left_entry = left
            .entry(group_id.clone())
            .or_insert_with(|| LeftAggregate {
                label: group.label.clone(),
                kind: group.kind,
                file_count: 0,
                loc: 0,
            });
        left_entry.file_count += 1;
        left_entry.loc += file.loc;
        let right_entry = right.entry(projected_domain.clone()).or_default();
        right_entry.file_count += 1;
        right_entry.loc += file.loc;

        let parent_mixed = parent_counts
            .get(parent_dir)
            .is_some_and(|counts| counts.len() > 1);
        let misplaced = parent_mixed
            && parent_dominant
                .get(parent_dir)
                .is_some_and(|dominant| dominant != projected_domain);
        let ribbon = ribbons
            .entry((group_id.clone(), projected_domain.clone()))
            .or_default();
        ribbon.file_count += 1;
        ribbon.loc += file.loc;
        if misplaced {
            ribbon.misplaced_file_count += 1;
            ribbon.misplaced_samples.insert(file.file.clone());
        } else {
            ribbon.other_samples.insert(file.file.clone());
        }
        *contingency
            .entry((projected_domain.clone(), group_id))
            .or_insert(0) += 1;
    }
    let metrics = v_measure_from_contingency(&contingency);

    let mut left_nodes = left
        .into_iter()
        .map(|(id, aggregate)| DomainAlignmentNode {
            id,
            label: aggregate.label,
            kind: aggregate.kind,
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
        .map(|((left_id, domain), aggregate)| {
            let mut sample_files = aggregate
                .misplaced_samples
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>();
            for sample in &aggregate.other_samples {
                if sample_files.len() >= 5 {
                    break;
                }
                sample_files.push(sample.clone());
            }
            AlignmentRibbon {
                left_id,
                right_id: logical_id(&domain),
                file_count: aggregate.file_count,
                loc: aggregate.loc,
                is_misplaced: aggregate.misplaced_file_count > 0,
                misplaced_file_count: aggregate.misplaced_file_count,
                sample_files,
            }
        })
        .collect();
    DomainAlignmentView {
        scope: selected_scope,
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

/// 当前作用域的物理分组。
struct PhysicalGroup {
    id: String,
    label: String,
    kind: DomainAlignmentNodeKind,
}

fn physical_group(file: &str, scope: Option<&str>) -> Option<PhysicalGroup> {
    match scope {
        None => {
            let group = group_of(file);
            let kind = if group.starts_with("crates/") || group.starts_with("plugins/") {
                DomainAlignmentNodeKind::Package
            } else {
                DomainAlignmentNodeKind::TopDir
            };
            let id = physical_id(&group);
            Some(PhysicalGroup {
                id,
                label: group,
                kind,
            })
        }
        Some(scope) => scoped_physical_group(file, scope),
    }
}

/// 作用域下的直接子目录或直接文件分组。
fn scoped_physical_group(file: &str, scope: &str) -> Option<PhysicalGroup> {
    let path = normalize_scope(file)?;
    if path == scope {
        let label = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
        return Some(PhysicalGroup {
            id: format!("file:{path}"),
            label,
            kind: DomainAlignmentNodeKind::File,
        });
    }
    let suffix = path.strip_prefix(scope)?.strip_prefix('/')?;
    if let Some((child, _rest)) = suffix.split_once('/') {
        let full_path = format!("{scope}/{child}");
        return Some(PhysicalGroup {
            id: format!("dir:{full_path}"),
            label: child.to_string(),
            kind: DomainAlignmentNodeKind::Directory,
        });
    }
    Some(PhysicalGroup {
        id: format!("file:{path}"),
        label: suffix.to_string(),
        kind: DomainAlignmentNodeKind::File,
    })
}

/// 规范化作用域路径：`\` → `/`、去空段与 `.`、折叠 `..`；空结果表示全局。
fn normalize_scope(raw: &str) -> Option<String> {
    let normalized = raw.trim().replace('\\', "/");
    let mut parts = Vec::<&str>::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// 文件真实直属父目录；根目录文件归一为空串。
fn parent_dir(file: &str) -> String {
    let Some(path) = normalize_scope(file) else {
        return String::new();
    };
    path.rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

/// 同一物理父目录内的主域：文件数降序；并列时优先与目录同名的域（如 `web/` 归 `web`），
/// 其余按域 ID 字典序升序破平。这样 `web/` 根下混入的 `tooling` 配置会被精确标为少数派。
fn dominant_domain_for_dir(dir: &str, counts: &BTreeMap<String, usize>) -> Option<String> {
    let max_count = *counts.values().max()?;
    let basename = dir.rsplit('/').next().unwrap_or_default();
    let basename_matches = |domain: &str| !basename.is_empty() && domain == basename;
    counts
        .iter()
        .filter(|(_, count)| **count == max_count)
        .min_by(|(left, _), (right, _)| {
            basename_matches(right)
                .cmp(&basename_matches(left))
                .then_with(|| left.cmp(right))
        })
        .map(|(domain, _)| domain.clone())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::{
        DomainBoundaryRole, DomainFile, DomainGovernanceDomain, DomainProvenanceTier,
    };
    use crate::domain::shared::arch_spec::ArchDomainKind;

    fn file(path: &str, domain: &str) -> DomainFile {
        DomainFile {
            file: path.into(),
            domain_id: domain.into(),
            domain_label: None,
            boundary_role: DomainBoundaryRole::Internal,
            confidence: 0.9,
            entropy: 0.0,
            churn_score: 0.0,
            revision_count: 0.0,
            loc: 10,
            margin: 1.0,
            secondary_domain: None,
            provenance_tier: DomainProvenanceTier::MultiSignalConsensus,
            conflict: false,
            signals: Vec::new(),
            secondary_roles: Vec::new(),
            encapsulation_leak: false,
            leak_evidence: Vec::new(),
            mixed_direct_db_access: false,
            line: None,
        }
    }

    fn governance(entries: &[(&str, &str)]) -> DomainGovernanceView {
        let mut by_domain = BTreeMap::<String, Vec<DomainFile>>::new();
        for (path, domain) in entries {
            by_domain
                .entry((*domain).to_string())
                .or_default()
                .push(file(path, domain));
        }
        let domains = by_domain
            .into_iter()
            .map(|(id, files)| {
                let loc = files.iter().map(|file| file.loc).sum();
                let file_count = files.len();
                DomainGovernanceDomain {
                    id: id.clone(),
                    label: id,
                    kind: ArchDomainKind::Closed,
                    parent: None,
                    file_count,
                    loc,
                    files,
                    smells: Vec::new(),
                    instability: 0.0,
                }
            })
            .collect();
        DomainGovernanceView {
            domains,
            dock: Vec::new(),
            edges: Vec::new(),
            file_edges: Vec::new(),
            file_symbols: Vec::new(),
            symbol_edges: Vec::new(),
            audit_queue: Vec::new(),
            metrics: Default::default(),
            reflexion: None,
            warnings: Vec::new(),
            truncated: false,
        }
    }

    fn fixture() -> DomainGovernanceView {
        governance(&[
            ("web/src/api/a.ts", "web_api"),
            ("web/src/api/b.ts", "web_api"),
            ("web/src/views/flow/a.ts", "web_flow"),
            ("web/src/views/flow/b.ts", "web_flow"),
            ("web/src/views/arch/a.ts", "web_arch"),
            ("web/src/main.tsx", "web"),
            ("web/package.json", "web"),
            ("crates/core/src/lib.rs", "core"),
        ])
    }

    fn mixed_root_fixture() -> DomainGovernanceView {
        governance(&[
            ("web/package.json", "web"),
            ("web/tsconfig.json", "web"),
            ("web/vite.config.ts", "tooling"),
            ("web/vite.mcp.config.ts", "tooling"),
            ("web/scripts/build.mjs", "tooling"),
            ("web/src/api/a.ts", "web_api"),
            ("web/src/api/b.ts", "web_api"),
            ("web/src/views/flow/a.tsx", "web_flow"),
            ("web/src/views/arch/a.tsx", "web_arch"),
            ("crates/core/src/lib.rs", "core"),
        ])
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "期望 {expected}，实际 {actual}"
        );
    }

    #[test]
    fn global_scope_keeps_group_of_shape_and_conserves_files() {
        let governance = fixture();
        let view = domain_alignment_view(&governance);
        assert_eq!(view, domain_alignment_view_scoped(&governance, None));
        assert_eq!(
            view,
            domain_alignment_view_scoped(&governance, Some("  /  "))
        );
        assert_eq!(view.scope, None);
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| (node.id.as_str(), node.kind, node.file_count))
                .collect::<Vec<_>>(),
            vec![
                ("top_dir:web", DomainAlignmentNodeKind::TopDir, 7),
                ("package:crates/core", DomainAlignmentNodeKind::Package, 1),
            ]
        );
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| node.file_count)
                .sum::<usize>(),
            8
        );
        assert_eq!(
            view.right_nodes
                .iter()
                .map(|node| node.file_count)
                .sum::<usize>(),
            8
        );
        assert_eq!(
            view.ribbons
                .iter()
                .map(|ribbon| ribbon.file_count)
                .sum::<usize>(),
            8
        );
    }

    #[test]
    fn global_scope_folds_parent_children_to_root_while_drill_keeps_leaf_domains() {
        let mut governance = governance(&[
            ("web/src/App.tsx", "web"),
            ("web/src/api/a.ts", "web_api"),
            ("web/src/api/b.ts", "web_api"),
            ("web/package.json", "web"),
            ("web/vite.config.ts", "tooling"),
            ("web/tsconfig.json", "web"),
        ]);
        for domain in &mut governance.domains {
            if domain.id.starts_with("web_") {
                domain.parent = Some("web".into());
            }
        }
        let global = domain_alignment_view(&governance);
        assert_eq!(
            global
                .right_nodes
                .iter()
                .map(|node| (node.id.as_str(), node.label.as_str(), node.file_count))
                .collect::<Vec<_>>(),
            vec![("domain:web", "web", 5), ("domain:tooling", "tooling", 1)]
        );
        let misplaced = global
            .ribbons
            .iter()
            .filter(|ribbon| ribbon.is_misplaced)
            .collect::<Vec<_>>();
        assert_eq!(misplaced.len(), 1);
        assert_eq!(misplaced[0].left_id, "top_dir:web");
        assert_eq!(misplaced[0].right_id, "domain:tooling");
        assert_eq!(misplaced[0].misplaced_file_count, 1);
        assert_eq!(misplaced[0].sample_files[0], "web/vite.config.ts");

        let scoped = domain_alignment_view_scoped(&governance, Some("web/src"));
        let right_ids = scoped
            .right_nodes
            .iter()
            .map(|node| node.id.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            right_ids,
            BTreeSet::from(["domain:web", "domain:web_api"]),
            "下钻后右列保留叶子域而非折叠到 web"
        );
    }

    #[test]
    fn global_fold_hides_internal_sibling_mix_until_scope_exposes_leaf_domains() {
        let mut governance = governance(&[
            ("web/src/App.tsx", "web"),
            ("web/src/api/a.ts", "web_api"),
            ("web/src/api/b.ts", "web_api"),
            ("web/src/api/intruder.ts", "web_arch"),
            ("web/src/arch/ok.ts", "web_arch"),
        ]);
        for domain in &mut governance.domains {
            if domain.id.starts_with("web_") {
                domain.parent = Some("web".into());
            }
        }
        let global = domain_alignment_view(&governance);
        assert_eq!(global.right_nodes.len(), 1);
        assert_eq!(global.right_nodes[0].id, "domain:web");
        assert_eq!(global.right_nodes[0].file_count, 5);
        assert_eq!(global.ribbons.len(), 1);
        assert_eq!(global.ribbons[0].left_id, "top_dir:web");
        assert_eq!(global.ribbons[0].right_id, "domain:web");
        assert!(
            !global.ribbons[0].is_misplaced,
            "全局折叠后内部子域混放不应误报 web → web 红带"
        );
        assert_eq!(global.ribbons[0].misplaced_file_count, 0);

        let scoped = domain_alignment_view_scoped(&governance, Some("web/src"));
        let misplaced = scoped
            .ribbons
            .iter()
            .filter(|ribbon| ribbon.is_misplaced)
            .collect::<Vec<_>>();
        assert_eq!(misplaced.len(), 1);
        assert_eq!(misplaced[0].left_id, "dir:web/src/api");
        assert_eq!(misplaced[0].right_id, "domain:web_arch");
        assert_eq!(misplaced[0].misplaced_file_count, 1);
        assert_eq!(misplaced[0].sample_files, vec!["web/src/api/intruder.ts"]);
        let clean = scoped
            .ribbons
            .iter()
            .find(|ribbon| {
                ribbon.left_id == "dir:web/src/api" && ribbon.right_id == "domain:web_api"
            })
            .expect("web_api ribbon");
        assert!(!clean.is_misplaced);
        assert_eq!(clean.misplaced_file_count, 0);
    }

    #[test]
    fn global_clean_subdirectories_stay_blue_and_root_mix_flags_only_intruders() {
        let view = domain_alignment_view(&mixed_root_fixture());
        let misplaced = view
            .ribbons
            .iter()
            .filter(|ribbon| ribbon.is_misplaced)
            .collect::<Vec<_>>();
        assert_eq!(misplaced.len(), 1);
        let ribbon = misplaced[0];
        assert_eq!(ribbon.left_id, "top_dir:web");
        assert_eq!(ribbon.right_id, "domain:tooling");
        assert_eq!(ribbon.file_count, 3);
        assert_eq!(ribbon.misplaced_file_count, 2);
        assert_eq!(
            ribbon.sample_files,
            vec![
                "web/vite.config.ts",
                "web/vite.mcp.config.ts",
                "web/scripts/build.mjs"
            ],
            "样本必须优先给出真实错放的根目录配置"
        );
        let web_blue = view
            .ribbons
            .iter()
            .filter(|ribbon| ribbon.left_id == "top_dir:web" && !ribbon.is_misplaced)
            .map(|ribbon| ribbon.right_id.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            web_blue,
            BTreeSet::from([
                "domain:web",
                "domain:web_api",
                "domain:web_flow",
                "domain:web_arch"
            ])
        );

        let scoped = domain_alignment_view_scoped(&mixed_root_fixture(), Some("web/src"));
        assert_eq!(scoped.ribbons.len(), 3);
        assert!(scoped.ribbons.iter().all(|ribbon| !ribbon.is_misplaced));
        assert!(
            scoped
                .ribbons
                .iter()
                .all(|ribbon| ribbon.misplaced_file_count == 0)
        );
    }

    #[test]
    fn scope_web_groups_direct_children_and_drops_unrelated_files() {
        let view = domain_alignment_view_scoped(&fixture(), Some("web"));
        assert_eq!(view.scope.as_deref(), Some("web"));
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| (
                    node.id.as_str(),
                    node.label.as_str(),
                    node.kind,
                    node.file_count
                ))
                .collect::<Vec<_>>(),
            vec![
                ("dir:web/src", "src", DomainAlignmentNodeKind::Directory, 6),
                (
                    "file:web/package.json",
                    "package.json",
                    DomainAlignmentNodeKind::File,
                    1
                ),
            ]
        );
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| node.file_count)
                .sum::<usize>(),
            7
        );
        assert_eq!(
            view.ribbons
                .iter()
                .map(|ribbon| ribbon.file_count)
                .sum::<usize>(),
            7
        );
        assert!(view.right_nodes.iter().all(|node| node.id != "domain:core"));
    }

    #[test]
    fn scope_web_src_groups_next_level_and_recomputes_metrics_within_scope() {
        let governance = fixture();
        let global = domain_alignment_view(&governance);
        let view = domain_alignment_view_scoped(&governance, Some("/web/src/"));
        assert_eq!(view.scope.as_deref(), Some("web/src"));
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| (
                    node.id.as_str(),
                    node.label.as_str(),
                    node.kind,
                    node.file_count
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "dir:web/src/views",
                    "views",
                    DomainAlignmentNodeKind::Directory,
                    3
                ),
                (
                    "dir:web/src/api",
                    "api",
                    DomainAlignmentNodeKind::Directory,
                    2
                ),
                (
                    "file:web/src/main.tsx",
                    "main.tsx",
                    DomainAlignmentNodeKind::File,
                    1
                ),
            ]
        );
        let ribbon = |left: &str, right: &str| {
            view.ribbons
                .iter()
                .find(|ribbon| ribbon.left_id == left && ribbon.right_id == right)
                .expect("ribbon")
        };
        assert!(!ribbon("dir:web/src/api", "domain:web_api").is_misplaced);
        assert!(!ribbon("dir:web/src/views", "domain:web_flow").is_misplaced);
        // views 下的 arch/flow 各自在纯净直属父目录中：多子域容器不再误报红带。
        assert!(!ribbon("dir:web/src/views", "domain:web_arch").is_misplaced);
        assert!(!ribbon("file:web/src/main.tsx", "domain:web").is_misplaced);
        assert!(view.ribbons.iter().all(|ribbon| !ribbon.is_misplaced));
        assert_eq!(
            view.ribbons
                .iter()
                .map(|ribbon| ribbon.file_count)
                .sum::<usize>(),
            6
        );

        // 指标只按当前 scope 的列联表（3 个物理子组 × 4 个逻辑域）重算，而不是沿用全局 web 行。
        assert_close(view.directory_purity, 5.0 / 6.0);
        assert!(view.homogeneity > global.homogeneity);
        assert!(view.v_measure > global.v_measure);
        assert!(view.v_measure.is_finite() && (0.0..=1.0).contains(&view.v_measure));
    }

    #[test]
    fn scoped_mixed_siblings_still_flag_minority_files_as_misplaced() {
        let governance = governance(&[
            ("web/src/mixed/a.ts", "alpha"),
            ("web/src/mixed/b.ts", "alpha"),
            ("web/src/mixed/c.ts", "beta"),
        ]);
        let view = domain_alignment_view_scoped(&governance, Some("web/src"));
        let misplaced = view
            .ribbons
            .iter()
            .find(|ribbon| ribbon.right_id == "domain:beta")
            .expect("beta ribbon");
        assert!(
            misplaced.is_misplaced,
            "同一真实父目录混入非主域文件时仍须判为错放"
        );
        assert_eq!(misplaced.misplaced_file_count, 1);
        assert_eq!(misplaced.file_count, 1);
        assert_eq!(misplaced.sample_files, vec!["web/src/mixed/c.ts"]);
        assert!(
            !view
                .ribbons
                .iter()
                .find(|ribbon| ribbon.right_id == "domain:alpha")
                .expect("alpha ribbon")
                .is_misplaced
        );
        assert_close(view.directory_purity, 2.0 / 3.0);
    }

    #[test]
    fn dominant_tie_prefers_same_name_directory_then_lexical_order() {
        let mut web_root = BTreeMap::new();
        web_root.insert("web".to_string(), 2);
        web_root.insert("tooling".to_string(), 2);
        assert_eq!(
            dominant_domain_for_dir("web", &web_root).as_deref(),
            Some("web")
        );

        let mut generic = BTreeMap::new();
        generic.insert("beta".to_string(), 2);
        generic.insert("alpha".to_string(), 2);
        assert_eq!(
            dominant_domain_for_dir("shared", &generic).as_deref(),
            Some("alpha")
        );
    }

    #[test]
    fn deeper_scope_aligns_view_subdirectories_and_normalizes_backslashes() {
        let governance = fixture();
        let view = domain_alignment_view_scoped(&governance, Some(r"web\src\views"));
        assert_eq!(view.scope.as_deref(), Some("web/src/views"));
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| (
                    node.id.as_str(),
                    node.label.as_str(),
                    node.kind,
                    node.file_count
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "dir:web/src/views/flow",
                    "flow",
                    DomainAlignmentNodeKind::Directory,
                    2
                ),
                (
                    "dir:web/src/views/arch",
                    "arch",
                    DomainAlignmentNodeKind::Directory,
                    1
                ),
            ]
        );
        assert!(view.ribbons.iter().all(|ribbon| !ribbon.is_misplaced));
        assert_eq!(
            view.ribbons
                .iter()
                .map(|ribbon| ribbon.file_count)
                .sum::<usize>(),
            3
        );
    }

    #[test]
    fn unknown_scope_is_empty_with_zero_metrics_and_prefix_boundary_is_exact() {
        let governance = governance(&[("website/a.ts", "web"), ("web/src/a.ts", "web")]);
        let view = domain_alignment_view_scoped(&governance, Some("web"));
        assert_eq!(
            view.left_nodes
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dir:web/src"]
        );

        let missing = domain_alignment_view_scoped(&governance, Some("no/such/dir"));
        assert_eq!(missing.scope.as_deref(), Some("no/such/dir"));
        assert!(missing.left_nodes.is_empty());
        assert!(missing.right_nodes.is_empty());
        assert!(missing.ribbons.is_empty());
        assert_eq!(missing.v_measure, 0.0);
        assert_eq!(missing.directory_purity, 0.0);
    }
}
