/**
 * L2「分组共享下游去重图」纯模型。
 *
 * 只依赖契约 API 类型，不依赖 React / ELK：
 * - 左列接口卡直接使用 `endpoint.id` 作为节点 ID，因此可直接复用真实 `handled_by` 等 flow 边；
 * - 其余节点来自可见端点的真实 `flow.nodes`（按 `node.id` 去重、排除 `caller`）；
 * - 边只来自两端都在模型中、且不连到 `caller` 的真实 `flow.edges`，绝不补边；
 * - 同时提供右栏共享资源 / 组内接口 / 共性差异数据与全链路 BFS 连通集合。
 */

import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowRole,
} from "../../api/types";

export type ContractGroupColumnId = "endpoints" | "handlers" | "services" | "resources";

export interface ContractGroupGraphNode {
  /** 左列等于 `endpoint.id`；其余列等于稳定的 `flowNode.id`。 */
  id: string;
  role: ContractFlowRole;
  kind: ContractFlowNode["kind"];
  column: ContractGroupColumnId;
  /** 展示名：泛化方法名已用 `Type::method` 消歧。 */
  label: string;
  /** 对应的真实 flow 节点；若接口流里省略了 endpoint 节点，则由 endpoint 字段构造同 ID 视图节点。 */
  flowNode: ContractFlowNode;
  /** 左列接口卡对应的完整端点；非左列节点为 `null`。 */
  endpoint: ContractEndpointCard | null;
  /** 命中该节点的去重可见端点 ID（字典序，保证跨输入顺序稳定）。 */
  endpointIds: string[];
  /** 命中接口数，即 `endpointIds.length`。 */
  hitCount: number;
  /** 非左列节点且 `hitCount >= 2`。 */
  isShared: boolean;
  /** `isShared` 时为 `"N/M 个接口共享"`（M 为当前可见接口总数），否则为 `null`。 */
  sharedLabel: string | null;
  file: string;
  line: number;
  signature: string | null;
}

export interface ContractGroupGraphEdge {
  /** 当前模型内唯一的稳定边 ID，可直接给 GraphStage / React Flow 使用。 */
  id: string;
  source: string;
  target: string;
  /** 原始真实 flow 边（未改写 src/dst/relation/证据字段）。 */
  flowEdge: ContractFlowEdge;
  /** 在其 flow 中观测到该边的可见接口 ID（字典序）。 */
  endpointIds: string[];
}

export interface ContractGroupColumn {
  id: ContractGroupColumnId;
  title: string;
  count: number;
  nodes: ContractGroupGraphNode[];
}

export interface ContractGroupEndpointItem {
  /** 等于 `endpoint.id`，也是左列画布节点 ID 和悬停联动 focusId。 */
  id: string;
  endpointId: string;
  nodeId: string;
  endpoint: ContractEndpointCard;
  method: string;
  path: string;
  /** 组内存在公共 URL 前缀（至少 2 段）时的紧凑简写路径，否则为完整 path。 */
  shortPath: string;
  /** `Method + path`（无 method 时退回协议名）的可读标签。 */
  label: string;
  health: ContractEndpointCard["health"];
  deprecated: boolean;
  hasHandler: boolean;
  handlerIds: string[];
}

export interface ContractGroupDeviation {
  kind: "service-usage-gap";
  serviceId: string;
  serviceNodeId: string;
  serviceLabel: string;
  /** 调用该 service 的带处理方接口数。 */
  hitCount: number;
  /** 分母：当前组内有处理方的可见接口数。 */
  handlerEndpointCount: number;
  ratio: number;
  coveredEndpointIds: string[];
  missingEndpointIds: string[];
  missingEndpoints: ContractGroupEndpointItem[];
  message: string;
}

export interface ContractGroupGraphModel {
  /** 当前可见去重接口数（N/M 文案的分母 M）。 */
  endpointCount: number;
  nodeCount: number;
  /** 按左→右排列，已自动隐藏空列。 */
  columns: ContractGroupColumn[];
  /** 按 `columns` 顺序展平的全部节点。 */
  nodes: ContractGroupGraphNode[];
  edges: ContractGroupGraphEdge[];
  deviations: ContractGroupDeviation[];
  /** 命中 >= 2 个可见接口的服务及表/事件/外部/其它资源，按命中数降序、label/id 升序。 */
  sharedResources: ContractGroupGraphNode[];
  /** 与 `sharedResources.length` 相同，供 `E 条接口 · S 个共享下游资源` 直接使用。 */
  sharedResourceCount: number;
  /** 右栏「组内接口」列表数据。 */
  groupEndpoints: ContractGroupEndpointItem[];
}

