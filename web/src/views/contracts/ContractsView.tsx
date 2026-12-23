/**
 * 接口契约一等视图：L1 全景网格 ↔ L2 分组共享下游去重图 ↔ L3 单接口契约定义图。
 * 中栏只负责画布与上下文；目录、三层档案分别由自治左栏和右栏提供。
 */
import { useEffect, useMemo, useRef, type ReactNode } from "react";
import { type Edge, type Node, type NodeProps } from "@xyflow/react";
import type { ElkNode } from "elkjs/lib/elk-api";
import { contractParams } from "../../state/params";
import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractsView as ContractsProjection,
  DataClient,
  PathEdge,
} from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import type { LegendItem } from "../../components/base/CanvasLegend";
import { endpointPresentation, shortPath, type InspectorNode, nodeKindLabel } from "../../shared/ui";
import { DirectedHandles, GraphStage, type GraphStageInteraction } from "../../components/shell/GraphStage";
import {
  MetricsPopover,
  ViewContextPath,
  ViewShell,
  type ContextPathItem,
} from "../../components/shell/ViewShell";
import { layoutSignature, useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { useData } from "../../hooks/useData";
import { useElkLayout } from "../../layout/useElkLayout";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { BUSINESS_LAYOUT_OPTIONS } from "../../layout/businessGraph";
import type { GraphDirection } from "../../shared/graphDirection";
import type { ViewRecipe } from "../../state/recipe";
import {
  contractEndpointTitle,
  contractProtocolLabel,
  hasContractFilters,
  inspectorFromEndpoint,
} from "../../shared/contractsShared";
import {
  buildContractDefinitionModel,
  commonRoutePrefix,
  contractGroupContextLabel,
  contractDefinitionEdgePresentation,
  contractDigestLinkedChildLabels,
  contractDtoRoleLabel,
  contractEndpointDefinition,
  contractFlowCallerCallSite,
  contractFlowDigestCountText,
  contractFlowDigestView,
  contractFlowDtoSemantics,
  contractFlowEdgeId,
  contractFlowEdgeLabel,
  contractFlowEdgeLinks,
  contractFlowEdgeStyle,
  contractFlowLayoutGraph,
  contractFlowLayoutOptions,
  contractFlowNodeLocationText,
  contractFlowNodeRoleLabel,
  contractFlowRoleLabel,
  contractHealthText,
  contractMethodToken,
  endpointBadges,
  endpointIsDanger,
  groupBadges,
  inspectorFromFlowNode,
  pathEdgeFromFlowEdge,
  visibleContractEndpoints,
  type ContractBadge,
  type ContractDefinitionEdgePresentation,
  type ContractInputPort,
} from "./contractsDiagnostic";
import {
  buildContractOverview,
  recipeForContractEndpoint,
  recipeForContractGroup,
  recipeForContractOverview,
  type ContractOverviewGroup,
  type ContractOverviewModel,
} from "./contractsTopology";
import {
  buildContractGroupGraph,
  contractGroupConnectedIds,
  qualifiedContractFlowLabel,
  type ContractGroupConnectedIds,
  type ContractGroupGraphEdge,
  type ContractGroupGraphModel,
  type ContractGroupGraphNode,
} from "./contractsGroupGraph";

const elkEdgeTypes = { elk: ElkOrthogonalEdge };
const noopHover = (_id: string | null): void => {};
const noopPin = (_id: string, _kind: "endpoint" | "downstream"): void => {};
const noopInspect = (_node: InspectorNode): void => {};
const noopAction = (): void => {};

const CONTRACT_FLOW_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "text", symbol: "→", label: "调用方 → 契约端点 → 处理方 → 下游资源" },
  { swatch: "solid", color: "var(--sem-fn)", label: "发起调用 / 写表等下游副作用" },
  { swatch: "solid", color: "var(--sem-trait)", label: "路由绑定处理方" },
  { swatch: "solid", color: "var(--data-read)", label: "读取数据表" },
  { swatch: "dashed", color: "var(--edge-default)", label: "虚线 = 静态推断关系" },
  { swatch: "solid", color: "var(--sem-risk)", label: "红色 = 悬空调用（唯一告警）" },
];

/**
 * L3 单接口契约定义图的初始适配缩放下限（只影响初始 fit，不限制用户手动缩放或 Fit 按钮）。
 *
 * 真实 Halo `GET /apis/console/posts`（13 个真实节点：主卡 + 独立处理方 + DTO + 服务）经
 * 左入参 → 中主卡 → 右1 → 右2 分区布局（层距 84、节点距 32）后的真实 ELK bounds 见布局测试锁定值。
 * 1440×900（中栏 776×816、fitPadding=0.08）下完整适配所需缩放高于此下限（约 0.3x）；
 * 若下限仍为 0.4，fit 会被强制放大导致水平默认裁切。降至 0.3 后初始 fit 取完整适配值，
 * 全图/主卡签名默认可见，不偷偷裁切；`minZoom` 同步保持 0.3，L2 分组图继续 0.8。
 */
export const CONTRACT_DEFINITION_FIT_MIN_ZOOM = 0.3;

/**
 * L3 单接口契约定义图图例：左入参 → 中路由契约主卡 → 右1（上返回/错误 DTO · 下独立处理方）
 * → 右2（处理方连出的下游承诺）与聚合计数。
 */
const CONTRACT_DEFINITION_LEGEND_ITEMS: readonly LegendItem[] = [
  { swatch: "text", symbol: "→", label: "调用方 → 入参 DTO → 路由契约主卡 → 右1 返回/错误 DTO 与独立处理方 → 右2 下游承诺" },
  { swatch: "text", symbol: "◇", label: "数据契约：DTO / 枚举 / 表列直接列在卡内" },
  { swatch: "dashed", color: "var(--edge-default)", label: "HasField 字段嵌套（虚线，非告警）" },
  { swatch: "text", symbol: "×N", label: "聚合调用：同一关系只画一条边，×N 为真实行数" },
  { swatch: "solid", color: "var(--accent)", label: "入参 DTO 向右连入主卡；返回/错误/引用语义边（错误琥珀不红）" },
  { swatch: "solid", color: "var(--sem-risk)", label: "红色仅悬空调用 calls_endpoint（唯一告警）" },
];

function hasGroupSignal(group: ContractOverviewGroup["group"]): boolean {
  return Object.values(group.signal_counts).some((count) => count > 0);
}

/** L2 首选可见分组：主分组异常优先，其次多接口主分组；未解析桶不挤掉可读的多接口组。 */
export function preferredContractGroup(model: ContractOverviewModel): ContractOverviewGroup | null {
  const primarySignal = model.groups.find((item) => (
    item.group.label !== "未解析路由" && hasGroupSignal(item.group)
  ));
  const multiEndpoint = model.groups.find((item) => item.endpoints.length > 1);
  return primarySignal
    ?? multiEndpoint
    ?? model.groups.find((item) => hasGroupSignal(item.group))
    ?? model.groups[0]
    ?? null;
}

/**
 * 计算是否需要确定性切换当前 L2 分组；返回 null 表示保留现有 recipe（不清理仍有效的焦点）。
 */
export function contractGroupFallbackTarget(
  recipe: ViewRecipe,
  model: ContractOverviewModel | null,
  loading: boolean,
  knownMainGroupIds?: ReadonlySet<string>,
): string | null {
  if (loading || !model || recipe.contractDisplay !== "group") return null;
  if (recipe.contractGroup !== null && (
    model.groups.some(({ group }) => group.id === recipe.contractGroup)
    || knownMainGroupIds?.has(recipe.contractGroup)
  )) {
    return null;
  }
  return preferredContractGroup(model)?.group.id ?? null;
}

/** 当前组是否属于端点成员：优先 group_ids，无标记时按分组元数据回退匹配。 */
function endpointBelongsToGroup(
  endpoint: ContractEndpointCard,
  group: ContractOverviewGroup["group"],
): boolean {
  if ((endpoint.group_ids?.length ?? 0) > 0) return endpoint.group_ids!.includes(group.id);
  if (group.domain_id !== null && endpoint.domain_id === group.domain_id) return true;
  if (group.route_files.length > 0 && group.route_files.includes(endpoint.file)) return true;
  const isPathGroup = group.id.startsWith("contract-group:http:")
    || group.id.startsWith("contract-group:rpc:")
    || group.id.startsWith("contract-group:mcp:");
  return Boolean(isPathGroup && group.prefix && endpoint.path.startsWith(group.prefix));
}

