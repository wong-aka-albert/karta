/**
 * 业务流程视图共享语义与确定性几何（不依赖 React / ELK 运行时）。
 *
 * 本文件包含:
 * - 入口种类（`EntryKind`）的置顶顺序与中文标签；
 * - 分析口径（`analysis_mode`）与降级/截断/过期横幅的统一文案（降级绝不静默）；
 * - 节点/边 → 检视器的转换（谓词、副作用、回滚/一致性风险、多态消歧等级）；
 * - 副作用与守卫的展示口径（蓝读/琥珀写/红回滚、DNF 守卫串）；
 * - 纵向时序的确定性行/列几何（与旧版同一套硬约束：行距、自回环、行号后缀不被截断）；
 * - 决策树与 Outcome Matrix 的排序/高亮口径（矩阵行 ↔ 画布联动只在这里定义一次）。
 */

import type {
  BusinessFlowEdge,
  BusinessFlowNode,
  BusinessFlowView,
  DecisionTreeNode,
  EntryKind,
  FlowAnalysisMode,
  FlowEffect,
  FlowLane,
  OutcomeRow,
  PathEdge,
  PipelineSlot,
  SequenceEvent,
} from "../api/types";
import type { InspectorFlowFacts, InspectorNode } from "./ui";
import { endpointPresentation, truncateReasonLabel } from "./ui";
import { isIrreversibleEffect, SWIMLANE_LABELS } from "./flowSemantics";

/**
 * 入口种类置顶顺序（ADR-2）：HTTP → RPC → MCP → Event → Handler → 主程序 → 公开 API。
 *
 * 入口选择页按这个顺序分组，先给到「用户真正会打开的业务入口」。
 */
export const ENTRY_KIND_ORDER: readonly EntryKind[] = [
  "http_endpoint",
  "rpc_endpoint",
  "mcp_endpoint",
  "event_channel",
  "handler_pattern",
  "binary_main",
  "public_api_root",
];

export function entryKindLabel(kind: EntryKind): string {
  switch (kind) {
    case "http_endpoint":
      return "HTTP 端点";
    case "rpc_endpoint":
      return "RPC 端点";
    case "mcp_endpoint":
      return "MCP 端点";
    case "event_channel":
      return "事件通道";
    case "handler_pattern":
      return "路由 / 事件处理";
    case "binary_main":
      return "主程序入口";
    case "public_api_root":
      return "公开接口入口";
  }
}

export function entryKindIcon(kind: EntryKind): string {
  switch (kind) {
    case "http_endpoint":
      return "⇄";
    case "rpc_endpoint":
      return "⇋";
    case "mcp_endpoint":
      return "⚙";
    case "event_channel":
      return "≋";
    case "handler_pattern":
      return "ƒ";
    case "binary_main":
      return "▶";
    case "public_api_root":
      return "◎";
  }
}

/** 七槽位的中文标签与执行序。 */
export const PIPELINE_SLOT_ORDER: readonly PipelineSlot[] = [
  "pre_routing",
  "route_match",
  "pre_guard",
  "pre_transform",
  "handler_core",
  "post_transform",
  "teardown_and_async",
];

export function pipelineSlotLabel(slot: PipelineSlot): string {
  switch (slot) {
    case "pre_routing":
      return "前置路由";
    case "route_match":
      return "路由匹配";
    case "pre_guard":
      return "前置守卫";
    case "pre_transform":
      return "请求校验";
    case "handler_core":
      return "核心处理";
    case "post_transform":
      return "响应序列化";
    case "teardown_and_async":
      return "清理与异步";
  }
}

/** 泳道中文名（几何布局与视图共用同一份标签）。 */
export function laneLabel(lane: FlowLane): string {
  return SWIMLANE_LABELS[lane];
}

export function analysisModeLabel(mode: FlowAnalysisMode): string {
  switch (mode) {
    case "full_icfg":
      return "完整控制流";
    case "cached_snapshot":
      return "预构快照";
    case "degraded_summary_only":
      return "摘要降级";
  }
}

export interface FlowBanner {
  tone: "degraded" | "warning" | "info";
  title: string;
  detail: string;
}

/**
 * 顶部状态条：降级 / 截断 / 源码过期只在这里定义，四处视图共用。
 *
 * 降级永不静默（ADR-3）：`degraded_summary_only` 必须显式告诉用户缺什么、怎么补。
 */
