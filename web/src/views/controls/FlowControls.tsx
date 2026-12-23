import { useEffect, useState } from "react";
import type { DataClient, EntryCandidate, SymbolHit } from "../../api/types";
import {
  FLOW_RENDER_MODES,
  FLOW_RENDER_MODE_LABELS,
  type FlowRenderMode,
  type ViewRecipe,
} from "../../state/recipe";
import { IconButton } from "../../components/base/Button";
import { RangeFilter } from "../../components/base/FilterFields";
import { entryKindLabel } from "../../shared/flowShared";
import { shortPath } from "../../shared/ui";
import { endpointFallback } from "./PathEndpointFields";
import { FilterOptions } from "./FilterOptions";

export interface FlowControlsProps {
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  /** 入口候选列表（通常来自 BusinessFlowView.candidates）；提供后无需客户端即可即时筛选。 */
  candidates?: readonly EntryCandidate[];
  /** 用于在候选列表之外模糊搜索可执行函数或接口入口。 */
  client?: DataClient | undefined;
  /** 当前入口详情；省略时从 candidates 与 recipe.focus 推导。 */
  currentEntry?: EntryCandidate | null;
}

interface FlowEntryOption {
  id: string;
  label: string;
  file: string;
  line?: number;
  kindLabel?: string;
}

function fromCandidate(candidate: EntryCandidate): FlowEntryOption {
  return {
    id: candidate.id,
    label: candidate.label,
    file: candidate.file,
    line: candidate.line,
    kindLabel: entryKindLabel(candidate.entry_kind),
  };
}

function fromSymbolHit(hit: SymbolHit): FlowEntryOption {
  return { id: hit.id, label: hit.label, file: hit.file, line: hit.line };
}

function matchesEntry(option: FlowEntryOption, query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return `${option.label}\n${option.file}\n${option.id}`.toLowerCase().includes(needle);
}

const ENTRY_HIT_KINDS = new Set(["function", "method", "api_endpoint", "endpoint", "route"]);

