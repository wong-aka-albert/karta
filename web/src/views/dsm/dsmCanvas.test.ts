import { describe, expect, it } from "vitest";
import type { DsmCell, DsmDirection } from "../../api/types";
import {
  DSM_COL_HEADER,
  DSM_MIN_CELL,
  DSM_ROW_HEADER,
  cellBucket,
  cellPaint,
  cycleScrollTarget,
  dsmCellAt,
  dsmCellEndpoints,
  dsmItemLabels,
  dsmCellRect,
  dsmExtent,
  dsmGeometry,
  dsmLod,
  dsmRowHeaderAt,
  dsmWindow,
  formatCellCount,
  indexDsmCells,
  mirrorDsmCells,
  rowCellsInRange,
  type DsmPalette,
} from "./dsmCanvas";

function cell(
  row: number,
  column: number,
  count = 1,
  overrides: Partial<DsmCell> = {},
): DsmCell {
  return {
    row,
    column,
    count,
    is_cycle: false,
    in_upper_triangle: false,
    sample_callsites: [],
    uses_direction: "row_uses_col",
    mfas_recommended: false,
    unique_file_pairs: count,
    max_provenance: "static_normalized",
    ...overrides,
  };
}

describe("DSM canvas 几何与命中测试", () => {
  it("格子尺寸夹在 1–36px，内容总尺寸包含冻结表头", () => {
    expect(dsmGeometry(0, 10).cell).toBe(1);
    expect(dsmGeometry(1, 10).cell).toBe(1);
    expect(dsmGeometry(99, 10).cell).toBe(36);
    const extent = dsmExtent(dsmGeometry(28, 10));
    expect(extent).toEqual({ width: DSM_ROW_HEADER + 280, height: DSM_COL_HEADER + 280 });
  });

  it("落在冻结表头上的点不算单元格", () => {
    const geometry = dsmGeometry(28, 10);
    const scroll = { top: 0, left: 0 };
    expect(dsmCellAt({ x: 0, y: 0 }, scroll, geometry)).toBeNull();
    expect(dsmCellAt({ x: DSM_ROW_HEADER - 1, y: DSM_COL_HEADER + 5 }, scroll, geometry)).toBeNull();
    expect(dsmCellAt({ x: DSM_ROW_HEADER + 5, y: DSM_COL_HEADER - 1 }, scroll, geometry)).toBeNull();
    expect(dsmCellAt({ x: DSM_ROW_HEADER, y: DSM_COL_HEADER }, scroll, geometry)).toEqual({ row: 0, col: 0 });
  });

  it("命中测试与绘制矩形完全互逆（含滚动偏移与右/下边界）", () => {
    const geometry = dsmGeometry(28, 200);
    const scroll = { top: 137, left: 421 };
    for (const [row, col] of [[0, 0], [3, 7], [42, 91], [199, 199]] as const) {
      const rect = dsmCellRect(row, col, scroll, geometry);
      // 只测视口内的格子；视口外的矩形坐标本来就可能是负的，那属于正常。
      if (rect.x < DSM_ROW_HEADER || rect.y < DSM_COL_HEADER) continue;
      expect(dsmCellAt({ x: rect.x, y: rect.y }, scroll, geometry)).toEqual({ row, col });
      expect(dsmCellAt({ x: rect.x + rect.size - 1, y: rect.y + rect.size - 1 }, scroll, geometry))
        .toEqual({ row, col });
    }
  });

  it("超出矩阵范围返回 null，不会命中越界行列", () => {
    const geometry = dsmGeometry(28, 4);
    const scroll = { top: 0, left: 0 };
    expect(dsmCellAt({ x: DSM_ROW_HEADER + 4 * 28, y: DSM_COL_HEADER + 2 }, scroll, geometry)).toBeNull();
    expect(dsmCellAt({ x: DSM_ROW_HEADER + 2, y: DSM_COL_HEADER + 4 * 28 }, scroll, geometry)).toBeNull();
  });
});

