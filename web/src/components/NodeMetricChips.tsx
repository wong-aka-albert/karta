/**
 * 卡片底部统一度量：极简文件 / 代码行线稿图标 + 紧凑数字。
 *
 * 口径：
 * - 展示值用 [`formatCompactCount`] 保持单行紧凑；悬停 `title` 给出精确千分位；
 * - 容器与数字统一 `tabular`，供分层架构、业务域边界与领域类型卡片共用；
 * - 额外徽章（泄露、越界、循环等）作为 `children` 接在同一行，由调用方决定是否换行。
 */

import type { ReactNode } from "react";
import { formatCompactCount } from "./ui";

/** 千分位精确值：只用于 tooltip 与右栏明细，不改变卡片上的紧凑显示。 */
export function formatExactCount(value: number): string {
  if (!Number.isFinite(value)) return "0";
  const rounded = Math.round(value);
  return String(rounded).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** 极简文件线稿图标（与旧 ArchView 的卡片图标逐笔一致）。 */
export function NodeMetricFileIcon() {
  return (
    <svg className="arch-metric-icon" width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
      <path d="M2.75 1.5h4.1l2.4 2.4v6.6h-6.5z" stroke="currentColor" strokeWidth="1" strokeLinejoin="round" />
      <path d="M6.85 1.5v2.4h2.4" stroke="currentColor" strokeWidth="1" strokeLinejoin="round" />
    </svg>
  );
}

/** 极简代码行线稿图标。 */
export function NodeMetricLinesIcon() {
  return (
    <svg className="arch-metric-icon" width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
      <path d="M2 2.75h1.6M5.2 2.75H10M2 6h1.6M5.2 6H10M2 9.25h1.6M5.2 9.25H10" stroke="currentColor" strokeWidth="1" strokeLinecap="round" />
    </svg>
  );
}

export interface NodeMetricChipsProps {
  /** 文件数；省略时不渲染文件指标（供仅复用容器样式的调用方使用）。 */
  files?: number | undefined;
  /** 精确 LOC；展示时压缩为 66.0k，悬停给出千分位精确值。 */
  loc?: number | undefined;
  /** 文件指标悬停文案；缺省为「25 个文件」。 */
  filesTitle?: string | undefined;
  /** 代码行指标悬停文案；缺省为「27,509 行代码」。 */
  locTitle?: string | undefined;
  className?: string | undefined;
  /** 接在核心指标之后的附加徽章。 */
  children?: ReactNode;
  /** 右对齐的附尾指标（例如分层架构的 Martin 不稳定性 I）。 */
  trailing?: ReactNode;
}

export function NodeMetricChips({
  files,
  loc,
  filesTitle,
  locTitle,
  className,
  children,
  trailing,
}: NodeMetricChipsProps) {
  const classes = `node-metric-chips tabular${className ? ` ${className}` : ""}`;
  const hasFiles = files !== undefined && Number.isFinite(files);
  const hasLoc = loc !== undefined && Number.isFinite(loc);
  return (
    <div className={classes}>
      {hasFiles && (
        <span
          className="metric-item node-metric-chip"
          title={filesTitle ?? `${formatExactCount(files)} 个文件`}
        >
          <NodeMetricFileIcon />
          {formatCompactCount(files)}
        </span>
      )}
      {hasFiles && hasLoc && <span className="metric-separator" aria-hidden="true">·</span>}
      {hasLoc && (
        <span
          className="metric-item node-metric-chip"
          title={locTitle ?? `${formatExactCount(loc)} 行代码`}
        >
          <NodeMetricLinesIcon />
          {formatCompactCount(loc)}
        </span>
      )}
      {children}
      {trailing}
    </div>
  );
}
