/**
 * L1 契约全景纯模型：模块耦合摘要 + 按目录/业务域聚簇的响应式卡片网格。
 * 只汇总传入的真实端点、flow 与已投影的参与方/边，不生成图布局或猜测调用关系。
 */
import type {
  ContractEndpointCard,
  ContractGroupCard,
  ContractGroupSignalCounts,
  ContractsView,
} from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";

export interface ContractOverviewGroup {
  group: ContractGroupCard;
  endpoints: ContractEndpointCard[];
  downstreamServiceCount: number;
}

export interface ContractOverviewCluster {
  id: string;
  label: string;
  groups: ContractOverviewGroup[];
}

export interface ContractOverviewModel {
  groups: ContractOverviewGroup[];
  clusters: ContractOverviewCluster[];
  clientModuleCount: number;
  clientEndpointCount: number;
  serverModuleCount: number;
  serverEndpointCount: number;
  endpointCount: number;
}

function isDanger(endpoint: ContractEndpointCard): boolean {
  return endpoint.health === "dangling_client" || endpoint.signals.dangling_client;
}

function summarizeEndpoints(endpoints: readonly ContractEndpointCard[]): ContractGroupCard["summary"] {
  return {
    total_endpoints: endpoints.length,
    connected_count: endpoints.filter((endpoint) => endpoint.health === "connected").length,
    dangling_client_count: endpoints.filter(isDanger).length,
    orphan_server_count: endpoints.filter((endpoint) => endpoint.health === "orphan_server").length,
  };
}

function signalCounts(endpoints: readonly ContractEndpointCard[]): ContractGroupSignalCounts {
  return {
    dangling: endpoints.filter(isDanger).length,
    read_write: endpoints.filter((endpoint) => endpoint.signals.read_method_has_write_effect !== null).length,
    overlap: endpoints.filter((endpoint) => endpoint.signals.similar_endpoints.length > 0).length,
    cross_domain: endpoints.filter((endpoint) => endpoint.signals.cross_domain_drift.length > 0).length,
    deprecated: endpoints.filter((endpoint) => endpoint.deprecated).length,
  };
}

function endpointInGroup(endpoint: ContractEndpointCard, group: ContractGroupCard): boolean {
  if (endpoint.group_ids !== undefined) return endpoint.group_ids.includes(group.id);
  if (group.domain_id !== null && endpoint.domain_id === group.domain_id) return true;
  if (group.route_files.includes(endpoint.file)) return true;
  return group.prefix.length > 0 && endpoint.path.startsWith(group.prefix);
}

function uniqueEndpoints(endpoints: readonly ContractEndpointCard[]): ContractEndpointCard[] {
  const seen = new Set<string>();
  const result: ContractEndpointCard[] = [];
  for (const endpoint of endpoints) {
    if (seen.has(endpoint.id)) continue;
    seen.add(endpoint.id);
    result.push(endpoint);
  }
  return result;
}

function isUnresolvedGroup(group: Pick<ContractGroupCard, "label" | "route_files" | "domain_id" | "prefix">): boolean {
  return group.label === "未解析路由"
    || (group.route_files.length === 0 && group.domain_id === null && !group.prefix);
}

function clusterForGroup(group: ContractGroupCard): { id: string; label: string } {
  if (isUnresolvedGroup(group)) {
    return { id: "unresolved", label: "未解析路由" };
  }
  if (group.domain_id) return { id: `domain:${group.domain_id}`, label: group.domain_id };
  const label = group.label.replace(/\\/g, "/").replace(/\/$/, "");
  const parts = label.split("/").filter(Boolean);
  const parent = parts.length > 1 ? parts[parts.length - 2]! : "接口分组";
  const directory = parts.length > 1 ? parts.slice(0, -1).join("/") : parent;
  return { id: `directory:${directory}`, label: parent };
}

