/**
 * 依赖结构矩阵（DSM）视图：单张 Canvas 2D + 原生滚动条。
 *
 * 设计要点:
 * - **逐格绘制交给 canvas**：矩阵里没有 DOM 单元格。滚动/悬停/缩放只改 ref 并请求一帧，
 *   React 不参与逐格更新（旧实现 165×165 就有 1,000+ 个 `<button>`，滚动约 25ms/帧）；
 * - **与其他图视图同一画布交互**：滚轮始终以指针为锚点缩放；鼠标中键拖动平移，
 *   空格 + 左键同样可平移；`.dsm-space` 仍用内容总尺寸托住原生滚动条，供触控板、
 *   键盘方向键与无障碍滚动使用。策略来自共享 `canvasViewport`，不在矩阵里单造一套；
 * - **语义缩放（LOD）**：2–7px 只画非空热力点与循环块，8–19px 加网格与行名，
 *   ≥20px 才画数字；工具栏也有 −/+/适应；
 * - **O(1) 命中**：悬停与点击用 `dsmCellAt` 反算，只遍历行索引里的非空单元格；
 * - **证据按需取**：单击非空格用该格的 `evidence_ids` + scope + tree_mode 调
 *   `contributing`，右栏渲染 Package → FilePair → file:line；双击同一格在该格文件对的
 *   局部 ELK 子图上展开（矩阵 ↔ 局部拓扑 ↔ 源码行三视图闭环）。
 */

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type {
  AuditOverlay,
  ContributingOptions,
  ContributingView,
  DataClient,
  DsmCell,
  DsmItem,
  ImpactOverlay,
} from "../../api/types";
import { dsmParams } from "../../state/params";
import { useData } from "../../hooks/useData";
import type { ViewRecipe } from "../../state/recipe";
import { auditFlag, impactDepth } from "../../shared/overlayStyle";
import {
  MIDDLE_MOUSE_BUTTON,
  SPACE_PAN_CLASS,
  isCanvasPanGesture,
  scaledCanvasZoom,
  useSpacePan,
  wheelZoomFactor,
} from "../../hooks/canvasViewport";
import {
  DSM_CELL,
  DSM_MAX_CELL,
  DSM_MIN_CELL,
  cycleScrollTarget,
  dsmCellAt,
  dsmCellEndpoints,
  dsmItemLabels,
  dsmExtent,
  dsmGeometry,
  dsmRowHeaderAt,
  drawDsm,
  indexDsmCells,
  mirrorDsmCells,
  type DsmEdgeEndpoints,
  type DsmPalette,
  type DsmScroll,
} from "./dsmCanvas";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { DSM_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  cycleLabel,
  autoCellForCount,
  canDrillItem,
  drillRecipe,
  scopeTrail,
  withDsmScope,
} from "../../shared/dsmDrill";
import { DsmLocalGraph } from "./DsmLocalGraph";
import {
  CanvasControlIsland,
  MetricsPopover,
  ViewContextPath,
  ViewShell,
  type ContextPathItem,
} from "../../components/shell/ViewShell";

interface Props {
  client: DataClient;
  /** 主题由 App 传入：canvas 是位图，切主题必须主动重画一帧，不能等下一次鼠标事件。 */
  theme: "dark" | "light";
  /** DSM 的粒度/作用域/上限/排序全部收编进配方，URL 可分享、可回退。 */
  recipe: ViewRecipe;
  onRecipe(next: ViewRecipe): void;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  /** 单元格证据树（Package → FilePair → file:line）送到右栏。 */
  onEvidence(title: string, view: ContributingView): void;
  /** 局部拓扑节点点击 → 直接打开源码行。 */
  onSource(file: string, line: number): void;
  onOpenInArch(paths: string[]): void;
}

interface ViewState {
  scroll: DsmScroll;
  size: { width: number; height: number };
  hover: { row: number; col: number } | null;
}

/** 从 CSS 变量读一帧的绘制调色板；主题切换时重新读一次即可。 */
function readPalette(): DsmPalette {
  const style = getComputedStyle(document.documentElement);
  const token = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback;
  return {
    bg: token("--bg-canvas", "#ffffff"),
    grid: token("--border-subtle", "#e2e8f0"),
    headerBg: token("--bg-shell", "#f8fafc"),
    headerText: token("--text-primary", "#0f172a"),
    headerMuted: token("--text-muted", "#64748b"),
    blue: token("--dsm-blue", "#2563eb"),
    green: token("--dsm-green", "#0f766e"),
    mutual: token("--dsm-mutual", "#181715"),
    cycle: token("--dsm-cycle", "#fee2e2"),
    cycleHi: token("--dsm-cycle-hi", "#fca5a5"),
    cycleText: token("--sem-risk", "#c83226"),
    mfas: token("--mfas-break", "#d97706"),
    diag: token("--bg-card", "#e2e8f0"),
    upper: token("--sem-risk", "#dc2626"),
    crosshair: token("--dsm-crosshair", "rgba(15, 23, 42, 0.08)"),
    selection: token("--accent", "#2563eb"),
    text: token("--text-primary", "#0f172a"),
    textOnCell: token("--text-primary", "#0f172a"),
    impact: [
      token("--impact-0", "#dc2626"),
      token("--impact-1", "#ea580c"),
      token("--impact-2", "#d97706"),
      token("--impact-3", "#2563eb"),
    ],
    audit: token("--sem-risk", "#dc2626"),
  };
}