describe("DSM canvas 稀疏索引与 LOD", () => {
  it("按行建索引并保持列升序", () => {
    const rows = indexDsmCells([cell(1, 5), cell(0, 3), cell(1, 2), cell(0, 9)], 3);
    expect(rows.map((row) => row.map((item) => item.column))).toEqual([[3, 9], [2, 5], []]);
  });

  it("越界行不会被塞进矩阵", () => {
    const rows = indexDsmCells([cell(9, 0)], 2);
    expect(rows).toEqual([[], []]);
  });

  it("只取可见列区间的非空单元格（二分 + 顺序扫描）", () => {
    const row = indexDsmCells([cell(0, 1), cell(0, 4), cell(0, 7), cell(0, 10)], 1)[0]!;
    expect(rowCellsInRange(row, 4, 10).map((item) => item.column)).toEqual([4, 7]);
    expect(rowCellsInRange(row, 5, 6)).toEqual([]);
    expect(rowCellsInRange(row, 0, 99).map((item) => item.column)).toEqual([1, 4, 7, 10]);
  });

  it("LOD 阈值：2–7 热力、8–19 密度、≥20 精读", () => {
    expect(dsmLod(2)).toBe("heat");
    expect(dsmLod(7)).toBe("heat");
    expect(dsmLod(8)).toBe("dense");
    expect(dsmLod(19)).toBe("dense");
    expect(dsmLod(20)).toBe("detail");
    expect(dsmLod(36)).toBe("detail");
  });

  it("计数色阶与数字格式", () => {
    expect([0, 1, 3, 4, 15, 16, 99].map(cellBucket)).toEqual([0, 1, 1, 2, 2, 3, 3]);
    expect(formatCellCount(9)).toBe("9");
    expect(formatCellCount(100)).toBe("99+");
  });

  it("窗口大小只取决于视口，不随 2,000 项矩阵线性增长", () => {
    const geometry = dsmGeometry(28, 2_000);
    const window = dsmWindow({ top: 8_000, left: 8_000 }, { width: 1_500, height: 800 }, geometry);
    const rows = window.rows.end - window.rows.start;
    const columns = window.columns.end - window.columns.start;
    expect(rows).toBeLessThan(40);
    expect(columns).toBeLessThan(60);
    expect(window.rows.start).toBeGreaterThan(280);
    // 2px 热力档同理：视口只决定窗口大小，绘制成本与矩阵规模无关。
    const heat = dsmGeometry(2, 2_000);
    const heatWindow = dsmWindow({ top: 0, left: 0 }, { width: 1_500, height: 800 }, heat);
    expect(heatWindow.rows.end - heatWindow.rows.start).toBeLessThan(420);
    expect(heatWindow.columns.end - heatWindow.columns.start).toBeLessThan(660);
  });
});
describe("DSM canvas 窗口覆盖真实视口", () => {
  const geometry = dsmGeometry(28, 163);
  const extent = dsmExtent(geometry);

  it("滚动到任意位置都覆盖视口右边界与底边，不留下空白", () => {
    const size = { width: 2_293, height: 1_165 };
    const maxScroll = { left: extent.width - size.width, top: extent.height - size.height };
    const window = dsmWindow(maxScroll, size, geometry);
    expect(geometry.rowHeader + window.columns.end * geometry.cell)
      .toBeGreaterThanOrEqual(maxScroll.left + size.width);
    expect(geometry.colHeader + window.rows.end * geometry.cell)
      .toBeGreaterThanOrEqual(maxScroll.top + size.height);
  });

  it("矩阵变小而滚动状态滞后时仍给出最后一行/列", () => {
    const small = dsmGeometry(28, 10);
    const window = dsmWindow({ top: 999_999, left: 999_999 }, { width: 1_173, height: 801 }, small);
    expect(window.rows).toEqual({ start: 9, end: 10 });
    expect(window.columns).toEqual({ start: 9, end: 10 });
  });
});

