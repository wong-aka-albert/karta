import type { TreemapNode } from "../../api/types";

export type TreemapMetric =
  | "loc"
  | "symbol_count"
  | "cross_coupling"
  | "unresolved_count"
  | "isolated_symbol_count"
  /** 逻辑域视角 B 的面积口径：Git 修订数。 */
  | "revision_count";

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PositionedTreemapNode extends Rect {
  node: TreemapNode;
  depth: number;
}

interface Weighted {
  node: TreemapNode;
  area: number;
}

export function metricValue(node: TreemapNode, metric: TreemapMetric): number {
  // `revision_count` 是 Phase 2 新增的可选字段：旧快照没有它时按 0 计，不产生 NaN 区块。
  const value = node[metric] ?? 0;
  return Number.isFinite(value) ? Math.max(0, value) : 0;
}

/** 逻辑域色的确定性调色板（暗/亮各一套，同索引同色相）。 */
const DOMAIN_PALETTE_DARK = [
  "#3B82F6", "#22C55E", "#F59E0B", "#EF4444", "#A855F7", "#14B8A6",
  "#EC4899", "#84CC16", "#0EA5E9", "#F97316", "#8B5CF6", "#10B981",
] as const;
const DOMAIN_PALETTE_LIGHT = [
  "#2563EB", "#15803D", "#B45309", "#C83226", "#7C3AED", "#0F766E",
  "#BE185D", "#4D7C0F", "#0369A1", "#C2410C", "#6D28D9", "#047857",
] as const;

/** 视觉墙（未归属/无域）：中性灰，不参与色板轮转，避免把“不知道”混进域色里。 */
export const UNASSIGNED_FILL = { dark: "#3A3D42", light: "#D9D6CF" } as const;

/** FNV-1a 32 位：同一域 id 在每次渲染/每次会话都得到同一个颜色。 */
export function hashDomainId(id: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < id.length; index += 1) {
    hash ^= id.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash >>> 0;
}

/**
 * 逻辑域 → 填充色。
 *
 * 视角 A 用它在物理目录里画“颜色碎片”：同一个域无论落在哪个目录都是同一色，
 * 目录内出现多种颜色就说明分层错位。域 id 为空（未归属）时给中性灰。
 */
export function domainColor(domainId: string | null | undefined, theme: "dark" | "light" = "dark"): string {
  if (!domainId) return UNASSIGNED_FILL[theme];
  const palette = theme === "dark" ? DOMAIN_PALETTE_DARK : DOMAIN_PALETTE_LIGHT;
  return palette[hashDomainId(domainId) % palette.length] ?? palette[0];
}

/**
 * 当前快照里的域 → 颜色映射。
 *
 * 单个域名做哈希会在小色板上撞色（两个域同一个颜色看起来像“同一个域”）；
 * 这里先按域名排序再依次取色板，同一份快照内颜色一定互不相同，且顺序无关、
 * 可复现。超过色板长度才回落到哈希，避免所有域被压成前 12 个颜色。
 */
export function domainColorMap(
  ids: readonly (string | null | undefined)[],
  theme: "dark" | "light" = "dark",
): Map<string, string> {
  const palette = theme === "dark" ? DOMAIN_PALETTE_DARK : DOMAIN_PALETTE_LIGHT;
  const unique = [...new Set(ids.map((id) => id ?? ""))].sort((left, right) => left.localeCompare(right));
  const mapping = new Map<string, string>();
  unique.forEach((id, index) => {
    if (id === "") {
      mapping.set(id, UNASSIGNED_FILL[theme]);
      return;
    }
    mapping.set(id, index < palette.length ? palette[index]! : domainColor(id, theme));
  });
  return mapping;
}

/** 0..1 的连续值 → 顺序热力色（置信度/熵/热点共用）。 */
export function ratioColor(ratio: number, theme: "dark" | "light", reverse = false): string {
  const clamped = Number.isFinite(ratio) ? Math.max(0, Math.min(1, ratio)) : 0;
  return metricColor((reverse ? 1 - clamped : clamped) * 10, 10, theme);
}

/** 纯递归 squarify；同一父节点下，面积与指标权重成正比。 */
export function layoutTreemap(
  roots: TreemapNode[],
  bounds: Rect,
  metric: TreemapMetric,
): PositionedTreemapNode[] {
  const output: PositionedTreemapNode[] = [];
  layoutLevel(roots, bounds, metric, 0, output);
  return output;
}

