/**
 * 形态 3（物理-逻辑 Alluvial 映射）的纯布局：两侧节点堆叠 + 流带端口。
 *
 * 本文件包含:
 * - [`barycentricOrder`] —5 轮双向重心法交叉最小化（确定性、无随机数）;
 * - [`layoutAlluvial`] —把 `DomainAlignmentView` 摊成左/右两列节点框与流带端口框;
 * - [`ribbonPath`] —流带的 SVG 路径（上下两条三次贝塞尔围成的闭合带）;
 * - [`portIntervals`] —单侧端口区间（单测据此断言端口不重叠）。
 *
 * 口径:
 * - 面积/高度只由 `file_count` 或 `loc` 决定，**两侧同权重**，因此两列总高严格相等
 *   （守恒：流带在左侧的总高 = 流带在右侧的总高 = 两侧节点总高）;
 * - 权重为 0 的节点不占高度（保留在返回值里、`height === 0`），不会被“补高”破坏守恒;
 * - 交叉最小化只用端口顺序，不移动节点高度；相同重心时用原顺序做次级键，
 *   保证同样输入永远得到同样输出（UI 里不会每次渲染都抖动）。
 */

import type {
  AlignmentRibbon,
  DomainAlignmentNode,
  DomainAlignmentView,
} from "../api/types";

export type AlluvialWeight = "file_count" | "loc";

export interface AlluvialLayoutOptions {
  width: number;
  height: number;
  /** 端口/节点高度口径；两侧共用同一口径以维持守恒。 */
  weight?: AlluvialWeight;
  /** 节点框宽度。 */
  nodeWidth?: number;
  /** 节点之间的最小垂直间距。 */
  gap?: number;
  /** 上下留白。 */
  padding?: number;
  /** 节点最小高度（0 表示纯比例，无最小行高保底）。 */
  minNodeHeight?: number;
  /** 重心法轮数，默认 5。 */
  rounds?: number;
}

export interface AlluvialNodeBox {
  id: string;
  label: string;
  kind: DomainAlignmentNode["kind"];
  x: number;
  y: number;
  width: number;
  height: number;
  /** 本节点承载的总权重（与其它节点同口径）。 */
  weight: number;
  file_count: number;
  loc: number;
}

export interface AlluvialPort {
  x: number;
  y: number;
  height: number;
}

export interface AlluvialRibbonBox {
  id: string;
  leftId: string;
  rightId: string;
  weight: number;
  file_count: number;
  loc: number;
  is_misplaced: boolean;
  /** 该流带内真错放文件数（缺省时旧输入按整条流带计）。 */
  misplaced_file_count: number;
  /** 同包纯入口门面文件数，不参与错放率分子。 */
  facade_file_count: number;
  /** 共享内核热点文件数，不参与错放率分子。 */
  shared_hotspot_file_count: number;
  sample_files: string[];
  left: AlluvialPort;
  right: AlluvialPort;
  /** 已含上下两条贝塞尔的闭合路径（可直接写进 `<path d>`）。 */
  path: string;
}

export interface AlluvialLayout {
  left: AlluvialNodeBox[];
  right: AlluvialNodeBox[];
  ribbons: AlluvialRibbonBox[];
  /** 两侧共用的总权重。 */
  totalWeight: number;
  /** 真错放权重占比（0..=1）：只计 misplaced_file_count，门面与共享热点不进入分子。 */
  misplacedRatio: number;
  width: number;
  height: number;
}

export function ribbonWeight(ribbon: Pick<AlignmentRibbon, "file_count" | "loc">, weight: AlluvialWeight): number {
  return weight === "loc" ? Math.max(0, ribbon.loc) : Math.max(0, ribbon.file_count);
}

function nodeWeight(node: DomainAlignmentNode, weight: AlluvialWeight): number {
  return weight === "loc" ? Math.max(0, node.loc) : Math.max(0, node.file_count);
}

/**
 * 双向重心法排序。
 *
 * 奇数轮先按左列重心重排右列，偶数轮反过来；`rounds` 固定为 5 时不引入随机性，
 * 相同输入永远给出相同序列。返回两侧的 id 顺序。
 */