export function flowBanners(view: BusinessFlowView): FlowBanner[] {
  const banners: FlowBanner[] = [];
  if (view.analysis_mode === "degraded_summary_only") {
    banners.push({
      tone: "degraded",
      title: "当前为摘要降级模式",
      detail: view.upgrade_hint
        ? flowHintText(view.upgrade_hint)
        : "当前没有可用的完整控制流快照：这里只展示请求管道与跨过程副作用摘要，分支与回滚路径需要连接本地服务或生成预构快照。",
    });
  } else if (view.analysis_mode === "cached_snapshot") {
    banners.push({
      tone: "info",
      title: "来自预构控制流快照",
      detail: view.upgrade_hint ? flowHintText(view.upgrade_hint) : "结论来自预构控制流快照；源码改动后请重新生成快照。",
    });
  }
  if (view.truncated) {
    banners.push({
      tone: "warning",
      title: "结果已按预算截断",
      detail: `${truncateReasonLabel(view.truncate_reason)}：调高左栏的深度/节点预算可看到更完整的分支。`,
    });
  }
  if (view.source_stale_warning !== null) {
    banners.push({ tone: "warning", title: "源码比索引新", detail: view.source_stale_warning });
  }
  return banners;
}

/** 副作用的中文动作名；未知 kind 原样返回，不吞信息。 */
export function effectKindLabel(kind: string): string {
  switch (kind) {
    case "db_read":
      return "读表";
    case "db_write":
      return "写表";
    case "tx_begin":
      return "开启事务";
    case "tx_commit":
      return "提交事务";
    case "tx_rollback":
      return "回滚事务";
    case "tx_savepoint":
      return "保存点";
    case "cache_read":
      return "读缓存";
    case "cache_write":
      return "写缓存";
    case "cache_invalidate":
      return "失效缓存";
    case "event_emit":
      return "发事件";
    case "external_read":
      return "外部读";
    case "external_write":
      return "外部写";
    case "state_mut":
      return "改状态";
    default:
      return "副作用";
  }
}

/**
 * 把后端 `upgrade_hint` 的运行时术语整理成面向用户的中文说明。
 * 不隐藏降级事实，只把内部类型名 / 原始枚举翻译成可读口径。
 */
export function flowHintText(hint: string): string {
  return hint
    .replaceAll("RequestPipelineIr + EffectSummaryTable", "请求管道与副作用摘要")
    .replaceAll("RequestPipelineIr", "请求管道")
    .replaceAll("EffectSummaryTable", "副作用摘要")
    .replaceAll("BusinessFlowView", "业务流程视图")
    .replaceAll("预构 ICFG 快照", "预构控制流快照")
    .replaceAll("完整 CFG/ICFG", "完整控制流分支")
    .replaceAll("ICFG", "控制流图")
    .replaceAll("CFG", "控制流")
    .replaceAll("flow snapshots", "流程快照")
    .replaceAll("Native", "本地服务")
    .replaceAll("cached_snapshot", "预构快照")
    .replaceAll("degraded_summary_only", "摘要降级")
    .replaceAll("full_icfg", "完整控制流")
    .replaceAll("schema < 2", "版本过旧")
    .replaceAll("snapshot_mode", "快照模式")
    .replaceAll("flow-snapshots", "流程快照")
    .replaceAll("`", "")
    .replace(/\s+/g, " ")
    .replace(/\s*([，。；：、（）“”])\s*/g, "$1")
    .replace(/([\u4e00-\u9fff])\s+(?=[\u4e00-\u9fff])/g, "$1")
    .trim();
}

/** 同代结算的一致性风险说明：已知英文风险类名翻译为中文，其余中文事实原样保留。 */
export function consistencyRiskText(risk: string): string {
  if (risk.startsWith("IrreversibleConsistencyRisk: transaction executor escaped")) {
    return "事务执行器逃逸：数据库回滚无法撤销已经提交的写入。";
  }
  if (risk.startsWith("IrreversibleConsistencyRisk: effect survives database rollback")) {
    return "副作用在数据库回滚后仍会生效。";
  }
  if (risk.startsWith("SpringCheckedException:")) {
    const match = /checked exception (\S+) commits without rollback/.exec(risk);
    return match
      ? `受检异常 ${match[1]} 默认提交，不随事务回滚。`
      : "受检异常默认提交，不随事务回滚。";
  }
  if (risk.startsWith("IrreversibleConsistencyRisk")) {
    return "事务回滚无法抵消已生效的写入或消息。";
  }
  return risk;
}

