import { useMemo } from "react";
import type { ContractEndpointCard, ContractsView } from "../../../api/types";
import type { ViewRecipe } from "../../../state/recipe";
import type { InspectorNode } from "../../../shared/ui";
import {
  buildContractOverview,
  recipeForContractEndpoint,
  recipeForContractGroup,
  type ContractOverviewGroup,
} from "../contractsTopology";
import { buildContractGroupGraph } from "../contractsGroupGraph";
import { endpointIsDanger, visibleContractEndpoints } from "./catalog";
import {
  recipeForContractEvent,
  recipeForContractFlow,
  recipeForContractTable,
} from "./navigation";
import { ContractEndpointDossier } from "./EndpointDossier";
import { ContractOverviewDossier } from "./OverviewDossier";
import { ContractGroupDossier } from "./GroupDossier";

/** 与画布当前 L2 派生数据同构的输入；只按结构与当前 recipe/组/筛选精确核对后使用。 */
export interface ContractL2GroupPayload {
  group: ContractOverviewGroup["group"];
  endpoints: ContractEndpointCard[];
  contractSearch: string;
  contractProtocols: ViewRecipe["contractProtocols"];
  contractSignal: ViewRecipe["contractSignal"];
  status: "ready" | "loading" | "error";
  message: string | null;
}

export interface ContractDossierPanelProps {
  view: ContractsView;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onHoverNode?(id: string | null): void;
  l2GroupData?: ContractL2GroupPayload | null;
  pinnedNodeId?: string | null | undefined;
  onPinNode?: ((id: string, kind: "endpoint" | "downstream") => void) | undefined;
  onClearPinnedNode?: (() => void) | undefined;
  onInspectNode?: ((node: InspectorNode) => void) | undefined;
}

function sameProtocolSelection(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value) => right.includes(value));
}

function filterL2GroupEndpoints(
  endpoints: readonly ContractEndpointCard[],
  recipe: ViewRecipe,
): ContractEndpointCard[] {
  return visibleContractEndpoints(endpoints, recipe.contractSearch).filter((endpoint) => {
    if (recipe.contractProtocols.length > 0 && !recipe.contractProtocols.includes(endpoint.protocol)) return false;
    switch (recipe.contractSignal) {
      case null:
        return true;
      case "dangling":
        return endpointIsDanger(endpoint);
      case "read_write":
        return endpoint.signals.read_method_has_write_effect !== null;
      case "overlap":
        return endpoint.signals.similar_endpoints.length > 0;
      case "cross_domain":
        return endpoint.signals.cross_domain_drift.length > 0;
      case "deprecated":
        return endpoint.deprecated;
      case "unused":
        return endpoint.signals.zero_in_repo_callers;
    }
  });
}

export function contractL2PayloadMatchesRecipe(
  l2GroupData: ContractL2GroupPayload | null | undefined,
  recipe: ViewRecipe,
): l2GroupData is ContractL2GroupPayload {
  return recipe.contractDisplay === "group"
    && l2GroupData != null
    && l2GroupData.group.id === recipe.contractGroup
    && l2GroupData.contractSearch === recipe.contractSearch
    && l2GroupData.contractSignal === recipe.contractSignal
    && sameProtocolSelection(l2GroupData.contractProtocols, recipe.contractProtocols);
}

export interface ContractL2GroupContext {
  payloadMatches: boolean;
  endpoints: ContractEndpointCard[];
  groupEntry: ContractOverviewGroup | null;
}

function endpointInL2Group(
  endpoint: ContractEndpointCard,
  group: ContractOverviewGroup["group"],
): boolean {
  if ((endpoint.group_ids?.length ?? 0) > 0) return endpoint.group_ids!.includes(group.id);
  if (group.domain_id !== null && endpoint.domain_id === group.domain_id) return true;
  if (group.route_files.length > 0 && group.route_files.includes(endpoint.file)) return true;
  const isPathGroup = group.id.startsWith("contract-group:http:")
    || group.id.startsWith("contract-group:rpc:")
    || group.id.startsWith("contract-group:mcp:");
  return Boolean(isPathGroup && group.prefix && endpoint.path.startsWith(group.prefix));
}

function l2GroupEntry(
  group: ContractOverviewGroup["group"],
  endpoints: ContractEndpointCard[],
): ContractOverviewGroup {
  return {
    group,
    endpoints,
    downstreamServiceCount: new Set(
      endpoints.flatMap((endpoint) => (
        endpoint.flow.nodes.filter((node) => node.role === "service").map((node) => node.id)
      )),
    ).size,
  };
}

