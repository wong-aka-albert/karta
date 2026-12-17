/**
 * 契约视图的纯函数展示/过滤口径。
 *
 * 本文件包含:
 * - [`CONTRACT_PROTOCOLS`]/[`contractProtocolLabel`]/[`contractHealthLabel`] —协议与健康态文案;
 * - [`ContractHealthFilter`]/[`healthFilterOf`]/[`healthOfFilter`]/[`toggleProtocol`] —工具栏筛选;
 * - [`contractPartyKey`]/[`contractContainerKey`] —React Flow/ELK 节点命名空间（左右两侧同名容器不冲突）;
 * - [`handlersForEndpoint`]/[`callersForEndpoint`]/[`isFlowEntryHandler`] —真实边反推参与方与 Flow 联动资格;
 * - [`inspectorFromEndpoint`]/[`inspectorFromParty`]/[`pathEdgeFromContractEdge`] —Inspector 与边证据映射;
 * - [`contractActiveNodeCount`]/[`contractBudgetAssessment`] —活跃节点/边的柔性预算评估。
 *
 * 这些函数不依赖 React 或 ELK，便于直接用单测锁定口径。
 */

import type {
  ContractEdge,
  ContractEndpointCard,
  ContractHealth,
  ContractPartyNode,
  ContractProtocol,
  ContractsView,
  PathEdge,
} from "../api/types";
import type { InspectorNode } from "./ui";
import { budgetStatusOf, warnMessage, type BudgetAssessment } from "./budgetShared";
import { HARD_NODE_BUDGET } from "./expansion";

export const CONTRACT_PROTOCOLS: readonly ContractProtocol[] = ["http", "rpc", "mcp"];
export const CONTRACT_HEALTH: readonly ContractHealth[] = [
  "connected",
  "dangling_client",
  "orphan_server",
];

/**
 * 活跃节点软护栏:容器 + 端点 + 参与方。
 *
 * 默认端点预算 100 时，最坏情况约 100 端点 + 200 参与方 + 少量容器；
 * 400 留出余量又不至于让 React Flow/ELK 进入不可交互的规模。
 * 软护栏以上给「仍然渲染」确认（与架构画布同款），硬护栏复用 [`HARD_NODE_BUDGET`]（1,200）。
 */
export const CONTRACTS_NODE_BUDGET = 400;
/** 活跃边软护栏:core 本身最多 4,000 条（MAX_CONTRACT_EDGES），这里在布局前再收一道；边只提示不拦停。 */
export const CONTRACTS_EDGE_BUDGET = 2_000;

export type ContractHealthFilter = "all" | "connected" | "drift";

export function contractProtocolLabel(protocol: ContractProtocol): string {
  switch (protocol) {
    case "http":
      return "HTTP";
    case "rpc":
      return "RPC";
    case "mcp":
      return "MCP";
  }
}

export function contractHealthLabel(health: ContractHealth): {
  icon: string;
  text: string;
  className: string;
} {
  switch (health) {
    case "connected":
      return { icon: "✓", text: "已联通", className: "connected" };
    case "dangling_client":
      return { icon: "⚠", text: "悬空调用", className: "dangling_client" };
    case "orphan_server":
      return { icon: "○", text: "无站内调用方", className: "orphan_server" };
  }
}

/** 由 URL/recipe 的健康态数组恢复工具栏胶囊状态。 */
export function healthFilterOf(health: readonly ContractHealth[]): ContractHealthFilter {
  if (health.length === 1 && health[0] === "connected") return "connected";
  if (
    health.length === 2
    && health.includes("dangling_client")
    && health.includes("orphan_server")
  ) {
    return "drift";
  }
  return "all";
}

/** 工具栏胶囊 → core `ContractOptions.health`；`all` 用空数组表示。 */
export function healthOfFilter(filter: ContractHealthFilter): ContractHealth[] {
  switch (filter) {
    case "all":
      return [];
    case "connected":
      return ["connected"];
    case "drift":
      return ["dangling_client", "orphan_server"];
  }
}

/**
 * 协议胶囊切换:
 * - 空数组表示「全部」;从全部状态点击某协议 = 只选该协议;
 * - 再次点击已选协议 = 取消;取消到空 = 回到全部;
 * - 三种协议都选中等价于全部，规范化为空数组。
 */
export function toggleProtocol(
  current: readonly ContractProtocol[],
  protocol: ContractProtocol,
): ContractProtocol[] {
  const selected = new Set(current);
  if (selected.size === 0) return [protocol];
  if (selected.has(protocol)) {
    selected.delete(protocol);
  } else {
    selected.add(protocol);
  }
  const ordered = CONTRACT_PROTOCOLS.filter((item) => selected.has(item));
  return ordered.length === CONTRACT_PROTOCOLS.length ? [] : ordered;
}

/** 健康态筛选按钮的纯数据；左栏与测试共用一份文案，避免两处写法漂移。 */
export const HEALTH_PILLS: ReadonlyArray<{ filter: ContractHealthFilter; label: string }> = [
  { filter: "all", label: "全部" },
  { filter: "connected", label: "仅已联通" },
  { filter: "drift", label: "仅漂移/孤立" },
];

export function contractEndpointTitle(endpoint: Pick<ContractEndpointCard, "method" | "path">): string {
  return endpoint.method ? `${endpoint.method} ${endpoint.path}` : endpoint.path;
}