export interface ContractGroupConnectedIds {
  /** 命中的模型节点 ID。 */
  nodes: Set<string>;
  /** 两端都在 `nodes` 内的模型边 ID。 */
  edges: Set<string>;
}

const GENERIC_FLOW_LABELS = new Set(["new", "from_state", "default", "from"]);

const COLUMN_ORDER: readonly ContractGroupColumnId[] = [
  "endpoints",
  "handlers",
  "services",
  "resources",
];

const COLUMN_TITLES: Record<ContractGroupColumnId, string> = {
  endpoints: "同组接口",
  handlers: "处理函数",
  services: "共享服务",
  resources: "表与事件",
};

function compareText(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function compareNodeLabelThenId(
  left: { label: string; id: string },
  right: { label: string; id: string },
): number {
  return compareText(left.label, right.label) || compareText(left.id, right.id);
}

function columnOfRole(role: ContractFlowRole): ContractGroupColumnId | null {
  switch (role) {
    case "endpoint":
      return "endpoints";
    case "handler":
      return "handlers";
    case "service":
      return "services";
    case "table":
    case "event":
    case "external":
    case "resource":
      return "resources";
    case "caller":
      return null;
    case "dto":
      // DTO 是 L3 定义图语义，不进入 L2 的共享服务 / 表列或 sharedResources。
      return null;
  }
}

function looksLikePathSegment(segment: string): boolean {
  return /[\\/]/.test(segment) || /\.[a-z0-9]+$/i.test(segment);
}

/**
 * 对 `new` / `from_state` / `default` / `from` 等泛化短方法名，从 `node.id` 末尾提取 `Type::method`。
 * 非泛化标签原样保留；id 中找不到类型段时安全退回原标签。
 */
export function qualifiedContractFlowLabel(
  node: Pick<ContractFlowNode, "id" | "label">,
): string {
  const rawLabel = node.label.trim();
  const labelParts = rawLabel.split("::").filter(Boolean);
  const shortLabel = labelParts.at(-1) ?? rawLabel;
  if (!GENERIC_FLOW_LABELS.has(shortLabel)) return node.label;

  const idParts = node.id.split("::").map((part) => part.trim()).filter(Boolean);
  if (idParts.length < 2) return node.label;
  const methodPart = idParts.at(-1)!;
  const typePart = idParts.at(-2)!;
  if (!typePart || looksLikePathSegment(typePart)) return node.label;
  // 若 id 末尾本身不是该方法名（少见脏数据），仍使用 id 的末段方法名。
  return `${typePart}::${methodPart || shortLabel}`;
}

function endpointFlowNode(endpoint: ContractEndpointCard): ContractFlowNode {
  const exact = endpoint.flow.nodes.find(
    (node) => node.id === endpoint.id && node.role !== "caller",
  );
  if (exact) return { ...exact, is_test: exact.is_test === true };
  const roleMatch = endpoint.flow.nodes.find((node) => node.role === "endpoint");
  return {
    id: endpoint.id,
    label: roleMatch?.label ?? endpoint.label,
    kind: roleMatch?.kind ?? "api_endpoint",
    role: "endpoint",
    file: roleMatch?.file ?? endpoint.file,
    line: roleMatch?.line ?? endpoint.line,
    signature: endpoint.signature ?? roleMatch?.signature ?? null,
    is_test: false,
  };
}

function endpointHandlerNodes(endpoint: ContractEndpointCard): ContractFlowNode[] {
  const handlerIdsFromEdges = new Set(
    endpoint.flow.edges
      .filter((edge) => edge.relation === "handled_by")
      .map((edge) => edge.dst),
  );
  const byId = new Map<string, ContractFlowNode>();
  for (const node of endpoint.flow.nodes) {
    if (node.role === "handler" || handlerIdsFromEdges.has(node.id)) {
      if (!byId.has(node.id)) byId.set(node.id, node);
    }
  }
  return [...byId.values()].sort((left, right) => compareText(left.id, right.id));
}

function endpointHasHandler(endpoint: ContractEndpointCard, handlerIds: readonly string[]): boolean {
  return endpoint.handler_count > 0 || handlerIds.length > 0;
}

/** 至少 2 段公共 URL 前缀才缩写，返回不带尾斜杠的前缀（如 `/api/v1`）。 */
function commonUrlPrefix(paths: readonly string[]): string {
  const absolutePaths = paths.filter((path) => path.startsWith("/"));
  if (absolutePaths.length < 2) return "";
  const segmentLists = absolutePaths.map((path) => path.split("/").filter(Boolean));
  const first = segmentLists[0]!;
  let commonLength = 0;
  for (let index = 0; index < first.length; index += 1) {
    const segment = first[index]!;
    if (segmentLists.every((segments) => index < segments.length && segments[index] === segment)) {
      commonLength += 1;
    } else {
      break;
    }
  }
  return commonLength >= 2 ? `/${first.slice(0, commonLength).join("/")}` : "";
}

function compactEndpointPath(path: string, groupPrefix: string): string {
  if (!groupPrefix) return path;
  if (path === groupPrefix) {
    const lastSegment = groupPrefix.split("/").filter(Boolean).at(-1);
    return lastSegment ? `/${lastSegment}` : path;
  }
  if (path.startsWith(`${groupPrefix}/`)) return `…${path.slice(groupPrefix.length)}`;
  return path;
}

function flowNodeRepresentativeKey(node: ContractFlowNode): string {
  return [
    node.label,
    node.role,
    node.kind,
    node.file,
    String(node.line).padStart(10, "0"),
    node.signature ?? "",
  ].join("\u0000");
}

function flowEdgeKey(edge: ContractFlowEdge): string {
  return [
    edge.src,
    edge.dst,
    edge.relation,
    edge.confidence,
    edge.file ?? "",
    String(edge.line).padStart(10, "0"),
    edge.effect ?? "",
    edge.modality ?? "",
  ].join("\u0000");
}

function compareServicesThenResources(
  left: ContractGroupGraphNode,
  right: ContractGroupGraphNode,
): number {
  return right.hitCount - left.hitCount || compareNodeLabelThenId(left, right);
}

/**
 * 构建当前分组可见端点的 L2 去重图与右栏档案数据。
 *
 * `endpoints` 应是当前筛选后的可见端点；传什么集合，N/M 的分母 M 就是什么集合的去重接口数。
 */
export function buildContractGroupGraph(
  endpoints: readonly ContractEndpointCard[],
): ContractGroupGraphModel {
  // 防御性按 endpoint.id 去重，避免重复端点虚增 M 与命中数。
  const visibleEndpoints: ContractEndpointCard[] = [];
  const seenEndpointIds = new Set<string>();
  for (const endpoint of endpoints) {
    if (seenEndpointIds.has(endpoint.id)) continue;
    seenEndpointIds.add(endpoint.id);
    visibleEndpoints.push(endpoint);
  }

  const endpointFlowNodeById = new Map<string, ContractFlowNode>();
  const endpointHandlers = new Map<string, ContractFlowNode[]>();
  const endpointNodeIds = new Set<string>();
  for (const endpoint of visibleEndpoints) {
    endpointNodeIds.add(endpoint.id);
    endpointFlowNodeById.set(endpoint.id, endpointFlowNode(endpoint));
    endpointHandlers.set(endpoint.id, endpointHandlerNodes(endpoint));
  }

  const callerIds = new Set<string>();
  const mergedFlowNodes = new Map<string, { node: ContractFlowNode; endpointIds: Set<string> }>();

  for (const endpoint of visibleEndpoints) {
    for (const node of endpoint.flow.nodes) {
      if (node.role === "caller") callerIds.add(node.id);
      if (node.role === "caller" || node.role === "endpoint") continue;
      if (!columnOfRole(node.role)) continue;
      const existing = mergedFlowNodes.get(node.id);
      if (!existing) {
        mergedFlowNodes.set(node.id, { node, endpointIds: new Set([endpoint.id]) });
        continue;
      }
      existing.endpointIds.add(endpoint.id);
      if (flowNodeRepresentativeKey(node) < flowNodeRepresentativeKey(existing.node)) {
        existing.node = node;
      }
    }
  }

  // 被某条流标成 caller 的 ID 不允许从其它流混入下游节点。
  for (const callerId of callerIds) mergedFlowNodes.delete(callerId);

  const graphNodes: ContractGroupGraphNode[] = [];
  for (const endpoint of visibleEndpoints) {
    const flowNode = endpointFlowNodeById.get(endpoint.id)!;
    graphNodes.push({
      id: endpoint.id,
      role: "endpoint",
      kind: flowNode.kind,
      column: "endpoints",
      label: endpoint.label,
      flowNode,
      endpoint,
      endpointIds: [endpoint.id],
      hitCount: 1,
      isShared: false,
      sharedLabel: null,
      file: endpoint.file,
      line: endpoint.line,
      signature: endpoint.signature ?? flowNode.signature ?? null,
    });
  }

  for (const [id, entry] of mergedFlowNodes) {
    if (endpointNodeIds.has(id)) continue;
    const column = columnOfRole(entry.node.role);
    if (!column || column === "endpoints") continue;
    const endpointIds = [...entry.endpointIds].sort(compareText);
    const hitCount = endpointIds.length;
    const isShared = hitCount >= 2;
    graphNodes.push({
      id,
      role: entry.node.role,
      kind: entry.node.kind,
      column,
      label: qualifiedContractFlowLabel(entry.node),
      flowNode: entry.node,
      endpoint: null,
      endpointIds,
      hitCount,
      isShared,
      sharedLabel: isShared ? `${hitCount}/${visibleEndpoints.length} 个接口共享` : null,
      file: entry.node.file,
      line: entry.node.line,
      signature: entry.node.signature ?? null,
    });
  }

  const includedNodeIds = new Set(graphNodes.map((node) => node.id));

  const mergedEdges = new Map<string, { flowEdge: ContractFlowEdge; endpointIds: Set<string> }>();
  for (const endpoint of visibleEndpoints) {
    for (const edge of endpoint.flow.edges) {
      if (callerIds.has(edge.src) || callerIds.has(edge.dst)) continue;
      // 端点→DTO 语义边属于 L3 定义图，不进入 L2 共享下游。
      if (edge.contract_role != null) continue;
      if (!includedNodeIds.has(edge.src) || !includedNodeIds.has(edge.dst)) continue;
      const key = flowEdgeKey(edge);
      const existing = mergedEdges.get(key);
      if (existing) {
        existing.endpointIds.add(endpoint.id);
      } else {
        mergedEdges.set(key, { flowEdge: edge, endpointIds: new Set([endpoint.id]) });
      }
    }
  }

  const sortedEdgeEntries = [...mergedEdges.entries()].sort(([left], [right]) => compareText(left, right));
  const edges: ContractGroupGraphEdge[] = sortedEdgeEntries.map(([, entry], index) => ({
    id: `contract-group-edge:${index}:${entry.flowEdge.src}->${entry.flowEdge.dst}:${entry.flowEdge.relation}`,
    source: entry.flowEdge.src,
    target: entry.flowEdge.dst,
    flowEdge: entry.flowEdge,
    endpointIds: [...entry.endpointIds].sort(compareText),
  }));

  const nodesByColumn = new Map<ContractGroupColumnId, ContractGroupGraphNode[]>();
  for (const columnId of COLUMN_ORDER) nodesByColumn.set(columnId, []);
  for (const node of graphNodes) nodesByColumn.get(node.column)!.push(node);

  nodesByColumn.get("handlers")!.sort(compareNodeLabelThenId);
  nodesByColumn.get("services")!.sort(compareServicesThenResources);
  nodesByColumn.get("resources")!.sort(compareServicesThenResources);

  const columns: ContractGroupColumn[] = [];
  const orderedNodes: ContractGroupGraphNode[] = [];
  for (const columnId of COLUMN_ORDER) {
    const columnNodes = nodesByColumn.get(columnId)!;
    if (columnNodes.length === 0) continue;
    columns.push({
      id: columnId,
      title: COLUMN_TITLES[columnId],
      count: columnNodes.length,
      nodes: columnNodes,
    });
    orderedNodes.push(...columnNodes);
  }

  const sharedResources = [
    ...nodesByColumn.get("services")!,
    ...nodesByColumn.get("resources")!,
  ]
    .filter((node) => node.endpointIds.length >= 2)
    .sort(compareServicesThenResources);

  const commonPrefix = commonUrlPrefix(visibleEndpoints.map((endpoint) => endpoint.path));
  const groupEndpoints: ContractGroupEndpointItem[] = visibleEndpoints.map((endpoint) => {
    const handlers = endpointHandlers.get(endpoint.id) ?? [];
    const handlerIds = handlers.map((node) => node.id);
    const method = endpoint.method?.trim() || endpoint.protocol.toUpperCase();
    const shortPath = compactEndpointPath(endpoint.path, commonPrefix);
    return {
      id: endpoint.id,
      endpointId: endpoint.id,
      nodeId: endpoint.id,
      endpoint,
      method,
      path: endpoint.path,
      shortPath,
      label: `${method} ${endpoint.path}`,
      health: endpoint.health,
      deprecated: endpoint.deprecated,
      hasHandler: endpointHasHandler(endpoint, handlerIds),
      handlerIds,
    };
  });
  const groupEndpointById = new Map(groupEndpoints.map((item) => [item.id, item] as const));
  const handledGroupEndpoints = groupEndpoints.filter((item) => item.hasHandler);

  const deviations: ContractGroupDeviation[] = [];
  if (handledGroupEndpoints.length >= 2) {
    for (const serviceNode of nodesByColumn.get("services")!) {
      const handledIds = new Set(handledGroupEndpoints.map((item) => item.id));
      const coveredIds = serviceNode.endpointIds.filter((id) => handledIds.has(id));
      const hitCount = coveredIds.length;
      if (hitCount < 2 || hitCount * 2 < handledGroupEndpoints.length) continue;
      const coveredSet = new Set(coveredIds);
      const missingItems = handledGroupEndpoints.filter((item) => !coveredSet.has(item.id));
      if (missingItems.length === 0) continue;
      const missingEndpointIds = missingItems.map((item) => item.id);
      deviations.push({
        kind: "service-usage-gap",
        serviceId: serviceNode.id,
        serviceNodeId: serviceNode.id,
        serviceLabel: serviceNode.label,
        hitCount,
        handlerEndpointCount: handledGroupEndpoints.length,
        ratio: hitCount / handledGroupEndpoints.length,
        coveredEndpointIds: coveredIds,
        missingEndpointIds,
        missingEndpoints: missingEndpointIds
          .map((id) => groupEndpointById.get(id))
          .filter((item): item is ContractGroupEndpointItem => item !== undefined),
        message: `${serviceNode.label} 被 ${hitCount}/${handledGroupEndpoints.length} 个带处理方接口调用，${missingItems.length} 个接口未调用`,
      });
    }
  }

  return {
    endpointCount: visibleEndpoints.length,
    nodeCount: orderedNodes.length,
    columns,
    nodes: orderedNodes,
    edges,
    deviations,
    sharedResources,
    sharedResourceCount: sharedResources.length,
    groupEndpoints,
  };
}

/**
 * 从 `focusId` 分别沿入边做上游 BFS、沿出边做下游 BFS，返回两者并集。
 * 不跨越上游邻居继续往其其它下游分支扩散（即不会把焦点服务的兄弟服务误标亮）。
 * `focusId` 不在模型中时返回两个空集合。
 */
export function contractGroupConnectedIds(
  model: Pick<ContractGroupGraphModel, "nodes" | "edges">,
  focusId: string,
): ContractGroupConnectedIds {
  const nodes = new Set<string>();
  if (!model.nodes.some((node) => node.id === focusId)) return { nodes, edges: new Set() };

  const incoming = new Map<string, string[]>();
  const outgoing = new Map<string, string[]>();
  for (const edge of model.edges) {
    const outs = outgoing.get(edge.source) ?? [];
    outs.push(edge.target);
    outgoing.set(edge.source, outs);
    const ins = incoming.get(edge.target) ?? [];
    ins.push(edge.source);
    incoming.set(edge.target, ins);
  }

  const walk = (adjacency: ReadonlyMap<string, readonly string[]>): Set<string> => {
    const visited = new Set<string>([focusId]);
    const queue = [focusId];
    for (let head = 0; head < queue.length; head += 1) {
      const current = queue[head]!;
      for (const next of adjacency.get(current) ?? []) {
        if (visited.has(next)) continue;
        visited.add(next);
        queue.push(next);
      }
    }
    return visited;
  };

  for (const id of walk(incoming)) nodes.add(id);
  for (const id of walk(outgoing)) nodes.add(id);

  const edges = new Set<string>();
  for (const edge of model.edges) {
    if (nodes.has(edge.source) && nodes.has(edge.target)) edges.add(edge.id);
  }
  return { nodes, edges };
}
