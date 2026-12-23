/**
 * 数据模型（`data_model`）一等视图的自治左栏。
 *
 * 本文件包含:
 * - [`DataModelControls`] —模式切换（读写所有权 / 外键关系图 ERD 在最前）、唯一模糊搜索框、
 *   仅命中时显示的多域共写/隐式表芯片（UI 互斥）、单行表目录与 ERD 1–2 跳切换、
 *   底部默认折叠「解析选项」（只有排除测试 / 只看精确连线）；
 * - [`dataParseOptionsDirty`]/[`resetDataParseOptions`] —解析抽屉 dirty 与原子重置（不碰目录搜索）。
 *
 * 硬约束:
 * - 不出现焦点 ID 文本框（如 `table:orders` 盲输）、`作用域` 前缀框或 `表上限` limit 数字框；
 * - `view` 是 `onDataData` 上报的同代 core 投影：目录按搜索过滤，画布可保留 ERD 焦点 FK 邻域；
 * - 点击目录行写 `recipe.dataFocusTable`；ERD 模式下同时保证以当前表为中心展开 1–2 跳；
 * - 本组件不持有 React Hook，纯函数式渲染，便于 SSR 与直接调用测试。
 */

import type { DataModelView as DataModelProjection, ViewFilters } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  dataParseOptionsDirty,
  dataSliceFilters,
  recipeWithDataImplicitOnly,
  recipeWithDataSearch,
  recipeWithDataSharedWrites,
  resetDataParseOptions,
  resolveFocusTable,
  sliceDataModelView,
  visibleDataTables,
} from "./dataModelSlice";

export { dataParseOptionsDirty, resetDataParseOptions } from "./dataModelSlice";

export interface DataModelControlsProps {
  /** 与主画布同代共享的切片投影（来自 `DataModelView` 的 `onDataData`）。 */
  view: DataModelProjection | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  filters?: ViewFilters;
  onFilters?(filters: ViewFilters): void;
}

