import { useEffect, useState } from "react";
import type { DataClient, GraphNode, SymbolHit } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { IconButton } from "../../components/base/Button";
import { RangeFilter, SelectFilter } from "../../components/base/FilterFields";
import { kindIcon, shortPath } from "../../shared/ui";
import { endpointFallback, PathEndpointFields } from "./PathEndpointFields";

export interface ButterflyControlsProps {
  client?: DataClient | undefined;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

const FOCUS_SEARCH_KINDS = new Set([
  "function",
  "method",
  "api_endpoint",
  "endpoint",
  "route",
  "struct",
  "enum",
  "trait",
  "impl",
  "type_alias",
]);

/** 邻域焦点候选：接受可执行符号与真实类型/Trait/实现块；排除 file/module 等目录容器，与 typeOnly 镜头开关无关。 */
export function searchableFocusHit(hit: Pick<SymbolHit, "kind">): boolean {
  return FOCUS_SEARCH_KINDS.has(hit.kind);
}

/** 符号关系自治左栏：邻域扇面 / 最短路径及各自的焦点、深度和关系范围。 */
export function ButterflyControls({ client, recipe, onRecipe }: ButterflyControlsProps) {
  const [focusQuery, setFocusQuery] = useState("");
  const [focusHits, setFocusHits] = useState<SymbolHit[]>([]);
  const [focusSearching, setFocusSearching] = useState(false);
  const [focusError, setFocusError] = useState<string | null>(null);
  const [selectedFocus, setSelectedFocus] = useState<GraphNode | null>(null);

  useEffect(() => {
    const normalized = focusQuery.trim();
    let active = true;
    setFocusHits([]);
    setFocusError(null);
    if (!client || !normalized || recipe.exploreMode !== "neighborhood") {
      setFocusSearching(false);
      return () => { active = false; };
    }
    setFocusSearching(true);
    const timer = window.setTimeout(() => {
      void client.search(normalized, undefined, 30).then((result) => {
        if (active) setFocusHits(result.hits.filter(searchableFocusHit).slice(0, 20));
      }).catch((reason: unknown) => {
        if (active) setFocusError(reason instanceof Error ? reason.message : String(reason));
      }).finally(() => {
        if (active) setFocusSearching(false);
      });
    }, 120);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [client, focusQuery, recipe.exploreMode]);

  const focusFallback = recipe.focus ? endpointFallback(recipe.focus) : null;
  // 无 `::` 分隔的不透明机器 ID 由 endpointFallback 原样回退为 label，此时只显示人类占位文案，绝不裸出内部 ID。
  const safeFallbackLabel = focusFallback && focusFallback.label !== recipe.focus ? focusFallback.label : null;
  const focusLabel = selectedFocus?.id === recipe.focus
    ? selectedFocus.label
    : (safeFallbackLabel ?? "已选焦点符号");
  const focusFile = selectedFocus?.id === recipe.focus
    ? selectedFocus.file
    : (focusFallback && focusFallback.file !== recipe.focus ? focusFallback.file : "");

  return (
    <>
      <section className="sidebar-section butterfly-mode-section" aria-label="查询模式">
        <div className="filter-body">
          <div className="projection-segmented">
            <span className="filter-label">模式</span>
            <div className="segmented-control" role="group" aria-label="符号关系查询模式">
              <button
                type="button"
                className={recipe.exploreMode === "neighborhood" ? "active" : ""}
                aria-pressed={recipe.exploreMode === "neighborhood"}
                title="查看焦点符号的上下游调用与依赖扇面"
                onClick={() => onRecipe({
                  ...recipe,
                  view: "butterfly",
                  exploreMode: "neighborhood",
                  focus: recipe.focus || recipe.from,
                })}
              >邻域扇面</button>
              <button
                type="button"
                className={recipe.exploreMode === "path" ? "active" : ""}
                aria-pressed={recipe.exploreMode === "path"}
                title="查找起点与终点之间的最短依赖路径"
                onClick={() => onRecipe({
                  ...recipe,
                  view: "butterfly",
                  exploreMode: "path",
                  from: recipe.from || recipe.focus,
                })}
              >最短路径</button>
            </div>
          </div>
        </div>
      </section>
      <section className="sidebar-section butterfly-query-section" aria-label={recipe.exploreMode === "path" ? "路径查询" : "邻域查询"}>
        {recipe.exploreMode === "path" ? (
          <div className="filter-body">
            <PathEndpointFields client={client} recipe={recipe} onRecipe={onRecipe} />
            <div className="filter-form">
              <SelectFilter
                label="关系范围"
                value={recipe.pathCallsOnly ? "calls" : "all"}
                options={[
                  { value: "calls", label: "仅函数调用" },
                  { value: "all", label: "全部关系" },
                ]}
                onChange={(value) => onRecipe({ ...recipe, pathCallsOnly: value === "calls" })}
              />
            </div>
          </div>
        ) : (
          <div className="filter-body">
            <span className="filter-label">当前焦点符号</span>
            {recipe.focus && (
              <div className="path-endpoint-value">
                <div className="path-endpoint-trigger has-value" title={focusLabel}>
                  <span className="path-endpoint-marker" aria-hidden="true">
                    {selectedFocus?.id === recipe.focus ? kindIcon(selectedFocus.kind) : "◎"}
                  </span>
                  <span className="path-endpoint-copy">
                    <strong>{focusLabel}</strong>
                    {focusFile && <small>{shortPath(focusFile, 38)}</small>}
                  </span>
                </div>
                <IconButton
                  label="清除当前焦点"
                  onClick={() => {
                    setSelectedFocus(null);
                    onRecipe({ ...recipe, view: "butterfly", exploreMode: "neighborhood", focus: null });
                  }}
                />
              </div>
            )}
            <div className="field-input">
              <input
                className="filter-input"
                type="text"
                value={focusQuery}
                disabled={!client}
                aria-label="搜索焦点符号"
                placeholder={client ? "搜索符号名称或文件路径" : "连接数据源后搜索符号"}
                onChange={(event) => setFocusQuery(event.target.value)}
              />
              {focusQuery && <IconButton label="清空焦点搜索" onClick={() => setFocusQuery("")} />}
            </div>
            {focusSearching && <p className="sidebar-hint">正在搜索符号…</p>}
            {focusError && <p className="sidebar-hint" role="alert">搜索失败：{focusError}</p>}
            {!focusSearching && focusQuery.trim() && !focusError && focusHits.length === 0 && (
              <p className="sidebar-hint">没有匹配的焦点符号。</p>
            )}
            {focusHits.length > 0 && (
              <div className="focus-search-results" role="listbox" aria-label="焦点符号搜索结果">
                {focusHits.map((hit) => (
                  <button
                    key={hit.id}
                    type="button"
                    className="path-tree-search-hit"
                    role="option"
                    aria-selected={hit.id === recipe.focus}
                    title={hit.file.trim() ? hit.file : hit.label}
                    onClick={() => {
                      setSelectedFocus(hit);
                      setFocusQuery("");
                      setFocusHits([]);
                      onRecipe({ ...recipe, view: "butterfly", exploreMode: "neighborhood", focus: hit.id });
                    }}
                  >
                    <span className="kind-icon" aria-hidden="true">{kindIcon(hit.kind)}</span>
                    <span>
                      <strong>{hit.label}</strong>
                      {hit.file.trim() && (
                        <small>{shortPath(hit.file, 32)}{hit.line > 0 ? `:${hit.line}` : ""}</small>
                      )}
                    </span>
                  </button>
                ))}
              </div>
            )}
            <div className="filter-form">
              <RangeFilter
                label="入向深度"
                value={recipe.hopsIn}
                min={0}
                max={3}
                display={`${recipe.hopsIn} 跳`}
                onChange={(hopsIn) => onRecipe({ ...recipe, hopsIn })}
              />
              <RangeFilter
                label="出向深度"
                value={recipe.hopsOut}
                min={0}
                max={3}
                display={`${recipe.hopsOut} 跳`}
                onChange={(hopsOut) => onRecipe({ ...recipe, hopsOut })}
              />
            </div>
            <label className="toggle-row" title="只显示类型定义、接口实现与继承关系">
              <input
                type="checkbox"
                checked={recipe.typeOnly}
                onChange={(event) => onRecipe({ ...recipe, typeOnly: event.target.checked })}
              />仅类型与继承关系
            </label>
          </div>
        )}
      </section>
    </>
  );
}
