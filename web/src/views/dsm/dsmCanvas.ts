/**
 * DSM 的 Canvas 2D 渲染层：几何、命中测试与一帧绘制。
 *
 * 为什么不是 DOM：165 个文件的矩阵视口里就有 1,000+ 个 `<button>`，每次滚动/悬停都要
 * 重跑 React 调和与上千个节点的样式重算（实测 25–28ms/帧）。这里把矩阵画进单张 canvas，
 * 滚动/悬停只改 ref 并请求一帧，React 完全不参与逐格更新。
 *
 * 本文件只做纯计算与绘制，不依赖 React：
 * - [`dsmGeometry`]/[`dsmExtent`] — 格子尺寸、表头宽度与内容总尺寸;
 * - [`dsmWindow`] — 复用 [`visibleRange`] 的可见行列区间;
 * - [`dsmCellAt`]/[`dsmCellRect`] — O(1) 坐标反算（悬停、点击、定位到循环块）;
 * - [`mirrorDsmCells`] — 为单向直接格补转置蓝色镜像格（NDepend 对称矩阵语义）;
 * - [`indexDsmCells`] — 按行建索引，绘制时只遍历非空单元格，跳过全部空白格;
 * - [`dsmCellEndpoints`] — 单元格 → 真实证据方向（蓝色格要反过来读）;
 * - [`drawDsm`] — 单帧绘制：LOD（热力/密度/精读）、SCC 块、十字准星、选中框与冻结表头。
 */

import type { DsmCell } from "../../api/types";
import { visibleRange, type VirtualRange } from "./dsmVirtual";

/** 默认格子尺寸（精读档）。 */
export const DSM_CELL = 28;
/** 行表头宽度（左侧冻结列）。 */
export const DSM_ROW_HEADER = 220;
/** 列表头高度（顶部冻结行）。 */
export const DSM_COL_HEADER = 38;
/** 缩放下限：1px 时 5,000+ 文件也能一屏概览热力结构与循环块。 */
export const DSM_MIN_CELL = 1;
/** 缩放上限。 */
export const DSM_MAX_CELL = 36;

export interface DsmScroll {
  top: number;
  left: number;
}

export interface DsmSize {
  width: number;
  height: number;
}

export interface DsmGeometry {
  /** 单元格边长（CSS px）。 */
  cell: number;
  rowHeader: number;
  colHeader: number;
  /** 行列数（方阵）。 */
  count: number;
}

/** 语义缩放档位：1–7px 只看热力点，8–19px 看色块与网格，≥20px 看数字与完整行名。 */
export type DsmLod = "heat" | "dense" | "detail";

export function dsmLod(cell: number): DsmLod {
  if (cell < 8) return "heat";
  if (cell < 20) return "dense";
  return "detail";
}

/**
 * 行头显示的标签。
 *
 * 文件级矩阵里 `lib.rs` / `tests.rs` 会各出现好几次，只写文件名等于让用户猜「哪个」。
 * 名字唯一时保持原样（`App.tsx` 比 `web/src/App.tsx` 好读），重名时退化成**最短可区分
 * 的路径尾巴**（`karta-core/src/lib.rs` vs `karta-artifacts/src/lib.rs`）。
 */
export function dsmItemLabels(
  items: ReadonlyArray<{ label: string; path: string }>,
): string[] {
  const groups = new Map<string, string[]>();
  for (const item of items) {
    const bucket = groups.get(item.label);
    if (bucket) bucket.push(item.path);
    else groups.set(item.label, [item.path]);
  }
  return items.map((item) => {
    const group = groups.get(item.label) ?? [];
    if (group.length <= 1) return item.label;
    return shortestDistinguishingTail(item.path, group);
  });
}

