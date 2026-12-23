/**
 * 左栏「影响面」面板（Activity Bar 第 2 项）。
 *
 * 首屏从上到下固定：
 * 1. Diff 基线分段控件（未暂存 / 相对 HEAD / commit 区间）+ 震源动作行（取 / 清成对放在一起）；
 * 2. 波及深度（d1 / d2 / d3）；
 * 3. 汇总计数行（含默认折叠成 1 行的「▸ 已选 N 个震源」）；
 * 4. 受影响文件紧凑单行列表（短文件名 + 右对齐 `d1 · 9`），其下才是波及节点。
 *
 * 本文件包含:
 * - [`ImpactPanel`] —左列表 → 右源码主从动线中的左侧列表；
 * - [`impactFileName`] / [`impactFileDepth`] —受影响文件列表的展示口径纯函数。
 *
 * 约束:
 * - 震源胶囊墙默认收起，绝不平铺挤走首屏核心控件；外层左栏 `.sidebar-scroll` 是唯一滚动容器；
 * - 不再渲染内层重复标题与关闭按钮（外层左栏标题与 `×` 已负责）；
 * - 只读：震源 / 波及结果全部来自真实 `impact` 与 `git diff` 查询，分组节点在输入层与 App 层双重拦截。
 */

import { useEffect, useState } from "react";
import type { DataClient, GitDiffBaseline, GitDiffQuery, ImpactOverlay, SymbolHit } from "../../api/types";
import { Button } from "../base/Button";
import { fileName, kindIcon, type InspectorNode } from "../../shared/ui";

interface Props {
  client: DataClient;
  data: ImpactOverlay | null;
  loading: boolean;
  error: string | null;
  targets: string[];
  depth: number;
  onDepth(depth: number): void;
  /** 按当前选中的 diff 基线取震源（未暂存 / 相对 HEAD / commit 区间）。 */
  onUseDiff(request?: GitDiffQuery): void;
  /** 手动追加震源（符号 / 表 / 文件 ID）。 */
  onAddTarget?(id: string): void;
  /** 移除一个已选震源。 */
  onRemoveTarget?(id: string): void;
  /** 清空全部已选震源（不关闭影响面高亮）。 */
  onClearTargets?(): void;
  /** 取 diff 期间的忙碌态与结果提示（由 App 管理异步请求）。 */
  diffLoading?: boolean;
  diffError?: string | null;
  diffNote?: string | null;
  /** 仅测试/静态展示用：默认折叠的震源编辑区初始即展开；生产调用不传。 */
  defaultTargetsOpen?: boolean;
  onNode(node: InspectorNode): void;
  onSource(file: string, line: number): void;
}

const BASELINE_OPTIONS: ReadonlyArray<{ value: GitDiffBaseline; label: string; title: string }> = [
  { value: "unstaged", label: "未暂存", title: "git diff：工作区相对暂存区的未暂存改动" },
  { value: "head", label: "相对 HEAD", title: "git diff HEAD：工作区相对最新提交的全部改动" },
  { value: "range", label: "commit 区间", title: "commit 区间 base..head：两个提交区间内的改动" },
];

/** 兼容本组件旧导出；实现统一复用 `ui.fileName`。 */
export const impactFileName = fileName;

/** 受影响文件的波及深度：取该文件内命中节点的最小深度；无节点时返回 null。 */
export function impactFileDepth(data: ImpactOverlay, file: string): number | null {
  const target = file.replace(/^file:/, "");
  let depth: number | null = null;
  for (const node of data.nodes) {
    if (node.file.replace(/^file:/, "") !== target) continue;
    if (depth === null || node.depth < depth) depth = node.depth;
  }
  return depth;
}

