import type { ReactNode } from "react";
import type { ViewFilters } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { FilterOptions } from "./FilterOptions";

export interface DomainControlsProps {
  /** 由装配层注入业务域大纲（DomainOutline），左栏本身不反向依赖业务域实现。 */
  domainOutline: ReactNode;
  recipe: ViewRecipe;
  filters: ViewFilters;
  onRecipe(recipe: ViewRecipe): void;
  onFilters(filters: ViewFilters): void;
}

/** 业务域边界自治左栏：业务域大纲 + 视图选项。 */
export function DomainControls({
  domainOutline,
  recipe,
  filters,
  onRecipe,
  onFilters,
}: DomainControlsProps) {
  return (
    <>
      <section className="sidebar-section sidebar-primary domain-outline-section" aria-label="业务域大纲">
        <div className="section-title sidebar-outline-title">业务域大纲</div>
        {domainOutline}
      </section>
      <section className="sidebar-section domain-options-section" aria-label="视图选项">
        <div className="filter-body">
          <div className="section-title">视图选项</div>
          <label className="toggle-row" title="只保留违规越界的域间边，隐藏正常边与缺失规则提示">
            <input
              type="checkbox"
              checked={recipe.domainViolationsOnly}
              onChange={(event) => onRecipe({ ...recipe, domainViolationsOnly: event.target.checked })}
            />只看违规
          </label>
          <label className="toggle-row" title="在域间边上显示规则合规、越界与规则缺失状态">
            <input
              type="checkbox"
              checked={recipe.domainShowRules}
              onChange={(event) => onRecipe({ ...recipe, domainShowRules: event.target.checked })}
            />显示规则状态
          </label>
          <label className="toggle-row" title="在业务域下方显示公共基础层停靠区">
            <input
              type="checkbox"
              checked={recipe.domainShowDock}
              onChange={(event) => onRecipe({ ...recipe, domainShowDock: event.target.checked })}
            />显示公共基础层
          </label>
          <FilterOptions
            hideTests={filters.hide_tests}
            onHideTests={(hide_tests) => onFilters({ ...filters, hide_tests })}
            extractedOnly={filters.extracted_only}
            onExtractedOnly={(extracted_only) => onFilters({ ...filters, extracted_only })}
          />
        </div>
      </section>
    </>
  );
}
