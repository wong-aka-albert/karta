import { useEffect, useRef } from "react";
import type { ViewRecipe } from "../../../state/recipe";
import { shortPath, type InspectorNode } from "../../../shared/ui";
import { inspectorFromEndpoint } from "../../../shared/contractsShared";
import { recipeForContractEndpoint, type ContractOverviewGroup } from "../contractsTopology";
import type { ContractGroupGraphModel } from "../contractsGroupGraph";
import { contractMethodToken, endpointIsDanger } from "./catalog";
import { inspectorFromFlowNode } from "./navigation";

export interface ContractGroupDossierProps {
  group: ContractOverviewGroup;
  model: ContractGroupGraphModel;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onHoverNode(id: string | null): void;
  pinnedNodeId?: string | null | undefined;
  onPinNode?: ((id: string, kind: "endpoint" | "downstream") => void) | undefined;
  onInspectNode?: ((node: InspectorNode) => void) | undefined;
}

function resourceLocationLabel(file: string, line: number): string | null {
  const trimmed = file.trim();
  if (!trimmed) return null;
  const short = shortPath(trimmed, 28);
  return line > 0 ? `${short}:${line}` : short;
}

const noop = () => {};
const noopHover = (_id: string | null): void => {};

/** 鼠标单击组内接口行的延迟确认窗口：避免第一次单击换走列表后第二次点击落空，让真实双击可进 L3。 */
export const CONTRACT_ROW_SINGLE_CLICK_DELAY_MS = 260;

/** L2 分组档案：共性差异、共享资源与组内接口，和画布共享悬停与锁定状态。 */
export function ContractGroupDossier({
  group,
  model,
  recipe,
  onRecipe,
  onNode,
  onHoverNode = noopHover,
  pinnedNodeId = null,
  onPinNode = noop,
  onInspectNode = noop,
}: ContractGroupDossierProps) {
  const rowClickTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cancelPendingRowClick = () => {
    if (rowClickTimerRef.current !== null) {
      clearTimeout(rowClickTimerRef.current);
      rowClickTimerRef.current = null;
    }
  };
  useEffect(() => cancelPendingRowClick, []);

  return (
    <article className="contract-dossier contract-group-dossier" aria-label="分组档案">
      <header className="contract-detail-head">
        <div className="contract-dossier-title"><strong title={group.group.label}>{group.group.label}</strong></div>
        <div className="contract-dossier-meta tabular">
          {group.endpoints.length} 条接口 · {model.sharedResourceCount} 个共享下游资源
        </div>
      </header>
      {model.deviations.length > 0 && (
        <section className="contract-dossier-section contract-group-deviations" aria-label="同组共性差异">
          <h3>同组共性差异<span className="tabular">{model.deviations.length}</span></h3>
          {model.deviations.map((deviation) => (
            <div className="contract-deviation" key={deviation.serviceId}>
              <p>{deviation.message}</p>
              <div className="contract-deviation-links">
                {deviation.missingEndpoints.map((endpoint) => (
                  <button
                    type="button"
                    className="contract-link"
                    key={endpoint.id}
                    onMouseEnter={() => onHoverNode(endpoint.id)}
                    onMouseLeave={() => onHoverNode(null)}
                    onFocus={() => onHoverNode(endpoint.id)}
                    onBlur={() => onHoverNode(null)}
                    onClick={() => {
                      cancelPendingRowClick();
                      onRecipe(recipeForContractEndpoint(recipe, endpoint.id, group.group.id));
                    }}
                  >{endpoint.label}</button>
                ))}
              </div>
            </div>
          ))}
        </section>
      )}
      {model.sharedResources.length > 0 && (
        <section className="contract-dossier-section" aria-label="共享下游资源">
          <h3>共享下游资源<span className="tabular">{model.sharedResources.length}</span></h3>
          <ul className="contract-group-resource-list">
            {model.sharedResources.map((resource) => {
              const location = resourceLocationLabel(resource.file, resource.line);
              return (
                <li key={resource.id}>
                  <button
                    type="button"
                    title={resource.label}
                    onMouseEnter={() => onHoverNode(resource.id)}
                    onMouseLeave={() => onHoverNode(null)}
                    onFocus={() => onHoverNode(resource.id)}
                    onBlur={() => onHoverNode(null)}
                    onClick={() => {
                      cancelPendingRowClick();
                      onPinNode(resource.id, "downstream");
                      onNode(inspectorFromFlowNode({ ...resource.flowNode, label: resource.label }));
                    }}
                  >
                    <span className="contract-group-resource-ratio tabular">{resource.hitCount}/{model.endpointCount}</span>
                    <strong>{resource.label}</strong>
                    {location && <small>{location}</small>}
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {model.groupEndpoints.length > 0 && (
        <section className="contract-dossier-section" aria-label="组内接口">
          <h3>组内接口<span className="tabular">{model.groupEndpoints.length}</span></h3>
          <ul className="contract-group-endpoint-list">
            {model.groupEndpoints.map((item) => {
              const token = contractMethodToken(item.endpoint.protocol, item.endpoint.method);
              const pinned = pinnedNodeId === item.id;
              const flowAriaLabel = `查看 ${item.label} 单接口契约图`;
              return (
                <li key={item.id} className="contract-group-endpoint-item">
                  <button
                    type="button"
                    className={`contract-group-endpoint-main${pinned ? " is-pinned" : ""}`}
                    title={item.label}
                    aria-pressed={pinned}
                    onMouseEnter={() => onHoverNode(item.id)}
                    onMouseLeave={() => onHoverNode(null)}
                    onFocus={() => onHoverNode(item.id)}
                    onBlur={() => onHoverNode(null)}
                    onClick={(event) => {
                      const detail = event?.detail ?? 0;
                      // 第二击交给 onDoubleClick 处理；键盘/程序化激活 detail=0 立即锁定。
                      if (detail >= 2) {
                        cancelPendingRowClick();
                        return;
                      }
                      cancelPendingRowClick();
                      if (detail === 0) {
                        onInspectNode(inspectorFromEndpoint(item.endpoint));
                        onPinNode(item.id, "endpoint");
                        return;
                      }
                      rowClickTimerRef.current = setTimeout(() => {
                        rowClickTimerRef.current = null;
                        onInspectNode(inspectorFromEndpoint(item.endpoint));
                        onPinNode(item.id, "endpoint");
                      }, CONTRACT_ROW_SINGLE_CLICK_DELAY_MS);
                    }}
                    onDoubleClick={() => {
                      cancelPendingRowClick();
                      onRecipe(recipeForContractEndpoint(recipe, item.id, group.group.id));
                    }}
                  >
                    <span className={`contract-method-tag ${token.className}`}>{token.label}</span>
                    <code>{item.shortPath}</code>
                    {endpointIsDanger(item.endpoint) && <span className="contract-signal-dot tone-danger" aria-label="悬空" />}
                  </button>
                  <button
                    type="button"
                    className="contract-group-endpoint-open"
                    aria-label={flowAriaLabel}
                    title={flowAriaLabel}
                    onMouseEnter={() => onHoverNode(item.id)}
                    onMouseLeave={() => onHoverNode(null)}
                    onFocus={() => onHoverNode(item.id)}
                    onBlur={() => onHoverNode(null)}
                    onClick={(event) => {
                      event.stopPropagation();
                      cancelPendingRowClick();
                      onRecipe(recipeForContractEndpoint(recipe, item.id, group.group.id));
                    }}
                  >→</button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
    </article>
  );
}