export function DataModelControls({
  view,
  recipe,
  onRecipe,
  filters,
  onFilters,
}: DataModelControlsProps) {
  const effectiveFilters = filters ?? recipe.filters;
  const search = recipe.dataSearch ?? "";
  const hasSearch = search.trim().length > 0;
  const implicitOnly = recipe.dataImplicitOnly === true;
  const sharedWritesOnly = !implicitOnly && recipe.dataSharedWritesOnly;
  const dirty = dataParseOptionsDirty(recipe, effectiveFilters);
  const hops = recipe.dataErdHops === 2 ? 2 : 1;

  // 目录只列搜索/风险命中表；ERD 画布可额外保留焦点 FK 邻域，但不能把邻域注入搜索目录。
  const sliceFilters = dataSliceFilters(recipe);
  const slicedView = view ? sliceDataModelView(view, sliceFilters) : null;
  const sharedCount = view?.summary.shared_write_count ?? 0;
  const implicitCount = view?.summary.implicit_count ?? 0;
  const tables = view ? visibleDataTables(view, sliceFilters) : [];
  const selectedTableId = resolveFocusTable(slicedView, recipe.dataFocusTable)?.id ?? null;

  const setExtractedOnly = (checked: boolean): void => {
    const nextFilters = { ...effectiveFilters, extracted_only: checked };
    if (onFilters) onFilters(nextFilters);
    else onRecipe({ ...recipe, filters: nextFilters });
  };

  const resetOptions = (): void => {
    const next = resetDataParseOptions(recipe, effectiveFilters);
    onRecipe({ ...next.recipe, filters: next.filters });
  };

  const selectMode = (mode: ViewRecipe["dataMode"]): void => {
    if (mode === recipe.dataMode) return;
    onRecipe({
      ...recipe,
      dataMode: mode,
      ...(mode === "erd" ? { dataErdHops: hops } : {}),
    });
  };

  const selectTable = (tableId: string): void => {
    const table = tables.find((item) => item.id === tableId);
    if (!table) return;
    onRecipe({
      ...recipe,
      dataFocusTable: table.id,
      ...(recipe.dataMode === "erd" ? { dataMode: "erd" as const, dataErdHops: hops } : {}),
    });
  };

  return (
    <div
      className="data-model-controls"
      data-view="data_model"
      style={{ display: "flex", flexDirection: "column", gap: 10, minWidth: 0, padding: "10px 12px", boxSizing: "border-box" }}
    >
      <div className="data-model-mode-tools" style={{ display: "flex", flexDirection: "column", gap: 7, minWidth: 0 }}>
        <div className="segmented-control" role="group" aria-label="数据模型模式" style={{ marginBottom: 0 }}>
          <button
            type="button"
            className={recipe.dataMode === "ownership" ? "active" : ""}
            aria-pressed={recipe.dataMode === "ownership"}
            onClick={() => selectMode("ownership")}
          >读写所有权</button>
          <button
            type="button"
            className={recipe.dataMode === "erd" ? "active" : ""}
            aria-pressed={recipe.dataMode === "erd"}
            onClick={() => selectMode("erd")}
          >外键关系图 (ERD)</button>
        </div>

        <label className="contracts-search" style={{ width: "100%", boxSizing: "border-box" }}>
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

        {view && (sharedCount > 0 || sharedWritesOnly || implicitCount > 0 || implicitOnly) && (
          <div className="contracts-signals" role="group" aria-label="数据表风险筛选">
            {(sharedCount > 0 || sharedWritesOnly) && (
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
            {(implicitCount > 0 || implicitOnly) && (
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

        {recipe.dataMode === "erd" && (
          <div className="data-erd-hops" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <span className="sidebar-hint" style={{ margin: 0 }}>外键邻域跳数</span>
            <div className="segmented-control" role="group" aria-label="ERD 跳数" style={{ width: 128 }}>
              <button
                type="button"
                className={hops === 1 ? "active" : ""}
                aria-pressed={hops === 1}
                onClick={() => onRecipe({ ...recipe, dataErdHops: 1 })}
              >1 跳</button>
              <button
                type="button"
                className={hops === 2 ? "active" : ""}
                aria-pressed={hops === 2}
                onClick={() => onRecipe({ ...recipe, dataErdHops: 2 })}
              >2 跳</button>
            </div>
          </div>
        )}
      </div>

      <div className="data-table-directory-wrap" style={{ minWidth: 0 }}>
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
            const isSelected = selectedTableId === table.id;
            const riskTitle = [
              table.is_shared_write ? `多域共写：${table.writer_groups.join("、")}` : "",
              table.is_implicit ? "隐式表（无 DDL/ORM 定义）" : "",
            ].filter(Boolean).join("；");
            return (
              <button
                key={table.id}
                type="button"
                className={`contract-tree-row${isSelected ? " selected" : ""}`}
                data-table-id={table.id}
                aria-pressed={isSelected}
                title={`${table.label}（读 ${table.read_count} / 写 ${table.write_count}）${riskTitle ? ` · ${riskTitle}` : ""}`}
                onClick={() => selectTable(table.id)}
                style={{ justifyContent: "flex-start" }}
              >
                <code className="contract-tree-path" title={table.label}>{table.label}</code>
                {table.is_shared_write && (
                  <span className="data-badge risk-shared_write">共写</span>
                )}
                {table.is_implicit && (
                  <span className="data-badge risk-implicit">隐式</span>
                )}
              </button>
            );
          })}
        </div>
      </div>

      <section
        className="contracts-filter-section data-parse-options"
        data-section="advanced"
        aria-label="解析选项"
        style={{ minWidth: 0 }}
      >
        <details className="advanced-section">
          <summary>解析选项{dirty ? " · 已调整" : ""}</summary>
          <div className="advanced-body">
            <label className="toggle-row" title="排除测试文件产生的表读写操作与定义">
              <input
                type="checkbox"
                checked={recipe.dataHideTests}
                onChange={(event) => onRecipe({ ...recipe, dataHideTests: event.target.checked })}
              />排除测试
            </label>
            <label className="toggle-row" title="只保留解析器直接确认的关系，隐藏跨文件推断连线">
              <input
                type="checkbox"
                checked={effectiveFilters.extracted_only}
                onChange={(event) => setExtractedOnly(event.target.checked)}
              />只看精确连线
            </label>
            {dirty && (
              <button
                type="button"
                className="summary-pill sidebar-reset data-parse-reset"
                onClick={resetOptions}
              >恢复默认</button>
            )}
          </div>
        </details>
      </section>
    </div>
  );
}
