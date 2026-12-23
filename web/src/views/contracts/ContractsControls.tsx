/**
 * 接口契约一等视图的自治左栏。
 *
 * 组合接口目录（搜索 / 分组 / 异常滤点 / 单行目录树）与默认折叠的「解析选项」。
 * 解析选项只包含排除测试、只看精确连线和多协议仓库的协议筛选；搜索词不属于解析选项。
 */

import { useRef } from "react";
import type {
  ContractProtocol,
  ContractsView as ContractsProjection,
  ViewFilters,
} from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  CONTRACT_PROTOCOLS,
  contractProtocolLabel,
  toggleProtocol,
} from "../../shared/contractsShared";
import { ContractsOutline } from "./contractsDiagnostic";

export interface ContractsControlsProps {
  view: ContractsProjection | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  filters: ViewFilters;
  onFilters(filters: ViewFilters): void;
  contractProtocolsAvailable?: readonly ContractProtocol[];
}

/** 协议按钮只从真实观测到的协议基线生成；筛选响应变窄不会把其它基线协议挤掉。 */
export function stableContractProtocolOptions(
  observed: readonly ContractProtocol[],
  selected: readonly ContractProtocol[],
): ContractProtocol[] {
  return CONTRACT_PROTOCOLS.filter((protocol) => (
    observed.includes(protocol) || selected.includes(protocol)
  ));
}

export function contractParseOptionsDirty(
  recipe: Pick<ViewRecipe, "contractHideTests" | "contractProtocols">,
  filters: Pick<ViewFilters, "extracted_only">,
): boolean {
  return !recipe.contractHideTests
    || filters.extracted_only
    || recipe.contractProtocols.length > 0;
}

/** 只重置解析选项；保留目录搜索、选中端点、分组和其它视图字段。 */
export function resetContractParseOptions(
  recipe: ViewRecipe,
  filters: ViewFilters,
): { recipe: ViewRecipe; filters: ViewFilters } {
  return {
    recipe: {
      ...recipe,
      contractHideTests: true,
      contractProtocols: [],
    },
    filters: {
      ...filters,
      extracted_only: false,
    },
  };
}

export function ContractsControls({
  view,
  recipe,
  onRecipe,
  filters,
  onFilters,
  contractProtocolsAvailable,
}: ContractsControlsProps) {
  // 后端协议筛选会改变下一轮 view.endpoints 的协议集合，因此在本组件实例内累积真实见过的协议。
  const observedProtocolsRef = useRef<Set<ContractProtocol>>(new Set());
  for (const protocol of contractProtocolsAvailable ?? []) observedProtocolsRef.current.add(protocol);
  for (const endpoint of view?.endpoints ?? []) observedProtocolsRef.current.add(endpoint.protocol);

  const dirty = contractParseOptionsDirty(recipe, filters);
  const protocolOptions = stableContractProtocolOptions(
    [...observedProtocolsRef.current],
    recipe.contractProtocols,
  );

  const resetOptions = (): void => {
    const next = resetContractParseOptions(recipe, filters);
    // 单次 onRecipe 原子提交两层状态，避免外壳分别基于旧 recipe 闭包合并而互相覆盖。
    onRecipe({ ...next.recipe, filters: next.filters });
  };

  return (
    <div className="contracts-controls" data-view="contracts">
      <ContractsOutline view={view} recipe={recipe} onRecipe={onRecipe}>
        <section
          className="contracts-filter-section contracts-parse-options"
          data-section="advanced"
          aria-label="解析选项"
        >
          <details className="advanced-section">
            <summary>
              解析选项{dirty ? " · 已调整" : ""}
            </summary>
            <div className="advanced-body">
              {protocolOptions.length >= 2 && (
                <div className="contract-protocols" role="group" aria-label="协议筛选">
                  <button
                    type="button"
                    className={recipe.contractProtocols.length === 0 ? "active" : ""}
                    aria-pressed={recipe.contractProtocols.length === 0}
                    onClick={() => onRecipe({ ...recipe, contractProtocols: [] })}
                  >全部</button>
                  {protocolOptions.map((protocol) => (
                    <button
                      key={protocol}
                      type="button"
                      className={recipe.contractProtocols.includes(protocol) ? "active" : ""}
                      aria-pressed={recipe.contractProtocols.includes(protocol)}
                      onClick={() => onRecipe({
                        ...recipe,
                        contractProtocols: toggleProtocol(recipe.contractProtocols, protocol),
                      })}
                    >{contractProtocolLabel(protocol)}</button>
                  ))}
                </div>
              )}
              <label className="toggle-row" title="排除测试文件产生的调用和端点定义">
                <input
                  type="checkbox"
                  checked={recipe.contractHideTests}
                  onChange={(event) => onRecipe({
                    ...recipe,
                    contractHideTests: event.target.checked,
                  })}
                />排除测试
              </label>
              <label className="toggle-row" title="只保留语法树直接确认的关系，隐藏跨文件推断连线">
                <input
                  type="checkbox"
                  checked={filters.extracted_only}
                  onChange={(event) => onFilters({
                    ...filters,
                    extracted_only: event.target.checked,
                  })}
                />只看精确连线
              </label>
              {dirty && (
                <button
                  type="button"
                  className="summary-pill sidebar-reset contracts-parse-reset"
                  onClick={resetOptions}
                >恢复默认</button>
              )}
            </div>
          </details>
        </section>
      </ContractsOutline>
    </div>
  );
}
