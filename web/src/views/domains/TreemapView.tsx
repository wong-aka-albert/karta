/**
 * 形态 2：双视角 Treemap。
 *
 * 本文件包含:
 * - [`TreemapView`] —视角 A（物理目录分布 / Kuhn Distribution Map）与
 *   视角 B（逻辑域热点图）的画布、工具栏与目录下钻;
 * - [`colorOf`]/[`areaMetricOf`] —视角 → 面积/着色口径的纯映射（单测可锁定）。
 *
 * 口径:
 * - 事实全部来自 `client.treemap({...filters, mode})`：视角 A 用物理目录嵌套 + 逻辑域元数据，
 *   视角 B 用逻辑域 + Dock 嵌套；叶子的 `domain_id`/`confidence`/`entropy`/`churn_score`/
 *   `encapsulation_leak` 由 core 附带，前端不重新归类;
 * - 视角 A 的文件块按逻辑域着色（同域同色），目录内出现多种颜色就是分层错位;
 * - 视角 B 面积可在 LOC / 修订数之间切换，着色可在置信度 / 归属熵 / 变更热点 / 封装泄露之间切换;
 * - 旧快照没有域元数据时退化为原来的度量热力色，并在工具栏诚实提示。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import type {
  AuditOverlay,
  DataClient,
  ImpactOverlay,
  TreemapMode,
  TreemapNode,
  ViewFilters,
} from "../../api/types";
import { auditFlag, impactColor, impactDepth } from "../../shared/overlayStyle";
import { useData } from "../../hooks/useData";
import type { InspectorNode } from "../../shared/ui";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { TREEMAP_LEGEND_ITEMS } from "../../components/base/legendItems";
import { MetricsPopover, ViewContextPath, ViewShell, type ContextPathItem } from "../../components/shell/ViewShell";
import type { ViewRecipe, TreemapMetricKey, TreemapTintKey } from "../../state/recipe";
import {
  TREEMAP_METRIC_LABELS,
  TREEMAP_TINT_LABELS,
  effectiveTreemapArea,
  effectiveTreemapTint,
} from "../../shared/treemapControls";
import {
  domainColor,
  domainColorMap,
  findDirAncestors,
  hitTest,
  layoutTreemap,
  metricColor,
  metricValue,
  ratioColor,
  type PositionedTreemapNode,
  type Rect,
  type TreemapMetric,
} from "./treemapLayout";

/** 视角 A/B 的可选着色口径（不含由配方解析的 `auto`）。 */
export type TreemapTint = Exclude<TreemapTintKey, "auto">;

interface Props {
  client: DataClient;
  theme: "dark" | "light";
  filters: ViewFilters;
  mode: TreemapMode;
  onMode(mode: TreemapMode): void;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  onNode(node: InspectorNode): void;
  onDrill(node: TreemapNode): void;
  /** 投影口径由 TreemapControls 写同一份 ViewRecipe；省略时按视角默认口径。 */
  recipe?: ViewRecipe;
  onRecipe?(recipe: ViewRecipe): void;
}

export function treemapParams(mode: TreemapMode, filters: ViewFilters): ViewFilters & { mode: TreemapMode } {
  return { ...filters, mode };
}

/** 视角默认口径：A 按目录面积 + 域着色，B 按 LOC + 置信度着色。 */
export function areaMetricOf(mode: TreemapMode, areaMetric: TreemapMetric): TreemapMetric {
  return effectiveTreemapArea(mode, areaMetric);
}

export function colorOf(
  mode: TreemapMode,
  tint: TreemapTint,
  node: TreemapNode,
  theme: "dark" | "light",
  maximum: number,
  metric: TreemapMetric,
  domainColors?: ReadonlyMap<string, string>,
): string {
  switch (tint) {
    case "domain":
      // 有当前快照的域色表时用它（同快照内不撞色），否则退回单域名确定性哈希。
      return domainColors?.get(node.domain_id ?? "") ?? domainColor(node.domain_id, theme);
    case "confidence":
      return ratioColor(node.confidence ?? 0, theme);
    case "entropy":
      return ratioColor(node.entropy ?? 0, theme, true);
    case "churn":
      return ratioColor(node.churn_score ?? 0, theme);
    case "leak":
      return node.encapsulation_leak
        ? (theme === "dark" ? "#F9725A" : "#C83226")
        : metricColor(0, maximum, theme);
    case "metric":
      return metricColor(metricValue(node, metric), maximum, theme);
    default:
      return metricColor(metricValue(node, mode === "physical" ? metric : "loc"), maximum, theme);
  }
}