/** 从路径尾部往前加段，直到与同名的其它文件不再冲突。 */
function shortestDistinguishingTail(path: string, group: readonly string[]): string {
  const segments = path.split("/").filter(Boolean);
  for (let depth = 2; depth <= segments.length; depth += 1) {
    const tail = segments.slice(-depth).join("/");
    const clash = group.some((other) => other !== path && (other === tail || other.endsWith(`/${tail}`)));
    if (!clash) return tail;
  }
  return path;
}

/**
 * 「下一循环」的滚动目标（单个轴）。
 *
 * 两件事必须同时成立：
 * 1. 整块尽量落在可视区中央——只把左上角顶到边上是「定位不准」的典型症状；
 * 2. 块首绝不压在粘性表头底下（行列头分别是 220 / 38 px，压在下面等于没跳）。
 *
 * @param startContent 块首在画布内容坐标里的起点（已含表头厚度）
 * @param span 块边长（px）
 * @param viewport 可视区边长（clientWidth / clientHeight）
 * @param header 该轴向的粘性表头厚度
 * @param max 该轴向最大滚动量（scrollWidth - clientWidth）
 * @param margin 块首与表头之间预留的间隙
 */
export function cycleScrollTarget(
  startContent: number,
  span: number,
  viewport: number,
  header: number,
  max: number,
  margin = 12,
): number {
  const centered = startContent + span / 2 - viewport / 2;
  // 比「贴住表头」更靠左/上的滚动量会把块首藏到表头下面，取两者较小值。
  const upper = Math.max(0, Math.min(max, startContent - header - margin));
  return Math.max(0, Math.min(Math.min(centered, upper), max));
}

export function dsmGeometry(cell: number, count: number): DsmGeometry {
  const clamped = Math.max(DSM_MIN_CELL, Math.min(DSM_MAX_CELL, cell));
  return { cell: clamped, rowHeader: DSM_ROW_HEADER, colHeader: DSM_COL_HEADER, count };
}

/** 内容总尺寸（含冻结表头），由它撑出原生滚动条。 */
export function dsmExtent(geometry: DsmGeometry): DsmSize {
  return {
    width: geometry.rowHeader + geometry.count * geometry.cell,
    height: geometry.colHeader + geometry.count * geometry.cell,
  };
}

export function dsmWindow(
  scroll: DsmScroll,
  size: DsmSize,
  geometry: DsmGeometry,
  overscan = 2,
): { rows: VirtualRange; columns: VirtualRange } {
  return {
    rows: visibleRange(scroll.top, size.height, geometry.cell, geometry.count, geometry.colHeader, overscan),
    columns: visibleRange(scroll.left, size.width, geometry.cell, geometry.count, geometry.rowHeader, overscan),
  };
}

/**
 * 屏幕坐标 → 单元格。
 *
 * `point` 是相对滚动容器左上角的 CSS 像素；落在冻结表头上返回 null。
 * 用 round 而不是 floor：格子左边界落在整数像素上，边界处归属右侧/下侧那一格，
 * 与绘制时的 `x = rowHeader + col*cell - scroll` 完全互逆。
 */
export function dsmCellAt(
  point: { x: number; y: number },
  scroll: DsmScroll,
  geometry: DsmGeometry,
): { row: number; col: number } | null {
  const localX = point.x + scroll.left - geometry.rowHeader;
  const localY = point.y + scroll.top - geometry.colHeader;
  if (localX < 0 || localY < 0) return null;
  const col = Math.floor(localX / geometry.cell);
  const row = Math.floor(localY / geometry.cell);
  if (row < 0 || col < 0 || row >= geometry.count || col >= geometry.count) return null;
  return { row, col };
}

/**
 * 左侧冻结行头的命中判定：落在表头内返回行下标。
 *
 * 用于「双击行头下钻」与悬停提示；左上角交汇区与右侧矩阵格区域返回 null，
 * 这样它和 [`dsmCellAt`] 天然互斥，事件处理里不用再做优先级判断。
 */