export function ImpactPanel(props: Props) {
  const { data } = props;
  const [baseline, setBaseline] = useState<GitDiffBaseline>("unstaged");
  const [base, setBase] = useState("HEAD~1");
  const [head, setHead] = useState("HEAD");
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SymbolHit[]>([]);
  const [searching, setSearching] = useState(false);
  /** 震源列表默认折叠成 1 行；点击 `▸ 已选 N 个震源` 才展开编辑。 */
  const [targetsOpen, setTargetsOpen] = useState(props.defaultTargetsOpen === true);
  useEffect(() => {
    const needle = query.trim();
    if (!targetsOpen || needle.length === 0 || !props.onAddTarget) {
      setHits([]);
      setSearching(false);
      return;
    }
    let active = true;
    setSearching(true);
    const timer = window.setTimeout(() => {
      void props.client.search(needle, undefined, 8).then((result) => {
        if (!active) return;
        setHits(result.hits);
        setSearching(false);
      }).catch(() => {
        if (!active) return;
        setHits([]);
        setSearching(false);
      });
    }, 160);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [props.client, props.onAddTarget, query, targetsOpen]);
  const rangeValid = base.trim().length > 0 && head.trim().length > 0;
  const canClear = props.targets.length > 0
    && (props.onClearTargets !== undefined || props.onRemoveTarget !== undefined);
  const runDiff = () => {
    if (props.diffLoading === true) return;
    if (baseline === "range") {
      if (!rangeValid) return;
      props.onUseDiff({ baseline, base: base.trim(), head: head.trim() });
      return;
    }
    props.onUseDiff({ baseline });
  };
  const clearTargets = () => {
    if (!canClear) return;
    if (props.onClearTargets) {
      props.onClearTargets();
      return;
    }
    for (const target of props.targets) props.onRemoveTarget?.(target);
  };
  const summary = data
    ? `${data.nodes.length} 节点 · ${data.files.length} 文件${data.truncated ? " · 已截断" : ""}`
    : props.loading === true
      ? "计算中…"
      : "尚无波及结果";

  return (
    <div className="impact-panel" aria-label="影响面">
      <section className="impact-baseline-block" aria-label="diff 基线">
        <div className="impact-field-label">Diff 基线</div>
        <div className="segmented-control impact-baseline" role="group" aria-label="git diff 基线">
          {BASELINE_OPTIONS.map((option) => (
            <button
              key={option.value}
              type="button"
              className={baseline === option.value ? "active" : ""}
              aria-pressed={baseline === option.value}
              title={option.title}
              onClick={() => setBaseline(option.value)}
            >{option.label}</button>
          ))}
        </div>
        {baseline === "range" && (
          <div className="impact-range-inputs">
            <label className="impact-range-field">
              <span>base</span>
              <input
                className="filter-input"
                placeholder="如 HEAD~1"
                value={base}
                onChange={(event) => setBase(event.target.value)}
              />
            </label>
            <span className="impact-range-sep" aria-hidden="true">..</span>
            <label className="impact-range-field">
              <span>head</span>
              <input
                className="filter-input"
                placeholder="如 HEAD"
                value={head}
                onChange={(event) => setHead(event.target.value)}
              />
            </label>
          </div>
        )}
        <div className="impact-source-actions">
          <Button
            variant="primary"
            size="sm"
            className="impact-diff-run"
            disabled={props.diffLoading === true || (baseline === "range" && !rangeValid)}
            title="把当前 diff 基线改动的文件作为震源"
            onClick={runDiff}
          >{props.diffLoading === true ? "读取 diff…" : "按 diff 取震源"}</Button>
          <Button
            variant="secondary"
            size="sm"
            className="impact-selected-clear"
            disabled={!canClear}
            title="清空已选震源（影响面高亮仍会保持开启，可用顶部状态胶囊 × 关闭）"
            onClick={clearTargets}
          >清空震源</Button>
        </div>
        {props.diffError && <div className="source-error">git diff 失败：{props.diffError}</div>}
        {props.diffNote && <div className="impact-diff-note" role="status">{props.diffNote}</div>}
      </section>

      <div className="impact-depth-row">
        <span className="impact-field-label">波及深度</span>
        <div className="blast-depth-group tabular" role="group" aria-label="影响面波及深度">
          {[1, 2, 3].map((depth) => (
            <button
              key={depth}
              type="button"
              className={props.depth === depth ? "selected" : ""}
              aria-pressed={props.depth === depth}
              title={`显示 ${depth} 跳以内的波及`}
              onClick={() => props.onDepth(depth)}
            >d{depth}</button>
          ))}
        </div>
      </div>
      {props.loading && (
        <div className="impact-loading-track" role="progressbar" aria-label="正在计算波及…">
          <i />
        </div>
      )}

      <div className="impact-summary-row tabular">
        <span className="impact-summary" title={summary}>{summary}</span>
      </div>
      <div className="impact-targets-bar">
        <button
          type="button"
          className="impact-selected-toggle"
          aria-expanded={targetsOpen}
          title={targetsOpen ? "收起已选震源" : "展开已选震源以编辑"}
          onClick={() => setTargetsOpen((value) => !value)}
        ><span aria-hidden="true">{targetsOpen ? "▾" : "▸"}</span> 已选 {props.targets.length} 个震源</button>
      </div>

      {targetsOpen && (
        <div className="impact-targets-editor">
          {props.onAddTarget && (
            <div className="impact-target-picker">
              <input
                type="text"
                className="filter-input"
                aria-label="搜索震源"
                placeholder="搜索符号或文件"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
              />
              {searching && <div className="impact-diff-note">正在搜索真实图节点…</div>}
              {!searching && query.trim() !== "" && hits.length === 0 && (
                <div className="impact-diff-note">没有匹配的符号或文件。</div>
              )}
              {hits.length > 0 && (
                <div className="impact-target-search-results" role="listbox" aria-label="震源搜索结果">
                  {hits.map((hit) => (
                    <button
                      key={hit.id}
                      type="button"
                      role="option"
                      aria-selected="false"
                      title={`${hit.id}\n${hit.file}:${hit.line}`}
                      onClick={() => {
                        props.onAddTarget?.(hit.id);
                        setQuery("");
                        setHits([]);
                      }}
                    >
                      <strong>{hit.label}</strong>
                      <small>{hit.file}:{hit.line}</small>
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
          {props.targets.length > 0 ? (
            <div className="impact-target-list" aria-label="当前震源">
              {props.targets.map((target) => (
                <span className="impact-target-chip tabular" key={target} title={target}>
                  <code>{target.replace(/^file:/, "")}</code>
                  {props.onRemoveTarget && (
                    <button
                      type="button"
                      aria-label={`移除震源 ${target}`}
                      title="移除震源"
                      onClick={() => props.onRemoveTarget?.(target)}
                    >×</button>
                  )}
                </span>
              ))}
            </div>
          ) : (
            <div className="impact-diff-note">还没有震源：点击画布真实节点，或在右栏点「影响面」。</div>
          )}
        </div>
      )}

      {props.error && <div className="source-error">影响面查询失败：{props.error}</div>}

      <div className="section-title">受影响文件{data && <span className="tabular impact-section-count">{data.files.length}</span>}</div>
      {data ? (
        data.files.length > 0 ? (
          <div className="impact-file-list">
            {data.files.map((file) => {
              const depth = impactFileDepth(data, file.file);
              return (
                <button
                  key={file.file}
                  type="button"
                  className="impact-file-row"
                  title={file.file}
                  onClick={() => props.onSource(file.file, 1)}
                >
                  <strong className="impact-file-name">{impactFileName(file.file)}</strong>
                  <span className="impact-file-meta tabular">
                    {`${depth === null ? "—" : `d${Math.min(3, depth)}`} · ${file.sites}`}
                  </span>
                </button>
              );
            })}
          </div>
        ) : (
          <span className="diagnostic-empty">没有受影响文件。</span>
        )
      ) : (
        <div className="diagnostic-empty">{props.targets.length === 0 ? "先选择震源。" : props.loading ? "正在计算波及…" : "暂无受影响文件。"}</div>
      )}

      {data && (
        <>
          <div className="section-title">波及节点<span className="tabular impact-section-count">{data.nodes.length}</span></div>
          <div className="diagnostic-list impact-list">
            {data.nodes.map((node) => (
              <button
                key={node.id}
                type="button"
                className={`impact-row impact-${Math.min(3, node.depth)}`}
                title="在右栏查看该节点证据与源码"
                onClick={() => props.onNode({
                  id: node.id,
                  label: node.label,
                  kind: node.kind,
                  file: node.file,
                  line: node.line,
                  end_line: node.line,
                })}
              >
                <span className="impact-depth tabular">{node.depth === 0 ? "震源" : `d${node.depth}`}</span>
                <strong title={node.id}>{kindIcon(node.kind)} {node.label}</strong>
                <small className="tabular" title={node.file}>{impactFileName(node.file)}:{node.line}</small>
              </button>
            ))}
            {data.nodes.length === 0 && (
              <span className="diagnostic-empty">当前深度下没有波及节点。</span>
            )}
          </div>
        </>
      )}

      <div className="impact-legend tabular" aria-label="影响面图例">
        <span className="legend-d0">震源</span>
        <span className="legend-d1">d1 必断</span>
        <span className="legend-d2">d2 间接</span>
        <span className="legend-d3">d3 传递</span>
      </div>
    </div>
  );
}
