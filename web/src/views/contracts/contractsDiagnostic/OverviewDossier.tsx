import type { ContractEndpointCard } from "../../../api/types";
import type { ViewRecipe } from "../../../state/recipe";
import { contractEndpointTitle } from "../../../shared/contractsShared";
import {
  recipeForContractGroup,
  type ContractOverviewGroup,
  type ContractOverviewModel,
} from "../contractsTopology";
import { endpointBadges, endpointIsDanger } from "./catalog";

export interface ContractOverviewDossierProps {
  model: ContractOverviewModel;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

/** L1 全景摘要：只保留 2×2 健康摘要与异常/待核查清单；全部计数来自可见 model，点击告警进入所属 L2 并保留筛选。 */
export function ContractOverviewDossier({ model, recipe, onRecipe }: ContractOverviewDossierProps) {
  // 跨组共享端点在多个 group.endpoints 中出现时按稳定 endpoint.id 去重，与 model.endpointCount 同一可见集合。
  const endpointById = new Map<string, ContractEndpointCard>();
  const groupByEndpointId = new Map<string, ContractOverviewGroup>();
  for (const item of model.groups) {
    for (const endpoint of item.endpoints) {
      if (!endpointById.has(endpoint.id)) {
        endpointById.set(endpoint.id, endpoint);
        groupByEndpointId.set(endpoint.id, item);
      }
    }
  }
  const endpoints = [...endpointById.values()];
  const connected = endpoints.filter((endpoint) => endpoint.health === "connected").length;
  const dangling = endpoints.filter(endpointIsDanger).length;
  const overlap = endpoints.filter((endpoint) => endpoint.signals.similar_endpoints.length > 0).length;
  const flagged: Array<{ endpoint: ContractEndpointCard; group: ContractOverviewGroup }> = [];
  for (const endpoint of endpoints) {
    const group = groupByEndpointId.get(endpoint.id);
    if (group && endpointBadges(endpoint).length > 0) flagged.push({ endpoint, group });
  }
  const empty = model.groups.length === 0 || endpoints.length === 0;

  const openGroup = (groupId: string) => {
    onRecipe(recipeForContractGroup(recipe, groupId));
  };

  return (
    <article className="contract-dossier contract-overview-dossier" aria-label="全景摘要">
      <header className="contract-detail-head">
        <div className="contract-dossier-title"><strong>全景摘要</strong></div>
        {!empty && (
          <p className="contract-fact">
            当前筛选下 {model.groups.length} 个分组、{endpoints.length} 个端点；点击分组或异常条目进入对应分组。
          </p>
        )}
      </header>

      {empty ? (
        <p className="contract-fact">当前筛选条件下没有可展示的接口契约，请在左栏放宽搜索或筛选条件。</p>
      ) : (
        <>
          <section className="contract-overview-health" aria-label="全仓健康摘要">
            <div><span>总端点</span><strong className="tabular">{model.endpointCount}</strong></div>
            <div><span>已连通</span><strong className={`tabular${connected > 0 ? " tone-good" : ""}`}>{connected}</strong></div>
            <div><span>悬空调用</span><strong className={`tabular${dangling > 0 ? " tone-danger" : ""}`}>{dangling}</strong></div>
            <div><span>下游重合</span><strong className="tabular">{overlap}</strong></div>
          </section>

          <section className="contract-dossier-section" aria-label="异常与待核查">
            <h3>异常与待核查<span className="tabular">{flagged.length}</span></h3>
            {flagged.length === 0 ? <p className="contract-fact">当前筛选下没有异常或待核查项。</p> : (
              <ul className="contract-overview-alerts">
                {flagged.map(({ endpoint, group }) => (
                  <li key={endpoint.id}>
                    <button type="button" onClick={() => openGroup(group.group.id)}>
                      <strong>{contractEndpointTitle(endpoint)}</strong>
                      <small>{group.group.label}</small>
                      <span>{endpointBadges(endpoint).map((badge) => badge.label).join(" · ")}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </>
      )}
    </article>
  );
}