export function dsmRowHeaderAt(
  point: { x: number; y: number },
  scroll: DsmScroll,
  geometry: DsmGeometry,
): number | null {
  if (point.x < 0 || point.x >= geometry.rowHeader) return null;
  const localY = point.y + scroll.top - geometry.colHeader;
  if (localY < 0) return null;
  const row = Math.floor(localY / geometry.cell);
  if (row < 0 || row >= geometry.count) return null;
  return row;
}

/** 单元格的屏幕矩形（不含滚动偏移的换算已内置）。 */
export function dsmCellRect(
  row: number,
  col: number,
  scroll: DsmScroll,
  geometry: DsmGeometry,
): { x: number; y: number; size: number } {
  return {
    x: geometry.rowHeader + col * geometry.cell - scroll.left,
    y: geometry.colHeader + row * geometry.cell - scroll.top,
    size: geometry.cell,
  };
}

/** 单元格 (row, column) 对应的**真实**依赖方向。 */
export interface DsmEdgeEndpoints {
  /** 使用方（依赖起点）的项下标。 */
  src: number;
  /** 被使用方（依赖终点）的项下标。 */
  dst: number;
}

/**
 * 单元格 → 真实证据方向（证据请求、标题、双击局部拓扑都按它读）。
 *
 * 蓝色格（`col_uses_row`）画在 `(row=B, column=A)` 上，写的是「列项 A 使用行项 B」，
 * 真实证据方向是 **A→B**：`contributing(A, B)`、标题 `A → B`。
 * 绿（`row_uses_col`）/黑（`mutual`）/间接格都按 `row → column` 读。
 *
 * 因此 [`mirrorDsmCells`] 补出的镜像蓝格与原始绿格解析出**同一对端点**，证据 IDs 天然复用。
 */
export function dsmCellEndpoints(
  position: { row: number; col: number },
  cell?: { uses_direction: DsmCell["uses_direction"] } | null,
): DsmEdgeEndpoints {
  if (cell?.uses_direction === "col_uses_row") {
    return { src: position.col, dst: position.row };
  }
  return { src: position.row, dst: position.col };
}

function compareDsmCells(left: DsmCell, right: DsmCell): number {
  return left.row - right.row || left.column - right.column;
}

/**
 * 为单向直接格补转置镜像格（NDepend 蓝/绿/黑对称矩阵语义）。
 *
 * 核心 `dsm.rs` 只按原始依赖方向产出 `row_uses_col` 格（`evidence_ids` 体积不翻倍），
 * 矩阵却按对称视角阅读：所以投影阶段要给每个**非对角、单向直接**的格在实际的转置位置
 * `(column, row)` 补一个 `col_uses_row` 蓝格——绿色写「行项 A 用列项 B」，蓝色写
 * 「列项 A 用行项 B」，两者是同一份证据的两个摆放位置，方向语义完全相同。
 *
 * - 互依（`mutual`）两侧本来就是真实格：镜像位置被占用时保持真实格，**不覆盖、不重复**；
 * - 传递闭包（`indirect_reachable`）不是直接引用，补反向格等于编造一条反向证据——一律不补；
 * - 对角格没有反向位置，不补；
 * - `in_upper_triangle` 归零：违例红角属于真实格，跟着转置会在上三角凭空造出违例；
 * - 不修改入参（镜像格是新对象，其余字段原样引用），输出按 `(row, column)` 升序，
 *   与核心输出口径一致，绘制/命中/二分查找都不用改。
 */
export function mirrorDsmCells(cells: readonly DsmCell[], count: number): DsmCell[] {
  const inRange = (cell: DsmCell): boolean =>
    cell.row >= 0 && cell.row < count && cell.column >= 0 && cell.column < count;
  /** 已占用的位置（`row * count + column`），含真实格与本次新补的镜像格。 */
  const taken = new Set<number>();
  for (const cell of cells) {
    if (inRange(cell)) taken.add(cell.row * count + cell.column);
  }
  const mirrors: DsmCell[] = [];
  for (const cell of cells) {
    if (cell.uses_direction !== "row_uses_col") continue;
    if (cell.row === cell.column) continue;
    if (!inRange(cell)) continue;
    const mirrorKey = cell.column * count + cell.row;
    if (taken.has(mirrorKey)) continue;
    taken.add(mirrorKey);
    mirrors.push({
      ...cell,
      row: cell.column,
      column: cell.row,
      uses_direction: "col_uses_row",
      in_upper_triangle: false,
    });
  }
  return cells.slice().concat(mirrors).sort(compareDsmCells);
}