/** 贴边夹紧：position: fixed 以 0,0 为基准，靠右/靠下时不夹紧会把提示框推出视口。 */
function placeTooltip(tooltip: HTMLDivElement, clientX: number, clientY: number): void {
  const width = tooltip.offsetWidth;
  const height = tooltip.offsetHeight;
  const x = Math.max(8, Math.min(clientX + 14, window.innerWidth - width - 8));
  const y = Math.max(8, Math.min(clientY + 16, window.innerHeight - height - 8));
  tooltip.style.transform = `translate(${x}px, ${y}px)`;
}

export function DsmView({
  client,
  theme,
  recipe,
  onRecipe,
  audit,
  impact,
  onEvidence,
  onSource,
  onOpenInArch,
}: Props) {
  const [cell, setCell] = useState<number>(DSM_CELL);
  const spacePan = useSpacePan();
  /** 中键或「空格 + 左键」拖动中；只用于抓取光标类名，不参与逐帧绘制。 */
  const [panning, setPanning] = useState(false);
  const [selected, setSelected] = useState<{ row: number; col: number } | null>(null);
  /** 当前聚焦的环（null = 还没跳过）：计数与画布高亮都以它为准。 */
  const [focusCycle, setFocusCycle] = useState<number | null>(null);
  /** 单击可下钻行头后，工具栏给出的快捷下钻入口（照顾触屏与不习惯双击的场景）。 */
  const [drillRow, setDrillRow] = useState<number | null>(null);
  /** 证据树：同一格重复点击复用，换格才重新请求。 */
  const [evidence, setEvidence] = useState<{
    key: string;
    title: string;
    view: ContributingView;
  } | null>(null);
  const [localTopology, setLocalTopology] = useState<{ title: string; view: ContributingView } | null>(null);
  const [evidenceLoading, setEvidenceLoading] = useState(false);
  const [evidenceError, setEvidenceError] = useState<string | null>(null);
  const evidenceRequestRef = useRef(0);
  const params = useMemo(() => dsmParams(recipe), [recipe]);
  const query = useData(() => client.dsm(params), [client, params]);
  const data = query.data;
  const count = data?.items.length ?? 0;
  const granularity = recipe.dsmGranularity;
  const limit = recipe.dsmLimit;
  const drillItem = drillRow === null ? undefined : data?.items[drillRow];
  /** 轴口径签名：粒度/作用域/上限任一变化都等于换了一套行列。 */
  const axisSignature = `${granularity}|${recipe.dsmScope ?? ""}|${limit}`;

  const geometry = useMemo(() => dsmGeometry(cell, count), [cell, count]);
  const extent = useMemo(() => dsmExtent(geometry), [geometry]);
  /**
   * 行索引 = 绘制与交互的**唯一投影入口**：核心只传单向直接格（不膨胀证据体积），
   * 这里补上转置位置的蓝色镜像格，图例承诺的「蓝色 = 列依赖行」才真的会出现。
   * 互依与传递闭包不补镜像（见 `mirrorDsmCells`）。
   */
  const rowIndex = useMemo(
    () => indexDsmCells(mirrorDsmCells(data?.cells ?? [], count), count),
    [data, count],
  );
  const impactDepths = useMemo(
    () => (data?.items ?? []).map((item) => impactDepth(impact, item.id, item.kind === "file" ? item.path : null, item.path)),
    [data, impact],
  );
  const auditFlags = useMemo(
    () => (data?.items ?? []).map((item) => auditFlag(audit, item.id, item.kind === "file" ? item.path : null, item.path)),
    [data, audit],
  );

  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const tooltipRef = useRef<HTMLDivElement | null>(null);
  const renderLabelRef = useRef<HTMLSpanElement | null>(null);
  const paletteRef = useRef<DsmPalette | null>(null);
  const paletteThemeRef = useRef<string>("");
  const frameRef = useRef(0);
  const viewRef = useRef<ViewState>({ scroll: { top: 0, left: 0 }, size: { width: 0, height: 0 }, hover: null });
  const zoomAnchorRef = useRef<{ x: number; y: number; col: number; row: number } | null>(null);
  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  const panRef = useRef<{ pointerId: number; x: number; y: number; moved: boolean } | null>(null);

  // 行头标签：重名文件（lib.rs × N）退化成最短可区分路径尾巴，唯一时保持短名。
  const matrixItems = useMemo(() => {
    const items = data?.items ?? [];
    const labels = dsmItemLabels(items);
    return items.map((item, index) => ({ ...item, label: labels[index] ?? item.label }));
  }, [data]);

  const paint = useCallback(() => {
    frameRef.current = 0;
    const canvas = canvasRef.current;
    const view = viewRef.current;
    if (!canvas || !data || count === 0) return;
    const width = Math.round(view.size.width);
    const height = Math.round(view.size.height);
    if (width <= 0 || height <= 0) return;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const pixelWidth = Math.max(1, Math.round(Math.min(width, extent.width) * dpr));
    const pixelHeight = Math.max(1, Math.round(Math.min(height, extent.height) * dpr));
    if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
      canvas.width = pixelWidth;
      canvas.height = pixelHeight;
      canvas.style.width = `${pixelWidth / dpr}px`;
      canvas.style.height = `${pixelHeight / dpr}px`;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    if (!paletteRef.current || paletteThemeRef.current !== theme) {
      paletteRef.current = readPalette();
      paletteThemeRef.current = theme;
    }
    const startedAt = performance.now();
    const stats = drawDsm({
      ctx,
      size: { width: pixelWidth / dpr, height: pixelHeight / dpr },
      dpr,
      scroll: view.scroll,
      geometry,
      items: matrixItems,
      rows: rowIndex,
      cycleBlocks: data.cycle_blocks,
      focusBlock: focusCycle === null ? null : (data.cycle_blocks[focusCycle] ?? null),
      palette: paletteRef.current,
      hover: view.hover,
      selected,
      impactDepth: impactDepths,
      auditFlags,
    });
    if (renderLabelRef.current) {
      renderLabelRef.current.textContent = `${stats.visibleRows}×${stats.visibleColumns} 窗口 · 绘制 ${stats.cells} 格`;
    }
    // 把本帧绘制耗时写到 canvas.dataset：后台标签页会把 rAF 节流到 ~1fps，
    // 但 drawDsm 本身的耗时不受影响，测性能只能信这个数（也是 e2e 的稳定探针）。
    canvas.dataset.drawMs = (performance.now() - startedAt).toFixed(3);
    canvas.dataset.drawCells = String(stats.cells);
    canvas.dataset.drawLod = stats.lod;
    canvas.dataset.drawDims = `${stats.visibleRows}x${stats.visibleColumns}`;
  }, [auditFlags, count, data, extent.height, extent.width, focusCycle, geometry, impactDepths, matrixItems, rowIndex, selected, theme]);

  const schedule = useCallback(() => {
    if (frameRef.current !== 0) return;
    frameRef.current = requestAnimationFrame(paint);
  }, [paint]);
  // schedule 的身份会随着 paint 依赖（data/选中/缩放）变化；非绘制类副作用必须走 ref，
  // 否则「粒度变化才重置滚动」这类 effect 会在每次选中时重跑，把刚点中的格子清掉。
  const scheduleRef = useRef(schedule);
  useEffect(() => {
    scheduleRef.current = schedule;
  }, [schedule]);

  // 数据/缩放/选中变化都要重画；hover 与 scroll 走 ref，不在此列。
  useEffect(() => {
    schedule();
  }, [schedule]);

  useEffect(() => () => {
    if (frameRef.current !== 0) cancelAnimationFrame(frameRef.current);
    frameRef.current = 0;
  }, []);

  // 滚动容器的回调 ref：元素只在数据到达后才挂载（`{data && ...}`），所以测量、ResizeObserver
  // 与 non-passive 的滚轮缩放都必须绑定到「元素出现」这件事上，不能写在 `[]` effect 里。
  const observerRef = useRef<ResizeObserver | null>(null);
  const elementCleanupRef = useRef<(() => void) | null>(null);
  const cellRef = useRef(cell);
  const countRef = useRef(count);
  useEffect(() => {
    cellRef.current = cell;
    countRef.current = count;
  }, [cell, count]);

  const attachScroller = useCallback((element: HTMLDivElement | null) => {
    observerRef.current?.disconnect();
    observerRef.current = null;
    elementCleanupRef.current?.();
    elementCleanupRef.current = null;
    scrollerRef.current = element;
    if (!element) return;
    const measure = () => {
      viewRef.current.size = { width: element.clientWidth, height: element.clientHeight };
      scheduleRef.current();
    };
    measure();
    if (typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver(measure);
      observer.observe(element);
      observerRef.current = observer;
    }
    const onWheel = (event: WheelEvent) => {
      // 与 React Flow 图视图一致：滚轮永远缩放矩阵，不再让浏览器拿它做纵向滚动。
      event.preventDefault();
      const factor = wheelZoomFactor(event.deltaY);
      if (factor === 1) return;
      const rect = element.getBoundingClientRect();
      const x = event.clientX - rect.left;
      const y = event.clientY - rect.top;
      const base = dsmGeometry(cellRef.current, countRef.current);
      zoomAnchorRef.current = {
        x,
        y,
        col: (element.scrollLeft + x - base.rowHeader) / base.cell,
        row: (element.scrollTop + y - base.colHeader) / base.cell,
      };
      setCell((current) => scaledCanvasZoom(current, factor, DSM_MIN_CELL, DSM_MAX_CELL));
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    elementCleanupRef.current = () => element.removeEventListener("wheel", onWheel);
  }, []);

  useEffect(() => () => {
    elementCleanupRef.current?.();
    observerRef.current?.disconnect();
  }, []);

  // 缩放后把光标下的那一格钉回原位，避免「缩一下就飘走」。
  useLayoutEffect(() => {
    const element = scrollerRef.current;
    const anchor = zoomAnchorRef.current;
    if (!element || !anchor) return;
    zoomAnchorRef.current = null;
    const next = dsmGeometry(cell, count);
    element.scrollLeft = next.rowHeader + anchor.col * next.cell - anchor.x;
    element.scrollTop = next.colHeader + anchor.row * next.cell - anchor.y;
    viewRef.current.scroll = { top: element.scrollTop, left: element.scrollLeft };
    scheduleRef.current();
  }, [cell, count]);

  // 粒度/作用域/上限变化：新矩阵的行列轴序整体换掉，滚动位置、悬停与选中都要归零。
  const axisRef = useRef<string | null>(null);
  useEffect(() => {
    if (axisRef.current === axisSignature) return;
    const first = axisRef.current === null;
    axisRef.current = axisSignature;
    if (first) return;
    const element = scrollerRef.current;
    if (element) {
      element.scrollTop = 0;
      element.scrollLeft = 0;
    }
    viewRef.current.scroll = { top: 0, left: 0 };
    viewRef.current.hover = null;
    if (tooltipRef.current) tooltipRef.current.style.display = "none";
    setSelected(null);
    setDrillRow(null);
    setFocusCycle(null);
    scheduleRef.current();
  }, [axisSignature]);

  // 每套「轴口径 + 规模」第一次拿到数据时自适应格子边长：
  // 几千行大矩阵先给整体热力与对角循环块，而不是只看到左上角十几个名字。
  const autoZoomRef = useRef<string | null>(null);
  useEffect(() => {
    if (count === 0) return;
    const key = `${axisSignature}|${count}`;
    if (autoZoomRef.current === key) return;
    autoZoomRef.current = key;
    if (count > 400) {
      setCell((current) => (current >= 20 ? autoCellForCount(count) : current));
    }
  }, [axisSignature, count]);

  const onScroll = useCallback((event: React.UIEvent<HTMLDivElement>) => {
    viewRef.current.scroll = {
      top: event.currentTarget.scrollTop,
      left: event.currentTarget.scrollLeft,
    };
    schedule();
  }, [schedule]);

  /**
   * 命中格 → 真实证据方向。所有方向相关的地方（悬停提示、证据请求、标题、双击局部拓扑、
   * 底部选中条与「在分层图中展开」）都走它，避免在蓝色镜像格上把 A→B 读成 B→A。
   */
  const edgeOf = useCallback((hit: { row: number; col: number }): {
    cell: DsmCell | undefined;
    endpoints: DsmEdgeEndpoints;
    source: DsmItem;
    target: DsmItem;
  } | null => {
    if (!data) return null;
    const cell = rowIndex[hit.row]?.find((item) => item.column === hit.col);
    // 蓝色格 (row=B, column=A) 是「列项 A 使用行项 B」：证据方向 A→B。
    const endpoints = dsmCellEndpoints(hit, cell);
    const source = data.items[endpoints.src];
    const target = data.items[endpoints.dst];
    if (!source || !target) return null;
    return { cell, endpoints, source, target };
  }, [data, rowIndex]);

  const paintTooltip = useCallback((hit: { row: number; col: number } | null, clientX: number, clientY: number) => {
    const tooltip = tooltipRef.current;
    if (!tooltip) return;
    if (!hit) {
      tooltip.style.display = "none";
      return;
    }
    const edge = edgeOf(hit);
    // 空白格不弹提示：满屏「0 条」既挡内容又像 bug；要看方向点一下即可（选中条会写"空"）。
    if (!edge?.cell) {
      tooltip.style.display = "none";
      return;
    }
    tooltip.textContent = `${edge.source.path} → ${edge.target.path} · ${edge.cell.count} 条`;
    tooltip.style.display = "block";
    placeTooltip(tooltip, clientX, clientY);
  }, [edgeOf]);

  /** 行头悬停提示：告诉用户双击能钻进这个目录的矩阵。 */
  const paintRowTooltip = useCallback((item: DsmItem, clientX: number, clientY: number) => {
    const tooltip = tooltipRef.current;
    if (!tooltip) return;
    tooltip.textContent = `${item.path} · ${item.file_count} 文件（双击下钻内部矩阵）`;
    tooltip.style.display = "block";
    placeTooltip(tooltip, clientX, clientY);
  }, []);

  const endPan = useCallback((event?: React.PointerEvent<HTMLCanvasElement>) => {
    const pan = panRef.current;
    if (!pan) return;
    if (event && event.pointerId !== pan.pointerId) return;
    const canvas = canvasRef.current;
    if (canvas?.hasPointerCapture(pan.pointerId)) canvas.releasePointerCapture(pan.pointerId);
    panRef.current = null;
    setPanning(false);
    if (canvas) canvas.style.cursor = spacePan ? "grab" : "";
    scheduleRef.current();
  }, [spacePan]);

  const onPointerDown = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    if (!isCanvasPanGesture(event.button, spacePan)) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    event.preventDefault();
    canvas.setPointerCapture(event.pointerId);
    panRef.current = {
      pointerId: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      moved: false,
    };
    pointerRef.current = null;
    viewRef.current.hover = null;
    if (tooltipRef.current) tooltipRef.current.style.display = "none";
    canvas.style.cursor = "grabbing";
    setPanning(true);
    scheduleRef.current();
  }, [spacePan]);

  // 中键在 Windows/Chromium 上默认会触发页面自动滚动；在画布上取消该默认动作。
  const onMouseDown = useCallback((event: React.MouseEvent<HTMLCanvasElement>) => {
    if (event.button === MIDDLE_MOUSE_BUTTON) event.preventDefault();
  }, []);

  const onPointerMove = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const pan = panRef.current;
    if (pan && pan.pointerId === event.pointerId) {
      const element = scrollerRef.current;
      if (!element) return;
      const dx = event.clientX - pan.x;
      const dy = event.clientY - pan.y;
      if (dx === 0 && dy === 0) return;
      // 抓住内容拖动：指针向右/下移动时，可视窗口向左/上露出后续内容。
      element.scrollLeft -= dx;
      element.scrollTop -= dy;
      pan.x = event.clientX;
      pan.y = event.clientY;
      pan.moved = true;
      viewRef.current.scroll = { top: element.scrollTop, left: element.scrollLeft };
      scheduleRef.current();
      return;
    }
    if (spacePan) {
      canvas.style.cursor = "grab";
      if (viewRef.current.hover) {
        viewRef.current.hover = null;
        scheduleRef.current();
      }
      if (tooltipRef.current) tooltipRef.current.style.display = "none";
      return;
    }
    const rect = canvas.getBoundingClientRect();
    const point = { x: event.clientX - rect.left, y: event.clientY - rect.top };
    pointerRef.current = point;
    const hit = dsmCellAt(point, viewRef.current.scroll, geometry);
    // 行头是「下钻入口」而不是数据格：命中行头时换成 pointer 光标 + 下钻提示。
    const rowHead = hit ? null : dsmRowHeaderAt(point, viewRef.current.scroll, geometry);
    const rowItem = rowHead === null ? undefined : data?.items[rowHead];
    const drillable = canDrillItem(rowItem, recipe.dsmScope);
    canvas.style.cursor = drillable ? "pointer" : "";
    const previous = viewRef.current.hover;
    if (drillable && rowItem) {
      paintRowTooltip(rowItem, event.clientX, event.clientY);
    } else {
      paintTooltip(hit, event.clientX, event.clientY);
    }
    if (hit?.row === previous?.row && hit?.col === previous?.col) return;
    viewRef.current.hover = hit;
    schedule();
  }, [data, geometry, paintRowTooltip, paintTooltip, recipe.dsmScope, schedule, spacePan]);

  const onPointerLeave = useCallback(() => {
    // 中键拖动可能移出 canvas；pointer capture 仍在，不能在半路清状态。
    if (panRef.current) return;
    pointerRef.current = null;
    viewRef.current.hover = null;
    if (tooltipRef.current) tooltipRef.current.style.display = "none";
    schedule();
  }, [schedule]);

  /**
   * 单击非空单元格 → 拉该格的 v1 证据树（`evidence_ids` + scope + tree_mode），
   * 右栏展示 Package → FilePair → file:line；同一格重复点击复用已取到的证据。
   *
   * 方向按 [`edgeOf`] 解析：蓝色镜像格 (row=B, column=A) 请求的是 `contributing(A, B)`，
   * 证据 IDs 复用原格；键也用真实端点，所以绿格与对应蓝格共用同一份缓存。
   */
  const requestEvidence = useCallback(async (
    hit: { row: number; col: number },
  ): Promise<ContributingView | null> => {
    const edge = edgeOf(hit);
    if (!edge) return null;
    const { cell: found, endpoints, source, target } = edge;
    // 间接可达格没有直接证据：点它只选中，不发请求。
    if (!found || found.uses_direction === "indirect_reachable") return null;
    const key = `${endpoints.src}:${endpoints.dst}:${params.granularity}|${params.scope ?? ""}|physical`;
    if (evidence?.key === key) {
      // 同一格重复点击：不重新请求，但要把右栏切回这格的证据（用户可能刚点了节点）。
      onEvidence(evidence.title, evidence.view);
      return evidence.view;
    }
    const options: ContributingOptions = {
      limit: 300,
      scope: params.scope,
      // §1.6：证据树只按物理工程结构展开，与分层架构同口径。
      tree_mode: "physical",
      edge_ids: found.evidence_ids ?? [],
      filters: params,
    };
    const requestId = evidenceRequestRef.current + 1;
    evidenceRequestRef.current = requestId;
    setEvidenceLoading(true);
    setEvidenceError(null);
    try {
      const view = await client.contributing(source.id, target.id, options);
      if (evidenceRequestRef.current !== requestId) return null;
      const title = `DSM · ${source.path} → ${target.path}`;
      setEvidence({ key, title, view });
      onEvidence(title, view);
      return view;
    } catch (error: unknown) {
      if (evidenceRequestRef.current === requestId) {
        setEvidenceError(error instanceof Error ? error.message : String(error));
      }
      return null;
    } finally {
      if (evidenceRequestRef.current === requestId) setEvidenceLoading(false);
    }
  }, [
    client,
    edgeOf,
    evidence,
    onEvidence,
    params,
  ]);

  const selectCell = useCallback((hit: { row: number; col: number } | null) => {
    if (!hit || !data) return;
    setSelected(hit);
    void requestEvidence(hit);
  }, [data, requestEvidence]);

  const onPointerUp = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    // 拖动结束只收手势，绝不把这次抬起误判成单击选格/行头下钻。
    if (panRef.current) {
      if (panRef.current.pointerId === event.pointerId) {
        event.preventDefault();
        endPan(event);
      }
      return;
    }
    if (event.button !== 0) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const point = { x: event.clientX - rect.left, y: event.clientY - rect.top };
    const hit = dsmCellAt(point, viewRef.current.scroll, geometry);
    if (hit) {
      setDrillRow(null);
      selectCell(hit);
      return;
    }
    const rowHead = dsmRowHeaderAt(point, viewRef.current.scroll, geometry);
    const rowItem = rowHead === null ? undefined : data?.items[rowHead];
    setDrillRow(canDrillItem(rowItem, recipe.dsmScope) ? rowHead : null);
  }, [data, endPan, geometry, recipe.dsmScope, selectCell]);

  const onPointerCancel = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    if (panRef.current?.pointerId === event.pointerId) endPan(event);
  }, [endPan]);

  const onDoubleClick = useCallback((event: React.MouseEvent<HTMLCanvasElement>) => {
    if (spacePan || panRef.current) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const point = { x: event.clientX - rect.left, y: event.clientY - rect.top };
    const hit = dsmCellAt(point, viewRef.current.scroll, geometry);
    if (hit) {
      // 双击非空格：打开「局部拓扑」微画布（复用该格证据树）。
      setDrillRow(null);
      setSelected(hit);
      void requestEvidence(hit).then((view) => {
        if (view) {
          // 标题按真实证据方向（蓝镜像格是 A→B，不是 B→A）。
          const edge = edgeOf(hit);
          setLocalTopology({
            title: `DSM · ${edge?.source.path ?? hit.row} → ${edge?.target.path ?? hit.col}`,
            view,
          });
        }
      });
      return;
    }
    const rowHead = dsmRowHeaderAt(point, viewRef.current.scroll, geometry);
    if (rowHead === null) return;
    const item = data?.items[rowHead];
    if (!canDrillItem(item, recipe.dsmScope) || !item) return;
    setDrillRow(null);
    onRecipe(drillRecipe(recipe, item));
  }, [data, edgeOf, geometry, onRecipe, recipe, requestEvidence, spacePan]);

  const fit = useCallback(() => {
    const element = scrollerRef.current;
    if (!element || count === 0) return;
    const base = dsmGeometry(cell, count);
    const usableWidth = Math.max(1, element.clientWidth - base.rowHeader);
    const usableHeight = Math.max(1, element.clientHeight - base.colHeader);
    const next = Math.floor(Math.min(usableWidth / count, usableHeight / count));
    setCell(Math.max(DSM_MIN_CELL, Math.min(DSM_MAX_CELL, next)));
  }, [cell, count]);

  // 缩放后旧的悬停格/提示框已经没有意义（鼠标位置对应的格子变了），统一清掉。
  useEffect(() => {
    viewRef.current.hover = null;
    if (tooltipRef.current) tooltipRef.current.style.display = "none";
    scheduleRef.current();
  }, [cell]);

  // 空格按下/松开立即切换抓取光标；拖动中的 grabbing 由 pointer capture 生命周期管理。
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || panRef.current) return;
    if (spacePan) canvas.style.cursor = "grab";
    else if (canvas.style.cursor === "grab") canvas.style.cursor = "";
  }, [spacePan]);

  // 鼠标离开画布时把光标还原，避免 pointer 残留在空白处。
  useEffect(() => () => {
    if (canvasRef.current) canvasRef.current.style.cursor = "";
  }, []);

  // 环块列表本身一变（换筛选/隐藏测试/关系过滤），上次聚焦的下标就没有意义了：
  // 不重置会出现 (3/1) 这种越界计数，高亮也会指向不存在的块。
  const cycleSignature = useMemo(
    () => (data?.cycle_blocks ?? []).map((block) => `${block.start}-${block.end}`).join(","),
    [data],
  );
  useEffect(() => {
    setFocusCycle(null);
  }, [cycleSignature]);

  const jumpNextCycle = useCallback(() => {
    const blocks = data?.cycle_blocks ?? [];
    if (blocks.length === 0) return;
    // 「下一循环」= 从当前位置往后走一个；计数器显示的是**正在看的那一个**，
    // 不是下一个（之前按一次就显示 2/5，看到的是第 1 个，等于自报错位）。
    const next = focusCycle === null ? 0 : (focusCycle + 1) % blocks.length;
    const block = blocks[next];
    const element = scrollerRef.current;
    if (!block || !element) return;
    const { cell: size, rowHeader, colHeader } = geometry;
    // SCC 块不一定只有一格：按整块的大小居中，而不是只把左上角顶到角上。
    const span = Math.max(block.end - block.start, 1) * size;
    const start = block.start * size;
    element.scrollTo({
      left: cycleScrollTarget(
        rowHeader + start,
        span,
        element.clientWidth,
        rowHeader,
        element.scrollWidth - element.clientWidth,
      ),
      top: cycleScrollTarget(
        colHeader + start,
        span,
        element.clientHeight,
        colHeader,
        element.scrollHeight - element.clientHeight,
      ),
      behavior: "smooth",
    });
    setFocusCycle(next);
  }, [data?.cycle_blocks, focusCycle, geometry]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "F2" || (data?.cycle_blocks.length ?? 0) === 0) return;
      // 在输入框/下拉里按 F2 不该被画布抢走。
      const target = event.target as HTMLElement | null;
      if (target && (target.isContentEditable
        || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))) {
        return;
      }
      event.preventDefault();
      jumpNextCycle();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [jumpNextCycle, data?.cycle_blocks.length]);

  // 选中条与两个按钮都按**真实证据方向**（src → dst）显示：蓝色镜像格读作 A→B 而不是 B→A。
  const selectedEdge = selected ? edgeOf(selected) : null;
  const selectedCell: DsmCell | undefined = selectedEdge?.cell;
  const selectedRow = selectedEdge?.source;
  const selectedCol = selectedEdge?.target;

  const scopeItems: ContextPathItem[] = recipe.dsmScope
    ? scopeTrail(recipe.dsmScope).map((step) => {
      if (step.path === recipe.dsmScope) {
        return { label: step.label, current: true, title: step.path ?? step.label };
      }
      return {
        label: step.label,
        title: step.path ? `回到 ${step.path}` : "回到全仓",
        onClick: () => onRecipe(withDsmScope(recipe, step.path)),
      };
    })
    : [];
  const summaryPill = (
    <MetricsPopover
      title="依赖矩阵诊断"
      summary={`${count} × ${count} · ${data?.cells.length ?? 0} 非空`}
      metrics={[
        { label: "矩阵规模", value: `${count} × ${count}`, hint: `粒度 ${granularity}${recipe.dsmIndirect ? " · Indirect 闭包" : " · Direct 直接"}` },
        { label: "非空单元格", value: data?.cells.length ?? 0, hint: "含蓝色镜像格之前的 direct 格数" },
        { label: "投影总项数", value: data?.total_items ?? 0, hint: data?.truncated ? "当前已截断" : "未被截断", tone: data?.truncated ? "warn" : "default" },
        { label: "SCC 环块", value: data?.cycle_blocks.length ?? 0, hint: "按排序后的连续区块", tone: (data?.cycle_blocks.length ?? 0) > 0 ? "warn" : "default" },
        { label: "MFAS 拆环建议", value: data?.mfas_edges.length ?? 0, hint: "建议打断的反馈边" },
      ]}
    >
      {data?.truncated && (
        <div className="metrics-note">
          已显示 {count}/{data.total_items} · 截断口径：按耦合强度（出入引用数）选出前 {count} 项，同分按路径排序；未显示的项不参与矩阵。
        </div>
      )}
      {selectedRow && selectedCol && (
        <div className="dsm-selected tabular">
          #{selectedEdge?.endpoints.src !== undefined ? selectedEdge.endpoints.src + 1 : "?"} → #{selectedEdge?.endpoints.dst !== undefined ? selectedEdge.endpoints.dst + 1 : "?"} · {selectedCell ? `${selectedCell.count} 条` : "空"}
          {selectedCell && selectedCell.uses_direction === "indirect_reachable" ? " · 间接" : ""}
          {selectedCell?.mfas_recommended ? " · ✂ 建议拆环" : ""}
        </div>
      )}
      {evidenceLoading && <div className="dsm-evidence-loading"><span className="spinner" />取证据…</div>}
      {evidenceError && <div className="dsm-evidence-error" title={evidenceError}>证据读取失败：{evidenceError}</div>}
      <div className="metrics-action-row">
        <button type="button" className="next-cycle" disabled={!data?.cycle_blocks.length} onClick={jumpNextCycle}>
          下一循环 <kbd>F2</kbd>{" "}
          {cycleLabel(focusCycle, data?.cycle_blocks.length ?? 0)}
        </button>
        {selectedRow && selectedCol && (
          <button
            type="button"
            className="dsm-local-topology"
            onClick={() => {
              if (!selected) return;
              void requestEvidence(selected).then((view) => {
                if (view) {
                  setLocalTopology({ title: `DSM · ${selectedRow.path} → ${selectedCol.path}`, view });
                }
              });
            }}
          >查看局部拓扑 ⧉</button>
        )}
        {selectedRow && selectedCol && (
          <button
            type="button"
            className="dsm-drill"
            onClick={() => onOpenInArch([selectedRow.path, selectedCol.path])}
          >在分层图中展开此耦合 ↗</button>
        )}
      </div>
    </MetricsPopover>
  );
  const drillable = drillItem && canDrillItem(drillItem, recipe.dsmScope) ? drillItem : null;
  const primaryAction = drillable ? (
    <button
      type="button"
      className="view-action dsm-drill-row"
      onClick={() => onRecipe(drillRecipe(recipe, drillable))}
    >下钻 {drillable.label} ↘</button>
  ) : undefined;

  return (
    <ViewShell
      className="dsm-view"
      ariaLabel="依赖结构矩阵"
      {...(scopeItems.length > 0 ? { contextPath: <ViewContextPath items={scopeItems} /> } : {})}
      summaryPill={summaryPill}
      {...(primaryAction ? { primaryAction } : {})}
    >
      {query.error && <div className="view-message error">{query.error}</div>}
      {query.loading && !data && <div className="view-message"><span className="spinner" />正在计算 SCC 块与稀疏矩阵…</div>}
      {data && count === 0 && (
        <div className="view-message">
          {recipe.dsmScope
            ? `作用域 ${recipe.dsmScope} 下没有可聚合的文件。`
            : "当前筛选下没有可聚合的文件或分组。"}
        </div>
      )}
      {data && count > 0 && (
        <div className="dsm-canvas-wrap">
          <CanvasLegend title="矩阵图例" items={DSM_LEGEND_ITEMS} />
          <div
            className={`dsm-scroll${spacePan ? ` ${SPACE_PAN_CLASS}` : ""}${panning ? " is-panning" : ""}`}
            ref={attachScroller}
            onScroll={onScroll}
            tabIndex={0}
            role="application"
            aria-label={`依赖矩阵 ${count} 乘 ${count}，${data.cells.length} 个非空单元格`}
          >
            <div className="dsm-space" style={{ width: extent.width, height: extent.height }}>
              <canvas
                ref={canvasRef}
                className="dsm-canvas"
                title="滚轮缩放 · 中键拖动平移 · 空格 + 左键拖动平移 · 单击看证据 · 双击看局部拓扑"
                onMouseDown={onMouseDown}
                onPointerDown={onPointerDown}
                onPointerMove={onPointerMove}
                onPointerLeave={onPointerLeave}
                onPointerUp={onPointerUp}
                onPointerCancel={onPointerCancel}
                onLostPointerCapture={onPointerCancel}
                onDoubleClick={onDoubleClick}
              />
            </div>
          </div>
          <CanvasControlIsland
            zoomLabel={`${cell}px`}
            {...(cell > DSM_MIN_CELL
              ? { onZoomOut: () => setCell((current) => scaledCanvasZoom(current, 1 / 1.25, DSM_MIN_CELL, DSM_MAX_CELL)) }
              : {})}
            {...(cell < DSM_MAX_CELL
              ? { onZoomIn: () => setCell((current) => scaledCanvasZoom(current, 1.25, DSM_MIN_CELL, DSM_MAX_CELL)) }
              : {})}
            onFit={fit}
            fitLabel="适应"
            fitTitle="缩放到刚好铺满视口"
          />
        </div>
      )}
      <div className="dsm-tooltip" ref={tooltipRef} role="tooltip" />
      {localTopology && (
        <DsmLocalGraph
          title={localTopology.title}
          view={localTopology.view}
          onSource={onSource}
          onClose={() => setLocalTopology(null)}
        />
      )}
    </ViewShell>
  );
}
