import type { CSSProperties } from "react";
import {
  DEPENDENCY_TOOLTIP_WIDTH,
  estimateDependencyTooltipHeight,
  placeDependencyTooltip,
  type DependencyEdgeTooltipData,
  type DependencyTooltipPlacementOptions,
  type TooltipRect,
} from "./dependencyInsight";

export interface DependencyEdgeTooltipProps {
  data: DependencyEdgeTooltipData;
  pointerX: number;
  pointerY: number;
  /** 悬停目标自身（边/端点节点）的屏幕矩形：tooltip 不得遮挡正在看的对象。 */
  avoid?: readonly TooltipRect[];
}

/** 读取画布及画布内固定浮件的当前屏幕矩形；SSR 或未挂载时退化为纯视口。 */
export function readDependencyTooltipObstacles(): DependencyTooltipPlacementOptions {
  if (typeof document === "undefined") return {};
  const rectOf = (element: Element): TooltipRect => {
    const rect = element.getBoundingClientRect();
    return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom };
  };
  const flow = document.querySelector(".react-flow");
  const bounds = flow ? rectOf(flow) : undefined;
  const avoid = Array.from(
    document.querySelectorAll(".react-flow__minimap, .canvas-control-island, .canvas-legend"),
  ).map(rectOf).filter((rect) => rect.right > rect.left && rect.bottom > rect.top);
  return { ...(bounds ? { bounds } : {}), ...(avoid.length > 0 ? { avoid } : {}) };
}

/** 画布依赖边悬停卡片（§5.4）：只读展示事实与定性提示，不接管任何点击。 */
export function DependencyEdgeTooltip({
  data,
  pointerX,
  pointerY,
  avoid = [],
}: DependencyEdgeTooltipProps) {
  const viewportWidth = typeof window === "undefined" ? 1280 : window.innerWidth;
  const viewportHeight = typeof window === "undefined" ? 800 : window.innerHeight;
  const height = estimateDependencyTooltipHeight(data);
  const obstacles = readDependencyTooltipObstacles();
  const allAvoid = [...(obstacles.avoid ?? []), ...avoid];
  const position = placeDependencyTooltip(
    pointerX,
    pointerY,
    viewportWidth,
    viewportHeight,
    height,
    { ...obstacles, ...(allAvoid.length > 0 ? { avoid: allAvoid } : {}) },
  );
  const style: CSSProperties = {
    left: position.left,
    top: position.top,
    width: DEPENDENCY_TOOLTIP_WIDTH,
  };
  return (
    <div className="dependency-tooltip" role="tooltip" style={style}>
      <div className="dependency-tooltip-head">
        <span className="dependency-tooltip-direction" title={`${data.srcTitle} → ${data.dstTitle}`}>
          {data.src} <span aria-hidden="true">→</span> {data.dst}
        </span>
        <span className="dependency-tooltip-badges">
          {data.state && (
            <span className={`dependency-tooltip-state tone-${data.state.tone}`} title={data.state.title}>
              {data.state.label}
            </span>
          )}
          {data.cycle && (
            <span className="dependency-tooltip-cycle" title={data.cycle.title}>↺ 域间循环 #{data.cycle.index}</span>
          )}
          {data.showConfidence !== false && (
            <span className={`dependency-tooltip-confidence ${data.highConfidence ? "high" : "inferred"}`}>
              {data.highConfidence ? "高置信" : "推断"}
            </span>
          )}
        </span>
      </div>
      <div className="dependency-tooltip-summary tabular">
        涉及 {data.groups} 组文件 · 共 {data.references} 处引用
      </div>
      {data.relations.length > 0 && (
        <>
          <div className="dependency-tooltip-section-title">关系构成</div>
          <div className="dependency-tooltip-relations">
            {data.relations.map((item) => (
              <div
                key={item.relation}
                className="dependency-tooltip-relation"
                title={item.hint}
              >
                <span className="dependency-tooltip-relation-label">{item.label}</span>
                <span className="dependency-tooltip-relation-count tabular">{item.count}</span>
              </div>
            ))}
          </div>
        </>
      )}
      {data.hint && (
        <div className={`dependency-tooltip-hint tone-${data.hint.tone}`}>
          <span aria-hidden="true">ⓘ</span>
          <span>{data.hint.text}</span>
        </div>
      )}
      <div className="dependency-tooltip-foot">点击在右侧查看源码明细</div>
    </div>
  );
}
