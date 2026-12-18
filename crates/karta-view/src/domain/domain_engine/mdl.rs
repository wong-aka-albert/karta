//! MDL Glob 归并压缩：把「文件 → 业务域」分配表压成最短描述长度的
//! `karta.arch.toml` v2 局部补丁（[`ArchPatchPlan`]）。
//!
//! # 为什么要有这一层
//!
//! 五信号引擎（[`super`]）为每个文件算出归属后，如果直接把结果逐个写进
//! `[domains.<id>].pinned_files`，一个 3 万文件的仓会生成 3 万行配置：既不可读，也不可能
//! 人工评审。最小描述长度（MDL）的直觉是——**能用一条 `dir/**` 表达的集合，就不该用 N 条
//! 精确路径表达**。于是本模块先把目录内的目标域计数自底向上聚合，按“折叠是否真的更省规则
//! 条数”决定折叠哪一级前缀，再把它折叠成一条 glob；少数例外用精确路径排斥并 pin 回真实目标域。
//!
//! # 两个入口
//!
//! - [`human_patch`]：人工改派（前端审计队列的“改派至指定域 / 标为 SharedKernel”）。人工只
//!   对个别文件做了决策，因此**绝不折叠目录**，只写精确 `pinned_files`，默认把决策锁定成 P0。
//! - [`compress_full_assignments`]：全量分配表（`arch_init_draft` 草案与 WASM
//!   `preview_mdl_patch`）。先做目录折叠与例外排斥，其余文件保留紧凑有序的 `pinned_files`。
//!
//! # 折叠规则
//!
//! 1. 只考虑分配表里真实出现过的目录前缀（不读盘、不猜目录）；
//! 2. 某非空目录下**至少 2 个文件**且单一目标域占比 **≥ 85%** 时才“够格”折叠为该域的
//!    `include_globs = ["<dir>/**"]`（整数百分比比较，不用浮点，结果与平台无关）；
//! 3. 够格还不够——真要折叠，必须**严格省下**描述长度：一条 `include` 加全部例外规则
//!    （例外文件 2 条 = 精确 `exclude` + 目标域 `pin`；整枝例外 2 条 = `exclude`/`include`
//!    各一条）要比“本级文件逐条 pin + 子目录各自最优”的条数更少。代价自底向上先算清楚，
//!    再自顶向下落地；**平局保留更细的目录**，因此不会出现“整棵 `src/**` 被一个域吃掉”
//!    这种过宽锁定；
//! 4. 例外文件（少数派）同时写入折叠域的 `exclude_globs`（精确路径，与
//!    [`crate::domain::shared::arch_spec::ArchDomain::matches`] 的“先 exclude 后 include”语义一致）和目标域的
//!    `pinned_files`，因此 patch 落盘后既不会漏文件，也不会把例外文件吞进多数域；
//! 5. 若例外整枝属于另一个域（某子目录下所有文件同属一个别的域，且至少 2 个文件），
//!    改用一条 `<subdir>/**` 排斥 + 一条 `<subdir>/**` 收编，比逐文件排斥 + pin 的描述长度
//!    更短；单文件例外仍走精确路径，便于人工审计；
//! 6. 仓库根目录不折叠：`**` 会把将来新增的所有目录一起锁死，破坏渐进治理；
//! 7. 混合目录（单域占比 < 85%）不折叠，其文件按路径字典序保留精确 `pinned_files`。
//!
//! # 确定性
//!
//! 全部中间结构都是 [`BTreeMap`] / [`BTreeSet`]，最终输出按域 ID 与规则文本排序去重；
//! 同一分配表在不同插入顺序（含前端打乱、WASM 随机顺序）下得到**逐字节相同**的补丁。
//! 同一文件出现互相冲突的多条分配时，按“目标 ID 字典序最小者胜，目标相同则锁定优先”
//! 仲裁，同样与输入顺序无关。
//!
//! # 补丁字段语义（与 `web/src/api/archSpec.ts` 的 `ArchDomainPatch` 对齐）
//!
//! - `None`（JSON 里整个键缺席）= 该字段不动，落盘时保留原值；
//! - 全量压缩下 `include_globs` / `exclude_globs` / `pinned_files` 一律给出 `Some`（可能是
//!   空数组），语义是“整体覆盖现有规则”，避免历史残留 glob 继续生效；
//! - 人工增量补丁只给出非空字段，其余保持 `None`。
//!
//! # 写回语义（[`ArchPatchMode`]）
//!
//! 单看字段是否出现无法区分“整体覆盖”和“增量改派”：人工补丁只列出本次改派的文件，若落盘时
//! 整表覆写 `pinned_files`，目标域的历史 pin 会被静默清空；而被改派文件若仍 pin 在先声明的旧域，
//! 由于 `ArchSpec::domain_of` 按声明序命中**首个** `pins(file)`，改派根本不会生效。因此补丁自带
//! 模式：
//!
//! - [`ArchPatchMode::Replace`]（缺省值，向后兼容旧客户端）：给出的数组字段整体覆盖；
//! - [`ArchPatchMode::Incremental`]（[`human_patch`] 产出）：`pinned_files` 视为“目标域新增项”，
//!   落盘时与目标域原 pin 合并去重并稳定排序，同时把这些文件从**所有其它域**的 `pinned_files`
//!   中移除；`include_globs` / `exclude_globs` 等字段仍按“出现即覆盖”处理。
//!
//! 本模块是纯数据 + 纯函数：不读盘、不依赖 `toml`/`toml_edit`，可在 `wasm32` 下完整编译；
//! 真正把补丁写进 TOML 与 `If-Match` 校验由 `arch_toml.rs`（`fs` 特性）负责。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::domain::shared::arch_spec::ArchDomainKind;

