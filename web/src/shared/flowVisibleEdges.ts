import type { BusinessFlowEdge, BusinessFlowNode } from "../api/types";

export interface ProjectedFlowEdge {
  id: string;
  source: string;
  target: string;
  kind: string;
  label?: string;
  convergesTo: string | null;
}

export interface VisibleFlowProjection {
  edges: ProjectedFlowEdge[];
  /** 紧邻同行 ErrorCheck 的纯调用卡：展示层并入分支卡，不再重复占一张卡。 */
  collapsedCallSiteIds: ReadonlySet<string>;
}

const KIND_RANK: Record<string, number> = {
  exception: 6,
  back_edge: 5,
  loop_back: 5,
  true: 4,
  false: 4,
  branch: 4,
  branch_true: 4,
  branch_false: 4,
  next: 3,
  sequential: 3,
  call: 1,
  return: 1,
};

function kindRank(kind: string): number {
  return KIND_RANK[kind] ?? 2;
}

function preferKind(left: string, right: string): string {
  return kindRank(right) > kindRank(left) ? right : left;
}

function normalizeBridgedKind(kind: string): string {
  if (kind === "sequential") return "next";
  if (kind === "branch_true") return "true";
  if (kind === "branch_false") return "false";
  // call/return 只是隐藏的纯函数摘要入口/出口，收缩后是普通主干顺序边。
  return kindRank(kind) > 1 ? kind : "next";
}

function normalizeText(text: string): string {
  return text.split(/\s+/).filter(Boolean).join(" ");
}

function collapseLabelMatches(callLabel: string, predicateBare: string): boolean {
  const call = normalizeText(callLabel);
  const bare = normalizeText(predicateBare);
  if (call === bare) return true;
  // CallSite 标签按 80 字符截断，谓词按 120 字符截断；截断前缀仍视为同一调用。
  return call.endsWith("...") && bare.startsWith(call.slice(0, -3));
}

/**
 * 只通过隐藏节点把可见前驱接到可见后继；不生成通往隐藏节点的边。
 *
 * - 逐条可见→隐藏入口做 DFS，`visited` 含入口可见节点，防隐藏环死循环；
 * - `return` 边若携带 `converges_to`，只允许回到本次实际经过的调用链上下文，
 *   避免被多个调用点共享的 `folded_pure` 摘要把 A 的返回错接到 B 的后继；
 * - 分支/异常语义优先于 call/return/next，且去重、禁自环。
 */
function contractThroughHidden(
  edges: readonly BusinessFlowEdge[],
  visibleIds: ReadonlySet<string>,
  hiddenIds: ReadonlySet<string>,
): ProjectedFlowEdge[] {
  const outgoingHidden = new Map<string, BusinessFlowEdge[]>();
  for (const edge of edges) {
    if (!hiddenIds.has(edge.src)) continue;
    const list = outgoingHidden.get(edge.src) ?? [];
    list.push(edge);
    outgoingHidden.set(edge.src, list);
  }
  const projected = new Map<string, ProjectedFlowEdge>();
  const pushEdge = (
    source: string,
    target: string,
    kind: string,
    label: string | null,
    convergesTo: string | null,
  ) => {
    if (source === target) return;
    const id = `icfg:${source}->${target}:${kind}`;
    if (projected.has(id)) return;
    projected.set(id, {
      id,
      source,
      target,
      kind,
      ...(label ? { label } : {}),
      convergesTo,
    });
  };

  for (const edge of edges) {
    if (visibleIds.has(edge.src) && visibleIds.has(edge.dst)) {
      pushEdge(edge.src, edge.dst, edge.kind, edge.label, edge.converges_to);
    }
  }
  for (const edge of edges) {
    if (!visibleIds.has(edge.src) || !hiddenIds.has(edge.dst)) continue;
    const visited = new Set<string>([edge.src]);
    const stack: Array<{ id: string; kind: string; label: string | null }> = [{
      id: edge.dst,
      kind: edge.kind,
      label: edge.label,
    }];
    while (stack.length > 0) {
      const current = stack.pop()!;
      if (visited.has(current.id)) continue;
      visited.add(current.id);
      for (const out of outgoingHidden.get(current.id) ?? []) {
        const kind = preferKind(current.kind, out.kind);
        const label = current.label ?? out.label ?? null;
        if (visibleIds.has(out.dst)) {
          if (out.dst === edge.src) continue;
          if (out.kind === "return" && out.converges_to && !visited.has(out.converges_to)) {
            continue;
          }
          pushEdge(edge.src, out.dst, normalizeBridgedKind(kind), label, null);
        } else if (hiddenIds.has(out.dst)) {
          stack.push({ id: out.dst, kind, label });
        }
      }
    }
  }
  return [...projected.values()];
}

