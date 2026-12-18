import type {
  ArchEdge,
  ContributingCallSite,
  ContributingView,
  DomainFileEdge,
  DomainGovernanceEdge,
  Provenance,
  ReflexionState,
  Relation,
} from "../../api/types";
import { RELATION_HINTS, relationShortLabel } from "../../shared/ui";

/** 定性提示的语气：只用于着色，文案本身始终来自事实规则。 */
export type InsightTone = "amber" | "red" | "neutral" | "good";

export interface EdgeQualitativeHint {
  text: string;
  tone: InsightTone;
}

/** 决定一条定性提示所需的全部事实；调用方不得用猜测补字段。 */
export interface EdgeQualitativeFacts {
  mfasBreak: boolean;
  isCycle: boolean;
  testCount: number;
  inferredCount: number;
  hasManifest: boolean;
  hasBoundaryChannel: boolean;
  highConfidence: boolean;
}

/** 8 个高置信来源精度；启发式与推测不算高置信。 */
export function isHighConfidenceProvenance(provenance: Provenance): boolean {
  return provenance === "exact_compiler"
    || provenance === "contract_anchored"
    || provenance === "static_normalized";
}

/**
 * 依赖边的定性提示（§5.3）：按事实优先级只给一行；没有任何事实支撑时返回 null，
 * 绝不为了「看起来有建议」而硬凑。
 */
export function qualitativeHint(facts: EdgeQualitativeFacts): EdgeQualitativeHint | null {
  if (facts.mfasBreak) {
    return { text: "建议优先评估解耦此边（断开后可打破环路）", tone: "amber" };
  }
  if (facts.isCycle) {
    return { text: "参与循环依赖，可优先查看橙色 ✂ 标记的边", tone: "red" };
  }
  if (facts.testCount > 0) {
    return {
      text: `含 ${facts.testCount} 处测试依赖；查看生产架构可开启「隐藏测试」`,
      tone: "amber",
    };
  }
  if (facts.inferredCount > 0) {
    return {
      text: `含 ${facts.inferredCount} 处推断依赖，建议点开核对对应源码行`,
      tone: "amber",
    };
  }
  if (!facts.hasManifest && !facts.hasBoundaryChannel) {
    return { text: "未见包清单声明，确认是否为预期耦合", tone: "neutral" };
  }
  if (facts.highConfidence) {
    return { text: "常规生产依赖", tone: "good" };
  }
  return null;
}

/**
 * 内部容器 ID → 展示名：去掉 `group:` / `domain:` 前缀，只留模块名；
 * 完整路径由 [`displayUnitPath`] 放进 title，不再在正文里裸露 `group:crates/...`。
 */
export function displayUnitName(id: string): string {
  const path = displayUnitPath(id);
  const parts = path.split("/").filter(Boolean);
  return parts.at(-1) ?? path;
}

export function displayUnitPath(id: string): string {
  return id.replace(/^(?:group|domain):/, "");
}

export interface EdgeRelationCount {
  relation: Relation;
  label: string;
  hint: string;
  count: number;
}

function relationHintOrDefault(relation: Relation): string {
  return RELATION_HINTS[relation] ?? "两条代码单元之间的依赖关系";
}

/** 按数量降序、名称升序稳定排序，保证同一份数据永远渲染同一顺序。 */
export function sortRelationCounts(counts: Map<string, number>): EdgeRelationCount[] {
  return [...counts.entries()]
    .filter(([, count]) => count > 0)
    .map(([raw, count]) => {
      const relation = raw as Relation;
      return {
        relation,
        label: relationShortLabel(relation) ?? raw,
        hint: relationHintOrDefault(relation),
        count,
      };
    })
    .sort((left, right) => (
      right.count - left.count
      || left.label.localeCompare(right.label, "zh-Hans-CN")
      || left.relation.localeCompare(right.relation)
    ));
}

export function edgeRelationCounts(edge: Pick<ArchEdge, "relation_counts">): EdgeRelationCount[] {
  return sortRelationCounts(new Map(Object.entries(edge.relation_counts ?? {})));
}

/** 业务域边悬停时的规则态徽章。 */
export interface DomainStateBadge {
  label: string;
  tone: "good" | "risk" | "warn" | "neutral";
  title: string;
}

