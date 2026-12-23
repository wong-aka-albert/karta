import type { ViewRecipe } from "../../state/recipe";
import { SelectFilter } from "../../components/base/FilterFields";

export interface AlignmentControlsProps {
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

/** 物理-逻辑对齐自治左栏：错位筛选与面积权重。 */
export function AlignmentControls({ recipe, onRecipe }: AlignmentControlsProps) {
  return (
    <section className="sidebar-section alignment-controls-section" aria-label="对齐视图选项">
      <div className="filter-body">
        <label className="toggle-row" title="只显示未落在预期逻辑业务域中的文件流带">
          <input
            type="checkbox"
            checked={recipe.alignmentOnlyMisplaced}
            onChange={(event) => onRecipe({ ...recipe, alignmentOnlyMisplaced: event.target.checked })}
          />仅显示错位文件
        </label>
        <div className="filter-form">
          <SelectFilter
            label="面积权重"
            value={recipe.alignmentWeight}
            options={[
              { value: "file_count", label: "文件数" },
              { value: "loc", label: "LOC" },
            ]}
            onChange={(value) => onRecipe({
              ...recipe,
              alignmentWeight: value === "loc" ? "loc" : "file_count",
            })}
          />
        </div>
      </div>
    </section>
  );
}
