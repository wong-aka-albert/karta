/**
 * Alluvial 布局（形态 3）的纯函数断言。
 *
 * 覆盖：
 * - 两列节点总高度守恒（含间距后恰好等于可用高度）、流带端口填满节点且互不重叠;
 * - 5 轮重心法确定性（同输入同输出）且能消除交叉（对比交叉计数）;
 * - 错放流带占比、权重口径（file_count / loc）、端点缺失的流带被丢弃;
 * - 流带路径是闭合的 `M ... C ... L ... C ... Z`。
 */

import { describe, expect, it } from "vitest";
import type { AlignmentRibbon, DomainAlignmentNode } from "../api/types";
import {
  barycentricOrder,
  layoutAlluvial,
  portIntervals,
  ribbonPath,
  ribbonWeight,
} from "./alluvialLayout";

function node(id: string, kind: DomainAlignmentNode["kind"], file_count: number, loc = file_count * 10): DomainAlignmentNode {
  return { id, label: id, kind, file_count, loc };
}

function ribbon(left: string, right: string, file_count: number, extra: Partial<AlignmentRibbon> = {}): AlignmentRibbon {
  return {
    left_id: left,
    right_id: right,
    file_count,
    loc: file_count * 10,
    is_misplaced: false,
    sample_files: [`${left}/${right}.rs`],
    ...extra,
  };
}

const VIEW = {
  left_nodes: [node("crates/a", "package", 4), node("crates/b", "package", 6)],
  right_nodes: [node("order", "domain", 7), node("shared_kernel", "shared_kernel", 3)],
  ribbons: [
    ribbon("crates/a", "order", 4),
    ribbon("crates/b", "order", 3),
    ribbon("crates/b", "shared_kernel", 3),
  ],
};

/** 交叉计数：左序与右序都单调递增的对为“不交叉”。 */
function crossings(
  leftOrder: readonly string[],
  rightOrder: readonly string[],
  ribbons: ReadonlyArray<{ left_id: string; right_id: string }>,
): number {
  const left = new Map(leftOrder.map((id, index) => [id, index]));
  const right = new Map(rightOrder.map((id, index) => [id, index]));
  let count = 0;
  for (const [index, first] of ribbons.entries()) {
    for (const second of ribbons.slice(index + 1)) {
      const a = [left.get(first.left_id)!, right.get(first.right_id)!] as const;
      const b = [left.get(second.left_id)!, right.get(second.right_id)!] as const;
      if ((a[0] - b[0]) * (a[1] - b[1]) < 0) count += 1;
    }
  }
  return count;
}

