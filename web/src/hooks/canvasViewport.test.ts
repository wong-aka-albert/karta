import { describe, expect, it } from "vitest";
import {
  isCanvasPanGesture,
  isSpacePanShortcut,
  scaledCanvasZoom,
  SPACE_PAN_CLASS,
  WHEEL_ZOOM_STEP,
  wheelZoomFactor,
} from "./canvasViewport";

function key(code: string, target: EventTarget | null = null): Pick<KeyboardEvent, "code" | "target"> {
  return { code, target };
}

describe("空格平移", () => {
  it("只认 Space，不抢输入框/按钮里的空格", () => {
    expect(isSpacePanShortcut(key("Space"))).toBe(true);
    expect(isSpacePanShortcut(key("Enter"))).toBe(false);

    const editable = { closest: () => ({}) } as unknown as EventTarget;
    expect(isSpacePanShortcut(key("Space", editable))).toBe(false);

    const plainNode = { closest: () => null } as unknown as EventTarget;
    expect(isSpacePanShortcut(key("Space", plainNode))).toBe(true);
  });

  it("画布类名稳定（CSS 光标规则依赖它）", () => {
    expect(SPACE_PAN_CLASS).toBe("space-pan");
  });
});

describe("画布统一平移与缩放策略", () => {
  it("中键始终可拖；空格按下时左键也可拖；普通左键/右键不平移", () => {
    expect(isCanvasPanGesture(1, false)).toBe(true);
    expect(isCanvasPanGesture(1, true)).toBe(true);
    expect(isCanvasPanGesture(0, true)).toBe(true);
    expect(isCanvasPanGesture(0, false)).toBe(false);
    expect(isCanvasPanGesture(2, true)).toBe(false);
  });

  it("滚轮上滚放大、下滚缩小，倍率互为倒数；零位移不变", () => {
    expect(wheelZoomFactor(-100)).toBe(WHEEL_ZOOM_STEP);
    expect(wheelZoomFactor(-100)).toBeGreaterThan(1);
    expect(wheelZoomFactor(100)).toBeCloseTo(1 / WHEEL_ZOOM_STEP);
    expect(wheelZoomFactor(100)).toBeLessThan(1);
    expect(wheelZoomFactor(0)).toBe(1);
  });

  it("倍率作用到格子尺寸后取整并夹在上下限内", () => {
    expect(scaledCanvasZoom(28, WHEEL_ZOOM_STEP, 1, 40)).toBe(31);
    expect(scaledCanvasZoom(39, WHEEL_ZOOM_STEP, 1, 40)).toBe(40);
    expect(scaledCanvasZoom(1, 1 / WHEEL_ZOOM_STEP, 1, 40)).toBe(1);
  });

  it("低倍率下滚轮不会卡死在 4px：4px 能继续缩小到 3px，也能放大回 5px", () => {
    expect(scaledCanvasZoom(4, 1 / WHEEL_ZOOM_STEP, 1, 36)).toBe(3);
    expect(scaledCanvasZoom(4, WHEEL_ZOOM_STEP, 1, 36)).toBe(5);
    expect(scaledCanvasZoom(2, 1 / WHEEL_ZOOM_STEP, 1, 36)).toBe(1);
    expect(scaledCanvasZoom(1, WHEEL_ZOOM_STEP, 1, 36)).toBe(2);
  });

  it("从任意可达尺寸连续滚轮都严格朝目标方向前进，直到上下限（不存在死区）", () => {
    for (let start = 1; start <= 36; start += 1) {
      for (let cell = start; cell > 1;) {
        const next = scaledCanvasZoom(cell, 1 / WHEEL_ZOOM_STEP, 1, 36);
        expect(next).toBeLessThan(cell);
        cell = next;
      }
      for (let cell = start; cell < 36;) {
        const next = scaledCanvasZoom(cell, WHEEL_ZOOM_STEP, 1, 36);
        expect(next).toBeGreaterThan(cell);
        cell = next;
      }
    }
  });

  it("按钮 1.25 倍率同样不会在 1px 卡住", () => {
    expect(scaledCanvasZoom(1, 1.25, 1, 36)).toBe(2);
    expect(scaledCanvasZoom(5, 1 / 1.25, 1, 36)).toBe(4);
  });
});