/** 副作用视觉分组：读（蓝）/ 写（琥珀）/ 事务与回滚（红）/ 纯提示（灰）。 */
export type EffectTone = "read" | "write" | "tx" | "risk" | "muted";

export function effectTone(effect: Pick<FlowEffect, "kind" | "status" | "consistency_risk">): EffectTone {
  if (effect.status === "rolled_back" || effect.consistency_risk !== null) return "risk";
  if (effect.kind.startsWith("tx_")) return "tx";
  if (effect.kind.endsWith("_read")) return "read";
  if (effect.kind === "state_mut") return "write";
  if (effect.kind.endsWith("_write") || effect.kind === "cache_invalidate" || effect.kind === "event_emit") {
    return "write";
  }
  return "muted";
}

/**
 * 事件/副作用资源对用户展示的名称：事件后端 ID `event:<broker>:<topic>` 只露 topic；
 * 其它族（表名、缓存键族、外部 URL）原样保留。空资源返回空串，调用方不再拼尾点。
 */
export function flowEffectResourceLabel(kind: string, resource: string): string {
  const trimmed = resource.trim();
  if (!trimmed) return "";
  if (kind === "event_emit") {
    const match = /^event:[^:]+:(.+)$/.exec(trimmed);
    if (match?.[1]) return match[1].trim();
  }
  return trimmed;
}

/** 单条副作用的人类可读标签：`写表 orders` / `发事件 order.created`；空资源不出现尾随分隔符。 */
export function flowEffectLabel(kind: string, resource: string): string {
  const label = effectKindLabel(kind);
  const name = flowEffectResourceLabel(kind, resource);
  return name ? `${label} ${name}` : label;
}

export function effectSignatureText(effect: FlowEffect): string {
  const modality = effect.modality === "must" ? "必经" : "可能";
  const status = effect.status === "rolled_back"
    ? "已回滚"
    : effect.status === "pending"
      ? "待定"
      : effect.transactional_outbox
        ? "已提交（Outbox）"
        : "已提交";
  return `${flowEffectLabel(effect.kind, effect.resource)} · ${modality} · ${status}`;
}

/** 一组副作用的紧凑摘要（卡片徽章用）：`读表 users · 发事件 order.created`。 */
export function effectsSummary(effects: readonly FlowEffect[], limit = 2): string {
  if (effects.length === 0) return "";
  const shown = effects.slice(0, limit).map((effect) => flowEffectLabel(effect.kind, effect.resource));
  const rest = effects.length - shown.length;
  return rest > 0 ? `${shown.join(" · ")} +${rest}` : shown.join(" · ");
}

/**
 * 副作用是否构成「回滚路径上仍已提交」的红线。
 *
 * `rolled_back` 只对同一事务内的写成立；逃逸事务 / Outbox / 非事务资源一律按风险提示。
 * 规则本体在 [`isIrreversibleEffect`]（layout 用它算卡片风险行高），这里只做筛选。
 */
export function irreversibleEffects(effects: readonly FlowEffect[]): FlowEffect[] {
  return effects.filter(isIrreversibleEffect);
}

/**
 * HTTP 状态码的语义档位。
 *
 * 视图层只渲染 `status-2xx` / `status-3xx` / `status-4xx` / `status-5xx` 四个 class
 * （`views-flow.css` 也只为这四档定义颜色）——绝不按精确数字生成 `status-404`：
 * 那样每个状态码都要配一条 CSS，漏一条就退化成默认灰。
 */
export type HttpStatusBand = "2xx" | "3xx" | "4xx" | "5xx";

export function httpStatusBand(status: number): HttpStatusBand {
  if (status >= 500) return "5xx";
  if (status >= 400) return "4xx";
  if (status >= 300) return "3xx";
  return "2xx";
}

/** 状态码 → 语义 class（无状态码时返回空串，调用方不必再判空）。 */
export function httpStatusClass(status: number | null | undefined): string {
  if (status === null || status === undefined) return "";
  return `status-${httpStatusBand(status)}`;
}

/** DNF 守卫串：外层「或」，内层「且」；空守卫表示无条件可达。 */
export function guardText(guards: readonly (readonly string[])[]): string {
  const clauses = guards
    .filter((conjunction) => conjunction.length > 0)
    .map((conjunction) => conjunction.join(" ∧ "));
  return clauses.length === 0 ? "无条件" : clauses.join("  ∨  ");
}

