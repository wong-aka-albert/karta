/**
 * L3 契约定义图纯模型：数据规范化、handler 签名拆解、字段/变体摘要解析。
 *
 * 全部为确定性纯函数，不依赖 React / DOM / ELK / worker；供下一片 UI 与右栏直接使用。
 * 规范化的唯一事实来源是 `endpoint.flow` 的真实 nodes / edges，绝不补造节点或连线。
 */

import type {
  Confidence,
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowOccurrence,
  ContractLocalFlow,
  ContractTypeRole,
  EffectModality,
  NodeKind,
  PathEdge,
} from "../../../api/types";

// ---------------------------------------------------------------------------
// 通用文本工具
// ---------------------------------------------------------------------------

function compareText(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function isWhitespace(ch: string | undefined): boolean {
  return ch !== undefined && /\s/.test(ch);
}

function isIdentChar(ch: string | undefined): boolean {
  return ch !== undefined && /[A-Za-z0-9_$]/.test(ch);
}

/** `text[index] === '"'`：返回闭合引号之后的下标；未闭合时返回文本长度。 */
function skipDoubleQuoted(text: string, index: number): number {
  let cursor = index + 1;
  while (cursor < text.length) {
    const ch = text[cursor]!;
    if (ch === "\\") {
      cursor += 2;
      continue;
    }
    if (ch === '"') return cursor + 1;
    cursor += 1;
  }
  return text.length;
}

/** Rust 原始字符串 `r#"..."#`（含 `br#""#`）：命中时返回结束下标，否则 -1。 */
function rawStringEnd(text: string, index: number): number {
  let cursor = index;
  if (text[cursor] === "b" || text[cursor] === "c") cursor += 1;
  if (text[cursor] !== "r") return -1;
  cursor += 1;
  let hashes = 0;
  while (text[cursor] === "#") {
    hashes += 1;
    cursor += 1;
  }
  if (text[cursor] !== '"') return -1;
  const closing = `"${"#".repeat(hashes)}`;
  const found = text.indexOf(closing, cursor + 1);
  return found < 0 ? text.length : found + closing.length;
}

/**
 * 字符字面量 `'a'` / `'\n'` / `'\u{...}'` 的结束下标；生命周期 `'a` 返回 -1。
 * 避免把 `&'a T` 误当字符字面量吞掉后续参数。
 */
function charLiteralEnd(text: string, index: number): number {
  if (text[index] !== "'") return -1;
  const next = text[index + 1];
  if (next === undefined) return -1;
  if (next === "\\") {
    let cursor = index + 2;
    const limit = Math.min(text.length, index + 16);
    while (cursor < limit) {
      if (text[cursor] === "'") return cursor + 1;
      if (text[cursor] === "\\") {
        cursor += 2;
        continue;
      }
      cursor += 1;
    }
    return -1;
  }
  if (text[index + 2] === "'") return index + 3;
  // 非 BMP 字符（如 emoji）占两个 UTF-16 code unit。
  const code = text.charCodeAt(index + 1);
  if (code >= 0xd800 && code <= 0xdbff && text[index + 3] === "'") return index + 4;
  return -1;
}

/** 扫描循环内统一的跳过逻辑：命中字符串/字符/原始字符串时返回新的下标，否则返回原下标。 */
function skipQuoted(text: string, index: number): number {
  const ch = text[index];
  if (ch === '"') return skipDoubleQuoted(text, index);
  if (ch === "'") {
    const end = charLiteralEnd(text, index);
    return end > 0 ? end : index;
  }
  if (ch === "r" || ch === "b" || ch === "c") {
    const end = rawStringEnd(text, index);
    return end > 0 ? end : index;
  }
  return index;
}

// ---------------------------------------------------------------------------
// 1. L3 定义图数据规范化
// ---------------------------------------------------------------------------

export interface ContractDefinitionModel {
  /** 规范化后的真实 nodes / edges（节点按 id 去重，边按语义键聚合并过滤悬空）。 */
  flow: ContractLocalFlow;
  endpointNode: ContractFlowNode | null;
  nodes: ContractFlowNode[];
  edges: ContractFlowEdge[];
  dtoNodes: ContractFlowNode[];
  tableNodes: ContractFlowNode[];
  productionCallers: ContractFlowNode[];
  testCallers: ContractFlowNode[];
  /**
   * L3 画布展示模型（与原始规范化事实分离）：
   * 保留全部真实节点与真实边（单/多/零处理方统一，不做任何约简），仅把入参 DTO 的
   * `references + contract_role=request` 边显示反转为 DTO → 主卡，其余关系、方向与证据原样保留。
   * `nodes / edges / flow` 仍保留原始规范化事实，供角色推导、证据与旧断言使用。
   */
  display: ContractDefinitionDisplayModel;
}

/**
 * L3 画布展示模型。
 *
 * - 所有真实节点全部保留，包括每个独立 `role: "handler"` 节点；单/多/零处理方逻辑统一，不做约简；
 * - 全部真实边保留：`handled_by`（主卡 → 处理方）、处理方 → service/table/event/external 的 calls/effects、
 *   caller → handler/endpoint 等均为真实方向与真实 src/dst；
 * - 仅把原始 `references` + `contract_role === "request"` 的 endpoint → DTO 边翻成
 *   `dto → endpoint`（输入流向从左向右连入主卡），真实证据字段 / role 原样保留；
 * - response / error / reference 仍为 endpoint → DTO，`has_field` 仍为 parent → child。
 */
export interface ContractDefinitionDisplayModel {
  nodes: ContractFlowNode[];
  edges: ContractFlowEdge[];
  endpointNode: ContractFlowNode | null;
  /** 原始 handler 节点 id（原始顺序；仅作事实统计，全部保留为独立展示节点）。 */
  handlerIds: string[];
  /** 原始规范化 flow 中的 handler 节点总数（事实统计）。 */
  handlerCount: number;
  /** 基于原始规范化 flow 推导的 DTO 语义（request / response / error / reference）。 */
  dtoSemantics: Map<string, ContractDtoSemantics>;
}

function resolveContractEndpointNode(
  nodes: readonly ContractFlowNode[],
  endpointId?: string | null,
): ContractFlowNode | null {
  const explicit = typeof endpointId === "string" && endpointId.length > 0 ? endpointId : null;
  if (explicit !== null) {
    const exact = nodes.find((node) => node.id === explicit && node.role !== "caller");
    if (exact) return exact;
  }
  return nodes.find((node) => node.role === "endpoint") ?? null;
}

function normalizeContractRole(value: ContractTypeRole | null | undefined): ContractTypeRole | null {
  return value === "request" || value === "response" || value === "error" || value === "reference"
    ? value
    : null;
}

function normalizeModality(value: EffectModality | null | undefined): EffectModality | null {
  return value === "must" || value === "may" ? value : null;
}

function normalizeConfidence(value: Confidence | null | undefined): Confidence {
  return value === "INFERRED" ? "INFERRED" : "EXTRACTED";
}

function mergeModality(
  left: EffectModality | null,
  right: EffectModality | null,
): EffectModality | null {
  if (left === "must" || right === "must") return "must";
  if (left === "may" || right === "may") return "may";
  return null;
}

/** 与 Rust `Confidence` 的 Ord 一致：EXTRACTED 强于 INFERRED，合并取更强证据。 */
function mergeConfidence(left: Confidence, right: Confidence): Confidence {
  return left === "EXTRACTED" || right === "EXTRACTED" ? "EXTRACTED" : "INFERRED";
}

function normalizeOccurrence(raw: ContractFlowOccurrence): ContractFlowOccurrence {
  const file = typeof raw.file === "string" && raw.file.trim().length > 0 ? raw.file : null;
  const line = typeof raw.line === "number" && Number.isFinite(raw.line) ? Math.trunc(raw.line) : 0;
  return { file, line };
}

function compareOccurrence(left: ContractFlowOccurrence, right: ContractFlowOccurrence): number {
  if (left.file === null && right.file !== null) return -1;
  if (left.file !== null && right.file === null) return 1;
  if (left.file !== null && right.file !== null) {
    const fileOrder = compareText(left.file, right.file);
    if (fileOrder !== 0) return fileOrder;
  }
  return left.line - right.line;
}

function sortUniqueOccurrences(occurrences: readonly ContractFlowOccurrence[]): ContractFlowOccurrence[] {
  const sorted = occurrences
    .map((occurrence) => normalizeOccurrence(occurrence))
    .filter((occurrence) => occurrence.file !== null || occurrence.line > 0)
    .sort(compareOccurrence);
  const unique: ContractFlowOccurrence[] = [];
  for (const occurrence of sorted) {
    const previous = unique[unique.length - 1];
    if (previous && previous.file === occurrence.file && previous.line === occurrence.line) continue;
    unique.push(occurrence);
  }
  return unique;
}

function primaryOccurrence(edge: Pick<ContractFlowEdge, "file" | "line">): ContractFlowOccurrence | null {
  const file = typeof edge.file === "string" && edge.file.trim().length > 0 ? edge.file : null;
  const line = typeof edge.line === "number" && Number.isFinite(edge.line) ? Math.trunc(edge.line) : 0;
  return file !== null || line > 0 ? { file, line } : null;
}

/**
 * 一条 flow 边的全部真实触发行（稳定排序去重）。
 *
 * 优先使用后端聚合的 `occurrences`；旧夹具没有该字段时退回主位置一项。
 * 合成 effect 边既无 occurrences 也无真实 file/line 时返回空数组，不编造行号。
 */
export function contractFlowOccurrences(edge: ContractFlowEdge): ContractFlowOccurrence[] {
  const provided = Array.isArray(edge.occurrences) ? edge.occurrences : [];
  if (provided.length > 0) {
    const normalized = sortUniqueOccurrences(provided);
    if (normalized.length > 0) return normalized;
  }
  const primary = primaryOccurrence(edge);
  return primary ? [primary] : [];
}

/** 聚合边计数（缺省 / 旧夹具至少为 1）；用于标签 `×N`。 */
export function contractFlowCallCount(edge: ContractFlowEdge): number {
  const explicit = typeof edge.call_count === "number" && Number.isFinite(edge.call_count)
    ? Math.trunc(edge.call_count)
    : 0;
  return Math.max(1, contractFlowOccurrences(edge).length, explicit);
}

/** 每个真实 occurrence 一条 PathEdge；保留 relation / confidence / file / line。 */
export function contractFlowEdgeLinks(edge: ContractFlowEdge): PathEdge[] {
  return contractFlowOccurrences(edge).map((occurrence) => ({
    src: edge.src,
    dst: edge.dst,
    relation: edge.relation,
    confidence: edge.confidence,
    ...(occurrence.file !== null ? { file: occurrence.file } : {}),
    line: occurrence.line,
  }));
}

function normalizeFlowNodes(nodes: readonly ContractFlowNode[]): ContractFlowNode[] {
  const seen = new Set<string>();
  const result: ContractFlowNode[] = [];
  for (const node of nodes) {
    if (!node || typeof node.id !== "string" || seen.has(node.id)) continue;
    seen.add(node.id);
    result.push({ ...node, is_test: node.is_test === true });
  }
  return result;
}

interface EdgeAccumulator {
  src: string;
  dst: string;
  relation: ContractFlowEdge["relation"];
  confidence: Confidence;
  effect: ContractFlowEdge["effect"];
  modality: EffectModality | null;
  callCount: number;
  occurrences: ContractFlowOccurrence[];
  contractRole: ContractTypeRole | null;
}

function effectiveCallCount(occurrences: readonly ContractFlowOccurrence[], fallback: number): number {
  if (occurrences.length === 0) return Math.max(1, Math.trunc(fallback));
  return occurrences.length;
}

/**
 * 防御性聚合：按 `(src, dst, relation, contract_role)` 合并为单边，与后端语义一致。
 *
 * - calls 等普通边 `contract_role` 为 null；只有端点→DTO 语义边带角色。
 * - `call_count`：有真实 occurrences 时等于去重后的行数；否则至少为 1（合成 effect）。
 * - 已是后端聚合结果的边再规范化应幂等：相同 occurrences 不重复计数、不虚增。
 * - Must 压过 May；effect 保留已有非空值；置信度取更强证据；主位置取排序后的首行。
 */
function normalizeFlowEdges(
  edges: readonly ContractFlowEdge[],
  nodeIds: ReadonlySet<string>,
): ContractFlowEdge[] {
  const byKey = new Map<string, EdgeAccumulator>();
  const ordered: EdgeAccumulator[] = [];
  for (const raw of edges) {
    if (!raw || !nodeIds.has(raw.src) || !nodeIds.has(raw.dst)) continue;
    const role = normalizeContractRole(raw.contract_role);
    const occurrences = contractFlowOccurrences(raw);
    const explicitCount = typeof raw.call_count === "number" && Number.isFinite(raw.call_count)
      ? Math.trunc(raw.call_count)
      : 0;
    const incomingCount = effectiveCallCount(occurrences, Math.max(explicitCount, 1));
    const key = [raw.src, raw.dst, raw.relation, role ?? ""].join("\u0000");
    const existing = byKey.get(key);
    if (!existing) {
      const accumulator: EdgeAccumulator = {
        src: raw.src,
        dst: raw.dst,
        relation: raw.relation,
        confidence: normalizeConfidence(raw.confidence),
        effect: raw.effect ?? null,
        modality: normalizeModality(raw.modality),
        callCount: incomingCount,
        occurrences: occurrences.map((occurrence) => ({ ...occurrence })),
        contractRole: role,
      };
      byKey.set(key, accumulator);
      ordered.push(accumulator);
      continue;
    }
    const mergedOccurrences = sortUniqueOccurrences([...existing.occurrences, ...occurrences]);
    existing.occurrences = mergedOccurrences;
    existing.callCount = effectiveCallCount(
      mergedOccurrences,
      Math.max(existing.callCount, incomingCount),
    );
    if (existing.effect === null) existing.effect = raw.effect ?? null;
    existing.modality = mergeModality(existing.modality, normalizeModality(raw.modality));
    existing.confidence = mergeConfidence(existing.confidence, normalizeConfidence(raw.confidence));
  }

  return ordered.map((accumulator) => {
    const first = accumulator.occurrences[0];
    const line = first ? first.line : 0;
    const file = first ? (first.file ?? undefined) : undefined;
    return {
      src: accumulator.src,
      dst: accumulator.dst,
      relation: accumulator.relation,
      confidence: accumulator.confidence,
      ...(file !== undefined ? { file } : {}),
      line,
      effect: accumulator.effect,
      modality: accumulator.modality,
      call_count: accumulator.callCount,
      occurrences: accumulator.occurrences.map((occurrence) => ({ ...occurrence })),
      contract_role: accumulator.contractRole,
    };
  });
}

/** 仅做规范化（去重 / 聚合 / 过滤悬空边），保持真实节点与边的首次出现顺序。 */
export function normalizeContractFlow(flow: ContractLocalFlow): ContractLocalFlow {
  const nodes = normalizeFlowNodes(Array.isArray(flow?.nodes) ? flow.nodes : []);
  const nodeIds = new Set(nodes.map((node) => node.id));
  const edges = normalizeFlowEdges(Array.isArray(flow?.edges) ? flow.edges : [], nodeIds);
  return { nodes, edges };
}

// ---------------------------------------------------------------------------
// 1b. DTO 语义角色：endpoint→dto contract_role 优先，沿真实 HasField 继承最近根角色
// ---------------------------------------------------------------------------

export type ContractDtoRoleOrigin = "direct" | "inherited" | "default";

export interface ContractDtoSemantics {
  role: ContractTypeRole;
  roleLabel: string;
  roleCode: string;
  roleOrigin: ContractDtoRoleOrigin;
  isNested: boolean;
}

export const CONTRACT_DTO_ROLE_LABELS: Record<ContractTypeRole, string> = {
  request: "入参结构",
  response: "返回结构",
  error: "错误类型",
  reference: "引用类型",
};

/** 仅作数据/兼容口径保留；L3 卡片视觉只显示简洁中文角色，不再渲染英文角色代码。 */
export const CONTRACT_DTO_ROLE_CODES: Record<ContractTypeRole, string> = {
  request: "REQUEST",
  response: "RESPONSE",
  error: "ERROR",
  reference: "REFERENCE",
};

const DEFAULT_DTO_SEMANTICS: ContractDtoSemantics = {
  role: "reference",
  roleLabel: CONTRACT_DTO_ROLE_LABELS.reference,
  roleCode: CONTRACT_DTO_ROLE_CODES.reference,
  roleOrigin: "default",
  isNested: false,
};

export function contractDtoRoleLabel(role: ContractTypeRole | null | undefined): string {
  return role ? CONTRACT_DTO_ROLE_LABELS[role] : CONTRACT_DTO_ROLE_LABELS.reference;
}

export function contractDtoRoleCode(role: ContractTypeRole | null | undefined): string {
  return role ? CONTRACT_DTO_ROLE_CODES[role] : CONTRACT_DTO_ROLE_CODES.reference;
}

function dtoSemantics(role: ContractTypeRole, origin: ContractDtoRoleOrigin, isNested: boolean): ContractDtoSemantics {
  return {
    role,
    roleLabel: CONTRACT_DTO_ROLE_LABELS[role],
    roleCode: CONTRACT_DTO_ROLE_CODES[role],
    roleOrigin: origin,
    isNested,
  };
}

/**
 * 为流内每个 DTO 推导语义角色：
 * 1. 直接 endpoint→dto 的 `contract_role` 最优先；
 * 2. 其余沿真实 `has_field` 边从已定角色的父节点继承最近根角色，并标记 `isNested`；
 * 3. 无任何依据保持 `reference`，绝不按类型名猜。
 */
export function contractDefinitionDtoSemantics(
  flow: Pick<ContractLocalFlow, "nodes" | "edges"> | null | undefined,
  endpointId?: string | null,
): Map<string, ContractDtoSemantics> {
  const result = new Map<string, ContractDtoSemantics>();
  if (!flow) return result;
  const normalized = normalizeContractFlow({
    nodes: Array.isArray(flow.nodes) ? flow.nodes : [],
    edges: Array.isArray(flow.edges) ? flow.edges : [],
  });
  const dtoIds = new Set(normalized.nodes.filter((node) => node.role === "dto").map((node) => node.id));
  if (dtoIds.size === 0) return result;
  const explicitEndpointId = typeof endpointId === "string" && endpointId.length > 0 ? endpointId : null;
  const endpointNode = explicitEndpointId
    ? normalized.nodes.find((node) => node.id === explicitEndpointId && node.role !== "caller") ?? null
    : normalized.nodes.find((node) => node.role === "endpoint") ?? null;

  const directRoles = new Map<string, ContractTypeRole>();
  if (endpointNode) {
    for (const edge of normalized.edges) {
      if (edge.src !== endpointNode.id || !edge.contract_role) continue;
      if (!dtoIds.has(edge.dst)) continue;
      if (!directRoles.has(edge.dst)) directRoles.set(edge.dst, edge.contract_role);
    }
  }

  const children = new Map<string, string[]>();
  for (const edge of normalized.edges) {
    if (edge.relation !== "has_field") continue;
    if (!dtoIds.has(edge.src) || !dtoIds.has(edge.dst)) continue;
    const list = children.get(edge.src);
    if (list) {
      if (!list.includes(edge.dst)) list.push(edge.dst);
    } else {
      children.set(edge.src, [edge.dst]);
    }
  }

  const queue: Array<{ id: string; role: ContractTypeRole }> = [];
  for (const [id, role] of directRoles) {
    result.set(id, dtoSemantics(role, "direct", false));
    queue.push({ id, role });
  }
  for (let cursor = 0; cursor < queue.length; cursor += 1) {
    const current = queue[cursor]!;
    for (const childId of children.get(current.id) ?? []) {
      if (directRoles.has(childId) || result.has(childId)) continue;
      result.set(childId, dtoSemantics(current.role, "inherited", true));
      queue.push({ id: childId, role: current.role });
    }
  }
  // 没有任何直接角色的 DTO 根保持 reference；其 HasField 子节点仍属于真实嵌套，标 isNested。
  const unresolved = new Set<string>();
  for (const id of dtoIds) if (!result.has(id)) unresolved.add(id);
  if (unresolved.size > 0) {
    const hasUnresolvedParent = new Set<string>();
    for (const [parentId, childIds] of children) {
      if (!unresolved.has(parentId)) continue;
      for (const childId of childIds) {
        if (unresolved.has(childId)) hasUnresolvedParent.add(childId);
      }
    }
    const fallbackQueue: Array<{ id: string; role: ContractTypeRole }> = [];
    for (const id of dtoIds) {
      if (!unresolved.has(id) || hasUnresolvedParent.has(id)) continue;
      result.set(id, { ...DEFAULT_DTO_SEMANTICS });
      fallbackQueue.push({ id, role: "reference" });
    }
    for (let cursor = 0; cursor < fallbackQueue.length; cursor += 1) {
      const current = fallbackQueue[cursor]!;
      for (const childId of children.get(current.id) ?? []) {
        if (!unresolved.has(childId) || result.has(childId)) continue;
        result.set(childId, dtoSemantics(current.role, "inherited", true));
        fallbackQueue.push({ id: childId, role: current.role });
      }
    }
    // 纯环（无根）仍保持 reference，避免无限遍历。
    for (const id of unresolved) {
      if (!result.has(id)) result.set(id, { ...DEFAULT_DTO_SEMANTICS });
    }
  }
  return result;
}

/** 单 DTO 节点语义（UI 与尺寸共用）；非 DTO 或无依据时保持 reference。 */
export function contractFlowDtoSemantics(
  node: ContractFlowNode,
  endpoint?: Pick<ContractEndpointCard, "id" | "flow"> | null,
): ContractDtoSemantics {
  if (!node || node.role !== "dto" || !endpoint) return { ...DEFAULT_DTO_SEMANTICS };
  const map = contractDefinitionDtoSemantics(endpoint.flow, endpoint.id);
  return map.get(node.id) ?? { ...DEFAULT_DTO_SEMANTICS };
}

/**
 * 由真实 flow 构建 L3 画布展示模型（确定性纯函数，不造节点、不造边、不造调用次数）。
 */
export function buildContractDefinitionDisplay(
  flow: ContractLocalFlow,
  endpointId?: string | null,
): ContractDefinitionDisplayModel {
  const normalized = normalizeContractFlow(flow ?? { nodes: [], edges: [] });
  const endpointNode = resolveContractEndpointNode(normalized.nodes, endpointId);
  const handlers = normalized.nodes.filter((node) => node.role === "handler");
  const handlerIds = handlers.map((node) => node.id);
  const dtoSemantics = contractDefinitionDtoSemantics(normalized, endpointNode?.id ?? null);
  // 统一逻辑：不做单处理方约简，所有真实节点（含每个 handler）与真实边全部保留。
  const displayNodes = normalized.nodes.map((node) => ({ ...node }));
  const displayRoleById = new Map(displayNodes.map((node) => [node.id, node.role] as const));
  // 仅入参 DTO 方向在展示中向右连入主卡：翻转 references + contract_role=request 的 endpoint→DTO 边。
  // 其余 handled_by / calls / reads_table / publishes_event / has_field 等一律保持真实 src/dst。
  const oriented = (endpointNode ? normalized.edges : []).map((edge) => (
    edge.relation === "references"
    && edge.contract_role === "request"
    && edge.src === endpointNode!.id
    && edge.dst !== endpointNode!.id
    && displayRoleById.get(edge.dst) === "dto"
      ? { ...edge, src: edge.dst, dst: edge.src }
      : { ...edge }
  ));
  // 端点缺失时也原样保留全部真实边（仅克隆，不反向）。
  const allEdges = endpointNode ? oriented : normalized.edges.map((edge) => ({ ...edge }));
  const displayNodeIds = new Set(displayNodes.map((node) => node.id));
  const edges = normalizeFlowEdges(allEdges, displayNodeIds);
  return {
    nodes: displayNodes,
    edges,
    endpointNode,
    handlerIds,
    handlerCount: handlers.length,
    dtoSemantics,
  };
}

/**
 * 以 `endpoint.flow` 的真实 nodes / edges 构建 L3 定义图模型。
 *
 * `flow / nodes / edges` 保留原始规范化事实；`display` 是画布展示模型（保留全部真实节点与
 * 每个独立 handler、仅入参 DTO 边显示反向）。端点节点缺失时只兼容取真实 `role: "endpoint"` 节点；
 * 不存在则 `endpointNode = null`，绝不伪造 DTO / service / 表 / handler 节点。`is_test` 缺省视为 false。
 */
export function buildContractDefinitionModel(endpoint: ContractEndpointCard): ContractDefinitionModel {
  const flow = normalizeContractFlow(endpoint.flow ?? { nodes: [], edges: [] });
  const display = buildContractDefinitionDisplay(flow, endpoint.id);
  const endpointNode = display.endpointNode;
  const dtoNodes = flow.nodes.filter((node) => node.role === "dto");
  const tableNodes = flow.nodes.filter((node) => node.role === "table");
  const productionCallers = flow.nodes.filter((node) => node.role === "caller" && !node.is_test);
  const testCallers = flow.nodes.filter((node) => node.role === "caller" && node.is_test);
  return {
    flow,
    endpointNode,
    nodes: flow.nodes,
    edges: flow.edges,
    dtoNodes,
    tableNodes,
    productionCallers,
    testCallers,
    display,
  };
}

// ---------------------------------------------------------------------------
// 2. Handler 签名拆解
// ---------------------------------------------------------------------------

export interface ContractSignatureInput {
  raw: string;
  name: string | null;
  kind: "request" | "injected" | "other";
}

export interface ParsedContractHandlerSignature {
  raw: string;
  handlerName: string;
  inputs: ContractSignatureInput[];
  /** request + other：不含框架注入的入参展示。 */
  clientInputs: ContractSignatureInput[];
  injectedInputs: ContractSignatureInput[];
  returnType: string | null;
  /** Result 成功侧或普通返回；无返回 / `()` 时为 null。 */
  successType: string | null;
  /** Result Err 侧；非 Result 或单泛型 Result<T> 时为 null（不猜）。 */
  errorType: string | null;
  /**
   * Rust `fn` 头与参数列表已成功拆解（空参也算拆解成功）；非 Rust / 残缺签名 false。
   * UI 只在 true 时展示「无入参」，false 时必须展示 raw 原文，不能只剩函数名。
   */
  structured: boolean;
}

const FRAMEWORK_INJECTED_EXTRACTORS = new Set([
  "State",
  "Extension",
  "ConnectInfo",
  "HttpRequest",
  "Request",
  "HeaderMap",
  "Method",
  "Uri",
  "OriginalUri",
  "Host",
  "SocketAddr",
  "RemoteAddr",
]);

const CLIENT_REQUEST_EXTRACTORS = new Set([
  "Path",
  "Query",
  "Json",
  "Form",
  "Multipart",
  "RawForm",
  "RawQuery",
  "NdJson",
  "TypedHeader",
]);

interface RustFnHeader {
  name: string;
  nameEnd: number;
}

function findRustFnHeader(text: string): RustFnHeader | null {
  const match = /\bfn\s+(?:r#)?([A-Za-z_][A-Za-z0-9_]*)/.exec(text);
  if (!match) return null;
  return { name: match[1]!, nameEnd: match.index + match[0].length };
}

function findMatchingGenericAngle(text: string, openIndex: number): number {
  let angle = 1;
  let round = 0;
  let square = 0;
  let curly = 0;
  for (let cursor = openIndex + 1; cursor < text.length; cursor += 1) {
    const skipped = skipQuoted(text, cursor);
    if (skipped > cursor) {
      cursor = skipped - 1;
      continue;
    }
    const ch = text[cursor]!;
    if (ch === "(") {
      round += 1;
      continue;
    }
    if (ch === ")") {
      round = Math.max(0, round - 1);
      continue;
    }
    if (ch === "[") {
      square += 1;
      continue;
    }
    if (ch === "]") {
      square = Math.max(0, square - 1);
      continue;
    }
    if (ch === "{") {
      curly += 1;
      continue;
    }
    if (ch === "}") {
      curly = Math.max(0, curly - 1);
      continue;
    }
    if (round !== 0 || square !== 0 || curly !== 0) continue;
    if (ch === "<" && text[cursor + 1] !== "=") {
      angle += 1;
      continue;
    }
    if (ch === ">") {
      if (cursor > 0 && text[cursor - 1] === "-") continue;
      angle -= 1;
      if (angle === 0) return cursor;
    }
  }
  return -1;
}

function findParamsOpen(text: string, nameEnd: number): number {
  let cursor = nameEnd;
  while (cursor < text.length && isWhitespace(text[cursor])) cursor += 1;
  if (text[cursor] === "<") {
    const close = findMatchingGenericAngle(text, cursor);
    if (close < 0) return -1;
    cursor = close + 1;
    while (cursor < text.length && isWhitespace(text[cursor])) cursor += 1;
  }
  return text[cursor] === "(" ? cursor : -1;
}

interface ParameterListScan {
  params: string[];
  closeIndex: number;
}

/** 按顶层逗号切参数列表：忽略泛型尖括号、圆/方/花括号、字符串与字符字面量内的逗号。 */
function scanParameterList(text: string, openIndex: number): ParameterListScan | null {
  const params: string[] = [];
  let round = 1;
  let square = 0;
  let curly = 0;
  let angle = 0;
  let segmentStart = openIndex + 1;
  for (let cursor = openIndex + 1; cursor < text.length; cursor += 1) {
    const skipped = skipQuoted(text, cursor);
    if (skipped > cursor) {
      cursor = skipped - 1;
      continue;
    }
    const ch = text[cursor]!;
    if (ch === "(") {
      round += 1;
      continue;
    }
    if (ch === ")") {
      round -= 1;
      if (round === 0) {
        const tail = text.slice(segmentStart, cursor);
        if (tail.trim().length > 0) params.push(tail);
        return { params, closeIndex: cursor };
      }
      continue;
    }
    if (ch === "[") {
      square += 1;
      continue;
    }
    if (ch === "]") {
      square = Math.max(0, square - 1);
      continue;
    }
    if (ch === "{") {
      curly += 1;
      continue;
    }
    if (ch === "}") {
      curly = Math.max(0, curly - 1);
      continue;
    }
    if (round !== 1 || square !== 0 || curly !== 0) continue;
    if (ch === "<" && text[cursor + 1] !== "=") {
      angle += 1;
      continue;
    }
    if (ch === ">") {
      if (cursor > 0 && text[cursor - 1] === "-") continue;
      if (angle > 0) angle -= 1;
      continue;
    }
    if (ch === "," && angle === 0) {
      const segment = text.slice(segmentStart, cursor);
      if (segment.trim().length > 0) params.push(segment);
      segmentStart = cursor + 1;
    }
  }
  return null;
}

function stripLeadingAttributes(text: string): string {
  let cursor = 0;
  for (;;) {
    while (cursor < text.length && isWhitespace(text[cursor])) cursor += 1;
    if (text[cursor] !== "#") break;
    let open = cursor + 1;
    if (text[open] === "!") open += 1;
    if (text[open] !== "[") break;
    let depth = 0;
    let end = -1;
    for (let i = open; i < text.length; i += 1) {
      const skipped = skipQuoted(text, i);
      if (skipped > i) {
        i = skipped - 1;
        continue;
      }
      if (text[i] === "[") depth += 1;
      if (text[i] === "]") {
        depth -= 1;
        if (depth === 0) {
          end = i + 1;
          break;
        }
      }
    }
    if (end < 0) break;
    cursor = end;
  }
  return text.slice(cursor);
}

/** 找顶层单冒号（跳过 `::` 路径分隔、括号/泛型内部）。 */
function findTopLevelColon(text: string): number {
  let round = 0;
  let square = 0;
  let curly = 0;
  let angle = 0;
  for (let cursor = 0; cursor < text.length; cursor += 1) {
    const skipped = skipQuoted(text, cursor);
    if (skipped > cursor) {
      cursor = skipped - 1;
      continue;
    }
    const ch = text[cursor]!;
    if (ch === "(") {
      round += 1;
      continue;
    }
    if (ch === ")") {
      round = Math.max(0, round - 1);
      continue;
    }
    if (ch === "[") {
      square += 1;
      continue;
    }
    if (ch === "]") {
      square = Math.max(0, square - 1);
      continue;
    }
    if (ch === "{") {
      curly += 1;
      continue;
    }
    if (ch === "}") {
      curly = Math.max(0, curly - 1);
      continue;
    }
    if (round !== 0 || square !== 0 || curly !== 0) continue;
    if (ch === "<" && text[cursor + 1] !== "=") {
      angle += 1;
      continue;
    }
    if (ch === ">") {
      if (cursor > 0 && text[cursor - 1] === "-") continue;
      if (angle > 0) angle -= 1;
      continue;
    }
    if (angle !== 0) continue;
    if (ch === ":") {
      if (text[cursor + 1] === ":") {
        cursor += 1;
        continue;
      }
      return cursor;
    }
  }
  return -1;
}

function parseParamPatternName(rawPattern: string): string | null {
  const pattern = stripLeadingAttributes(rawPattern).trim();
  if (!pattern) return null;
  if (/^(?:&\s*)?(?:'\s*[A-Za-z_][A-Za-z0-9_]*\s+)?(?:mut\s+)?self$/.test(pattern)) return "self";
  const simple = /^(?:(?:ref|mut)\s+)*(?:r#)?([A-Za-z_][A-Za-z0-9_]*)$/.exec(pattern);
  if (simple) {
    const name = simple[1]!;
    return name === "_" ? null : name;
  }
  if (/^_+$/.test(pattern)) return null;
  const wrapper = /^(?:[A-Za-z_][A-Za-z0-9_]*::)*[A-Za-z_][A-Za-z0-9_]*\s*\(\s*((?:(?:ref|mut)\s+)*)(?:r#)?([A-Za-z_][A-Za-z0-9_]*)\s*\)$/.exec(pattern);
  if (wrapper) {
    const name = wrapper[2]!;
    return name === "_" ? null : name;
  }
  const binding = /^([A-Za-z_][A-Za-z0-9_]*)\s*@/.exec(pattern);
  if (binding && binding[1] !== "_") return binding[1]!;
  return null;
}

/** 提取参数类型最外层的路径末段名（如 `axum::Json<T>` → `Json`）。 */
function typeHeadName(rawType: string): string | null {
  let text = stripLeadingAttributes(rawType).trim();
  for (let guard = 0; guard < 8 && text.length > 0; guard += 1) {
    if (text.startsWith("&")) {
      text = text.slice(1).trimStart();
      continue;
    }
    if (text.startsWith("'")) {
      const lifetime = /^'(?:[A-Za-z_][A-Za-z0-9_]*|_)\s+/.exec(text);
      if (lifetime) {
        text = text.slice(lifetime[0].length).trimStart();
        continue;
      }
    }
    if (/^mut\s+/.test(text)) {
      text = text.replace(/^mut\s+/, "");
      continue;
    }
    if (text.startsWith("*")) {
      text = text.slice(1).trimStart();
      if (/^(?:const|mut)\s+/.test(text)) text = text.replace(/^(?:const|mut)\s+/, "");
      continue;
    }
    break;
  }
  text = text.replace(/^::/, "");
  const match = /^(?:dyn\s+|impl\s+)?((?:[A-Za-z_][A-Za-z0-9_]*::)*[A-Za-z_][A-Za-z0-9_]*)/.exec(text);
  if (!match) return null;
  const head = match[1]!.split("::").filter(Boolean).at(-1) ?? null;
  if (head === null) return null;
  return head.startsWith("r#") ? head.slice(2) : head;
}

function classifyParameter(head: string | null): ContractSignatureInput["kind"] {
  if (head === null) return "other";
  if (FRAMEWORK_INJECTED_EXTRACTORS.has(head)) return "injected";
  if (CLIENT_REQUEST_EXTRACTORS.has(head)) return "request";
  return "other";
}

function parseSignatureParam(rawFragment: string): ContractSignatureInput {
  const raw = rawFragment.trim();
  const clean = stripLeadingAttributes(raw).trim();
  const colon = findTopLevelColon(clean);
  let pattern = clean;
  let typeText: string | null = null;
  if (colon >= 0) {
    pattern = clean.slice(0, colon).trim();
    typeText = clean.slice(colon + 1).trim();
  }
  const name = parseParamPatternName(pattern);
  if (name === "self") return { raw, name, kind: "injected" };
  if (typeText === null || typeText.length === 0) {
    return { raw, name, kind: "other" };
  }
  return { raw, name, kind: classifyParameter(typeHeadName(typeText)) };
}

/** 从参数右括号之后提取顶层返回类型，止于顶层 `where` / 函数体 `{` / `;`。 */
function extractReturnType(text: string, closeIndex: number): string | null {
  let cursor = closeIndex + 1;
  while (cursor < text.length && isWhitespace(text[cursor])) cursor += 1;
  if (text.slice(cursor, cursor + 2) !== "->") return null;
  cursor += 2;
  const start = cursor;
  let round = 0;
  let square = 0;
  let curly = 0;
  let angle = 0;
  for (; cursor < text.length; cursor += 1) {
    const skipped = skipQuoted(text, cursor);
    if (skipped > cursor) {
      cursor = skipped - 1;
      continue;
    }
    const ch = text[cursor]!;
    const atTop = round === 0 && square === 0 && curly === 0 && angle === 0;
    if (ch === "(") {
      round += 1;
      continue;
    }
    if (ch === ")") {
      round = Math.max(0, round - 1);
      continue;
    }
    if (ch === "[") {
      square += 1;
      continue;
    }
    if (ch === "]") {
      square = Math.max(0, square - 1);
      continue;
    }
    if (ch === "{") {
      if (atTop) break;
      curly += 1;
      continue;
    }
    if (ch === "}") {
      curly = Math.max(0, curly - 1);
      continue;
    }
    if (ch === ";" && atTop) break;
    if (
      ch === "w"
      && atTop
      && !isIdentChar(text[cursor - 1])
      && text.startsWith("where", cursor)
      && !isIdentChar(text[cursor + 5])
    ) {
      break;
    }
    if (round !== 0 || square !== 0 || curly !== 0) continue;
    if (ch === "<" && text[cursor + 1] !== "=") {
      angle += 1;
      continue;
    }
    if (ch === ">") {
      if (cursor > 0 && text[cursor - 1] === "-") continue;
      if (angle > 0) angle -= 1;
    }
  }
  const returnText = text.slice(start, cursor).trim();
  if (!returnText) return null;
  if (returnText.replace(/\s+/g, "") === "()") return null;
  return returnText;
}

/** 顶层逗号拆分（忽略泛型尖括号、圆/方/花括号、引号/转义）。 */
function splitTopLevel(text: string, delimiter = ","): string[] {
  const parts: string[] = [];
  let start = 0;
  let round = 0;
  let square = 0;
  let curly = 0;
  let angle = 0;
  for (let cursor = 0; cursor < text.length; cursor += 1) {
    const skipped = skipQuoted(text, cursor);
    if (skipped > cursor) {
      cursor = skipped - 1;
      continue;
    }
    const ch = text[cursor]!;
    if (ch === "(") {
      round += 1;
      continue;
    }
    if (ch === ")") {
      round = Math.max(0, round - 1);
      continue;
    }
    if (ch === "[") {
      square += 1;
      continue;
    }
    if (ch === "]") {
      square = Math.max(0, square - 1);
      continue;
    }
    if (ch === "{") {
      curly += 1;
      continue;
    }
    if (ch === "}") {
      curly = Math.max(0, curly - 1);
      continue;
    }
    if (round !== 0 || square !== 0 || curly !== 0) continue;
    if (ch === "<" && text[cursor + 1] !== "=") {
      angle += 1;
      continue;
    }
    if (ch === ">") {
      if (cursor > 0 && text[cursor - 1] === "-") continue;
      if (angle > 0) angle -= 1;
      continue;
    }
    if (ch === delimiter && angle === 0) {
      parts.push(text.slice(start, cursor));
      start = cursor + 1;
    }
  }
  parts.push(text.slice(start));
  return parts;
}

const RESULT_RETURN_RE = /^(?:::)?(?:[A-Za-z_][A-Za-z0-9_]*::)*Result\s*</;

function parseResultReturn(returnText: string): { successType: string | null; errorType: string | null } {
  if (!RESULT_RETURN_RE.test(returnText)) {
    return { successType: returnText, errorType: null };
  }
  const openIndex = returnText.indexOf("<");
  const closeIndex = findMatchingGenericAngle(returnText, openIndex);
  if (closeIndex < 0 || returnText.slice(closeIndex + 1).trim().length > 0) {
    return { successType: returnText, errorType: null };
  }
  const inner = returnText.slice(openIndex + 1, closeIndex);
  const args = splitTopLevel(inner).map((part) => part.trim()).filter((part) => part.length > 0);
  if (args.length === 0) return { successType: null, errorType: null };
  if (args.length === 1) return { successType: args[0]!, errorType: null };
  return { successType: args[0]!, errorType: args[1]! };
}

function nonRustHandlerName(raw: string): string | null {
  const jsFn = /\bfunction\s*\*?\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*\(/.exec(raw);
  if (jsFn) return jsFn[1]!;
  const nameBeforeParen = /([A-Za-z_$][A-Za-z0-9_$]*)\s*\(/g;
  let match: RegExpExecArray | null;
  while ((match = nameBeforeParen.exec(raw)) !== null) {
    const prev = raw[match.index - 1];
    if (prev === "." || prev === ":" || prev === "@" || prev === "$") continue;
    if (prev === ">" || prev === "<") continue;
    return match[1]!;
  }
  return null;
}

/**
 * 稳健拆解 Rust / Axum handler 签名（也安全降级处理非 Rust 文本）。
 *
 * 不按类型名猜 HTTP 状态码；不编造 Result 单泛型的 Err 类型；任何输入都不抛异常，
 * 无法可靠解析时保留 `raw` 原文，inputs 为空、返回侧为 null。
 */
export function parseContractHandlerSignature(
  signature: string,
  fallbackName?: string,
): ParsedContractHandlerSignature {
  const raw = typeof signature === "string" ? signature : "";
  const fallback = typeof fallbackName === "string" && fallbackName.trim().length > 0
    ? fallbackName.trim()
    : null;
  const empty = (handlerName: string): ParsedContractHandlerSignature => ({
    raw,
    handlerName,
    inputs: [],
    clientInputs: [],
    injectedInputs: [],
    returnType: null,
    successType: null,
    errorType: null,
    structured: false,
  });

  const header = findRustFnHeader(raw);
  if (!header) {
    return empty(nonRustHandlerName(raw) ?? fallback ?? "");
  }
  const handlerName = header.name || fallback || "";
  const openIndex = findParamsOpen(raw, header.nameEnd);
  if (openIndex < 0) return empty(handlerName);
  const scan = scanParameterList(raw, openIndex);
  if (!scan) return empty(handlerName);
  const inputs = scan.params.map(parseSignatureParam);
  const clientInputs = inputs.filter((input) => input.kind !== "injected");
  const injectedInputs = inputs.filter((input) => input.kind === "injected");
  const returnText = extractReturnType(raw, scan.closeIndex);
  if (returnText === null) {
    return { ...empty(handlerName), inputs, clientInputs, injectedInputs, structured: true };
  }
  const parsedReturn = parseResultReturn(returnText);
  return {
    raw,
    handlerName,
    inputs,
    clientInputs,
    injectedInputs,
    returnType: returnText,
    successType: parsedReturn.successType,
    errorType: parsedReturn.errorType,
    structured: true,
  };
}

// ---------------------------------------------------------------------------
// 2b. 结构化参数端口 / 返回 / 错误（仅按语法拆解，不猜业务语义）
// ---------------------------------------------------------------------------

export type ContractPortExtractor =
  | "path"
  | "query"
  | "json"
  | "form"
  | "multipart"
  | "header"
  | "param"
  | "injected"
  | "other";

export type ContractPortTargetKind = "request" | "injected" | "other";

export type ContractOutputTransport = "json" | "html";

export interface ContractDtoLinkTarget {
  id: string;
  label: string;
}

export interface ContractInputPort {
  /** 原始参数片段，如 `Path(path): Path<ContentPath>`。 */
  raw: string;
  /** 绑定名（`Path(path)` → `path`，`mut multipart` → `multipart`）；无法提取时为 null。 */
  bindingName: string | null;
  /** 实际裸类型：`Path<ContentPath>` → `ContentPath`，`user: AuthUser` → `AuthUser`。 */
  typeText: string;
  /** 原始类型文本：`Path<ContentPath>` / `Json<LoginRequest>` / `AuthUser`。 */
  rawType: string;
  extractor: ContractPortExtractor;
  /** 徽标短码：PATH / QUERY / JSON / FORM / MULTIPART / HEADER / PARAM / INJECT。 */
  extractorCode: string;
  /** 人类短标：路径 / 查询 / JSON 体 / 表单 / 参数 / 服务端注入。 */
  extractorLabel: string;
  /** 请求端口 = request；服务端注入端口 = injected（两者绝不混放）。 */
  targetKind: ContractPortTargetKind;
  /** 仅按真实 referenced_types / flow DTO label 做静态类型名匹配，不生成边。 */
  linkedDtoLabels: string[];
  linkedDtoIds: string[];
}

export interface ContractOutputPort {
  /** 原始成功侧文本，如 `Json<AuthResponse>`。 */
  raw: string;
  rawType: string;
  /** 去掉 transport 包装后的裸类型：`AuthResponse` / `Vec<Post>` / `StatusCode`。 */
  typeText: string;
  transport: ContractOutputTransport | null;
  /** transport 短码：JSON / HTML；无包装时为 null。 */
  transportCode: string | null;
  transportLabel: string | null;
  /** 包装头语法名（Json / Html）；无包装为 null。 */
  wrapper: string | null;
  linkedDtoLabels: string[];
  linkedDtoIds: string[];
}

export interface ContractErrorPort {
  raw: string;
  typeText: string;
  linkedDtoLabels: string[];
  linkedDtoIds: string[];
}

export interface ContractHandlerPorts {
  inputPorts: ContractInputPort[];
  injectedPorts: ContractInputPort[];
  success: ContractOutputPort | null;
  error: ContractErrorPort | null;
}

interface ExtractorDescriptor {
  extractor: ContractPortExtractor;
  code: string;
  label: string;
}

/**
 * 客户端端口 extractor 数据与徽标中文短标。
 * 徽标直接显示 `label`（不再渲染 PARAM / PATH / INJECT 等英文代码）；
 * `code` 仅作为稳定数据口径保留给解析测试/兼容消费者。
 */
const CLIENT_EXTRACTOR_DESCRIPTORS: Record<string, ExtractorDescriptor> = {
  Path: { extractor: "path", code: "PATH", label: "路径" },
  Query: { extractor: "query", code: "QUERY", label: "查询" },
  Json: { extractor: "json", code: "JSON", label: "JSON" },
  Form: { extractor: "form", code: "FORM", label: "表单" },
  Multipart: { extractor: "multipart", code: "MULTIPART", label: "文件" },
  RawForm: { extractor: "form", code: "FORM", label: "表单" },
  RawQuery: { extractor: "query", code: "QUERY", label: "查询" },
  NdJson: { extractor: "json", code: "NDJSON", label: "NDJSON" },
  TypedHeader: { extractor: "header", code: "HEADER", label: "请求头" },
};

const INJECTED_EXTRACTOR_DESCRIPTOR: ExtractorDescriptor = {
  extractor: "injected",
  code: "INJECT",
  label: "服务端注入",
};

const PARAM_EXTRACTOR_DESCRIPTOR: ExtractorDescriptor = {
  extractor: "param",
  code: "PARAM",
  label: "参数",
};

const OTHER_EXTRACTOR_DESCRIPTOR: ExtractorDescriptor = {
  extractor: "other",
  code: "OTHER",
  label: "其他",
};

const OUTPUT_TRANSPORT_DESCRIPTORS: Record<string, {
  transport: ContractOutputTransport;
  code: string;
  label: string;
}> = {
  Json: { transport: "json", code: "JSON", label: "JSON 响应" },
  Html: { transport: "html", code: "HTML", label: "HTML 页面" },
};

function splitParamPatternType(raw: string): { pattern: string; typeText: string | null } {
  const clean = stripLeadingAttributes(raw).trim();
  const colon = findTopLevelColon(clean);
  if (colon < 0) return { pattern: clean, typeText: null };
  const typeText = clean.slice(colon + 1).trim();
  return { pattern: clean.slice(0, colon).trim(), typeText: typeText.length > 0 ? typeText : null };
}

/** 提取泛型包装的内层文本：`Path<ContentPath>` → `ContentPath`；无泛型/不闭合返回 null。 */
function extractWrapperInnerType(rawType: string): string | null {
  const text = stripLeadingAttributes(rawType).trim();
  const open = text.indexOf("<");
  if (open < 0) return null;
  const close = findMatchingGenericAngle(text, open);
  if (close < 0) return null;
  const inner = text.slice(open + 1, close).trim();
  return inner.length > 0 ? inner : null;
}

function escapeIdentifierForRegExp(label: string): string {
  return label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * 静态类型文本是否包含完整标识符 `label`（如 `Vec<Post>` 含 `Post`、`Option<PostStatus>` 含 `PostStatus`）。
 * 仅做标识符边界匹配，不做子串猜测（`Auth` 不会命中 `AuthUser`）。
 */
export function contractTypeMentionsLabel(
  typeText: string | null | undefined,
  label: string | null | undefined,
): boolean {
  const text = typeof typeText === "string" ? typeText : "";
  const rawLabel = typeof label === "string" ? label.trim() : "";
  if (!text || !rawLabel) return false;
  const candidates = new Set<string>([rawLabel]);
  const tail = rawLabel.split("::").filter(Boolean).at(-1);
  if (tail && tail !== rawLabel) candidates.add(tail);
  for (const candidate of candidates) {
    const pattern = new RegExp(`(^|[^A-Za-z0-9_$])${escapeIdentifierForRegExp(candidate)}([^A-Za-z0-9_$]|$)`);
    if (pattern.test(text)) return true;
  }
  return false;
}

function linkDtoTargets(
  typeText: string,
  targets: readonly ContractDtoLinkTarget[] | undefined,
): { labels: string[]; ids: string[] } {
  const labels: string[] = [];
  const ids: string[] = [];
  if (!Array.isArray(targets) || targets.length === 0) return { labels, ids };
  for (const target of targets) {
    if (!target || typeof target.label !== "string") continue;
    const label = target.label.trim();
    if (!label || !contractTypeMentionsLabel(typeText, label)) continue;
    if (!labels.includes(label)) labels.push(label);
    if (typeof target.id === "string" && target.id.length > 0 && !ids.includes(target.id)) ids.push(target.id);
  }
  return { labels, ids };
}

function buildInputPort(
  input: ContractSignatureInput,
  targetKind: ContractPortTargetKind,
  targets: readonly ContractDtoLinkTarget[] | undefined,
): ContractInputPort {
  const raw = input.raw.trim();
  const rawType = splitParamPatternType(raw).typeText ?? "";
  const head = rawType.length > 0 ? typeHeadName(rawType) : null;
  let descriptor: ExtractorDescriptor;
  let typeText: string;
  if (targetKind === "injected" || (head !== null && FRAMEWORK_INJECTED_EXTRACTORS.has(head))) {
    descriptor = INJECTED_EXTRACTOR_DESCRIPTOR;
    typeText = (rawType.length > 0 ? extractWrapperInnerType(rawType) : null) ?? rawType ?? raw;
  } else if (targetKind === "request" || targetKind === "other") {
    const clientDescriptor = head !== null ? CLIENT_EXTRACTOR_DESCRIPTORS[head] : undefined;
    if (clientDescriptor) {
      descriptor = clientDescriptor;
      typeText = (rawType.length > 0 ? extractWrapperInnerType(rawType) : null) ?? rawType ?? raw;
    } else if (rawType.length > 0) {
      descriptor = PARAM_EXTRACTOR_DESCRIPTOR;
      typeText = rawType;
    } else {
      descriptor = OTHER_EXTRACTOR_DESCRIPTOR;
      typeText = raw;
    }
  } else {
    descriptor = OTHER_EXTRACTOR_DESCRIPTOR;
    typeText = rawType.length > 0 ? rawType : raw;
  }
  const linkType = typeText.length > 0 ? typeText : rawType;
  const linked = linkDtoTargets(linkType, targets);
  return {
    raw,
    bindingName: input.name,
    typeText,
    rawType: rawType.length > 0 ? rawType : typeText,
    extractor: descriptor.extractor,
    extractorCode: descriptor.code,
    extractorLabel: descriptor.label,
    targetKind,
    linkedDtoLabels: linked.labels,
    linkedDtoIds: linked.ids,
  };
}

function buildSuccessPort(
  successType: string | null,
  targets: readonly ContractDtoLinkTarget[] | undefined,
): ContractOutputPort | null {
  const rawSuccess = typeof successType === "string" ? successType.trim() : "";
  if (!rawSuccess) return null;
  // `()` / `( )` 不造返回端口。
  if (rawSuccess.replace(/\s+/g, "") === "()") return null;
  const head = typeHeadName(rawSuccess);
  const descriptor = head !== null ? OUTPUT_TRANSPORT_DESCRIPTORS[head] : undefined;
  const inner = descriptor ? extractWrapperInnerType(rawSuccess) : null;
  const typeText = descriptor && inner ? inner : rawSuccess;
  const linked = linkDtoTargets(typeText, targets);
  const wrapper = descriptor && inner ? head : null;
  return {
    raw: rawSuccess,
    rawType: rawSuccess,
    typeText,
    transport: wrapper ? descriptor!.transport : null,
    transportCode: wrapper ? descriptor!.code : null,
    transportLabel: wrapper ? descriptor!.label : null,
    wrapper,
    linkedDtoLabels: linked.labels,
    linkedDtoIds: linked.ids,
  };
}

function buildErrorPort(
  errorType: string | null,
  targets: readonly ContractDtoLinkTarget[] | undefined,
): ContractErrorPort | null {
  const rawError = typeof errorType === "string" ? errorType.trim() : "";
  if (!rawError) return null;
  const linked = linkDtoTargets(rawError, targets);
  return {
    raw: rawError,
    typeText: rawError,
    linkedDtoLabels: linked.labels,
    linkedDtoIds: linked.ids,
  };
}

/**
 * 将 `ParsedContractHandlerSignature` 转为可渲染的结构化端口：
 * 客户端入参逐项拆成 inputPorts（保持真实顺序），框架注入单独成 injectedPorts，互不混放；
 * 返回端口只按 Json/Html 语法包装拆 transport，普通类型不造 transport，`()` 不造返回；
 * 仅按 DTO label 做静态类型名关联，不猜业务、不生成新边。
 */
export function contractHandlerPorts(
  parsed: ParsedContractHandlerSignature,
  targets: readonly ContractDtoLinkTarget[] = [],
): ContractHandlerPorts {
  if (!parsed.structured) {
    return { inputPorts: [], injectedPorts: [], success: null, error: null };
  }
  const inputPorts = parsed.clientInputs.map((input) => buildInputPort(input, "request", targets));
  const injectedPorts = parsed.injectedInputs.map((input) => buildInputPort(input, "injected", targets));
  return {
    inputPorts,
    injectedPorts,
    success: buildSuccessPort(parsed.successType, targets),
    error: buildErrorPort(parsed.errorType, targets),
  };
}

// ---------------------------------------------------------------------------
// 3. 字段 / 变体摘要解析
// ---------------------------------------------------------------------------

export interface ContractDigestItem {
  name: string;
  detail: string | null;
  index: number;
}

export interface ParsedContractDigest {
  items: ContractDigestItem[];
  truncated: boolean;
}

/**
 * 后端 join_summary 只在真实内容超过 SUMMARY_MAX_CHARS(240) 时追加 `...`；
 * Java 可变参数 `Object...` 本身也以 `...` 结尾。短摘要里紧跟类型名的 `...`
 * 视为可变参数（保留 detail），只有独立省略号、空白/逗号前导的省略号，
 * 或接近后端长度上限的长摘要才判定为截断标记。
 */
const DIGEST_TRUNCATION_HINT_CHARS = 100;

function stripDigestTruncationMarker(text: string): { body: string; truncated: boolean } {
  let markerLength = 0;
  if (text.endsWith("...")) markerLength = 3;
  else if (text.endsWith("…")) markerLength = 1;
  if (markerLength === 0) return { body: text, truncated: false };

  const without = text.slice(0, text.length - markerLength);
  const prefix = without.trimEnd();
  const hadTrailingSpace = prefix.length !== without.length;
  let isMarker = false;
  if (prefix.length === 0) {
    isMarker = true;
  } else if (prefix.endsWith(",")) {
    isMarker = true;
  } else if (hadTrailingSpace) {
    isMarker = true;
  } else if (markerLength === 1) {
    isMarker = true;
  } else if ([...text].length >= DIGEST_TRUNCATION_HINT_CHARS) {
    isMarker = true;
  }
  if (!isMarker) return { body: text, truncated: false };
  let body = prefix.replace(/,\s*$/, "").trimEnd();
  return { body, truncated: true };
}

function findFirstTopLevelDelimiter(text: string, delimiters: readonly string[]): number {
  let round = 0;
  let square = 0;
  let curly = 0;
  let angle = 0;
  for (let cursor = 0; cursor < text.length; cursor += 1) {
    const skipped = skipQuoted(text, cursor);
    if (skipped > cursor) {
      cursor = skipped - 1;
      continue;
    }
    const ch = text[cursor]!;
    const atTop = round === 0 && square === 0 && curly === 0 && angle === 0;
    if (ch === "(" || ch === "{" || ch === "[") {
      if (atTop && delimiters.includes(ch)) return cursor;
      if (ch === "(") round += 1;
      else if (ch === "{") curly += 1;
      else square += 1;
      continue;
    }
    if (ch === ")") {
      round = Math.max(0, round - 1);
      continue;
    }
    if (ch === "}") {
      curly = Math.max(0, curly - 1);
      continue;
    }
    if (ch === "]") {
      square = Math.max(0, square - 1);
      continue;
    }
    if (round !== 0 || square !== 0 || curly !== 0) continue;
    if (ch === "<" && text[cursor + 1] !== "=") {
      angle += 1;
      continue;
    }
    if (ch === ">") {
      if (cursor > 0 && text[cursor - 1] === "-") continue;
      if (angle > 0) angle -= 1;
      continue;
    }
    if (angle !== 0) continue;
    if (ch === ":" && delimiters.includes(ch)) {
      if (text[cursor + 1] === ":") {
        cursor += 1;
        continue;
      }
      return cursor;
    }
    if (ch !== "(" && ch !== "{" && ch !== "[" && delimiters.includes(ch)) return cursor;
  }
  return -1;
}

function parseDigestSegment(
  kind: NodeKind,
  segment: string,
  index: number,
): ContractDigestItem | null {
  if (kind === "enum") {
    const payloadStart = findFirstTopLevelDelimiter(segment, ["(", "{"]);
    if (payloadStart < 0) {
      const name = segment.trim();
      return name ? { name, detail: null, index } : null;
    }
    const name = segment.slice(0, payloadStart).trim();
    const detail = segment.slice(payloadStart).trim();
    if (!name) return null;
    return { name, detail: detail.length > 0 ? detail : null, index };
  }
  const colon = findFirstTopLevelDelimiter(segment, [":"]);
  if (colon < 0) {
    const name = segment.trim();
    return name ? { name, detail: null, index } : null;
  }
  // `::` 是路径分隔，不是字段名/类型的分隔；但顶层 `:` 扫描已把 `::` 跳过。
  const name = segment.slice(0, colon).trim();
  const detail = segment.slice(colon + 1).trim();
  if (!name) return null;
  return { name, detail: detail.length > 0 ? detail : null, index };
}

/**
 * 解析后端固定格式的字段 / 枚举变体 / 表列摘要。
 *
 * 只按顶层逗号、冒号、payload 括号拆分；泛型、圆/方/花括号、引号内的逗号原样保留在段内。
 * 末尾截断 `...` 置 `truncated=true` 并剥除，不制造名为 `...` 的条目。
 */
export function parseContractTypeSummary(
  kind: NodeKind,
  summary: string | null | undefined,
): ParsedContractDigest {
  const trimmed = typeof summary === "string" ? summary.trim() : "";
  if (!trimmed) return { items: [], truncated: false };
  const { body, truncated } = stripDigestTruncationMarker(trimmed);
  if (!body.trim()) return { items: [], truncated };
  const items: ContractDigestItem[] = [];
  for (const rawSegment of splitTopLevel(body, ",")) {
    const segment = rawSegment.trim();
    if (!segment) continue;
    const item = parseDigestSegment(kind, segment, items.length);
    if (item) items.push(item);
  }
  return { items, truncated };
}

/** 仅取节点 signature 的 trim 文本；缺失 / 空白返回 null（纯函数不造字段摘要）。 */
export function contractFlowNodeSummary(node: Pick<ContractFlowNode, "signature">): string | null {
  const summary = typeof node.signature === "string" ? node.signature.trim() : "";
  return summary.length > 0 ? summary : null;
}
