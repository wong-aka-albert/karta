/**
 * 画布只读图例：右上角唯一的「? 图例」角标。
 *
 * 本文件包含:
 * - [`LegendItem`] / [`CanvasLegend`] —线型/色阶/域色板等说明统一收进可折叠浮层；
 *   Treemap 等需要自定义色阶的视图通过 `children` 复用同一个角标，不另做顶部色条。
 *
 * 约束:
 * - 纯展示：条目用 `<li>`，没有可点按的假按钮；
 * - 默认收起；由各视图自己的 `position: relative` 画布容器承载；
 * - 默认定位右上角，把右下角让给缩略图导航，避免图例展开后压住导航。
 */

import { useState, type ReactNode } from "react";

export interface LegendItem {
  swatch: "solid" | "dashed" | "cycle" | "diamond" | "hollow" | "text";
  color?: string;
  symbol?: string;
  label: string;
}

interface Props {
  items: readonly LegendItem[];
  defaultOpen?: boolean;
  title?: string;
  /**
   * 定位：默认右上角（右下角留给缩略图导航，不再互相压叠）。
   * `below-header` 给需要避开粘性表头的画布。
   */
  placement?: "top-right" | "below-header";
  /** 色阶、域色板等自定义图例内容，与条目共用同一个浮层。 */
  children?: ReactNode;
}

export function CanvasLegend({
  items,
  defaultOpen = false,
  title = "图例",
  placement = "top-right",
  children,
}: Props) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div className={`canvas-legend${placement === "below-header" ? " below-header" : ""}`}>
      <button
        type="button"
        className={`canvas-legend-toggle${open ? " open" : ""}`}
        aria-expanded={open}
        title={title}
        onClick={() => setOpen((value) => !value)}
      >? 图例</button>
      {open && (
        <div className="canvas-legend-panel" role="note" aria-label={title}>
          <ul className="canvas-legend-list">
            {items.map((item) => (
              <li key={`${item.swatch}:${item.label}`}>
                <span
                  className={`legend-swatch ${item.swatch}`}
                  aria-hidden="true"
                  {...(item.color ? { style: { color: item.color } } : {})}
                >{item.swatch === "text" || item.swatch === "cycle" || item.swatch === "diamond" || item.swatch === "hollow"
                  ? (item.symbol ?? defaultSymbol(item.swatch))
                  : ""}</span>
                <span className="legend-label">{item.label}</span>
              </li>
            ))}
          </ul>
          {children && <div className="canvas-legend-extra">{children}</div>}
        </div>
      )}
    </div>
  );
}

function defaultSymbol(swatch: LegendItem["swatch"]): string {
  switch (swatch) {
    case "cycle": return "↺";
    case "diamond": return "◆";
    case "hollow": return "△";
    case "text": return "·";
    default: return "";
  }
}