function filesOf(nodes: TreemapNode[]): TreemapNode[] {
  return nodes.flatMap((node) => node.kind === "file" ? [node] : filesOf(node.children));
}

/** 快照里是否带逻辑域元数据（旧 physical 投影没有）。 */
export function hasDomainMetadata(nodes: readonly TreemapNode[]): boolean {
  return filesOf([...nodes]).some((node) => typeof node.domain_id === "string" && node.domain_id !== "");
}

export function TreemapView({ client, theme, filters, mode, audit, impact, onNode, onDrill, recipe }: Props) {
  const params = useMemo(() => treemapParams(mode, filters), [filters, mode]);
  const query = useData(() => client.treemap(params), [client, params]);
  const areaMetricRaw: TreemapMetricKey = recipe?.treemapArea ?? "loc";
  const tintRaw: TreemapTintKey = recipe ? recipe.treemapTint : "auto";
  const colorMetric: TreemapMetricKey = recipe?.treemapColorMetric ?? "cross_coupling";
  const [zoomDir, setZoomDir] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [bounds, setBounds] = useState<Rect>({ x: 0, y: 0, width: 800, height: 600 });
  const [hover, setHover] = useState<PositionedTreemapNode | null>(null);
  const [pointer, setPointer] = useState({ x: 0, y: 0 });
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);

  // 切换视角时清空目录钻取；面积/色调由同一个配方解析，不在这里各存一份。
  useEffect(() => {
    setZoomDir(null);
  }, [mode]);

  const ancestors = useMemo(
    () => (query.data && zoomDir ? findDirAncestors(query.data.roots, zoomDir) : []),
    [query.data, zoomDir],
  );
  const currentDir = ancestors.at(-1) ?? null;
  const parentDir = ancestors.length >= 2 ? ancestors[ancestors.length - 2]! : null;
  const activeRoots = useMemo(
    () => (currentDir ? [currentDir] : query.data?.roots ?? []),
    [currentDir, query.data],
  );
  const goUp = () => setZoomDir(parentDir ? parentDir.path : null);

  const effectiveArea = effectiveTreemapArea(mode, areaMetricRaw);
  const tint: TreemapTint = effectiveTreemapTint(mode, tintRaw);
  const layout = useMemo(
    () => activeRoots.length > 0 ? layoutTreemap(activeRoots, bounds, effectiveArea) : [],
    [activeRoots, bounds, effectiveArea],
  );
  const allFiles = useMemo(() => filesOf(activeRoots), [activeRoots]);
  const showMetadata = useMemo(() => hasDomainMetadata(activeRoots), [activeRoots]);
  // 同一快照内的域色表：排序后依次取色板，保证“同域同色、异域异色”。
  const domainColors = useMemo(
    () => domainColorMap(allFiles.map((file) => file.domain_id), theme),
    [allFiles, theme],
  );

  useEffect(() => {
    const element = containerRef.current;
    if (!element) return;
    const resize = () => {
      const rect = element.getBoundingClientRect();
      setBounds({ x: 0, y: 0, width: Math.max(1, rect.width), height: Math.max(1, rect.height) });
    };
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.max(1, Math.round(bounds.width * dpr));
    canvas.height = Math.max(1, Math.round(bounds.height * dpr));
    const context = canvas.getContext("2d");
    if (!context) return;
    context.setTransform(dpr, 0, 0, dpr, 0, 0);
    context.clearRect(0, 0, bounds.width, bounds.height);
    const maximum = layout.reduce((max, item) => (
      item.node.kind === "file" ? Math.max(max, metricValue(item.node, colorMetric)) : max
    ), 0);
    const dirFill = theme === "dark" ? "#111316" : "#F2F0EB";
    const dirStroke = theme === "dark" ? "#44484E" : "#D1CDC4";
    const dirText = theme === "dark" ? "#B9BCC1" : "#52504B";
    const fileText = theme === "dark" ? "#E8E9EC" : "#181715";
    const fileSub = theme === "dark" ? "#B9BCC1" : "#52504B";
    const fileStroke = theme === "dark" ? "#0B0C0F" : "#FAF9F7";

    for (const item of layout) {
      const directory = item.node.kind === "directory";
      const depth = impactDepth(impact, item.node.id, item.node.file ?? null, item.node.path);
      const flagged = auditFlag(audit, item.node.id, item.node.file ?? null, item.node.path);
      const isActive = hover?.node.id === item.node.id || selectedId === item.node.id;
      context.fillStyle = depth !== null
        ? impactColor(depth, theme)
        : directory
          ? dirFill
          : colorOf(mode, tint, item.node, theme, maximum, colorMetric, domainColors);
      context.fillRect(item.x, item.y, item.width, item.height);
      context.strokeStyle = isActive
        ? (theme === "dark" ? "#6CCEFE" : "#2563EB")
        : flagged || (!directory && item.node.encapsulation_leak && tint === "leak")
          ? (theme === "dark" ? "#F9725A" : "#C83226")
          : directory
            ? dirStroke
            : fileStroke;
      context.lineWidth = isActive ? 2 : directory ? 1 : 2;
      context.strokeRect(item.x + 0.5, item.y + 0.5, Math.max(0, item.width - 1), Math.max(0, item.height - 1));
      if (directory && item.width >= 44 && item.height >= 20) {
        context.fillStyle = dirText;
        context.font = "600 11px Inter, Segoe UI, sans-serif";
        context.fillText(item.node.label, item.x + 6, item.y + 13, item.width - 12);
      } else if (!directory && item.width >= 44 && item.height >= 20) {
        context.fillStyle = fileText;
        context.font = "500 12px JetBrains Mono, Cascadia Code, monospace";
        context.fillText(item.node.label, item.x + 6, item.y + 16, item.width - 12);
        if (item.width >= 72 && item.height >= 36) {
          context.fillStyle = fileSub;
          context.font = "10.5px JetBrains Mono, Cascadia Code, monospace";
          const detail = mode === "logical" && typeof item.node.confidence === "number"
            ? `${item.node.loc} LOC · 置信 ${Math.round(item.node.confidence * 100)}%`
            : `${item.node.loc} LOC · ${item.node.symbol_count} sym`;
          context.fillText(detail, item.x + 6, item.y + 31, item.width - 12);
        }
      }
    }
  }, [bounds, layout, colorMetric, tint, mode, hover, selectedId, audit, impact, theme, domainColors]);

  const inspect = (node: TreemapNode) => {
    if (node.kind !== "file") return;
    setSelectedId(node.id);
    onNode({
      id: node.id,
      label: node.label,
      kind: "file",
      file: node.file ?? node.path,
      line: 1,
      end_line: node.loc,
      in_degree: node.cross_coupling,
      out_degree: node.cross_coupling,
    });
  };

  const visibleLoc = allFiles.reduce((sum, file) => sum + file.loc, 0);
  const domainIds = [...new Set(allFiles.map((file) => file.domain_id ?? ""))];
  const contextItems: ContextPathItem[] = ancestors.length > 0
    ? [
      { label: "全局", title: "返回全局视图", onClick: () => setZoomDir(null) },
      ...ancestors.map((dir, index) => {
        const current = index === ancestors.length - 1;
        return current
          ? { label: dir.label, current: true, title: dir.path }
          : { label: dir.label, title: dir.path, onClick: () => setZoomDir(dir.path) };
      }),
    ]
    : [];
  const summaryPill = query.data ? (
    <MetricsPopover
      title="Treemap 投影口径"
      summary={`${query.data.total_files} 文件 · ${query.data.total_loc} LOC`}
      metrics={[
        { label: "总文件 / LOC", value: `${query.data.total_files} / ${query.data.total_loc}`, hint: "当前过滤口径下全仓投影" },
        { label: "当前目录文件 / LOC", value: `${allFiles.length} / ${visibleLoc}`, hint: currentDir?.path ?? "全仓" },
        { label: "视角", value: mode === "physical" ? "视角 A · 物理目录" : "视角 B · 逻辑域" },
        { label: "面积口径", value: TREEMAP_METRIC_LABELS[effectiveArea], hint: "左栏「投影与分组」切换" },
        { label: "颜色口径", value: `${TREEMAP_TINT_LABELS[tint]}${tintRaw === "auto" ? "（auto 随视角）" : ""}`, hint: tint === "metric" ? `度量 ${TREEMAP_METRIC_LABELS[colorMetric]}` : "矩形着色语义" },
        { label: "可见逻辑域", value: domainIds.length, hint: "当前目录文件涉及域数" },
        { label: "域元数据", value: showMetadata ? "可用" : "缺失", tone: showMetadata ? "good" : "warn", hint: "旧 physical 投影可能没有 domain_id/置信度/熵" },
        { label: "截断", value: query.data.truncated ? "已截断" : "未截断", tone: query.data.truncated ? "warn" : "default", hint: "按文件指标投影预算" },
        { label: "选中文件", value: selectedId ?? "未选中", hint: "也可用 Ctrl K 键盘选择文件" },
      ]}
    >
      {query.data.truncated && (
        <div className="metrics-note">文件指标投影已按预算截断；当前目录显示 {allFiles.length} 个文件。</div>
      )}
      {!showMetadata && allFiles.length > 0 && (
        <div className="metrics-note">
          当前快照没有逻辑域元数据（旧 physical 投影）：只能按依赖度量着色；升级 Bridge/WASM 后会带上 domain_id / 置信度 / 归属熵。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const banner = query.data && (query.data.truncated || (!showMetadata && allFiles.length > 0)) ? (
    <div className="view-banner warning" role="status">
      {query.data.truncated && <strong>Treemap 投影已按预算截断</strong>}
      {!showMetadata && allFiles.length > 0 && (
        <span>
          当前快照没有逻辑域元数据（旧 physical 投影）：只能按依赖度量着色；升级 Bridge/WASM 后会自动带上 domain_id / 置信度 / 归属熵。
        </span>
      )}
    </div>
  ) : undefined;
  const legendExtra = (
    <>
      <span className="treemap-scale" title="顺序热力色阶：低 → 高">
        低 {[0, 2, 4, 7, 10].map((v) => <i key={v} style={{ background: metricColor(v, 10, theme) }} />)} 高
      </span>
      {tint === "domain" && (
        <span className="treemap-domains" aria-label="逻辑域色板">
          {domainIds.slice(0, 8).map((id) => (
            <span key={id || "unassigned"} className="treemap-domain-chip">
              <i style={{ background: domainColors.get(id) ?? domainColor(id || null, theme) }} />
              {id || "unassigned"}
            </span>
          ))}
        </span>
      )}
      <span className="treemap-legend-meta tabular">
        面积 {TREEMAP_METRIC_LABELS[effectiveArea]} · 颜色 {TREEMAP_TINT_LABELS[tint]}
        {tint === "metric" ? `（${TREEMAP_METRIC_LABELS[colorMetric]}）` : ""}
      </span>
    </>
  );

  return (
    <ViewShell
      className="treemap-view"
      ariaLabel="度量树图"
      {...(contextItems.length > 0 ? { contextPath: <ViewContextPath items={contextItems} /> } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="treemap-canvas-wrap" ref={containerRef}>
        {query.loading && <div className="view-message"><span className="spinner" />正在计算文件指标…</div>}
        {query.error && <div className="view-message error">{query.error}</div>}
        <canvas
          ref={canvasRef}
          aria-label="文件指标 Treemap；单击目录放大或单击文件查看详情，双击文件钻取蝴蝶流"
          onMouseMove={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            const x = event.clientX - rect.left;
            const y = event.clientY - rect.top;
            const hit = hitTest(layout, x, y);
            setPointer({ x, y });
            if (hit?.node.id !== hover?.node.id) setHover(hit);
          }}
          onMouseLeave={() => setHover(null)}
          onClick={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            const hit = hitTest(layout, event.clientX - rect.left, event.clientY - rect.top);
            if (!hit) return;
            if (hit.node.kind === "directory") {
              if (hit.node.path === zoomDir) {
                goUp();
              } else {
                setZoomDir(hit.node.path);
              }
            } else {
              inspect(hit.node);
            }
          }}
          onDoubleClick={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            const hit = hitTest(layout, event.clientX - rect.left, event.clientY - rect.top);
            if (hit && hit.node.kind === "file") {
              onDrill(hit.node);
            }
          }}
        />
        <CanvasLegend title="Treemap 图例" items={TREEMAP_LEGEND_ITEMS}>
          {legendExtra}
        </CanvasLegend>
        {hover && (
          <div className="treemap-tooltip" style={{ left: Math.min(pointer.x + 14, bounds.width - 250), top: Math.min(pointer.y + 14, bounds.height - 108) }}>
            <strong>{hover.node.path}</strong>
            <span className="tabular">{hover.node.loc} LOC · {hover.node.symbol_count} 符号</span>
            <span className="tabular">耦合 {hover.node.cross_coupling} · 未解析 {hover.node.unresolved_count} · 孤立 {hover.node.isolated_symbol_count}</span>
            {hover.node.domain_id && (
              <span className="tabular">
                域 {hover.node.domain_label ?? hover.node.domain_id}
                {typeof hover.node.confidence === "number" && ` · 置信 ${Math.round(hover.node.confidence * 100)}%`}
                {typeof hover.node.entropy === "number" && ` · 熵 ${Math.round(hover.node.entropy * 100)}%`}
                {hover.node.boundary_role && ` · ${hover.node.boundary_role}`}
              </span>
            )}
            {hover.node.encapsulation_leak && <span className="domain-leak">封装泄露</span>}
            <small>
              {hover.node.kind === "directory"
                ? (hover.node.path === zoomDir ? "单击返回上一层" : "单击放大目录")
                : "单击看源码 · 双击进蝴蝶流"}
            </small>
          </div>
        )}
      </div>
    </ViewShell>
  );
}
