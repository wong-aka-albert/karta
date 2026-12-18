/**
 * DSM 的行列可见区间计算。
 *
 * 纯几何：给定滚动偏移、视口尺寸、格子尺寸、轴数与表头宽度，返回要绘制的行/列区间。
 * 绘制细节（LOD、命中测试、canvas）在 `dsmCanvas.ts`；这里保持无 DOM、无 React 依赖。
 */

export interface VirtualRange {
  start: number;
  end: number;
}

/**
 * 计算含固定表头偏移的可见区间，end 为开区间。
 *
 * `headerSize` 是滚动方向上冻结表头的厚度（行方向扣列头高度，列方向扣行头宽度）。
 */
export function visibleRange(
  scroll: number,
  viewport: number,
  itemSize: number,
  count: number,
  headerSize: number,
  overscan = 3,
): VirtualRange {
  const visibleStart = Math.max(0, scroll - headerSize);
  const visibleEnd = Math.max(visibleStart, scroll + viewport - headerSize);
  // start 夹到 count-1：矩阵变小（粒度切换/筛选）而滚动状态还没跟上时，
  // 仍渲染最后一行/列，而不是整片空白等下一帧。
  const start = Math.min(Math.max(0, count - 1), Math.max(0, Math.floor(visibleStart / itemSize) - overscan));
  const end = Math.min(count, Math.max(start, Math.ceil(visibleEnd / itemSize) + overscan));
  return { start, end };
}