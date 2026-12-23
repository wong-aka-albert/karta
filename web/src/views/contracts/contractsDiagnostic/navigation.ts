import type {
  Confidence,
  ContractEndpointCard,
  ContractFlowNode,
  ContractGroupBy,
  ContractLocalFlow,
  ContractPartyNode,
  ContractSignalFilter,
  ContractTypeRef,
  ContractsView,
} from "../../../api/types";
import type { ViewRecipe } from "../../../state/recipe";
import type { InspectorNode } from "../../../shared/ui";
import { recipeForContractEndpoint } from "../contractsTopology";
import { cleanSignature } from "./catalog";
import { contractFlowCallerCallSite } from "./flow";

export function recipeWithContractSearch(recipe: ViewRecipe, search: string): ViewRecipe {
  return { ...recipe, contractSearch: search };
}

/** 切换分组维度后旧组/端点 ID 不再有效：清空二者并落到 L2 group 态；筛选与解析选项原样保留。 */
export function recipeWithContractGroupBy(recipe: ViewRecipe, groupBy: ContractGroupBy): ViewRecipe {
  if (recipe.contractGroupBy === groupBy) return recipe;
  return {
    ...recipe,
    contractDisplay: "group",
    contractGroupBy: groupBy,
    contractGroup: null,
    contractEndpoint: null,
  };
}

/** 目录接口行进入 L3：优先保留用户点击所在的分组上下文，多组共享端点绝不盲取另一个 first group。 */
export function recipeForContractCatalogEndpoint(
  recipe: ViewRecipe,
  endpointId: string,
  sectionGroupId: string | null,
  endpointGroupIds: readonly string[] = [],
): ViewRecipe {
  const groupId = sectionGroupId ?? recipe.contractGroup ?? endpointGroupIds[0] ?? null;
  return recipeForContractEndpoint(recipe, endpointId, groupId);
}

export function recipeWithContractSignal(
  recipe: ViewRecipe,
  signal: ContractSignalFilter,
): ViewRecipe {
  return { ...recipe, contractSignal: recipe.contractSignal === signal ? null : signal };
}

/** 单接口局部图里「展开执行流 →」：只以当前流向中第一个处理方为入口。 */
export function firstFlowHandler(flow: ContractLocalFlow): ContractFlowNode | null {
  return flow.nodes.find((node) => (
    node.role === "handler" && (node.kind === "function" || node.kind === "method")
  )) ?? null;
}

export function recipeForContractFlow(recipe: ViewRecipe, handlerId: string): ViewRecipe {
  return { ...recipe, view: "flow", focus: handlerId };
}

/** 点接口读/写表：直跳平级「数据模型」并聚焦真实表节点的局部 ERD。 */
export function recipeForContractTable(recipe: ViewRecipe, tableId: string): ViewRecipe {
  return {
    ...recipe,
    view: "data_model",
    dataDisplay: "table",
    dataFocusTable: tableId,
  };
}

/** 点接口发布的事件：直跳平级「异步事件」并聚焦真实事件通道。 */
export function recipeForContractEvent(recipe: ViewRecipe, eventId: string): ViewRecipe {
  return {
    ...recipe,
    view: "events",
    eventChannel: eventId,
  };
}

/**
 * 从单接口真实局部流向里反查副作用对应的图节点 ID。
 * 纯文本资源名或 `effect:...` 合成占位节点都不是目标视图的真实实体 ID，返回 null。
 */
function realEffectNodeId(
  flow: ContractLocalFlow,
  role: "table" | "event",
  kind: "db_table" | "event_channel",
  prefix: "table:" | "event:",
  resource: string,
): string | null {
  const trimmed = resource.trim();
  const raw = trimmed.toLowerCase();
  if (!raw) return null;
  // 调用方已给出规范实体 ID 时直接采用；裸资源名则必须在局部流向里命中真实图节点。
  if (trimmed.startsWith(prefix)) {
    const rest = trimmed.slice(prefix.length);
    if (rest.length > 0 && (role === "table" || rest.includes(":"))) return trimmed;
  }
  const normalized = raw.startsWith(prefix) ? raw.slice(prefix.length) : raw;
  if (!normalized) return null;
  const matches = flow.nodes
    .filter((node) => {
      if (node.role !== role || node.kind !== kind || !node.id.startsWith(prefix)) return false;
      const id = node.id.toLowerCase();
      const bareId = id.slice(prefix.length);
      const label = node.label.trim().toLowerCase();
      return id === raw
        || bareId === normalized
        || label === normalized
        || (role === "event" && id.endsWith(`:${normalized}`));
    })
    .sort((left, right) => left.id.localeCompare(right.id));
  return matches[0]?.id ?? null;
}

export function contractTableIdForResource(
  endpoint: Pick<ContractEndpointCard, "flow">,
  resource: string,
): string | null {
  return realEffectNodeId(endpoint.flow, "table", "db_table", "table:", resource);
}

