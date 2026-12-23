/**
 * 工作台统一骨架（ViewShell 契约）。
 *
 * 本文件包含:
 * - [`ViewShell`] —所有 13 个视图共用的唯一四区骨架：42px 画布头 + 主画布 + 按需横幅槽；
 * - [`ViewHeader`] —严格单行：左槽 `contextPath`、右槽 `summaryPill` + 最多一个 `primaryAction`，
 *   第二行仅在有 `banner` 时出现（预算/护栏/截断/降级），平时 0px；
 * - [`MetricsPopover`] —右槽核心数字胶囊与诊断指标浮层（完整专业指标、口径说明、截断详情）；
 * - [`CanvasControlIsland`] —左下角统一控制岛：缩放 `− / + / ⊡` + 分隔线 + 纯画布排版动作；
 * - [`FlowCanvasControlIsland`] —把同一个控制岛接到 ReactFlow 实例（不各写一份 Controls）；
 * - [`ViewContextPath`] / [`ViewContextChip`] —左槽纯路径与筛选态上下文（不混入主动作按钮）。
 *
 * 约束:
 * - 视图不再自带 `.business-toolbar` / `.dsm-toolbar` / `.treemap-toolbar` 之类的第二套外壳；
 * - 画布头不重复显示顶栏已经展示的英文 ID 与大标题；
 * - 横幅槽不是常驻工具栏，没有内容时不占任何高度；
 * - 浮层是 overlay，不挤压画布。
 */

import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { Panel, useReactFlow, useStore } from "@xyflow/react";
import { IconButton } from "../base/Button";

/** 影响面叠加态：画布高亮开启时由共享画布头展示状态与明确的退出开关。 */
export interface ImpactStatusValue {
  active: boolean;
  targetCount: number;
  loading?: boolean;
  error?: string | null;
  onExit(): void;
}

const ImpactStatusContext = createContext<ImpactStatusValue | null>(null);

/** 由工作台注入影响面叠加态，13 个视图共用同一状态胶囊，不各写一套。 */
export function ImpactStatusProvider({
  status,
  children,
}: {
  status: ImpactStatusValue | null;
  children: ReactNode;
}) {
  return <ImpactStatusContext.Provider value={status}>{children}</ImpactStatusContext.Provider>;
}

export interface ViewHeaderProps {
  /** 纯上下文路径 / 聚焦焦点；留空时画布头仍展示根面包屑「全局」。 */
  contextPath?: ReactNode;
  /** 右槽核心数字胶囊，通常是 `<MetricsPopover ... />`。 */
  summaryPill?: ReactNode;
  /** 右槽最多 1 个独立跨视图动作。 */
  primaryAction?: ReactNode;
  /** 按需横幅（预算/护栏/截断/降级）；缺失时高度为 0。 */
  banner?: ReactNode;
}

export interface ViewShellProps extends ViewHeaderProps {
  children?: ReactNode;
  className?: string;
  ariaLabel?: string;
  /** 语义缩放层级（仅架构视图使用），落在根节点上供 CSS 选择。 */
  dataLod?: string;
}

function hasContent(node: ReactNode): boolean {
  return node !== null && node !== undefined && node !== false && node !== "";
}

