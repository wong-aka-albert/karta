/**
 * 形态 1/3（四角色域边界、物理-逻辑对齐）与审计队列共用的纯函数口径。
 *
 * 本文件包含:
 * - [`DOMAIN_ROLE_LABELS`]/[`PROVENANCE_BADGES`]/[`SIGNAL_LABELS`] —卡片角标与信号名;
 * - [`confidencePercent`]/[`confidenceTone`]/[`roleDistribution`] —置信度与角色分布条;
 * - [`signalBars`] —五信号逐项贡献（结构 / 锚点 / 词法 / 共变 / P0 规则），缺项补 0;
 * - [`auditPriority`]/[`sortAuditQueue`]/[`auditReasonLabels`] —审计队列排序与理由文案;
 * - [`inspectorFromDomainFile`]/[`inspectorFromDomain`]/[`inspectorFromAlignmentRibbon`] —检视器映射;
 * - [`assignmentTargets`]/[`isDockId`]/[`stageAssignment`] —人工改派决策的纯数据构造。
 *
 * 口径：这里只做格式化与排序，**不重新判定归属**。置信度、来源层级、泄露标记全部来自
 * core 投影；人工动作只生成 [`DomainAssignment`]，真正改配置由 `archSpec.ts` 或 Bridge 完成。
 */

import type {
  AbsentRule,
  AlignmentRibbon,
  DomainAlignmentNode,
  DomainAuditItem,
  DomainBoundaryRole,
  DomainDockGroup,
  DomainDockId,
  DomainFile,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainGovernanceMetrics,
  DomainGovernanceView as DomainGovernanceProjection,
  DomainProvenanceTier,
  DomainSignalKind,
} from "../api/types";
import type { DomainAssignment } from "../api/archSpec";
import type { InspectorDetailItem, InspectorDetailSection, InspectorNode, InspectorValue } from "./ui";
import { formatExactCount } from "./ui";
import type { ViewRecipe } from "../state/recipe";

/** `unassigned` 是「没有归属」的稳定 id，不是业务域。 */
export const UNASSIGNED_ID = "unassigned";

export const DOMAIN_ROLE_LABELS: Record<DomainBoundaryRole, string> = {
  entrypoint: "Entrypoint",
  exported_api: "ExportedApi",
  internal: "Internal",
  data_access: "DataAccess",
};

/** 角色顺序：与分区列一致，UI 的角色分布条也按这个顺序画。 */
export const DOMAIN_ROLE_ORDER: readonly DomainBoundaryRole[] = [
  "entrypoint",
  "exported_api",
  "internal",
  "data_access",
];

/**
 * 来源微徽章。
 *
 * 文案用短词（`explicit` / `anchor` …），完整解释放 `title`：卡片只有 78px 高，
 * 长句会把置信度条挤掉；但鼠标悬停必须能读全，不牺牲可解释性。
 */
export const PROVENANCE_BADGES: Record<DomainProvenanceTier, { short: string; label: string }> = {
  explicit_rule: { short: "explicit", label: "P0 显式规则（glob / pinned_files）" },
  anchor_direct: { short: "anchor", label: "业务锚点直接命中（表 / 路由 / 主题）" },
  multi_signal_consensus: { short: "multi", label: "结构 / 词法 / 共变多信号共识" },
  single_signal_propagated: { short: "cochange", label: "单信号 + 图传播（含 Git 共变）" },
  unsupervised_cluster: { short: "leiden", label: "仅 Leiden 无监督聚类，无业务信号" },
};

export const SIGNAL_LABELS: Record<DomainSignalKind, string> = {
  struct: "结构",
  anchor: "锚点",
  lexical: "词法",
  cochange: "共变",
  p0: "P0 规则",
};

/** 五信号固定顺序：与规格里的“结构 / 锚点 / 词法 / 共变 / P0 规则”一致。 */
export const SIGNAL_ORDER: readonly DomainSignalKind[] = ["struct", "anchor", "lexical", "cochange", "p0"];

const DOCK_IDS: readonly string[] = ["shared_kernel", "shared_contract", "infra", UNASSIGNED_ID];

export function isDockId(id: string): id is DomainDockId {
  return DOCK_IDS.includes(id);
}

export const DOCK_LABELS: Record<DomainDockId, string> = {
  shared_kernel: "SharedKernel",
  shared_contract: "SharedContract",
  infra: "Infra",
  unassigned: "Unassigned",
};

/** 开放底座 / 闭合域：一句话说清依赖允许原则。 */
export const DOMAIN_KIND_HINTS: Record<"open" | "closed", string> = {
  open: "开放底座：可被其它业务域直接依赖的共享实现（SharedKernel / SharedContract / Infra），不设门面限制",
  closed: "闭合域：其它业务域只允许依赖它的 ExportedApi 门面；绕过门面直连 Internal 实现即封装泄露",
};

