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
} from "../api/types";
import { auditFlag, impactColor, impactDepth } from "./overlayStyle";
import { useData } from "../hooks/useData";
import type { InspectorNode } from "../components/ui";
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

/** 视角 A/B 的可选着色口径。 */
export type TreemapTint = "domain" | "confidence" | "entropy" | "churn" | "leak" | "metric";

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
}

const metricLabels: Record<TreemapMetric, string> = {
  loc: "LOC",
  symbol_count: "符号数",
  cross_coupling: "跨组耦合",
  unresolved_count: "未解析",
  isolated_symbol_count: "孤立符号",
  revision_count: "修订数",
};

const TINT_LABELS: Record<TreemapTint, string> = {
  domain: "逻辑域",
  confidence: "置信度",
  entropy: "归属熵",
  churn: "Git 热点",
  leak: "封装泄露",
  metric: "依赖度量",
};

const MODE_LABELS: Record<TreemapMode, string> = {
  physical: "视角 A · 物理目录分布",
  logical: "视角 B · 逻辑域热点",
};

export function treemapParams(mode: TreemapMode, filters: ViewFilters): ViewFilters & { mode: TreemapMode } {
  return { ...filters, mode };
}

/** 视角默认口径：A 按目录面积 + 域着色，B 按 LOC + 置信度着色。 */
export function areaMetricOf(mode: TreemapMode, areaMetric: TreemapMetric): TreemapMetric {
  if (mode === "physical") return areaMetric === "revision_count" ? "loc" : areaMetric;
  return areaMetric === "loc" || areaMetric === "revision_count" ? areaMetric : "loc";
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

export function TreemapView({ client, theme, filters, mode, onMode, audit, impact, onNode, onDrill }: Props) {
  const params = useMemo(() => treemapParams(mode, filters), [filters, mode]);
  const query = useData(() => client.treemap(params), [client, params]);
  const [areaMetric, setAreaMetric] = useState<TreemapMetric>("loc");
  const [tint, setTint] = useState<TreemapTint>("domain");
  const [colorMetric, setColorMetric] = useState<TreemapMetric>("cross_coupling");
  const [zoomDir, setZoomDir] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [bounds, setBounds] = useState<Rect>({ x: 0, y: 0, width: 800, height: 600 });
  const [hover, setHover] = useState<PositionedTreemapNode | null>(null);
  const [pointer, setPointer] = useState({ x: 0, y: 0 });
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);

  // 切换视角时把着色口径换成该视角最有信息量的默认值（不是重置所有状态）。
  useEffect(() => {
    setTint(mode === "physical" ? "domain" : "confidence");
    setAreaMetric(mode === "physical" ? "loc" : "loc");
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

  const effectiveArea = areaMetricOf(mode, areaMetric);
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

  const tintOptions = mode === "physical"
    ? (["domain", "metric"] as const)
    : (["confidence", "entropy", "churn", "leak"] as const);
  const areaOptions: TreemapMetric[] = mode === "physical"
    ? ["loc", "symbol_count", "cross_coupling", "unresolved_count", "isolated_symbol_count"]
    : ["loc", "revision_count"];

  return (
    <div className="treemap-view">
      <div className="treemap-toolbar">
        <div className="segmented-control" role="group" aria-label="Treemap 视角">
          {(["physical", "logical"] as const).map((value) => (
            <button
              key={value}
              type="button"
              className={mode === value ? "active" : ""}
              aria-pressed={mode === value}
              onClick={() => onMode(value)}
            >{value === "physical" ? "视角 A · 物理目录" : "视角 B · 逻辑域"}</button>
          ))}
        </div>
        <strong title={MODE_LABELS[mode]}>度量树图</strong>
        <span className="tabular">{query.data?.total_files ?? 0} 文件 · {query.data?.total_loc ?? 0} LOC</span>
        <label>面积 <select value={areaMetric} onChange={(event) => setAreaMetric(event.target.value as TreemapMetric)}>
          {areaOptions.map((value) => <option key={value} value={value}>{metricLabels[value]}</option>)}
        </select></label>
        <label>颜色 <select value={tint} onChange={(event) => setTint(event.target.value as TreemapTint)}>
          {tintOptions.map((value) => <option key={value} value={value}>{TINT_LABELS[value]}</option>)}
        </select></label>
        {tint === "metric" && (
          <label>度量 <select value={colorMetric} onChange={(event) => setColorMetric(event.target.value as TreemapMetric)}>
            {Object.entries(metricLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select></label>
        )}
        <span className="treemap-scale" title="顺序热力色阶：低 → 高">
          低 {[0, 2, 4, 7, 10].map((v) => <i key={v} style={{ background: metricColor(v, 10, theme) }} />)} 高
        </span>
        {tint === "domain" && (
          <span className="treemap-domains" aria-label="逻辑域色板">
            {[...new Set(allFiles.map((file) => file.domain_id ?? ""))].slice(0, 8).map((id) => (
              <span key={id || "unassigned"} className="treemap-domain-chip">
                <i style={{ background: domainColors.get(id) ?? domainColor(id || null, theme) }} />
                {id || "unassigned"}
              </span>
            ))}
          </span>
        )}
        <select aria-label="键盘选择 Treemap 文件" value="" onChange={(event) => {
          const file = allFiles.find((node) => node.id === event.target.value);
          if (file) inspect(file);
        }}>
          <option value="">选择文件…</option>
          {allFiles.map((file) => <option key={file.id} value={file.id}>{file.path}</option>)}
        </select>
      </div>
      {!showMetadata && (
        <p className="treemap-note muted">
          当前快照没有逻辑域元数据（旧 physical 投影）：只能按依赖度量着色。升级 Bridge/WASM 后
          会自动带上 `domain_id` / 置信度 / 归属熵。
        </p>
      )}
      {ancestors.length > 0 && (
        <div className="treemap-crumb-bar">
          <button
            type="button"
            className="treemap-up"
            title={parentDir ? `返回上一层 (${parentDir.path})` : "返回全仓视图"}
            onClick={goUp}
          >↑ 上一层</button>
          <nav className="treemap-crumbs" aria-label="目录层级">
            <button type="button" onClick={() => setZoomDir(null)}>全仓</button>
            {ancestors.map((dir, index) => {
              const isLast = index === ancestors.length - 1;
              return (
                <span key={dir.id} className="treemap-crumb-item">
                  <span>›</span>
                  {isLast ? (
                    <strong title={dir.path}>{dir.label}</strong>
                  ) : (
                    <button type="button" title={dir.path} onClick={() => setZoomDir(dir.path)}>
                      {dir.label}
                    </button>
                  )}
                </span>
              );
            })}
          </nav>
        </div>
      )}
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
    </div>
  );
}