function errorCheckCallSites(
  visibleIds: ReadonlySet<string>,
  edges: readonly ProjectedFlowEdge[],
  nodesById: ReadonlyMap<string, BusinessFlowNode>,
): Set<string> {
  const incoming = new Map<string, ProjectedFlowEdge[]>();
  const outgoing = new Map<string, ProjectedFlowEdge[]>();
  for (const edge of edges) {
    const inList = incoming.get(edge.target) ?? [];
    inList.push(edge);
    incoming.set(edge.target, inList);
    const outList = outgoing.get(edge.source) ?? [];
    outList.push(edge);
    outgoing.set(edge.source, outList);
  }
  const collapsed = new Set<string>();
  for (const id of visibleIds) {
    const node = nodesById.get(id);
    if (!node || node.kind !== "call_site" || (node.effects?.length ?? 0) > 0) continue;
    const outs = outgoing.get(id) ?? [];
    if (outs.length !== 1) continue;
    const nextEdge = outs[0]!;
    const branch = nodesById.get(nextEdge.target);
    if (!branch || branch.kind !== "branch_head" || branch.line !== node.line) continue;
    const predicate = normalizeText(branch.predicate ?? branch.label ?? "");
    if (!predicate.endsWith("?")) continue;
    if (!collapseLabelMatches(node.label ?? "", predicate.slice(0, -1))) continue;
    const branchIns = incoming.get(branch.id) ?? [];
    if (branchIns.length !== 1 || branchIns[0]?.source !== id) continue;
    collapsed.add(id);
  }
  return collapsed;
}

/**
 * L3 可见主干投影：
 * - 隐藏任意连续 `folded_pure` 节点时穿透桥接可见前驱 → 可见后继；
 * - 折叠紧邻同行 `ErrorCheck` 且无额外分叉的纯调用 CallSite，避免调用/分支/早退三连重复卡。
 */
export function projectVisibleFlowEdges(
  nodes: readonly BusinessFlowNode[],
  edges: readonly BusinessFlowEdge[],
  baseVisibleIds: ReadonlySet<string>,
): VisibleFlowProjection {
  const hiddenPure = new Set<string>();
  const nodesById = new Map<string, BusinessFlowNode>();
  for (const node of nodes) {
    nodesById.set(node.id, node);
    if (!baseVisibleIds.has(node.id) && node.folded_pure) hiddenPure.add(node.id);
  }
  const firstPass = contractThroughHidden(edges, baseVisibleIds, hiddenPure);
  const collapsed = errorCheckCallSites(baseVisibleIds, firstPass, nodesById);
  if (collapsed.size === 0) {
    return { edges: firstPass, collapsedCallSiteIds: collapsed };
  }
  const visibleAfter = new Set([...baseVisibleIds].filter((id) => !collapsed.has(id)));
  const hiddenAll = new Set([...hiddenPure, ...collapsed]);
  return {
    edges: contractThroughHidden(edges, visibleAfter, hiddenAll),
    collapsedCallSiteIds: collapsed,
  };
}
