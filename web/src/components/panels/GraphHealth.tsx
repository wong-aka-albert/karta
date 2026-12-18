/**
 * 左栏「图健康」面板：合并索引过期提示与 Audit 诊断（位置精度/未解析/孤立符号/语言覆盖缺口）。
 *
 * 信息层级（按左栏宽度 220–420px 设计）：
 * 1. 过期提示默认只占 1 行：`⚠ N 文件已变动 [复制命令] [详情 ▾]`，样本/说明/忽略动作收进详情；
 * 2. 解析体检：紧凑三项指标 + 单列语言覆盖进度行；
 * 3. 单行三等分分类 Tab（`边 / 未解 / 孤立`），诊断条目统一为「加粗路径:行 + 单行灰字原因」两行；
 * 4. 整栏只由外层 `.sidebar-scroll` 滚动，面板内部无第二滚动条。
 *
 * 本文件包含:
 * - [`GraphHealthPanel`] —只读诊断内容，全部来自 `client.audit()` 与 stale 元数据；
 * - [`coverageGapCount`] —语言覆盖缺口计数纯函数（0 提取语言数）；
 * - [`healthTone`] —Activity Bar 角标圆点状态判据（健康 / 提醒 / 风险），供 LeftSidebar 与单测共用。
 *
 * 约束:
 * - 只读：唯一动作是复制 `karta index .` 命令与忽略本次提醒；不写磁盘、不触发重建；
 * - 面板不占画布高度；只有左栏切到「图健康」时才按需读取 Audit；
 * - 不堆叠旧 Audit 横条：原 `.overlay-summary-bar` / AuditPanel 入口在这里统一承载。
 */

import { useState } from "react";
import type { AuditOverlay, AuditSymbol } from "../../api/types";
import { fileName, formatCompactCount, kindIcon, type InspectorNode } from "../../shared/ui";

interface StaleInfo {
  changed: number;
  removed: number;
  sample: string[];
}

export interface GraphHealthPanelProps {
  data: AuditOverlay | null;
  loading: boolean;
  error: string | null;
  stale: StaleInfo | null;
  onDismissStale(): void;
  onNode?(node: InspectorNode): void;
  onSource?(file: string, line: number): void;
  /** 仅测试/静态展示用：过期详情默认收起，传 true 可静态验证展开态。 */
  defaultStaleExpanded?: boolean;
}

type HealthTab = "issues" | "unresolved" | "isolated";

/** 语言覆盖缺口：一条语言都没有被提取出来（coverage.extracted === 0）。 */
export function coverageGapCount(data: AuditOverlay | null): number {
  if (!data) return 0;
  return Object.values(data.coverage).filter((coverage) => coverage.extracted === 0).length;
}

/** 状态色：stale 或审计问题为风险，未解析/孤立/覆盖缺口为提醒。 */
export function healthTone(
  stale: StaleInfo | null,
  data: AuditOverlay | null,
  loading: boolean,
  error: string | null,
): "healthy" | "warn" | "risk" {
  if (error) return "risk";
  if (stale && stale.changed + stale.removed > 0) return "risk";
  if (data && (data.audit.issues.length > 0 || data.warnings.length > 0)) return "risk";
  if (data && (data.unresolved.length > 0 || data.isolated_symbols.length > 0 || coverageGapCount(data) > 0)) {
    return "warn";
  }
  return loading ? "warn" : "healthy";
}

function symbolToNode(symbol: AuditSymbol): InspectorNode {
  return {
    id: symbol.id,
    label: symbol.label,
    kind: symbol.kind,
    file: symbol.file,
    line: symbol.line,
    end_line: symbol.line,
  };
}

