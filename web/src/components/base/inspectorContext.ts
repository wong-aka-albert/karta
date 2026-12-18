/**
 * 右侧检视器的派生判据（纯函数，便于单测）。
 *
 * 背景：检视器标题写着「源码与引用」，但节点模式下只显示源码，入度/出度只是两个
 * 不可点的数字。这里把「能否查符号上下文」「是不是可执行符号」「上下游引用怎么切分
 * 与排序」抽成纯函数，组件只负责渲染。
 */

import type { PathEdge } from "../../api/types";
import { relationShortLabel } from "../../shared/ui";
import type { InspectorNode } from "../../shared/ui";

/** 每个方向的引用上限：够看清 1 跳因果，又不至于把侧栏刷成几千行。 */
export const MAX_REFERENCES_PER_SIDE = 40;

/**
 * 容器/虚拟分组及合成节点没有符号级上下文可查：
 * - 分组/目录/聚类/模块/泳道/管道/前端拦截器节点按固定前缀过滤；
 * - 对齐画布的聚合节点、流带、域卡片与底座同样不是图里的符号节点（`alignment:` /
 *   `ribbon:` / `domain:` / `dock:` / `package:` / `top_dir:`），发去 butterfly 只会得到
 *   空结果或 400；
 * - 合成 ICFG 节点 ID 均带 `#`（如 `file::fn#n17`、`file::fn#entry`），后端 `/api/view/butterfly`
 *   只认符号索引中的节点 ID，发过去必报 400 Bad Request，因此这里直接跳过。
 */
export function canQuerySymbolContext(node: InspectorNode): boolean {
  return !(
    node.id.includes("#")
    || /^(group|dir|cluster|module|pipeline|client|lane|domain|ribbon|alignment|dock|package|top_dir):/.test(node.id)
    || node.id === "unmapped"
  );
}

/**
 * 影响面只接受真实图节点（符号/表/文件/契约端点/事件通道）：
 * 分组、目录、域、模块、聚类与合成 ICFG 节点不是 impact 查询的合法起点。
 * 分组节点在画布上仍可选中看说明，但右栏不再提供「影响面」，App 也不会把它送进 impact 查询。
 */
export function canImpactTargetId(id: string): boolean {
  const target = id.trim();
  if (target.length === 0) return false;
  return !(
    target.includes("#")
    || /^(group|dir|cluster|module|pipeline|client|lane|domain|ribbon|alignment|dock):/.test(target)
    || target === "unmapped"
  );
}

const NON_IMPACT_KINDS = new Set(["group", "directory", "domain", "module", "cluster"]);

export function canImpactNode(node: InspectorNode): boolean {
  return canQuerySymbolContext(node) && canImpactTargetId(node.id) && !NON_IMPACT_KINDS.has(node.kind);
}

/** 只有函数/方法能被「追踪执行流」。 */
export function isExecutableSymbol(kind: string): boolean {
  return kind === "function" || kind === "method";
}

function isTestPath(file: string | undefined): boolean {
  if (!file) return false;
  return file.includes("/tests/") || file.includes("_test.") || file.includes(".test.");
}

function compareText(left: string, right: string): number {
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

/**
 * 排序口径：非测试文件优先 → 关系中文名 → 文件字典序 → 行号升序。
 * 用码位比较而不是 `localeCompare`，保证不同 ICU 版本下顺序一致。
 */
function compareReference(left: PathEdge, right: PathEdge): number {
  const testDelta = Number(isTestPath(left.file)) - Number(isTestPath(right.file));
  if (testDelta !== 0) return testDelta;
  const relationDelta = compareText(relationShortLabel(left.relation), relationShortLabel(right.relation));
  if (relationDelta !== 0) return relationDelta;
  const fileDelta = compareText(left.file ?? "", right.file ?? "");
  if (fileDelta !== 0) return fileDelta;
  return left.line - right.line;
}

function collect(
  edges: readonly PathEdge[],
  matches: (edge: PathEdge) => boolean,
): PathEdge[] {
  return edges
    .filter(matches)
    .sort(compareReference)
    .slice(0, MAX_REFERENCES_PER_SIDE);
}

/** 把 1 跳上下文按方向切成「上游被引用 / 调用方」与「下游依赖目标」。 */
export function splitNodeReferences(
  nodeId: string,
  edges: readonly PathEdge[],
): { inbound: PathEdge[]; outbound: PathEdge[] } {
  return {
    inbound: collect(edges, (edge) => edge.dst === nodeId),
    outbound: collect(edges, (edge) => edge.src === nodeId),
  };
}