/** 所有视图唯一的画布头：固定 1 行 + 按需 banner 槽。 */
export function ViewHeader({ contextPath, summaryPill, primaryAction, banner }: ViewHeaderProps) {
  const impactStatus = useContext(ImpactStatusContext);
  const hasRight = hasContent(summaryPill) || hasContent(primaryAction);
  const impactActive = impactStatus?.active === true;
  // 状态用画布头内的紧凑胶囊承载，不额外占一行；退出是显式文字按钮。
  const impactLabel = impactStatus
    ? impactStatus.targetCount === 0
      ? "影响面高亮 · 未选震源"
      : impactStatus.loading
        ? `影响面 · ${impactStatus.targetCount} 源计算中`
        : impactStatus.error
          ? `影响面 · ${impactStatus.targetCount} 源查询失败`
          : `影响面高亮 · ${impactStatus.targetCount} 源`
    : "";
  const impactTitle = impactStatus
    ? impactStatus.targetCount === 0
      ? "影响面高亮已开启，但尚未选择震源，高亮暂未生效"
      : impactStatus.loading
        ? "影响面高亮已开启，正在计算波及范围"
        : impactStatus.error
          ? "影响面高亮已开启，但影响面查询失败"
          : "影响面高亮已开启：受影响节点保持高亮，其余节点淡化"
    : "";
  return (
    <header className="view-header">
      <div className="view-header-row">
        <div className="view-header-context">
          {hasContent(contextPath) ? contextPath : (
            <ViewContextPath items={[{ label: "全局", current: true, title: "全仓全局视图" }]} />
          )}
        </div>
        {(hasRight || impactActive) && (
          <div className="view-header-right">
            {impactActive && impactStatus && (
              <div className="impact-status-chip" role="status">
                <span className="impact-status-dot" aria-hidden="true" />
                <span className="impact-status-chip-label" title={impactTitle}>{impactLabel}</span>
                <IconButton
                  className="impact-status-exit"
                  shape="circle"
                  size="sm"
                  label="退出影响面高亮"
                  title={`${impactTitle}；点击退出影响面并清空已选震源`}
                  onClick={impactStatus.onExit}
                />
              </div>
            )}
            {hasContent(summaryPill) && <div className="view-header-summary">{summaryPill}</div>}
            {hasContent(primaryAction) && <div className="view-header-primary">{primaryAction}</div>}
          </div>
        )}
      </div>
      {hasContent(banner) && <div className="view-banner-slot">{banner}</div>}
    </header>
  );
}

/** 主视图及跨边界模式共用的唯一根骨架；模式类名只作为附加 className。 */
export function ViewShell({
  children,
  className,
  ariaLabel,
  dataLod,
  contextPath,
  summaryPill,
  primaryAction,
  banner,
}: ViewShellProps) {
  return (
    <section
      className={`view-shell${className ? ` ${className}` : ""}`}
      aria-label={ariaLabel}
      {...(dataLod ? { "data-lod": dataLod } : {})}
    >
      <ViewHeader
        contextPath={contextPath}
        summaryPill={summaryPill}
        primaryAction={primaryAction}
        banner={banner}
      />
      <div className="view-shell-body">{children}</div>
    </section>
  );
}

export interface ContextPathItem {
  label: ReactNode;
  /** 可选布局约束类（如中间层级限宽省略，优先保留末端当前路径）。 */
  className?: string;
  title?: string;
  /** 当前层：不是按钮，只显示当前位置。 */
  current?: boolean;
  /** 上级路径可点回退；主动作绝不混进路径槽。 */
  onClick?: () => void;
}

/** 纯上下文路径：分段渲染，当前层高亮；不承载跨视图主动作。 */
export function ViewContextPath({ items }: { items: readonly (ContextPathItem | string)[] }) {
  if (items.length === 0) return null;
  return (
    <nav className="view-context-path" aria-label="上下文路径">
      {items.map((raw, index) => {
        const item: ContextPathItem = typeof raw === "string" ? { label: raw } : raw;
        const current = item.current ?? item.onClick === undefined;
        const key = `${index}:${item.title ?? String(item.label)}`;
        return (
          <span className={`view-context-item${item.className ? ` ${item.className}` : ""}`} key={key}>
            {index > 0 && <span className="view-context-sep" aria-hidden="true">/</span>}
            {item.onClick && !item.current ? (
              <button
                type="button"
                className="view-context-link"
                title={item.title}
                onClick={item.onClick}
              >{item.label}</button>
            ) : (
              <span
                className={`view-context-label${current ? " is-current" : ""}`}
                title={item.title}
                aria-current={current ? "page" : undefined}
              >{item.label}</span>
            )}
          </span>
        );
      })}
    </nav>
  );
}