/** Outcome Matrix 的确定性顺序：状态码升序，其次标签升序。 */
export function sortedOutcomes(outcomes: readonly OutcomeRow[]): OutcomeRow[] {
  return [...outcomes].sort((left, right) => (
    left.http_status - right.http_status
    || left.outcome_label.localeCompare(right.outcome_label)
    || left.id.localeCompare(right.id)
  ));
}

/**
 * 矩阵行 → 画布高亮的节点集合。
 *
 * 路径节点 + 早退锚点一起高亮：只看路径节点会漏掉「决定这条路径的那个守卫」。
 */
export function outcomeHighlightNodes(
  row: OutcomeRow,
  nodes: readonly BusinessFlowNode[],
): ReadonlySet<string> {
  const known = new Set(nodes.map((node) => node.id));
  const highlighted = new Set<string>();
  for (const id of row.path_node_ids) {
    if (known.has(id)) highlighted.add(id);
  }
  if (row.early_exit_anchor && known.has(row.early_exit_anchor.node_id)) {
    highlighted.add(row.early_exit_anchor.node_id);
  }
  return highlighted;
}

/**
 * 边的稳定身份（`src → dst`）。
 *
 * 高亮集合**不能**用 `view.icfg_edges` 的下标：隐藏纯工具节点后 `visibleFlowSlice`
 * 会重新编号画布边（`e0`、`e1`…），旧下标立刻指错边。这里只认端点身份，
 * 因此缩边（`A → pure → B` 收成 `A → B`）之外的高亮在同一次渲染里始终对齐。
 */
export function flowEdgeKey(edge: Pick<BusinessFlowEdge, "src" | "dst">): string {
  return `${edge.src}\u0000${edge.dst}`;
}

/** 高亮集合内的边身份（两端都命中才高亮；与画布上的边 id 无关）。 */
export function outcomeHighlightEdges(
  edges: readonly BusinessFlowEdge[],
  nodeIds: ReadonlySet<string>,
): ReadonlySet<string> {
  const highlighted = new Set<string>();
  for (const edge of edges) {
    if (nodeIds.has(edge.src) && nodeIds.has(edge.dst)) highlighted.add(flowEdgeKey(edge));
  }
  return highlighted;
}

function dispatchProvenanceLabel(provenance: BusinessFlowNode["dispatch_provenance"]): string | null {
  switch (provenance) {
    case "exact_compiler":
      return "编译精确";
    case "di_container_bound":
      return "DI 容器绑定";
    case "local_type_inferred":
      return "局部类型推断";
    case "rta_instantiated":
      return "RTA 实例化集合";
    case "unresolved_dynamic":
      return "未能消解（动态）";
    case null:
      return null;
  }
}

/** ICFG 节点 → 检视器载荷（谓词、状态码、副作用、消歧等级、纯工具折叠）。 */
export function inspectorFromFlowNode(node: BusinessFlowNode): InspectorNode {
  const facts: InspectorFlowFacts = {
    lane: laneLabel(node.lane),
    predicate: node.predicate,
    httpStatus: node.http_status,
    dispatchProvenance: dispatchProvenanceLabel(node.dispatch_provenance),
    foldedPure: node.folded_pure,
    backEdge: node.is_back_edge,
    effects: node.effects.map((effect) => ({
      label: effectSignatureText(effect),
      tone: effectTone(effect),
      status: effect.status,
      risk: effect.consistency_risk,
    })),
  };
  return {
    id: node.id,
    label: node.label,
    kind: node.kind,
    file: node.file,
    line: node.line,
    end_line: node.line,
    ...(node.predicate ? { signature: node.predicate } : {}),
    flow: facts,
  };
}

/** 边的证据是一条真实调用：调用写在 `src` 所在行，因此行号取源节点。 */
export function flowEdgeLink(
  edge: BusinessFlowEdge,
  nodes: readonly BusinessFlowNode[],
): PathEdge {
  const nodeById = new Map(nodes.map((node) => [node.id, node]));
  const src = nodeById.get(edge.src);
  const dst = nodeById.get(edge.dst);
  const evidence = src ?? dst;
  const precise = src?.dispatch_provenance === "exact_compiler" || dst?.dispatch_provenance === "exact_compiler";
  const link: PathEdge = {
    src: edge.src,
    dst: edge.dst,
    relation: "calls",
    confidence: precise ? "EXTRACTED" : "INFERRED",
    line: evidence?.line ?? 1,
  };
  if (evidence?.file) link.file = evidence.file;
  return link;
}