function moduleEndpointCounts(
  view: ContractsView,
  endpoints: readonly ContractEndpointCard[],
): { clients: Map<string, Set<string>>; servers: Map<string, Set<string>> } {
  const visibleIds = new Set(endpoints.map((endpoint) => endpoint.id));
  const partyContainers = new Map<string, string>(
    view.parties.map((party) => [`${party.side}|${party.id}`, party.container_id]),
  );
  const clients = new Map<string, Set<string>>();
  const servers = new Map<string, Set<string>>();
  const add = (target: Map<string, Set<string>>, container: string, endpointId: string) => {
    const bucket = target.get(container) ?? new Set<string>();
    bucket.add(endpointId);
    target.set(container, bucket);
  };
  for (const edge of view.edges) {
    if (edge.relation === "calls_endpoint" && visibleIds.has(edge.dst)) {
      const container = partyContainers.get(`client|${edge.src}`);
      if (container) add(clients, container, edge.dst);
    } else if (edge.relation === "handled_by" && visibleIds.has(edge.src)) {
      const container = partyContainers.get(`server|${edge.dst}`);
      if (container) add(servers, container, edge.src);
    }
  }
  return { clients, servers };
}

/** 当前过滤后的 L1；卡片端点、健康/微标、服务数与顶部摘要使用同一可见端点集合。 */
export function buildContractOverview(
  view: ContractsView,
  endpoints: readonly ContractEndpointCard[],
): ContractOverviewModel {
  const visible = uniqueEndpoints(endpoints);
  const groups: ContractOverviewGroup[] = [];
  for (const original of view.groups) {
    const members = visible.filter((endpoint) => endpointInGroup(endpoint, original));
    if (members.length === 0) continue;
    const group: ContractGroupCard = {
      ...original,
      signal_counts: signalCounts(members),
      summary: summarizeEndpoints(members),
    };
    groups.push({
      group,
      endpoints: members,
      downstreamServiceCount: new Set(
        members.flatMap((endpoint) => endpoint.flow.nodes
          .filter((node) => node.role === "service")
          .map((node) => node.id)),
      ).size,
    });
  }
  groups.sort((left, right) => {
    const leftUnresolved = isUnresolvedGroup(left.group) ? 0 : 1;
    const rightUnresolved = isUnresolvedGroup(right.group) ? 0 : 1;
    return leftUnresolved - rightUnresolved
      || Number(contractGroupHasAnySignal(right.group)) - Number(contractGroupHasAnySignal(left.group))
      || right.endpoints.length - left.endpoints.length
      || left.group.label.localeCompare(right.group.label)
      || left.group.id.localeCompare(right.group.id);
  });
  const clusters = new Map<string, ContractOverviewCluster>();
  for (const group of groups) {
    const clusterInfo = clusterForGroup(group.group);
    const cluster = clusters.get(clusterInfo.id) ?? { ...clusterInfo, groups: [] };
    cluster.groups.push(group);
    clusters.set(clusterInfo.id, cluster);
  }
  const sortedClusters = [...clusters.values()].sort((left, right) => (
    Number(right.id === "unresolved") - Number(left.id === "unresolved")
      || left.label.localeCompare(right.label)
      || left.id.localeCompare(right.id)
  ));
  const modules = moduleEndpointCounts(view, visible);
  return {
    groups,
    clusters: sortedClusters,
    clientModuleCount: modules.clients.size,
    clientEndpointCount: new Set([...modules.clients.values()].flatMap((ids) => [...ids])).size,
    serverModuleCount: modules.servers.size,
    serverEndpointCount: new Set([...modules.servers.values()].flatMap((ids) => [...ids])).size,
    endpointCount: visible.length,
  };
}

function contractGroupHasAnySignal(group: ContractGroupCard): boolean {
  return Object.values(group.signal_counts).some((count) => count > 0);
}

export function recipeForContractOverview(recipe: ViewRecipe): ViewRecipe {
  return {
    ...recipe,
    view: "contracts",
    contractDisplay: "overview",
    contractGroup: null,
    contractEndpoint: null,
  };
}

export function recipeForContractGroup(recipe: ViewRecipe, groupId: string): ViewRecipe {
  return {
    ...recipe,
    view: "contracts",
    contractDisplay: "group",
    contractGroup: groupId,
    contractEndpoint: null,
  };
}

export function recipeForContractEndpoint(
  recipe: ViewRecipe,
  endpointId: string,
  groupId: string | null = recipe.contractGroup,
): ViewRecipe {
  return {
    ...recipe,
    view: "contracts",
    contractDisplay: "endpoint",
    contractGroup: groupId,
    contractEndpoint: endpointId,
  };
}
