/**
 * L3 契约定义图纯模型：flow 数据规范化、DTO 语义/展示模型、字段/变体摘要与类型标识符匹配。
 *
 * 全部为确定性纯函数，不依赖 React / DOM / ELK / worker；供 UI 与右栏直接使用。
 * 规范化的唯一事实来源是 `endpoint.flow` 的真实 nodes / edges，绝不补造节点或连线。
 * handler 端口唯一事实来源是后端输出的 `endpoint.handler_ports`，这里不再拆解签名。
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
// 2. 静态类型标识符匹配（仅用于字段摘要与真实子节点 label 的展示关联）
// ---------------------------------------------------------------------------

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