/** 左栏/画布共用的前端搜索 + 协议 + 信号口径；补拉端点也必须经过同一过滤。 */
function filterContractEndpointsForRecipe(
  endpoints: readonly ContractEndpointCard[],
  recipe: ViewRecipe,
): ContractEndpointCard[] {
  return visibleContractEndpoints(endpoints, recipe.contractSearch).filter((endpoint) => {
    if (recipe.contractProtocols.length > 0 && !recipe.contractProtocols.includes(endpoint.protocol)) return false;
    switch (recipe.contractSignal) {
      case null:
        return true;
      case "dangling":
        return endpointIsDanger(endpoint);
      case "read_write":
        return endpoint.signals.read_method_has_write_effect !== null;
      case "overlap":
        return endpoint.signals.similar_endpoints.length > 0;
      case "cross_domain":
        return endpoint.signals.cross_domain_drift.length > 0;
      case "deprecated":
        return endpoint.deprecated;
      case "unused":
        return endpoint.signals.zero_in_repo_callers;
    }
  });
}

/** 主响应组元数据汇总不受截断影响：仅当目标组在 groups 中存在且主批次成员少于完整组总数时才需定向补拉。 */
export function incompleteContractGroupForFetch(
  data: ContractsProjection | null,
  recipe: ViewRecipe,
): ContractOverviewGroup["group"] | null {
  if (!data?.truncated || recipe.contractDisplay !== "group" || recipe.contractGroup === null) return null;
  const target = data.groups.find((group) => group.id === recipe.contractGroup) ?? null;
  if (!target) return null;
  const presentCount = data.endpoints.filter((endpoint) => endpointBelongsToGroup(endpoint, target)).length;
  return target.summary.total_endpoints > presentCount ? target : null;
}

/** 补拉 limit 取主预算与目标组真实端点数的较大者；total_endpoints 非有限正数时保留主预算。 */
export function contractSupplementLimit(paramsLimit: number, groupTotal: unknown): number {
  return typeof groupTotal === "number" && Number.isFinite(groupTotal) && groupTotal > 0
    ? Math.max(paramsLimit, groupTotal)
    : paramsLimit;
}

/** 补拉响应仍带 truncated，或目标组实际返回成员少于元数据声明总数。 */
export function groupSupplementStillTruncated(
  view: ContractsProjection,
  targetGroup: ContractOverviewGroup["group"],
): boolean {
  if (view.truncated) return true;
  const total = targetGroup.summary.total_endpoints;
  if (typeof total === "number" && Number.isFinite(total) && total > 0) {
    const returnedMembers = view.endpoints.filter((endpoint) => endpointBelongsToGroup(endpoint, targetGroup)).length;
    return returnedMembers < total;
  }
  return false;
}

interface GroupSupplementEnvelope {
  key: string;
  groupId: string;
  view: ContractsProjection | null;
  error: string | null;
}

/** 当前精确 L2 分组的派生展示数据：与画布同源同筛选，绝不回写主 projection。 */
export interface ContractL2DisplayPayload {
  group: ContractOverviewGroup["group"];
  endpoints: ContractEndpointCard[];
  contractSearch: string;
  contractProtocols: ViewRecipe["contractProtocols"];
  contractSignal: ViewRecipe["contractSignal"];
  status: "ready" | "loading" | "error";
  message: string | null;
}

/** L1 卡片可见短路径：保留目录父段 + 文件尾名以区分同目录文件；非路径组名原样，完整 label 仍放 title。 */
export function contractGroupCardShortLabel(label: string): string {
  const normalized = label.replace(/\\/g, "/");
  if (!normalized.includes("/")) return label;
  const parts = normalized.split("/").filter(Boolean);
  if (parts.length <= 2) return parts.join("/");
  return `${parts[parts.length - 2]}/${parts[parts.length - 1]}`;
}

/** 用可读节点名构造边证据标题，不把 `endpoint:...` / `file:...` 内部 ID 裸露给用户。 */
export function contractFlowEvidenceTitle(
  edge: ContractFlowEdge,
  nodes: readonly { id: string; label: string }[],
  presentationLabel?: string | null,
): string {
  const labels = new Map(nodes.map((node) => [node.id, qualifiedContractFlowLabel(node)] as const));
  const nameOf = (id: string): string => labels.get(id) ?? endpointPresentation(id).name;
  const label = typeof presentationLabel === "string" && presentationLabel.trim().length > 0
    ? presentationLabel
    : contractFlowEdgeLabel(edge);
  return `${label} · ${nameOf(edge.src)} → ${nameOf(edge.dst)}`;
}

function callerInspectorForEndpoint(
  endpoint: ContractEndpointCard,
  flowNode: ContractFlowNode,
): InspectorNode {
  const base = inspectorFromFlowNode(flowNode);
  const site = contractFlowCallerCallSite(endpoint, flowNode);
  if (!site) return { ...base, file: null, line: 0, end_line: 0 };
  return { ...base, file: site.file, line: site.line, end_line: site.line };
}

/** L3 卡片副行展示位置：caller 只用真实调用边 file:line；其余角色用节点定义位置。 */
export function contractFlowDisplayLocation(
  endpoint: ContractEndpointCard,
  flowNode: ContractFlowNode,
): string {
  return contractFlowNodeLocationText(endpoint, flowNode);
}

// ---------------------------------------------------------------------------
// L3 单接口契约定义图
// ---------------------------------------------------------------------------

type FlowNodeData = {
  flowNode: ContractFlowNode;
  endpoint: ContractEndpointCard;
  locationText?: string;
} & Record<string, unknown>;
type FlowGraphNode = Node<FlowNodeData, "contractFlowNode">;
type FlowEdgeData = {
  flowEdge: ContractFlowEdge;
  edgePresentation?: ContractDefinitionEdgePresentation;
} & RoutedEdgeData;
type FlowGraphEdge = Edge<FlowEdgeData>;

/** 主卡只展示真实异常/治理标签；中性重合信息不进卡片。 */
function contractDefinitionAlertBadges(endpoint: ContractEndpointCard): ContractBadge[] {
  return endpointBadges(endpoint).filter((badge) => (
    badge.tone === "danger" || badge.tone === "warn" || badge.tone === "muted"
  ));
}