export function domainKindHint(kind: "open" | "closed"): string {
  return DOMAIN_KIND_HINTS[kind];
}

/** 泄露徽章白话：卡片的「泄露 N」与文件卡片红框共用。 */
export const DOMAIN_LEAK_HINT = "外部域直接引用了该域的 Internal 实现文件，绕过了 ExportedApi 门面";

/** DOCK 徽章白话：允许被业务域直接依赖的高扇入公共底座。 */
export const DOMAIN_DOCK_HINT = "高扇入公共底座（SharedKernel / SharedContract / Infra），允许被业务域直接依赖";

/** 置信度条白话 + 阈值：与 `confidenceTone` 的高/中/低分档同口径。 */
export function confidenceHint(value: number): string {
  const percent = confidencePercent(value);
  return `归属置信度 ${percent}：综合结构 / 锚点 / 词法 / 共变 / P0 规则五路信号；≥85% 高置信，≥70% 中置信，<70% 低置信建议人工复核`;
}

/** 归属熵白话 + 阈值：越高越不专属于单一业务域。 */
export function entropyHint(value: number): string {
  const percent = entropyPercent(value);
  return `归属熵 ${percent}：0% 表示只属于一个域，越高表示在多个域之间越摇摆；≥70% 且与第二名分差 <0.15 会记为归属纠缠`;
}

/** 胖 N 白话：次角色数量与含义。 */
export function secondaryRoleHint(roles: readonly string[]): string {
  if (roles.length === 0) return "只承担一个边界主角色";
  return `胖 ${roles.length}：除主角色外还兼任 ${roles.length} 种角色（${roles.join(" / ")}），承担多重边界职责通常意味着需要拆分`;
}

/** 业务域边界回调元数据：由视图补齐环与标签，App 只据此查 evidence 树与展示。 */
export interface DomainEdgeContext {
  cycleIndex: number | null;
  cycleLabels: string[];
  srcLabel: string;
  dstLabel: string;
}

/** 置信度百分比（四舍五入到整百分比；`0.695` 显示 70%，不显示 69%）。 */
export function confidencePercent(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return `${Math.round(Math.max(0, Math.min(1, value)) * 100)}%`;
}

/** 置信度色阶：≥0.85 高、≥0.70 中、其余低（与审计队列的 0.70 门槛同口径）。 */
export function confidenceTone(value: number): "high" | "medium" | "low" {
  if (!Number.isFinite(value)) return "low";
  if (value >= 0.85) return "high";
  if (value >= 0.7) return "medium";
  return "low";
}

/** 领域归属熵 → 0..1 的展示值（后端已归一化，这里只钳制）。 */
export function entropyPercent(value: number): string {
  return `${Math.round(Math.max(0, Math.min(1, value)) * 100)}%`;
}

/** 角色分布：按固定顺序给出段与百分比，和为 ~100%。 */
export function roleDistribution(
  files: readonly Pick<DomainFile, "boundary_role">[],
): Array<{ role: DomainBoundaryRole; count: number; ratio: number }> {
  const total = files.length;
  return DOMAIN_ROLE_ORDER.map((role) => {
    const count = files.filter((file) => file.boundary_role === role).length;
    return { role, count, ratio: total === 0 ? 0 : count / total };
  });
}

export interface SignalBar {
  kind: DomainSignalKind;
  label: string;
  /** 0..=1，缺项补 0。 */
  value: number;
  /** 该信号的 Top-3 证据（表/路由/短哈希）。 */
  evidence: string[];
  /** 是否为本文件贡献最大的一项。 */
  dominant: boolean;
}

/**
 * 五信号逐项贡献条。
 *
 * 后端可能只给部分信号（例如没有 Git 快照时没有 `cochange`）：缺项补 0 而不是隐藏，
 * 这样“为什么这个文件只有 0.62”能一眼看出是缺了哪一路证据。
 */
export function signalBars(file: Pick<DomainFile, "signals">): SignalBar[] {
  const byKind = new Map(file.signals.map((signal) => [signal.kind, signal]));
  const values = SIGNAL_ORDER.map((kind) => Math.max(0, Math.min(1, byKind.get(kind)?.contribution ?? 0)));
  const top = Math.max(0, ...values);
  return SIGNAL_ORDER.map((kind, index) => ({
    kind,
    label: SIGNAL_LABELS[kind],
    value: values[index]!,
    evidence: [...(byKind.get(kind)?.evidence ?? [])],
    dominant: top > 0 && values[index] === top,
  }));
}

/** 审计队列优先级：conflict > 泄露 > 低置信 > 未归属。 */
export function auditPriority(item: Pick<DomainAuditItem, "conflict" | "encapsulation_leak" | "confidence" | "domain_id">): number {
  if (item.conflict) return 0;
  if (item.encapsulation_leak) return 1;
  if (item.domain_id === UNASSIGNED_ID) return 3;
  if (!Number.isFinite(item.confidence) || item.confidence < 0.7) return 2;
  return 4;
}