/** 时序事件的证据行（同样取调用发生处的 `file:line`）。 */
export function sequenceEventLink(event: SequenceEvent): PathEdge {
  return {
    src: event.src,
    dst: event.dst,
    relation: "calls",
    confidence: "EXTRACTED",
    file: event.file,
    line: event.line,
  };
}

// ---------------------------------------------------------------------------
// 纵向时序几何（确定性，不依赖 ELK）
// ---------------------------------------------------------------------------

export const SEQUENCE_ROW_HEIGHT = 78;
export const SEQUENCE_SELF_LOOP_HEIGHT = 22;
export const SEQUENCE_SELF_SOURCE_OFFSET = 44;
export const SEQUENCE_LANE_WIDTH = 248;
export const SEQUENCE_LANE_GAP = 16;
export const SEQUENCE_PADDING = 14;
export const SEQUENCE_TRAILING_PADDING = 110;

export function sequenceLaneX(index: number): number {
  return SEQUENCE_PADDING + SEQUENCE_LANE_WIDTH / 2 + index * (SEQUENCE_LANE_WIDTH + SEQUENCE_LANE_GAP);
}

export function sequenceRowY(index: number): number {
  return 28 + index * SEQUENCE_ROW_HEIGHT;
}

export function sequenceSelfSourceY(index: number): number {
  return sequenceRowY(index) + SEQUENCE_SELF_SOURCE_OFFSET;
}

export function sequenceWidth(laneCount: number): number {
  return Math.max(
    650,
    SEQUENCE_PADDING + laneCount * SEQUENCE_LANE_WIDTH
      + Math.max(0, laneCount - 1) * SEQUENCE_LANE_GAP
      + SEQUENCE_TRAILING_PADDING,
  );
}

export interface SequenceParticipant {
  id: string;
  label: string;
  /** 该参与者第一次出现的事件序（1 基）。 */
  firstIndex: number;
}

/** 参与者按首次出现顺序排列（先 `src` 后 `dst`），保证同一份事件流两次得到同一列序。 */
export function sequenceParticipants(events: readonly SequenceEvent[]): SequenceParticipant[] {
  const seen = new Map<string, SequenceParticipant>();
  const push = (id: string, index: number): void => {
    if (seen.has(id)) return;
    seen.set(id, { id, label: endpointPresentation(id).name, firstIndex: index });
  };
  for (const event of events) {
    push(event.src, event.index);
    push(event.dst, event.index);
  }
  return [...seen.values()];
}

/** 反向引用：某个参与者在本事件之前已经被展开过时返回首次序号（用于「↗ 已展开」标记）。 */
export function firstExpansionIndex(events: readonly SequenceEvent[]): ReadonlyMap<string, number> {
  const first = new Map<string, number>();
  for (const event of events) {
    if (event.phase !== "action") continue;
    if (!first.has(event.dst)) first.set(event.dst, event.index);
  }
  return first;
}

/**
 * 时序行主标签：`#序号 · 目标() :行号`。
 *
 * 行号后缀永远完整保留——它是回到源码的唯一凭据，只能截中间的函数名。
 */
export function formatStepMainLabel(
  stepIndex: number,
  target: string,
  line: number,
  maxChars = 34,
): string {
  const prefix = `#${stepIndex} · `;
  const suffix = `() :${line}`;
  const budget = Math.max(8, maxChars - prefix.length - suffix.length);
  const cleanTarget = target.length > budget
    ? `${target.slice(0, budget - 1)}…`
    : target;
  return `${prefix}${cleanTarget}${suffix}`;
}

/** 事务区间带：同一份事件流里 `tx_begin` 到 `tx_end` 之间是锁窗口。 */
export interface TransactionWindow {
  startIndex: number;
  endIndex: number;
}

export function transactionWindows(events: readonly SequenceEvent[]): TransactionWindow[] {
  const windows: TransactionWindow[] = [];
  let open: number | null = null;
  for (const event of events) {
    if (event.tx_begin && open === null) open = event.index;
    if (event.tx_end && open !== null) {
      windows.push({ startIndex: open, endIndex: event.index });
      open = null;
    }
  }
  if (open !== null) {
    windows.push({ startIndex: open, endIndex: events.reduce((max, event) => Math.max(max, event.index), open) });
  }
  return windows;
}