function escapeRegExpLiteral(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** 在类型文本中强调真实子 DTO label（完整标识符匹配），不改变任何字符。 */
function LinkedTypeText({ text, labels }: { text: string; labels: readonly string[] }): ReactNode {
  const candidates = Array.from(new Set(labels.map((label) => label.trim()).filter(Boolean)))
    .sort((left, right) => right.length - left.length);
  if (!text || candidates.length === 0) return text;
  const ranges: Array<{ start: number; end: number }> = [];
  for (const label of candidates) {
    const pattern = new RegExp(escapeRegExpLiteral(label), "g");
    let match: RegExpExecArray | null;
    while ((match = pattern.exec(text)) !== null) {
      const start = match.index;
      const end = start + match[0].length;
      const before = start > 0 ? text[start - 1]! : "";
      const after = end < text.length ? text[end]! : "";
      if ((before && /[A-Za-z0-9_$]/.test(before)) || (after && /[A-Za-z0-9_$]/.test(after))) continue;
      ranges.push({ start, end });
    }
  }
  if (ranges.length === 0) return text;
  ranges.sort((left, right) => left.start - right.start || left.end - right.end);
  const merged: Array<{ start: number; end: number }> = [];
  for (const range of ranges) {
    const previous = merged[merged.length - 1];
    if (previous && range.start <= previous.end) {
      previous.end = Math.max(previous.end, range.end);
    } else {
      merged.push({ ...range });
    }
  }
  const parts: ReactNode[] = [];
  let cursor = 0;
  let key = 0;
  for (const range of merged) {
    if (range.start > cursor) parts.push(text.slice(cursor, range.start));
    parts.push(
      <span className="contract-schema-type-link" key={`type-link-${key++}`}>
        {text.slice(range.start, range.end)}
      </span>,
    );
    cursor = range.end;
  }
  if (cursor < text.length) parts.push(text.slice(cursor));
  return <>{parts}</>;
}

function ContractInputPortRow({ port, mode }: { port: ContractInputPort; mode: "request" | "injected" }) {
  const linked = port.linkedDtoLabels.length > 0;
  return (
    <li
      className={`contract-io-port is-${mode} extractor-${port.extractor}${linked ? " has-dto-link" : ""}`}
      data-extractor={port.extractor}
      data-binding={port.bindingName ?? ""}
      data-port-kind={mode}
      {...(linked ? { "data-linked-dto": port.linkedDtoLabels.join(",") } : {})}
    >
      <span className="contract-port-extractor" title={port.extractorLabel} aria-label={`提取方式 ${port.extractorLabel}`}>
        {port.extractorLabel}
      </span>
      <span className={`contract-port-binding${port.bindingName ? "" : " is-missing"}`}>
        {port.bindingName ?? "—"}
      </span>
      <span className="contract-port-arrow" aria-hidden="true">→</span>
      <span className="contract-port-type" title={port.rawType || port.typeText}>{port.typeText}</span>
    </li>
  );
}

function DefinitionCardBody({
  node,
  endpoint,
}: {
  node: ContractFlowNode;
  endpoint: ContractEndpointCard;
}) {
  const definition = contractEndpointDefinition(node, endpoint);
  const token = contractMethodToken(endpoint.protocol, endpoint.method);
  const badges = contractDefinitionAlertBadges(endpoint);
  return (
    <>
      <header className="contract-endpoint-head">
        <div className="contract-flow-role contract-endpoint-card-top">
          <span className={`contract-method-tag ${token.className}`}>{token.label}</span>
          <span className="contract-endpoint-role-label">
            <span className="contract-endpoint-eyebrow-zh">接口契约</span>
          </span>
          {badges.map((badge) => (
            <span
              key={badge.key}
              className={`contract-badge contract-endpoint-alert-badge tone-${badge.tone}`}
              title={badge.title}
            >{badge.label}</span>
          ))}
        </div>
        <strong className="contract-flow-title contract-endpoint-main-path" title={definition.path}>
          {definition.path}
        </strong>
        {definition.doc && <p className="contract-endpoint-doc">{definition.doc}</p>}
      </header>
      {definition.blocks.length === 0 ? (
        <div className="contract-flow-empty">{definition.emptyText}</div>
      ) : definition.blocks.map((block, blockIndex) => {
        return (
          <section
            className={`contract-handler-block${block.structured ? "" : " is-raw"}`}
            data-structured={block.structured ? "true" : "false"}
            key={`${blockIndex}:${block.raw}`}
          >
            {block.structured ? (
              <>
                <div className="contract-io-group is-input" data-io="input">
                  <div className="contract-io-heading">
                    <span className="contract-io-label">入参</span>
                  </div>
                  {block.inputPorts.length > 0 ? (
                    <ul className="contract-io-ports" aria-label="客户端入参端口">
                      {block.inputPorts.map((port, index) => (
                        <ContractInputPortRow key={`${port.raw}:${index}`} port={port} mode="request" />
                      ))}
                    </ul>
                  ) : (
                    <div className="contract-io-none">无入参</div>
                  )}
                </div>
                <div className="contract-io-outputs" data-io="output">
                  <div className="contract-output-row is-return">
                    <span className="contract-io-label">返回</span>
                    {block.success ? (
                      <div
                        className={`contract-output-port is-response${block.success.transport ? ` transport-${block.success.transport}` : ""}${block.success.linkedDtoLabels.length > 0 ? " has-dto-link" : ""}`}
                        data-transport={block.success.transport ?? "none"}
                        {...(block.success.linkedDtoLabels.length > 0
                          ? { "data-linked-dto": block.success.linkedDtoLabels.join(",") }
                          : {})}
                      >
                        {block.success.transportCode && (
                          <span
                            className="contract-port-extractor"
                            title={block.success.transportLabel ?? ""}
                            aria-label={`响应方式 ${block.success.transportLabel ?? block.success.transportCode}`}
                          >{block.success.transportCode}</span>
                        )}
                        <span className="contract-port-type" title={block.success.rawType}>{block.success.typeText}</span>
                      </div>
                    ) : (
                      <span className="contract-io-none">无返回</span>
                    )}
                  </div>
                  {block.error && (
                    <div className="contract-output-row is-error">
                      <span className="contract-io-label">错误</span>
                      <div
                        className={`contract-output-port is-error${block.error.linkedDtoLabels.length > 0 ? " has-dto-link" : ""}`}
                        {...(block.error.linkedDtoLabels.length > 0
                          ? { "data-linked-dto": block.error.linkedDtoLabels.join(",") }
                          : {})}
                      >
                        <span className="contract-port-type" title={block.error.raw}>{block.error.typeText}</span>
                      </div>
                    </div>
                  )}
                </div>
              </>
            ) : (
              <div className="contract-handler-raw">
                <div className="contract-io-heading">
                  <span className="contract-io-label">签名</span>
                </div>
                <code className="contract-raw-signature">{block.raw}</code>
              </div>
            )}
          </section>
        );
      })}
    </>
  );
}

function DigestFieldList({
  node,
  endpoint,
}: {
  node: ContractFlowNode;
  endpoint: ContractEndpointCard;
}) {
  const view = contractFlowDigestView(node);
  const isTable = node.role === "table";
  const isEnum = !isTable && node.kind === "enum";
  const linkedChildren = contractDigestLinkedChildLabels(node, endpoint.flow);
  return (
    <>
      {view.items.length === 0 ? (
        <div className="contract-flow-empty">{view.emptyText}</div>
      ) : isEnum ? (
        <ul className="contract-enum-variants" aria-label="枚举变体">
          {view.items.map((item) => (
            <li
              className={`contract-enum-variant${item.detail ? " has-payload" : ""}`}
              data-variant={item.name}
              key={`${item.index}:${item.name}`}
            >
              <span className="contract-enum-variant-name">{item.name}</span>
              {item.detail && (
                <span className="contract-enum-variant-payload">
                  <LinkedTypeText text={item.detail} labels={linkedChildren} />
                </span>
              )}
            </li>
          ))}
        </ul>
      ) : (
        <div className="contract-schema-table" role="table" aria-label={isTable ? "数据表列定义" : "字段定义"}>
          <div className="contract-schema-head" role="row">
            <span className="contract-schema-col-name" role="columnheader">{isTable ? "列名" : "字段"}</span>
            <span className="contract-schema-col-type" role="columnheader">类型</span>
          </div>
          {view.items.map((item) => (
            <div className="contract-schema-row" role="row" data-field={item.name} key={`${item.index}:${item.name}`}>
              <span className="contract-schema-name" role="cell">{item.name}</span>
              <span className="contract-schema-type" role="cell">
                {item.detail
                  ? <LinkedTypeText text={item.detail} labels={linkedChildren} />
                  : <span className="contract-schema-type-empty">—</span>}
              </span>
            </div>
          ))}
        </div>
      )}
      {view.notes.map((note) => (
        <div className="contract-flow-truncated" key={note}>{note}</div>
      ))}
    </>
  );
}

function FlowNodeCard({ data, selected }: NodeProps<FlowGraphNode>) {
  const node = data.flowNode;
  const endpoint = data.endpoint;
  const label = qualifiedContractFlowLabel(node);
  const location = data.locationText ?? contractFlowNodeLocationText(endpoint, node);
  if (node.role === "endpoint") {
    const dangling = endpointIsDanger(endpoint);
    const className = [
      "contract-flow-node",
      "role-endpoint",
      selected ? "selected" : "",
      dangling ? "is-dangling" : "",
      endpoint.deprecated ? "is-deprecated" : "",
    ].filter(Boolean).join(" ");
    return (
      <div className={className} aria-label={`接口契约 ${contractEndpointTitle(endpoint)}`}>
        <DirectedHandles />
        <DefinitionCardBody node={node} endpoint={endpoint} />
      </div>
    );
  }
  if (node.role === "dto" || node.role === "table") {
    const isTable = node.role === "table";
    const semantics = contractFlowDtoSemantics(node, endpoint);
    const countText = contractFlowDigestCountText(node, contractFlowDigestView(node));
    const className = [
      "contract-flow-node",
      `role-${node.role}`,
      isTable ? "" : `kind-${node.kind}`,
      !isTable ? `dto-role-${semantics.role}` : "",
      !isTable && semantics.isNested ? "is-nested" : "",
      selected ? "selected" : "",
    ].filter(Boolean).join(" ");
    return (
      <div
        className={className}
        data-kind={node.kind}
        {...(!isTable ? { "data-dto-role": semantics.role, "data-nested": semantics.isNested ? "true" : "false" } : {})}
      >
        <DirectedHandles />
        <header className="contract-digest-head">
          <div className="contract-flow-role contract-dto-badges">
            {isTable ? (
              <span className="contract-dto-role-badge dto-role-data">
                <span className="contract-dto-role-label">数据表</span>
              </span>
            ) : (
              <>
                <span className={`contract-dto-role-badge dto-role-${semantics.role}`}>
                  <span className="contract-dto-role-label">{contractDtoRoleLabel(semantics.role)}</span>
                </span>
                <span className={`contract-kind-badge kind-${node.kind}`}>{nodeKindLabel(node.kind)}</span>
                {semantics.isNested && <span className="contract-nested-badge">嵌套</span>}
              </>
            )}
            {countText && <span className="contract-dto-count">{countText}</span>}
          </div>
          <strong className="contract-flow-title contract-digest-name" title={label}>{label}</strong>
        </header>
        <DigestFieldList node={node} endpoint={endpoint} />
      </div>
    );
  }
  const isTestCaller = node.role === "caller" && node.is_test === true;
  const className = [
    "contract-flow-node",
    `role-${node.role}`,
    isTestCaller ? "is-test-caller" : "",
    selected ? "selected" : "",
  ].filter(Boolean).join(" ");
  return (
    <div className={className}>
      <DirectedHandles />
      <div className="contract-flow-role">
        <span className={`contract-node-role-label${isTestCaller ? " is-test" : ""}`}>
          {contractFlowNodeRoleLabel(node)}
        </span>
      </div>
      <strong className="contract-flow-title" title={label}>{label}</strong>
      <small className="contract-flow-sub" title={location}>{location}</small>
    </div>
  );
}

const flowNodeTypes = { contractFlowNode: FlowNodeCard };

interface LocalFlowPanelProps {
  endpoint: ContractEndpointCard;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

function ContractLocalFlowPanel({ endpoint, onNode, onEdge }: LocalFlowPanelProps) {
  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const dangling = endpointIsDanger(endpoint);
  const model = useMemo(() => buildContractDefinitionModel(endpoint), [endpoint]);
  const flowGraph = useMemo(() => contractFlowLayoutGraph(model.flow, endpoint), [endpoint, model]);
  const options = useMemo(() => contractFlowLayoutOptions(direction), [direction]);
  const layout = useElkLayout(flowGraph, options);
  const display = model.display;
  const flowNodeIds = useMemo(() => new Set(display.nodes.map((node) => node.id)), [display.nodes]);
  const baseNodes = useMemo<FlowGraphNode[]>(() => {
    if (layout.loading || layout.error) return [];
    return display.nodes.flatMap((flowNode) => {
      const position = layout.positions[flowNode.id];
      return position ? [{
        id: flowNode.id,
        type: "contractFlowNode" as const,
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: {
          flowNode,
          endpoint,
          locationText: contractFlowDisplayLocation(endpoint, flowNode),
        },
      }] : [];
    });
  }, [display, endpoint, layout.error, layout.loading, layout.positions]);
  const baseEdges = useMemo<FlowGraphEdge[]>(() => {
    if (layout.loading || layout.error) return [];
    return display.edges.flatMap((flowEdge, index) => {
      if (!flowNodeIds.has(flowEdge.src) || !flowNodeIds.has(flowEdge.dst)) return [];
      const id = contractFlowEdgeId(flowEdge, index);
      const route = layout.edges[id];
      const danglingCall = dangling && flowEdge.relation === "calls_endpoint";
      const presentation = contractDefinitionEdgePresentation(flowEdge, endpoint, display.nodes);
      const labelClass = [
        "contract-flow-edge-label",
        danglingCall ? "is-dangling" : "",
        flowEdge.relation === "has_field" ? "is-has-field" : "",
        presentation.kind === "has_field" && presentation.fieldName ? "has-field-named" : "",
        flowEdge.contract_role ? `role-edge-${flowEdge.contract_role}` : "",
        presentation.kind !== "other" ? `sem-${presentation.kind}` : "",
      ].filter(Boolean).join(" ");
      const edgeClass = [
        "contract-flow-edge",
        danglingCall ? "is-dangling" : "",
        flowEdge.relation === "has_field" ? "is-has-field" : "",
      ].filter(Boolean).join(" ");
      return [{
        id,
        type: "elk" as const,
        source: flowEdge.src,
        target: flowEdge.dst,
        label: presentation.label,
        className: edgeClass,
        data: {
          flowEdge,
          edgePresentation: presentation,
          labelClass,
          ...(route ? { route } : {}),
        },
        style: contractFlowEdgeStyle(flowEdge, dangling),
      }];
    });
  }, [dangling, display, endpoint, flowNodeIds, layout.edges, layout.error, layout.loading]);
  // L3 是单接口定义地图：选中/悬停只描边焦点与直接连边，其余契约卡与 DTO 保持全亮，方便对照源码。
  const interaction = useInteractiveGraph<FlowGraphNode, FlowGraphEdge>(baseNodes, baseEdges, null, { softNodeFocus: true });
  const fitIdentity = useMemo(
    () => baseNodes.length > 0 ? `contracts-endpoint:${endpoint.id}:${direction}:${layoutSignature(baseNodes)}` : null,
    [baseNodes, direction, endpoint.id],
  );
  return (
    <div className="contracts-local-graph" aria-label="单接口契约定义图">
      <div className="contract-local-graph-canvas">
        {flowGraph === null ? (
          <div className="view-message">当前端点没有可绘制的契约定义节点。</div>
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局单接口契约定义图…</div>
        ) : layout.error ? (
          <div className="view-message error">单接口契约定义图布局失败：{layout.error}</div>
        ) : (
          <GraphStage<FlowGraphNode, FlowGraphEdge>
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={flowNodeTypes}
            edgeTypes={elkEdgeTypes}
            interaction={interaction}
            onNodeClick={(node) => {
              const flowNode = node.data.flowNode;
              if (flowNode.role === "endpoint") {
                onNode(inspectorFromEndpoint(endpoint));
                return;
              }
              if (flowNode.role === "caller") {
                onNode(callerInspectorForEndpoint(endpoint, flowNode));
                return;
              }
              onNode(inspectorFromFlowNode({ ...flowNode, label: qualifiedContractFlowLabel(flowNode) }));
            }}
            onEdgeClick={(edge) => {
              const flowEdge = edge.data?.flowEdge;
              if (flowEdge) {
                const presentation = contractDefinitionEdgePresentation(flowEdge, endpoint, display.nodes);
                onEdge(
                  contractFlowEvidenceTitle(flowEdge, display.nodes, presentation.label),
                  contractFlowEdgeLinks(flowEdge),
                );
              }
            }}
            legendTitle="单接口契约定义图例"
            legendItems={CONTRACT_DEFINITION_LEGEND_ITEMS}
            layoutDirection={{ direction, onToggle: toggleDirection }}
            fitIdentity={fitIdentity}
            fitPadding={0.08}
            fitMinZoom={CONTRACT_DEFINITION_FIT_MIN_ZOOM}
            miniMap={display.nodes.length > 12}
            miniMapLabel="单接口契约定义图缩略图"
            minZoom={0.3}
            maxZoom={1.8}
          />
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// L1 响应式全景网格
// ---------------------------------------------------------------------------

interface OverviewStageProps {
  model: ContractOverviewModel;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

function ContractOverviewStage({ model, recipe, onRecipe }: OverviewStageProps) {
  return (
    <div className="contracts-overview" aria-label="契约全景分组网格">
      <div className="contract-coupling-strip" aria-label="模块耦合总览">
        <div className="contract-coupling-segment"><span>调用方模块</span><strong>{model.clientModuleCount} 模块 · {model.clientEndpointCount} 端点</strong></div>
        <span className="contract-coupling-arrow" aria-hidden="true">──▶</span>
        <div className="contract-coupling-segment is-current"><span>当前筛选契约集合</span><strong>{model.groups.length} 组 · {model.endpointCount} 端点</strong></div>
        <span className="contract-coupling-arrow" aria-hidden="true">──▶</span>
        <div className="contract-coupling-segment"><span>处理方模块</span><strong>{model.serverModuleCount} 模块 · {model.serverEndpointCount} 端点</strong></div>
      </div>
      {model.clusters.length === 0 ? (
        <div className="view-message">当前可见端点未归入任何契约分组。</div>
      ) : (
        <div className="contract-overview-clusters">
          {model.clusters.map((cluster) => (
            <section className="contract-overview-cluster" key={cluster.id} aria-label={cluster.label}>
              <h2>{cluster.label}<span className="tabular">{cluster.groups.length}</span></h2>
              <div className="contract-overview-grid">
                {cluster.groups.map(({ group, endpoints, downstreamServiceCount }) => {
                  const badges = groupBadges(group);
                  const connected = group.summary.connected_count;
                  return (
                    <button
                      type="button"
                      className={`contract-group-card${group.signal_counts.dangling > 0 ? " has-dangling" : ""}`}
                      key={group.id}
                      onClick={() => onRecipe(recipeForContractGroup(recipe, group.id))}
                    >
                      <span className="contract-group-card-top">
                        <span className={`contract-protocol protocol-${group.protocol ?? "mixed"}`}>
                          {group.protocol ? contractProtocolLabel(group.protocol) : "混合协议"}
                        </span>
                        <span className="tabular">{endpoints.length} 端点</span>
                      </span>
                      <strong title={group.label}>{contractGroupCardShortLabel(group.label)}</strong>
                      <small>{downstreamServiceCount} 个去重下游服务</small>
                      <span className="contract-group-card-badges">
                        {badges.map((badge) => <span key={badge.key} className={`contract-badge tone-${badge.tone}`}>{badge.label}</span>)}
                        {connected > 0 && <span className="contract-badge tone-good">已连通 {connected}</span>}
                      </span>
                    </button>
                  );
                })}
              </div>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// L2 分组共享下游去重图
// ---------------------------------------------------------------------------

type GroupNodeData = {
  node: ContractGroupGraphNode;
  /** 组内公共 URL 前缀折叠后的简洁路径；仅接口卡使用。 */
  shortPath?: string;
  onHover(id: string | null): void;
} & Record<string, unknown>;
type GroupGraphNode = Node<GroupNodeData, "contractGroupNode">;
type GroupEdgeData = { groupEdge: ContractGroupGraphEdge } & RoutedEdgeData;
type GroupGraphEdge = Edge<GroupEdgeData>;

const INTERNAL_FOCUS_CLASSES = new Set([
  "dimmed-node",
  "dimmed-edge",
  "focus-node",
  "focus-neighbor",
  "incoming-edge",
  "outgoing-edge",
  "focused-edge",
  "is-flowing",
]);

function externalClassNames(className: string | undefined): string {
  return (className ?? "")
    .split(/\s+/)
    .filter((token) => token !== "" && !INTERNAL_FOCUS_CLASSES.has(token))
    .join(" ");
}

/** 卡片右上角只取需要关注的异常/治理标签；info 重合与中性事实不占位。 */
export function contractGroupCardAlertBadge(endpoint: ContractEndpointCard): ContractBadge | null {
  return endpointBadges(endpoint).find((badge) => (
    badge.tone === "danger" || badge.tone === "warn" || badge.tone === "muted"
  )) ?? null;
}

/** hover 优先临时预览，离开回落 pinned；二者都不在当前模型时视为无焦点全亮。 */
export function contractGroupActiveFocusId(
  model: Pick<ContractGroupGraphModel, "nodes">,
  hoverNodeId: string | null,
  pinnedNodeId: string | null,
): string | null {
  const candidate = hoverNodeId ?? pinnedNodeId;
  if (candidate === null) return null;
  return model.nodes.some((node) => node.id === candidate) ? candidate : null;
}

export function contractPinnedNodeMissingFromGroup(
  pinnedNodeId: string | null,
  model: Pick<ContractGroupGraphModel, "nodes">,
  state: { display: ViewRecipe["contractDisplay"]; loading: boolean; hasGroup: boolean },
): boolean {
  return pinnedNodeId !== null
    && state.display === "group"
    && state.hasGroup
    && !state.loading
    && !model.nodes.some((node) => node.id === pinnedNodeId);
}

function isContractEditableTarget(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  if (!element || typeof element.closest !== "function") return false;
  if (element.closest("input, textarea, select")) return true;
  if (element.isContentEditable) return true;
  const editableHost = element.closest("[contenteditable]");
  return editableHost !== null && editableHost.getAttribute("contenteditable") !== "false";
}

/** L2 Esc 解锁：仅在有 pin/hover 且非输入控件时清内部选择、hover 与 pin。返回是否已处理。 */
export function handleContractGroupEscapeKey(
  event: Pick<KeyboardEvent, "key" | "target" | "defaultPrevented" | "preventDefault">,
  context: {
    hasActivePinOrHover: boolean;
    clearSelection(): void;
    onHoverNode(id: string | null): void;
    onClearPinnedNode(): void;
  },
): boolean {
  if (event.key !== "Escape" || event.defaultPrevented || !context.hasActivePinOrHover) return false;
  if (isContractEditableTarget(event.target)) return false;
  event.preventDefault();
  context.clearSelection();
  context.onHoverNode(null);
  context.onClearPinnedNode();
  return true;
}

function GroupNodeCard({ data, selected }: NodeProps<GroupGraphNode>) {
  const node = data.node;
  if (node.endpoint) {
    const endpoint = node.endpoint;
    const token = contractMethodToken(endpoint.protocol, endpoint.method);
    const badge = contractGroupCardAlertBadge(endpoint);
    return (
      <div
        className={`contract-flow-node contract-group-node contract-endpoint-node role-${node.role}${selected ? " selected" : ""}`}
        onMouseEnter={() => data.onHover(node.id)}
        onMouseLeave={() => data.onHover(null)}
      >
        <DirectedHandles />
        <div className="contract-flow-role contract-endpoint-card-top">
          <span className={`contract-method-tag ${token.className}`}>{token.label}</span>
          {badge && (
            <span className={`contract-badge contract-endpoint-alert-badge tone-${badge.tone}`} title={badge.title}>
              {badge.label}
            </span>
          )}
        </div>
        <strong className="contract-flow-title contract-endpoint-card-title" title={node.label}>
          {data.shortPath ?? endpoint.path}
        </strong>
        <small className="contract-flow-sub" title={node.file ? `${node.file}:${node.line}` : undefined}>
          {node.file ? `${shortPath(node.file, 26)}:${node.line}` : ""}
        </small>
      </div>
    );
  }
  return (
    <div
      className={`contract-flow-node contract-group-node role-${node.role}${node.isShared ? " is-shared" : ""}${selected ? " selected" : ""}`}
      onMouseEnter={() => data.onHover(node.id)}
      onMouseLeave={() => data.onHover(null)}
    >
      <DirectedHandles />
      <div className="contract-flow-role">
        <span>{contractFlowRoleLabel(node.role)}</span>
        {node.sharedLabel && <span className="contract-shared-label tabular">{node.sharedLabel}</span>}
      </div>
      <strong className="contract-flow-title" title={node.label}>{node.label}</strong>
      <small className="contract-flow-sub" title={node.file ? `${node.file}:${node.line}` : undefined}>
        {node.file ? `${shortPath(node.file, 26)}:${node.line}` : node.hitCount === 1 ? "当前接口使用" : ""}
      </small>
    </div>
  );
}

const groupNodeTypes = { contractGroupNode: GroupNodeCard };

export function contractGroupLayoutOptions(direction: GraphDirection): Record<string, string> {
  return {
    ...BUSINESS_LAYOUT_OPTIONS,
    "elk.direction": direction,
    "elk.partitioning.activate": "true",
    "elk.layered.spacing.nodeNodeBetweenLayers": "64",
    "elk.spacing.nodeNode": "24",
    "elk.padding": "[top=24,left=24,bottom=24,right=24]",
  };
}

interface GroupStageProps {
  groupId: string;
  model: ContractGroupGraphModel;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  hoverNodeId: string | null;
  onHoverNode(id: string | null): void;
  pinnedNodeId: string | null;
  onPinNode(id: string, kind: "endpoint" | "downstream"): void;
  onClearPinnedNode(): void;
  onInspectNode(node: InspectorNode): void;
}

function ContractGroupStage({
  groupId,
  model,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  hoverNodeId,
  onHoverNode,
  pinnedNodeId,
  onPinNode,
  onClearPinnedNode,
  onInspectNode,
}: GroupStageProps) {
  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const graph = useMemo<ElkNode | null>(() => {
    if (model.nodes.length === 0) return null;
    const columnOrder = new Map(model.columns.map((column, index) => [column.id, index] as const));
    return {
      id: `contract-group:${groupId}`,
      children: model.nodes.map((node) => ({
        id: node.id,
        width: node.endpoint ? 216 : 184,
        height: node.endpoint ? 88 : node.isShared ? 88 : 76,
        layoutOptions: { "elk.partitioning.partition": String(columnOrder.get(node.column) ?? 0) },
      })),
      edges: model.edges.map((edge) => ({ id: edge.id, sources: [edge.source], targets: [edge.target] })),
    };
  }, [groupId, model]);
  const options = useMemo(() => contractGroupLayoutOptions(direction), [direction]);
  const layout = useElkLayout(graph, options);
  const shortPathById = useMemo(
    () => new Map(model.groupEndpoints.map((item) => [item.id, item.shortPath] as const)),
    [model.groupEndpoints],
  );
  const activeFocusId = useMemo(
    () => contractGroupActiveFocusId(model, hoverNodeId, pinnedNodeId),
    [hoverNodeId, model, pinnedNodeId],
  );
  const connected: ContractGroupConnectedIds | null = useMemo(
    () => activeFocusId ? contractGroupConnectedIds(model, activeFocusId) : null,
    [activeFocusId, model],
  );
  const baseNodes = useMemo<GroupGraphNode[]>(() => {
    if (layout.loading || layout.error) return [];
    return model.nodes.flatMap((node) => {
      const position = layout.positions[node.id];
      return position ? [{
        id: node.id,
        type: "contractGroupNode" as const,
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: {
          node,
          ...(node.endpoint ? { shortPath: shortPathById.get(node.id) ?? node.endpoint.path } : {}),
          onHover: onHoverNode,
        },
      }] : [];
    });
  }, [layout.error, layout.loading, layout.positions, model.nodes, onHoverNode, shortPathById]);
  const baseEdges = useMemo<GroupGraphEdge[]>(() => {
    if (layout.loading || layout.error) return [];
    return model.edges.flatMap((groupEdge) => {
      if (!model.nodes.some((node) => node.id === groupEdge.source)
        || !model.nodes.some((node) => node.id === groupEdge.target)) return [];
      const route = layout.edges[groupEdge.id];
      return [{
        id: groupEdge.id,
        type: "elk" as const,
        source: groupEdge.source,
        target: groupEdge.target,
        label: contractFlowEdgeLabel(groupEdge.flowEdge),
        data: {
          groupEdge,
          labelClass: "contract-flow-edge-label",
          ...(route ? { route } : {}),
        },
        style: contractFlowEdgeStyle(groupEdge.flowEdge, false),
      }];
    });
  }, [layout.edges, layout.error, layout.loading, model.edges, model.nodes]);
  const interaction = useInteractiveGraph<GroupGraphNode, GroupGraphEdge>(baseNodes, baseEdges);
  const clearGraphSelection = interaction.clearSelection;
  const previousPinnedRef = useRef<string | null>(pinnedNodeId);
  useEffect(() => {
    if (previousPinnedRef.current === pinnedNodeId) return;
    previousPinnedRef.current = pinnedNodeId;
    if (pinnedNodeId === null) clearGraphSelection();
  }, [clearGraphSelection, pinnedNodeId]);
  const hasPinOrHover = pinnedNodeId !== null || hoverNodeId !== null;
  useEffect(() => {
    if (!hasPinOrHover) return;
    const onKeyDown = (event: KeyboardEvent) => {
      handleContractGroupEscapeKey(event, {
        hasActivePinOrHover: true,
        clearSelection: clearGraphSelection,
        onHoverNode,
        onClearPinnedNode,
      });
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [clearGraphSelection, hasPinOrHover, onClearPinnedNode, onHoverNode]);

  // 高亮与淡化完全由模型 BFS 集合决定，去掉公共 hook 的单跳淡化/颜色类与选中残留。
  const chainNodes = useMemo<GroupGraphNode[]>(() => interaction.nodes.map((node) => {
    const inChain = connected?.nodes.has(node.id) ?? false;
    const isFocus = connected !== null && activeFocusId === node.id;
    const isPinned = pinnedNodeId !== null && pinnedNodeId === node.id;
    return {
      ...node,
      selected: false,
      className: [
        externalClassNames(node.className),
        connected ? (inChain ? "is-in-chain" : "is-outside-chain") : "",
        isFocus ? "is-chain-focus" : "",
        isPinned ? "is-pinned-node" : "",
      ].filter(Boolean).join(" "),
      style: {
        ...node.style,
        opacity: connected ? (inChain ? 1 : 0.22) : 1,
      },
    };
  }), [activeFocusId, connected, interaction.nodes, pinnedNodeId]);
  const chainEdges = useMemo<GroupGraphEdge[]>(() => interaction.edges.map((edge) => {
    const inChain = connected?.edges.has(edge.id) ?? false;
    const original = baseEdges.find((candidate) => candidate.id === edge.id);
    return {
      ...edge,
      selected: false,
      className: [
        externalClassNames(edge.className),
        connected && inChain ? "focused-edge" : "",
      ].filter(Boolean).join(" "),
      style: {
        ...original?.style,
        ...edge.style,
        ...(connected && inChain ? { stroke: "var(--accent)" } : {}),
        opacity: connected ? (inChain ? 1 : 0.08) : (original?.style?.opacity ?? 1),
      },
    };
  }), [baseEdges, connected, interaction.edges]);
  const stageInteraction: GraphStageInteraction<GroupGraphNode> = {
    ...interaction,
    // GraphStage 的悬停回调直接进入共享外部 hover 状态，再统一走 BFS，不走 hook 内的一跳定时器。
    hoverNode: onHoverNode,
    clearSelection: () => {
      clearGraphSelection();
      onHoverNode(null);
    },
  };
  const fitIdentity = useMemo(
    () => baseNodes.length > 0 ? `contracts-group:${groupId}:${direction}:${layoutSignature(baseNodes)}` : null,
    [baseNodes, direction, groupId],
  );
  return (
    <div className="contracts-group-graph" aria-label="分组共享下游去重图">
      {graph === null ? (
        <div className="view-message">当前分组没有可绘制的接口或下游节点。</div>
      ) : layout.loading ? (
        <div className="view-message"><span className="spinner" />正在布局分组共享下游…</div>
      ) : layout.error ? (
        <div className="view-message error">分组共享下游布局失败：{layout.error}</div>
      ) : (
        <div className="contract-group-stage-canvas" style={{ flex: 1, minHeight: 0, position: "relative" }}>
          <GraphStage<GroupGraphNode, GroupGraphEdge>
            nodes={chainNodes}
            edges={chainEdges}
            nodeTypes={groupNodeTypes}
            edgeTypes={elkEdgeTypes}
            interaction={stageInteraction}
            onPaneClick={() => {
              clearGraphSelection();
              onHoverNode(null);
              onClearPinnedNode();
            }}
            onNodeClick={(graphNode) => {
              const node = graphNode.data.node;
              if (node.endpoint) {
                onPinNode(node.endpoint.id, "endpoint");
                onInspectNode(inspectorFromEndpoint(node.endpoint));
                return;
              }
              onPinNode(node.id, "downstream");
              onNode(inspectorFromFlowNode({ ...node.flowNode, label: node.label }));
            }}
            onNodeDoubleClick={(graphNode) => {
              const node = graphNode.data.node;
              if (!node.endpoint) return;
              onRecipe(recipeForContractEndpoint(recipe, node.endpoint.id, groupId));
            }}
            onEdgeClick={(edge) => {
              const flowEdge = edge.data?.groupEdge.flowEdge;
              if (flowEdge) {
                onEdge(
                  contractFlowEvidenceTitle(flowEdge, model.nodes),
                  [pathEdgeFromFlowEdge(flowEdge)],
                );
              }
            }}
            legendTitle="分组共享下游图例"
            legendItems={CONTRACT_FLOW_LEGEND_ITEMS}
            layoutDirection={{ direction, onToggle: toggleDirection }}
            fitIdentity={fitIdentity}
            fitPadding={0.08}
            fitMinZoom={0.8}
            miniMap
            miniMapLabel="分组共享下游缩略图"
            minZoom={0.25}
            maxZoom={1.8}
          />
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// 三层装配
// ---------------------------------------------------------------------------

export interface ContractsViewProps {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  onBusinessEmpty(empty: boolean): void;
  onContractsData?(view: ContractsProjection | null): void;
  onL2GroupData?(payload: ContractL2DisplayPayload | null): void;
  hoverNodeId?: string | null;
  onHoverNode?(id: string | null): void;
  pinnedNodeId?: string | null | undefined;
  onPinNode?: ((id: string, kind: "endpoint" | "downstream") => void) | undefined;
  onClearPinnedNode?: (() => void) | undefined;
  onInspectNode?: ((node: InspectorNode) => void) | undefined;
}

export function ContractsView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onBusinessEmpty,
  onContractsData,
  onL2GroupData,
  hoverNodeId = null,
  onHoverNode = noopHover,
  pinnedNodeId = null,
  onPinNode = noopPin,
  onClearPinnedNode = noopAction,
  onInspectNode = noopInspect,
}: ContractsViewProps) {
  const params = useMemo(() => contractParams(recipe), [recipe]);
  const paramsKey = useMemo(() => JSON.stringify(params), [params]);
  const query = useData(() => client.contracts(params), [client, paramsKey]);
  const data = query.data;

  useEffect(() => { onContractsData?.(data ?? null); }, [data, onContractsData]);
  useEffect(() => () => onContractsData?.(null), [onContractsData]);

  const visibleEndpoints = useMemo(
    () => (data ? filterContractEndpointsForRecipe(data.endpoints, recipe) : []),
    [data, recipe.contractProtocols, recipe.contractSearch, recipe.contractSignal],
  );

  // 目标组定向补拉：独立 useData，仅读结果用于当前 L2 合并，绝不覆盖 data / visibleEndpoints / onContractsData。
  const incompleteTargetGroup = incompleteContractGroupForFetch(data, recipe);
  const supplementGroupId = incompleteTargetGroup?.id ?? null;
  const supplementLimit = incompleteTargetGroup
    ? contractSupplementLimit(params.limit, incompleteTargetGroup.summary.total_endpoints)
    : params.limit;
  const supplementKey = supplementGroupId === null
    ? "idle"
    : JSON.stringify([supplementGroupId, paramsKey, supplementLimit]);
  const supplementQuery = useData<GroupSupplementEnvelope | null>(
    async () => {
      if (supplementGroupId === null) return null;
      const groupId = supplementGroupId;
      const requestKey = supplementKey;
      try {
        const view = await client.contracts({ ...params, group: groupId, limit: supplementLimit });
        return { key: requestKey, groupId, view, error: null };
      } catch (error) {
        return {
          key: requestKey,
          groupId,
          view: null,
          error: error instanceof Error ? error.message : String(error),
        };
      }
    },
    [client, supplementKey],
  );
  const keyedSupplement = supplementGroupId !== null && supplementQuery.data?.key === supplementKey
    ? supplementQuery.data
    : null;
  const supplementPending = supplementGroupId !== null && keyedSupplement === null;
  const supplementError = keyedSupplement?.error ?? null;
  const groupSupplementActive = supplementGroupId !== null;
  const supplementStillTruncated = incompleteTargetGroup !== null
    && !supplementPending
    && supplementError === null
    && keyedSupplement?.view != null
    && groupSupplementStillTruncated(keyedSupplement.view, incompleteTargetGroup);

  const overview = useMemo(
    () => data ? buildContractOverview(data, visibleEndpoints) : null,
    [data, visibleEndpoints],
  );
  const targetGroupMeta = recipe.contractDisplay === "group"
    ? (incompleteTargetGroup ?? data?.groups.find((group) => group.id === recipe.contractGroup) ?? null)
    : null;
  const activeGroup = overview?.groups.find(({ group }) => group.id === recipe.contractGroup) ?? null;
  // L3 只认 recipe.contractEndpoint 指定的端点；绝不悄悄拿可见列表第一条冒充当前选中。
  const selectedEndpoint = recipe.contractDisplay === "endpoint" && recipe.contractEndpoint
    ? visibleEndpoints.find((endpoint) => endpoint.id === recipe.contractEndpoint) ?? null
    : null;
  const mergedGroupEndpoints = useMemo(() => {
    if (!targetGroupMeta) return [];
    const byId = new Map<string, ContractEndpointCard>();
    for (const endpoint of visibleEndpoints) {
      if (endpointBelongsToGroup(endpoint, targetGroupMeta)) byId.set(endpoint.id, endpoint);
    }
    if (keyedSupplement?.view) {
      const extraVisible = filterContractEndpointsForRecipe(
        keyedSupplement.view.endpoints.filter((endpoint) => endpointBelongsToGroup(endpoint, targetGroupMeta)),
        recipe,
      );
      for (const endpoint of extraVisible) {
        if (!byId.has(endpoint.id)) byId.set(endpoint.id, endpoint);
      }
    }
    return [...byId.values()];
  }, [
    targetGroupMeta,
    visibleEndpoints,
    keyedSupplement,
    recipe.contractProtocols,
    recipe.contractSearch,
    recipe.contractSignal,
  ]);
  const groupModel = useMemo(
    () => buildContractGroupGraph(mergedGroupEndpoints),
    [mergedGroupEndpoints],
  );
  const definitionModel = useMemo(
    () => (selectedEndpoint ? buildContractDefinitionModel(selectedEndpoint) : null),
    [selectedEndpoint],
  );
  const l2DisplayPayload = useMemo<ContractL2DisplayPayload | null>(() => {
    if (recipe.contractDisplay !== "group" || !targetGroupMeta) return null;
    const status: ContractL2DisplayPayload["status"] = !groupSupplementActive
      ? "ready"
      : supplementPending
        ? "loading"
        : supplementError
          ? "error"
          : "ready";
    const message = status === "error"
      ? supplementError
      : status === "loading"
        ? "正在加载当前分组的完整接口…"
        : null;
    return {
      group: targetGroupMeta,
      endpoints: mergedGroupEndpoints,
      contractSearch: recipe.contractSearch,
      contractProtocols: recipe.contractProtocols,
      contractSignal: recipe.contractSignal,
      status,
      message,
    };
  }, [
    recipe.contractDisplay,
    targetGroupMeta,
    groupSupplementActive,
    supplementPending,
    supplementError,
    mergedGroupEndpoints,
    recipe.contractSearch,
    recipe.contractProtocols,
    recipe.contractSignal,
  ]);

  useEffect(() => {
    onL2GroupData?.(l2DisplayPayload);
  }, [l2DisplayPayload, onL2GroupData]);
  useEffect(() => () => {
    onL2GroupData?.(null);
  }, [onL2GroupData]);
  const knownMainGroupIds = useMemo(
    () => new Set((data?.groups ?? []).map((group) => group.id)),
    [data],
  );
  const fallbackGroupId = contractGroupFallbackTarget(recipe, overview, query.loading, knownMainGroupIds);

  useEffect(() => {
    if (!data || fallbackGroupId === null) return;
    onRecipe(recipeForContractGroup(recipe, fallbackGroupId));
  }, [data, fallbackGroupId, onRecipe, recipe]);

  // 筛选/补拉完成后 pinned 已不在当前组模型时自动解锁；切组/切层由 App scope effect 清理。
  const groupPinLoading = query.loading || (groupSupplementActive && supplementPending);
  const hasL2TargetGroup = recipe.contractDisplay === "group" && targetGroupMeta !== null;
  useEffect(() => {
    if (!contractPinnedNodeMissingFromGroup(pinnedNodeId, groupModel, {
      display: recipe.contractDisplay,
      loading: groupPinLoading,
      hasGroup: hasL2TargetGroup,
    })) return;
    onClearPinnedNode();
  }, [groupModel, groupPinLoading, hasL2TargetGroup, onClearPinnedNode, pinnedNodeId, recipe.contractDisplay]);

  const noContracts = data !== null && data.groups.length === 0 && data.endpoints.length === 0
    && data.group_edges.length === 0 && data.total_count === 0 && !hasContractFilters(recipe);
  useEffect(() => { onBusinessEmpty(noContracts); }, [noContracts, onBusinessEmpty]);

  const endpointGroup = recipe.contractDisplay === "endpoint" && overview
    ? (selectedEndpoint
      ? overview.groups.find(({ group, endpoints }) => (
          group.id === recipe.contractGroup && endpoints.some((item) => item.id === selectedEndpoint.id)
        )) ?? overview.groups.find(({ endpoints }) => endpoints.some((item) => item.id === selectedEndpoint.id)) ?? null
      : overview.groups.find(({ group }) => group.id === recipe.contractGroup) ?? null)
    : null;

  // 与左栏目录树共用公共路由前缀口径；只缩小组段显示，完整标签保留在 title。
  const contractRoutePrefix = useMemo(
    () => commonRoutePrefix(
      (overview?.groups ?? [])
        .map(({ group }) => group.label)
        .filter((label) => label !== "未解析路由"),
    ),
    [overview],
  );

  const contextItems = useMemo<ContextPathItem[]>(() => {
    const overviewLink: ContextPathItem = {
      label: "契约全景",
      title: "查看契约全景",
      onClick: () => onRecipe(recipeForContractOverview(recipe)),
    };
    if (recipe.contractDisplay === "overview") {
      return [{ label: "契约全景", title: "当前显示契约全景", current: true }];
    }
    if (recipe.contractDisplay === "group") {
      return [overviewLink, {
        label: targetGroupMeta?.label ?? activeGroup?.group.label ?? "选择分组",
        ...(targetGroupMeta ? { title: targetGroupMeta.label } : activeGroup ? { title: activeGroup.group.label } : {}),
        current: true,
      }];
    }
    return [
      overviewLink,
      ...(endpointGroup ? [{
        label: contractGroupContextLabel(endpointGroup.group.label, contractRoutePrefix),
        title: endpointGroup.group.label,
        className: "contract-context-group",
        onClick: () => onRecipe(recipeForContractGroup(recipe, endpointGroup.group.id)),
      }] : []),
      ...(selectedEndpoint ? [{
        label: contractEndpointTitle(selectedEndpoint),
        title: contractEndpointTitle(selectedEndpoint),
        current: true,
      }] : [{ label: "未选择接口", current: true }]),
    ];
  }, [activeGroup, contractRoutePrefix, endpointGroup, onRecipe, recipe, selectedEndpoint, targetGroupMeta]);
  const contextPath = <ViewContextPath items={contextItems} />;
  const currentGroupCount = overview?.groups.length ?? 0;
  const summary = recipe.contractDisplay === "overview"
    ? `${currentGroupCount} 组 · ${overview?.endpointCount ?? 0} 端点`
    : recipe.contractDisplay === "group"
      ? `${groupModel.endpointCount} 接口 · ${groupModel.nodeCount} 去重节点`
      : selectedEndpoint ? `1 端点 · ${contractHealthText(selectedEndpoint.health)}` : "0 端点";
  const metrics = data ? (
    <MetricsPopover
      title="接口契约诊断摘要"
      summary={summary}
      metrics={[
        { label: "当前端点", value: visibleEndpoints.length, hint: "与左栏目录及当前画布使用同一搜索筛选口径" },
        { label: "当前分组", value: currentGroupCount },
        { label: "✓ 已连通（当前响应）", value: data.summary.connected_count, tone: "good" },
        { label: "⚠ 悬空调用（当前响应）", value: data.summary.dangling_client_count, tone: data.summary.dangling_client_count > 0 ? "risk" : "default" },
        { label: "○ 无仓内调用（当前响应）", value: data.summary.orphan_server_count, tone: "muted" },
        ...(recipe.contractDisplay === "group" ? [
          { label: "当前组去重节点", value: groupModel.nodeCount },
          { label: "当前组共享下游资源", value: groupModel.sharedResourceCount },
        ] : []),
        ...(recipe.contractDisplay === "endpoint" && selectedEndpoint && definitionModel ? [{
          label: "契约定义图",
          value: `${definitionModel.display.nodes.length} 节点 / ${definitionModel.display.edges.length} 聚合边`,
        }] : []),
      ]}
    >
      {data.truncated && <div className="metrics-note">当前输出 {data.endpoints.length}/{data.total_count} 端点；完整分组统计不受预算影响。</div>}
    </MetricsPopover>
  ) : undefined;

  if (query.error && !data) {
    return (
      <ViewShell className="contracts-view" ariaLabel="接口契约与跨端通信" contextPath={contextPath}>
        <div className="view-message error">契约图查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || !overview) {
    return (
      <ViewShell className="contracts-view" ariaLabel="接口契约与跨端通信" contextPath={contextPath}>
        <div className="view-message"><span className="spinner" />正在投影跨端契约…</div>
      </ViewShell>
    );
  }

  const emptyCatalog = visibleEndpoints.length === 0;
  const groupSupplementStatus = !groupSupplementActive || mergedGroupEndpoints.length === 0
    ? null
    : supplementPending
      ? <div className="metrics-note" role="status">正在补充当前分组的完整接口，当前先显示已加载的 {mergedGroupEndpoints.length} 个接口…</div>
      : supplementError
        ? <div className="metrics-note" role="alert">当前分组完整接口补充失败，当前显示主批次已加载接口：{supplementError}</div>
        : null;
  const groupSupplementTruncationNote = supplementStillTruncated
    ? <div className="metrics-note contract-group-supplement-truncation" role="status">该组仍受服务端单次输出上限截断，当前仅显示已加载的 {mergedGroupEndpoints.length} 个接口。</div>
    : null;
  let stage: ReactNode;
  const useSupplementGroupStage = recipe.contractDisplay === "group"
    && targetGroupMeta !== null
    && (groupSupplementActive || keyedSupplement !== null);
  if (useSupplementGroupStage && targetGroupMeta) {
    if (mergedGroupEndpoints.length === 0) {
      stage = supplementPending ? (
        <div className="view-message"><span className="spinner" />正在加载当前分组的完整接口…</div>
      ) : supplementError ? (
        <div className="view-message error">当前分组接口加载失败：{supplementError}。主目录与分组选择仍可使用。</div>
      ) : (
        <div className="view-message">当前筛选条件下，该分组没有可显示的接口端点。</div>
      );
    } else {
      stage = (
        <ContractGroupStage
          groupId={targetGroupMeta.id}
          model={groupModel}
          recipe={recipe} onRecipe={onRecipe}
          onNode={onNode}
          onEdge={onEdge}
          hoverNodeId={hoverNodeId}
          onHoverNode={onHoverNode}
          pinnedNodeId={pinnedNodeId}
          onPinNode={onPinNode}
          onClearPinnedNode={onClearPinnedNode}
          onInspectNode={onInspectNode}
        />
      );
    }
  } else if (emptyCatalog) {
    stage = (
      <div className="view-message">
        {noContracts
          ? "当前索引未发现接口契约：请确认已用最新索引重新生成，且仓库包含 HTTP 路由、MCP 工具、.proto 或 OpenAPI 定义。"
          : hasContractFilters(recipe)
            ? "当前协议、治理信号或搜索条件下没有端点；可在左栏放宽筛选条件。"
            : "当前筛选条件下没有可展示的接口端点。"}
      </div>
    );
  } else if (recipe.contractDisplay === "overview") {
    stage = <ContractOverviewStage model={overview} recipe={recipe} onRecipe={onRecipe} />;
  } else if (recipe.contractDisplay === "group") {
    stage = activeGroup ? (
      <ContractGroupStage
        groupId={activeGroup.group.id}
        model={groupModel}
        recipe={recipe} onRecipe={onRecipe}
        onNode={onNode}
        onEdge={onEdge}
        hoverNodeId={hoverNodeId}
        onHoverNode={onHoverNode}
        pinnedNodeId={pinnedNodeId}
        onPinNode={onPinNode}
        onClearPinnedNode={onClearPinnedNode}
        onInspectNode={onInspectNode}
      />
    ) : overview.groups.length > 0 ? (
      <div className="view-message"><span className="spinner" />正在选择首个可见分组…</div>
    ) : (
      <div className="view-message">当前可见端点未归入任何契约分组。</div>
    );
  } else {
    stage = selectedEndpoint ? (
      <ContractLocalFlowPanel endpoint={selectedEndpoint} onNode={onNode} onEdge={onEdge} />
    ) : (
      <div className="view-message">请在左侧选择一条接口端点查看单接口契约定义图。</div>
    );
  }

  return (
    <ViewShell
      className="contracts-view"
      ariaLabel="接口契约与跨端通信"
      contextPath={contextPath}
      summaryPill={metrics}
      {...(query.error && data ? {
        banner: <div className="metrics-note" role="alert">契约筛选更新失败，当前保留上次成功结果：{query.error}</div>,
      } : {})}
    >
      <div
        className={`contracts-canvas display-${recipe.contractDisplay}`}
        aria-busy={query.loading || (groupSupplementActive && supplementPending)}
      >
        {groupSupplementStatus}
        {groupSupplementTruncationNote}
        {stage}
      </div>
    </ViewShell>
  );
}
