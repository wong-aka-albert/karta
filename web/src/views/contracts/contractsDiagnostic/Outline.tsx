import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { ContractEndpointCard, ContractGroupBy, ContractGroupCard, ContractsView } from "../../../api/types";
import type { ViewRecipe } from "../../../state/recipe";
import {
  recipeForContractGroup,
} from "../contractsTopology";
import {
  CONTRACT_GROUP_BY_OPTIONS,
  buildCatalogSections,
  commonRoutePrefix,
  commonUrlPrefix,
  compactEndpointPath,
  contractMethodToken,
  endpointBadges,
  endpointIsDanger,
  readContractSignalInventory,
  stableContractSignalOptions,
  visibleContractEndpoints,
  type CatalogSection,
  type ContractSignalInventory,
} from "./catalog";
import {
  recipeForContractCatalogEndpoint,
  recipeWithContractGroupBy,
  recipeWithContractSearch,
  recipeWithContractSignal,
} from "./navigation";

export interface ContractsOutlineProps {
  view: ContractsView | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  /** 视图自治左栏在芯片与目录之间插入的解析选项。 */
  children?: ReactNode;
}

interface OutlineTreeSection {
  /** 真实后端分组；无对应真实分组ID 的临时兜底桶为 null（不伪造可导航组 ID）。 */
  group: ContractGroupCard | null;
  foldKey: string;
  label: string;
  endpoints: ContractEndpointCard[];
  danglingCount: number;
}

function isUnresolvedGroup(group: ContractGroupCard): boolean {
  return group.label.trim() === "未解析路由" || group.id.includes(":unresolved");
}

/** 左栏与中栏同一当前筛选口径：协议/信号在后端响应返回前先按 recipe 精确收窄。 */
function filterOutlineEndpoints(endpoints: readonly ContractEndpointCard[], recipe: ViewRecipe): ContractEndpointCard[] {
  const visible = visibleContractEndpoints(endpoints, recipe.contractSearch);
  const protocols = new Set(recipe.contractProtocols);
  return visible.filter((endpoint) => {
    if (protocols.size > 0 && !protocols.has(endpoint.protocol)) return false;
    switch (recipe.contractSignal) {
      case null: return true;
      case "dangling": return endpoint.health === "dangling_client" || endpoint.signals.dangling_client;
      case "read_write": return endpoint.signals.read_method_has_write_effect !== null;
      case "overlap": return endpoint.signals.similar_endpoints.length > 0;
      case "cross_domain": return endpoint.signals.cross_domain_drift.length > 0;
      case "deprecated": return endpoint.deprecated;
      case "unused": return endpoint.signals.zero_in_repo_callers;
    }
  });
}

function toTreeSection(section: CatalogSection): OutlineTreeSection {
  return {
    group: section.group,
    foldKey: section.group.id,
    label: section.group.label,
    endpoints: section.endpoints,
    danglingCount: section.group.signal_counts.dangling,
  };
}

/**
 * 完整过滤分组目录：始终只按 group_ids/分组集合归组，绝不因 contractGroup 裁掉其它组。
 * 未解析路由组恒置顶；未归组的悬空行归入置顶桶而不重复出现。
 */
function buildOutlineTreeSections(
  groups: readonly ContractGroupCard[],
  visibleEndpoints: readonly ContractEndpointCard[],
): OutlineTreeSection[] {
  const { sections, ungrouped } = buildCatalogSections(groups, visibleEndpoints);
  const realUnresolved = sections.filter(({ group }) => isUnresolvedGroup(group));
  const normalSections = sections.filter(({ group }) => !isUnresolvedGroup(group));
  const looseDangling = ungrouped.filter(endpointIsDanger);
  const result: OutlineTreeSection[] = [];

  if (realUnresolved.length > 0 || looseDangling.length > 0) {
    const firstGroup = realUnresolved[0]?.group ?? null;
    const merged = new Map<string, ContractEndpointCard>();
    for (const section of realUnresolved) for (const endpoint of section.endpoints) merged.set(endpoint.id, endpoint);
    for (const endpoint of looseDangling) merged.set(endpoint.id, endpoint);
    const endpoints = [...merged.values()];
    result.push({
      group: firstGroup,
      foldKey: firstGroup?.id ?? "unresolved-routes",
      label: "未解析路由",
      endpoints,
      danglingCount: endpoints.filter(endpointIsDanger).length,
    });
  }

  for (const section of normalSections) result.push(toTreeSection(section));
  const looseOthers = ungrouped.filter((endpoint) => !endpointIsDanger(endpoint));
  if (looseOthers.length > 0) {
    result.push({
      group: null,
      foldKey: "ungrouped-other-endpoints",
      label: "其他端点",
      endpoints: looseOthers,
      danglingCount: 0,
    });
  }
  return result;
}