export const AUDIT_PRIORITY_LABELS: Record<number, string> = {
  0: "归属冲突",
  1: "封装泄露",
  2: "低置信",
  3: "未归属",
  4: "其它",
};

/** 排序确定：优先级 → 置信度升序 → 路径。 */
export function sortAuditQueue<T extends Pick<DomainAuditItem, "conflict" | "encapsulation_leak" | "confidence" | "domain_id" | "file">>(
  items: readonly T[],
): T[] {
  return [...items].sort((left, right) => (
    auditPriority(left) - auditPriority(right)
    || (Number.isFinite(left.confidence) ? left.confidence : 1)
      - (Number.isFinite(right.confidence) ? right.confidence : 1)
    || left.file.localeCompare(right.file)
  ));
}

/** 理由角标：后端 `reasons` 为主，缺失时按本地可复算的事实补。 */
export function auditReasonLabels(item: DomainAuditItem): string[] {
  if (item.reasons && item.reasons.length > 0) return [...item.reasons];
  const labels: string[] = [];
  if (item.conflict) labels.push(`归属冲突${item.secondary_domain ? `（${item.secondary_domain}）` : ""}`);
  if (item.encapsulation_leak) labels.push("封装泄露");
  if (item.mixed_direct_db_access) labels.push("直连数据库");
  if (item.confidence < 0.7) labels.push(`低置信 ${confidencePercent(item.confidence)}`);
  if (item.domain_id === UNASSIGNED_ID) labels.push("未归属");
  return labels;
}

/** 文件卡片标题右侧的次标签：胖控制器（多角色）与泄露。 */
export function secondaryLabels(file: Pick<DomainFile, "secondary_roles" | "encapsulation_leak">): string[] {
  const labels: string[] = [];
  if (file.secondary_roles.length > 0) labels.push(`次角色 ${file.secondary_roles.join("/")}`);
  if (file.encapsulation_leak) labels.push("EncapsulationLeak");
  return labels;
}

function signalDetail(file: DomainFile): InspectorDetailSection {
  return {
    title: "五信号贡献",
    hint: "结构 / 锚点 / 词法 / 共变 / P0 规则，逐项归一化后加权",
    items: signalBars(file).map((bar) => ({
      label: `${bar.label} ${(bar.value * 100).toFixed(0)}%`,
      ...(bar.evidence.length > 0 ? { note: bar.evidence.slice(0, 3).join(" · ") } : {}),
    })),
  };
}

function leakDetail(file: DomainFile): InspectorDetailSection | null {
  if (file.leak_evidence.length === 0) return null;
  return {
    title: "封装泄露证据",
    hint: "跨域直接引用内部实现（非 ExportedApi 门面）",
    items: file.leak_evidence.slice(0, 12).map((evidence) => ({
      label: `${evidence.file}:${evidence.line}`,
      ...(evidence.label ?? evidence.target ? { note: evidence.label ?? evidence.target } : {}),
    })),
  };
}

/** 文件卡片 → 检视器节点（含五信号与泄露证据明细）。 */
export function inspectorFromDomainFile(file: DomainFile): InspectorNode {
  const details: InspectorDetailSection[] = [signalDetail(file)];
  const leak = leakDetail(file);
  if (leak) details.push(leak);
  if (file.secondary_roles.length > 0) {
    details.push({
      title: "次角色",
      hint: "同一文件同时承担多个边界角色（胖控制器信号）",
      items: file.secondary_roles.map((role) => ({ label: role })),
    });
  }
  return {
    id: `file:${file.file}`,
    label: file.file,
    kind: "file",
    file: file.file,
    line: 1,
    end_line: Math.max(1, file.loc),
    in_degree: file.revision_count,
    out_degree: file.loc,
    details,
  };
}

/** 域卡片 → 检视器节点。 */
export function inspectorFromDomain(domain: DomainGovernanceDomain): InspectorNode {
  const distribution = roleDistribution(domain.files);
  const leaks = domain.files.filter((file) => file.encapsulation_leak).length;
  const conflicts = domain.files.filter((file) => file.conflict).length;
  const low = domain.files.filter((file) => file.confidence < 0.7).length;
  const dockFiles = domain.files.filter((file) => file.domain_id !== domain.id).length;
  return {
    id: `domain:${domain.id}`,
    label: domain.label,
    kind: "domain",
    file: null,
    line: 0,
    end_line: domain.loc,
    in_degree: domain.file_count,
    out_degree: domain.loc,
    details: [
      {
        title: "四角色分布",
        hint: "同一业务域内的边界角色占比",
        items: distribution.map((segment) => ({
          label: `${DOMAIN_ROLE_LABELS[segment.role]} ${segment.count}`,
          note: `${(segment.ratio * 100).toFixed(0)}%`,
        })),
      },
      {
        title: "边界与归属",
        hint: domainKindHint(domain.kind),
        items: [
          { label: "文件数", note: `${formatExactCount(domain.file_count)} 个文件` },
          { label: "代码行", note: `${formatExactCount(domain.loc)} 行代码` },
          { label: "域类型", note: domain.kind === "open" ? "开放底座" : "闭合域" },
          { label: "封装泄露", note: `${leaks} 个文件` },
          { label: "归属冲突 / 低置信", note: `${conflicts} / ${low} 个文件` },
          ...(domain.smells.length > 0 ? [{ label: "结构告警", note: domain.smells.join(" / ") }] : []),
          ...(dockFiles > 0 ? [{ label: "共享 Dock 文件", note: `${dockFiles} 个文件` }] : []),
        ],
      },
    ],
  };
}