/** 按行索引非空单元格；每行保持 column 升序（核心输出本来就按 row,column 排序）。 */
export function indexDsmCells(cells: readonly DsmCell[], count: number): DsmCell[][] {
  const rows: DsmCell[][] = Array.from({ length: count }, () => []);
  for (const cell of cells) {
    const bucket = rows[cell.row];
    if (bucket) bucket.push(cell);
  }
  for (const bucket of rows) bucket.sort((left, right) => left.column - right.column);
  return rows;
}

/** 取一行里落在 [start,end) 列区间的非空单元格；行内已排序，直接截取。 */
export function rowCellsInRange(rowCells: DsmCell[], start: number, end: number): DsmCell[] {
  if (rowCells.length === 0) return [];
  let low = 0;
  let high = rowCells.length;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (rowCells[mid]!.column < start) low = mid + 1;
    else high = mid;
  }
  const result: DsmCell[] = [];
  for (let index = low; index < rowCells.length; index += 1) {
    const cell = rowCells[index]!;
    if (cell.column >= end) break;
    result.push(cell);
  }
  return result;
}

/** 计数色阶：1–3 条、4–15 条、≥16 条。 */
export function cellBucket(count: number): 0 | 1 | 2 | 3 {
  if (count <= 0) return 0;
  if (count >= 16) return 3;
  if (count >= 4) return 2;
  return 1;
}

/** 单元格填充：方向语义 + 强度（alpha）分开返回，Canvas 侧用 globalAlpha 统一施加。 */
export interface DsmCellPaint {
  fill: string;
  alpha: number;
}

/**
 * 单元格配色（v1 `uses_direction`，不按行列猜方向）。
 *
 * - 蓝色：列项使用行项（`col_uses_row`）；
 * - 绿色：行项使用列项（`row_uses_col`）；
 * - 黑色：互依（`mutual`）或仅经传递闭包可达（`indirect_reachable`，用低透明度区分）；
 * - 红色系：SCC 内单元格（`is_cycle`）由外层红色 SCC 框强化。
 *
 * 强度来自引用条数；热力档（<8px）统一用不透明填充，2px 点才能看清。
 */
export function cellPaint(palette: DsmPalette, cell: DsmCell, lod: DsmLod): DsmCellPaint {
  const bucket = cellBucket(cell.count);
  if (cell.is_cycle) {
    return { fill: lod === "heat" || cell.count >= 10 ? palette.cycleHi : palette.cycle, alpha: 1 };
  }
  if (cell.uses_direction === "mutual") return { fill: palette.mutual, alpha: 0.92 };
  // 间接可达不是直接引用：用低透明度 + 细边框，避免和真实耦合混同。
  if (cell.uses_direction === "indirect_reachable") return { fill: palette.mutual, alpha: 0.28 };
  const line = cell.uses_direction === "col_uses_row" ? palette.blue : palette.green;
  const alpha = lod === "heat" ? (bucket >= 2 ? 1 : 0.85) : 0.34 + bucket * 0.2;
  return { fill: line, alpha };
}

export function formatCellCount(count: number): string {
  return count > 99 ? "99+" : String(count);
}

