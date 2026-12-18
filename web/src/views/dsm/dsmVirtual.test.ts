import { describe, expect, it } from "vitest";
import { visibleRange } from "./dsmVirtual";

/**
 * 这些断言来自真实浏览器里 `.dsm-scroll` 的实测视口，锁住「窗口必须覆盖右/下边界」：
 * 旧实现用 800×600 占位视口 + 从不重测，导致右侧 1393px、底部 455px 整片空白。
 */
describe("DSM 行列可见区间", () => {
  const CELL = 28;
  const ROW_HEADER = 220;
  const COL_HEADER = 38;

  const columnRight = (range: { end: number }) => ROW_HEADER + range.end * CELL;
  const rowBottom = (range: { end: number }) => COL_HEADER + range.end * CELL;

  it("固定表头偏移与 overscan：窗口两端各多 3 格", () => {
    // 列表头 38px、行表头 220px 都要从可视尺寸里扣掉。
    expect(visibleRange(0, 500, CELL, 100, ROW_HEADER)).toEqual({ start: 0, end: 13 });
    const aligned = visibleRange(500, 560, CELL, 100, ROW_HEADER);
    expect(aligned).toEqual({ start: 7, end: 33 });
    // 去掉 overscan 就是 10..30 这 20 个整格。
    expect(visibleRange(500, 560, CELL, 100, ROW_HEADER, 0)).toEqual({ start: 10, end: 30 });
    // 极小视口 + 边界夹取。
    expect(visibleRange(0, 0, CELL, 200, 142)).toEqual({ start: 0, end: 3 });
    expect(visibleRange(5_600, 600, CELL, 200, 142)).toEqual({ start: 191, end: 200 });
  });

  it("窗口覆盖视口右边界与底边（2560×1264 实测视口）", () => {
    const columns = visibleRange(1_000, 2_293, CELL, 163, ROW_HEADER);
    expect(columns).toEqual({ start: 24, end: 113 });
    expect(columnRight(columns)).toBeGreaterThanOrEqual(1_000 + 2_293);
    expect(columnRight(columns)).toBe(3_384);
    const rows = visibleRange(3_437, 1_165, CELL, 163, COL_HEADER);
    expect(rows).toEqual({ start: 118, end: 163 });
    expect(rowBottom(rows)).toBe(3_437 + 1_165);
  });

  it("矩阵变小而滚动状态滞后时仍渲染最后一行/列，不整片空白", () => {
    expect(visibleRange(999_999, 1_165, CELL, 10, COL_HEADER)).toEqual({ start: 9, end: 10 });
    expect(visibleRange(999_999, 2_293, CELL, 10, ROW_HEADER)).toEqual({ start: 9, end: 10 });
    expect(visibleRange(0, 800, CELL, 0, ROW_HEADER)).toEqual({ start: 0, end: 0 });
  });

  it("窗口大小只取决于视口，与轴数无关（2,000 项也不会多画）", () => {
    const columns = visibleRange(20_000, 1_173, CELL, 2_000, ROW_HEADER);
    expect(columns.end - columns.start).toBeLessThan(60);
    const rows = visibleRange(20_000, 801, CELL, 2_000, COL_HEADER);
    expect(rows.end - rows.start).toBeLessThan(40);
  });
});