/// 一个目录被折叠成 `include_globs` 所需的最少文件数。
///
/// 少于两个文件的目录折叠后并不省描述长度：一条 `dir/**` 反而比一条精确路径更难读。
const MIN_COLLAPSE_FILES: usize = 2;
/// 折叠所需的单域占比（百分数整数，用整数比较避免浮点误差与平台差异）。
const COLLAPSE_SHARE_PERCENT: usize = 85;
/// 整枝排斥的最少文件数；单个例外文件仍走精确路径，便于人工审计。
const MIN_BRANCH_EXCLUDE_FILES: usize = 2;

/// 一条改派决策：把 `file` 归到 `target` 域。
///
/// 字段与顺序同 `web/src/api/archSpec.ts` 的 `DomainAssignment`，可直接作为
/// `preview_mdl_patch` / `POST /api/arch/spec/preview-diff` 的请求体反序列化。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainAssignment {
    /// 工作区相对路径（统一 `/` 分隔；`\`、`./`、重复分隔符都会被归一化）。
    pub file: String,
    /// 目标域 ID，或停靠区 ID（`shared_kernel` / `shared_contract` / `infra` / `unassigned`）。
    pub target: String,
    /// 人工决策默认锁定为 P0；显式 `false` 只用于“非锁定改派预览”。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
}

/// 单个域的局部补丁；`None` 表示“该字段不动”。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchDomainPatch {
    /// 目标域 ID（对应 TOML 的 `[domains.<id>]`）。
    pub id: String,
    /// 展示名；只有共享底座给出规范名，业务域保持 `None` 以免覆盖用户自定义 label。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `closed` / `open`；业务域保持 `None`，不把已有的 `open` 域改回 `closed`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ArchDomainKind>,
    /// 是否作为 P0 吸收态种子。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    /// 归属 glob；`Some(空数组)` 表示清空现有 glob。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_globs: Option<Vec<String>>,
    /// 排斥 glob；精确路径同样按 glob 语义参与匹配。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_globs: Option<Vec<String>>,
    /// 精确工作区相对路径，优先级高于一切 glob。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_files: Option<Vec<String>>,
    /// 对外门面 glob；MDL 压缩不臆测封装边界，恒为 `None`（由 `roles.rs` / 人工配置给出）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_api_globs: Option<Vec<String>>,
}

/// 一份完整补丁：只包含需要新增/修改的域，数组内按域 ID 稳定排序。
///
/// `mode` 决定 `pinned_files` 的落盘语义（见模块文档「写回语义」）。它是可缺省的附加字段：
/// 旧客户端不写 `mode` 时按 [`ArchPatchMode::Replace`] 处理，且默认值不会出现在 JSON 里，
/// 因此全量压缩补丁的对外形状保持不变。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPatchPlan {
    /// 写回语义；`replace` 为缺省值（兼容未标注模式的旧补丁）。
    #[serde(default, skip_serializing_if = "ArchPatchMode::is_replace")]
    pub mode: ArchPatchMode,
    /// 需要新增或修改的域。
    pub domains: Vec<ArchDomainPatch>,
}

/// 补丁的写回语义：决定 `pinned_files` 是“整体覆盖”还是“增量合并”。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchPatchMode {
    /// 全量替换：给出的数组字段整体覆盖现有规则，历史残留规则一律丢弃。
    #[default]
    Replace,
    /// 人工增量：`pinned_files` 与目标域原 pin 合并去重，并被改派文件从其它域移除。
    Incremental,
}

impl ArchPatchMode {
    /// 是否全量替换；用于 `skip_serializing_if` 让缺省语义不进入 JSON。
    fn is_replace(&self) -> bool {
        *self == Self::Replace
    }
}

impl ArchPatchPlan {
    /// 按域 ID 取补丁；供 `arch_toml` 落盘与前端 diff 渲染共用。
    pub fn domain(&self, id: &str) -> Option<&ArchDomainPatch> {
        self.domains.iter().find(|patch| patch.id == id)
    }

    /// 是否没有任何域需要修改。
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }
}

/// 人工改派 ⇒ 只写精确 `pinned_files` 的补丁（**不折叠目录**）。
///
/// 人工只对显式列出的文件做了决策，任何 `dir/**` 都会顺手改掉用户没看过的文件，因此这里
/// 一条 glob 都不写：
///
/// - 每个目标域生成一条 [`ArchDomainPatch`]，`pinned_files` 去重后按路径字典序输出；
/// - `locked` 默认 `true`（P0 不可覆盖吸收态）；只有该域**所有**分配都显式写了
///   `locked: false` 时才输出 `locked: false`，用于“先看效果再锁定”的预览流程；
/// - 停靠区 ID 额外带规范 `label` / `kind`（见下方 `dock_identity` 映射表），业务域保持
///   `None`，以免覆盖用户已有配置。
pub fn human_patch(assignments: &[DomainAssignment]) -> ArchPatchPlan {
    let entries = normalize_assignments(assignments);
    let locks = lock_map(&entries);
    let mut builder = PatchBuilder::default();
    for entry in &entries {
        builder.pin(&entry.target, &entry.file);
    }
    finish(&builder, &locks, ArchPatchMode::Incremental)
}