/** 当前 L2 精确分组的可见成员与分组条目：payload 匹配优先，否则回落主 projection 当前组（绝不取第一组）。 */
export function resolveContractL2GroupContext(
  view: ContractsView,
  recipe: ViewRecipe,
  l2GroupData: ContractL2GroupPayload | null = null,
): ContractL2GroupContext {
  const payloadMatches = contractL2PayloadMatchesRecipe(l2GroupData, recipe);
  if (payloadMatches) {
    return {
      payloadMatches: true,
      endpoints: l2GroupData.endpoints,
      groupEntry: l2GroupEntry(l2GroupData.group, l2GroupData.endpoints),
    };
  }
  const groupCard = view.groups.find((group) => group.id === recipe.contractGroup) ?? null;
  const members = groupCard
    ? filterL2GroupEndpoints(view.endpoints, recipe).filter((endpoint) => endpointInL2Group(endpoint, groupCard))
    : [];
  const groupEntry = groupCard && members.length > 0 ? l2GroupEntry(groupCard, members) : null;
  return {
    payloadMatches: false,
    endpoints: groupEntry?.endpoints ?? [],
    groupEntry,
  };
}

/** 仅当 pinned id 是当前 L2 可见组内接口时返回该接口（右栏 label 与面板内容共用同一判定）。 */
export function pinnedEndpointInContractGroup(
  view: ContractsView,
  recipe: ViewRecipe,
  l2GroupData: ContractL2GroupPayload | null,
  pinnedNodeId: string | null,
): ContractEndpointCard | null {
  if (recipe.contractDisplay !== "group" || pinnedNodeId === null || recipe.contractGroup === null) return null;
  const context = resolveContractL2GroupContext(view, recipe, l2GroupData);
  if (!context.groupEntry) return null;
  return context.endpoints.find((endpoint) => endpoint.id === pinnedNodeId) ?? null;
}

const noop = () => {};
const noopHover = (_id: string | null): void => {};

