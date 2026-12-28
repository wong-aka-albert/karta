//! 逻辑域 × 物理目录列联表与对齐度量（V-measure / Eaddy DoS / DoF / 目录纯度）。
//!
//! 这里是图 1（物理视角）与图 2（逻辑视角）共用的“物理-逻辑错位”数学来源：先把
//! 每个文件压成 `(逻辑 domain_id, group_of(file))` 的一个计数单元，再在该列联表
//! $A_{ck}$ 上计算条件熵与归一化条件熵。所有聚合都用稳定的 [`BTreeMap`]，输入顺序
//! 不影响结果，Native、WASM 与不同插入顺序得到同一组数值。
//!
//! 公式（$H$ 为自然对数香农熵，$N$ 为文件总数，$C$ 为逻辑域，$K$ 为物理顶层组）：
//! - 同质性 $h = 1 - H(C|K)/H(C)$：物理目录有多纯粹；
//! - 完整性 $c = 1 - H(K|C)/H(K)$：逻辑域是否被拆散到多个目录；
//! - $V = \frac{2hc}{h+c}$：同质性与完整性的调和均值，$\in [0, 1]$；
//! - 关注点散射度 $\text{DoS} = \sum_c \frac{a_c}{N} \cdot \frac{H(K|C=c)}{\ln |K|}$；
//! - 目录聚焦度 $\text{DoF} = \sum_k \frac{n_k}{N} \cdot \left(1 - \frac{H(C|K=k)}{\ln |C|}\right)$；
//! - 目录纯度 $= \sum_k \frac{\max_c A_{ck}}{N}$，即每个目录里最大逻辑域占比的加权和。
//!
//! 退化约定与 sklearn 的 V-measure 保持一致：$H(C) = 0$（全仓只有一个逻辑域）时
//! $h = 1$，$H(K) = 0$（全仓只有一个物理目录）时 $c = 1$；单类别没有可归一化的
//! 信息量，因此对称地取 $\text{DoS} = 0$（不散射）与 $\text{DoF} = 1$（完全聚焦）。
//! 空输入（或列联表总和为 0）时全部指标为 0。所有输出都会被收进 $[0, 1]$，浮点
//! 误差与非有限值不会泄漏到协议层。

use std::collections::BTreeMap;

use super::types::{DomainFile, DomainGovernanceMetrics};
use karta_model::hierarchy::group_of;

/// 汇总全仓「逻辑域 × 物理顶层组」的文件数。
///
/// 键为 `(逻辑 domain_id, group_of(file))`。共享底座文件同样参与统计：它们以
/// `SharedKernel` / `SharedContract` / `Infra` / `Unassigned` 作为逻辑列，与
/// Alluvial 右列语义一致，因此不会出现“文件被漏计”的守恒缺口。
pub(crate) fn contingency(files: &[DomainFile]) -> BTreeMap<(String, String), usize> {
    let mut counts = BTreeMap::new();
    for file in files {
        let group = group_of(&file.file);
        *counts
            .entry((file.domain_id.clone(), group))
            .or_insert(0usize) += 1;
    }
    counts
}

/// 全仓物理目录与逻辑域的对齐指标（图 2 顶栏常驻值与 Alluvial 汇总共用）。
pub(crate) fn alignment_metrics(files: &[DomainFile]) -> DomainGovernanceMetrics {
    v_measure_from_contingency(&contingency(files))
}

/// 由已汇总的列联表直接计算全部对齐指标。
///
/// 集成回归夹具与消融基准可以跳过 [`DomainFile`] 构造，直接给出计数矩阵；计数为 0
/// 的条目会被忽略，空表返回全 0。该函数是 [`alignment_metrics`] 的唯一实现路径，
/// 两条入口的数值因此逐位一致。
pub fn v_measure_from_contingency(
    counts: &BTreeMap<(String, String), usize>,
) -> DomainGovernanceMetrics {
    compute(&Table::from_counts(counts))
}

/// 列联表按行（物理目录）与列（逻辑域）双向索引，避免重复求和时丢失任意一侧。
struct Table<'a> {
    /// 物理目录 → 逻辑域 → 文件数，用于 $H(C|K)$、DoF 与目录纯度。
    by_group: BTreeMap<&'a str, BTreeMap<&'a str, usize>>,
    /// 逻辑域 → 物理目录 → 文件数，用于 $H(K|C)$ 与 DoS。
    by_domain: BTreeMap<&'a str, BTreeMap<&'a str, usize>>,
    /// 参与统计的文件总数。
    total: usize,
}