export type AlignmentInspectorSide = "left" | "right";

/** 对齐画布选中节点的上下文：用同一次对齐投影还原完整路径、对接对象与样本文件。 */
export interface AlignmentNodeInspectorContext {
  side: AlignmentInspectorSide;
  leftNodes: readonly DomainAlignmentNode[];
  rightNodes: readonly DomainAlignmentNode[];
  ribbons: readonly AlignmentRibbon[];
}

/** 对齐流带 → 检视器节点（错放文件样本逐行可点开源码）。 */
function alignmentRibbonNote(
  ribbon: Pick<AlignmentRibbon, "is_misplaced" | "misplaced_file_count" | "facade_file_count" | "shared_hotspot_file_count" | "file_count">,
  index: number,
): string {
  const misplaced = ribbon.misplaced_file_count ?? (ribbon.is_misplaced ? ribbon.file_count : 0);
  const shared = ribbon.shared_hotspot_file_count ?? 0;
  const facade = ribbon.facade_file_count ?? 0;
  if (index < misplaced) return `错放样本 · ${misplaced}/${ribbon.file_count}`;
  if (index < misplaced + shared) return `共享热点样本 · ${shared}/${ribbon.file_count}`;
  if (index < misplaced + shared + facade) return `同包门面样本 · ${facade}/${ribbon.file_count}`;
  if (misplaced === 0 && shared === 0 && facade === 0) return "流带样本";
  return shared === 0 && facade === 0 ? `正常样本 · ${misplaced}/${ribbon.file_count}` : "正常样本";
}

export function inspectorFromAlignmentRibbon(
  ribbon: AlignmentRibbon,
  left: DomainAlignmentNode | undefined,
  right: DomainAlignmentNode | undefined,
): InspectorNode {
  const shared = ribbon.shared_hotspot_file_count ?? 0;
  const facade = ribbon.facade_file_count ?? 0;
  return {
    id: `ribbon:${ribbon.left_id}->${ribbon.right_id}`,
    label: `${left?.label ?? ribbon.left_id} → ${right?.label ?? ribbon.right_id}`,
    kind: "ribbon",
    file: null,
    line: 0,
    end_line: 0,
    file_count: ribbon.file_count,
    loc: ribbon.loc,
    details: [{
      title: ribbon.is_misplaced ? "错放文件" : shared > 0 ? "共享内核热点" : facade > 0 ? "同包纯门面" : "样本文件",
      ...(shared > 0 ? { hint: "共享热点中性展示，不计入错放率" } : {}),
      items: ribbon.sample_files.slice(0, 20).map((file, index) => ({
        label: file,
        // 后端顺序固定：错放、共享热点、同包门面在前，再由正常文件补齐；按位置逐条标注。
        note: alignmentRibbonNote(ribbon, index),
        file,
        line: 1,
      })),
    }],
  };
}

/** 共享底座分组 → 检视器节点（铺开文件名，便于逐条点开）。 */
export function inspectorFromDock(group: DomainDockGroup): InspectorNode {
  return {
    id: `dock:${group.id}`,
    label: group.label,
    kind: "group",
    file: null,
    line: 0,
    end_line: group.files.reduce((sum, file) => sum + file.loc, 0),
    in_degree: group.files.length,
    out_degree: group.files.reduce((sum, file) => sum + file.revision_count, 0),
    details: [{
      title: "底座文件",
      hint: "高扇入公共实现：允许被任何业务域依赖",
      items: [...group.files]
        .sort((left, right) => right.loc - left.loc || left.file.localeCompare(right.file))
        .slice(0, 40)
        .map((file) => ({ label: file.file, note: `${file.loc} LOC · ${DOMAIN_ROLE_LABELS[file.boundary_role]}` })),
    }],
  };
}

function alignmentLogicalKind(kind: DomainAlignmentNode["kind"]): boolean {
  return kind === "domain"
    || kind === "shared_kernel"
    || kind === "shared_contract"
    || kind === "infra"
    || kind === "unassigned";
}

