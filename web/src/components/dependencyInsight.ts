import type {
  ArchEdge,
  ContributingCallSite,
  ContributingView,
  Provenance,
  Relation,
} from "../api/types";
import { RELATION_HINTS, relationShortLabel } from "./ui";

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

export const DEPENDENCY_TOOLTIP_WIDTH = 280;
const TOOLTIP_OFFSET = 12;
const TOOLTIP_VIEWPORT_MARGIN = 8;

/** 贴指针偏移 12px；右侧/底部放不下时翻到另一侧，并始终夹在视口内。 */
export function placeDependencyTooltip(
  pointerX: number,
  pointerY: number,
  viewportWidth: number,
  viewportHeight: number,
  height: number,
): TooltipPosition {
  let left = pointerX + TOOLTIP_OFFSET;
  if (left + DEPENDENCY_TOOLTIP_WIDTH + TOOLTIP_VIEWPORT_MARGIN > viewportWidth) {
    left = pointerX - TOOLTIP_OFFSET - DEPENDENCY_TOOLTIP_WIDTH;
  }
  left = Math.min(
    Math.max(TOOLTIP_VIEWPORT_MARGIN, left),
    Math.max(TOOLTIP_VIEWPORT_MARGIN, viewportWidth - DEPENDENCY_TOOLTIP_WIDTH - TOOLTIP_VIEWPORT_MARGIN),
  );
  let top = pointerY + TOOLTIP_OFFSET;
  if (top + height + TOOLTIP_VIEWPORT_MARGIN > viewportHeight) {
    top = pointerY - TOOLTIP_OFFSET - height;
  }
  top = Math.min(
    Math.max(TOOLTIP_VIEWPORT_MARGIN, top),
    Math.max(TOOLTIP_VIEWPORT_MARGIN, viewportHeight - height - TOOLTIP_VIEWPORT_MARGIN),
  );
  return { left, top };
}

/** 估算卡片高度，供贴近视口底边时提前翻到指针上方。 */
export function estimateDependencyTooltipHeight(data: Pick<DependencyEdgeTooltipData, "relations" | "hint">): number {
  const rows = Math.max(1, Math.ceil(data.relations.length / 2));
  return 76 + rows * 18 + (data.hint ? 28 : 0);
}