/** 当前主题下绘制要用的颜色，全部取自 CSS 变量，亮/暗主题自动一致。 */
export interface DsmPalette {
  bg: string;
  grid: string;
  headerBg: string;
  headerText: string;
  headerMuted: string;
  /** 列依赖行（`col_uses_row`）的蓝色。 */
  blue: string;
  /** 行依赖列（`row_uses_col`）的绿色。 */
  green: string;
  /** 互依 / 传递闭环的黑色。 */
  mutual: string;
  cycle: string;
  cycleHi: string;
  /** 循环块边框与循环行名的文字色：必须用高对比语义色，不能拿浅色填充当文字。 */
  cycleText: string;
  /** MFAS 推荐拆环格的橙色角标。 */
  mfas: string;
  diag: string;
  upper: string;
  crosshair: string;
  selection: string;
  text: string;
  textOnCell: string;
  impact: [string, string, string, string];
  audit: string;
}

export interface DsmDrawInput {
  ctx: CanvasRenderingContext2D;
  /** CSS 像素尺寸。 */
  size: DsmSize;
  dpr: number;
  scroll: DsmScroll;
  geometry: DsmGeometry;
  items: ReadonlyArray<{ id: string; label: string; path: string; is_cycle: boolean }>;
  rows: ReadonlyArray<DsmCell[]>;
  cycleBlocks: ReadonlyArray<{ scc_id: number; start: number; end: number; items: string[] }>;
  /** 「下一循环」刚跳到的那个块：加粗高亮，否则 5 个红框长得一模一样，看不出"当前是哪个"。 */
  focusBlock?: { start: number; end: number } | null;
  palette: DsmPalette;
  hover: { row: number; col: number } | null;
  selected: { row: number; col: number } | null;
  /** 每项的最小影响面深度（null = 未命中），绘制时取两端较小值做底色。 */
  impactDepth: ReadonlyArray<number | null>;
  /** 每项是否命中审计标记。 */
  auditFlags: ReadonlyArray<boolean>;
}

export interface DsmDrawStats {
  lod: DsmLod;
  /** 本帧真正绘制的非空单元格数。 */
  cells: number;
  /** 本帧的可见行列数（供工具栏显示"渲染 N 格"）。 */
  visibleRows: number;
  visibleColumns: number;
}

/**
 * 省略号缓存。跨帧复用（每帧新建等于 0 命中），key 里带字体，
 * 因为同一段文字在不同格子尺寸/主题下的最大宽度与字号都不同。
 */
const labelCache = new Map<string, string>();
const LABEL_CACHE_LIMIT = 4_000;

function ellipsize(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (maxWidth <= 6) return "";
  const key = `${ctx.font}|${maxWidth}|${text}`;
  const cached = labelCache.get(key);
  if (cached !== undefined) return cached;
  let result = text;
  if (ctx.measureText(text).width > maxWidth) {
    let value = text;
    while (value.length > 1 && ctx.measureText(`${value}…`).width > maxWidth) {
      value = value.slice(0, -1);
    }
    result = `${value}…`;
  }
  if (labelCache.size >= LABEL_CACHE_LIMIT) labelCache.clear();
  labelCache.set(key, result);
  return result;
}

/**
 * 画一帧。
 *
 * 顺序：背景 → 非空单元格 → 对角线/循环块 → 网格 → 十字准星/选中 → 冻结表头（最后画，
 * 把滚到表头下面的内容盖住，等价于 sticky）。
 */