export function GraphHealthPanel({
  data,
  loading,
  error,
  stale,
  onDismissStale,
  onNode,
  onSource,
  defaultStaleExpanded,
}: GraphHealthPanelProps) {
  const [tab, setTab] = useState<HealthTab>("unresolved");
  /** 过期详情默认收起：保证顶部只占 1 行，不把诊断区顶出首屏。 */
  const [staleExpanded, setStaleExpanded] = useState(defaultStaleExpanded === true);
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const coverages = data
    ? Object.entries(data.coverage).sort(([leftName, left], [rightName, right]) => (
      Number(left.extracted > 0) - Number(right.extracted > 0)
      || (leftName < rightName ? -1 : leftName > rightName ? 1 : 0)
    ))
    : [];
  const gaps = coverageGapCount(data);
  const staleTotal = stale ? stale.changed + stale.removed : 0;

  const copyIndexCommand = () => {
    const command = "karta index .";
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard) {
      setCopyError(true);
      setStaleExpanded(true);
      return;
    }
    void clipboard.writeText(command).then(
      () => { setCopied(true); setCopyError(false); },
      () => {
        setCopyError(true);
        setStaleExpanded(true);
      },
    );
  };

  return (
    <div className="graph-health-content">
      {stale && (
        <section className="health-section health-stale" aria-label="索引新鲜度">
          <div className="health-stale-bar">
            <span className="health-stale-icon" aria-hidden="true">⚠</span>
            <strong
              className="health-stale-count tabular"
              title="索引与当前工作区存在差异；展开详情查看修改/删除统计与样本"
            >{staleTotal} 文件已变动</strong>
            <button
              type="button"
              className="stale-bar-button"
              title="复制刷新索引命令到剪贴板（只读：不自动写盘或重建）"
              onClick={copyIndexCommand}
            >{copied ? "已复制" : "复制命令"}</button>
            <button
              type="button"
              className="stale-bar-button stale-details-toggle"
              aria-expanded={staleExpanded}
              aria-controls="health-stale-details"
              onClick={() => setStaleExpanded((value) => !value)}
            >详情 {staleExpanded ? "▴" : "▾"}</button>
          </div>
          {staleExpanded && (
            <div className="stale-details" id="health-stale-details">
              <div className="stale-stats tabular">
                修改 {stale.changed} 个文件 · 删除 {stale.removed} 个文件
              </div>
              {stale.sample.length > 0 && (
                <ul className="stale-sample">
                  {stale.sample.slice(0, 8).map((path) => (
                    <li key={path} title={path}>{path}</li>
                  ))}
                </ul>
              )}
              <div className="stale-command"><code>karta index .</code></div>
              <p className="stale-hint">工作台只读，不会自行写盘；在终端执行上面的命令刷新索引后重新载入页面即可。</p>
              {copyError && <p className="stale-hint error">复制失败，请手动在终端执行上面的命令。</p>}
              <div className="stale-actions">
                <button type="button" onClick={onDismissStale}>忽略本次提醒</button>
              </div>
            </div>
          )}
        </section>
      )}

      <section className="health-section health-audit" aria-label="图健康诊断">
        {loading && <div className="health-loading"><span className="spinner" />正在核对图健康…</div>}
        {error && <div className="source-error">图健康读取失败：{error}</div>}
        {!loading && !error && !data && <p className="stale-hint">打开此面板后按需读取 Audit，不常驻后台任务。</p>}
        {data && (
          <>
            <div className="audit-metrics tabular">
              <span><em>核对边</em><strong>{data.audit.checked}</strong></span>
              <span>
                <em>位置精度</em>
                <strong>{data.audit.checked ? `${(data.audit.located / data.audit.checked * 100).toFixed(1)}%` : "—"}</strong>
              </span>
              <span>
                <em>身份解释</em>
                <strong>{data.audit.checked ? `${(data.audit.explained / data.audit.checked * 100).toFixed(1)}%` : "—"}</strong>
              </span>
            </div>
            {!data.source_available && (
              <div className="wasm-note">当前产物不含可读源码根；精度项留空，图内诊断仍完整。</div>
            )}
            <div className="coverage-head">
              <span>语言覆盖</span>
              {gaps > 0 && <span className="coverage-gap tabular">{gaps} 个缺口</span>}
            </div>
            <div className="coverage-list" role="list" aria-label="语言覆盖">
              {coverages.map(([language, coverage]) => (
                <div
                  className={coverage.extracted === 0 ? "coverage-row uncovered" : "coverage-row"}
                  key={language}
                  role="listitem"
                  title={`${language}：已提取 ${coverage.extracted} / ${coverage.files} 个文件`}
                >
                  <span className="coverage-lang">{language}</span>
                  <span className="coverage-bar" aria-hidden="true">
                    <i style={{ width: `${coverage.files ? Math.min(100, coverage.extracted / coverage.files * 100) : 0}%` }} />
                  </span>
                  <span className="coverage-count tabular">{coverage.extracted}/{coverage.files}</span>
                </div>
              ))}
            </div>
            <div className="health-tabs" role="tablist" aria-label="图健康问题分类">
              <button
                type="button"
                role="tab"
                aria-selected={tab === "issues"}
                className={tab === "issues" ? "active" : ""}
                title={`边问题 ${data.audit.issues.length}`}
                onClick={() => setTab("issues")}
              >边 <b className="tabular">{formatCompactCount(data.audit.issues.length)}</b></button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === "unresolved"}
                className={tab === "unresolved" ? "active" : ""}
                title={`未解析引用 ${data.unresolved.length}`}
                onClick={() => setTab("unresolved")}
              >未解 <b className="tabular">{formatCompactCount(data.unresolved.length)}</b></button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === "isolated"}
                className={tab === "isolated" ? "active" : ""}
                title={`孤立符号 ${data.isolated_symbols.length}`}
                onClick={() => setTab("isolated")}
              >孤立 <b className="tabular">{formatCompactCount(data.isolated_symbols.length)}</b></button>
            </div>
            {tab === "issues" && (
              <div className="diagnostic-list health-diagnostic-list">
                {data.audit.issues.slice(0, 100).map((issue, index) => (
                  <button
                    key={`${issue.src}-${issue.dst}-${index}`}
                    type="button"
                    disabled={!onSource}
                    title={`${issue.src} → ${issue.dst} · ${issue.reason}`}
                    onClick={() => onSource?.(issue.file, issue.line)}
                  >
                    <strong className="diagnostic-path tabular" title={`${issue.file}:${issue.line}`}>{fileName(issue.file)}:{issue.line}</strong>
                    <span className="diagnostic-reason">{issue.reason}</span>
                  </button>
                ))}
                {data.audit.issues.length === 0 && <span className="diagnostic-empty">没有发现位置/身份审计问题。</span>}
              </div>
            )}
            {tab === "unresolved" && (
              <div className="diagnostic-list health-diagnostic-list">
                {data.unresolved.slice(0, 100).map((ref, index) => (
                  <button
                    key={`${ref.src}-${ref.file}-${ref.line}-${index}`}
                    type="button"
                    disabled={!onSource}
                    title={`${ref.file}:${ref.line} · ${ref.name} · ${ref.relation}`}
                    onClick={() => onSource?.(ref.file, ref.line)}
                  >
                    <strong className="diagnostic-path tabular" title={`${ref.file}:${ref.line}`}>{fileName(ref.file)}:{ref.line}</strong>
                    <span className="diagnostic-reason">{ref.name} · {ref.relation}</span>
                  </button>
                ))}
                {data.unresolved.length === 0 && <span className="diagnostic-empty">没有未解析引用。</span>}
              </div>
            )}
            {tab === "isolated" && (
              <div className="diagnostic-list health-diagnostic-list">
                {data.isolated_symbols.slice(0, 100).map((symbol) => (
                  <button
                    key={symbol.id}
                    type="button"
                    disabled={!onNode}
                    title={`${symbol.file}:${symbol.line} · ${symbol.label}`}
                    onClick={() => onNode?.(symbolToNode(symbol))}
                  >
                    <strong className="diagnostic-path tabular" title={`${symbol.file}:${symbol.line}`}>{fileName(symbol.file)}:{symbol.line}</strong>
                    <span className="diagnostic-reason">{kindIcon(symbol.kind)} {symbol.label}</span>
                  </button>
                ))}
                {data.isolated_symbols.length === 0 && <span className="diagnostic-empty">没有孤立符号。</span>}
              </div>
            )}
          </>
        )}
      </section>
    </div>
  );
}