/** 左槽里的筛选上下文（路径前缀、焦点表等）：值是纯文本，× 只清筛选，不是主动作。 */
export function ViewContextChip({
  label,
  value,
  clearLabel,
  onClear,
}: {
  label: string;
  value: string;
  clearLabel: string;
  onClear(): void;
}) {
  return (
    <span className="view-context-chip" title={`${label} ${value}`}>
      <span className="view-context-chip-label">{label}</span>
      <code>{value}</code>
      <button
        type="button"
        className="view-context-clear"
        aria-label={clearLabel}
        title={clearLabel}
        onClick={onClear}
      >×</button>
    </span>
  );
}

export interface MetricItem {
  label: string;
  value: ReactNode;
  hint?: string;
  tone?: "default" | "good" | "warn" | "risk" | "muted";
}

export interface MetricsPopoverProps {
  /** 胶囊里最多 2–3 个核心数字。 */
  summary: ReactNode;
  metrics?: readonly MetricItem[];
  /** 诊断明细之后的补充说明/低频诊断动作（例如截断口径、下一循环）。 */
  children?: ReactNode;
  title?: string;
  /** 仅测试与静态展示用；默认收起。 */
  defaultOpen?: boolean;
}

/** 右槽摘要胶囊 + 诊断指标浮层。完整指标只在打开时渲染，不挤占画布高度。 */
export function MetricsPopover({
  summary,
  metrics = [],
  children,
  title = "诊断指标",
  defaultOpen = false,
}: MetricsPopoverProps) {
  const [open, setOpen] = useState(defaultOpen);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!(event.target instanceof Node)) return;
      if (!rootRef.current?.contains(event.target)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  return (
    <div className={`metrics-popover${open ? " open" : ""}`} ref={rootRef}>
      <button
        type="button"
        className="metrics-pill"
        aria-haspopup="dialog"
        aria-expanded={open}
        title={`${title}（点击展开完整口径）`}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="metrics-pill-values tabular">{summary}</span>
        <span className="metrics-pill-caret" aria-hidden="true">▾</span>
      </button>
      {open && (
        <div className="metrics-panel" role="dialog" aria-label={title}>
          <div className="metrics-panel-head">
            <strong>{title}</strong>
            <IconButton
              className="metrics-panel-close"
              label="关闭诊断指标"
              onClick={() => setOpen(false)}
            />
          </div>
          {metrics.length > 0 && (
            <div className="metrics-list">
              {metrics.map((metric, index) => (
                <div
                  className={`metrics-row tone-${metric.tone ?? "default"}`}
                  key={`${metric.label}:${index}`}
                >
                  <span className="metrics-row-label">{metric.label}</span>
                  <strong className="metrics-row-value tabular">{metric.value}</strong>
                  {metric.hint && <small className="metrics-row-hint">{metric.hint}</small>}
                </div>
              ))}
            </div>
          )}
          {hasContent(children) && <div className="metrics-extra">{children}</div>}
        </div>
      )}
    </div>
  );
}

export interface CanvasControlIslandProps {
  onZoomIn?: () => void;
  onZoomOut?: () => void;
  /** 是否显示缩放 −/数值/+ 组（默认 true；路径追踪只保留适配按钮）。 */
  showZoom?: boolean;
  /** 缩放中值/格子尺寸等纯显示文本。 */
  zoomLabel?: ReactNode;
  /** 是否显示内置适配按钮（默认 true）。 */
  showFit?: boolean;
  onFit?: () => void;
  fitLabel?: ReactNode;
  fitTitle?: string;
  /** 架构图的分层方向（TB ↓ / LR →）；其它视图不传。 */
  direction?: "DOWN" | "RIGHT";
  onToggleDirection?: () => void;
  /** 画布排版重置/适配动作；纯画布语义，不放业务动作。 */
  onReset?: () => void;
  canReset?: boolean;
  resetLabel?: string;
  /** 额外纯画布动作（谨慎使用，保持控制岛单一职责）。 */
  children?: ReactNode;
  className?: string;
}

