import { describe, expect, it } from "vitest";
import { dynamicPortOffsets, dynamicPortSlot, roundedOrthogonalPath } from "./ElkOrthogonalEdge";
import { diamondBack, diamondHeadPath, makeArrowHead, shrinkLastSegment } from "./arrowGeometry";

describe("正交边 SVG", () => {
  it("拐角回缩为二次贝塞尔，不产生越界坐标", () => {
    expect(roundedOrthogonalPath([
      { x: 0, y: 0 },
      { x: 20, y: 0 },
      { x: 20, y: 20 },
    ], 5)).toBe("M 0,0 L 15,0 Q 20,0 20,5 L 20,20");
  });

  it("终点向上一段回缩，避免箭头被目标边框覆盖", () => {
    expect(shrinkLastSegment([
      { x: 0, y: 0 },
      { x: 20, y: 0 },
      { x: 20, y: 20 },
    ])).toEqual([
      { x: 0, y: 0 },
      { x: 20, y: 0 },
      { x: 20, y: 17 },
    ]);
  });

  it("重复点和短末段不会产生 NaN", () => {
    const points = [{ x: 0, y: 0 }, { x: 0, y: 0 }, { x: 1, y: 0 }];
    const shortened = shrinkLastSegment(points);
    expect(shortened[0]).toEqual({ x: 0, y: 0 });
    expect(shortened[1]?.x).toBeCloseTo(2 / 3);
    expect(shortened[1]?.y).toBe(0);
    expect(roundedOrthogonalPath(points)).not.toContain("NaN");
  });

  it("领域菱形有独立远端顶点，线身可止于符号之外", () => {
    const head = makeArrowHead({ x: 20, y: 10 }, { x: 1, y: 0 }, 2);
    expect(head).not.toBeNull();
    if (!head) return;
    const back = diamondBack(head);
    expect(back.x).toBeLessThan(head.base.x);
    expect(diamondHeadPath(head)).toContain(`${back.x},${back.y}`);
    expect(back).not.toEqual(head.base);
  });

  it("拖动后的动态正交路由按边 ID 分配确定性端口偏移，多条入边不再重合", () => {
    const ids = ["edge:a→b#1", "edge:a→b#2", "edge:a→b#3", "edge:a→b#4", "edge:c→b#1"];
    for (const id of ids) {
      expect(dynamicPortOffsets(id)).toEqual(dynamicPortOffsets(id));
      expect(dynamicPortSlot(id, 9)).toBe(dynamicPortSlot(id, 9));
    }
    const offsets = ids.map(dynamicPortOffsets);
    const sources = new Set(offsets.map((item) => item.source));
    const targets = new Set(offsets.map((item) => item.target));
    expect(sources.size).toBeGreaterThanOrEqual(3);
    expect(targets.size).toBeGreaterThanOrEqual(3);
    for (const item of offsets) {
      expect(Math.abs(item.source)).toBeLessThanOrEqual(16);
      expect(Math.abs(item.target)).toBeLessThanOrEqual(16);
      expect(Math.abs(item.source % 4)).toBe(0);
      expect(Math.abs(item.target % 4)).toBe(0);
    }
    // 槽位稳定限制在 [-4, 4]，不依赖渲染顺序或随机数。
    for (let index = 0; index < 50; index += 1) {
      const slot = dynamicPortSlot(`arbitrary:${index}`, 9);
      expect(slot).toBeGreaterThanOrEqual(-4);
      expect(slot).toBeLessThanOrEqual(4);
    }
  });
});
