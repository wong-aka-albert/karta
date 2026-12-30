import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { type Edge, type Node, type NodeProps } from "@xyflow/react";
import type { ElkNode } from "elkjs/lib/elk-api";
import type {
  BusinessFlowView,
  ContractTypeRef,
  ContractsView,
  EventsView,
  PathEdge,
} from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { DirectedHandles, GraphStage } from "../../components/shell/GraphStage";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { layoutSignature, useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import type { LayoutPosition } from "../../layout/types";
import { eventsEdgeLinks } from "../../layout/eventsLayout";
import { eventChannelParties } from "../../shared/eventsProjection";
import { BUSINESS_LAYOUT_OPTIONS } from "../../layout/businessGraph";
import type { ViewRecipe } from "../../state/recipe";
import { inspectorFromParty } from "../../shared/eventsShared";
import {
  consistencyRiskText,
  flowEffectLabel,
  inspectorFromFlowNode,
  outcomeHighlightNodes,
} from "../../shared/flowShared";
import {
  contractTypeKindLabel,
  dtoFieldsFor,
  dtoPathKey,
  expandableContractRowKeysFor,
  inlineContractRowsFor,
  portStructuresFor,
  referencedTypesById,
  type InlineContractRow,
  type PortStructure,
  type PortStructureKind,
} from "../../shared/flowPortStructures";
import {
  flowPortExpansionAll,
  getFlowPortExpansionVersion,
  subscribeFlowPortExpansion,
} from "../../shared/flowPortExpansion";
import { shortPath, type InspectorNode } from "../../shared/ui";
import { projectVisibleFlowEdges } from "../../shared/flowVisibleEdges";
import { useAnimatedGraphNodes } from "./useAnimatedGraphNodes";

export { portStructuresFor } from "../../shared/flowPortStructures";
export { FLOW_STRUCTURE_BUDGET } from "../../shared/flowPortStructures";

export interface FlowExecutionCanvasProps {
  view: BusinessFlowView;
  entryId: string;
  contracts?: ContractsView | null;
  events?: EventsView | null;
  recipe: ViewRecipe;
  expandedFns: readonly string[];
  outcomeId?: string | null;
  /** 图代次/入口变化时清空画布本地展开态：结构、DTO 嵌套、消费方。 */
  generationKey?: string;
  onUnlockOutcome?(): void;
  onToggleFn(fnId: string): void;
  onInspect(node: InspectorNode): void;
  onEvidence(title: string, links: PathEdge[]): void;
  onOpenEntry(entryId: string, parent?: { topic?: string }): void;
  onOpenDataTable(tableId: string): void;
  onOpenTopology(channelId: string): void;
}

const KIND_LABELS: Record<string, string> = {
  entry: "入口",
  action_block: "动作",
  call_site: "调用",
  branch_head: "分支",
  loop_header: "循环",
  effect_prim: "副作用",
  continuation: "后续步骤",
  early_exit: "提前返回",
  normal_exit: "正常返回",
  exception_exit: "异常退出",
  opaque_step: "步骤",
  dynamic_gateway: "多态分派",
  dynamic_sink: "调用汇合",
  truncated: "预算截断",
};

const STRUCTURE_KIND_LABELS: Record<PortStructureKind, string> = {
  inputs: "入参",
  outputs: "返回",
  errors: "错误",
};

const WRITE_KINDS = new Set(["db_write", "cache_write", "cache_invalidate", "event_emit", "external_write"]);

interface StepData extends Record<string, unknown> {
  node: BusinessFlowView["icfg_nodes"][number];
  expanded: boolean;
  isPureUtility: boolean;
  eventChannelId: string | null;
  consumersOpen: boolean;
  showHttpStatus: boolean;
  exceptions: string[];
  contractLabel: string | null;
  contractRows: InlineContractRow[];
  contractTypes: ReadonlyMap<string, ContractTypeRef>;
  openContractRows: ReadonlySet<string>;
  expandedNestedKeys: ReadonlySet<string>;
  hasOpenDto: boolean;
  /** 当前卡片属于某个已展开的被调函数（用于标记展开归属）。 */
  expandedOwnerLabel: string | null;
  /** 正常出口归属：是否属于整个入口流程；否则返回的是哪个调用方函数。 */
  normalReturnIsRoot: boolean;
  normalReturnCallerLabel: string | null;
  routeEntry: boolean;
  routeTitle: string | null;
  entryHandlerName: string | null;
  outcomeState: "active" | "dimmed" | null;
  onToggleFn?(): void;
  onToggleContractRow?(key: string): void;
  onToggleNestedRow?(key: string): void;
  onToggleConsumers?(): void;
  onOpenTopology?(): void;
  onOpenTable?(): void;
  onInspect?(): void;
}

interface ConsumerData extends Record<string, unknown> {
  label: string;
  file: string;
  line: number;
  onOpen(): void;
}

interface TxBoxData extends Record<string, unknown> {
  label: string;
  count: number;
}

/** 后端展开后保留的真实被调函数 Entry 节点：它本身就是函数体分组头，不是前端伪造节点。 */
interface FunctionHeaderData extends Record<string, unknown> {
  node: BusinessFlowView["icfg_nodes"][number];
  fnId: string;
  label: string;
  callerLabel: string | null;
  bodyStepCount: number;
  onCollapse(): void;
  onInspect(): void;
}

type FlowExecutionNode =
  | Node<StepData, "flowStep">
  | Node<FunctionHeaderData, "flowFunctionHeader">
  | Node<ConsumerData, "flowConsumer">
  | Node<TxBoxData, "flowTxBox">;

const STEP_WIDTH = 246;
const STEP_HEIGHT = 92;
const EXPANDED_HEADER_HEIGHT = 100;

function meaningfulExceptionText(value: string | null | undefined): boolean {
  const text = (value ?? "").trim();
  if (!text) return false;
  // Rust `?` / `!` 等运算符占位不是异常类型，不能作为红色语义标签展示。
  return !/^[?？!！.。]+$/.test(text);
}

/**
 * 卡片底栏红色异常槽：只放真实异常类型或已结算一致性风险；
 * 普通 db_write/external_write 等副作用属于正常读写语义，由副作用芯片与资源链接表达。
 */
export function stepExceptionTexts(node: BusinessFlowView["icfg_nodes"][number]): string[] {
  return [
    ...(meaningfulExceptionText(node.exception_type) ? [node.exception_type!.trim()] : []),
    ...(node.effects ?? [])
      .filter((effect) => effect.consistency_risk !== null)
      .map((effect) => consistencyRiskText(effect.consistency_risk ?? "")),
  ].slice(0, 2);
}

/** 函数 ID / 图节点 ID 的可读函数名（去掉 `#entry` 等内部片段后缀）。 */
export function flowFunctionName(raw: string | null | undefined): string | null {
  const trimmed = (raw ?? "").trim();
  if (!trimmed) return null;
  const cleaned = trimmed.replace(/#.*$/, "");
  const name = cleaned.split("::").filter(Boolean).at(-1)?.trim();
  return name ? name : null;
}

function routeEndpointTitle(id: string): string | null {
  const match = /^endpoint:(?:http|rpc|mcp):(.+)$/.exec(id);
  if (!match) return null;
  const rest = match[1] ?? "";
  if (id.startsWith("endpoint:http:")) {
    const separator = rest.indexOf(":");
    if (separator > 0) {
      const method = rest.slice(0, separator);
      const path = rest.slice(separator + 1);
      if (/^[A-Z]+$/i.test(method) && path) return `${method.toUpperCase()} ${path}`;
    }
  }
  return rest || null;
}

/**
 * 入口卡主标题：路由入口展示真实 `METHOD /path`，非路由入口展示真实函数名，
 * 任何情况下都不把内部占位词 `entry` 裸露给用户。
 */
export function flowEntryTitle(node: BusinessFlowView["icfg_nodes"][number]): string {
  const raw = (node.label ?? "").trim();
  const meaningful = raw !== "" && raw.toLowerCase() !== "entry";
  if (node.id.startsWith("endpoint:")) {
    return routeEndpointTitle(node.id) ?? (meaningful ? raw : flowFunctionName(node.fn_id) ?? "入口");
  }
  if (meaningful) return raw;
  return flowFunctionName(node.fn_id) ?? flowFunctionName(node.id) ?? "入口";
}

function routeEntryKind(kind: string): boolean {
  return kind === "http_endpoint" || kind === "rpc_endpoint" || kind === "mcp_endpoint";
}

function contractKindForNode(
  node: BusinessFlowView["icfg_nodes"][number],
  structures: readonly PortStructure[],
): PortStructureKind | null {
  if (node.kind === "entry") return "inputs";
  if (node.kind === "normal_exit") return "outputs";
  if (node.kind === "exception_exit") return "errors";
  if (node.kind === "early_exit"
    && (node.http_status ?? 0) >= 500
    && structures.some((structure) => structure.kind === "errors")) {
    return "errors";
  }
  return null;
}

/** 正常返回 / 4xx 提前返回 / 5xx·异常退出的语义色分组。 */
export function flowExitTone(node: BusinessFlowView["icfg_nodes"][number]): "4xx" | "risk" | null {
  if (node.kind === "exception_exit") return "risk";
  if (node.kind !== "early_exit") return null;
  const status = node.http_status;
  return status !== null && status !== undefined && status >= 400 && status < 500 ? "4xx" : "risk";
}

/**
 * 卡片主标题：CFG 合成正常出口的裸 `return` 是伪关键字（源码通常连 `return`
 * 都没有，位置落在函数末尾 `}`），不能直接当业务标题；展开的子函数显示为
 * 「返回调用方」，入口自身显示为「流程正常结束」。真实带表达式/状态码的返回不掩盖。
 */
export interface FlowStepReturnScope {
  expandedOwnerLabel: string | null;
  isRootFunction: boolean;
  callerLabel: string | null;
}

export function flowStepDisplayTitle(
  node: Pick<BusinessFlowView["icfg_nodes"][number], "kind" | "label" | "predicate">,
  scope: FlowStepReturnScope,
): string {
  const raw = (node.predicate ?? node.label ?? "").trim();
  if (node.kind === "normal_exit" && /^return\s*;?$/i.test(raw)) {
    if (scope.isRootFunction) return "整个流程结束";
    return scope.callerLabel ? `返回调用方 ${scope.callerLabel}` : "返回调用方";
  }
  return raw;
}

function StepCard({ data, selected }: NodeProps<Node<StepData, "flowStep">>) {
  const node = data.node;
  const effects = node.effects ?? [];
  const writes = effects.some((effect) => WRITE_KINDS.has(effect.kind));
  const risk = effects.some((effect) => effect.consistency_risk !== null);
  const table = effects.find((effect) => effect.kind === "db_read" || effect.kind === "db_write")?.resource ?? null;
  const isSummary = node.folded_pure || data.isPureUtility;
  const returnTone = flowExitTone(node);
  const title = node.kind === "entry"
    ? data.routeTitle ?? flowEntryTitle(node)
    : flowStepDisplayTitle(node, {
      expandedOwnerLabel: data.expandedOwnerLabel,
      isRootFunction: data.normalReturnIsRoot,
      callerLabel: data.normalReturnCallerLabel,
    }) || "步骤";
  const location = `${shortPath(node.file, 30)}:${node.line}`;
  const className = [
    "flow-exec-card",
    `kind-${node.kind}`,
    node.tx_scope ? "in-tx" : "",
    writes ? "has-write" : "",
    risk ? "has-risk" : "",
    isSummary ? "folded-summary" : "",
    returnTone ? `return-${returnTone}` : "",
    data.hasOpenDto ? "has-open-dto" : "",
    selected ? "selected" : "",
    data.outcomeState ? `outcome-${data.outcomeState}` : "",
  ].filter(Boolean).join(" ");
  return (
    <div
      className={className}
      style={{ width: STEP_WIDTH, minHeight: STEP_HEIGHT }}
    >
      <DirectedHandles />
      <div className="flow-exec-card-top">
        <span className="flow-exec-kind">{isSummary ? "辅助函数摘要" : KIND_LABELS[node.kind] ?? "步骤"}</span>
        {data.expandedOwnerLabel && (
          <span className="flow-expanded-badge" title={`已展开函数 ${data.expandedOwnerLabel}`}>
            已展开 · {data.expandedOwnerLabel}
          </span>
        )}
        {data.showHttpStatus && node.http_status !== null && node.http_status !== undefined && (
          <span className="flow-exec-status tabular">{node.http_status}</span>
        )}
        {node.tx_scope && <span className="flow-card-badge tx">事务</span>}
        {writes && <span className="flow-card-badge write">写效果</span>}
        {risk && <span className="flow-card-badge risk">事务风险</span>}
      </div>
      <strong title={title}>{title}</strong>
      <small>{data.routeEntry && data.entryHandlerName ? `${data.entryHandlerName} · ${location}` : location}</small>
      {(node.merged_spans?.length ?? 0) > 1 && (
        <small className="flow-merged-spans" title={(node.merged_spans ?? []).map((span) => span.label).join(" → ")}>
          合并 {node.merged_spans!.length} 步：{node.merged_spans!.slice(0, 3).map((span) => span.label).join(" → ")}
        </small>
      )}
      {effects.length > 0 && (
        <div className="flow-exec-effects">
          {effects.slice(0, 3).map((effect, index) => (
            <span
              key={`${effect.kind}:${effect.resource}:${index}`}
              className={`flow-effect-chip effect-${effect.kind}`}
              title={flowEffectLabel(effect.kind, effect.resource)}
            >
              {flowEffectLabel(effect.kind, effect.resource)}
            </span>
          ))}
          {effects.length > 3 && <span className="flow-effect-more">+{effects.length - 3}</span>}
        </div>
      )}
      {data.contractLabel && data.contractRows.length > 0 && (
        <div className="contract-section">
          <div className="contract-sec-label">{data.contractLabel}</div>
          <div className="dto-list nowheel nopan nodrag">
            {data.contractRows.map((row) => {
              const open = row.expandable && data.openContractRows.has(row.key);
              return (
                <div key={row.key} className="port-item">
                  {row.expandable && row.dtoId ? (
                    <button
                      type="button"
                      className={`port-row-btn${open ? " is-open" : ""}`}
                      aria-expanded={open}
                      onClick={(event) => {
                        event.stopPropagation();
                        data.onToggleContractRow?.(row.key);
                      }}
                    >
                      <span className="port-caret">{open ? "▾" : "▸"}</span>
                      <span className="port-sig" title={row.signature}>{row.signature}</span>
                      {row.typeKind && <span className="port-type-kind">{row.typeKind}</span>}
                    </button>
                  ) : (
                    <div className="port-row-static">
                      <span className="port-sig" title={row.signature}>{row.signature}</span>
                    </div>
                  )}
                  {open && row.dtoId && (
                    <div className="inline-fields">
                      <InlineDtoFields
                        dtoId={row.dtoId}
                        path={[row.dtoId]}
                        depth={1}
                        types={data.contractTypes}
                        expandedNestedKeys={data.expandedNestedKeys}
                        rootRowKey={row.key}
                        onToggleNested={(key) => data.onToggleNestedRow?.(key)}
                      />
                      <button
                        type="button"
                        className="inline-collapse-btn"
                        onClick={(event) => {
                          event.stopPropagation();
                          data.onToggleContractRow?.(row.key);
                        }}
                      >− 收起字段</button>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}
      <div className="flow-exec-actions">
        {node.expand_target && (
          <button
            type="button"
            className="flow-expand-button"
            onClick={(event) => {
              event.stopPropagation();
              data.onToggleFn?.();
            }}
          >{data.expanded ? "− 收起" : "+ 展开"}</button>
        )}
        {data.eventChannelId && (
          <button
            type="button"
            className="flow-expand-button"
            onClick={(event) => {
              event.stopPropagation();
              data.onToggleConsumers?.();
            }}
          >{data.consumersOpen ? "− 收起消费方" : "+ 展开消费方"}</button>
        )}
        {data.eventChannelId && (
          <button
            type="button"
            className="flow-inline-link"
            onClick={(event) => {
              event.stopPropagation();
              data.onOpenTopology?.();
            }}
          >拓扑 ↗</button>
        )}
        {table && (
          <button
            type="button"
            className="flow-inline-link"
            onClick={(event) => {
              event.stopPropagation();
              data.onOpenTable?.();
            }}
          >{table} ↗</button>
        )}
        {data.exceptions.length > 0 && <span className="flow-exception-hint">{data.exceptions.join(" / ")}</span>}
      </div>
    </div>
  );
}

interface InlineDtoFieldsProps {
  dtoId: string;
  path: string[];
  depth: number;
  types: ReadonlyMap<string, ContractTypeRef>;
  expandedNestedKeys: ReadonlySet<string>;
  rootRowKey: string;
  onToggleNested(key: string): void;
}

/** 原位字段表：第 1 层紧跟参数行，仅引用子 DTO 的字段出现第 2 层按钮。 */
export function InlineDtoFields({
  dtoId,
  path,
  depth,
  types,
  expandedNestedKeys,
  rootRowKey,
  onToggleNested,
}: InlineDtoFieldsProps) {
  const fields = dtoFieldsFor(dtoId, types);
  if (fields.rows.length === 0) {
    return <div className="flow-dto-empty">没有可用的字段摘要。</div>;
  }
  return (
    <>
      {fields.rows.map((row) => {
        const childPath = row.child ? [...path, row.child.id] : null;
        const nestedKey = childPath ? `${rootRowKey}::${dtoPathKey(childPath)}` : null;
        const open = nestedKey !== null && expandedNestedKeys.has(nestedKey);
        const childType = row.child ? types.get(row.child.id) : undefined;
        return (
          <div key={`${row.index}:${row.name}`} className={`field-row${depth > 1 ? " field-row-nested" : ""}`}>
            <span className="field-name">{row.name}:</span>
            <div className="field-type-wrap">
              <span className="field-type">{row.detail ?? "未标注类型"}</span>
              {row.child && childPath && nestedKey && depth < 2 && (
                <button
                  type="button"
                  className="nested-btn"
                  aria-expanded={open}
                  onClick={(event) => {
                    event.stopPropagation();
                    onToggleNested(nestedKey);
                  }}
                >{open ? "▾" : "▸"} {row.child.label}</button>
              )}
              {row.child && depth >= 2 && <span className="flow-dto-depth-mark">嵌套上限</span>}
            </div>
            {row.child && childPath && nestedKey && open && depth < 2 && (
              <div className="nested-subtable">
                <div className="nested-subhead">
                  <span>{row.child.label}</span>
                  <span>{childType ? `${contractTypeKindLabel(childType)} · 第 2 层字段` : "第 2 层字段"}</span>
                </div>
                <InlineDtoFields
                  dtoId={row.child.id}
                  path={childPath}
                  depth={depth + 1}
                  types={types}
                  expandedNestedKeys={expandedNestedKeys}
                  rootRowKey={rootRowKey}
                  onToggleNested={onToggleNested}
                />
              </div>
            )}
          </div>
        );
      })}
      {fields.truncated && <div className="flow-dto-empty">字段较多，仅展示摘要中保留的前部字段。</div>}
    </>
  );
}

function ConsumerCard({ data, selected }: NodeProps<Node<ConsumerData, "flowConsumer">>) {
  return (
    <div className={`flow-consumer-card${selected ? " selected" : ""}`}>
      <DirectedHandles />
      <div className="flow-exec-card-top"><span className="flow-exec-kind">事件消费方</span></div>
      <strong>{data.label}</strong>
      <small>{shortPath(data.file, 28)}:{data.line}</small>
    </div>
  );
}

function TxBox({ data }: NodeProps<Node<TxBoxData, "flowTxBox">>) {
  return (
    <div className="flow-tx-box" aria-label="事务范围">
      <span className="flow-tx-box-label">{data.label} · {data.count} 步</span>
    </div>
  );
}

/** 展开函数的真实入口节点：独占函数体分组头位置，且是唯一的函数级收起入口。 */
function FunctionHeaderCard({ data, selected }: NodeProps<Node<FunctionHeaderData, "flowFunctionHeader">>) {
  const location = `${shortPath(data.node.file, 30)}:${data.node.line}`;
  return (
    <div
      className={`flow-expanded-header-card${selected ? " selected" : ""}`}
      style={{ width: STEP_WIDTH, minHeight: EXPANDED_HEADER_HEIGHT }}
      data-expanded-function={data.fnId}
    >
      <DirectedHandles />
      <div className="flow-exec-card-top">
        <span className="flow-expanded-header-kind">已展开函数</span>
        <span className="flow-expanded-badge flow-expanded-header-badge">{data.bodyStepCount} 步</span>
      </div>
      <strong title={data.fnId}>{data.label}</strong>
      <small title={data.callerLabel ? `由 ${data.callerLabel} 调用 · ${location}` : location}>
        {data.callerLabel ? `由 ${data.callerLabel} 调用 · ${location}` : location}
      </small>
      <div className="flow-exec-actions">
        <button
          type="button"
          className="flow-expand-button active"
          title={`收起已展开函数 ${data.fnId}`}
          onClick={(event) => {
            event.stopPropagation();
            data.onCollapse();
          }}
        >− 收起函数</button>
      </div>
    </div>
  );
}

const NODE_TYPES = {
  flowStep: StepCard,
  flowFunctionHeader: FunctionHeaderCard,
  flowConsumer: ConsumerCard,
  flowTxBox: TxBox,
};
const EDGE_TYPES = { elk: ElkOrthogonalEdge };

function eventChannelForNode(node: BusinessFlowView["icfg_nodes"][number], events: EventsView | null | undefined): string | null {
  if (!events) return null;
  const emitted = (node.effects ?? []).find((effect) => effect.kind === "event_emit");
  if (!emitted) return null;
  const resource = emitted.resource;
  const channel = events.channels.find((item) => (
    item.id === resource || item.topic === resource || resource.endsWith(item.topic) || resource.endsWith(`:${item.topic}`)
  ));
  return channel?.id ?? null;
}

/**
 * DTO 行展开只在卡片内向下增长（最大约 264px）。布局时只给带可展开 DTO 的节点套一层
 * 透明预留容器：容器底部留出展开高度，卡片本身仍贴在容器顶部、边仍接在卡片真实边界。
 * 这样只局部撑开真正需要的邻居，不会让整张图所有节点间距一起膨胀。
 */
const CONTRACT_RESERVE_PREFIX = "flow-contract-reserve:";
const CONTRACT_LIST_MAX_HEIGHT = 240;
const CONTRACT_NODE_HEIGHT = 92;

function contractReserveId(nodeId: string): string {
  return `${CONTRACT_RESERVE_PREFIX}${nodeId}`;
}

function flowLayoutOptions(direction: "RIGHT" | "DOWN"): Record<string, string> {
  return {
    ...BUSINESS_LAYOUT_OPTIONS,
    "elk.direction": direction,
    "elk.layered.spacing.nodeNodeBetweenLayers": "84",
    "elk.spacing.nodeNode": "32",
    "elk.padding": "[top=28,left=28,bottom=28,right=28]",
  };
}

/**
 * 按节点实际契约内容估算展开后的最大增量，只预留真正需要的本地净空。
 * 基础卡片固定 chrome（标题/位置/契约区标签/操作行）约 117px；字段列表上限 240px。
 * 每个 DTO 行按“行本身 + 第 1 层字段 + 可下钻第 2 层字段”保守估算，避免给无关节点撑间距。
 */
function contractReserveFor(node: FlowExecutionNode): number {
  if (node.type !== "flowStep") return 0;
  const rows = node.data.contractRows;
  if (!rows.some((row) => row.expandable)) return 0;
  let estimatedList = rows.length * 26;
  for (const row of rows) {
    if (!row.expandable || !row.dtoId) continue;
    const fields = dtoFieldsFor(row.dtoId, node.data.contractTypes);
    estimatedList += 24 + fields.rows.length * 24;
    for (const field of fields.rows) {
      if (!field.child) continue;
      const nested = dtoFieldsFor(field.child.id, node.data.contractTypes);
      estimatedList += 24 + nested.rows.length * 24;
    }
  }
  const listMax = Math.min(CONTRACT_LIST_MAX_HEIGHT, estimatedList);
  const effects = node.data.node.effects?.length ?? 0;
  const effectsChrome = effects > 0 ? Math.min(40, 14 + Math.min(3, effects) * 10) : 0;
  const maxCardHeight = 117 + listMax + effectsChrome;
  return Math.max(0, Math.ceil(maxCardHeight - CONTRACT_NODE_HEIGHT + 12));
}

function elkNodeFor(node: FlowExecutionNode): ElkNode {
  const width = node.width ?? STEP_WIDTH;
  const height = node.height ?? STEP_HEIGHT;
  const reserve = contractReserveFor(node);
  if (reserve <= 0) return { id: node.id, width, height };
  return {
    id: contractReserveId(node.id),
    layoutOptions: {
      "elk.padding": `[top=0,left=0,bottom=${reserve},right=0]`,
    },
    children: [{ id: node.id, width, height }],
  };
}

/** 把透明预留容器里的节点坐标还原到所属真实容器（根画布或事务框）。 */
function resolvedLayoutPosition(
  nodeId: string,
  positions: Readonly<Record<string, LayoutPosition>>,
): LayoutPosition | undefined {
  const own = positions[nodeId];
  if (!own) return undefined;
  let x = own.x;
  let y = own.y;
  let parent = own.parent;
  let renderedParent = parent && !parent.startsWith(CONTRACT_RESERVE_PREFIX) ? parent : undefined;
  while (parent && parent.startsWith(CONTRACT_RESERVE_PREFIX)) {
    const wrapper = positions[parent];
    if (!wrapper) break;
    x += wrapper.x;
    y += wrapper.y;
    parent = wrapper.parent;
    if (parent && !parent.startsWith(CONTRACT_RESERVE_PREFIX)) renderedParent = parent;
  }
  return {
    x,
    y,
    width: own.width,
    height: own.height,
    ...(renderedParent ? { parent: renderedParent } : {}),
  };
}

function txContainerId(scope: string): string {
  return `flow-tx:${scope}`;
}

/**
 * L3 单入口全貌图：执行主干（默认折叠跨函数调用）+ 原地按函数展开 + 卡片内逐行契约
 * + 事件消费方展开 + 同事务作用域虚线框。所有事实来自同一代三投影。
 */
export function FlowExecutionCanvas({
  view,
  entryId,
  contracts,
  events,
  recipe,
  expandedFns,
  outcomeId = null,
  generationKey = "static",
  onUnlockOutcome,
  onToggleFn,
  onInspect,
  onEvidence,
  onOpenEntry,
  onOpenDataTable,
  onOpenTopology,
}: FlowExecutionCanvasProps) {
  const { direction, toggleDirection } = useGraphDirection("DOWN");
  const [expandedRows, setExpandedRows] = useState<Set<string>>(() => new Set());
  const [expandedNested, setExpandedNested] = useState<Set<string>>(() => new Set());
  const [openConsumers, setOpenConsumers] = useState<Set<string>>(() => new Set());
  const expansionVersion = useSyncExternalStore(
    subscribeFlowPortExpansion,
    getFlowPortExpansionVersion,
    getFlowPortExpansionVersion,
  );
  useEffect(() => {
    setExpandedRows(new Set());
    setExpandedNested(new Set());
    setOpenConsumers(new Set());
  }, [entryId, view.entry?.id, generationKey]);
  useEffect(() => {
    if (!onUnlockOutcome) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onUnlockOutcome();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onUnlockOutcome]);
  const expandedSet = useMemo(() => new Set(expandedFns), [expandedFns]);
  const expandedKey = expandedFns.join("\u0000");
  const expandedLabels = useMemo(() => {
    const labels = new Map<string, string>();
    for (const id of expandedFns) labels.set(id, flowFunctionName(id) ?? id);
    return labels;
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [expandedKey]);
  const baseVisibleNodes = useMemo(
    () => view.icfg_nodes.filter((node) => recipe.flowShowPure || !node.folded_pure),
    [recipe.flowShowPure, view.icfg_nodes],
  );
  const baseVisibleIds = useMemo(
    () => new Set(baseVisibleNodes.map((node) => node.id)),
    [baseVisibleNodes],
  );
  const flowProjection = useMemo(
    () => projectVisibleFlowEdges(view.icfg_nodes, view.icfg_edges, baseVisibleIds),
    [baseVisibleIds, view.icfg_edges, view.icfg_nodes],
  );
  const visibleBase = useMemo(
    () => baseVisibleNodes.filter((node) => !flowProjection.collapsedCallSiteIds.has(node.id)),
    [baseVisibleNodes, flowProjection.collapsedCallSiteIds],
  );
  const endpoint = useMemo(() => {
    if (!contracts) return null;
    const id = entryId || view.entry?.id;
    return contracts.endpoints.find((item) => item.id === id) ?? null;
  }, [contracts, entryId, view.entry?.id]);
  const typesById = useMemo(
    () => (endpoint ? referencedTypesById(endpoint) : new Map<string, ContractTypeRef>()),
    [endpoint],
  );
  const structures = useMemo<PortStructure[]>(
    () => (endpoint ? portStructuresFor(endpoint, view) : []),
    [endpoint, view],
  );
  const structureSignature = structures.map((structure) => structure.id).join("|");

  useEffect(() => {
    if (flowPortExpansionAll()) {
      const keys: string[] = [];
      for (const node of visibleBase) {
        const kind = contractKindForNode(node, structures);
        if (!kind) continue;
        keys.push(...expandableContractRowKeysFor(
          structures.filter((structure) => structure.kind === kind),
          typesById,
          node.id,
        ));
      }
      setExpandedRows(new Set(keys));
    } else {
      setExpandedRows(new Set());
    }
    setExpandedNested(new Set());
    // 仅响应全局展开动作、入口切换与可展开行集合本身变化。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [expansionVersion, entryId, structureSignature]);

  const toggleContractRow = (key: string) => {
    setExpandedRows((previous) => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const toggleNestedRow = (key: string) => {
    setExpandedNested((previous) => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const activeOutcome = useMemo(
    () => (outcomeId ? view.outcomes.find((outcome) => outcome.id === outcomeId) ?? null : null),
    [outcomeId, view.outcomes],
  );
  const highlightedNodes = useMemo(
    () => (activeOutcome ? outcomeHighlightNodes(activeOutcome, visibleBase) : null),
    [activeOutcome, visibleBase],
  );

  const baseNodes = useMemo<FlowExecutionNode[]>(() => {
    const result: FlowExecutionNode[] = [];
    const showHttpStatus = view.entry?.entry_kind === "http_endpoint";
    const entryHandlerName = flowFunctionName(view.pipeline.handler_ids[0]);
    const routeView = view.entry && routeEntryKind(view.entry.entry_kind) ? view.entry : null;
    const routeTitle = routeView
      ? routeEndpointTitle(routeView.id) ?? ((routeView.label ?? "").trim() || null)
      : null;
    const primaryHandlerId = view.pipeline.handler_ids[0] ?? null;
    const rootFunctionIds = new Set(
      [view.entry?.id, primaryHandlerId].filter((id): id is string => Boolean(id)),
    );
    const nodeById = new Map(view.icfg_nodes.map((node) => [node.id, node]));
    // 入口归属只认真实 ICFG Call 边；多个不同调用者时不冒充唯一调用方。
    const callerFunctionsFor = (fnId: string): Set<string> => {
      const callers = new Set<string>();
      for (const edge of view.icfg_edges) {
        const dst = nodeById.get(edge.dst);
        if (!dst || dst.fn_id !== fnId || dst.kind !== "entry") continue;
        const src = nodeById.get(edge.src);
        if (src?.fn_id && src.fn_id !== fnId) callers.add(src.fn_id);
      }
      return callers;
    };
    const entryNodes = visibleBase.filter((node) => node.kind === "entry");
    const hasSyntheticRouteEntry = entryNodes.some((node) => /^endpoint:(?:http|rpc|mcp):/.test(node.id));
    const rowsByKind: Record<PortStructureKind, InlineContractRow[]> = {
      inputs: inlineContractRowsFor(structures.filter((structure) => structure.kind === "inputs"), typesById),
      outputs: inlineContractRowsFor(structures.filter((structure) => structure.kind === "outputs"), typesById),
      errors: inlineContractRowsFor(structures.filter((structure) => structure.kind === "errors"), typesById),
    };
    for (const node of visibleBase) {
      if (
        node.kind === "entry"
        && node.fn_id
        && expandedSet.has(node.fn_id)
        && !rootFunctionIds.has(node.fn_id)
      ) {
        const fnId = node.fn_id;
        const callers = callerFunctionsFor(fnId);
        const caller = callers.size === 1 ? [...callers][0] : null;
        const bodyStepCount = visibleBase.filter((other) => (
          other.fn_id === fnId && other.id !== node.id && !other.expand_target
        )).length;
        result.push({
          id: node.id,
          type: "flowFunctionHeader",
          position: { x: 0, y: 0 },
          width: STEP_WIDTH,
          height: EXPANDED_HEADER_HEIGHT,
          data: {
            node,
            fnId,
            label: flowFunctionName(fnId) ?? node.label,
            callerLabel: caller ? flowFunctionName(caller) : null,
            bodyStepCount,
            onCollapse: () => onToggleFn(fnId),
            onInspect: () => onInspect(inspectorFromFlowNode(node)),
          },
        });
        continue;
      }
      const channelId = eventChannelForNode(node, events);
      const exceptions = stepExceptionTexts(node);
      const contractKind = contractKindForNode(node, structures);
      const contractRows = contractKind
        ? rowsByKind[contractKind].map((row) => ({ ...row, key: `${node.id}::${row.key}` }))
        : [];
      const hasOpenDto = contractRows.some((row) => row.expandable && expandedRows.has(row.key));
      const hasExpandableContract = contractRows.some((row) => row.expandable);
      const expandedOwnerId = node.fn_id
        && !node.expand_target
        && !rootFunctionIds.has(node.fn_id)
        && expandedSet.has(node.fn_id)
        ? node.fn_id
        : null;
      const expandedOwnerLabel = expandedOwnerId ? expandedLabels.get(expandedOwnerId) ?? flowFunctionName(expandedOwnerId) : null;
      const normalReturnIsRoot = node.kind === "normal_exit"
        && (!node.fn_id || rootFunctionIds.has(node.fn_id));
      const returnCallers = node.kind === "normal_exit" && !normalReturnIsRoot && node.fn_id
        ? callerFunctionsFor(node.fn_id)
        : null;
      const normalReturnCallerLabel = returnCallers?.size === 1
        ? flowFunctionName([...returnCallers][0])
        : null;
      // HTTP/RPC/MCP 入口统一用 METHOD /path 作主标题；若带调用端的视图把合成路由入口折叠掉，
      // 只剩 handler 入口卡时也由它承担路由标题，handler 名保留在副标题里。
      const routeEntry = node.kind === "entry" && routeView !== null && (
        /^endpoint:(?:http|rpc|mcp):/.test(node.id)
        || node.id === routeView.id
        || (!hasSyntheticRouteEntry && (
          (primaryHandlerId !== null && (node.fn_id === primaryHandlerId || node.id.startsWith(`${primaryHandlerId}#`)))
          || entryNodes.length === 1
        ))
      );
      result.push({
        id: node.id,
        type: "flowStep",
        position: { x: 0, y: 0 },
        width: STEP_WIDTH,
        height: STEP_HEIGHT,
        data: {
          node,
          expanded: node.expand_target ? expandedSet.has(node.expand_target) : false,
          isPureUtility: node.folded_pure === true,
          eventChannelId: channelId,
          consumersOpen: channelId ? openConsumers.has(node.id) : false,
          showHttpStatus,
          exceptions,
          contractLabel: contractKind ? STRUCTURE_KIND_LABELS[contractKind] : null,
          contractRows,
          contractTypes: typesById,
          openContractRows: expandedRows,
          expandedNestedKeys: expandedNested,
          hasOpenDto,
          expandedOwnerLabel,
          normalReturnIsRoot,
          normalReturnCallerLabel,
          routeEntry,
          routeTitle: routeEntry ? routeTitle : null,
          entryHandlerName: routeEntry ? entryHandlerName : null,
          outcomeState: null,
          ...(hasExpandableContract ? {
            onToggleContractRow: toggleContractRow,
            onToggleNestedRow: toggleNestedRow,
          } : {}),
          ...(node.expand_target ? { onToggleFn: () => onToggleFn(node.expand_target!) } : {}),
          ...(channelId ? {
            onToggleConsumers: () => setOpenConsumers((previous) => {
              const next = new Set(previous);
              if (next.has(node.id)) next.delete(node.id);
              else next.add(node.id);
              return next;
            }),
            onOpenTopology: () => onOpenTopology(channelId),
          } : {}),
          onOpenTable: () => {
            const table = (node.effects ?? []).find((effect) => effect.kind === "db_read" || effect.kind === "db_write")?.resource;
            if (table) onOpenDataTable(table);
          },
          onInspect: () => onInspect(inspectorFromFlowNode(node)),
        },
      });
    }
    for (const node of visibleBase) {
      if (!openConsumers.has(node.id)) continue;
      const channelId = eventChannelForNode(node, events);
      if (!channelId || !events) continue;
      const { consumers } = eventChannelParties(events, channelId);
      for (const consumer of consumers) {
        const consumerId = `flow-consumer:${node.id}:${consumer.id}`;
        result.push({
          id: consumerId,
          type: "flowConsumer",
          position: { x: 0, y: 0 },
          width: 228,
          height: 72,
          data: {
            label: consumer.label,
            file: consumer.file,
            line: consumer.line,
            onOpen: () => {
              onInspect(inspectorFromParty(consumer));
              onOpenEntry(consumer.id, { topic: channelId });
            },
          },
        });
      }
    }
    return result;
  }, [endpoint, events, expandedKey, expandedLabels, expandedNested, expandedRows, expandedSet, onInspect, onOpenDataTable, onOpenEntry, onOpenTopology, onToggleFn, openConsumers, structures, typesById, view, visibleBase]);

  const baseEdges = useMemo<Array<{ id: string; source: string; target: string; label?: string; kind?: string }>>(() => {
    const nodeIds = new Set(baseNodes.map((node) => node.id));
    const result: Array<{ id: string; source: string; target: string; label?: string; kind?: string }> = [];
    for (const edge of flowProjection.edges) {
      if (!nodeIds.has(edge.source) || !nodeIds.has(edge.target)) continue;
      result.push({
        id: edge.id,
        source: edge.source,
        target: edge.target,
        kind: edge.kind,
        ...(edge.label ? { label: edge.label } : {}),
      });
    }
    if (events && openConsumers.size > 0) {
      const links = eventsEdgeLinks(events);
      for (const node of visibleBase) {
        if (!openConsumers.has(node.id)) continue;
        const channelId = eventChannelForNode(node, events);
        if (!channelId) continue;
        for (const consumer of eventChannelParties(events, channelId).consumers) {
          const consumerId = `flow-consumer:${node.id}:${consumer.id}`;
          if (!nodeIds.has(consumerId)) continue;
          if (!links.some((link) => link.target === `${"sub:"}${consumer.id}` && link.source === channelId && link.edge.dst === consumer.id)) {
            const hasEdge = events.edges.some((edge) => (
              edge.relation === "subscribes_event" && edge.src === channelId && edge.dst === consumer.id
            ));
            if (!hasEdge) continue;
          }
          result.push({ id: `event:${node.id}->${consumerId}`, source: node.id, target: consumerId, label: "消费" });
        }
      }
    }
    return result;
  }, [baseNodes, events, flowProjection.edges, openConsumers, visibleBase]);

  const txGroups = useMemo(() => {
    const groups = new Map<string, Node<StepData, "flowStep">[]>();
    for (const node of baseNodes) {
      if (node.type !== "flowStep") continue;
      const scope = node.data.node.tx_scope;
      if (!scope) continue;
      const list = groups.get(scope) ?? [];
      list.push(node);
      groups.set(scope, list);
    }
    return groups;
  }, [baseNodes]);

  const elkGraph = useMemo<ElkNode | null>(() => {
    if (baseNodes.length === 0) return null;
    const grouped = new Set<string>();
    const containers: ElkNode[] = [...txGroups.entries()].map(([scope, members]) => {
      members.forEach((member) => grouped.add(member.id));
      return {
        id: txContainerId(scope),
        children: members.map(elkNodeFor),
        layoutOptions: {
          "elk.padding": "[top=44,left=22,bottom=24,right=22]",
          "elk.spacing.nodeNode": "28",
        },
      };
    });
    const loose: ElkNode[] = baseNodes
      .filter((node) => !grouped.has(node.id))
      .map(elkNodeFor);
    return {
      id: `flow-entry:${entryId || view.entry?.id || "unknown"}`,
      children: [...containers, ...loose],
      edges: baseEdges.map((edge) => ({ id: edge.id, sources: [edge.source], targets: [edge.target] })),
    };
  }, [baseEdges, baseNodes, entryId, txGroups, view.entry?.id]);
  const options = useMemo(() => flowLayoutOptions(direction), [direction]);
  const layout = useElkLayout(elkGraph, options);

  const layoutSeed = useMemo(
    () => [
      entryId,
      view.entry?.id ?? "",
      direction,
      generationKey,
      recipe.flowDepth,
      recipe.flowNodes,
      recipe.flowIncludeCallers ? "1" : "0",
      recipe.flowHideTests ? "1" : "0",
      recipe.filters.extracted_only ? "1" : "0",
      recipe.flowShowPure ? "1" : "0",
    ].join("|"),
    [
      direction,
      entryId,
      generationKey,
      recipe.filters.extracted_only,
      recipe.flowDepth,
      recipe.flowHideTests,
      recipe.flowIncludeCallers,
      recipe.flowNodes,
      recipe.flowShowPure,
      view.entry?.id,
    ],
  );

  /** 当前 ELK 原始结果；布局未就绪时为空，不触发卸载已有画布。 */
  const rawBackboneNodes = useMemo<FlowExecutionNode[]>(() => {
    if (layout.loading || layout.error) return [];
    const containers: FlowExecutionNode[] = [...txGroups.entries()].flatMap(([scope, members]) => {
      const position = layout.positions[txContainerId(scope)];
      if (!position) return [];
      return [{
        id: txContainerId(scope),
        type: "flowTxBox" as const,
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: { label: "事务范围", count: members.length },
        selectable: false,
        draggable: false,
        connectable: false,
        deletable: false,
        focusable: false,
        zIndex: -1,
      }];
    });
    const steps: FlowExecutionNode[] = baseNodes.flatMap((node) => {
      const position = resolvedLayoutPosition(node.id, layout.positions);
      if (!position) return [];
      const outcomeState = node.type === "flowStep" && highlightedNodes
        ? (highlightedNodes.has(node.id) ? "active" as const : "dimmed" as const)
        : null;
      const visualNode: FlowExecutionNode = node.type === "flowStep"
        ? { ...node, data: { ...node.data, outcomeState } }
        : node;
      const hasOpenDto = node.type === "flowStep" && node.data.hasOpenDto;
      return [{
        ...visualNode,
        position: { x: position.x, y: position.y },
        width: position.width ?? node.width,
        height: position.height ?? node.height,
        ...(hasOpenDto ? { zIndex: 40 } : {}),
        ...(position.parent ? { parentId: position.parent, extent: "parent" as const } : {}),
      }];
    });
    return [...containers, ...steps];
  }, [baseNodes, highlightedNodes, layout.error, layout.loading, layout.positions, txGroups]);

  const layoutSettled = !layout.loading && !layout.error && rawBackboneNodes.length > 0;
  const targetNodes = layoutSettled ? rawBackboneNodes : null;
  const animatedNodes = useAnimatedGraphNodes<FlowExecutionNode>(targetNodes, layoutSeed);
  const committedEdgesRef = useRef<Edge<RoutedEdgeData>[]>([]);
  const fitIdentityRef = useRef<{ seed: string; identity: string | null }>({ seed: "", identity: null });

  const entryFocusNodeId = useMemo(() => {
    const entry = view.entry?.id ?? entryId;
    return baseNodes.find((node) => node.id === entry)?.id
      ?? baseNodes.find((node) => (
        node.type === "flowStep"
        && node.data.node.kind === "entry"
        && node.data.node.fn_id === entry
      ))?.id
      ?? baseNodes.find((node) => node.type === "flowStep" && node.data.node.kind === "entry")?.id
      ?? null;
  }, [baseNodes, entryId, view.entry?.id]);

  // 展开状态下以及坐标缓动期间统一走动态正交回退：边端点跟随每帧节点坐标，
  // 不会出现“节点在滑动、旧 ELK 折线先跳到终点”的错位。收起完成后恢复原始路由。
  const dynamicRoutes = animatedNodes.animating || expandedFns.length > 0;
  const resolvedEdges = useMemo<Edge<RoutedEdgeData>[]>(() => {
    if (!layoutSettled || !targetNodes) return committedEdgesRef.current;
    const backboneEdges = baseEdges.flatMap((edge) => {
      const route = dynamicRoutes ? undefined : layout.edges[edge.id];
      const onOutcome = highlightedNodes !== null
        && highlightedNodes.has(edge.source)
        && highlightedNodes.has(edge.target);
      const baseStyle = edge.kind === "back_edge" || edge.label === "back_edge"
        ? { strokeDasharray: "5 4", stroke: "var(--edge-default)" }
        : edge.kind === "exception"
          ? { stroke: "var(--sem-risk)" }
          : null;
      const style = highlightedNodes !== null
        ? onOutcome
          ? { ...baseStyle, stroke: "var(--accent)", strokeWidth: 2.4, opacity: 1 }
          : { ...baseStyle, opacity: 0.16 }
        : baseStyle;
      return [{
        id: edge.id,
        type: "elk" as const,
        source: edge.source,
        target: edge.target,
        ...(edge.label ? { label: edge.label } : {}),
        data: { ...(route ? { route } : {}) },
        className: `flow-edge-${edge.kind ?? "structure"}${highlightedNodes !== null ? (onOutcome ? " outcome-edge-active" : " outcome-edge-dimmed") : ""}`,
        ...(style ? { style } : {}),
      }];
    });
    return backboneEdges;
  }, [baseEdges, dynamicRoutes, highlightedNodes, layout.edges, layoutSettled, targetNodes]);
  if (layoutSettled && targetNodes) committedEdgesRef.current = resolvedEdges;

  // 布局计算/后端展开回流期间继续显示上一帧画布；新布局就绪后节点坐标缓动过渡。
  const nodes = animatedNodes.nodes;
  const edges = resolvedEdges;
  const interaction = useInteractiveGraph<FlowExecutionNode, Edge<RoutedEdgeData>>(nodes, edges);
  if (layoutSettled && targetNodes && fitIdentityRef.current.seed !== layoutSeed) {
    fitIdentityRef.current = {
      seed: layoutSeed,
      identity: `${layoutSeed}:${layoutSignature(targetNodes)}`,
    };
  }
  // 展开/收起沿用入口首次适配身份，视口保持当前平移/缩放。
  const fitIdentity = layoutSettled && targetNodes && fitIdentityRef.current.seed === layoutSeed
    ? fitIdentityRef.current.identity
    : null;

  if (visibleBase.length === 0) {
    return (
      <div className="view-message flow-entry-empty">
        <strong>此入口在当前解析选项下没有可展示的执行节点。</strong>
        <span>可以在左栏「解析选项」中开启「显示辅助函数」或放宽过滤条件。</span>
      </div>
    );
  }

  const renderCanvasBody = () => {
    if (layout.error) {
      return <div className="view-message error">图布局失败：{layout.error}</div>;
    }
    if (nodes.length === 0) {
      return <div className="view-message"><span className="spinner" />正在布局执行全貌…</div>;
    }
    return (
        <GraphStage<FlowExecutionNode, Edge<RoutedEdgeData>>
          nodes={interaction.nodes}
          edges={interaction.edges}
          nodeTypes={NODE_TYPES}
          edgeTypes={EDGE_TYPES}
          interaction={interaction}
          onNodeClick={(graphNode) => {
            if (graphNode.type === "flowTxBox") return;
            const data = graphNode.data as StepData & ConsumerData & FunctionHeaderData;
            if (graphNode.type === "flowConsumer") {
              data.onOpen();
            } else if (graphNode.type === "flowFunctionHeader") {
              data.onInspect();
            } else if (graphNode.type === "flowStep") {
              data.onInspect?.();
            }
          }}
          onNodeDoubleClick={(graphNode) => {
            if (graphNode.type !== "flowStep") return;
            const data = graphNode.data as StepData;
            if (data.node.expand_target) {
              onToggleFn(data.node.expand_target);
            }
          }}
          onEdgeClick={(edge) => {
            const srcNode = visibleBase.find((node) => node.id === edge.source);
            const dstNode = visibleBase.find((node) => node.id === edge.target);
            onEvidence("执行流边证据", [{
              src: edge.source,
              dst: edge.target,
              relation: "calls",
              confidence: "EXTRACTED",
              ...(srcNode?.file ? { file: srcNode.file } : {}),
              line: srcNode?.line ?? dstNode?.line ?? 0,
            }]);
          }}
          onPaneClick={() => {
            interaction.clearSelection();
            onUnlockOutcome?.();
          }}
          legendTitle="单入口全貌图例"
          legendItems={[
            { swatch: "solid", color: "var(--accent)", label: "真实执行步骤 / 调用 / 分支" },
            { swatch: "dashed", color: "var(--accent)", label: "虚线圆角框：同一事务范围内的步骤" },
            { swatch: "dashed", color: "var(--edge-default)", label: "回边 / 循环（虚线）" },
            { swatch: "text", symbol: "结构", label: "入口 / 出口卡片底栏按需展开入参、返回与错误结构" },
          ]}
          layoutDirection={{ direction, onToggle: toggleDirection }}
          fitIdentity={fitIdentity}
          fitPadding={0.08}
          fitMinZoom={0.68}
          {...(direction === "DOWN" && entryFocusNodeId ? { fitFocusNodeId: entryFocusNodeId } : {})}
          miniMap={baseNodes.length > 6}
          miniMapLabel="单入口执行全貌缩略图"
          minZoom={0.2}
          maxZoom={1.8}
        />
    );
  };

  return (
    <div className="flow-execution-canvas" aria-label="单入口执行全貌图">
      {renderCanvasBody()}
    </div>
  );
}