impl<'a> Table<'a> {
    /// 从扁平计数字典展开双向索引；零计数先被剔除，避免退化的空行空列影响归一化。
    fn from_counts(counts: &'a BTreeMap<(String, String), usize>) -> Self {
        let mut table = Self {
            by_group: BTreeMap::new(),
            by_domain: BTreeMap::new(),
            total: 0,
        };
        for ((domain, group), count) in counts {
            if *count == 0 {
                continue;
            }
            table.total += *count;
            *table
                .by_group
                .entry(group.as_str())
                .or_default()
                .entry(domain.as_str())
                .or_insert(0usize) += *count;
            *table
                .by_domain
                .entry(domain.as_str())
                .or_default()
                .entry(group.as_str())
                .or_insert(0usize) += *count;
        }
        table
    }
}

/// 在列联表上计算同质性、完整性、V-measure、DoS、DoF 与目录纯度。
fn compute(table: &Table<'_>) -> DomainGovernanceMetrics {
    if table.total == 0 {
        return DomainGovernanceMetrics::default();
    }
    let total = table.total as f64;
    // 列和（逻辑域规模）与行和（物理目录规模）决定各自的边缘熵。
    let domain_totals: Vec<usize> = table
        .by_domain
        .values()
        .map(|column| column.values().sum())
        .collect();
    let group_totals: Vec<usize> = table
        .by_group
        .values()
        .map(|row| row.values().sum())
        .collect();
    let domain_entropy = entropy(domain_totals.iter().copied());
    let group_entropy = entropy(group_totals.iter().copied());
    let domain_scale = log_scale(domain_totals.len());
    let group_scale = log_scale(group_totals.len());

    // 逐物理目录：累加 H(C|K)，同时得到 DoF 的加权项与目录纯度的主导计数。
    let mut conditional_domain = 0.0;
    let mut mean_dof = 0.0;
    let mut dominant_total = 0usize;
    for row in table.by_group.values() {
        let row_total: usize = row.values().sum();
        let weight = row_total as f64 / total;
        let row_entropy = entropy(row.values().copied());
        conditional_domain += weight * row_entropy;
        let focus = match domain_scale {
            Some(scale) => 1.0 - (row_entropy / scale).min(1.0),
            None => 1.0,
        };
        mean_dof += weight * focus;
        dominant_total += row
            .values()
            .copied()
            .fold(0usize, |best, count| best.max(count));
    }

    // 逐逻辑域：累加 H(K|C)，同时得到 DoS 的加权项。
    let mut conditional_group = 0.0;
    let mut mean_dos = 0.0;
    for column in table.by_domain.values() {
        let column_total: usize = column.values().sum();
        let weight = column_total as f64 / total;
        let column_entropy = entropy(column.values().copied());
        conditional_group += weight * column_entropy;
        let scattering = match group_scale {
            Some(scale) => column_entropy / scale,
            None => 0.0,
        };
        mean_dos += weight * scattering;
    }

    // 单类别时边缘熵为 0，按 sklearn 约定直接判定为完美一致。
    let homogeneity = if domain_entropy > 0.0 {
        clamp_unit(1.0 - conditional_domain / domain_entropy)
    } else {
        1.0
    };
    let completeness = if group_entropy > 0.0 {
        clamp_unit(1.0 - conditional_group / group_entropy)
    } else {
        1.0
    };
    let v_measure = if homogeneity + completeness > 0.0 {
        clamp_unit(2.0 * homogeneity * completeness / (homogeneity + completeness))
    } else {
        0.0
    };

    DomainGovernanceMetrics {
        v_measure,
        homogeneity,
        completeness,
        mean_dos: clamp_unit(mean_dos),
        mean_dof: clamp_unit(mean_dof),
        directory_purity: clamp_unit(dominant_total as f64 / total),
    }
}

/// 以自然对数计算计数分布的香农熵；总和为 0 时返回 0。
fn entropy(counts: impl IntoIterator<Item = usize>) -> f64 {
    let counts: Vec<usize> = counts.into_iter().filter(|count| *count > 0).collect();
    let total: usize = counts.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let total = total as f64;
    let mut value = 0.0;
    for count in counts {
        let share = count as f64 / total;
        value -= share * share.ln();
    }
    value
}

/// 归一化条件熵的分母 `ln(类别数)`；退化为单类别时无可归一化信息量，返回 `None`。
fn log_scale(categories: usize) -> Option<f64> {
    if categories < 2 {
        None
    } else {
        Some((categories as f64).ln())
    }
}