/** 业务流程自治左栏：入口选择与清除、四种流图形态和链路选项；不暴露节点预算控件。 */
export function FlowControls({
  recipe,
  onRecipe,
  candidates = [],
  client,
  currentEntry,
}: FlowControlsProps) {
  const [query, setQuery] = useState("");
  const [remoteHits, setRemoteHits] = useState<SymbolHit[]>([]);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);

  useEffect(() => {
    const normalized = query.trim();
    let active = true;
    setRemoteHits([]);
    setSearchError(null);
    if (!client || !normalized) {
      setSearching(false);
      return () => { active = false; };
    }
    setSearching(true);
    const timer = window.setTimeout(() => {
      void client.search(normalized, undefined, 40).then((result) => {
        if (!active) return;
        setRemoteHits(result.hits.filter((hit) => ENTRY_HIT_KINDS.has(hit.kind)).slice(0, 30));
      }).catch((reason: unknown) => {
        if (active) setSearchError(reason instanceof Error ? reason.message : String(reason));
      }).finally(() => {
        if (active) setSearching(false);
      });
    }, 120);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [client, query]);

  const activeEntry = currentEntry
    ?? candidates.find((candidate) => candidate.id === recipe.focus)
    ?? null;
  const focusFallback = recipe.focus ? endpointFallback(recipe.focus) : null;
  const localOptions = candidates.map(fromCandidate);
  const filteredLocal = localOptions.filter((option) => matchesEntry(option, query));
  const knownIds = new Set(filteredLocal.map((option) => option.id));
  const mergedOptions = [
    ...filteredLocal,
    ...(query.trim() ? remoteHits.map(fromSymbolHit).filter((option) => !knownIds.has(option.id)) : []),
  ].slice(0, 50);
  const inputDisabled = !client && candidates.length === 0;

  const chooseEntry = (option: FlowEntryOption) => {
    setQuery("");
    setRemoteHits([]);
    onRecipe({ ...recipe, view: "flow", focus: option.id });
  };

  return (
    <>
      <section className="sidebar-section flow-entry-section" aria-label="入口选择">
        <div className="filter-body">
          <div className="section-title">入口选择</div>
          {recipe.focus && (
            <div className="path-endpoint-trigger has-value" title={recipe.focus}>
              <span className="path-endpoint-marker" aria-hidden="true">▶</span>
              <span className="path-endpoint-copy">
                <strong>{activeEntry?.label ?? focusFallback?.label}</strong>
                {(activeEntry?.file ?? focusFallback?.file) && (
                  <small>
                    {shortPath(activeEntry?.file ?? focusFallback?.file ?? "", 32)}
                    {activeEntry ? `:${activeEntry.line}` : ""}
                  </small>
                )}
              </span>
            </div>
          )}
          <div className="field-input">
            <input
              className="filter-input"
              type="text"
              value={query}
              disabled={inputDisabled}
              aria-label="搜索业务入口"
              placeholder={inputDisabled ? "从入口候选列表选择入口" : "搜索入口名称、路径或文件"}
              onChange={(event) => setQuery(event.target.value)}
            />
            {query && <IconButton label="清空入口搜索" onClick={() => setQuery("")} />}
          </div>
          {recipe.focus && (
            <button
              type="button"
              className="summary-pill sidebar-wide"
              onClick={() => {
                setQuery("");
                onRecipe({ ...recipe, view: "flow", focus: null });
              }}
            >← 返回入口候选（清除当前入口）</button>
          )}
          {searching && <p className="sidebar-hint">正在搜索可执行入口…</p>}
          {searchError && <p className="sidebar-hint" role="alert">搜索失败：{searchError}</p>}
          {mergedOptions.length > 0 && (
            <div className="flow-entry-options" role="listbox" aria-label="可执行入口列表">
              {mergedOptions.map((option) => (
                <button
                  key={option.id}
                  type="button"
                  className="path-tree-search-hit"
                  role="option"
                  aria-selected={option.id === recipe.focus}
                  title={`${option.file}${option.line !== undefined ? `:${option.line}` : ""}`}
                  onClick={() => chooseEntry(option)}
                >
                  <span className="path-endpoint-copy">
                    <strong>{option.label}</strong>
                    <small>{shortPath(option.file, 32)}{option.line !== undefined ? `:${option.line}` : ""}</small>
                  </span>
                  {option.kindLabel && <span className="kind-badge">{option.kindLabel}</span>}
                </button>
              ))}
            </div>
          )}
          {!searching && query.trim() && !searchError && mergedOptions.length === 0 && (
            <p className="sidebar-hint">没有匹配的可执行入口。</p>
          )}
        </div>
      </section>
      <section className="sidebar-section flow-mode-section" aria-label="流图形态">
        <div className="filter-body">
          <div className="section-title">流图形态</div>
          <div className="segmented-control flow-mode-segmented" role="group" aria-label="流图形态">
            {FLOW_RENDER_MODES.map((mode: FlowRenderMode) => (
              <button
                key={mode}
                type="button"
                className={recipe.flowMode === mode ? "active" : ""}
                aria-pressed={recipe.flowMode === mode}
                onClick={() => onRecipe({ ...recipe, flowMode: mode })}
              >{FLOW_RENDER_MODE_LABELS[mode]}</button>
            ))}
          </div>
        </div>
      </section>
      <section className="sidebar-section flow-chain-section" aria-label="链路选项">
        <div className="filter-body">
          <div className="section-title">链路选项</div>
          <label className="toggle-row" title="把前端发起函数与请求/响应拦截器串到链路最前面（仅接口入口有效）">
            <input
              type="checkbox"
              checked={recipe.flowIncludeCallers}
              onChange={(event) => onRecipe({ ...recipe, flowIncludeCallers: event.target.checked })}
            />包含前端触发端
          </label>
          <label className="toggle-row" title="显示被折叠的纯工具与胶水函数节点">
            <input
              type="checkbox"
              checked={recipe.flowShowPure}
              onChange={(event) => onRecipe({ ...recipe, flowShowPure: event.target.checked })}
            />显示纯工具节点
          </label>
          <div className="filter-form">
            <RangeFilter
              label="调用展开深度"
              value={recipe.flowDepth}
              min={1}
              max={8}
              display={`${recipe.flowDepth} 层`}
              onChange={(flowDepth) => onRecipe({ ...recipe, flowDepth })}
            />
          </div>
          <FilterOptions
            hideTests={recipe.flowHideTests}
            onHideTests={(flowHideTests) => onRecipe({ ...recipe, flowHideTests })}
          />
        </div>
      </section>
    </>
  );
}