export interface DependencyEdgeTooltipData {
  src: string;
  dst: string;
  srcTitle: string;
  dstTitle: string;
  /** 不同「来源文件 → 目标文件」组数。 */
  groups: number;
  /** 原始引用总处数。 */
  references: number;
  relations: EdgeRelationCount[];
  highConfidence: boolean;
  /** 是否展示「高置信 / 推断」徽章；业务域边以规则态/环徽章为主。 */
  showConfidence?: boolean;
  /** 业务域边规则态（✓ 一致 / ⚠ 越界 / ○ 缺失 / ？未覆盖）。 */
  state?: DomainStateBadge;
  /** 域间循环编号（1 起）；不在环内不填。 */
  cycle?: { index: number; title: string };
  hint: EdgeQualitativeHint | null;
}

export interface EdgeTooltipFacts extends EdgeQualitativeFacts {
  src: string;
  dst: string;
  srcTitle: string;
  dstTitle: string;
  groups: number;
  references: number;
  relations: EdgeRelationCount[];
}

/** ArchEdge 聚合字段 → 悬停提示模型（纯函数，不读 DOM、不猜数据）。 */
export function buildDependencyTooltip(edge: ArchEdge): DependencyEdgeTooltipData {
  const samples = edge.sample_callsites ?? [];
  const testCount = edge.test_ref_count ?? 0;
  const inferredCount = edge.inferred_ref_count
    ?? samples.filter((site) => site.confidence === "INFERRED").length;
  const relationCounts = edge.relation_counts ?? {};
  const channels = edge.channel_counts;
  const hasManifest = (relationCounts.manifest_dep ?? 0) > 0 || (channels?.manifest ?? 0) > 0;
  const hasBoundaryChannel = (channels?.http_rpc ?? 0) > 0
    || (channels?.event ?? 0) > 0
    || (channels?.shared_table ?? 0) > 0;
  const highConfidence = isHighConfidenceProvenance(edge.max_provenance);
  return {
    src: displayUnitName(edge.src),
    dst: displayUnitName(edge.dst),
    srcTitle: displayUnitPath(edge.src),
    dstTitle: displayUnitPath(edge.dst),
    groups: edge.unique_file_pairs,
    references: edge.raw_ref_count || edge.ref_count,
    relations: edgeRelationCounts(edge),
    highConfidence,
    showConfidence: true,
    hint: qualitativeHint({
      mfasBreak: edge.mfas_break_recommended === true,
      isCycle: edge.is_feedback_cycle === true,
      testCount,
      inferredCount,
      hasManifest,
      hasBoundaryChannel,
      highConfidence,
    }),
  };
}

const DOMAIN_STATE_BADGES: Record<ReflexionState, DomainStateBadge> = {
  convergent: {
    label: "✓ 一致",
    tone: "good",
    title: "规则一致：该依赖方向符合域间允许约定",
  },
  divergent: {
    label: "⚠ 越界",
    tone: "risk",
    title: "规则越界：该方向依赖不被域间规则允许（常见于绕过 ExportedApi 门面直连 Internal）",
  },
  absent: {
    label: "○ 缺失",
    tone: "neutral",
    title: "规则允许但当前代码里尚未出现的依赖",
  },
  unmapped: {
    label: "？未覆盖",
    tone: "neutral",
    title: "当前域间规则尚未覆盖这条依赖，确认是否为预期耦合",
  },
};

const BOUNDARY_RELATION_NAMES = new Set<string>([
  "calls_endpoint",
  "handled_by",
  "reads_table",
  "writes_table",
  "foreign_key",
  "publishes_event",
  "subscribes_event",
]);

function relationCountsOf(record: Record<string, number> | undefined): Map<string, number> {
  return new Map(Object.entries(record ?? {}));
}

function hasBoundaryRelation(counts: Map<string, number>): boolean {
  for (const relation of BOUNDARY_RELATION_NAMES) {
    if ((counts.get(relation) ?? 0) > 0) return true;
  }
  return false;
}

function domainStateHint(state: ReflexionState): EdgeQualitativeHint {
  switch (state) {
    case "divergent":
      return { text: "⚠ 越界依赖：规则不允许该方向，建议核查封装边界与 ExportedApi 门面", tone: "red" };
    case "absent":
      return { text: "规则允许的依赖在代码中尚未出现", tone: "neutral" };
    case "unmapped":
      return { text: "尚无明确域间规则覆盖，建议补充依赖约束", tone: "neutral" };
    case "convergent":
      return { text: "规则一致：符合域间依赖约定", tone: "good" };
  }
}