describe("Alluvial 布局", () => {
  it("两列节点总高度守恒：含间距恰好填满可用高度", () => {
    const layout = layoutAlluvial(VIEW, { width: 640, height: 400, padding: 8, gap: 10 });
    const usable = 400 - 2 * 8;
    const sum = (boxes: typeof layout.left) => boxes.reduce(
      (sum, box) => sum + box.height,
      Math.max(0, boxes.length - 1) * 10,
    );
    expect(sum(layout.left)).toBeCloseTo(usable, 6);
    expect(sum(layout.right)).toBeCloseTo(usable, 6);
    // 权重口径一致：同一总权重在两侧都成立。
    expect(layout.totalWeight).toBe(10);
    expect(layout.left.map((box) => box.id)).toEqual(["crates/a", "crates/b"]);
    for (const box of layout.left) {
      expect(box.height).toBeCloseTo((usable - 10) * box.weight / 10, 6);
    }
  });

  it("流带端口填满各自节点、互不重叠且不越界", () => {
    const layout = layoutAlluvial(VIEW, { width: 640, height: 400, padding: 8, gap: 10 });
    for (const side of ["left", "right"] as const) {
      const boxes = side === "left" ? layout.left : layout.right;
      const intervals = portIntervals(boxes, layout.ribbons, side);
      for (const box of boxes) {
        const ports = intervals.get(box.id) ?? [];
        const filled = ports.reduce((sum, port) => sum + port.height, 0);
        expect(filled).toBeCloseTo(box.height, 6);
        let cursor = box.y;
        for (const port of ports) {
          expect(port.y).toBeCloseTo(cursor, 6);
          expect(port.height).toBeGreaterThan(0);
          cursor += port.height;
        }
        expect(cursor).toBeCloseTo(box.y + box.height, 6);
      }
    }
    // 左侧端口贴右边界、右侧端口贴左边界（流带不穿透节点框）。
    for (const item of layout.ribbons) {
      const leftBox = layout.left.find((box) => box.id === item.leftId)!;
      const rightBox = layout.right.find((box) => box.id === item.rightId)!;
      expect(item.left.x).toBeCloseTo(leftBox.x + leftBox.width, 6);
      expect(item.right.x).toBeCloseTo(rightBox.x, 6);
    }
  });

  it("5 轮重心法确定性，并能把交叉数降到 0", () => {
    // 右列顺序故意反着给：order ↔ shared_kernel 交叉两次。
    const crossed = {
      left_nodes: [node("L1", "package", 5), node("L2", "package", 5)],
      right_nodes: [node("R2", "domain", 5), node("R1", "domain", 5)],
      ribbons: [ribbon("L1", "R1", 5), ribbon("L2", "R2", 5)],
    };
    const order = barycentricOrder(
      crossed.left_nodes.map((item) => item.id),
      crossed.right_nodes.map((item) => item.id),
      crossed.ribbons.map((item) => ({ left_id: item.left_id, right_id: item.right_id, weight: item.file_count })),
      5,
    );
    expect(order.right).toEqual(["R1", "R2"]);
    expect(order.left).toEqual(["L1", "L2"]);
    expect(crossings(order.left, order.right, crossed.ribbons)).toBe(0);
    // 再算一次完全一致（无随机数、无时间依赖）。
    expect(barycentricOrder(
      crossed.left_nodes.map((item) => item.id),
      crossed.right_nodes.map((item) => item.id),
      crossed.ribbons.map((item) => ({ left_id: item.left_id, right_id: item.right_id, weight: item.file_count })),
      5,
    )).toEqual(order);
    const layout = layoutAlluvial(crossed, { width: 600, height: 300 });
    expect(layout.right.map((box) => box.id)).toEqual(["R1", "R2"]);
  });

  it("错放流带占比与流带标记来自输入，不重新判定", () => {
    const layout = layoutAlluvial({
      ...VIEW,
      ribbons: [
        ribbon("crates/a", "order", 4),
        ribbon("crates/b", "order", 3, { is_misplaced: true }),
        ribbon("crates/b", "shared_kernel", 3),
      ],
    }, { width: 640, height: 400 });
    expect(layout.misplacedRatio).toBeCloseTo(0.3, 6);
    expect(layout.ribbons.filter((item) => item.is_misplaced).map((item) => item.leftId)).toEqual(["crates/b"]);
    // 旧输入缺省 misplaced_file_count 时回退为整条错放流带的文件数。
    expect(layout.ribbons.find((item) => item.is_misplaced)?.misplaced_file_count).toBe(3);

    const exact = layoutAlluvial({
      ...VIEW,
      ribbons: [
        ribbon("crates/a", "order", 4),
        ribbon("crates/b", "order", 3, { is_misplaced: true, misplaced_file_count: 1 }),
        ribbon("crates/b", "shared_kernel", 3),
      ],
    }, { width: 640, height: 400 });
    expect(exact.misplacedRatio).toBeCloseTo(0.1, 6);
    expect(exact.ribbons.find((item) => item.is_misplaced)?.misplaced_file_count).toBe(1);

    // LOC 口径拿不到逐文件 LOC：按流带内错放文件比例（1/3）折算错放权重。
    const byLoc = layoutAlluvial({
      ...VIEW,
      ribbons: [
        ribbon("crates/a", "order", 4, { loc: 40 }),
        ribbon("crates/b", "order", 3, { loc: 30, is_misplaced: true, misplaced_file_count: 1 }),
        ribbon("crates/b", "shared_kernel", 3, { loc: 30 }),
      ],
    }, { width: 640, height: 400, weight: "loc" });
    expect(byLoc.misplacedRatio).toBeCloseTo(0.1, 6);
  });

  it("共享热点与同包门面不进入错放率，只按精确 misplaced_file_count 计数", () => {
    const layout = layoutAlluvial({
      ...VIEW,
      ribbons: [
        ribbon("crates/a", "order", 4, { is_misplaced: true, misplaced_file_count: 1 }),
        ribbon("crates/b", "order", 3),
        ribbon("crates/b", "shared_kernel", 3, {
          is_misplaced: false,
          misplaced_file_count: 0,
          shared_hotspot_file_count: 2,
          facade_file_count: 1,
        }),
      ],
    }, { width: 640, height: 400 });
    expect(layout.misplacedRatio).toBeCloseTo(0.1, 6);
    const shared = layout.ribbons.find((item) => item.rightId === "shared_kernel")!;
    expect(shared.is_misplaced).toBe(false);
    expect(shared.misplaced_file_count).toBe(0);
    expect(shared.shared_hotspot_file_count).toBe(2);
    expect(shared.facade_file_count).toBe(1);
    expect(layout.ribbons.filter((item) => item.is_misplaced)).toHaveLength(1);
  });

  it("loc 口径下高度按 LOC 分配，权重为 0 的节点不占高度但仍返回", () => {
    const empty = node("unassigned", "unassigned", 0, 0);
    const layout = layoutAlluvial({
      left_nodes: [node("crates/a", "package", 4, 40), node("crates/b", "package", 6, 60)],
      right_nodes: [node("order", "domain", 7, 70), node("shared_kernel", "shared_kernel", 3, 30), empty],
      ribbons: [
        ribbon("crates/a", "order", 4),
        ribbon("crates/b", "order", 3),
        ribbon("crates/b", "shared_kernel", 3),
      ],
    }, { width: 640, height: 400, weight: "loc", gap: 10, padding: 8 });
    expect(layout.totalWeight).toBe(100);
    const order = layout.left.find((box) => box.id === "crates/a")!;
    expect(order.height).toBeCloseTo((400 - 16 - 10) * 40 / 100, 6);
    const unassigned = layout.right.find((box) => box.id === "unassigned")!;
    expect(unassigned.height).toBe(0);
    expect(unassigned.weight).toBe(0);
    // 高度为 0 的节点不占间距：右侧可用高度只被两个有流带的节点分享。
    const counted = layout.right.filter((box) => box.weight > 0);
    expect(counted.reduce((sum, box) => sum + box.height, 0)).toBeCloseTo(400 - 16 - 10, 6);
  });

  it("端点缺失或权重为 0 的流带不进入布局", () => {
    const layout = layoutAlluvial({
      ...VIEW,
      ribbons: [
        ...VIEW.ribbons,
        ribbon("crates/ghost", "order", 5),
        ribbon("crates/a", "ghost", 5),
        ribbon("crates/a", "shared_kernel", 0),
      ],
    }, { width: 640, height: 400 });
    expect(layout.ribbons).toHaveLength(3);
    expect(layout.totalWeight).toBe(10);
  });

  it("流带路径闭合且用三次贝塞尔连接两端", () => {
    const path = ribbonPath({ x: 168, y: 20, height: 40 }, { x: 472, y: 100, height: 30 });
    expect(path.startsWith("M ")).toBe(true);
    expect(path.endsWith("Z")).toBe(true);
    expect((path.match(/C /g) ?? [])).toHaveLength(2);
    expect(path).toContain("L 472 130");
    const layout = layoutAlluvial(VIEW, { width: 640, height: 400 });
    for (const item of layout.ribbons) expect(item.path.endsWith("Z")).toBe(true);
  });

  it("权重口径只读后端字段：file_count 与 loc 两套口径都可复现", () => {
    expect(ribbonWeight({ file_count: 3, loc: 90 }, "file_count")).toBe(3);
    expect(ribbonWeight({ file_count: 3, loc: 90 }, "loc")).toBe(90);
    const byFiles = layoutAlluvial(VIEW, { width: 640, height: 400, weight: "file_count" });
    const byLoc = layoutAlluvial(VIEW, { width: 640, height: 400, weight: "loc" });
    expect(byFiles.totalWeight).toBe(10);
    expect(byLoc.totalWeight).toBe(100);
  });

  it("偏态分布设置 minNodeHeight 后：小节点不再压成几像素，两列底边对齐且端口填满节点", () => {
    const smallCounts = [58, 17, 14, 10, 9, 8, 7, 6, 5, 4, 4, 3, 3, 2, 2];
    const left_nodes: DomainAlignmentNode[] = [
      node("top_dir:web", "top_dir", 162),
      ...smallCounts.map((count, index) => node(`package:crates/k${index}`, "package", count)),
    ];
    const right_nodes: DomainAlignmentNode[] = [
      node("domain:web", "domain", 159),
      ...smallCounts.map((count, index) => node(`domain:d${index}`, "domain", count + (index === 0 ? 3 : 0))),
    ];
    const ribbons: AlignmentRibbon[] = [
      ribbon("top_dir:web", "domain:web", 159),
      ribbon("top_dir:web", "domain:d0", 3, { is_misplaced: true }),
      ...smallCounts.map((count, index) => ribbon(`package:crates/k${index}`, `domain:d${index}`, count)),
    ];

    const layout = layoutAlluvial(
      { left_nodes, right_nodes, ribbons },
      { width: 900, height: 500, gap: 8, padding: 10, minNodeHeight: 26 },
    );

    expect(layout.height).toBeGreaterThanOrEqual(500);
    for (const side of ["left", "right"] as const) {
      const boxes = side === "left" ? layout.left : layout.right;
      for (const box of boxes) {
        expect(box.height).toBeGreaterThanOrEqual(26);
      }
      const last = boxes[boxes.length - 1]!;
      expect(last.y + last.height).toBeCloseTo(layout.height - 10, 6);

      const intervals = portIntervals(boxes, layout.ribbons, side);
      for (const box of boxes) {
        const ports = intervals.get(box.id) ?? [];
        expect(ports.reduce((sum, port) => sum + port.height, 0)).toBeCloseTo(box.height, 6);
        let cursor = box.y;
        for (const port of ports) {
          expect(port.y).toBeCloseTo(cursor, 6);
          cursor += port.height;
        }
        expect(cursor).toBeCloseTo(box.y + box.height, 6);
      }
    }
  });
});