export function drawDsm(input: DsmDrawInput): DsmDrawStats {
  const { ctx, size, dpr, scroll, geometry, rows, palette, hover, selected } = input;
  const lod = dsmLod(geometry.cell);
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = palette.bg;
  ctx.fillRect(0, 0, size.width, size.height);

  const window = dsmWindow(scroll, size, geometry);
  let drawn = 0;

  // 单元格层（裁剪到表头外的可视区，避免把滚出去的行画到表头下面浪费像素）。
  const cellArea = {
    x: geometry.rowHeader,
    y: geometry.colHeader,
    width: Math.max(0, size.width - geometry.rowHeader),
    height: Math.max(0, size.height - geometry.colHeader),
  };
  ctx.save();
  ctx.beginPath();
  ctx.rect(cellArea.x, cellArea.y, cellArea.width, cellArea.height);
  ctx.clip();

  for (let row = window.rows.start; row < window.rows.end; row += 1) {
    const rowCells = rowCellsInRange(rows[row] ?? [], window.columns.start, window.columns.end);
    for (const cell of rowCells) {
      const rect = dsmCellRect(row, cell.column, scroll, geometry);
      const x = Math.round(rect.x);
      const y = Math.round(rect.y);
      const size2 = Math.max(1, Math.round(geometry.cell) - (lod === "heat" ? 0 : 1));
      const paint = cellPaint(palette, cell, lod);
      const previousAlpha = ctx.globalAlpha;
      ctx.globalAlpha = paint.alpha;
      ctx.fillStyle = paint.fill;
      ctx.fillRect(x, y, size2, size2);
      ctx.globalAlpha = previousAlpha;
      drawn += 1;
      // 间接可达格：只画 1px 内框，提示「不是直接引用」。
      if (cell.uses_direction === "indirect_reachable" && geometry.cell >= 8) {
        ctx.strokeStyle = palette.mutual;
        ctx.lineWidth = 1;
        ctx.strokeRect(x + 0.5, y + 0.5, size2 - 1, size2 - 1);
      }
      // MFAS 推荐拆环格：右上角橙色角标（缩到 8px 以下只留色块，不画角标）。
      if (cell.mfas_recommended && geometry.cell >= 8) {
        ctx.fillStyle = palette.mfas;
        ctx.beginPath();
        ctx.moveTo(x + size2, y);
        ctx.lineTo(x + size2 - 6, y);
        ctx.lineTo(x + size2, y + 6);
        ctx.closePath();
        ctx.fill();
      }
      // 上三角违例：右下角一个小三角，缩到热力档也能看见方向错乱。
      if (cell.in_upper_triangle && geometry.cell >= 6) {
        ctx.fillStyle = palette.upper;
        ctx.beginPath();
        ctx.moveTo(x + size2, y + size2);
        ctx.lineTo(x + size2 - 4, y + size2);
        ctx.lineTo(x + size2, y + size2 - 4);
        ctx.closePath();
        ctx.fill();
      }
      const depth = Math.min(
        input.impactDepth[row] ?? Number.POSITIVE_INFINITY,
        input.impactDepth[cell.column] ?? Number.POSITIVE_INFINITY,
      );
      if (Number.isFinite(depth)) {
        ctx.fillStyle = palette.impact[Math.min(3, Math.max(0, depth))]!;
        ctx.fillRect(x, y, size2, size2);
      }
      if (input.auditFlags[row] || input.auditFlags[cell.column]) {
        ctx.fillStyle = palette.audit;
        ctx.fillRect(x + size2 - 2, y, 2, 2);
      }
      if (lod === "detail") {
        ctx.fillStyle = palette.textOnCell;
        ctx.font = `${Math.max(9, Math.round(geometry.cell * 0.4))}px ui-monospace, SFMono-Regular, Menlo, monospace`;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(formatCellCount(cell.count), x + size2 / 2, y + size2 / 2);
      }
    }
  }

  // 主对角线：始终画，缩放再小也能看出矩阵方向。
  ctx.fillStyle = palette.diag;
  for (let row = window.rows.start; row < window.rows.end; row += 1) {
    if (row < window.columns.start || row >= window.columns.end) continue;
    const rect = dsmCellRect(row, row, scroll, geometry);
    ctx.fillRect(Math.round(rect.x), Math.round(rect.y), Math.max(1, geometry.cell - 1), Math.max(1, geometry.cell - 1));
  }

  // SCC 循环块：按块的**真实**起止画框（外层已 clip 到单元格区）。
  // 不能先把起止夹到窗口内——那样块只露出一角时会画出多余的闭合边，看着像多了一个环。
  for (const block of input.cycleBlocks) {
    if (block.end <= window.rows.start || block.start >= window.rows.end) continue;
    if (block.end <= window.columns.start || block.start >= window.columns.end) continue;
    const rect = dsmCellRect(block.start, block.start, scroll, geometry);
    const span = (block.end - block.start) * geometry.cell;
    ctx.strokeStyle = palette.cycleText;
    ctx.lineWidth = geometry.cell < 8 ? 1 : 1.5;
    ctx.strokeRect(
      Math.round(rect.x) + 0.5,
      Math.round(rect.y) + 0.5,
      Math.max(2, span - 1),
      Math.max(2, span - 1),
    );
  }

  // 当前聚焦的环：先在块范围铺一层极淡的底色，再画粗一档的强调边框。
  if (input.focusBlock) {
    const focus = input.focusBlock;
    const rect = dsmCellRect(focus.start, focus.start, scroll, geometry);
    const span = (focus.end - focus.start) * geometry.cell;
    const previousAlpha = ctx.globalAlpha;
    ctx.globalAlpha = 0.08;
    ctx.fillStyle = palette.selection;
    ctx.fillRect(rect.x, rect.y, span, span);
    ctx.globalAlpha = previousAlpha;
    ctx.strokeStyle = palette.selection;
    ctx.lineWidth = 2.5;
    ctx.strokeRect(
      Math.round(rect.x) + 1,
      Math.round(rect.y) + 1,
      Math.max(3, span - 2),
      Math.max(3, span - 2),
    );
  }

  // 网格：heat 档不画（2px 格子画网格只会糊成一片）。
  if (lod !== "heat") {
    ctx.strokeStyle = palette.grid;
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let col = window.columns.start; col <= window.columns.end; col += 1) {
      const x = Math.round(geometry.rowHeader + col * geometry.cell - scroll.left) + 0.5;
      if (x < geometry.rowHeader) continue;
      ctx.moveTo(x, geometry.colHeader);
      ctx.lineTo(x, size.height);
    }
    for (let row = window.rows.start; row <= window.rows.end; row += 1) {
      const y = Math.round(geometry.colHeader + row * geometry.cell - scroll.top) + 0.5;
      if (y < geometry.colHeader) continue;
      ctx.moveTo(geometry.rowHeader, y);
      ctx.lineTo(size.width, y);
    }
    ctx.stroke();
  }

  // 十字准星：整行整列淡色带 + 悬停格描边。
  if (hover) {
    ctx.fillStyle = palette.crosshair;
    if (hover.row >= window.rows.start && hover.row < window.rows.end) {
      const rect = dsmCellRect(hover.row, 0, scroll, geometry);
      ctx.fillRect(geometry.rowHeader, Math.round(rect.y), size.width - geometry.rowHeader, geometry.cell);
    }
    if (hover.col >= window.columns.start && hover.col < window.columns.end) {
      const rect = dsmCellRect(0, hover.col, scroll, geometry);
      ctx.fillRect(Math.round(rect.x), geometry.colHeader, geometry.cell, size.height - geometry.colHeader);
    }
    const rect = dsmCellRect(hover.row, hover.col, scroll, geometry);
    ctx.strokeStyle = palette.selection;
    ctx.lineWidth = 1.5;
    ctx.strokeRect(
      rect.x + 0.5,
      rect.y + 0.5,
      Math.max(1, geometry.cell - 1),
      Math.max(1, geometry.cell - 1),
    );
  }

  if (selected) {
    const rect = dsmCellRect(selected.row, selected.col, scroll, geometry);
    ctx.strokeStyle = palette.selection;
    ctx.lineWidth = 2;
    ctx.strokeRect(rect.x - 1, rect.y - 1, geometry.cell + 2, geometry.cell + 2);
  }
  ctx.restore();

  // 冻结表头（不透明，最后画）。
  ctx.fillStyle = palette.headerBg;
  ctx.fillRect(0, 0, size.width, geometry.colHeader);
  ctx.fillRect(0, 0, geometry.rowHeader, size.height);
  ctx.strokeStyle = palette.grid;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, geometry.colHeader + 0.5);
  ctx.lineTo(size.width, geometry.colHeader + 0.5);
  ctx.moveTo(geometry.rowHeader + 0.5, 0);
  ctx.lineTo(geometry.rowHeader + 0.5, size.height);
  ctx.stroke();

  ctx.textBaseline = "middle";

  // 三个表头区各自裁剪：滚到表头下面的列号/行名不能画进角落或另一条表头带。
  ctx.save();
  ctx.beginPath();
  ctx.rect(0, 0, geometry.rowHeader, geometry.colHeader);
  ctx.clip();
  ctx.fillStyle = palette.headerMuted;
  ctx.font = "10px ui-monospace, SFMono-Regular, Menlo, monospace";
  ctx.textAlign = "left";
  ctx.fillText("行(依赖方) ↓ / 列 →", 8, geometry.colHeader / 2 + 2);
  ctx.restore();

  const labelStep = geometry.cell >= 16 ? 1 : Math.max(1, Math.ceil(14 / geometry.cell));

  ctx.save();
  ctx.beginPath();
  ctx.rect(0, geometry.colHeader, geometry.rowHeader, Math.max(0, size.height - geometry.colHeader));
  ctx.clip();
  for (let row = window.rows.start; row < window.rows.end; row += 1) {
    const item = input.items[row];
    if (!item) continue;
    const y = Math.round(geometry.colHeader + row * geometry.cell - scroll.top);
    if (y + geometry.cell < geometry.colHeader || y > size.height) continue;
    if (lod === "heat" && row % Math.max(1, labelStep) !== 0) continue;
    ctx.fillStyle = item.is_cycle ? palette.cycleText : palette.headerMuted;
    ctx.font = "9.5px ui-monospace, SFMono-Regular, Menlo, monospace";
    ctx.textAlign = "right";
    ctx.fillText(String(row + 1), 24, y + geometry.cell / 2);
    if (lod !== "heat") {
      ctx.fillStyle = item.is_cycle ? palette.cycleText : palette.headerText;
      ctx.font = `${Math.max(10, Math.min(12, Math.round(geometry.cell * 0.5)))}px ui-sans-serif, system-ui, sans-serif`;
      ctx.textAlign = "left";
      const label = ellipsize(ctx, item.label, geometry.rowHeader - 34);
      ctx.fillText(label, 30, y + geometry.cell / 2);
    }
  }
  ctx.restore();

  ctx.save();
  ctx.beginPath();
  ctx.rect(geometry.rowHeader, 0, Math.max(0, size.width - geometry.rowHeader), geometry.colHeader);
  ctx.clip();
  for (let col = window.columns.start; col < window.columns.end; col += 1) {
    const x = Math.round(geometry.rowHeader + col * geometry.cell - scroll.left);
    if (x + geometry.cell < geometry.rowHeader) continue;
    if (lod === "heat" && col % Math.max(1, labelStep) !== 0) continue;
    if (lod === "detail") {
      ctx.fillStyle = palette.headerMuted;
      ctx.font = "9.5px ui-monospace, SFMono-Regular, Menlo, monospace";
      ctx.textAlign = "center";
      ctx.fillText(String(col + 1), x + geometry.cell / 2, geometry.colHeader / 2 + 2);
    } else if (col % 10 === 0) {
      ctx.fillStyle = palette.headerMuted;
      ctx.font = "9px ui-monospace, SFMono-Regular, Menlo, monospace";
      ctx.textAlign = "center";
      ctx.fillText(String(col + 1), x + geometry.cell / 2, geometry.colHeader / 2 + 2);
    }
  }
  ctx.restore();

  return {
    lod,
    cells: drawn,
    visibleRows: window.rows.end - window.rows.start,
    visibleColumns: window.columns.end - window.columns.start,
  };
}