export interface DomainEdgeTooltipOptions {
  srcLabel?: string;
  dstLabel?: string;
  cycleIndex?: number | null;
  cycleLabels?: readonly string[];
}

/**
 * 业务域边 → 统一悬停提示模型（workbench-layout-spec §5 + domain-view-unification §5）。
 *
 * 展示规则态与是否成环；关系类型/文件对/引用数全部来自 core，不在前端猜测。
 */
export function buildDomainEdgeTooltip(
  edge: Pick<
    DomainGovernanceEdge,
    | "src"
    | "dst"
    | "state"
    | "ref_count"
    | "unique_file_pairs"
    | "relation_counts"
    | "inferred_ref_count"
    | "test_ref_count"
    | "sample_callsites"
  >,
  options: DomainEdgeTooltipOptions = {},
): DependencyEdgeTooltipData {
  const relationsCounts = relationCountsOf(edge.relation_counts);
  const relations = sortRelationCounts(relationsCounts);
  const testCount = edge.test_ref_count ?? 0;
  const inferredCount = edge.inferred_ref_count ?? 0;
  const highConfidence = inferredCount === 0;
  const cycleIndex = options.cycleIndex ?? null;
  const srcLabel = options.srcLabel ?? displayUnitName(edge.src);
  const dstLabel = options.dstLabel ?? displayUnitName(edge.dst);
  let hint: EdgeQualitativeHint | null;
  if (cycleIndex !== null) {
    const members = options.cycleLabels && options.cycleLabels.length > 0
      ? `：${options.cycleLabels.join(" ↔ ")}`
      : "";
    hint = {
      text: `参与域间循环依赖 #${cycleIndex}${members}，建议优先评估拆环`,
      tone: "amber",
    };
  } else if (testCount > 0 || inferredCount > 0) {
    hint = qualitativeHint({
      mfasBreak: false,
      isCycle: false,
      testCount,
      inferredCount,
      hasManifest: (relationsCounts.get("manifest_dep") ?? 0) > 0,
      hasBoundaryChannel: hasBoundaryRelation(relationsCounts),
      highConfidence,
    });
  } else {
    hint = domainStateHint(edge.state);
  }
  return {
    src: srcLabel,
    dst: dstLabel,
    srcTitle: `业务域 ${srcLabel}（${edge.src}）`,
    dstTitle: `业务域 ${dstLabel}（${edge.dst}）`,
    groups: edge.unique_file_pairs ?? 0,
    references: edge.ref_count,
    relations,
    highConfidence,
    showConfidence: false,
    state: DOMAIN_STATE_BADGES[edge.state],
    ...(cycleIndex !== null
      ? {
        cycle: {
          index: cycleIndex,
          title: options.cycleLabels && options.cycleLabels.length > 0
            ? `↺ 域间循环 #${cycleIndex}：${options.cycleLabels.join(" ↔ ")}`
            : `↺ 域间循环 #${cycleIndex}`,
        },
      }
      : {}),
    hint,
  };
}

export interface FileEdgeTooltipOptions {
  srcLabel?: string;
  dstLabel?: string;
}

/** 域内文件边 → 统一悬停提示模型；越界边单独标记并给红色提示。 */
export function buildFileEdgeTooltip(
  edge: Pick<
    DomainFileEdge,
    "src" | "dst" | "ref_count" | "relations" | "boundary_violation" | "inferred_ref_count" | "test_ref_count"
  >,
  options: FileEdgeTooltipOptions = {},
): DependencyEdgeTooltipData {
  const counts = relationCountsOf(edge.relations);
  const relations = sortRelationCounts(counts);
  const testCount = edge.test_ref_count ?? 0;
  const inferredCount = edge.inferred_ref_count ?? 0;
  const highConfidence = inferredCount === 0;
  const violation = edge.boundary_violation === true;
  let hint: EdgeQualitativeHint | null;
  if (violation) {
    hint = {
      text: "⚠ 跨角色越界：逆向或跳层直连（如 Entrypoint 直达 DataAccess），建议优先核查",
      tone: "red",
    };
  } else {
    hint = qualitativeHint({
      mfasBreak: false,
      isCycle: false,
      testCount,
      inferredCount,
      hasManifest: (counts.get("manifest_dep") ?? 0) > 0,
      hasBoundaryChannel: hasBoundaryRelation(counts),
      highConfidence,
    });
  }
  return {
    src: options.srcLabel ?? displayUnitName(edge.src),
    dst: options.dstLabel ?? displayUnitName(edge.dst),
    srcTitle: `文件 ${edge.src}`,
    dstTitle: `文件 ${edge.dst}`,
    groups: 1,
    references: edge.ref_count,
    relations,
    highConfidence,
    showConfidence: true,
    ...(violation
      ? {
        state: {
          label: "⚠ 跨角色越界",
          tone: "risk" as const,
          title: "逆向或跳层直连打破了四角色分层方向（正常应沿列从左向右逐层依赖）",
        },
      }
      : {}),
    hint,
  };
}