/** 物理侧节点的真实路径 / 分组标识（从 core 投影节点 ID 还原）。 */
function alignmentPhysicalPath(node: Pick<DomainAlignmentNode, "id" | "kind" | "label">): string | null {
  const prefixes: Partial<Record<DomainAlignmentNode["kind"], string>> = {
    file: "file:",
    directory: "dir:",
    package: "package:",
    top_dir: "top_dir:",
  };
  const prefix = prefixes[node.kind];
  if (!prefix) return null;
  return node.id.startsWith(prefix) ? node.id.slice(prefix.length) : node.label;
}

function alignmentNodeKind(kind: DomainAlignmentNode["kind"]): string {
  switch (kind) {
    case "file":
    case "directory":
    case "domain":
    case "package":
    case "top_dir":
    case "shared_kernel":
    case "shared_contract":
    case "infra":
    case "unassigned":
      return kind;
    default:
      return "group";
  }
}

function alignmentOppositeId(ribbon: AlignmentRibbon, side: AlignmentInspectorSide): string {
  return side === "left" ? ribbon.right_id : ribbon.left_id;
}

function alignmentOppositeLabel(
  ribbon: AlignmentRibbon,
  nodes: readonly DomainAlignmentNode[],
  side: AlignmentInspectorSide,
): string {
  const id = alignmentOppositeId(ribbon, side);
  return nodes.find((node) => node.id === id)?.label ?? id;
}

function alignmentRibbonPriority(left: AlignmentRibbon, right: AlignmentRibbon): number {
  return Number(right.is_misplaced) - Number(left.is_misplaced)
    || right.file_count - left.file_count
    || right.loc - left.loc
    || left.left_id.localeCompare(right.left_id)
    || left.right_id.localeCompare(right.right_id);
}

/**
 * 对齐图里的单侧节点（物理目录 / 文件 / 逻辑域 / 底座）→ 检视器节点。
 *
 * - 文件节点：带真实 `file` 路径，检视器直接加载只读源码；
 * - 物理目录 / 逻辑域节点：用同一份对齐投影还原对接关系、错放判定与样本文件，
 *   样本行带 `file`，点击即可看源码；不再伪造入度/出度或符号级引用。
 */
export function inspectorFromAlignmentNode(
  node: DomainAlignmentNode,
  context?: AlignmentNodeInspectorContext,
): InspectorNode {
  const physicalPath = alignmentPhysicalPath(node);
  const filePath = node.kind === "file" ? (physicalPath ?? node.label) : null;
  const details: InspectorDetailSection[] = [];

  if (!filePath) {
    const infoItems: InspectorDetailItem[] = [];
    // 节点标题本身已是完整路径时（如全局顶层目录 `web`）不重复一遍「对象信息」。
    if (physicalPath && physicalPath !== node.label) {
      infoItems.push({
        label: node.kind === "package" ? "Package 路径" : node.kind === "top_dir" ? "顶层目录" : "物理目录",
        note: physicalPath,
      });
    }
    if (alignmentLogicalKind(node.kind)) {
      infoItems.push({
        label: "逻辑标识",
        note: node.id.replace(/^(domain|dock):/, ""),
      });
    }
    if (infoItems.length > 0) details.push({ title: "对象信息", items: infoItems });
  }

  if (context) {
    const oppositeNodes = context.side === "left" ? context.rightNodes : context.leftNodes;
    const related = context.ribbons
      .filter((ribbon) => (context.side === "left" ? ribbon.left_id === node.id : ribbon.right_id === node.id))
      .sort(alignmentRibbonPriority);

    if (related.length > 0) {
      details.push({
        title: node.kind === "file" ? "归属与错放" : context.side === "left" ? "对接的逻辑域" : "来源物理目录",
        items: related.map((ribbon) => {
          const opposite = alignmentOppositeLabel(ribbon, oppositeNodes, context.side);
          const misplaced = ribbon.misplaced_file_count ?? (ribbon.is_misplaced ? ribbon.file_count : 0);
          const shared = ribbon.shared_hotspot_file_count ?? 0;
          const facade = ribbon.facade_file_count ?? 0;
          const categories = [
            ...(misplaced > 0 ? [`错放 ${misplaced}/${ribbon.file_count}`] : []),
            ...(shared > 0 ? [`共享热点 ${shared}/${ribbon.file_count}`] : []),
            ...(facade > 0 ? [`同包门面 ${facade}/${ribbon.file_count}`] : []),
          ];
          const note = node.kind === "file"
            ? `${categories.length > 0 ? categories.join(" · ") : "一致"} · ${ribbon.loc} LOC`
            : `${ribbon.file_count} 文件 · ${ribbon.loc} LOC · ${categories.length > 0 ? categories.join(" · ") : "一致"}`;
          return { label: opposite, note };
        }),
      });

      // 样本文件按错放优先、流带规模从大到小汇总去重；每行带真实路径可直接打开源码。
      const samples = new Map<string, string>();
      for (const ribbon of related) {
        const opposite = alignmentOppositeLabel(ribbon, oppositeNodes, context.side);
        const misplaced = Math.min(
          ribbon.misplaced_file_count ?? (ribbon.is_misplaced ? ribbon.file_count : 0),
          ribbon.file_count,
        );
        const shared = Math.min(ribbon.shared_hotspot_file_count ?? 0, ribbon.file_count);
        const facade = Math.min(ribbon.facade_file_count ?? 0, ribbon.file_count);
        ribbon.sample_files.forEach((file, index) => {
          if (!file || file === filePath || samples.has(file)) return;
          const note = index < misplaced
            ? `错放 · ${opposite}`
            : index < misplaced + shared
              ? `共享热点 · ${opposite}`
              : index < misplaced + shared + facade
                ? `同包门面 · ${opposite}`
                : `正常 · ${opposite}`;
          samples.set(file, note);
        });
      }
      if (samples.size > 0) {
        details.push({
          title: "样本文件",
          items: [...samples.entries()].slice(0, 40).map(([file, note]) => ({
            label: file,
            note,
            file,
            line: 1,
          })),
        });
      }
    }
  }

  return {
    id: `alignment:${node.id}`,
    label: node.label,
    kind: alignmentNodeKind(node.kind),
    file: filePath,
    line: filePath ? 1 : 0,
    end_line: filePath ? 1 : 0,
    file_count: node.file_count,
    loc: node.loc,
    ...(details.length > 0 ? { details } : {}),
  };
}