/** 左右两侧容器/参与方在 ELK 与 React Flow 中的稳定节点 ID。 */
export function contractPartyKey(party: Pick<ContractPartyNode, "side" | "id">): string {
  return `${party.side}:${party.id}`;
}

export function contractContainerKey(side: ContractPartyNode["side"], containerId: string): string {
  return `${side}:${containerId}`;
}

export function handlersForEndpoint(
  view: Pick<ContractsView, "parties" | "edges">,
  endpointId: string,
): ContractPartyNode[] {
  const parties = new Map<string, ContractPartyNode>();
  for (const party of view.parties) {
    if (party.side === "server") parties.set(party.id, party);
  }
  return view.edges
    .filter((edge) => edge.relation === "handled_by" && edge.src === endpointId)
    .map((edge) => parties.get(edge.dst))
    .filter((party): party is ContractPartyNode => party !== undefined);
}

export function callersForEndpoint(
  view: Pick<ContractsView, "parties" | "edges">,
  endpointId: string,
): ContractPartyNode[] {
  const parties = new Map<string, ContractPartyNode>();
  for (const party of view.parties) {
    if (party.side === "client") parties.set(party.id, party);
  }
  return view.edges
    .filter((edge) => edge.relation === "calls_endpoint" && edge.dst === endpointId)
    .map((edge) => parties.get(edge.src))
    .filter((party): party is ContractPartyNode => party !== undefined);
}

/**
 * 「展开执行流 →」只接受真实可执行的服务端 Handler。
 *
 * Flow 后端的 `entry` 必须是函数或方法；文件级 Handler（内联 match arm 的兜底）
 * 仍会在卡片上展示，但不提供一键跳转，避免跳到明确的错误态。
 */
export function isFlowEntryHandler(party: ContractPartyNode): boolean {
  return party.side === "server" && (party.kind === "function" || party.kind === "method");
}

export function inspectorFromEndpoint(endpoint: ContractEndpointCard): InspectorNode {
  return {
    id: endpoint.id,
    label: endpoint.label,
    kind: "api_endpoint",
    file: endpoint.file,
    line: endpoint.line,
    end_line: endpoint.line,
    ...(endpoint.signature ? { signature: endpoint.signature } : {}),
  };
}

export function inspectorFromParty(party: ContractPartyNode): InspectorNode {
  return {
    id: party.id,
    label: party.label,
    kind: party.kind,
    file: party.file,
    line: party.line,
    end_line: party.line,
  };
}

/** 契约边 → 现有 Inspector 的 `PathEdge` 证据形状。 */
export function pathEdgeFromContractEdge(edge: ContractEdge): PathEdge {
  return {
    src: edge.src,
    dst: edge.dst,
    relation: edge.relation,
    confidence: edge.confidence,
    line: edge.line,
    ...(edge.file === undefined ? {} : { file: edge.file }),
  };
}

export function contractEdgeTitle(edge: ContractEdge): string {
  const action = edge.relation === "calls_endpoint"
    ? "客户端调用"
    : edge.relation === "handled_by"
      ? "路由绑定"
      : edge.relation;
  return `${action} · ${edge.src} → ${edge.dst}`;
}

export function contractActiveNodeCount(
  view: Pick<ContractsView, "endpoints" | "parties" | "client_groups" | "server_groups">,
): number {
  // +1 是中间「契约端点总线」复合容器。
  return 1
    + view.endpoints.length
    + view.parties.length
    + view.client_groups.length
    + view.server_groups.length;
}

/** 柔性预算评估：软护栏以上给 warn（可「仍然渲染」），硬护栏（架构画布同款 1,200 节点）以上才 block。 */
export function contractBudgetAssessment(
  view: Pick<ContractsView, "endpoints" | "parties" | "client_groups" | "server_groups" | "edges">,
): BudgetAssessment {
  const nodes = contractActiveNodeCount(view);
  const nodeStatus = budgetStatusOf(nodes, CONTRACTS_NODE_BUDGET, HARD_NODE_BUDGET);
  if (nodeStatus === "block") {
    return {
      status: "block",
      message: `活跃节点 ${nodes} 超过硬护栏 ${HARD_NODE_BUDGET}；`
        + "请缩小 scope、协议或健康态范围，这里不渲染这张图。",
    };
  }
  const details: string[] = [];
  if (nodeStatus === "warn") {
    details.push(`活跃节点 ${nodes}（建议上限 ${CONTRACTS_NODE_BUDGET}）`);
  }
  // 边没有硬护栏：core 侧已在 MAX_CONTRACT_EDGES(=4,000) 封顶，超 2,000 只提示不拦停。
  if (view.edges.length > CONTRACTS_EDGE_BUDGET) {
    details.push(`契约边 ${view.edges.length}（建议上限 ${CONTRACTS_EDGE_BUDGET}）`);
  }
  if (details.length === 0) return { status: "allow", message: null };
  return {
    status: "warn",
    message: warnMessage(details, "可仍以当前规模渲染，或缩小 scope、协议或健康态范围。"),
  };
}

/** 是否设置了任何契约筛选（用于区分「无契约」与「筛掉了」两种空态）。 */
export function hasContractFilters(recipe: {
  contractProtocols: readonly ContractProtocol[];
  contractHealth: readonly ContractHealth[];
  contractScope: string | null;
  contractPathPrefix: string | null;
}): boolean {
  return recipe.contractProtocols.length > 0
    || recipe.contractHealth.length > 0
    || (recipe.contractScope ?? "").length > 0
    || (recipe.contractPathPrefix ?? "").length > 0;
}