/** 左下角画布控制岛：所有视图共用同一个 DOM 与样式，不再各自手写缩放条。 */
export function CanvasControlIsland({
  onZoomIn,
  onZoomOut,
  showZoom = true,
  zoomLabel,
  showFit = true,
  onFit,
  fitLabel = "⊡",
  fitTitle = "适配视图 (Fit)",
  direction,
  onToggleDirection,
  onReset,
  canReset = true,
  resetLabel = "重置布局",
  children,
  className,
}: CanvasControlIslandProps) {
  return (
    <div className={`canvas-control-island${className ? ` ${className}` : ""}`} role="group" aria-label="画布控制">
      {showZoom && (
        <>
          <button
            type="button"
            className="canvas-control-button"
            aria-label="缩小"
            title="缩小"
            disabled={!onZoomOut}
            onClick={onZoomOut}
          >−</button>
          {zoomLabel !== undefined && <span className="canvas-zoom-value tabular">{zoomLabel}</span>}
          <button
            type="button"
            className="canvas-control-button"
            aria-label="放大"
            title="放大"
            disabled={!onZoomIn}
            onClick={onZoomIn}
          >+</button>
        </>
      )}
      {showFit && (
        <button
          type="button"
          className="canvas-control-button"
          aria-label={fitTitle}
          title={fitTitle}
          disabled={!onFit}
          onClick={onFit}
        >{fitLabel}</button>
      )}
      {(showZoom || showFit) && (onToggleDirection || onReset || hasContent(children)) && (
        <span className="canvas-control-divider" aria-hidden="true" />
      )}
      {onToggleDirection && (
        <button
          type="button"
          className="canvas-control-button canvas-control-direction"
          title="切换分层方向（TB ↓ / LR →）"
          onClick={onToggleDirection}
        >{direction === "RIGHT" ? "LR →" : "TB ↓"}</button>
      )}
      {onReset && (
        <button
          type="button"
          className="canvas-control-reset"
          disabled={!canReset}
          onClick={onReset}
        >{resetLabel}</button>
      )}
      {children}
    </div>
  );
}

export interface FlowCanvasControlIslandProps {
  showZoom?: boolean;
  canReset?: boolean;
  onReset?: () => void;
  direction?: "DOWN" | "RIGHT";
  onToggleDirection?: () => void;
  showFit?: boolean;
  fitLabel?: ReactNode;
  fitTitle?: string;
  /** 适配视图的 padding；不同画布可用同一默认值。 */
  fitPadding?: number;
  /** 覆盖内置 fitView（例如需要同时重置焦点控制器）。 */
  onFit?: () => void;
  resetLabel?: string;
}

/**
 * ReactFlow 内的控制岛适配器：通过同一个 `CanvasControlIsland` 调用实例的 zoomIn/zoomOut/fitView，
 * 视图只负责提供 reset/direction 这两个可控语义，不再各放一份 `<Controls />`。
 */
export function FlowCanvasControlIsland({
  showZoom = true,
  canReset = true,
  onReset,
  direction,
  onToggleDirection,
  showFit = true,
  fitLabel,
  fitTitle,
  fitPadding = 0.12,
  onFit,
  resetLabel,
}: FlowCanvasControlIslandProps) {
  const { zoomIn, zoomOut, fitView } = useReactFlow();
  const zoom = useStore((state) => state.transform[2]);
  const fit = onFit ?? (() => {
    void fitView({ padding: fitPadding, duration: 0 });
  });
  return (
    <Panel position="bottom-left" className="view-flow-control-panel">
      <CanvasControlIsland
        onZoomIn={() => { void zoomIn({ duration: 0 }); }}
        onZoomOut={() => { void zoomOut({ duration: 0 }); }}
        showZoom={showZoom}
        zoomLabel={`${Math.round(zoom * 100)}%`}
        showFit={showFit}
        onFit={fit}
        {...(fitLabel !== undefined ? { fitLabel } : {})}
        {...(fitTitle !== undefined ? { fitTitle } : {})}
        {...(direction !== undefined ? { direction } : {})}
        {...(onToggleDirection ? { onToggleDirection } : {})}
        {...(onReset ? { onReset } : {})}
        canReset={canReset}
        {...(resetLabel !== undefined ? { resetLabel } : {})}
      />
    </Panel>
  );
}