/// 把浮点结果收进 `0..=1`，顺带吸收浮点误差与非有限值。
fn clamp_unit(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::{DomainBoundaryRole, DomainProvenanceTier};

    /// 构造一个归属事实；度量只读取路径与 `domain_id`。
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

    /// 按 `(物理顶层目录, 逻辑域, 文件数)` 三元组铺开夹具；文件名带域前缀保证唯一。
    fn fixture(entries: &[(&str, &str, usize)]) -> Vec<DomainFile> {
        let mut files = Vec::new();
        for (group, domain, count) in entries {
            for index in 0..*count {
                files.push(file(&format!("{group}/{domain}_{index}.rs"), domain));
            }
        }
        files
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "期望 {expected}，实际 {actual}"
        );
    }

    #[test]
    fn vertical_slice_is_perfectly_aligned() {
        // 垂直业务切片：每个域的物理目录与逻辑域一一对应。
        let metrics = alignment_metrics(&fixture(&[
            ("order", "order", 3),
            ("billing", "billing", 2),
            ("inventory", "inventory", 4),
        ]));
        assert_close(metrics.v_measure, 1.0);
        assert_close(metrics.homogeneity, 1.0);
        assert_close(metrics.completeness, 1.0);
        assert_close(metrics.mean_dos, 0.0);
        assert_close(metrics.mean_dof, 1.0);
        assert_close(metrics.directory_purity, 1.0);
    }

    #[test]
    fn classic_technical_layering_maximizes_misalignment() {
        // 经典技术分层：controller/service 层各自均匀混入全部业务域，物理与逻辑正交。
        let layered = alignment_metrics(&fixture(&[
            ("controller", "order", 10),
            ("controller", "billing", 10),
            ("repository", "order", 10),
            ("repository", "billing", 10),
        ]));
        assert_close(layered.homogeneity, 0.0);
        assert_close(layered.completeness, 0.0);
        assert_close(layered.v_measure, 0.0);
        assert_close(layered.mean_dos, 1.0);
        assert_close(layered.mean_dof, 0.0);
        assert_close(layered.directory_purity, 0.5);

        // 数值趋势：越对齐的仓 V 越高、DoS 越低、DoF 与纯度越高。
        let vertical = alignment_metrics(&fixture(&[
            ("order", "order", 3),
            ("billing", "billing", 2),
        ]));
        assert!(vertical.v_measure > layered.v_measure);
        assert!(vertical.mean_dos < layered.mean_dos);
        assert!(vertical.mean_dof > layered.mean_dof);
        assert!(vertical.directory_purity > layered.directory_purity);
    }

    #[test]
    fn drift_monolith_at_three_quarter_purity_follows_v_measure_math() {
        // 漂移单体：billing 独占一个目录、order 独占一个目录，第三个目录 3:3 混住。
        // 手工核算（ln2 = 0.6931，ln3 = 1.0986）：
        // H(C) = ln2；H(C|K) = 6/12 · ln2 → h = 0.5；
        // H(K) = ln3；H(K|C) = ln2 → c = 1 - ln2/ln3 = 1/3；
        // V = 2·0.5·(1/3) / (0.5 + 1/3) = 0.4；目录纯度 = (3+3+3)/12 = 0.75。
        let files = fixture(&[
            ("billing", "billing", 3),
            ("order", "order", 3),
            ("mixed", "order", 3),
            ("mixed", "billing", 3),
        ]);
        let metrics = alignment_metrics(&files);
        assert_close(metrics.homogeneity, 0.5);
        assert_close(metrics.completeness, 1.0 / 3.0);
        assert_close(metrics.v_measure, 0.4);
        assert_close(metrics.directory_purity, 0.75);
        // DoS：每个域都以 1:1 均分到 order/mixed 或 billing/mixed 两个目录，
        // 归一化后为 ln2/ln3；按文件数加权后仍是同一值。
        assert_close(metrics.mean_dos, std::f64::consts::LN_2 / 3.0f64.ln());
        // DoF：两个纯目录各 1.0（权重 3/12），混住目录 1 - ln2/ln2 = 0（权重 6/12）。
        assert_close(metrics.mean_dof, 0.5);

        // 漂移单体应落在“正交分层”与“垂直切片”之间。
        let layered = alignment_metrics(&fixture(&[
            ("controller", "order", 10),
            ("controller", "billing", 10),
            ("repository", "order", 10),
            ("repository", "billing", 10),
        ]));
        let vertical = alignment_metrics(&fixture(&[
            ("order", "order", 3),
            ("billing", "billing", 2),
        ]));
        assert!(layered.v_measure < metrics.v_measure);
        assert!(metrics.v_measure < vertical.v_measure);
        assert!(layered.directory_purity < metrics.directory_purity);
        assert!(metrics.directory_purity < vertical.directory_purity);
    }

    #[test]
    fn empty_and_single_category_inputs_are_handled() {
        // 空输入：全部 0，且不产生 NaN。
        let empty = alignment_metrics(&[]);
        assert_close(empty.v_measure, 0.0);
        assert_close(empty.homogeneity, 0.0);
        assert_close(empty.completeness, 0.0);
        assert_close(empty.mean_dos, 0.0);
        assert_close(empty.mean_dof, 0.0);
        assert_close(empty.directory_purity, 0.0);

        // 单类别（一个域落在一个目录）：按完美一致处理。
        let single = v_measure_from_contingency(&BTreeMap::from([(
            ("order".to_string(), "order".to_string()),
            5usize,
        )]));
        assert_close(single.v_measure, 1.0);
        assert_close(single.homogeneity, 1.0);
        assert_close(single.completeness, 1.0);
        assert_close(single.mean_dos, 0.0);
        assert_close(single.mean_dof, 1.0);
        assert_close(single.directory_purity, 1.0);

        // 单逻辑域被拆到两个目录：h = 1，但 K 有两个取值，c 按严格定义退化为 0。
        let scattered =
            alignment_metrics(&fixture(&[("service", "order", 2), ("web", "order", 1)]));
        assert_close(scattered.homogeneity, 1.0);
        assert_close(scattered.completeness, 0.0);
        assert_close(scattered.v_measure, 0.0);
        assert_close(scattered.directory_purity, 1.0);
        assert_close(scattered.mean_dof, 1.0);
        // DoS = H([2, 1]) / ln2，即二值分布归一化熵 0.9182958340544896。
        assert_close(scattered.mean_dos, 0.918_295_834_054_489_6);

        // 单物理目录混住两个域：c = 1，h = 0，纯度为 3/4。
        let monolith = alignment_metrics(&fixture(&[
            ("monolith", "order", 3),
            ("monolith", "billing", 1),
        ]));
        assert_close(monolith.homogeneity, 0.0);
        assert_close(monolith.completeness, 1.0);
        assert_close(monolith.v_measure, 0.0);
        assert_close(monolith.mean_dos, 0.0);
        assert_close(monolith.directory_purity, 0.75);
        // DoF = 1 - H([3, 1]) / ln2，即二值分布归一化熵的补 0.1887218755408671。
        assert_close(monolith.mean_dof, 0.188_721_875_540_867_1);
    }

    #[test]
    fn contingency_conserves_every_file_and_uses_physical_top_group() {
        let files = vec![
            file("crates/karta-view/src/arch/mod.rs", "order"),
            file("crates/karta-query/src/lib.rs", "order"),
            file("crates\\karta-view\\src\\graph.rs", "billing"),
            file("main.rs", "order"),
            file("crates/karta-view/src/arch/arch.rs", "order"),
        ];
        let counts = contingency(&files);
        // 五个文件、四个键：`crates/<name>` 归并、根目录回退到 `(root)`、反斜杠被规范化。
        assert_eq!(counts.values().sum::<usize>(), files.len());
        assert_eq!(
            counts.get(&("order".to_string(), "crates/karta-view".to_string())),
            Some(&2)
        );
        assert_eq!(
            counts.get(&("billing".to_string(), "crates/karta-view".to_string())),
            Some(&1)
        );
        assert_eq!(
            counts.get(&("order".to_string(), "crates/karta-query".to_string())),
            Some(&1)
        );
        assert_eq!(
            counts.get(&("order".to_string(), "(root)".to_string())),
            Some(&1)
        );

        // 行和/列和守恒，且所有指标有限并落在 0..=1。
        let metrics = alignment_metrics(&files);
        for value in [
            metrics.v_measure,
            metrics.homogeneity,
            metrics.completeness,
            metrics.mean_dos,
            metrics.mean_dof,
            metrics.directory_purity,
        ] {
            assert!(value.is_finite(), "指标必须有限：{value}");
            assert!((0.0..=1.0).contains(&value), "指标必须落在 0..=1：{value}");
        }
        // V-measure 必须严格是 h 与 c 的调和均值。
        assert_close(
            metrics.v_measure * (metrics.homogeneity + metrics.completeness),
            2.0 * metrics.homogeneity * metrics.completeness,
        );
    }
}
