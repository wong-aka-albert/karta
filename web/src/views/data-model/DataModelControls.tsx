/**
 * 数据模型 v2 左栏：唯一模糊搜索 → 动态风险芯片 → 解析选项 → 单行表目录。
 *
 * 没有 ownership/erd 模式切刀；点击任意表直接进入 L3 单表解剖图。
 */

import type { DataModelView as DataModelProjection, ViewFilters } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  dataParseOptionsDirty,
  dataSliceFilters,
  recipeWithDataFocusTable,
  recipeWithDataImplicitOnly,
  recipeWithDataSearch,
  recipeWithDataSharedWrites,
  resetDataParseOptions,
  visibleDataTables,
} from "./dataModelSlice";

export { dataParseOptionsDirty, resetDataParseOptions } from "./dataModelSlice";

export interface DataModelControlsProps {
  view: DataModelProjection | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  filters?: ViewFilters;
  onFilters?(filters: ViewFilters): void;
}

export function DataModelControls({ view, recipe, onRecipe, filters, onFilters }: DataModelControlsProps) {
  const effectiveFilters = filters ?? recipe.filters;
  const search = recipe.dataSearch ?? "";
  const hasSearch = search.trim().length > 0;
  const implicitOnly = recipe.dataImplicitOnly === true;
  const sharedWritesOnly = !implicitOnly && recipe.dataSharedWritesOnly === true;
  const dirty = dataParseOptionsDirty(recipe, effectiveFilters);
  const sliceFilters = dataSliceFilters(recipe);
  const tables = view ? visibleDataTables(view, sliceFilters) : [];
  const sharedCount = view?.summary.shared_write_count ?? 0;
  const implicitCount = view?.summary.implicit_count ?? 0;

  const setExtractedOnly = (checked: boolean): void => {
    const nextFilters = { ...effectiveFilters, extracted_only: checked };
    if (onFilters) onFilters(nextFilters);
    else onRecipe({ ...recipe, filters: nextFilters });
  };

  const resetOptions = (): void => {
    const next = resetDataParseOptions(recipe, effectiveFilters);
    onRecipe({ ...next.recipe, filters: next.filters });
  };

  return (
    <div
      className="data-model-controls"
      data-view="data_model"
      style={{ display: "flex", flexDirection: "column", gap: 10, minWidth: 0, padding: "10px 12px", boxSizing: "border-box" }}
    >
      <label className="contracts-search data-v2-search" style={{ width: "100%", boxSizing: "border-box" }}>
        <span className="contracts-search-icon" aria-hidden="true">⌕</span>
        <input
          type="text"
          className="contracts-search-input"
          value={search}
          placeholder="搜索表名、列或读写函数…"
          aria-label="搜索数据表、列或读写函数"
          onChange={(event) => onRecipe(recipeWithDataSearch(recipe, event.target.value))}
        />
        {hasSearch && (
          <button
            type="button"
            className="contracts-search-clear"
            aria-label="清空搜索"
            title="清空搜索"
            onClick={() => onRecipe(recipeWithDataSearch(recipe, ""))}
          >×</button>
        )}
      </label>

      {view && (sharedCount > 0 || implicitCount > 0) && (
        <div className="contracts-signals data-risk-chips" role="group" aria-label="数据表风险筛选">
          {sharedCount > 0 && (
            <button
              type="button"
              className={`contract-signal-chip${sharedWritesOnly ? " active" : ""}`}
              aria-pressed={sharedWritesOnly}
              title="只显示被 2 个及以上顶层业务分组同时写入的表；与隐式表筛选互斥"
              onClick={() => onRecipe(recipeWithDataSharedWrites(recipe, !sharedWritesOnly))}
            >
              <span>多域共写</span>
              <span className="contract-signal-count tabular">{sharedCount}</span>
            </button>
          )}
          {implicitCount > 0 && (
            <button
              type="button"
              className={`contract-signal-chip${implicitOnly ? " active" : ""}`}
              aria-pressed={implicitOnly}
              title="只显示代码里有读写、但仓库里没有 DDL/ORM 定义的隐式表；与多域共写筛选互斥"
              onClick={() => onRecipe(recipeWithDataImplicitOnly(recipe, !implicitOnly))}
            >
              <span>隐式表</span>
              <span className="contract-signal-count tabular">{implicitCount}</span>
            </button>
          )}
        </div>
      )}

      <section
        className="contracts-filter-section data-parse-options"
        data-section="advanced"
        aria-label="解析选项"
        style={{ minWidth: 0 }}
      >
        <details className="advanced-section">
          <summary>
            <span className="data-parse-summary-label">解析选项{dirty ? " · 已调整" : ""}</span>
            {dirty && (
              <button
                type="button"
                className="summary-pill data-parse-reset"
                title="只重置解析选项，不影响搜索、风险筛选与当前表"
                onClick={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  resetOptions();
                }}
              >重置</button>
            )}
          </summary>
          <div className="advanced-body">
            <label className="toggle-row" title="排除测试文件产生的表读写操作与定义">
              <input
                type="checkbox"
                checked={recipe.dataHideTests}
                onChange={(event) => onRecipe({ ...recipe, dataHideTests: event.target.checked })}
              />排除测试
            </label>
            <label className="toggle-row" title="只保留解析器直接确认的关系，隐藏推断连线">
              <input
                type="checkbox"
                checked={effectiveFilters.extracted_only}
                onChange={(event) => setExtractedOnly(event.target.checked)}
              />只看精确连线
            </label>
          </div>
        </details>
      </section>

      <div className="data-table-directory-wrap" style={{ minWidth: 0, flex: "1 1 auto", overflow: "auto" }}>
        <div
          className="contracts-outline-tree data-table-directory"
          role="group"
          aria-label="数据表目录"
          style={{ width: "100%" }}
        >
          {view === null && <p className="sidebar-hint">正在加载数据表目录…</p>}
          {view !== null && tables.length === 0 && (
            <div className="contract-dir-empty">
              {hasSearch || implicitOnly || sharedWritesOnly
                ? "没有符合当前搜索或风险筛选的数据表。"
                : "当前投影没有可展示的数据表。"}
            </div>
          )}
          {tables.map((table) => {
            const selected = recipe.dataDisplay === "table" && recipe.dataFocusTable === table.id;
            return (
              <button
                key={table.id}
                type="button"
                className={`contract-tree-row data-dir-row${selected ? " selected" : ""}`}
                data-table-id={table.id}
                aria-pressed={selected}
                title={`${table.label}（点击进入单表解剖图）`}
                onClick={() => onRecipe(recipeWithDataFocusTable(recipe, table.id))}
                style={{ justifyContent: "flex-start" }}
              >
                <code className="contract-tree-path" title={table.label}>{table.label}</code>
                {table.is_shared_write && <span className="data-badge risk-shared_write">共写</span>}
                {table.is_implicit && <span className="data-badge risk-implicit">隐式</span>}
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