/** 事务区间带在行中心之外的上/下留白（`BEGIN` 文本与生命周期圆圈要放得下）。 */
export const SEQUENCE_TX_WINDOW_TOP_PAD = 30;
export const SEQUENCE_TX_WINDOW_BOTTOM_PAD = 34;
/** 区间带最小高度：单行事务（BEGIN 后立刻 ROLLBACK）也不能退化成一条线。 */
export const SEQUENCE_TX_WINDOW_MIN_HEIGHT = 12;

/**
 * 事务区间带的 SVG 矩形上下边。
 *
 * 首行事务（`startIndex === 1`）的 `sequenceRowY(0) - 30` 是负数，直接画会被
 * `viewBox` 顶边裁掉；这里统一夹到 0 并把下边撑开，保证矩形永远完整可见。
 */
export function sequenceTxWindowBounds(window: TransactionWindow): { top: number; bottom: number } {
  const top = Math.max(0, sequenceRowY(window.startIndex - 1) - SEQUENCE_TX_WINDOW_TOP_PAD);
  const bottom = Math.max(
    top + SEQUENCE_TX_WINDOW_MIN_HEIGHT,
    sequenceRowY(window.endIndex - 1) + SEQUENCE_TX_WINDOW_BOTTOM_PAD,
  );
  return { top, bottom };
}

// ---------------------------------------------------------------------------
// 决策树
// ---------------------------------------------------------------------------

export function decisionTreeCount(nodes: readonly DecisionTreeNode[]): number {
  let total = 0;
  const visit = (node: DecisionTreeNode): void => {
    total += 1;
    node.children.forEach(visit);
  };
  nodes.forEach(visit);
  return total;
}

export function decisionTreeDepth(nodes: readonly DecisionTreeNode[], depth = 1): number {
  let max = nodes.length === 0 ? 0 : depth;
  for (const node of nodes) {
    if (node.children.length > 0) max = Math.max(max, decisionTreeDepth(node.children, depth + 1));
  }
  return max;
}

/**
 * 默认全展开的可见集合：**只记住被折叠的 id**。
 *
 * 反过来存「已展开 id」时，切换入口后新树的所有 id 都不在旧集合里，决策树会变成
 * 默认全折叠（旧行为）。这里以「折叠集合」为状态，任何新树默认全展开，切换入口
 * 后无需 `key` 重挂载也不会塌掉（`FlowDecisionTree` 仍额外用 `key` 重置折叠与光标）。
 */
export function expandedDecisionIds(
  nodes: readonly DecisionTreeNode[],
  collapsed: ReadonlySet<string>,
): ReadonlySet<string> {
  const expanded = new Set<string>();
  const visit = (list: readonly DecisionTreeNode[]): void => {
    for (const node of list) {
      if (collapsed.has(node.id)) continue;
      expanded.add(node.id);
      visit(node.children);
    }
  };
  visit(nodes);
  return expanded;
}

/** 树里全部节点 id（折叠/展开按钮的 aria 与测试用；顺序即前序）。 */
export function decisionTreeIds(nodes: readonly DecisionTreeNode[]): string[] {
  const ids: string[] = [];
  const visit = (list: readonly DecisionTreeNode[]): void => {
    for (const node of list) {
      ids.push(node.id);
      visit(node.children);
    }
  };
  visit(nodes);
  return ids;
}

/**
 * 决策树的确定性扁平序（键盘上下导览用）。
 *
 * `expanded` 之外的分支不进入扁平序：折叠子树不该吃掉一次 Tab，
 * 也不能让「下一条」跳到看不见的节点上。
 */
export function visibleDecisionRows(
  nodes: readonly DecisionTreeNode[],
  expanded: ReadonlySet<string>,
  depth = 0,
): Array<{ node: DecisionTreeNode; depth: number; parentId: string | null }> {
  const rows: Array<{ node: DecisionTreeNode; depth: number; parentId: string | null }> = [];
  const visit = (list: readonly DecisionTreeNode[], level: number, parentId: string | null): void => {
    for (const node of list) {
      rows.push({ node, depth: level, parentId });
      if (node.children.length > 0 && expanded.has(node.id)) visit(node.children, level + 1, node.id);
    }
  };
  visit(nodes, depth, null);
  return rows;
}