function layoutLevel(
  nodes: TreemapNode[],
  bounds: Rect,
  metric: TreemapMetric,
  depth: number,
  output: PositionedTreemapNode[],
): void {
  if (bounds.width <= 0 || bounds.height <= 0 || nodes.length === 0) return;
  const sorted = [...nodes].sort((left, right) =>
    metricValue(right, metric) - metricValue(left, metric) || left.path.localeCompare(right.path));
  let total = sorted.reduce((sum, node) => sum + metricValue(node, metric), 0);
  if (total === 0) total = sorted.length;
  const scale = bounds.width * bounds.height / total;
  let remaining: Weighted[] = sorted.map((node) => ({
    node,
    area: (total === sorted.length && sorted.every((node) => metricValue(node, metric) === 0)
      ? 1
      : metricValue(node, metric)) * scale,
  })).filter((item) => item.area > 0);
  const free = { ...bounds };

  let cursor = 0;
  while (cursor < remaining.length) {
    const side = Math.max(Number.EPSILON, Math.min(free.width, free.height));
    const sideSq = side * side;
    const first = remaining[cursor]!;
    const rowStart = cursor;
    cursor += 1;
    let rowSum = first.area;
    let rowMax = first.area;
    let rowMin = first.area;
    let curWorst = rowSum > 0 && rowMin > 0
      ? Math.max((sideSq * rowMax) / (rowSum * rowSum), (rowSum * rowSum) / (sideSq * rowMin))
      : Number.POSITIVE_INFINITY;

    while (cursor < remaining.length) {
      const candidate = remaining[cursor]!;
      const nextSum = rowSum + candidate.area;
      const nextMax = Math.max(rowMax, candidate.area);
      const nextMin = Math.min(rowMin, candidate.area);
      const nextWorst = nextSum > 0 && nextMin > 0
        ? Math.max((sideSq * nextMax) / (nextSum * nextSum), (nextSum * nextSum) / (sideSq * nextMin))
        : Number.POSITIVE_INFINITY;
      if (nextWorst <= curWorst) {
        rowSum = nextSum;
        rowMax = nextMax;
        rowMin = nextMin;
        curWorst = nextWorst;
        cursor += 1;
      } else {
        break;
      }
    }
    const rowEnd = cursor;
    if (free.width >= free.height) {
      const thickness = Math.min(free.width, rowSum / Math.max(Number.EPSILON, free.height));
      let y = free.y;
      for (let idx = rowStart; idx < rowEnd; idx += 1) {
        const item = remaining[idx]!;
        const height = item.area / Math.max(Number.EPSILON, thickness);
        const rect = { x: free.x, y, width: thickness, height };
        output.push({ ...rect, node: item.node, depth });
        layoutChildren(item.node, rect, metric, depth, output);
        y += height;
      }
      free.x += thickness;
      free.width = Math.max(0, free.width - thickness);
    } else {
      const thickness = Math.min(free.height, rowSum / Math.max(Number.EPSILON, free.width));
      let x = free.x;
      for (let idx = rowStart; idx < rowEnd; idx += 1) {
        const item = remaining[idx]!;
        const width = item.area / Math.max(Number.EPSILON, thickness);
        const rect = { x, y: free.y, width, height: thickness };
        output.push({ ...rect, node: item.node, depth });
        layoutChildren(item.node, rect, metric, depth, output);
        x += width;
      }
      free.y += thickness;
      free.height = Math.max(0, free.height - thickness);
    }
  }
}

function layoutChildren(
  node: TreemapNode,
  rect: Rect,
  metric: TreemapMetric,
  depth: number,
  output: PositionedTreemapNode[],
): void {
  if (node.children.length === 0 || rect.width < 8 || rect.height < 8) return;
  const header = rect.height > 30 ? 18 : 0;
  const padding = rect.width > 20 && rect.height > 20 ? 3 : 0;
  layoutLevel(node.children, {
    x: rect.x + padding,
    y: rect.y + header + padding,
    width: Math.max(0, rect.width - 2 * padding),
    height: Math.max(0, rect.height - header - 2 * padding),
  }, metric, depth + 1, output);
}

export function hitTest(
  nodes: PositionedTreemapNode[],
  x: number,
  y: number,
): PositionedTreemapNode | null {
  return nodes
    .filter((item) => x >= item.x && x <= item.x + item.width && y >= item.y && y <= item.y + item.height)
    .sort((left, right) => right.depth - left.depth || left.width * left.height - right.width * right.height)[0] ?? null;
}

const DARK_STEPS = [
  "rgb(24, 32, 41)",   // #182029 Level 0
  "rgb(16, 50, 67)",   // #103243 Level 1
  "rgb(13, 76, 76)",   // #0D4C4C Level 2
  "rgb(107, 81, 16)",  // #6B5110 Level 3
  "rgb(145, 40, 15)",  // #91280F Level 4
] as const;

const LIGHT_STEPS = [
  "rgb(244, 242, 238)",
  "rgb(223, 236, 247)",
  "rgb(180, 214, 224)",
  "rgb(244, 211, 154)",
  "rgb(232, 134, 114)",
] as const;

export function metricColor(
  value: number,
  maximum: number,
  theme: "dark" | "light" = "dark",
): string {
  const palette = theme === "dark" ? DARK_STEPS : LIGHT_STEPS;
  if (value <= 0 || maximum <= 0) return palette[0];
  const ratio = Math.min(1, Math.max(0, Math.log1p(value) / Math.log1p(maximum)));
  const bucket = Math.min(4, Math.max(1, Math.ceil(ratio * 4)));
  return palette[bucket] ?? palette[0];
}

/** 按真实目录树返回从根到目标目录的路径链，兼容单子目录折叠。 */
export function findDirAncestors(roots: TreemapNode[], targetPath: string): TreemapNode[] {
  for (const node of roots) {
    if (node.kind !== "directory") continue;
    if (node.path === targetPath) return [node];
    const nested = findDirAncestors(node.children, targetPath);
    if (nested.length > 0) return [node, ...nested];
  }
  return [];
}