/** 扁平化 ContributingView 里的全部可定位调用点；顺序保持后端稳定输出。 */
export function evidenceSites(view: ContributingView): ContributingCallSite[] {
  return view.packages.flatMap((pkg) => pkg.file_pairs.flatMap((pair) => pair.callsites));
}

export function evidenceFilePairCount(view: ContributingView): number {
  return view.packages.reduce((total, pkg) => total + pkg.file_pairs.length, 0);
}

/** 右栏对象头的关系类型计数：有聚合边元数据时用精确 relation_counts，否则用证据行。 */
export function evidenceRelationCounts(
  view: ContributingView,
  edge?: Pick<ArchEdge, "relation_counts">,
): EdgeRelationCount[] {
  if (edge && Object.keys(edge.relation_counts ?? {}).length > 0) {
    return edgeRelationCounts(edge);
  }
  const counts = new Map<string, number>();
  for (const site of evidenceSites(view)) {
    counts.set(site.relation, (counts.get(site.relation) ?? 0) + 1);
  }
  return sortRelationCounts(counts);
}

const BOUNDARY_RELATIONS = new Set<Relation>([
  "calls_endpoint",
  "handled_by",
  "reads_table",
  "writes_table",
  "foreign_key",
  "publishes_event",
  "subscribes_event",
]);

/** 右栏证据视图的定性提示：优先用聚合边精确计数；独立证据树从已返回的调用点推导。 */
export function evidenceQualitativeHint(
  view: ContributingView,
  edge?: ArchEdge,
): EdgeQualitativeHint | null {
  if (edge) {
    return buildDependencyTooltip(edge).hint;
  }
  const sites = evidenceSites(view);
  if (sites.length === 0) return null;
  const testCount = sites.filter((site) => site.scope === "test" || site.scope === "build_dev").length;
  const inferredCount = sites.filter((site) => site.confidence === "INFERRED").length;
  const hasManifest = sites.some((site) => site.relation === "manifest_dep");
  const hasBoundaryChannel = sites.some((site) => BOUNDARY_RELATIONS.has(site.relation));
  const highConfidence = sites.every((site) => site.confidence === "EXTRACTED");
  return qualitativeHint({
    mfasBreak: false,
    isCycle: false,
    testCount,
    inferredCount,
    hasManifest,
    hasBoundaryChannel,
    highConfidence,
  });
}

export interface TooltipPosition {
  left: number;
  top: number;
}

/** 视口坐标系中的矩形（与 `getBoundingClientRect` 同口径）。 */
export interface TooltipRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface DependencyTooltipPlacementOptions {
  /** 画布可用矩形：避开左栏、右栏、顶栏，不让 tooltip 溢出到侧栏上。 */
  bounds?: TooltipRect;
  /** 画布内的固定浮件（右下缩略图、左下控制岛、右上图例）：tooltip 不得盖住它们。 */
  avoid?: readonly TooltipRect[];
}

export const DEPENDENCY_TOOLTIP_WIDTH = 280;
const TOOLTIP_OFFSET = 12;
const TOOLTIP_VIEWPORT_MARGIN = 8;
const TOOLTIP_AVOID_GAP = 6;

function tooltipRect(left: number, top: number, height: number): TooltipRect {
  return {
    left,
    top,
    right: left + DEPENDENCY_TOOLTIP_WIDTH,
    bottom: top + height,
  };
}

function tooltipRectsOverlap(left: TooltipRect, right: TooltipRect): boolean {
  return left.left < right.right - 0.01
    && left.right > right.left + 0.01
    && left.top < right.bottom - 0.01
    && left.bottom > right.top + 0.01;
}