describe("DSM 配色语义（uses_direction，不按行列猜方向）", () => {
  const palette: DsmPalette = {
    bg: "#fff", grid: "#eee", headerBg: "#f8f8f8", headerText: "#111", headerMuted: "#777",
    blue: "#2563EB", green: "#0F766E", mutual: "#181715", mfas: "#D97706",
    cycle: "#FEE4E2", cycleHi: "#FCA5A5", cycleText: "#C83226", diag: "#eee", upper: "#C83226",
    crosshair: "rgba(0,0,0,.05)", selection: "#2563eb", text: "#111", textOnCell: "#111",
    impact: ["#a", "#b", "#c", "#d"] as [string, string, string, string], audit: "#C83226",
  };

  it("蓝色 = 列依赖行，绿色 = 行依赖列（强度随引用条数）", () => {
    const colUsesRow = cellPaint(palette, cell(0, 1, 2, { uses_direction: "col_uses_row" }), "detail");
    expect(colUsesRow.fill).toBe(palette.blue);
    const strong = cellPaint(palette, cell(0, 1, 40, { uses_direction: "col_uses_row" }), "detail");
    expect(strong.fill).toBe(palette.blue);
    expect(strong.alpha).toBeGreaterThan(colUsesRow.alpha);

    const rowUsesCol = cellPaint(palette, cell(1, 0, 2, { uses_direction: "row_uses_col" }), "detail");
    expect(rowUsesCol.fill).toBe(palette.green);
  });

  it("黑色 = 互依；间接可达用同色低透明度区分（不是直接引用）", () => {
    const mutual = cellPaint(palette, cell(0, 0, 3, { uses_direction: "mutual" }), "detail");
    expect(mutual.fill).toBe(palette.mutual);
    expect(mutual.alpha).toBeGreaterThan(0.8);

    const indirect = cellPaint(palette, cell(0, 2, 0, { uses_direction: "indirect_reachable" }), "detail");
    expect(indirect.fill).toBe(palette.mutual);
    expect(indirect.alpha).toBeLessThan(0.4);
  });

  it("SCC 循环格用红色系填充，且在热力档更饱和", () => {
    const heat = cellPaint(palette, cell(0, 0, 2, { is_cycle: true }), "heat");
    expect(heat.fill).toBe(palette.cycleHi);
    const detail = cellPaint(palette, cell(0, 0, 2, { is_cycle: true }), "detail");
    expect(detail.fill).toBe(palette.cycle);
    const heavy = cellPaint(palette, cell(0, 0, 20, { is_cycle: true }), "detail");
    expect(heavy.fill).toBe(palette.cycleHi);
  });
});

describe("DSM 方向枚举与色阶口径", () => {
  it("四种 uses_direction 都能映射到一个确定的填充色", () => {
    const seen = new Map<DsmDirection, string>();
    for (const direction of ["col_uses_row", "row_uses_col", "mutual", "indirect_reachable"] as DsmDirection[]) {
      seen.set(direction, cellPaint({
        bg: "#fff", grid: "#eee", headerBg: "#fff", headerText: "#111", headerMuted: "#777",
        blue: "#blue", green: "#green", mutual: "#black", mfas: "#orange",
        cycle: "#red", cycleHi: "#red2", cycleText: "#red3", diag: "#eee", upper: "#red3",
        crosshair: "#000", selection: "#00f", text: "#111", textOnCell: "#111",
        impact: ["#a", "#b", "#c", "#d"], audit: "#red3",
      }, cell(0, 0, 1, { uses_direction: direction }), "detail").fill);
    }
    expect([...seen.values()]).toEqual(["#blue", "#green", "#black", "#black"]);
  });
});

