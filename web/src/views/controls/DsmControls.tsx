import type { ViewFilters } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { SelectFilter } from "../../components/base/FilterFields";
import { withDsmGranularity, withDsmIndirect, withDsmSequencing } from "../../shared/dsmDrill";
import { FilterOptions } from "./FilterOptions";

export interface DsmControlsProps {
  recipe: ViewRecipe;
  filters: ViewFilters;
  onRecipe(recipe: ViewRecipe): void;
  onFilters(filters: ViewFilters): void;
}

const GRANULARITY_OPTIONS = [
  { value: "package", label: "包" },
  { value: "directory", label: "目录" },
  { value: "file", label: "文件" },
  { value: "group", label: "分组" },
];

const SEQUENCING_OPTIONS = [
  { value: "component_partition", label: "拓扑排序", title: "按依赖强连通分量与拓扑顺序排列行列" },
  { value: "aeap_banding", label: "被依赖层沉底", title: "被依赖较多的基础模块排在矩阵底部" },
  { value: "alap_banding", label: "被依赖层靠前", title: "被依赖较多的基础模块排在矩阵前部" },
];

/** 依赖矩阵自治左栏：粒度、排序、间接依赖与底部折叠解析选项。 */
export function DsmControls({ recipe, filters, onRecipe, onFilters }: DsmControlsProps) {
  return (
    <>
      <section className="sidebar-section dsm-projection-section" aria-label="矩阵口径">
        <div className="filter-body">
          <div className="filter-form">
            <SelectFilter
              label="粒度"
              value={recipe.dsmGranularity}
              options={GRANULARITY_OPTIONS}
              onChange={(value) => onRecipe(withDsmGranularity(recipe, value))}
            />
            <SelectFilter
              label="排序"
              value={recipe.dsmSequencing}
              options={SEQUENCING_OPTIONS}
              onChange={(value) => onRecipe(withDsmSequencing(recipe, value as ViewRecipe["dsmSequencing"]))}
            />
          </div>
          <label className="toggle-row" title="在直接依赖之外，补充沿依赖链可达的间接依赖">
            <input
              type="checkbox"
              checked={recipe.dsmIndirect}
              onChange={(event) => onRecipe(withDsmIndirect(recipe, event.target.checked))}
            />包含间接依赖
          </label>
        </div>
      </section>
      <section className="sidebar-section sidebar-advanced dsm-options-section" aria-label="解析选项">
        <details className="advanced-section">
          <summary>解析选项</summary>
          <div className="advanced-body">
            <FilterOptions
              hideTests={filters.hide_tests}
              onHideTests={(hide_tests) => onFilters({ ...filters, hide_tests })}
              extractedOnly={filters.extracted_only}
              onExtractedOnly={(extracted_only) => onFilters({ ...filters, extracted_only })}
            />
          </div>
        </details>
      </section>
    </>
  );
}
