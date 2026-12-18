import { describe, expect, it } from "vitest";
import { Position } from "@xyflow/react";
import {
  arrowDimensions,
  arrowHeadPath,
  makeArrowHead,
  splitArrowEnd,
  targetDirection,
} from "./arrowGeometry";

describe("独立方向箭头几何", () => {
  it("细线保留原尺寸，粗线两侧始终露出", () => {
    expect(arrowDimensions(1.4)).toEqual({ length: 3.5, halfWidth: 2.8 });
    for (const strokeWidth of [1.4, 2.6, 6.25, 12, 30]) {
      const arrow = arrowDimensions(strokeWidth);
      expect(arrow.halfWidth * 2).toBeGreaterThanOrEqual(strokeWidth + 4);
      expect(arrow.length).toBeGreaterThan(0);
    }
  });

  it("线身止于箭头根部，不再画到箭头尖端", () => {
    const result = splitArrowEnd([
      { x: 0, y: 0 },
      { x: 20, y: 0 },
      { x: 20, y: 20 },
    ], 6.25)!;
    expect(result.head.tip).toEqual({ x: 20, y: 17 });
    expect(result.head.base.y).toBeCloseTo(10.575);
    expect(result.shaft.at(-1)).toEqual(result.head.base);
    expect(Math.hypot(
      result.head.tip.x - result.head.base.x,
      result.head.tip.y - result.head.base.y,
    )).toBeCloseTo(result.head.length);
    expect(result.head.left.x).toBeCloseTo(14.86);
    expect(result.head.right.x).toBeCloseTo(25.14);
  });

  it("动态路由按目标端口方向生成相同的分离几何", () => {
    expect(targetDirection(Position.Left)).toEqual({ x: 1, y: 0 });
    expect(targetDirection(Position.Right)).toEqual({ x: -1, y: 0 });
    expect(targetDirection(Position.Top)).toEqual({ x: 0, y: 1 });
    expect(targetDirection(Position.Bottom)).toEqual({ x: 0, y: -1 });
    const head = makeArrowHead({ x: 100, y: 50 }, targetDirection(Position.Left), 2.6)!;
    expect(head.tip).toEqual({ x: 97, y: 50 });
    expect(head.base).toEqual({ x: 92.875, y: 50 });
    expect(head.left.y).toBeCloseTo(53.3);
    expect(head.right.y).toBeCloseTo(46.7);
  });

  it("重复点、短末段和非法线宽不会产生 NaN", () => {
    const result = splitArrowEnd([{ x: 0, y: 0 }, { x: 0, y: 0 }, { x: 1, y: 0 }], Number.NaN)!;
    expect(result.head.length).toBeGreaterThan(0);
    expect(result.head.length).toBeLessThanOrEqual(0.5);
    expect(arrowHeadPath(result.head)).not.toContain("NaN");
    expect(arrowDimensions(Number.POSITIVE_INFINITY)).toEqual({ length: 3.5, halfWidth: 2.8 });
    expect(makeArrowHead({ x: 0, y: 0 }, { x: 0, y: 0 }, 1.4)).toBeNull();
  });
});