export function barycentricOrder(
  leftIds: readonly string[],
  rightIds: readonly string[],
  ribbons: ReadonlyArray<{ left_id: string; right_id: string; weight: number }>,
  rounds = 5,
): { left: string[]; right: string[] } {
  let left = [...leftIds];
  let right = [...rightIds];
  const indexOf = (order: readonly string[], id: string) => {
    const index = order.indexOf(id);
    return index < 0 ? Number.POSITIVE_INFINITY : index;
  };
  const reorder = (
    order: readonly string[],
    reference: readonly string[],
    keyOf: (link: { left_id: string; right_id: string; weight: number }) => [string, string],
  ): string[] => {
    const totals = new Map<string, { sum: number; weight: number }>();
    for (const link of ribbons) {
      const [self, other] = keyOf(link);
      const otherIndex = indexOf(reference, other);
      if (!Number.isFinite(otherIndex) || link.weight <= 0) continue;
      const bucket = totals.get(self) ?? { sum: 0, weight: 0 };
      bucket.sum += otherIndex * link.weight;
      bucket.weight += link.weight;
      totals.set(self, bucket);
    }
    return order
      .map((id, original) => {
        const bucket = totals.get(id);
        // 没有任何流带的节点保持原位置（重心取自身下标，不把它甩到两端）。
        const center = bucket && bucket.weight > 0 ? bucket.sum / bucket.weight : original;
        return { id, center, original, connected: Boolean(bucket && bucket.weight > 0) };
      })
      .sort((a, b) => (
        a.center - b.center
        || (Number(b.connected) - Number(a.connected))
        || a.original - b.original
        || a.id.localeCompare(b.id)
      ))
      .map((entry) => entry.id);
  };
  for (let round = 0; round < Math.max(0, rounds); round += 1) {
    if (round % 2 === 0) {
      right = reorder(right, left, (link) => [link.right_id, link.left_id]);
    } else {
      left = reorder(left, right, (link) => [link.left_id, link.right_id]);
    }
  }
  return { left, right };
}

function stackNodes(
  nodes: readonly DomainAlignmentNode[],
  order: readonly string[],
  geometry: { x: number; width: number; height: number; gap: number; padding: number; minNodeHeight: number },
  weight: AlluvialWeight,
): AlluvialNodeBox[] {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const ordered = order.flatMap((id) => {
    const node = byId.get(id);
    return node ? [node] : [];
  });
  const weights = ordered.map((node) => nodeWeight(node, weight));
  const total = weights.reduce((sum, value) => sum + value, 0);
  const counted = weights.filter((value) => value > 0).length;
  const usable = Math.max(0, geometry.height - 2 * geometry.padding - Math.max(0, counted - 1) * geometry.gap);
  const minH = Math.max(0, geometry.minNodeHeight);
  const extra = Math.max(0, usable - counted * minH);
  let y = geometry.padding;
  return ordered.map((node, index) => {
    const value = weights[index]!;
    const height = value > 0
      ? (total > 0 ? minH + (extra * value) / total : minH)
      : 0;
    const box: AlluvialNodeBox = {
      id: node.id,
      label: node.label,
      kind: node.kind,
      x: geometry.x,
      y,
      width: geometry.width,
      height,
      weight: value,
      file_count: node.file_count,
      loc: node.loc,
    };
    y += height + (value > 0 ? geometry.gap : 0);
    return box;
  });
}

interface PortSlot {
  x: number;
  y: number;
  height: number;
}

/**
 * 单侧端口：同一节点内按对侧节点顺序堆叠，权重比例与节点高度一致。
 *
 * 返回 `ribbonId → port`；端口区间彼此不重叠（堆叠而非覆盖）。
 */
function assignPorts(
  box: AlluvialNodeBox,
  links: ReadonlyArray<{ id: string; weight: number; otherOrder: number; otherId: string }>,
  x: number,
): Map<string, PortSlot> {
  const slots = new Map<string, PortSlot>();
  const total = links.reduce((sum, link) => sum + link.weight, 0);
  if (total <= 0 || box.height <= 0) {
    for (const link of links) slots.set(link.id, { x, y: box.y, height: 0 });
    return slots;
  }
  const sorted = [...links].sort((a, b) => (
    a.otherOrder - b.otherOrder || a.otherId.localeCompare(b.otherId) || a.id.localeCompare(b.id)
  ));
  let y = box.y;
  for (const link of sorted) {
    const height = (box.height * link.weight) / total;
    slots.set(link.id, { x, y, height });
    y += height;
  }
  return slots;
}