/** 右栏三层档案装配；层级由 Recipe 决定，L2 锁定的组内接口原地复用完整接口档案。 */
export function ContractDossierPanel({
  view,
  recipe,
  onRecipe,
  onNode,
  onHoverNode = noopHover,
  l2GroupData = null,
  pinnedNodeId = null,
  onPinNode = noop,
  onClearPinnedNode = noop,
  onInspectNode = noop,
}: ContractDossierPanelProps) {
  const visible = useMemo(
    () => visibleContractEndpoints(view.endpoints, recipe.contractSearch),
    [view.endpoints, recipe.contractSearch],
  );
  const overview = useMemo(() => buildContractOverview(view, visible), [view, visible]);
  const l2Context = useMemo(
    () => resolveContractL2GroupContext(view, recipe, l2GroupData),
    [
      view,
      recipe.contractDisplay,
      recipe.contractGroup,
      recipe.contractSearch,
      recipe.contractSignal,
      recipe.contractProtocols,
      l2GroupData,
    ],
  );
  const groupModel = useMemo(
    () => buildContractGroupGraph(l2Context.endpoints),
    [l2Context.endpoints],
  );
  const pinnedGroupEndpoint = recipe.contractDisplay === "group"
    && pinnedNodeId !== null
    && l2Context.groupEntry !== null
    ? l2Context.endpoints.find((endpoint) => endpoint.id === pinnedNodeId) ?? null
    : null;

  const selectEndpoint = (endpointId: string) => {
    const target = view.endpoints.find((endpoint) => endpoint.id === endpointId);
    const targetGroup = target?.group_ids?.[0]
      ?? overview.groups.find((group) => group.endpoints.some((endpoint) => endpoint.id === endpointId))?.group.id
      ?? null;
    onRecipe(recipeForContractEndpoint(recipe, endpointId, targetGroup));
  };
  const openTable = (tableId: string) => onRecipe(recipeForContractTable(recipe, tableId));
  const openEvent = (eventId: string) => onRecipe(recipeForContractEvent(recipe, eventId));

  if (recipe.contractDisplay === "overview") {
    return <ContractOverviewDossier model={overview} recipe={recipe} onRecipe={onRecipe} />;
  }
  if (recipe.contractDisplay === "group") {
    if (pinnedGroupEndpoint) {
      const currentGroupId = recipe.contractGroup
        ?? l2GroupData?.group.id
        ?? pinnedGroupEndpoint.group_ids?.[0]
        ?? null;
      return (
        <ContractEndpointDossier
          endpoint={pinnedGroupEndpoint}
          view={view}
          onNode={onNode}
          onExpandFlow={(handlerId) => onRecipe(recipeForContractFlow(recipe, handlerId))}
          onSelectEndpoint={selectEndpoint}
          onOpenTable={openTable}
          onOpenEvent={openEvent}
          lockedInGroup
          onBackToGroup={onClearPinnedNode}
          onOpenEndpointFlow={() => onRecipe(recipeForContractEndpoint(
            recipe,
            pinnedGroupEndpoint.id,
            currentGroupId,
          ))}
        />
      );
    }
    if (l2Context.payloadMatches && l2GroupData) {
      if (l2GroupData.endpoints.length === 0) {
        if (l2GroupData.status === "loading") {
          return <div className="contract-dossier-empty" role="status">正在加载当前分组的完整接口，请稍候…</div>;
        }
        if (l2GroupData.status === "error") {
          return (
            <div className="contract-dossier-empty" role="alert">
              当前分组接口加载失败{l2GroupData.message ? `：${l2GroupData.message}` : ""}。主目录与分组选择仍可使用。
            </div>
          );
        }
        return <div className="contract-dossier-empty">当前筛选条件下，该分组没有可显示的接口端点。</div>;
      }
      const groupDossier = (
        <ContractGroupDossier
          group={l2Context.groupEntry!}
          model={groupModel}
          recipe={recipe}
          onRecipe={onRecipe}
          onNode={onNode}
          onHoverNode={onHoverNode}
          pinnedNodeId={pinnedNodeId}
          onPinNode={onPinNode}
          onInspectNode={onInspectNode}
        />
      );
      if (l2GroupData.status === "loading") {
        return (
          <>
            <p className="contract-fact" role="status">正在补充当前分组接口，当前显示已加载的 {l2GroupData.endpoints.length} 个接口…</p>
            {groupDossier}
          </>
        );
      }
      if (l2GroupData.status === "error") {
        return (
          <>
            <p className="contract-fact" role="alert">部分接口补充失败{l2GroupData.message ? `：${l2GroupData.message}` : ""}，当前显示已加载接口。</p>
            {groupDossier}
          </>
        );
      }
      return groupDossier;
    }
    const activeGroup = l2Context.groupEntry;
    if (!activeGroup) {
      const message = recipe.contractGroup === null
        ? "请在左侧选择一个分组查看分组档案。"
        : visible.length === 0
          ? "当前筛选条件下没有可展示的分组，请调整筛选条件或在左侧重新选择分组。"
          : "所选分组不在当前可见分组中，请在左侧重新选择一个分组。";
      return <div className="contract-dossier-empty">{message}</div>;
    }
    return (
      <ContractGroupDossier
        group={activeGroup}
        model={groupModel}
        recipe={recipe}
        onRecipe={onRecipe}
        onNode={onNode}
        onHoverNode={onHoverNode}
        pinnedNodeId={pinnedNodeId}
        onPinNode={onPinNode}
        onInspectNode={onInspectNode}
      />
    );
  }
  if (recipe.contractEndpoint === null) {
    return <div className="contract-dossier-empty">请在左侧选择一条接口端点查看接口档案。</div>;
  }
  const selected = visible.find((endpoint) => endpoint.id === recipe.contractEndpoint) ?? null;
  if (!selected) {
    const excludedByFilter = view.endpoints.some((endpoint) => endpoint.id === recipe.contractEndpoint);
    return (
      <div className="contract-dossier-empty">
        {excludedByFilter
          ? "所选接口已被当前筛选条件隐藏，请调整筛选条件或重新选择接口。"
          : "所选接口不在当前契约投影中，请在左侧重新选择一条接口。"}
      </div>
    );
  }
  const returnGroup = recipe.contractGroup
    ?? selected.group_ids?.[0]
    ?? overview.groups[0]?.group.id
    ?? null;
  return (
    <ContractEndpointDossier
      endpoint={selected}
      view={view}
      onNode={onNode}
      onExpandFlow={(handlerId) => onRecipe(recipeForContractFlow(recipe, handlerId))}
      onSelectEndpoint={selectEndpoint}
      {...(returnGroup ? { onBackGroup: () => onRecipe(recipeForContractGroup(recipe, returnGroup)) } : {})}
      onOpenTable={openTable}
      onOpenEvent={openEvent}
    />
  );
}