describe("DSM 蓝格镜像投影（方案 A：核心只传单向直接格，前端补转置格）", () => {
  const palette: DsmPalette = {
    bg: "#fff", grid: "#eee", headerBg: "#f8f8f8", headerText: "#111", headerMuted: "#777",
    blue: "#2563EB", green: "#0F766E", mutual: "#181715", mfas: "#D97706",
    cycle: "#FEE4E2", cycleHi: "#FCA5A5", cycleText: "#C83226", diag: "#eee", upper: "#C83226",
    crosshair: "rgba(0,0,0,.05)", selection: "#2563eb", text: "#111", textOnCell: "#111",
    impact: ["#a", "#b", "#c", "#d"] as [string, string, string, string], audit: "#C83226",
  };

  it("单向直接格在转置位置补一个蓝格，count / evidence_ids / MFAS 原样保留", () => {
    const original = cell(2, 5, 7, {
      evidence_ids: [11, 12],
      mfas_recommended: true,
      unique_file_pairs: 3,
      max_provenance: "heuristic_ast",
    });
    const projected = mirrorDsmCells([original], 8);
    expect(projected).toHaveLength(2);
    const mirror = projected.find((item) => item.row === 5 && item.column === 2);
    expect(mirror).toBeDefined();
    expect(mirror!.uses_direction).toBe("col_uses_row");
    expect(mirror!.count).toBe(7);
    expect(mirror!.evidence_ids).toEqual([11, 12]);
    expect(mirror!.mfas_recommended).toBe(true);
    expect(mirror!.unique_file_pairs).toBe(3);
    expect(mirror!.max_provenance).toBe("heuristic_ast");
    // 违例红角属于真实格：镜像跟着转置会凭空造出一个上三角违例。
    expect(mirror!.in_upper_triangle).toBe(false);
    // 图例承诺的蓝色真的出现了；原始格保持绿色。
    expect(cellPaint(palette, mirror!, "detail").fill).toBe(palette.blue);
    const kept = projected.find((item) => item.row === 2 && item.column === 5)!;
    expect(kept.uses_direction).toBe("row_uses_col");
    expect(cellPaint(palette, kept, "detail").fill).toBe(palette.green);
  });

  it("SCC 循环格连镜像一起保持红色：块内配色按循环高亮，不因为转置退回蓝色", () => {
    const inCycle = cell(1, 3, 2, { is_cycle: true, mfas_recommended: true });
    const mirror = mirrorDsmCells([inCycle], 5).find((item) => item.row === 3 && item.column === 1)!;
    expect(mirror.is_cycle).toBe(true);
    expect(mirror.mfas_recommended).toBe(true);
    expect(cellPaint(palette, mirror, "detail").fill).toBe(palette.cycle);
  });

  it("镜像位置已有真实格（互依/往返）时不覆盖、不重复；mutual 自身也不补镜像", () => {
    // 往返依赖：核心两侧都标 mutual，投影只保留真实格，一个镜像都不加。
    const both = [
      cell(0, 1, 3, { uses_direction: "mutual", evidence_ids: [1] }),
      cell(1, 0, 3, { uses_direction: "mutual", evidence_ids: [2] }),
    ];
    const projected = mirrorDsmCells([...both].reverse(), 4);
    expect(projected).toHaveLength(2);
    expect(projected.map((item) => [item.row, item.column, item.uses_direction])).toEqual([
      [0, 1, "mutual"],
      [1, 0, "mutual"],
    ]);
    // 真实格的证据不被镜像覆盖。
    expect(projected.find((item) => item.row === 1 && item.column === 0)!.evidence_ids).toEqual([2]);
    // 只剩一侧是单向、转置位置已被真实格占用：真实格优先，不覆盖也不重复插一格。
    const halfMutual = [cell(0, 1, 5), cell(1, 0, 2, { uses_direction: "mutual" })];
    const kept = mirrorDsmCells(halfMutual, 4);
    expect(kept).toHaveLength(2);
    expect(kept.map((item) => [item.row, item.column, item.uses_direction])).toEqual([
      [0, 1, "row_uses_col"],
      [1, 0, "mutual"],
    ]);
    // 单侧 mutual 不产生任何镜像。
    expect(mirrorDsmCells([cell(0, 1, 3, { uses_direction: "mutual" })], 4)).toHaveLength(1);
  });

  it("indirect_reachable 不补镜像（反向补格等于编造一条反向证据）", () => {
    const indirect = cell(0, 3, 0, { uses_direction: "indirect_reachable" });
    const projected = mirrorDsmCells([indirect], 5);
    expect(projected).toHaveLength(1);
    expect(projected[0]).toBe(indirect);
    // 对角格没有反向位置，也不补。
    expect(mirrorDsmCells([cell(2, 2, 1)], 5)).toHaveLength(1);
  });

  it("不修改入参：原数组与原始格对象都保持原样，输出按 (row, column) 升序", () => {
    const input = [cell(3, 1), cell(0, 2), cell(2, 0, 4, { evidence_ids: [9] })];
    const snapshot = input.map((item) => ({ ...item }));
    const keys = (cells: readonly DsmCell[]) => cells.map((item) => [item.row, item.column] as const);

    const projected = mirrorDsmCells(input, 6);
    // 入参没被就地改写（顺序、字段、evidence_ids 都不动）。
    expect(input).toEqual(snapshot);
    expect(keys(input)).toEqual([[3, 1], [0, 2], [2, 0]]);
    // (2,0) 与 (0,2) 互为转置且都是真实格 → 两处都不补镜像；只剩 (3,1) 补出 (1,3)。
    expect(keys(projected)).toEqual([[0, 2], [1, 3], [2, 0], [3, 1]]);
    expect(projected.find((item) => item.row === 1 && item.column === 3)!.uses_direction).toBe("col_uses_row");
    // 输出顺序与输入顺序无关：倒着传得到同一个矩阵。
    expect(keys(mirrorDsmCells([...input].reverse(), 6))).toEqual(keys(projected));
  });

  it("行索引直接消费投影结果：镜像落在正确的行桶里、列升序，并画成蓝色", () => {
    const rows = indexDsmCells(mirrorDsmCells([cell(0, 2, 4), cell(2, 1, 2)], 4), 4);
    expect(rows[0]!.map((item) => [item.column, item.uses_direction])).toEqual([[2, "row_uses_col"]]);
    expect(rows[1]!.map((item) => [item.column, item.uses_direction])).toEqual([[2, "col_uses_row"]]);
    expect(rows[2]!.map((item) => [item.column, item.uses_direction])).toEqual([
      [0, "col_uses_row"],
      [1, "row_uses_col"],
    ]);
    expect(cellPaint(palette, rows[2]![0]!, "detail").fill).toBe(palette.blue);
  });
});