/**
 * 贴指针偏移 12px；右侧/底部放不下时翻到另一侧，并始终夹在视口内。
 *
 * 画布内固定浮件（缩略图/控制岛/图例）与画布外栏位不参与让位竞争：先按默认方向得到
 * 首选位置；若会遮住固定浮件或溢出画布，则在「指针四象限 + 边界/浮件外沿」候选中选
 * 距离首选位置最近且不重叠的一个。没有障碍时与旧行为逐像素一致。
 */
export function placeDependencyTooltip(
  pointerX: number,
  pointerY: number,
  viewportWidth: number,
  viewportHeight: number,
  height: number,
  options: DependencyTooltipPlacementOptions = {},
): TooltipPosition {
  const bounds = options.bounds ?? {
    left: 0,
    top: 0,
    right: viewportWidth,
    bottom: viewportHeight,
  };
  const minLeft = bounds.left + TOOLTIP_VIEWPORT_MARGIN;
  const maxLeft = Math.max(minLeft, bounds.right - DEPENDENCY_TOOLTIP_WIDTH - TOOLTIP_VIEWPORT_MARGIN);
  const minTop = bounds.top + TOOLTIP_VIEWPORT_MARGIN;
  const maxTop = Math.max(minTop, bounds.bottom - height - TOOLTIP_VIEWPORT_MARGIN);
  const clampLeft = (value: number) => Math.min(Math.max(minLeft, value), maxLeft);
  const clampTop = (value: number) => Math.min(Math.max(minTop, value), maxTop);

  let left = pointerX + TOOLTIP_OFFSET;
  if (left + DEPENDENCY_TOOLTIP_WIDTH + TOOLTIP_VIEWPORT_MARGIN > bounds.right) {
    left = pointerX - TOOLTIP_OFFSET - DEPENDENCY_TOOLTIP_WIDTH;
  }
  left = clampLeft(left);
  let top = pointerY + TOOLTIP_OFFSET;
  if (top + height + TOOLTIP_VIEWPORT_MARGIN > bounds.bottom) {
    top = pointerY - TOOLTIP_OFFSET - height;
  }
  top = clampTop(top);
  const preferred = { left, top };

  const avoid = (options.avoid ?? [])
    .filter((rect) => rect.right > rect.left && rect.bottom > rect.top)
    .map((rect) => ({
      left: rect.left - TOOLTIP_AVOID_GAP,
      right: rect.right + TOOLTIP_AVOID_GAP,
      top: rect.top - TOOLTIP_AVOID_GAP,
      bottom: rect.bottom + TOOLTIP_AVOID_GAP,
    }));
  if (avoid.length === 0) return preferred;
  const preferredRect = tooltipRect(preferred.left, preferred.top, height);
  if (!avoid.some((rect) => tooltipRectsOverlap(preferredRect, rect))) return preferred;

  const xs = [
    pointerX + TOOLTIP_OFFSET,
    pointerX - TOOLTIP_OFFSET - DEPENDENCY_TOOLTIP_WIDTH,
    minLeft,
    maxLeft,
    ...avoid.flatMap((rect) => [rect.left - DEPENDENCY_TOOLTIP_WIDTH - TOOLTIP_AVOID_GAP, rect.right + TOOLTIP_AVOID_GAP]),
  ].map(clampLeft);
  const ys = [
    pointerY + TOOLTIP_OFFSET,
    pointerY - TOOLTIP_OFFSET - height,
    minTop,
    maxTop,
    ...avoid.flatMap((rect) => [rect.top - height - TOOLTIP_AVOID_GAP, rect.bottom + TOOLTIP_AVOID_GAP]),
  ].map(clampTop);

  let best: (TooltipPosition & { score: number }) | null = null;
  for (const x of xs) {
    for (const y of ys) {
      const rect = tooltipRect(x, y, height);
      if (avoid.some((blocked) => tooltipRectsOverlap(rect, blocked))) continue;
      const score = (x - preferred.left) ** 2 + (y - preferred.top) ** 2;
      if (best === null || score < best.score - 0.001) {
        best = { left: x, top: y, score };
      }
    }
  }
  return best ? { left: best.left, top: best.top } : preferred;
}

/** 估算卡片高度，供贴近视口底边时提前翻到指针上方。 */
export function estimateDependencyTooltipHeight(data: Pick<DependencyEdgeTooltipData, "relations" | "hint">): number {
  const rows = Math.max(1, Math.ceil(data.relations.length / 2));
  return 76 + rows * 18 + (data.hint ? 28 : 0);
}
