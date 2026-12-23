import type { TreemapMode, ViewFilters } from "../../api/types";
import { normalizeRecipe, type TreemapMetricKey, type TreemapTintKey, type ViewRecipe } from "../../state/recipe";
import { SelectFilter } from "../../components/base/FilterFields";
import {
  TREEMAP_METRIC_LABELS,
  TREEMAP_TINT_LABELS,
  effectiveTreemapArea,
  effectiveTreemapTint,
  treemapAreaOptions,
  treemapTintOptions,
} from "../../shared/treemapControls";
import { FilterOptions } from "./FilterOptions";

export interface TreemapControlsProps {
  recipe: ViewRecipe;
  filters: ViewFilters;
  onRecipe(recipe: ViewRecipe): void;
  onFilters(filters: ViewFilters): void;
}

const MODE_OPTIONS: ReadonlyArray<{ value: TreemapMode; label: string }> = [
  { value: "physical", label: "物理目录" },
  { value: "logical", label: "逻辑业务域" },
];

/** 代码体量图自治左栏：视角、面积度量、着色方式与排除测试。 */
export function TreemapControls({ recipe, filters, onRecipe, onFilters }: TreemapControlsProps) {
  const mode = recipe.treemapMode;
  const area = effectiveTreemapArea(mode, recipe.treemapArea);
  const tint = effectiveTreemapTint(mode, recipe.treemapTint);
  return (
    <>
      <section className="sidebar-section treemap-projection-section" aria-label="体量图口径">
        <div className="filter-body">
          <div className="segmented-control" role="group" aria-label="代码体量视角">
            {MODE_OPTIONS.map((option) => (
              <button
                key={option.value}
                type="button"
                className={mode === option.value ? "active" : ""}
                aria-pressed={mode === option.value}
                onClick={() => onRecipe({ ...recipe, treemapMode: option.value })}
              >{option.label}</button>
            ))}
          </div>
          <div className="filter-form">
            <SelectFilter
              label="面积度量"
              value={area}
              options={treemapAreaOptions(mode).map((value) => ({
                value,
                label: TREEMAP_METRIC_LABELS[value],
              }))}
              onChange={(value) => onRecipe(normalizeRecipe({
                ...recipe,
                treemapArea: value as TreemapMetricKey,
              }))}
            />
            <SelectFilter
              label="着色方式"
              value={tint}
              options={treemapTintOptions(mode).map((value) => ({
                value,
                label: TREEMAP_TINT_LABELS[value],
              }))}
              onChange={(value) => onRecipe(normalizeRecipe({
                ...recipe,
                treemapTint: value as TreemapTintKey,
              }))}
            />
            {tint === "metric" && (
              <SelectFilter
                label="颜色度量"
                value={recipe.treemapColorMetric}
                options={Object.entries(TREEMAP_METRIC_LABELS).map(([value, label]) => ({ value, label }))}
                onChange={(value) => onRecipe(normalizeRecipe({
                  ...recipe,
                  treemapColorMetric: value as TreemapMetricKey,
                }))}
              />
            )}
          </div>
        </div>
      </section>
      <section className="sidebar-section treemap-filter-section" aria-label="解析筛选">
        <FilterOptions
          hideTests={filters.hide_tests}
          onHideTests={(hide_tests) => onFilters({ ...filters, hide_tests })}
        />
      </section>
    </>
  );
}