describe("DSM 证据方向：蓝色格按 A→B 读", () => {
  it("行依赖列 = row→column；列依赖行 = column→row；互依/间接/空白按行→列", () => {
    expect(dsmCellEndpoints({ row: 1, col: 4 }, cell(1, 4))).toEqual({ src: 1, dst: 4 });
    expect(dsmCellEndpoints({ row: 4, col: 1 }, cell(4, 1, 1, { uses_direction: "col_uses_row" })))
      .toEqual({ src: 1, dst: 4 });
    expect(dsmCellEndpoints({ row: 4, col: 1 }, cell(4, 1, 1, { uses_direction: "mutual" })))
      .toEqual({ src: 4, dst: 1 });
    expect(dsmCellEndpoints({ row: 4, col: 1 }, cell(4, 1, 0, { uses_direction: "indirect_reachable" })))
      .toEqual({ src: 4, dst: 1 });
    expect(dsmCellEndpoints({ row: 4, col: 1 }, undefined)).toEqual({ src: 4, dst: 1 });
  });

  it("镜像蓝格与原始绿格解析出同一对 evidence 端点（证据 IDs 因此可复用）", () => {
    const original = cell(1, 4, 6, { evidence_ids: [7, 8] });
    const mirror = mirrorDsmCells([original], 6).find((item) => item.row === 4 && item.column === 1)!;
    expect(dsmCellEndpoints({ row: 1, col: 4 }, original)).toEqual({ src: 1, dst: 4 });
    expect(dsmCellEndpoints({ row: 4, col: 1 }, mirror)).toEqual({ src: 1, dst: 4 });
    expect(mirror.evidence_ids).toEqual(original.evidence_ids);
  });
});

