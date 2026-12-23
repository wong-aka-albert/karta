import { Position } from "@xyflow/react";
import { describe, expect, it } from "vitest";
import { graphHandlePositions, resolveGraphDirection, toggleGraphDirection } from "./graphDirection";

describe("通用画布方向模型", () => {
  it("RIGHT 使用 Left/Right，DOWN 使用 Top/Bottom", () => {
    expect(graphHandlePositions("RIGHT")).toEqual({
      target: Position.Left,
      source: Position.Right,
    });
    expect(graphHandlePositions("DOWN")).toEqual({
      target: Position.Top,
      source: Position.Bottom,
    });
  });

  it("toggleGraphDirection 在 RIGHT 与 DOWN 之间往返", () => {
    expect(toggleGraphDirection("RIGHT")).toBe("DOWN");
    expect(toggleGraphDirection("DOWN")).toBe("RIGHT");
  });

  it("resolveGraphDirection：对象取 direction，fixed 给出确定性默认 RIGHT", () => {
    expect(resolveGraphDirection({ direction: "RIGHT", onToggle: () => {} })).toBe("RIGHT");
    expect(resolveGraphDirection({ direction: "DOWN", onToggle: () => {} })).toBe("DOWN");
    expect(resolveGraphDirection("fixed")).toBe("RIGHT");
  });
});