export function ContractsOutline({ view, recipe, onRecipe, children }: ContractsOutlineProps) {
  const [expandedOverrides, setExpandedOverrides] = useState<Record<string, boolean>>({});
  const [signalInventory, setSignalInventory] = useState<ContractSignalInventory>({});
  const activeGroupId = recipe.contractGroup;
  const hasSearch = recipe.contractSearch.trim().length > 0;

  const visibleEndpoints = useMemo(
    () => (view ? filterOutlineEndpoints(view.endpoints, recipe) : []),
    [
      view,
      recipe.contractSearch,
      recipe.contractProtocols,
      recipe.contractSignal,
    ],
  );
  const treeSections = useMemo(
    () => (view ? buildOutlineTreeSections(view.groups, visibleEndpoints) : []),
    [view, visibleEndpoints],
  );
  const selectedEndpoint = useMemo(
    () => (recipe.contractDisplay === "endpoint" && recipe.contractEndpoint !== null
      ? visibleEndpoints.find((endpoint) => endpoint.id === recipe.contractEndpoint) ?? null
      : null),
    [visibleEndpoints, recipe.contractDisplay, recipe.contractEndpoint],
  );

  const sharedPrefix = useMemo(
    () => commonRoutePrefix(treeSections.filter((section) => section.label !== "未解析路由").map((section) => section.label)),
    [treeSections],
  );

  // 默认展开优先悬空的组、前 3 个组、当前组及当前精确选中端点所在组；搜索命中组默认展开。
  // 折叠覆盖始终按 foldKey 独立保留：切组或搜索不会清掉其它组的显式折展状态。
  const defaultExpandedIds = useMemo(() => {
    const ids = new Set<string>();
    if (hasSearch) {
      for (const section of treeSections) ids.add(section.foldKey);
    } else {
      const ordered = [
        ...treeSections.filter((section) => section.danglingCount > 0),
        ...treeSections.filter((section) => section.danglingCount === 0),
      ];
      for (const section of ordered.slice(0, 3)) ids.add(section.foldKey);
    }
    if (activeGroupId !== null) {
      const active = treeSections.find((section) => section.group?.id === activeGroupId);
      if (active) ids.add(active.foldKey);
    }
    if (selectedEndpoint) {
      for (const section of treeSections) {
        if (section.endpoints.some((endpoint) => endpoint.id === selectedEndpoint.id)) ids.add(section.foldKey);
      }
    }
    return ids;
  }, [treeSections, activeGroupId, hasSearch, selectedEndpoint]);

  const hasDomains = useMemo(
    () => (view
      ? view.endpoints.some((endpoint) => endpoint.domain_id !== null)
        || view.groups.some((group) => group.domain_id !== null)
      : true),
    [view],
  );
  const effectiveGroupBy = recipe.contractGroupBy === "domain" && !hasDomains
    ? "route_file"
    : recipe.contractGroupBy;

  // 仅在新响应确实来自未筛选查询时刷新信号全集基线（SSR 不执行 effect）。
  useEffect(() => {
    if (!view || recipe.contractSignal !== null) return;
    setSignalInventory(readContractSignalInventory(view));
  }, [view, recipe.contractSignal]);

  const signalOptions = useMemo(
    () => (view ? stableContractSignalOptions(view, recipe.contractSignal, signalInventory) : []),
    [view, recipe.contractSignal, signalInventory],
  );

  const toggleSection = (foldKey: string, currentlyExpanded: boolean) => {
    setExpandedOverrides((prev) => ({ ...prev, [foldKey]: !currentlyExpanded }));
  };

  const renderTreeRows = (endpoints: readonly ContractEndpointCard[], sectionGroupId: string | null) => {
    const urlPrefix = commonUrlPrefix(endpoints.map((endpoint) => endpoint.path));
    const pathPrefix = urlPrefix || sharedPrefix;
    return endpoints.map((endpoint) => {
      const token = contractMethodToken(endpoint.protocol, endpoint.method);
      const badges = endpointBadges(endpoint);
      const topBadge = badges[0] ?? null;
      const displayPath = compactEndpointPath(endpoint.path, pathPrefix);
      const selectedRow = recipe.contractDisplay === "endpoint"
        && recipe.contractEndpoint !== null
        && endpoint.id === recipe.contractEndpoint;
      const danger = endpointIsDanger(endpoint);
      return (
        <button
          key={endpoint.id}
          type="button"
          className={`contract-tree-row${selectedRow ? " is-selected" : ""}${danger ? " is-danger" : ""}`}
          aria-pressed={selectedRow}
          title={topBadge ? `${endpoint.label} · ${badges.map((badge) => badge.label).join(" · ")}` : endpoint.label}
          onClick={() => onRecipe(recipeForContractCatalogEndpoint(
            recipe,
            endpoint.id,
            sectionGroupId,
            endpoint.group_ids ?? [],
          ))}
        >
          <span className={`contract-method-tag ${token.className}`}>{token.label}</span>
          <code className="contract-tree-path">{displayPath}</code>
          {topBadge && (
            <span
              className={`contract-signal-dot ${topBadge.tone === "danger" ? "tone-danger" : "tone-warn"}`}
              aria-label={topBadge.label}
              title={topBadge.label}
            />
          )}
        </button>
      );
    });
  };

  if (!view) {
    return (
      <div className="contracts-outline">
        <p className="contract-fact">正在加载接口目录…</p>
      </div>
    );
  }

  return (
    <div className="contracts-outline">
      <div className="contracts-outline-tools">
        <div className="contracts-search">
          <input
            className="contracts-search-input"
            type="text"
            value={recipe.contractSearch}
            placeholder="搜索路径 / 函数 / 表…"
            aria-label="搜索接口"
            onChange={(event) => onRecipe(recipeWithContractSearch(recipe, event.target.value))}
          />
          {recipe.contractSearch && (
            <button
              type="button"
              className="contracts-search-clear"
              aria-label="清空搜索"
              onClick={() => onRecipe(recipeWithContractSearch(recipe, ""))}
            >×</button>
          )}
        </div>
        <select
          className="contracts-group-by"
          aria-label="分组方式"
          value={effectiveGroupBy}
          onChange={(event) => {
            setExpandedOverrides({});
            onRecipe(recipeWithContractGroupBy(recipe, event.target.value as ContractGroupBy));
          }}
        >
          {CONTRACT_GROUP_BY_OPTIONS.map((option) => {
            if (option.value === "domain" && !hasDomains) return null;
            return <option key={option.value} value={option.value}>{option.label}</option>;
          })}
        </select>
      </div>

      {signalOptions.length > 0 && (
        <div className="contracts-signals" role="group" aria-label="异常与治理筛选">
          {signalOptions.map(({ chip, count }) => {
            const active = recipe.contractSignal === chip.signal;
            return (
              <button
                key={chip.signal}
                type="button"
                className={`contract-signal-chip${active ? " active" : ""}`}
                aria-pressed={active}
                onClick={() => onRecipe(recipeWithContractSignal(recipe, chip.signal))}
              >
                <span>{chip.label}</span><span className="tabular">{count}</span>
              </button>
            );
          })}
        </div>
      )}

      {children}

      <div className="contracts-outline-tree" role="list" aria-label="接口目录">
        {treeSections.length === 0 && (
          <p className="contract-fact">没有符合筛选条件的接口</p>
        )}
        {treeSections.map((section) => {
          const group = section.group;
          const expanded = expandedOverrides[section.foldKey]
            ?? defaultExpandedIds.has(section.foldKey);
          const activeGroup = recipe.contractDisplay === "group" && group !== null && activeGroupId === group.id;
          const strippedLabel = sharedPrefix && section.label.startsWith(sharedPrefix)
            ? section.label.slice(sharedPrefix.length)
            : section.label;
          const accessibleGroupLabel = section.label === "未解析路由" ? "未解析路由" : strippedLabel;
          return (
            <section
              key={section.foldKey}
              className="contract-tree-group"
              role="listitem"
            >
              <div className={`contract-tree-head${activeGroup ? " is-active-group" : ""}`}>
                <button
                  type="button"
                  className="contract-dir-fold"
                  aria-label={`${expanded ? "折叠" : "展开"}${accessibleGroupLabel}`}
                  aria-expanded={expanded}
                  onClick={(event) => {
                    event.stopPropagation();
                    toggleSection(section.foldKey, expanded);
                  }}
                >
                  <span className="contract-dir-chevron" aria-hidden="true">{expanded ? "▾" : "▸"}</span>
                </button>
                {group ? (
                  <button
                    type="button"
                    className={`contract-tree-group-link${activeGroup ? " is-active-group" : ""}`}
                    title={`${group.label} · 查看分组共享下游`}
                    aria-current={activeGroup ? "true" : undefined}
                    onClick={() => onRecipe(recipeForContractGroup(recipe, group.id))}
                  >
                    <span className="contract-tree-label">{accessibleGroupLabel}</span>
                    {section.danglingCount > 0 && (
                      <span className="contract-tree-danger tabular" title={`${section.danglingCount} 个悬空调用`}>
                        悬空 {section.danglingCount}
                      </span>
                    )}
                    <span className="contract-dir-count tabular">{section.endpoints.length}</span>
                  </button>
                ) : (
                  <span className="contract-tree-group-link">
                    <span className="contract-tree-label">{accessibleGroupLabel}</span>
                    <span className="contract-dir-count tabular">{section.endpoints.length}</span>
                  </span>
                )}
              </div>
              {expanded && renderTreeRows(section.endpoints, group?.id ?? activeGroupId)}
            </section>
          );
        })}
        {view.truncated && (
          <div className="contract-catalog-truncated" role="status">
            <span className="tabular">已显示 {view.endpoints.length}/{view.total_count}</span>
            {recipe.contractLimit < 200 && (
              <button
                type="button"
                className="contract-link"
                onClick={() => onRecipe({
                  ...recipe,
                  contractLimit: Math.min(200, recipe.contractLimit + 100),
                })}
              >继续加载</button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