describe("行头命中与热力档最小格", () => {
  const scroll = { top: 0, left: 0 };
  const geometry = dsmGeometry(12, 40);

  it("行头内坐标返回行号，左上角交汇区与右侧矩阵区返回 null", () => {
    expect(dsmRowHeaderAt({ x: 10, y: geometry.colHeader + 3 }, scroll, geometry)).toBe(0);
    expect(dsmRowHeaderAt({ x: 10, y: geometry.colHeader + geometry.cell * 2 + 1 }, scroll, geometry)).toBe(2);
    // 左上角表头交汇区。
    expect(dsmRowHeaderAt({ x: 10, y: 4 }, scroll, geometry)).toBeNull();
    // 右侧矩阵网格区不属于行头。
    expect(dsmRowHeaderAt({ x: geometry.rowHeader + 5, y: geometry.colHeader + 5 }, scroll, geometry)).toBeNull();
    // 超出总行数。
    expect(dsmRowHeaderAt({ x: 10, y: geometry.colHeader + geometry.cell * geometry.count + 1 }, scroll, geometry)).toBeNull();
  });

  it("滚动后行头命中跟随滚动偏移", () => {
    const scrolled = { top: geometry.cell * 5, left: 0 };
    expect(dsmRowHeaderAt({ x: 10, y: geometry.colHeader + 1 }, scrolled, geometry)).toBe(5);
  });

  it("同名文件的行头标签退化到最短可区分路径，唯一名保持短名", () => {
    const labels = dsmItemLabels([
      { label: "App.tsx", path: "web/src/App.tsx" },
      { label: "lib.rs", path: "crates/karta-core/src/lib.rs" },
      { label: "lib.rs", path: "crates/karta-artifacts/src/lib.rs" },
      { label: "lib.rs", path: "crates/karta-langs/src/lib.rs" },
      { label: "tests.rs", path: "crates/karta-core/src/view/tests.rs" },
      { label: "tests.rs", path: "crates/karta-core/src/view/data_model/tests.rs" },
    ]);
    expect(labels[0]).toBe("App.tsx"); // 唯一名不动
    expect(labels[1]).toBe("karta-core/src/lib.rs");
    expect(labels[2]).toBe("karta-artifacts/src/lib.rs");
    expect(labels[3]).toBe("karta-langs/src/lib.rs");
    // 同一 crate 内重名：继续加段直到只剩最后一层目录还能区分
    expect(labels[4]).toBe("view/tests.rs");
    expect(labels[5]).toBe("data_model/tests.rs");
    // 标签唯一性:除唯一名外,两两不同
    expect(new Set(labels.slice(1)).size).toBe(5);
  });

  it("「下一循环」把整块居中，且绝不把块首藏进粘性表头", () => {
    // 实测参数：cell=28、219×219 矩阵、视口 1438×799、表头 220/38。
    const rowHeader = DSM_ROW_HEADER;
    const colHeader = DSM_COL_HEADER;
    const cell = 28;
    const max = { left: 4_914, top: 5_371 };
    const viewport = { width: 1_438, height: 799 };

    // 矩阵中段：块中心 ≈ 视口中心
    const midX = cycleScrollTarget(rowHeader + 70 * cell, 2 * cell, viewport.width, rowHeader, max.left);
    expect(midX).toBe(1_489);
    expect(rowHeader + 70 * cell - midX).toBe(691); // 块左缘落在视口 691px 处
    const midY = cycleScrollTarget(colHeader + 70 * cell, 2 * cell, viewport.height, colHeader, max.top);
    // 视口高 799 是奇数，竖直方向的居中量带 0.5px，属正常取整范围。
    expect(midY).toBe(1_626.5);
    expect(colHeader + 70 * cell - midY).toBe(371.5);

    // 靠开头的块：宁可贴表头，也不能滚进表头底下
    const nearStart = cycleScrollTarget(rowHeader + cell, 2 * cell, 400, rowHeader, 5_000);
    expect(rowHeader + cell - nearStart).toBeGreaterThanOrEqual(rowHeader);

    // 块比视口还大：左上角停在表头之后，而不是跑到负偏移
    const huge = cycleScrollTarget(1_000, 2_000, 800, rowHeader, 5_000);
    expect(1_000 - huge).toBe(rowHeader + 12);

    // 末尾与无滚动空间都被夹住
    expect(cycleScrollTarget(6_000, 56, viewport.width, rowHeader, max.left)).toBe(max.left);
    expect(cycleScrollTarget(0, 56, viewport.width, rowHeader, 0)).toBe(0);
  });

  it("1px 最小格下 5,000 行的虚拟窗口仍然有界", () => {
    expect(DSM_MIN_CELL).toBe(1);
    const tiny = dsmGeometry(DSM_MIN_CELL, 5_000);
    const window = dsmWindow({ top: 0, left: 0 }, { width: 1_200, height: 800 }, tiny);
    expect(window.rows.end - window.rows.start).toBeLessThan(900);
    expect(window.columns.end - window.columns.start).toBeLessThan(1_300);
    // 内容总尺寸仍是完整的 5,000 格：滚动条长度不被虚拟化偷掉。
    expect(dsmExtent(tiny).width).toBeGreaterThan(5_000);
  });
});