export function contractEventIdForResource(
  endpoint: Pick<ContractEndpointCard, "flow">,
  resource: string,
): string | null {
  return realEffectNodeId(endpoint.flow, "event", "event_channel", "event:", resource);
}

// ---------------------------------------------------------------------------
// Inspector 映射
// ---------------------------------------------------------------------------

export function inspectorFromTypeRef(ref: ContractTypeRef): InspectorNode {
  return {
    id: ref.id,
    label: ref.label,
    kind: ref.kind,
    file: ref.file,
    line: ref.line,
    end_line: ref.line,
  };
}

export function inspectorFromFlowNode(node: ContractFlowNode): InspectorNode {
  const signature = cleanSignature(node.signature);
  return {
    id: node.id,
    label: node.label,
    kind: node.kind,
    file: node.file.trim().length > 0 ? node.file : null,
    line: node.line,
    end_line: node.line,
    ...(signature ? { signature } : {}),
  };
}

// ---------------------------------------------------------------------------
// 调用方证据
// ---------------------------------------------------------------------------

export interface ContractCallerEvidence {
  party: ContractPartyNode;
  moduleLabel: string;
  confidence: Confidence;
  file: string;
  line: number;
}

/** 从真实 `calls_endpoint` 边还原调用方：模块 + file:line + 置信度。 */
export function contractCallerEvidence(
  view: Pick<ContractsView, "parties" | "edges" | "client_groups">,
  endpointId: string,
): ContractCallerEvidence[] {
  const callers = new Map(
    view.parties.filter((party) => party.side === "client").map((party) => [party.id, party]),
  );
  const containers = new Map(view.client_groups.map((container) => [container.id, container]));
  const evidence: ContractCallerEvidence[] = [];
  for (const edge of view.edges) {
    if (edge.relation !== "calls_endpoint" || edge.dst !== endpointId) continue;
    const party = callers.get(edge.src);
    if (!party) continue;
    const container = containers.get(party.container_id);
    const moduleLabel = container?.label ?? party.container_id.replace(/^container:/, "");
    evidence.push({
      party,
      moduleLabel,
      confidence: edge.confidence,
      file: edge.file ?? party.file,
      line: edge.line,
    });
  }
  evidence.sort((left, right) => (
    left.moduleLabel.localeCompare(right.moduleLabel)
    || left.file.localeCompare(right.file)
    || left.line - right.line
    || left.party.id.localeCompare(right.party.id)
    || left.confidence.localeCompare(right.confidence)
  ));
  return evidence.filter((item, index) => {
    const previous = evidence[index - 1];
    return !previous
      || previous.party.id !== item.party.id
      || previous.file !== item.file
      || previous.line !== item.line
      || previous.confidence !== item.confidence;
  });
}

/** 点击调用方证据行时构造精确源码跳转对象：line 取真实调用边行号，而非文件节点第 1 行。 */
export function inspectorFromCallerEvidence(item: ContractCallerEvidence): InspectorNode {
  return {
    id: item.party.id,
    label: item.party.label,
    kind: item.party.kind,
    file: item.file,
    line: item.line,
    end_line: item.line,
    ...(item.party.signature ? { signature: item.party.signature } : {}),
  };
}

export interface ContractTestCallerEvidence {
  caller: ContractFlowNode;
  /** 真实测试调用边所在文件；缺失时为 null（不伪造定义行）。 */
  file: string | null;
  /** 真实测试调用边行号（聚合边取首个真实触发行）。 */
  line: number;
}

/**
 * 从 `endpoint.flow` 的真实 `is_test` caller 与其真实出边（calls_endpoint / Calls→handler）
 * 还原测试引用证据：只认真实标记与真实边，不靠名称猜测，不混入生产 caller 列表。
 */
export function contractTestCallerEvidence(
  endpoint: Pick<ContractEndpointCard, "id" | "flow">,
): ContractTestCallerEvidence[] {
  const nodes = Array.isArray(endpoint.flow?.nodes) ? endpoint.flow.nodes : [];
  const evidence: ContractTestCallerEvidence[] = [];
  const seen = new Set<string>();
  for (const caller of nodes) {
    if (!caller || caller.role !== "caller" || caller.is_test !== true || seen.has(caller.id)) continue;
    const site = contractFlowCallerCallSite(endpoint, caller);
    if (!site) continue;
    seen.add(caller.id);
    evidence.push({ caller, file: site.file, line: site.line });
  }
  evidence.sort((left, right) => (
    (left.file ?? "").localeCompare(right.file ?? "")
    || left.line - right.line
    || left.caller.id.localeCompare(right.caller.id)
  ));
  return evidence;
}

/** 点击测试引用行：精确跳到真实测试调用行（不落到测试函数定义首行）。 */
export function inspectorFromTestCallerEvidence(item: ContractTestCallerEvidence): InspectorNode {
  return {
    id: item.caller.id,
    label: item.caller.label,
    kind: item.caller.kind,
    file: item.file,
    line: item.line,
    end_line: item.line,
    ...(item.caller.signature ? { signature: item.caller.signature } : {}),
  };
}