/** 人工动作的目标域下拉：业务域 + 四个底座。 */
export function assignmentTargets(
  domains: readonly Pick<DomainGovernanceDomain, "id" | "label">[],
): Array<{ id: string; label: string }> {
  return [
    ...domains.map((domain) => ({ id: domain.id, label: domain.label })),
    { id: "shared_kernel", label: DOCK_LABELS.shared_kernel },
    { id: "shared_contract", label: DOCK_LABELS.shared_contract },
    { id: "infra", label: DOCK_LABELS.infra },
  ];
}

/**
 * 暂存/覆盖一条人工决策。
 *
 * 同一文件重复改派时只保留最后一次：否则补丁会出现“先加到 A 又加到 B”，
 * 让用户看到的 diff 与实际意图不一致。`locked` 默认 true（人工决定即 P0）。
 */
export function stageAssignment(
  assignments: readonly DomainAssignment[],
  file: string,
  target: string,
  locked = true,
): DomainAssignment[] {
  const rest = assignments.filter((assignment) => assignment.file !== file);
  return [...rest, { file, target, locked }];
}

/** 「确认当前归属」= 锁定到文件当前所属域（未归属时不可确认）。 */
export function confirmAssignment(
  assignments: readonly DomainAssignment[],
  file: Pick<DomainFile, "file" | "domain_id">,
): DomainAssignment[] {
  if (file.domain_id === UNASSIGNED_ID) return [...assignments];
  return stageAssignment(assignments, file.file, file.domain_id, true);
}

/** 待应用的决策数（0 表示“应用”按钮应禁用）。 */
export function pendingCount(assignments: readonly DomainAssignment[]): number {
  return assignments.length;
}

/**
 * 一组文件的公共目录前缀（用于把「域内类型模型」收敛到该域的真实目录）。
 *
 * 只按路径段求交集，返回不带尾部 `/` 的目录；完全没有公共目录时返回 null，
 * 而不是退化成某一个文件的目录（那会让下钻看起来“已经筛过了”，其实没有）。
 */
export function commonModulePrefix(files: readonly string[]): string | null {
  if (files.length === 0) return null;
  const segments = files
    .map((file) => file.split("\\").join("/").split("/"))
    .map((parts) => parts.slice(0, -1));
  if (segments.some((parts) => parts.length === 0)) return null;
  const [first, ...rest] = segments;
  let shared = first!;
  for (const parts of rest) {
    let index = 0;
    while (index < shared.length && index < parts.length && shared[index] === parts[index]) index += 1;
    shared = shared.slice(0, index);
    if (shared.length === 0) return null;
  }
  return shared.join("/");
}

/**
 * 画布 / 大纲可展示的业务域：过滤「无直接文件且存在子域」的纯分组容器（如 core / parsers）。
 *
 * 后端 `governance.domains` 仍保留这些容器，供 `parent` 父链查找与 Alluvial 全局折叠根域使用；
 * 展示层不把它们渲染成空壳卡片或空壳大纲项。
 */
export function displayableDomains(domains: readonly DomainGovernanceDomain[]): DomainGovernanceDomain[] {
  const parentIds = new Set<string>();
  for (const domain of domains) {
    if (domain.parent) parentIds.add(domain.parent);
  }
  return domains.filter((domain) => !(domain.file_count === 0 && parentIds.has(domain.id)));
}

