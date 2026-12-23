/**
 * 布局几何断言用的纯函数（不依赖 React / ELK 运行时）。
 *
 * 三视图闭环与 ELK 回归测试都需要同一套「绝对矩形 / 重叠面积 / 点到矩形距离」口径，
 * 因此从这里导出，测试与后续碰撞检测共用一份实现，避免两边各写一套近似公式。
 */

export interface GeomPoint {
  x: number;
  y: number;
}

export interface GeomRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 父相对矩形 → 绝对矩形（直接给绝对坐标时省略 parent）。 */
export function absoluteRect(
  rect: GeomRect,
  parent?: GeomRect,
): GeomRect {
  if (!parent) return { ...rect };
  return { ...rect, x: rect.x + parent.x, y: rect.y + parent.y };
}

/** 两个矩形的重叠面积（不相交为 0）。 */
export function overlapArea(left: GeomRect, right: GeomRect): number {
  const width = Math.min(left.x + left.width, right.x + right.width) - Math.max(left.x, right.x);
  const height = Math.min(left.y + left.height, right.y + right.height) - Math.max(left.y, right.y);
  if (width <= 0 || height <= 0) return 0;
  return width * height;
}

/** 点是否落在矩形内（含边界）。 */
export function rectContains(rect: GeomRect, point: GeomPoint): boolean {
  return point.x >= rect.x && point.x <= rect.x + rect.width
    && point.y >= rect.y && point.y <= rect.y + rect.height;
}

/** 点到矩形的最短距离（点在矩形内为 0）。 */
export function distanceToRect(rect: GeomRect, point: GeomPoint): number {
  const dx = Math.max(rect.x - point.x, 0, point.x - (rect.x + rect.width));
  const dy = Math.max(rect.y - point.y, 0, point.y - (rect.y + rect.height));
  return Math.hypot(dx, dy);
}

/**
 * 边标签的近似包围盒。
 *
 * 画布上的标签是 HTML（真实测量只有浏览器能做），这里按等宽字宽估算，
 * 用来给「标签互不重叠 / 不压节点」这类回归断言一个确定性的口径。
 */
export function labelRectAt(anchor: GeomPoint, text: string, fontSize = 12): GeomRect {
  const charWidth = fontSize * 0.62;
  const width = Math.max(fontSize, [...text].length * charWidth);
  const height = fontSize + 4;
  return {
    x: anchor.x - width / 2,
    y: anchor.y - height / 2,
    width,
    height,
  };
}