/** 流带路径：上沿与下沿各一条三次贝塞尔，两端各留 `min(port.height, gap)` 的垂直收口。 */
export function ribbonPath(left: AlluvialPort, right: AlluvialPort, inset = 12): string {
  const leftTop = left.y;
  const leftBottom = left.y + left.height;
  const rightTop = right.y;
  const rightBottom = right.y + right.height;
  const span = Math.max(inset, Math.min(80, Math.abs(right.x - left.x) * 0.4));
  const c1 = left.x + span;
  const c2 = right.x - span;
  return [
    `M ${round(left.x)} ${round(leftTop)}`,
    `C ${round(c1)} ${round(leftTop)}, ${round(c2)} ${round(rightTop)}, ${round(right.x)} ${round(rightTop)}`,
    `L ${round(right.x)} ${round(rightBottom)}`,
    `C ${round(c2)} ${round(rightBottom)}, ${round(c1)} ${round(leftBottom)}, ${round(left.x)} ${round(leftBottom)}`,
    "Z",
  ].join(" ");
}

function round(value: number): number {
  return Math.round(value * 100) / 100;
}

/** 不需要画的流带：权重为 0，或端点不在任何一列。 */
function usableRibbons(
  view: Pick<DomainAlignmentView, "ribbons">,
  leftIds: Set<string>,
  rightIds: Set<string>,
  weight: AlluvialWeight,
): AlignmentRibbon[] {
  return view.ribbons.filter((ribbon) => (
    leftIds.has(ribbon.left_id)
    && rightIds.has(ribbon.right_id)
    && ribbonWeight(ribbon, weight) > 0
  ));
}