/** 视图配方里 `focus` 存的是业务域 id；导航时用它记录“当前聚焦域”。 */
export function focusedDomain(recipe: Pick<ViewRecipe, "focus">, domains: readonly DomainGovernanceDomain[]): DomainGovernanceDomain | null {
  if (!recipe.focus) return null;
  const id = recipe.focus.startsWith("domain:") ? recipe.focus.slice("domain:".length) : recipe.focus;
  return domains.find((domain) => domain.id === id) ?? null;
}

/** 缺失规则（`AbsentRule`）按端点是否可展示拆出的两类。 */
export interface AbsentRuleSplit {
  /** 两端都在可展示业务域内：画布画灰虚线边，并与单域卡片 `○ N` 同口径计数。 */
  visible: AbsentRule[];
  /** 任一端落在被隐藏的纯分组容器（或不在可展示域集合）里：不画悬空线，只在顶栏浮层单列。 */
  container: AbsentRule[];
}

/**
 * 缺失规则分流（§3.4.1）。
 *
 * 只按端点是否在 `displayableDomains()` 里判定，不猜模块归属、不把容器级规则画成悬空边。
 */
export function splitAbsentRules(
  rules: readonly AbsentRule[] | null | undefined,
  domains: readonly Pick<DomainGovernanceDomain, "id">[],
): AbsentRuleSplit {
  const visibleIds = new Set(domains.map((domain) => domain.id));
  const visible: AbsentRule[] = [];
  const container: AbsentRule[] = [];
  for (const rule of rules ?? []) {
    if (visibleIds.has(rule.from) && visibleIds.has(rule.to)) visible.push(rule);
    else container.push(rule);
  }
  return { visible, container };
}

/** 缺失规则原文的方向行：`from → to`（模块/域 ID，不翻译成别名）。 */
export function absentRuleLine(rule: Pick<AbsentRule, "from" | "to">): string {
  return `${rule.from} → ${rule.to}`;
}

/** 缺失规则声明的 relations 原文；规则未限定关系时明确写「未声明」。 */
export function absentRuleRelations(rule: Pick<AbsentRule, "relations">): string {
  return rule.relations.length > 0 ? rule.relations.join(" / ") : "未声明";
}

/** 顶栏浮层里容器级缺失规则的一行汇总；没有容器级规则时为 null。 */
export function containerAbsentSummary(rules: readonly AbsentRule[]): string | null {
  if (rules.length === 0) return null;
  return `容器级缺失规则（${rules.length} 条）：${rules.map(absentRuleLine).join("、")}`;
}

/**
 * 单域卡片 `○ N`：与该域关联的可见缺失边条数。
 *
 * 单条 `A → B` 关联两端，因此各卡片之和不必等于全局可见缺失边数。
 */
export function domainAbsentCount(domainId: string, visibleAbsent: readonly AbsentRule[]): number {
  return visibleAbsent.filter((rule) => rule.from === domainId || rule.to === domainId).length;
}

/** 缺失规则 → 右侧检视器值：只展示规则原文与清理提示，不伪造文件/行证据。 */
export function inspectorFromAbsentRule(rule: AbsentRule): InspectorValue {
  return { type: "rule", title: `缺失规则 · ${absentRuleLine(rule)}`, rule };
}

/** 缺失规则在检视器里的清理提示（规则原文之外唯一需要用户动作的一句话）。 */
export const ABSENT_RULE_HINT =
  "规则允许但代码里还没有这条依赖：若属规划中的依赖可保留；若规则已过时，可从 karta.arch.toml 的 allowed_dependencies 移除该条。";

/** `view.reflexion.truncated` 的独立文案：与领域投影自身截断严格分开。 */
export const REFLEXION_TRUNCATED_NOTICE =
  "架构规则详情列表已按预算截断（画布域间边规则状态仍基于全量求值）";

/** 全景下 `view.truncated`（领域投影 / 审计队列截断）的既有提示。 */
export const PROJECTION_TRUNCATED_OVERVIEW_NOTICE = "投影已按预算截断（含域内文件边与审计队列）";

/** 聚焦域下 `view.truncated` 的既有提示（附真实保留的域内文件边数）。 */
export function projectionTruncatedFocusedNotice(fileEdgeCount: number): string {
  return `投影已超过 max_edges 预算并截断：域内文件连线仅保留 ${fileEdgeCount} 条`;
}

export interface DomainGovernanceBanner {
  /** 来自 `view.truncated`：领域投影 / 审计队列截断提示；未截断为 null。 */
  projection: string | null;
  /** 来自 `view.reflexion?.truncated`：规则详情列表预算截断提示；未截断为 null。 */
  reflexion: string | null;
  warnings: string[];
}

/**
 * 顶部横幅的纯模型：两种截断各自独立渲染，绝不共用同一条文案（§3.4.4）。
 *
 * 触发条件严格为 `warnings 非空 || view.truncated || view.reflexion?.truncated`；
 * 全为空时返回 null，横幅槽不占高度。
 */
