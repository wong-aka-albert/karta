/**
 * 画布交互的共用部分：空格平移（Figma 的「手型工具」）。
 *
 * 背景：React Flow 默认「拖动画布平移 / 滚轮缩放」。在 macOS 触控板上，拖动画布只能
 * 从空白处开始（落在卡片上会拖动卡片），而中键拖动没有对应的触控板手势。
 * 这里只补「空格 + 拖动」这一种平移入口，**不改滚轮/捏合语义**：
 * 滚轮仍是缩放、捏合仍是缩放、⌘/Ctrl + 滚轮仍是缩放，空白处左键与中键拖动仍是平移。
 *
 * React Flow 会给可拖动节点挂 `nopan` 类，而从 v11 起「节点不可拖动时可以在节点上
 * 平移」，所以按住空格时把 `nodesDraggable` 切到 false 就能从卡片上直接拖动画布。
 */

import { useEffect, useState } from "react";

/** 空格平移期间画布容器的类名：配合 CSS 把节点光标切成抓取手型。 */
export const SPACE_PAN_CLASS = "space-pan";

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