export function layoutAlluvial(
  view: Pick<DomainAlignmentView, "left_nodes" | "right_nodes" | "ribbons">,
  options: AlluvialLayoutOptions,
): AlluvialLayout {
  const weight = options.weight ?? "file_count";
  const nodeWidth = options.nodeWidth ?? 168;
  const gap = options.gap ?? 10;
  const padding = options.padding ?? 8;
  const minNodeHeight = Math.max(0, options.minNodeHeight ?? 0);
  const leftIds = new Set(view.left_nodes.map((node) => node.id));
  const rightIds = new Set(view.right_nodes.map((node) => node.id));
  const links = usableRibbons(view, leftIds, rightIds, weight).map((ribbon) => ({
    left_id: ribbon.left_id,
    right_id: ribbon.right_id,
    weight: ribbonWeight(ribbon, weight),
  }));
  const order = barycentricOrder(
    view.left_nodes.map((node) => node.id),
    view.right_nodes.map((node) => node.id),
    links,
    options.rounds ?? 5,
  );
  const leftCounted = view.left_nodes.filter((node) => nodeWeight(node, weight) > 0).length;
  const rightCounted = view.right_nodes.filter((node) => nodeWeight(node, weight) > 0).length;
  const maxCount = Math.max(leftCounted, rightCounted);
  const canvasHeight = minNodeHeight > 0 && maxCount > 0
    ? Math.max(options.height, maxCount * (minNodeHeight + gap) + 2 * padding + 220)
    : options.height;
  const geometry = {
    x: 0,
    width: nodeWidth,
    height: canvasHeight,
    gap,
    padding,
    minNodeHeight,
  };
  const left = stackNodes(view.left_nodes, order.left, geometry, weight);
  const right = stackNodes(
    view.right_nodes,
    order.right,
    { ...geometry, x: Math.max(nodeWidth, options.width - nodeWidth) },
    weight,
  );
  const leftBoxes = new Map(left.map((box) => [box.id, box]));
  const rightBoxes = new Map(right.map((box) => [box.id, box]));
  const leftOrder = new Map(left.map((box, index) => [box.id, index]));
  const rightOrder = new Map(right.map((box, index) => [box.id, index]));

  const byLeft = new Map<string, Array<{ id: string; weight: number; otherOrder: number; otherId: string }>>();
  const byRight = new Map<string, Array<{ id: string; weight: number; otherOrder: number; otherId: string }>>();
  for (const [index, ribbon] of view.ribbons.entries()) {
    const value = ribbonWeight(ribbon, weight);
    if (value <= 0 || !leftIds.has(ribbon.left_id) || !rightIds.has(ribbon.right_id)) continue;
    const id = `r${index}`;
    const leftBucket = byLeft.get(ribbon.left_id) ?? [];
    leftBucket.push({
      id,
      weight: value,
      otherOrder: rightOrder.get(ribbon.right_id) ?? Number.MAX_SAFE_INTEGER,
      otherId: ribbon.right_id,
    });
    byLeft.set(ribbon.left_id, leftBucket);
    const rightBucket = byRight.get(ribbon.right_id) ?? [];
    rightBucket.push({
      id,
      weight: value,
      otherOrder: leftOrder.get(ribbon.left_id) ?? Number.MAX_SAFE_INTEGER,
      otherId: ribbon.left_id,
    });
    byRight.set(ribbon.right_id, rightBucket);
  }

  const leftPorts = new Map<string, Map<string, PortSlot>>();
  for (const [id, slotLinks] of byLeft) {
    const box = leftBoxes.get(id);
    if (!box) continue;
    leftPorts.set(id, assignPorts(box, slotLinks, box.x + box.width));
  }
  const rightPorts = new Map<string, Map<string, PortSlot>>();
  for (const [id, slotLinks] of byRight) {
    const box = rightBoxes.get(id);
    if (!box) continue;
    rightPorts.set(id, assignPorts(box, slotLinks, box.x));
  }

  const ribbons: AlluvialRibbonBox[] = [];
  let misplaced = 0;
  let total = 0;
  for (const [index, ribbon] of view.ribbons.entries()) {
    const value = ribbonWeight(ribbon, weight);
    if (value <= 0 || !leftIds.has(ribbon.left_id) || !rightIds.has(ribbon.right_id)) continue;
    const id = `r${index}`;
    const leftPort = leftPorts.get(ribbon.left_id)?.get(id);
    const rightPort = rightPorts.get(ribbon.right_id)?.get(id);
    if (!leftPort || !rightPort) continue;
    total += value;
    const misplacedFileCount = ribbon.misplaced_file_count
      ?? (ribbon.is_misplaced ? ribbon.file_count : 0);
    if (misplacedFileCount > 0) {
      misplaced += weight === "file_count"
        ? misplacedFileCount
        : ribbon.file_count > 0
          ? value * (misplacedFileCount / ribbon.file_count)
          : 0;
    }
    ribbons.push({
      id,
      leftId: ribbon.left_id,
      rightId: ribbon.right_id,
      weight: value,
      file_count: ribbon.file_count,
      loc: ribbon.loc,
      is_misplaced: ribbon.is_misplaced,
      misplaced_file_count: misplacedFileCount,
      facade_file_count: ribbon.facade_file_count ?? 0,
      shared_hotspot_file_count: ribbon.shared_hotspot_file_count ?? 0,
      sample_files: [...ribbon.sample_files],
      left: leftPort,
      right: rightPort,
      path: ribbonPath(leftPort, rightPort),
    });
  }

  return {
    left,
    right,
    ribbons,
    totalWeight: total,
    misplacedRatio: total > 0 ? misplaced / total : 0,
    width: options.width,
    height: canvasHeight,
  };
}

/** 单侧端口区间（按节点聚合），单测用它断言“端口不重叠且不越界”。 */
export function portIntervals(
  boxes: readonly AlluvialNodeBox[],
  ribbons: ReadonlyArray<AlluvialRibbonBox>,
  side: "left" | "right",
): Map<string, Array<{ x: number; y: number; height: number }>> {
  const result = new Map<string, Array<{ x: number; y: number; height: number }>>();
  for (const box of boxes) result.set(box.id, []);
  for (const ribbon of ribbons) {
    const id = side === "left" ? ribbon.leftId : ribbon.rightId;
    const port = side === "left" ? ribbon.left : ribbon.right;
    const bucket = result.get(id);
    if (bucket) bucket.push({ x: port.x, y: port.y, height: port.height });
  }
  for (const bucket of result.values()) bucket.sort((a, b) => a.y - b.y);
  return result;
}
