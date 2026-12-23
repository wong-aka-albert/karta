import type { Relation } from "../../api/types";
import { ALL_RELATIONS } from "../../state/recipe";

export interface FilterOptionsProps {
  hideTests: boolean;
  onHideTests(checked: boolean): void;
  /** 同时提供 extractedOnly 与 onExtractedOnly 时显示「只看精确连线」。 */
  extractedOnly?: boolean;
  onExtractedOnly?(checked: boolean): void;
}

/** 各非跨边界视图共用的解析口径开关，可按宿主需要放在折叠小节或普通选项区中。 */
export function FilterOptions({
  hideTests,
  onHideTests,
  extractedOnly,
  onExtractedOnly,
}: FilterOptionsProps) {
  const showExact = extractedOnly !== undefined && onExtractedOnly !== undefined;
  return (
    <div className="filter-options">
      <label className="toggle-row" title="排除测试文件产生的代码与依赖关系">
        <input
          type="checkbox"
          checked={hideTests}
          onChange={(event) => onHideTests(event.target.checked)}
        />排除测试
      </label>
      {showExact && (
        <label className="toggle-row" title="只保留语法树直接确认的关系，隐藏跨文件推断连线">
          <input
            type="checkbox"
            checked={extractedOnly}
            onChange={(event) => onExtractedOnly(event.target.checked)}
          />只看精确连线
        </label>
      )}
    </div>
  );
}

/** 按固定关系顺序切换一项关系筛选，纯函数便于独立测试。 */
export function toggleRelationSelection(
  current: readonly Relation[],
  relation: Relation,
): Relation[] {
  const next = current.includes(relation)
    ? current.filter((item) => item !== relation)
    : [...current, relation];
  return ALL_RELATIONS.filter((item) => next.includes(item));
}