/// 全量分配表 ⇒ 经 MDL 目录归并后的补丁。
///
/// 折叠规则见模块文档第 1–7 条：先自底向上标注代价，再自顶向下落地；未被任何折叠覆盖的
/// 文件按目标域收进紧凑有序的 `pinned_files`。全量语义下三类规则字段一定给出 `Some`
/// （可能是空数组），落盘时应整体覆盖目标域的对应数组，避免旧 glob 继续生效。
pub fn compress_full_assignments(assignments: &[DomainAssignment]) -> ArchPatchPlan {
    let entries = normalize_assignments(assignments);
    let locks = lock_map(&entries);
    let mut tree = build_tree(&entries);
    tree.annotate();
    let mut builder = PatchBuilder::default();
    emit(&tree, &mut builder);
    finish(&builder, &locks, ArchPatchMode::Replace)
}

/// 归一化后的一条分配：路径与目标已清洗，`explicit_unlocked` 表示人工显式要求不锁定。
struct NormalizedAssignment {
    file: String,
    target: String,
    explicit_unlocked: bool,
}

/// 归一化工作区相对路径；越界（`..`）或空路径返回 `None`。
///
/// 统一 `\` → `/`，丢弃空段与 `.`，因此 `./a\b//c.rs`、`a/b/c.rs` 得到同一结果。
fn normalize_path(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    let mut segments = Vec::new();
    for segment in unified.split('/') {
        match segment {
            "" | "." => {}
            ".." => return None,
            other => segments.push(other),
        }
    }
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// 归一化目标域 ID：只去首尾空白，不做大小写折叠（域 ID 是用户可见的稳定键）。
fn normalize_domain_id(raw: &str) -> String {
    raw.trim().to_string()
}

/// 同一文件的冲突分配仲裁：目标 ID 字典序最小者胜；目标相同则锁定优先。
///
/// 这条规则让“同一文件既被分到 A 又被分到 B”的输入也保持顺序无关的确定性结果。
fn candidate_wins(
    candidate_target: &str,
    candidate_unlocked: bool,
    kept_target: &str,
    kept_unlocked: bool,
) -> bool {
    candidate_target < kept_target
        || (candidate_target == kept_target && kept_unlocked && !candidate_unlocked)
}

/// 归一化并去重分配表，结果按文件路径字典序排列。
fn normalize_assignments(assignments: &[DomainAssignment]) -> Vec<NormalizedAssignment> {
    let mut chosen = BTreeMap::<String, (String, bool)>::new();
    for assignment in assignments {
        let Some(file) = normalize_path(&assignment.file) else {
            continue;
        };
        let target = normalize_domain_id(&assignment.target);
        if file.is_empty() || target.is_empty() {
            continue;
        }
        let explicit_unlocked = assignment.locked == Some(false);
        let replace = chosen
            .get(&file)
            .is_none_or(|(kept_target, kept_unlocked)| {
                candidate_wins(&target, explicit_unlocked, kept_target, *kept_unlocked)
            });
        if replace {
            chosen.insert(file, (target, explicit_unlocked));
        }
    }
    chosen
        .into_iter()
        .map(|(file, (target, explicit_unlocked))| NormalizedAssignment {
            file,
            target,
            explicit_unlocked,
        })
        .collect()
}

/// 每个目标域是否锁定：只要有一条分配没有显式 `locked = false`，该域就锁定（默认 P0）。
fn lock_map(entries: &[NormalizedAssignment]) -> BTreeMap<String, bool> {
    let mut locks = BTreeMap::<String, bool>::new();
    for entry in entries {
        let slot = locks.entry(entry.target.clone()).or_insert(false);
        *slot = *slot || !entry.explicit_unlocked;
    }
    locks
}

/// 目录树节点：`prefix` 是相对目录前缀（根为空串），计数覆盖整个子树。
#[derive(Default)]
struct DirNode {
    prefix: String,
    /// 直接位于本目录的文件 → 目标域。
    files: BTreeMap<String, String>,
    /// 子目录（按段名排序）。
    dirs: BTreeMap<String, DirNode>,
    /// 整个子树（含本目录文件与所有子目录）的目标域计数。
    counts: BTreeMap<String, usize>,
    /// 整个子树的文件总数。
    total: usize,
    /// 本子树按最优策略落地所需的规则条数；由 [`DirNode::annotate`] 自底向上标注。
    optimal: usize,
    /// 整个子树折叠成一条 `include_globs` 时的规则条数；不够格折叠为 `None`。
    fold: Option<usize>,
}

impl DirNode {
    /// 插入一个文件；`dirs` 为它所在的目录段序列（最后一段是文件名，不在其中）。
    fn insert(&mut self, dirs: &[&str], file: &str, target: &str) {
        *self.counts.entry(target.to_string()).or_insert(0) += 1;
        self.total += 1;
        let Some((segment, rest)) = dirs.split_first() else {
            self.files.insert(file.to_string(), target.to_string());
            return;
        };
        let prefix = join_prefix(&self.prefix, segment);
        let child = self.dirs.entry((*segment).to_string()).or_default();
        child.prefix = prefix;
        child.insert(rest, file, target);
    }

    /// 整个子树是否只剩一个目标域（用于“整枝排斥”判定）。
    fn pure_target(&self) -> Option<&str> {
        if self.total < MIN_BRANCH_EXCLUDE_FILES {
            return None;
        }
        let mut iter = self.counts.iter();
        let (id, _) = iter.next()?;
        iter.next().is_none().then_some(id.as_str())
    }

    /// 可折叠时返回占多数的目标域 ID。
    ///
    /// 条件：非空前缀（仓库根不折叠）、子树至少 [`MIN_COLLAPSE_FILES`] 个文件、单一目标域
    /// 占比 ≥ [`COLLAPSE_SHARE_PERCENT`]。计数相同时不存在能过线的域（两个域无法同时 ≥ 85%），
    /// 但仍按“计数大者优先、ID 字典序小者优先”给出确定结果。
    fn dominant_target(&self) -> Option<&str> {
        if self.prefix.is_empty() || self.total < MIN_COLLAPSE_FILES {
            return None;
        }
        let (id, count) = self
            .counts
            .iter()
            .max_by(|left, right| left.1.cmp(right.1).then_with(|| right.0.cmp(left.0)))?;
        (count * 100 >= self.total * COLLAPSE_SHARE_PERCENT).then_some(id.as_str())
    }

    /// 自底向上标注 MDL 代价，返回本子树的最优规则条数。
    ///
    /// 代价口径就是“最终写进 TOML 的规则条数”：一条 `include` / 一条 `exclude` / 一条
    /// `pin` 都算 1。因此折叠只有在**严格**少于“保留本层”时才值得，平局交给更细的目录。
    fn annotate(&mut self) -> usize {
        let mut keep = self.files.len();
        for child in self.dirs.values_mut() {
            keep += child.annotate();
        }
        let fold = self
            .dominant_target()
            .map(|dominant| 1 + absorb_cost(self, dominant));
        self.fold = fold;
        self.optimal = fold.map_or(keep, |cost| cost.min(keep));
        self.optimal
    }
}

/// 拼接目录前缀：根（空串）下的一级目录就是它自己的段名。
fn join_prefix(parent: &str, segment: &str) -> String {
    if parent.is_empty() {
        segment.to_string()
    } else {
        format!("{parent}/{segment}")
    }
}

/// 目录前缀的归属 glob：`src/order` → `src/order/**`。
fn dir_glob(prefix: &str) -> String {
    format!("{prefix}/**")
}

/// 按归一化分配表构建目录树。
fn build_tree(entries: &[NormalizedAssignment]) -> DirNode {
    let mut root = DirNode::default();
    for entry in entries {
        let segments: Vec<&str> = entry
            .file
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        // `normalize_path` 保证至少一段；最后一段是文件名，其余是所在目录。
        let (dirs, _file) = segments.split_at(segments.len().saturating_sub(1));
        root.insert(dirs, &entry.file, &entry.target);
    }
    root
}

/// 递归折叠：本目录“够格且确实更省”才整体折叠并排斥外来文件，否则钉住本级文件后下探。
fn emit(node: &DirNode, builder: &mut PatchBuilder) {
    // 保留本层：本级文件各一条 pin，子目录按它们各自的最优条数落地。
    let keep = node.files.len() + node.dirs.values().map(|child| child.optimal).sum::<usize>();
    if let (Some(dominant), Some(fold)) = (node.dominant_target(), node.fold) {
        // 只有严格更省才折叠：平局保留更细的目录，避免出现 `src/**` 这类过宽锁定。
        if fold < keep {
            builder.include(dominant, dir_glob(&node.prefix));
            absorb_foreign(node, dominant, builder);
            return;
        }
    }
    for (file, target) in &node.files {
        builder.pin(target, file);
    }
    for child in node.dirs.values() {
        emit(child, builder);
    }
}

/// 折叠一个目录后，处理其中“不属于折叠域”的文件所需的规则条数。
fn absorb_cost(node: &DirNode, dominant: &str) -> usize {
    let mut cost = 2 * node
        .files
        .values()
        .filter(|target| target.as_str() != dominant)
        .count();
    for child in node.dirs.values() {
        match child.pure_target() {
            // 整枝属于另一个域：一条 exclude + 一条 include。
            Some(target) if target != dominant => cost += 2,
            _ => cost += absorb_cost(child, dominant),
        }
    }
    cost
}

/// 把折叠目录里不属于 `dominant` 的文件交还真实目标域。
///
/// - 整枝纯属另一个域（≥ [`MIN_BRANCH_EXCLUDE_FILES`] 个文件）时，用 `<subdir>/**` 同时排斥
///   与收编，描述长度最短；
/// - 否则逐文件精确排斥 + pin，例外数量少且每一项都能被人工审计。
fn absorb_foreign(node: &DirNode, dominant: &str, builder: &mut PatchBuilder) {
    for (file, target) in &node.files {
        if target != dominant {
            builder.exclude(dominant, file.clone());
            builder.pin(target, file);
        }
    }
    for child in node.dirs.values() {
        match child.pure_target() {
            Some(target) if target != dominant => {
                let glob = dir_glob(&child.prefix);
                builder.exclude(dominant, glob.clone());
                builder.include(target, glob);
            }
            _ => absorb_foreign(child, dominant, builder),
        }
    }
}

/// 共享底座 / 未归属停靠区的规范展示名与 `kind`。
///
/// 三个真正的底座用 `kind = "open"`：开放域允许被任意域依赖，后端会把命中文件直接停靠进
/// `shared_kernel` / `shared_contract` / `infra`。`unassigned` 故意保持 `kind = "closed"` 的
/// 普通配置：后端只把 `domain_id == "unassigned"` 的文件当孤儿候选，若写成 open 会被
/// `configured_open_dock` 归进 `SharedKernel`，等于把“还没有证据”的文件伪装成共享内核。
fn dock_identity(id: &str) -> Option<(&'static str, ArchDomainKind)> {
    let normalized = id.trim().to_ascii_lowercase().replace(['-', ' ', '.'], "_");
    match normalized.as_str() {
        "shared_kernel" | "sharedkernel" | "kernel" => Some(("SharedKernel", ArchDomainKind::Open)),
        "shared_contract" | "shared_contracts" | "sharedcontract" => {
            Some(("SharedContract", ArchDomainKind::Open))
        }
        "infra" | "infrastructure" => Some(("Infra", ArchDomainKind::Open)),
        "unassigned" => Some(("Unassigned", ArchDomainKind::Closed)),
        _ => None,
    }
}

/// 数组字段的 `Some`/`None` 约定：全量压缩一律给 `Some`（可能是空数组），
/// 人工增量补丁只在非空时给 `Some`。
fn array_field(values: BTreeSet<String>, full: bool) -> Option<Vec<String>> {
    let list: Vec<String> = values.into_iter().collect();
    (full || !list.is_empty()).then_some(list)
}

/// 累积每个目标域的三类规则集合；[`BTreeSet`] 同时负责排序与去重。
#[derive(Default)]
struct PatchBuilder {
    include: BTreeMap<String, BTreeSet<String>>,
    exclude: BTreeMap<String, BTreeSet<String>>,
    pinned: BTreeMap<String, BTreeSet<String>>,
}

impl PatchBuilder {
    fn include(&mut self, id: &str, pattern: String) {
        self.include
            .entry(id.to_string())
            .or_default()
            .insert(pattern);
    }

    fn exclude(&mut self, id: &str, pattern: String) {
        self.exclude
            .entry(id.to_string())
            .or_default()
            .insert(pattern);
    }

    fn pin(&mut self, id: &str, file: &str) {
        self.pinned
            .entry(id.to_string())
            .or_default()
            .insert(file.to_string());
    }
}

/// 把累积到的规则集合并成稳定排序的补丁；域 ID 覆盖三类集合的并集。
///
/// 全量替换（[`ArchPatchMode::Replace`]）三类规则字段一律给出 `Some`（可能是空数组），
/// 让落盘侧整体覆盖；增量模式只给出非空字段。
fn finish(
    builder: &PatchBuilder,
    locks: &BTreeMap<String, bool>,
    mode: ArchPatchMode,
) -> ArchPatchPlan {
    let full = mode == ArchPatchMode::Replace;
    let mut ids = BTreeSet::<String>::new();
    ids.extend(builder.include.keys().cloned());
    ids.extend(builder.exclude.keys().cloned());
    ids.extend(builder.pinned.keys().cloned());
    let domains = ids
        .into_iter()
        .map(|id| {
            let (label, kind) = match dock_identity(&id) {
                Some((label, kind)) => (Some(label.to_string()), Some(kind)),
                None => (None, None),
            };
            ArchDomainPatch {
                label,
                kind,
                locked: Some(locks.get(&id).copied().unwrap_or(true)),
                include_globs: array_field(
                    builder.include.get(&id).cloned().unwrap_or_default(),
                    full,
                ),
                exclude_globs: array_field(
                    builder.exclude.get(&id).cloned().unwrap_or_default(),
                    full,
                ),
                pinned_files: array_field(
                    builder.pinned.get(&id).cloned().unwrap_or_default(),
                    full,
                ),
                exported_api_globs: None,
                id,
            }
        })
        .collect();
    ArchPatchPlan { mode, domains }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::arch_spec::{ArchDomain, glob_match};

    /// 一条未显式指定锁定状态的分配。
    fn assignment(file: &str, target: &str) -> DomainAssignment {
        DomainAssignment {
            file: file.to_string(),
            target: target.to_string(),
            locked: None,
        }
    }

    /// 一条显式指定锁定状态的分配。
    fn locked_assignment(file: &str, target: &str, locked: bool) -> DomainAssignment {
        DomainAssignment {
            locked: Some(locked),
            ..assignment(file, target)
        }
    }

    /// `format!("src/order/f{i}.rs")` 形式的批量夹具。
    fn files(dir: &str, prefix: &str, count: usize, target: &str) -> Vec<DomainAssignment> {
        (0..count)
            .map(|index| assignment(&format!("{dir}/{prefix}{index}.rs"), target))
            .collect()
    }

    /// 取数组字段的只读切片，缺省视为空。
    fn slice(field: &Option<Vec<String>>) -> &[String] {
        field.as_deref().unwrap_or(&[])
    }

    /// 把 patch 还原成后端 `ArchDomain`，用于验证 glob 语义真的能 apply。
    fn domain_of(patch: &ArchDomainPatch) -> ArchDomain {
        ArchDomain {
            id: patch.id.clone(),
            label: patch.label.clone().unwrap_or_default(),
            kind: patch.kind.unwrap_or_default(),
            locked: patch.locked.unwrap_or(false),
            include_globs: slice(&patch.include_globs).to_vec(),
            exclude_globs: slice(&patch.exclude_globs).to_vec(),
            pinned_files: slice(&patch.pinned_files).to_vec(),
            exported_api_globs: slice(&patch.exported_api_globs).to_vec(),
            ..ArchDomain::default()
        }
    }

    #[test]
    fn nine_of_ten_files_collapse_into_one_glob_with_one_exception() {
        let mut assignments = files("src/order", "module_", 9, "order");
        assignments.push(assignment("src/order/legacy.rs", "inventory"));
        let plan = compress_full_assignments(&assignments);

        let order = plan.domain("order").expect("order 域补丁");
        assert_eq!(slice(&order.include_globs), ["src/order/**"]);
        assert_eq!(slice(&order.exclude_globs), ["src/order/legacy.rs"]);
        assert!(slice(&order.pinned_files).is_empty(), "折叠后不该再有 pin");
        assert_eq!(order.locked, Some(true));
        assert_eq!(order.kind, None, "业务域不覆盖已有 kind");

        let inventory = plan.domain("inventory").expect("inventory 域补丁");
        assert_eq!(slice(&inventory.pinned_files), ["src/order/legacy.rs"]);
        assert!(
            slice(&inventory.include_globs).is_empty(),
            "单文件例外只 pin，不再折叠"
        );

        // 折叠结果必须能被后端 glob 语义原样消费。
        let order_domain = domain_of(order);
        assert!(order_domain.matches("src/order/module_0.rs"));
        assert!(order_domain.matches("src/order/module_8.rs"));
        assert!(!order_domain.matches("src/order/legacy.rs"));
        assert!(glob_match("src/order/**", "src/order/nested/deep.rs"));
        assert!(domain_of(inventory).matches("src/order/legacy.rs"));
    }

    #[test]
    fn cascade_directory_folds_86_percent_and_keeps_three_exceptions() {
        let mut assignments = files("src/billing", "f", 17, "billing");
        assignments.extend(files("src/billing", "shared", 3, "auth"));
        let plan = compress_full_assignments(&assignments);

        let billing = plan.domain("billing").expect("billing 域补丁");
        assert_eq!(slice(&billing.include_globs), ["src/billing/**"]);
        assert_eq!(
            slice(&billing.exclude_globs),
            [
                "src/billing/shared0.rs",
                "src/billing/shared1.rs",
                "src/billing/shared2.rs",
            ]
        );
        let auth = plan.domain("auth").expect("auth 域补丁");
        assert_eq!(slice(&auth.pinned_files).len(), 3);
    }

    #[test]
    fn mixed_directory_below_share_threshold_keeps_compact_pins() {
        let mut assignments = files("controllers", "order_", 3, "order");
        assignments.extend(files("controllers", "user_", 2, "user"));
        assignments.extend(files("reports", "report_", 16, "reports"));
        assignments.extend(files("reports", "audit_", 4, "audit"));
        let plan = compress_full_assignments(&assignments);

        // `controllers` 只有 3/5 = 60%，`reports` 只有 16/20 = 80%，都必须保持精确 pin。
        for id in ["order", "user", "reports", "audit"] {
            let patch = plan.domain(id).expect("域补丁");
            assert!(
                slice(&patch.include_globs).is_empty(),
                "{id} 不该被折叠成 glob"
            );
            assert!(slice(&patch.exclude_globs).is_empty());
        }
        assert_eq!(
            slice(&plan.domain("order").expect("order").pinned_files),
            [
                "controllers/order_0.rs",
                "controllers/order_1.rs",
                "controllers/order_2.rs",
            ]
        );
        assert_eq!(
            slice(&plan.domain("reports").expect("reports").pinned_files).len(),
            16
        );
    }

    #[test]
    fn small_human_decision_never_folds_the_directory() {
        let assignments = [
            assignment("src/order/a.rs", "order"),
            assignment("src/order/b.rs", "order"),
        ];
        let human = human_patch(&assignments);
        let order = human.domain("order").expect("order 域补丁");
        assert!(order.include_globs.is_none(), "人工补丁不折叠目录");
        assert!(order.exclude_globs.is_none());
        assert_eq!(
            slice(&order.pinned_files),
            ["src/order/a.rs", "src/order/b.rs"]
        );
        assert_eq!(order.locked, Some(true), "人工决策默认锁定为 P0");

        // 同样两条输入交给全量压缩就会折叠，二者刻意保持不同策略。
        let compressed = compress_full_assignments(&assignments);
        assert_eq!(
            slice(&compressed.domain("order").expect("order").include_globs),
            ["src/order/**"]
        );
    }

    #[test]
    fn foreign_branch_is_excluded_by_glob_but_lone_exception_stays_exact() {
        let mut assignments = files("src/order", "f", 20, "order");
        assignments.extend(files("src/order/service", "handler_", 2, "handled"));
        assignments.push(assignment("src/order/legacy/old.rs", "inventory"));
        let plan = compress_full_assignments(&assignments);

        let order = plan.domain("order").expect("order 域补丁");
        // 20/23 ≈ 87% → 折叠；两个文件的服务子目录走整枝排斥，单文件子目录走精确排斥。
        assert_eq!(slice(&order.include_globs), ["src/order/**"]);
        assert_eq!(
            slice(&order.exclude_globs),
            ["src/order/legacy/old.rs", "src/order/service/**"]
        );
        assert_eq!(
            slice(
                &plan
                    .domain("handled")
                    .expect("handled 域补丁")
                    .include_globs
            ),
            ["src/order/service/**"]
        );
        assert_eq!(
            slice(
                &plan
                    .domain("inventory")
                    .expect("inventory 域补丁")
                    .pinned_files
            ),
            ["src/order/legacy/old.rs"]
        );
    }

    #[test]
    fn dock_targets_get_canonical_label_and_kind() {
        let assignments = [
            assignment("core/primitives.rs", "shared_kernel"),
            assignment("core/dto/order.ts", "shared_contract"),
            assignment("core/log/logger.rs", "infra"),
            assignment("core/orphan.rs", "unassigned"),
        ];
        for plan in [
            human_patch(&assignments),
            compress_full_assignments(&assignments),
        ] {
            let kernel = plan.domain("shared_kernel").expect("shared_kernel");
            assert_eq!(kernel.label.as_deref(), Some("SharedKernel"));
            assert_eq!(kernel.kind, Some(ArchDomainKind::Open));

            let contract = plan.domain("shared_contract").expect("shared_contract");
            assert_eq!(contract.label.as_deref(), Some("SharedContract"));
            assert_eq!(contract.kind, Some(ArchDomainKind::Open));

            let infra = plan.domain("infra").expect("infra");
            assert_eq!(infra.label.as_deref(), Some("Infra"));
            assert_eq!(infra.kind, Some(ArchDomainKind::Open));

            // 未归属停靠区保持 closed：后端据此继续把它当孤儿候选，而不是混进 SharedKernel。
            let unassigned = plan.domain("unassigned").expect("unassigned");
            assert_eq!(unassigned.label.as_deref(), Some("Unassigned"));
            assert_eq!(unassigned.kind, Some(ArchDomainKind::Closed));
        }
    }

    #[test]
    fn explicit_unlocked_assignments_produce_an_unlocked_patch() {
        let assignments = [
            locked_assignment("src/order/a.rs", "order", false),
            locked_assignment("src/order/b.rs", "order", false),
            locked_assignment("src/user/a.rs", "user", false),
            assignment("src/user/b.rs", "user"),
        ];
        let plan = human_patch(&assignments);
        assert_eq!(plan.domain("order").expect("order").locked, Some(false));
        // 只要有一条分配没显式关闭锁定，该域仍然按 P0 锁定。
        assert_eq!(plan.domain("user").expect("user").locked, Some(true));
    }

    #[test]
    fn paths_are_normalized_and_duplicates_are_arbitrated_order_independently() {
        let assignments = [
            assignment("./src\\order\\a.rs", "order"),
            assignment("src/order//a.rs", "order"),
            assignment("src/order/../../etc/passwd", "order"),
            assignment("src/order/b.rs", "user"),
            assignment("src/order/b.rs", "billing"),
            assignment("", "order"),
            assignment("src/order/c.rs", "  "),
        ];
        let plan = human_patch(&assignments);
        assert_eq!(
            slice(&plan.domain("order").expect("order").pinned_files),
            ["src/order/a.rs"]
        );
        // `billing` < `user`：冲突分配按目标 ID 字典序最小者胜。
        assert_eq!(
            slice(&plan.domain("billing").expect("billing").pinned_files),
            ["src/order/b.rs"]
        );
        assert!(plan.domain("user").is_none());
    }

    #[test]
    fn empty_input_produces_an_empty_plan() {
        let plan = compress_full_assignments(&[]);
        assert!(plan.is_empty());
        assert_eq!(
            serde_json::to_string(&plan).expect("json"),
            r#"{"domains":[]}"#
        );
    }

    #[test]
    fn patch_mode_separates_full_replacement_from_human_incremental() {
        let full = compress_full_assignments(&[assignment("src/order/a.rs", "order")]);
        assert_eq!(full.mode, ArchPatchMode::Replace);
        let json = serde_json::to_string(&full).expect("json");
        assert!(
            !json.contains("mode"),
            "缺省语义不该进入 JSON，全量补丁形状保持向后兼容: {json}"
        );

        let human = human_patch(&[assignment("src/order/a.rs", "order")]);
        assert_eq!(human.mode, ArchPatchMode::Incremental);
        let value = serde_json::to_value(&human).expect("json");
        assert_eq!(value["mode"], serde_json::json!("incremental"));

        // 旧客户端补丁不带 mode ⇒ 仍然按“出现即覆盖”解释；显式 incremental 才做增量合并。
        let legacy: ArchPatchPlan = serde_json::from_str(r#"{"domains":[]}"#).expect("旧补丁");
        assert_eq!(legacy.mode, ArchPatchMode::Replace);
        let incremental: ArchPatchPlan =
            serde_json::from_str(r#"{"mode":"incremental","domains":[]}"#).expect("增量补丁");
        assert_eq!(incremental.mode, ArchPatchMode::Incremental);
    }

    /// 复刻 `engine.rs` 的种子注入：先全局找精确 pin，再找 `locked` glob。
    fn replay(plan: &ArchPatchPlan, file: &str) -> Option<String> {
        let domains = plan.domains.iter().map(domain_of).collect::<Vec<_>>();
        domains
            .iter()
            .find(|domain| domain.pins(file))
            .or_else(|| {
                domains
                    .iter()
                    .find(|domain| domain.locked && domain.matches(file))
            })
            .map(|domain| domain.id.clone())
    }

    #[test]
    fn every_assignment_round_trips_through_the_backend_matcher() {
        let mut assignments = files("src/order", "f", 26, "order");
        assignments.push(assignment("src/order/legacy.rs", "inventory"));
        assignments.extend(files("src/order/service", "handler_", 3, "handled"));
        assignments.extend(files("src/inventory", "f", 7, "inventory"));
        assignments.extend(files("controllers", "order_", 3, "order"));
        assignments.extend(files("controllers", "user_", 2, "user"));
        assignments.extend(files("core", "util_", 4, "shared_kernel"));
        assignments.push(assignment("core/dto/order.ts", "shared_contract"));
        assignments.push(assignment("README.md", "unassigned"));
        // 冲突分配：同一文件两条不同目标，仲裁后仍必须能原样回放。
        assignments.push(assignment("src/order/f0.rs", "order"));

        for plan in [
            compress_full_assignments(&assignments),
            human_patch(&assignments),
        ] {
            for entry in normalize_assignments(&assignments) {
                assert_eq!(
                    replay(&plan, &entry.file).as_deref(),
                    Some(entry.target.as_str()),
                    "{} 没能回到目标域 {}",
                    entry.file,
                    entry.target
                );
            }
        }

        // 混合目录不会被过宽的 `src/**` 吃掉：`src` 下多域并存时必须下探到子目录。
        let compressed = compress_full_assignments(&assignments);
        let order = compressed.domain("order").expect("order 域补丁");
        assert!(slice(&order.include_globs).contains(&"src/order/**".to_string()));
        assert!(!slice(&order.include_globs).contains(&"src/**".to_string()));
        // `controllers/` 只有 3/5 = 60%，必须保持精确 pin 而不是 glob。
        assert!(
            slice(&order.include_globs)
                .iter()
                .all(|glob| !glob.starts_with("controllers/")),
            "混合目录不该被折叠"
        );
    }

    #[test]
    fn output_is_byte_identical_under_shuffled_input() {
        let mut assignments = files("src/order", "f", 12, "order");
        assignments.extend(files("src/inventory", "f", 8, "inventory"));
        assignments.extend(files("core", "shared_", 3, "shared_kernel"));
        assignments.extend(files("controllers", "mixed_", 5, "order"));
        assignments.extend(files("controllers", "other_", 2, "inventory"));
        let mut shuffled = assignments.clone();
        shuffled.reverse();
        shuffled.rotate_left(3);

        for (left, right) in [
            (
                compress_full_assignments(&assignments),
                compress_full_assignments(&shuffled),
            ),
            (human_patch(&assignments), human_patch(&shuffled)),
        ] {
            assert_eq!(
                serde_json::to_string(&left).expect("json"),
                serde_json::to_string(&right).expect("json")
            );
        }
    }

    #[test]
    fn patch_json_matches_the_frontend_field_contract() {
        let mut assignments = files("core", "util_", 4, "shared_kernel");
        assignments.push(assignment("src/order/a.rs", "order"));
        let plan = compress_full_assignments(&assignments);
        let value = serde_json::to_value(&plan).expect("json");
        let domains = value["domains"].as_array().expect("domains 数组");
        assert_eq!(domains.len(), 2, "域按 ID 稳定排序且去重");

        let order = domains[0].as_object().expect("域对象");
        assert_eq!(order["id"], serde_json::json!("order"));
        for key in ["locked", "include_globs", "exclude_globs", "pinned_files"] {
            assert!(order.contains_key(key), "缺少字段 {key}");
        }
        for absent in ["label", "kind", "exported_api_globs"] {
            assert!(
                !order.contains_key(absent),
                "{absent} 应被 skip_serializing_if 省略"
            );
        }

        let kernel = domains[1].as_object().expect("域对象");
        assert_eq!(kernel["kind"], serde_json::json!("open"));
        assert_eq!(kernel["label"], serde_json::json!("SharedKernel"));
        assert_eq!(kernel["locked"], serde_json::json!(true));
        assert_eq!(kernel["include_globs"], serde_json::json!(["core/**"]));
    }
}
