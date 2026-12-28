//! 物理包/目录与逻辑业务域的 Alluvial 投影。
//!
//! 左列默认使用与架构视图相同的 `group_of` 物理口径；传入可选 `scope` 时只保留该
//! 目录作用域下的文件，并把左列细分为作用域下一级的直接子目录/文件。右列始终是
//! 当前作用域内实际关联的逻辑域，指标在当前作用域列联表上重算。
//!
//! 红线只表示**真错放**，并与另外两类语义严格分开：
//! - **同包纯门面**：标准入口名、几乎没有独立定义、只重导出同包实现；绑定所属物理包，
//!   由领域引擎的 [`super::domain_engine::facade::FacadeIndex`] 标记，不计入错放；
//! - **共享内核热点**：非门面、归属 `shared_kernel`，且外部入边来自至少三个不同业务域；
//!   连向 `shared_kernel` 中性展示，不计入错放，单独计数；
//! - **真错放**：非门面、归属某个业务域 L，L 不是所属物理包的主域；与同包文件的内聚
//!   权重不足一半，跨包业务域耦合高度集中（≥70%）在 L 上，即代码实际依赖只指向 L。
//!
//! 共享底座/契约/基础设施的跨包依赖是中性公共底座，不参与“外部业务依赖”的分母。
//! Ribbon 的文件、LOC 与三类计数从同一批文件累加，两侧总高与样本文件保持守恒。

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
    /// 是否含至少一个真错放文件（门面与共享热点均不算错放）。
    pub is_misplaced: bool,
    /// 当前流带中真错放文件数（`k/n` 的精确 `k`）。
    #[serde(default)]
    pub misplaced_file_count: usize,
    /// 当前流带中同包纯入口门面文件数（绑定所属物理包，不计入错放率）。
    #[serde(default)]
    pub facade_file_count: usize,
    /// 当前流带中共享内核热点文件数（中性展示，不计入错放率）。
    #[serde(default)]
    pub shared_hotspot_file_count: usize,
    /// 最多五个样本文件；顺序为真错放、共享热点、同包门面、其余文件。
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
    /// 同包纯入口门面文件总数（不计入错放率）。
    #[serde(default)]
    pub facade_file_count: usize,
    /// 共享内核热点文件总数（不计入错放率，单独展示为“共享 N 文件”）。
    #[serde(default)]
    pub shared_hotspot_file_count: usize,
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
/// 右列保留叶子域。三类归属判定始终用文件级事实：纯门面看事实标记；共享热点看跨包
/// 外部入边的业务域多样性；真错放看物理包主域、与同包文件的内聚权重和跨包业务域
/// 依赖集中度。下钻只切当前视图，不改变文件所属物理包。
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
        package: String,
    }

    let fold_to_root = selected_scope.is_none();
    let projected_by_file = files
        .iter()
        .map(|file| {
            (
                file.file.as_str(),
                projected_domain(&file.domain_id, fold_to_root, &domain_parents),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let selected = files
        .iter()
        .copied()
        .filter_map(|file| {
            let group = physical_group(&file.file, selected_scope.as_deref())?;
            Some(SelectedFile {
                file,
                group,
                projected_domain: projected_by_file.get(file.file.as_str())?.clone(),
                package: group_of(&file.file),
            })
        })
        .collect::<Vec<_>>();

    // 物理包主域：整个包内、非门面的业务域归属计数；不随下钻作用域变化。
    let mut package_counts = BTreeMap::<String, BTreeMap<String, usize>>::new();
    for file in &files {
        let domain = projected_by_file
            .get(file.file.as_str())
            .expect("每个治理文件都有投影域");
        if !is_dock_domain_id(domain) && !file.is_pure_facade {
            *package_counts
                .entry(group_of(&file.file))
                .or_default()
                .entry(domain.clone())
                .or_insert(0) += 1;
        }
    }
    let package_dominant = package_counts
        .iter()
        .map(|(package, counts)| {
            (
                package.clone(),
                dominant_domain_for_dir(package, counts).unwrap_or_default(),
            )
        })
        .collect::<BTreeMap<_, _>>();

    // 文件级耦合事实：同包内聚权重 + 跨包业务域耦合权重；共享底座不计入外部业务依赖。
    let mut internal_weight = BTreeMap::<&str, usize>::new();
    let mut external_weight = BTreeMap::<&str, BTreeMap<String, usize>>::new();
    let mut inbound_business = BTreeMap::<&str, BTreeSet<String>>::new();
    for edge in &governance.file_edges {
        if edge.src == edge.dst || edge.ref_count == 0 {
            continue;
        }
        let (Some(src_domain), Some(dst_domain)) = (
            projected_by_file.get(edge.src.as_str()),
            projected_by_file.get(edge.dst.as_str()),
        ) else {
            continue;
        };
        if group_of(&edge.src) == group_of(&edge.dst) {
            *internal_weight.entry(edge.src.as_str()).or_insert(0) += edge.ref_count;
            *internal_weight.entry(edge.dst.as_str()).or_insert(0) += edge.ref_count;
            continue;
        }
        if !is_dock_domain_id(src_domain) {
            inbound_business
                .entry(edge.dst.as_str())
                .or_default()
                .insert(src_domain.clone());
            *external_weight
                .entry(edge.dst.as_str())
                .or_default()
                .entry(src_domain.clone())
                .or_insert(0) += edge.ref_count;
        }
        if !is_dock_domain_id(dst_domain) {
            *external_weight
                .entry(edge.src.as_str())
                .or_default()
                .entry(dst_domain.clone())
                .or_insert(0) += edge.ref_count;
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FileAlignment {
        Normal,
        Facade,
        SharedHotspot,
        Misplaced,
    }
    let classify = |item: &SelectedFile<'_>| -> FileAlignment {
        if item.file.is_pure_facade {
            return FileAlignment::Facade;
        }
        if item.projected_domain == "shared_kernel"
            && inbound_business
                .get(item.file.file.as_str())
                .is_some_and(|domains| domains.len() >= 3)
        {
            return FileAlignment::SharedHotspot;
        }
        let package_owner = package_dominant
            .get(&item.package)
            .map(String::as_str)
            .unwrap_or_default();
        let internal = internal_weight
            .get(item.file.file.as_str())
            .copied()
            .unwrap_or(0);
        let external = external_weight.get(item.file.file.as_str());
        if !is_dock_domain_id(&item.projected_domain)
            && package_owner != item.projected_domain
            && is_misplaced_dependency(&item.projected_domain, internal, external)
        {
            return FileAlignment::Misplaced;
        }
        FileAlignment::Normal
    };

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
        facade_file_count: usize,
        shared_hotspot_file_count: usize,
        misplaced_samples: BTreeSet<String>,
        hotspot_samples: BTreeSet<String>,
        facade_samples: BTreeSet<String>,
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
    let mut facade_total = 0usize;
    let mut hotspot_total = 0usize;
    for item in &selected {
        let SelectedFile {
            file,
            group,
            projected_domain,
            ..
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

        let alignment = classify(item);
        let ribbon = ribbons
            .entry((group_id.clone(), projected_domain.clone()))
            .or_default();
        ribbon.file_count += 1;
        ribbon.loc += file.loc;
        match alignment {
            FileAlignment::Facade => {
                ribbon.facade_file_count += 1;
                ribbon.facade_samples.insert(file.file.clone());
                facade_total += 1;
            }
            FileAlignment::SharedHotspot => {
                ribbon.shared_hotspot_file_count += 1;
                ribbon.hotspot_samples.insert(file.file.clone());
                hotspot_total += 1;
            }
            FileAlignment::Misplaced => {
                ribbon.misplaced_file_count += 1;
                ribbon.misplaced_samples.insert(file.file.clone());
            }
            FileAlignment::Normal => {
                ribbon.other_samples.insert(file.file.clone());
            }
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
            let mut sample_files = Vec::new();
            for samples in [
                &aggregate.misplaced_samples,
                &aggregate.hotspot_samples,
                &aggregate.facade_samples,
                &aggregate.other_samples,
            ] {
                for sample in samples {
                    if sample_files.len() >= 5 {
                        break;
                    }
                    sample_files.push(sample.clone());
                }
            }
            AlignmentRibbon {
                left_id,
                right_id: logical_id(&domain),
                file_count: aggregate.file_count,
                loc: aggregate.loc,
                is_misplaced: aggregate.misplaced_file_count > 0,
                misplaced_file_count: aggregate.misplaced_file_count,
                facade_file_count: aggregate.facade_file_count,
                shared_hotspot_file_count: aggregate.shared_hotspot_file_count,
                sample_files,
            }
        })
        .collect();
    DomainAlignmentView {
        scope: selected_scope,
        left_nodes,
        right_nodes,
        ribbons,
        facade_file_count: facade_total,
        shared_hotspot_file_count: hotspot_total,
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

/// 真错放的依赖证据：与同包文件的内聚不足一半，跨包业务域耦合 ≥70% 集中在逻辑归属域。
///
/// - `internal`：与同一物理包内其他文件的入/出耦合权重；
/// - `external`：与其他物理包的业务域文件的入/出耦合权重，按对方业务域分桶；
///   Dock 已在调用方排除，不把使用共享底座误算成“依赖另一个业务域”。
fn is_misplaced_dependency(
    assigned_domain: &str,
    internal: usize,
    external: Option<&BTreeMap<String, usize>>,
) -> bool {
    let Some(external) = external else {
        return false;
    };
    let external_total: usize = external.values().copied().sum();
    let total = internal.saturating_add(external_total);
    if total == 0 || internal.saturating_mul(2) >= total {
        return false;
    }
    let Some((dominant_domain, dominant_weight)) = external
        .iter()
        .max_by(|left, right| left.1.cmp(right.1).then_with(|| right.0.cmp(left.0)))
    else {
        return false;
    };
    dominant_domain == assigned_domain
        && dominant_weight.saturating_mul(100) >= external_total.saturating_mul(70)
}

fn is_dock_domain_id(domain: &str) -> bool {
    matches!(
        domain,
        "shared_kernel" | "shared_contract" | "infra" | "unassigned"
    )
}

/// 同一物理包内的主域：优先与包名同名的业务域（`crates/market` → `market`、`web/` → `web`）。
/// 这样包根混入的少量工具配置不会因文件数多就反客为主；没有同名域时按文件数降序，
/// 并列按域 ID 字典序升序破平。
fn dominant_domain_for_dir(package: &str, counts: &BTreeMap<String, usize>) -> Option<String> {
    let basename = package.rsplit('/').next().unwrap_or_default();
    if !basename.is_empty() && counts.get(basename).is_some_and(|count| *count > 0) {
        return Some(basename.to_string());
    }
    let max_count = *counts.values().max()?;
    counts
        .iter()
        .filter(|(_, count)| **count == max_count)
        .min_by(|(left, _), (right, _)| left.cmp(right))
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
    if is_dock_domain_id(domain) {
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
            is_pure_facade: false,
            line: None,
        }
    }

    fn governance(entries: &[(&str, &str)]) -> DomainGovernanceView {
        governance_with(entries, &[], &[])
    }

    /// `edges` 为 `(src, dst, ref_count)` 文件耦合；`facades` 标记同包纯入口门面。
    fn governance_with(
        entries: &[(&str, &str)],
        edges: &[(&str, &str, usize)],
        facades: &[&str],
    ) -> DomainGovernanceView {
        let mut by_domain = BTreeMap::<String, Vec<DomainFile>>::new();
        for (path, domain) in entries {
            let mut fact = file(path, domain);
            fact.is_pure_facade = facades.contains(path);
            by_domain
                .entry((*domain).to_string())
                .or_default()
                .push(fact);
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
            file_edges: edges
                .iter()
                .map(
                    |(src, dst, ref_count)| crate::domain::domain_engine::DomainFileEdge {
                        src: (*src).to_string(),
                        dst: (*dst).to_string(),
                        ref_count: *ref_count,
                        sample_callsites: Vec::new(),
                        relations: BTreeMap::new(),
                        boundary_violation: false,
                        inferred_ref_count: 0,
                        test_ref_count: 0,
                    },
                )
                .collect(),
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
        governance_with(
            &[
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
                // 构建工具实现位于另一物理包；两个 vite 配置只依赖它，build.mjs 是包内脚本。
                ("toolbox/src/plugins.ts", "tooling"),
            ],
            &[
                ("web/vite.config.ts", "toolbox/src/plugins.ts", 4),
                ("web/vite.mcp.config.ts", "toolbox/src/plugins.ts", 4),
            ],
            &[],
        )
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
        let mut governance = governance_with(
            &[
                ("web/src/App.tsx", "web"),
                ("web/src/api/a.ts", "web_api"),
                ("web/src/api/b.ts", "web_api"),
                ("web/package.json", "web"),
                ("web/vite.config.ts", "tooling"),
                ("web/tsconfig.json", "web"),
                // 另一物理包里的 tooling 实现：vite.config.ts 的依赖集中指向它。
                ("toolbox/src/plugins.ts", "tooling"),
            ],
            &[("web/vite.config.ts", "toolbox/src/plugins.ts", 4)],
            &[],
        );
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
            vec![("domain:web", "web", 5), ("domain:tooling", "tooling", 2)]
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
        let mut governance = governance_with(
            &[
                ("web/src/App.tsx", "web"),
                ("web/src/api/a.ts", "web_api"),
                ("web/src/api/b.ts", "web_api"),
                ("web/src/api/intruder.ts", "web_arch"),
                ("web/src/arch/ok.ts", "web_arch"),
                // 另一物理包里的 web_arch 实现，是 intruder 唯一且高度集中的外部依赖。
                ("archkit/src/impl.ts", "web_arch"),
            ],
            &[("web/src/api/intruder.ts", "archkit/src/impl.ts", 5)],
            &[],
        );
        for domain in &mut governance.domains {
            if domain.id.starts_with("web_") {
                domain.parent = Some("web".into());
            }
        }
        let global = domain_alignment_view(&governance);
        assert_eq!(global.right_nodes.len(), 1);
        assert_eq!(global.right_nodes[0].id, "domain:web");
        assert_eq!(global.right_nodes[0].file_count, 6);
        let global_web = global
            .ribbons
            .iter()
            .find(|ribbon| ribbon.left_id == "top_dir:web")
            .expect("全局 web 流带");
        assert_eq!(global_web.right_id, "domain:web");
        assert!(
            !global_web.is_misplaced,
            "全局折叠后内部子域混放不应误报 web → web 红带"
        );
        assert_eq!(global_web.misplaced_file_count, 0);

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
        // views 下的 arch/flow 只是包内子域，没有“同包内聚弱且外部依赖集中到异域”的证据，不标红。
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
    fn scoped_dependency_concentrated_intruder_is_true_misplaced() {
        let governance = governance_with(
            &[
                ("web/src/mixed/a.ts", "alpha"),
                ("web/src/mixed/b.ts", "alpha"),
                ("web/src/mixed/c.ts", "beta"),
                // c.ts 既不依赖同包 alpha，也只耦合另一物理包里的 beta 实现。
                ("services/beta/src/impl.ts", "beta"),
            ],
            &[("web/src/mixed/c.ts", "services/beta/src/impl.ts", 4)],
            &[],
        );
        let view = domain_alignment_view_scoped(&governance, Some("web/src"));
        let misplaced = view
            .ribbons
            .iter()
            .find(|ribbon| ribbon.right_id == "domain:beta")
            .expect("beta ribbon");
        assert!(
            misplaced.is_misplaced,
            "非门面、包内内聚弱且外部依赖高度集中在归属域的异类文件必须标红"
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
    fn pure_facade_binds_package_and_is_excluded_from_misplaced_counts() {
        let governance = governance_with(
            &[
                ("crates/market/src/lib.rs", "market"),
                ("crates/market/src/model.rs", "market"),
                ("crates/market/src/pool.rs", "market"),
                ("crates/market/src/error.rs", "market"),
            ],
            &[
                ("crates/market/src/pool.rs", "crates/market/src/model.rs", 3),
                ("crates/market/src/pool.rs", "crates/market/src/error.rs", 2),
            ],
            &["crates/market/src/lib.rs"],
        );
        let view = domain_alignment_view(&governance);
        let ribbon = view
            .ribbons
            .iter()
            .find(|ribbon| ribbon.left_id == "package:crates/market")
            .expect("market ribbon");
        assert_eq!(ribbon.right_id, "domain:market");
        assert_eq!(ribbon.file_count, 4);
        assert_eq!(ribbon.facade_file_count, 1);
        assert_eq!(ribbon.misplaced_file_count, 0);
        assert!(!ribbon.is_misplaced);
        assert_eq!(view.facade_file_count, 1);
        assert_eq!(view.shared_hotspot_file_count, 0);
        assert_eq!(
            view.ribbons
                .iter()
                .filter(|ribbon| ribbon.is_misplaced)
                .count(),
            0
        );
    }

    #[test]
    fn shared_kernel_hotspots_require_three_business_domains_and_stay_neutral() {
        let governance = governance_with(
            &[
                ("crates/fin-types/src/lib.rs", "shared_kernel"),
                ("crates/fin-types/src/date.rs", "shared_kernel"),
                ("crates/fin-types/src/symbol.rs", "shared_kernel"),
                ("crates/fin-warehouse/src/model.rs", "warehouse"),
                ("crates/market/src/model.rs", "market"),
                ("crates/app/src/state.rs", "app"),
                ("crates/ingest/src/request.rs", "ingest"),
            ],
            &[
                (
                    "crates/fin-warehouse/src/model.rs",
                    "crates/fin-types/src/date.rs",
                    3,
                ),
                (
                    "crates/market/src/model.rs",
                    "crates/fin-types/src/date.rs",
                    2,
                ),
                ("crates/app/src/state.rs", "crates/fin-types/src/date.rs", 1),
                (
                    "crates/fin-warehouse/src/model.rs",
                    "crates/fin-types/src/symbol.rs",
                    2,
                ),
                (
                    "crates/market/src/model.rs",
                    "crates/fin-types/src/symbol.rs",
                    1,
                ),
                (
                    "crates/ingest/src/request.rs",
                    "crates/fin-types/src/symbol.rs",
                    1,
                ),
                // 门面也会收到跨域引用，但门面类别优先，不计作热点。
                (
                    "crates/market/src/model.rs",
                    "crates/fin-types/src/lib.rs",
                    2,
                ),
            ],
            &["crates/fin-types/src/lib.rs"],
        );
        let view = domain_alignment_view(&governance);
        let ribbon = view
            .ribbons
            .iter()
            .find(|ribbon| {
                ribbon.left_id == "package:crates/fin-types"
                    && ribbon.right_id == "dock:shared_kernel"
            })
            .expect("fin-types → shared_kernel");
        assert!(!ribbon.is_misplaced);
        assert_eq!(ribbon.misplaced_file_count, 0);
        assert_eq!(ribbon.shared_hotspot_file_count, 2);
        assert_eq!(ribbon.facade_file_count, 1);
        assert_eq!(view.shared_hotspot_file_count, 2);
        assert_eq!(view.facade_file_count, 1);
        // 样本顺序：共享热点在前，门面随后。
        assert_eq!(
            ribbon.sample_files,
            vec![
                "crates/fin-types/src/date.rs",
                "crates/fin-types/src/symbol.rs",
                "crates/fin-types/src/lib.rs"
            ]
        );

        // 只有两个业务域引用时是普通共享底座文件，不冒充“跨 ≥3 域热点”。
        let narrow = governance_with(
            &[
                ("crates/fin-types/src/date.rs", "shared_kernel"),
                ("crates/fin-warehouse/src/model.rs", "warehouse"),
                ("crates/market/src/model.rs", "market"),
            ],
            &[
                (
                    "crates/fin-warehouse/src/model.rs",
                    "crates/fin-types/src/date.rs",
                    3,
                ),
                (
                    "crates/market/src/model.rs",
                    "crates/fin-types/src/date.rs",
                    1,
                ),
            ],
            &[],
        );
        let narrow = domain_alignment_view(&narrow);
        assert_eq!(narrow.shared_hotspot_file_count, 0);
        assert!(narrow.ribbons.iter().all(|ribbon| !ribbon.is_misplaced));
    }

    #[test]
    fn true_misplacement_needs_weak_internal_cohesion_and_concentrated_external_owner() {
        let governance = governance_with(
            &[
                ("crates/market/src/model.rs", "market"),
                ("crates/market/src/error.rs", "market"),
                ("crates/market/src/pool.rs", "market"),
                ("crates/market/src/backtest_adapter.rs", "backtest"),
                ("crates/backtest/src/model.rs", "backtest"),
                ("crates/backtest/src/service.rs", "backtest"),
                ("crates/fin-types/src/date.rs", "shared_kernel"),
            ],
            &[
                // 异类文件只有 1 份同包耦合，却有 7 份跨包 backtest 耦合。
                (
                    "crates/market/src/backtest_adapter.rs",
                    "crates/market/src/model.rs",
                    1,
                ),
                (
                    "crates/market/src/backtest_adapter.rs",
                    "crates/backtest/src/model.rs",
                    5,
                ),
                (
                    "crates/market/src/backtest_adapter.rs",
                    "crates/backtest/src/service.rs",
                    2,
                ),
                (
                    "crates/market/src/backtest_adapter.rs",
                    "crates/fin-types/src/date.rs",
                    4,
                ),
                // error/pool 只用共享底座或同包依赖：不能因为依赖 Dock 被当成外部业务域。
                (
                    "crates/market/src/error.rs",
                    "crates/fin-types/src/date.rs",
                    3,
                ),
                ("crates/market/src/pool.rs", "crates/market/src/error.rs", 3),
                (
                    "crates/market/src/pool.rs",
                    "crates/fin-types/src/date.rs",
                    2,
                ),
            ],
            &[],
        );
        let view = domain_alignment_view(&governance);
        let misplaced = view
            .ribbons
            .iter()
            .filter(|ribbon| ribbon.is_misplaced)
            .collect::<Vec<_>>();
        assert_eq!(misplaced.len(), 1);
        assert_eq!(misplaced[0].left_id, "package:crates/market");
        assert_eq!(misplaced[0].right_id, "domain:backtest");
        assert_eq!(misplaced[0].misplaced_file_count, 1);
        assert_eq!(misplaced[0].file_count, 1);
        assert_eq!(
            misplaced[0].sample_files,
            vec!["crates/market/src/backtest_adapter.rs"]
        );
        let market = view
            .ribbons
            .iter()
            .find(|ribbon| {
                ribbon.left_id == "package:crates/market" && ribbon.right_id == "domain:market"
            })
            .expect("market normal ribbon");
        assert!(!market.is_misplaced);
        assert_eq!(market.misplaced_file_count, 0);
        assert_eq!(
            market.file_count, 3,
            "error.rs / pool.rs 不得被粗糙穿透误伤"
        );
    }

    #[test]
    fn dependency_thresholds_are_integer_and_symmetric() {
        let weights = |entries: &[(&str, usize)]| {
            entries
                .iter()
                .map(|(domain, weight)| ((*domain).to_string(), *weight))
                .collect::<BTreeMap<String, usize>>()
        };
        assert!(is_misplaced_dependency(
            "backtest",
            1,
            Some(&weights(&[("backtest", 7), ("warehouse", 2)]))
        ));
        assert!(!is_misplaced_dependency(
            "backtest",
            3,
            Some(&weights(&[("backtest", 3)]))
        ));
        assert!(!is_misplaced_dependency(
            "backtest",
            0,
            Some(&weights(&[("backtest", 69), ("warehouse", 31)]))
        ));
        assert!(is_misplaced_dependency(
            "backtest",
            0,
            Some(&weights(&[("backtest", 70), ("warehouse", 30)]))
        ));
        assert!(
            !is_misplaced_dependency("market", 0, Some(&weights(&[("backtest", 10)]))),
            "外部依赖集中的域必须正是逻辑归属域"
        );
        assert!(!is_misplaced_dependency("backtest", 0, None));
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