export function domainGovernanceBanner(
  view: Pick<DomainGovernanceProjection, "warnings" | "truncated" | "reflexion" | "file_edges">,
  focused: boolean,
): DomainGovernanceBanner | null {
  const reflexionTruncated = view.reflexion?.truncated === true;
  if (view.warnings.length === 0 && !view.truncated && !reflexionTruncated) return null;
  return {
    projection: view.truncated
      ? focused
        ? projectionTruncatedFocusedNotice(view.file_edges?.length ?? 0)
        : PROJECTION_TRUNCATED_OVERVIEW_NOTICE
      : null,
    reflexion: reflexionTruncated ? REFLEXION_TRUNCATED_NOTICE : null,
    warnings: view.warnings.slice(0, 3),
  };
}

export interface DomainRuleOverlayInput {
  view: Pick<DomainGovernanceProjection, "edges" | "reflexion">;
  /** 当前可展示的业务域（已剔除纯分组容器）。 */
  displayable: readonly Pick<DomainGovernanceDomain, "id">[];
  /** 是否处于聚焦域二级视图（缺失规则只在全景画布/浮层展示）。 */
  focused: boolean;
  /** 四态叠加开关：关闭时不画缺失虚线边，也不在浮层列容器级规则。 */
  showRules: boolean;
  /** 只看违规开关：只作用于全景；聚焦域详情不因它过滤边或缺失规则。 */
  violationsOnly: boolean;
}

export interface DomainRuleOverlay {
  /** 画布实际消费的域间边：全景 + 只看违规时仅保留 `state === "divergent"`，聚焦域不受影响。 */
  edges: readonly DomainGovernanceEdge[];
  /** 可在全景画布绘制的可见缺失规则（两端都在可展示域内）；只看违规/聚焦/关闭叠加时为空。 */
  visibleAbsent: readonly AbsentRule[];
  /** 顶栏浮层单列的容器级缺失规则；聚焦/只看违规/关闭叠加时为空。 */
  containerAbsent: readonly AbsentRule[];
  /** 容器级规则的一行汇总；没有时为 null。 */
  containerSummary: string | null;
}

/**
 * 业务域边与缺失规则的统一视图模型（§3.4）。
 *
 * - 缺失规则拆分/展示只在全景（`!focused && showRules`）：聚焦域既不输出可见缺失边，
 *   也不输出容器级缺失规则；
 * - `violationsOnly` 只作用于全景：开启时仅保留 divergent 域间边，隐藏正常边、缺失虚线边
 *   与容器级缺失规则；聚焦域详情的域间边与查环口径不受该开关影响；
 * - 容器级缺失规则只进顶栏浮层，不计入画布边数或单域卡片 `○ N`。
 */
export function domainRuleOverlay(input: DomainRuleOverlayInput): DomainRuleOverlay {
  const { view, displayable, focused, showRules, violationsOnly } = input;
  // 聚焦域是二级详情（文件分区），只看违规是全景投影开关：两者不交叉。
  if (focused) {
    return { edges: view.edges, visibleAbsent: [], containerAbsent: [], containerSummary: null };
  }
  const edges = violationsOnly
    ? view.edges.filter((edge) => edge.state === "divergent")
    : view.edges;
  if (!showRules) {
    return { edges, visibleAbsent: [], containerAbsent: [], containerSummary: null };
  }
  const split = splitAbsentRules(view.reflexion?.absent_rules, displayable);
  const visibleAbsent = violationsOnly ? [] : split.visible;
  const containerAbsent = violationsOnly ? [] : split.container;
  return {
    edges,
    visibleAbsent,
    containerAbsent,
    containerSummary: containerAbsentSummary(containerAbsent),
  };
}

/** 指标栏文案：只在有真实数值时给出，缺省由调用方显示“—”。 */
export function metricRows(metrics: DomainGovernanceMetrics): Array<{ key: string; label: string; value: string; hint: string }> {
  const percent = (value: number) => `${(Math.max(0, Math.min(1, value)) * 100).toFixed(1)}%`;
  return [
    { key: "v_measure", label: "V-measure", value: percent(metrics.v_measure), hint: "物理目录与逻辑域的一致度" },
    { key: "homogeneity", label: "同质度", value: percent(metrics.homogeneity), hint: "每个物理目录是否只属于一个域" },
    { key: "completeness", label: "完整度", value: percent(metrics.completeness), hint: "每个域的文件是否集中在一个目录" },
    { key: "mean_dos", label: "Mean DoS", value: metrics.mean_dos.toFixed(2), hint: "Eaddy 关注点散布度" },
    { key: "mean_dof", label: "Mean DoF", value: metrics.mean_dof.toFixed(2), hint: "Eaddy 关注点碎片度" },
    { key: "directory_purity", label: "目录纯度", value: percent(metrics.directory_purity), hint: "目录内文件同域比例" },
  ];
}
