/**
 * 画布交互的共用部分：滚轮缩放、中键拖动、空格平移（Figma 的「手型工具」）。
 *
 * React Flow 与 DSM 的单张 Canvas 共用同一口径：
 * - 滚轮始终缩放（以指针为锚点），不再把滚轮当页面/矩阵上下滚动；
 * - 鼠标中键拖动平移；空格 + 左键拖动也可平移；
 * - ⌘/Ctrl + 滚轮、触控板捏合同样走缩放。
 *
 * React Flow 会在画布内接管上述指针/滚轮事件；DSM Canvas 消费本文件的纯策略，
 * 避免它再维护一套「Ctrl+滚轮才缩放、其余原生滚动」的交互。
 * React Flow 会给可拖动节点挂 `nopan` 类，而从 v11 起「节点不可拖动时可以在节点上
 * 平移」，所以按住空格时把 `nodesDraggable` 切到 false 就能从卡片上直接拖动画布。
 */

import { useEffect, useState } from "react";

/** 空格平移期间画布容器的类名：配合 CSS 把节点光标切成抓取手型。 */
export const SPACE_PAN_CLASS = "space-pan";

/** DOM MouseEvent.button：0 主键、1 中键。 */
export const PRIMARY_MOUSE_BUTTON = 0;
export const MIDDLE_MOUSE_BUTTON = 1;

/** 一次滚轮刻度对应的格子缩放倍率（上滚放大、下滚缩小）。 */
export const WHEEL_ZOOM_STEP = 1.12;

/** 当前指针手势是否应平移画布：中键始终可拖，空格按下时主键也可拖。 */
export function isCanvasPanGesture(button: number, spacePan: boolean): boolean {
  return button === MIDDLE_MOUSE_BUTTON || (button === PRIMARY_MOUSE_BUTTON && spacePan);
}

/** 滚轮方向 → 缩放倍率；零位移不改变缩放。 */
export function wheelZoomFactor(deltaY: number): number {
  if (deltaY === 0) return 1;
  return deltaY < 0 ? WHEEL_ZOOM_STEP : 1 / WHEEL_ZOOM_STEP;
}

/**
 * 把倍率作用到当前格子尺寸，并夹在视图允许的最小/最大值之间。
 *
 * 格子尺寸是整数 px，低倍率时 12% 的步长不足 1px（例如 4 / 1.12 = 3.57 → round 4），
 * 单纯四舍五入会在 4px 形成死区：继续滚轮既缩不小也放不大。这里保证只要还没到
 * min/max，单次滚轮至少沿目标方向前进 1px；仍保留倍率在常规尺寸下的平滑步进。
 */
export function scaledCanvasZoom(current: number, factor: number, min: number, max: number): number {
  const rounded = Math.round(current * factor);
  if (factor > 1) return Math.min(max, Math.max(rounded, Math.floor(current) + 1));
  if (factor < 1) return Math.max(min, Math.min(rounded, Math.ceil(current) - 1));
  return Math.max(min, Math.min(max, rounded));
}

/**
 * 空格是否应触发手型平移：只认 Space，且不抢输入框、按钮与 contenteditable 里的空格。
 * 拆成纯函数便于单测（浏览器里的真实事件对象无法直接断言）。
 */
export function isSpacePanShortcut(event: Pick<KeyboardEvent, "code" | "target">): boolean {
  if (event.code !== "Space") return false;
  const element = event.target as HTMLElement | null;
  return !element?.closest?.("input, textarea, select, button, [contenteditable=true]");
}

/**
 * 按住空格期间返回 true（视图据此把 `nodesDraggable` 切到 false）。
 * keyup 丢失（切窗口/失焦）时会自动复位，不会把画布卡在「节点拖不动」的状态。
 */
export function useSpacePan(): boolean {
  const [panning, setPanning] = useState(false);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isSpacePanShortcut(event)) return;
      // 空格默认会滚动页面；画布交互期间不该把工作台滚走。
      event.preventDefault();
      if (!event.repeat) setPanning(true);
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.code === "Space") setPanning(false);
    };
    const reset = () => setPanning(false);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", reset);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", reset);
    };
  }, []);

  return panning;
}