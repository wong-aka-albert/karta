/**
 * 统一业务流程视图（`#v=flow`）：入口全景 L1 → API 分组 L2A / 异步事件 L2B → 单入口全貌 L3。
 *
 * 三投影（Contracts / Events / BusinessFlow）独立请求、独立报错；任何一投影失败只影响
 * 自己那一类目录与画布，不白屏其他投影。展开函数 ID 是独立非 URL 状态，切换层级/入口即清空。
 */
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type {
  BusinessFlowView,
  ContractParams,
  ContractsView,
  DataClient,
  EventsView,
  EventsParams,
  PathEdge,
} from "../../api/types";
import {
  MetricsPopover,
  ViewContextPath,
  ViewShell,
  type ContextPathItem,
} from "../../components/shell/ViewShell";
import { flowParams } from "../../state/params";
import type { ViewRecipe } from "../../state/recipe";
import { analysisModeLabel, flowBanners, entryKindLabel } from "../../shared/flowShared";
import { shortPath, truncateReasonLabel, type InspectorNode } from "../../shared/ui";
import { buildContractOverview } from "../../shared/contractsTopology";
import { sliceEventsByChannel } from "../../shared/eventsProjection";
import { resetFlowPortExpansionAll } from "../../shared/flowPortExpansion";
export { flowPortExpansionAll } from "../../shared/flowPortExpansion";
import { FlowEventsGraph } from "./FlowEventsGraph";
import { FlowExecutionCanvas } from "./FlowExecutionCanvas";
import { FlowGroupGraph } from "./FlowGroupGraph";
import { FlowOverviewGrid } from "./FlowOverviewGrid";

export interface FlowViewProps {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  searchQuery?: string;
  outcomeLockedId?: string | null;
  outcomeHoveredId?: string | null;
  onOutcomeLock?(id: string | null): void;
  onViewData?(view: BusinessFlowView | null): void;
  onFlowData?(view: BusinessFlowView | null): void;
  onContractsData?(view: ContractsView | null): void;
  onEventsData?(view: EventsView | null): void;
}

interface Loaded<T> {
  data: T | null;
  loading: boolean;
  error: string | null;
}

function loaded<T>(data: T | null = null): Loaded<T> {
  return { data, loading: data === null, error: null };
}

function messageOf(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

/** 图代次 → 三投影缓存键前缀；静态离线图没有代次，固定为 static。 */
export function flowGenerationKey(generation: number | null | undefined): string {
  return generation === null || generation === undefined ? "static" : String(generation);
}

/** 单入口三投影缓存键：代次 + 投影类别 + 请求参数；代次变化必然落到新键。 */
export function flowProjectionCacheKey(
  generationKey: string,
  kind: "contracts" | "events" | "flow",
  params: unknown,
): string {
  return `${generationKey}:${kind}:${JSON.stringify(params)}`;
}

/** 降级/截断/源码过期横幅（统一 Flow L3 仍使用同一诚实口径）。 */
export function FlowBanners({ view }: { view: BusinessFlowView }) {
  const banners = flowBanners(view);
  if (banners.length === 0) return null;
  return (
    <div className="flow-banners">
      {banners.map((banner) => (
        <div key={`${banner.tone}:${banner.title}`} className={`flow-banner tone-${banner.tone}`}>
          <strong>{banner.title}</strong>
          <span>{banner.detail}</span>
        </div>
      ))}
    </div>
  );
}

/**
 * 终态路径高亮优先级：单击锁定优先于悬停预览（锁定后悬停不破锁）；
 * 两者都必须仍存在于当前终态集合，切换入口/代次后失效的 id 自动回落。
 */
export function activeOutcomeId(
  outcomes: readonly { id: string }[],
  lockedId: string | null,
  hoveredId: string | null,
): string | null {
  const known = (candidate: string | null): string | null => (
    candidate !== null && outcomes.some((outcome) => outcome.id === candidate) ? candidate : null
  );
  return known(lockedId) ?? known(hoveredId);
}

function contextItems(
  recipe: ViewRecipe,
  contracts: ContractsView | null,
  events: EventsView | null,
  flow: BusinessFlowView | null,
  onRecipe: (recipe: ViewRecipe) => void,
): ContextPathItem[] {
  const root: ContextPathItem = {
    label: "入口全景",
    title: "返回入口全景（三投影入口）",
    onClick: () => onRecipe({
      ...recipe,
      view: "flow",
      flowLevel: "overview",
      flowGroup: null,
      flowTopic: null,
      focus: null,
    }),
  };
  if (recipe.flowLevel === "group") {
    const group = contracts ? buildContractOverview(contracts, contracts.endpoints).groups.find((item) => item.group.id === recipe.flowGroup) : null;
    return [root, { label: group?.group.label ?? recipe.flowGroup ?? "接口分组", current: true }];
  }
  if (recipe.flowLevel === "events") {
    const channel = events?.channels.find((item) => item.id === recipe.flowTopic);
    const base: ContextPathItem[] = recipe.flowTopic
      ? [root, {
        label: "异步事件",
        title: "清除通道聚焦，查看全部事件拓扑",
        onClick: () => onRecipe({ ...recipe, flowLevel: "events", flowTopic: null, focus: null }),
      }, { label: channel?.topic ?? recipe.flowTopic, current: true }]
      : [root, { label: "异步事件", current: true }];
    return base;
  }
  if (recipe.flowLevel === "entry") {
    const items: ContextPathItem[] = [root];
    if (recipe.flowGroup) {
      const group = contracts ? buildContractOverview(contracts, contracts.endpoints).groups.find((item) => item.group.id === recipe.flowGroup) : null;
      items.push({
        label: group?.group.label ?? recipe.flowGroup,
        title: "返回该接口分组",
        onClick: () => onRecipe({ ...recipe, flowLevel: "group", flowGroup: recipe.flowGroup, focus: null }),
      });
    } else if (recipe.flowTopic) {
      const channel = events?.channels.find((item) => item.id === recipe.flowTopic);
      items.push({
        label: channel?.topic ?? recipe.flowTopic,
        title: "返回该事件通道拓扑",
        onClick: () => onRecipe({ ...recipe, flowLevel: "events", flowTopic: recipe.flowTopic, focus: null }),
      });
    }
    const entryLabel = flow?.entry?.id === recipe.focus
      ? flow.entry.label
      : flow?.tasks?.find((task) => task.id === recipe.focus)?.label
        ?? flow?.candidates.find((candidate) => candidate.id === recipe.focus)?.label
        ?? recipe.focus ?? "入口";
    items.push({ label: entryLabel, current: true, title: recipe.focus ?? entryLabel });
    return items;
  }
  return [{ label: "入口全景", current: true, title: "当前根：对外接口 · 异步事件 · 核心任务" }];
}

export function FlowView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  searchQuery = "",
  outcomeLockedId = null,
  outcomeHoveredId = null,
  onOutcomeLock,
  onViewData,
  onFlowData,
  onContractsData,
  onEventsData,
}: FlowViewProps) {
  const cacheRef = useRef<Map<string, unknown>>(new Map());
  const [retryTick, setRetryTick] = useState(0);
  const [contractsState, setContractsState] = useState<Loaded<ContractsView>>(() => loaded());
  const [eventsState, setEventsState] = useState<Loaded<EventsView>>(() => loaded());
  const [flowState, setFlowState] = useState<Loaded<BusinessFlowView>>(() => loaded());
  const [expandedState, setExpandedState] = useState<{ scope: string; ids: string[] }>({ scope: "", ids: [] });
  const scope = `${recipe.flowLevel}\u0000${recipe.focus ?? ""}`;
  const expandedFns = expandedState.scope === scope ? expandedState.ids : [];
  /** HTTP 客户端从每个响应头取得图代次；WASM 静态图没有代次，保持 undefined。 */
  const generation = client.generation ?? null;
  const generationKey = flowGenerationKey(generation);

  const scopeRef = useRef(scope);
  useEffect(() => {
    if (scopeRef.current === scope) return;
    scopeRef.current = scope;
    setExpandedState({ scope: "", ids: [] });
    resetFlowPortExpansionAll();
  }, [scope]);

  useEffect(() => {
    cacheRef.current.clear();
    setExpandedState({ scope: "", ids: [] });
    resetFlowPortExpansionAll();
  }, [client, generationKey]);

  const contractParams = useMemo<ContractParams>(() => ({
    hide_tests: recipe.flowHideTests,
    extracted_only: recipe.filters.extracted_only,
    relations: ["calls_endpoint", "handled_by"],
    protocols: [],
    health: [],
    scope: null,
    path_prefix: null,
    group_by: recipe.flowGroupBy,
    signal: null,
    group: null,
    limit: 200,
  }), [recipe.flowGroupBy, recipe.flowHideTests, recipe.filters.extracted_only]);
  const eventsParamsValue = useMemo<EventsParams>(() => ({
    hide_tests: recipe.flowHideTests,
    extracted_only: recipe.filters.extracted_only,
    relations: ["publishes_event", "subscribes_event"],
    brokers: [],
    health: [],
    scope: null,
    topic_prefix: null,
    limit: 200,
  }), [recipe.flowHideTests, recipe.filters.extracted_only]);
  const flowParamsValue = useMemo(
    () => flowParams(recipe, expandedFns),
    // expandedFns derived from expandedState; string identity below captures it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [recipe, expandedFns.join("\u0000")],
  );

  useEffect(() => {
    const cacheKey = flowProjectionCacheKey(generationKey, "contracts", contractParams);
    const cached = cacheRef.current.get(cacheKey) as ContractsView | undefined;
    if (cached) {
      setContractsState({ data: cached, loading: false, error: null });
      return;
    }
    let cancelled = false;
    setContractsState((previous) => ({ data: previous.data, loading: true, error: null }));
    void client.contracts(contractParams).then((data) => {
      cacheRef.current.set(cacheKey, data);
      if (!cancelled) setContractsState({ data, loading: false, error: null });
    }).catch((reason: unknown) => {
      if (!cancelled) setContractsState({ data: null, loading: false, error: messageOf(reason) });
    });
    return () => { cancelled = true; };
  }, [client, contractParams, generationKey, retryTick]);

  useEffect(() => {
    const cacheKey = flowProjectionCacheKey(generationKey, "events", eventsParamsValue);
    const cached = cacheRef.current.get(cacheKey) as EventsView | undefined;
    if (cached) {
      setEventsState({ data: cached, loading: false, error: null });
      return;
    }
    let cancelled = false;
    setEventsState((previous) => ({ data: previous.data, loading: true, error: null }));
    void client.events(eventsParamsValue).then((data) => {
      cacheRef.current.set(cacheKey, data);
      if (!cancelled) setEventsState({ data, loading: false, error: null });
    }).catch((reason: unknown) => {
      if (!cancelled) setEventsState({ data: null, loading: false, error: messageOf(reason) });
    });
    return () => { cancelled = true; };
  }, [client, eventsParamsValue, generationKey, retryTick]);

  useEffect(() => {
    const cacheKey = flowProjectionCacheKey(generationKey, "flow", flowParamsValue);
    const cached = cacheRef.current.get(cacheKey) as BusinessFlowView | undefined;
    if (cached) {
      setFlowState({ data: cached, loading: false, error: null });
      return;
    }
    let cancelled = false;
    setFlowState((previous) => ({ data: previous.data, loading: true, error: null }));
    void client.flow(flowParamsValue).then((data) => {
      cacheRef.current.set(cacheKey, data);
      if (!cancelled) setFlowState({ data, loading: false, error: null });
    }).catch((reason: unknown) => {
      if (!cancelled) setFlowState({ data: null, loading: false, error: messageOf(reason) });
    });
    return () => { cancelled = true; };
  }, [client, flowParamsValue, generationKey, retryTick]);

  const contracts = contractsState.data;
  const events = eventsState.data;
  const flow = flowState.data;
  useEffect(() => {
    onContractsData?.(contracts ?? null);
  }, [contracts, onContractsData]);
  useEffect(() => {
    onEventsData?.(events ?? null);
  }, [events, onEventsData]);
  useEffect(() => {
    onViewData?.(flow ?? null);
    onFlowData?.(flow ?? null);
  }, [flow, onFlowData, onViewData]);
  useEffect(() => () => {
    onContractsData?.(null);
    onEventsData?.(null);
    onViewData?.(null);
    onFlowData?.(null);
    // 仅在卸载时清空上报。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const retry = () => {
    cacheRef.current.clear();
    setRetryTick((value) => value + 1);
  };
  const toggleFn = (fnId: string) => {
    setExpandedState((previous) => {
      const current = previous.scope === scope ? previous.ids : [];
      const next = current.includes(fnId) ? current.filter((id) => id !== fnId) : [...current, fnId].sort();
      return { scope, ids: next };
    });
  };
  const openGroup = (groupId: string) => onRecipe({
    ...recipe,
    view: "flow",
    flowLevel: "group",
    flowGroup: groupId,
    flowTopic: null,
    focus: null,
  });
  const openEvents = (channelId: string | null) => onRecipe({
    ...recipe,
    view: "flow",
    flowLevel: "events",
    flowGroup: null,
    flowTopic: channelId,
    focus: null,
  });
  const openEntry = (entryId: string, parent?: { group?: string; topic?: string }) => onRecipe({
    ...recipe,
    view: "flow",
    flowLevel: "entry",
    flowGroup: parent?.group ?? null,
    flowTopic: parent?.topic ?? null,
    focus: entryId,
  });

  const contextPath = (
    <ViewContextPath items={contextItems(recipe, contracts, events, flow, onRecipe)} />
  );
  const errorEntries = [
    contractsState.error ? { key: "contracts", label: "接口契约", message: contractsState.error } : null,
    eventsState.error ? { key: "events", label: "异步事件", message: eventsState.error } : null,
    flowState.error ? { key: "flow", label: "执行流程", message: flowState.error } : null,
  ].filter((item): item is { key: string; label: string; message: string } => item !== null);

  const apiGroup = recipe.flowLevel === "group" && contracts
    ? buildContractOverview(contracts, contracts.endpoints).groups.find((item) => item.group.id === recipe.flowGroup)
      ?? buildContractOverview(contracts, contracts.endpoints).groups[0]
      ?? null
    : null;
  const projectedEvents = recipe.flowLevel === "events" && events
    ? (recipe.flowTopic ? sliceEventChannel(events, recipe.flowTopic) : events)
    : null;
  const highlightedOutcomeId = activeOutcomeId(flow?.outcomes ?? [], outcomeLockedId, outcomeHoveredId);

  let summaryPillValue: ReactNode;
  if (recipe.flowLevel === "overview") {
    const apiCount = contracts?.endpoints.length ?? 0;
    const eventCount = events?.channels.length ?? events?.total_count ?? 0;
    const taskTotal = flow?.task_total ?? flow?.tasks?.length ?? 0;
    summaryPillValue = (
      <MetricsPopover
        title="入口全景概览"
        summary={`${apiCount} 对外接口 · ${eventCount} 异步事件 · ${taskTotal} 核心任务`}
        metrics={[
          { label: "对外接口", value: apiCount, hint: "HTTP / RPC / MCP endpoint" },
          { label: "异步事件", value: eventCount, hint: "发布—订阅通道" },
          { label: "核心任务", value: taskTotal, hint: "接口处理函数、主程序与公开库入口" },
        ]}
      />
    );
  } else if (recipe.flowLevel === "group" && apiGroup) {
    summaryPillValue = (
      <MetricsPopover
        title="接口分组摘要"
        summary={`${apiGroup.group.label} · ${apiGroup.endpoints.length} 接口 · ${apiGroup.downstreamServiceCount} 共享服务`}
        metrics={[
          { label: "组内接口", value: apiGroup.endpoints.length, hint: "当前可见端点" },
          { label: "共享服务", value: apiGroup.downstreamServiceCount, hint: "多接口复用的下游服务" },
        ]}
      />
    );
  } else if (recipe.flowLevel === "events" && events) {
    summaryPillValue = (
      <MetricsPopover
        title="事件通道摘要"
        summary={`${projectedEvents?.channels.length ?? 0} 通道 · 已连通 ${events.summary.connected_count} · 断链 ${events.summary.unconsumed_count + events.summary.orphan_consumer_count}`}
        metrics={[
          { label: "当前拓扑通道", value: projectedEvents?.channels.length ?? 0, hint: "按当前通道聚焦切片" },
          { label: "已连通", value: events.summary.connected_count, tone: "good" },
          { label: "无人消费", value: events.summary.unconsumed_count, tone: events.summary.unconsumed_count > 0 ? "warn" : "default" },
          { label: "孤立订阅", value: events.summary.orphan_consumer_count, tone: events.summary.orphan_consumer_count > 0 ? "warn" : "default" },
        ]}
      />
    );
  } else if (recipesEntrySummary(flow)) {
    const view = flow!;
    const entry = view.entry!;
    summaryPillValue = (
      <MetricsPopover
        title="单入口全貌摘要"
        summary={`${entryKindLabel(entry.entry_kind)} · ${view.icfg_nodes.length} 节点 / ${view.icfg_edges.length} 边`}
        metrics={[
          { label: "分析口径", value: analysisModeLabel(view.analysis_mode), hint: view.analysis_mode === "degraded_summary_only" ? "降级摘要模式" : "完整控制流与请求管道" },
          { label: "入口", value: `${entryKindLabel(entry.entry_kind)} · ${entry.label}`, hint: entry.id },
          { label: "入口文件位置", value: `${shortPath(entry.file, 42)}:${entry.line}`, hint: `${entry.file}:${entry.line}` },
          { label: "终态数", value: view.outcomes.length, hint: "按真实路径归纳的终态结果" },
          { label: "预算截断", value: view.truncated ? `已截断（${truncateReasonLabel(view.truncate_reason)}）` : "未截断", tone: view.truncated ? "warn" : "default" },
        ]}
      />
    );
  }

  const summaryPill = summaryPillValue;
  const banner = (
    <>
      {errorEntries.length > 0 && (
        <div className="flow-projection-errors" role="alert">
          {errorEntries.map((item) => (
            <div key={item.key} className="flow-projection-error">
              <strong>{item.label}投影失败</strong>
              <span>{item.message}</span>
              <button type="button" className="view-action" onClick={retry}>重试</button>
            </div>
          ))}
        </div>
      )}
      {recipe.flowLevel === "entry" && flow && <FlowBanners view={flow} />}
    </>
  );
  const hasBanner = errorEntries.length > 0
    || (recipe.flowLevel === "entry" && flow !== null && flowBanners(flow).length > 0);

  const renderCanvas = () => {
    if (recipe.flowLevel === "overview") {
      if (!contracts && !events && !flow && (contractsState.loading || eventsState.loading || flowState.loading)) {
        return <div className="view-message"><span className="spinner" />正在加载入口全景（接口契约 / 异步事件 / 核心任务）…</div>;
      }
      return (
        <FlowOverviewGrid
          contracts={contracts}
          events={events}
          flow={flow}
          query={searchQuery}
          signal={recipe.flowSignal}
          onOpenGroup={openGroup}
          onOpenEvents={openEvents}
          onOpenEntry={(entryId) => openEntry(entryId)}
        />
      );
    }
    if (recipe.flowLevel === "group") {
      if (!contracts && contractsState.loading) return <div className="view-message"><span className="spinner" />正在加载接口分组共享下游…</div>;
      if (!contracts) return <div className="view-message error">接口契约投影不可用，无法展示分组共享下游。</div>;
      if (!apiGroup) return <div className="view-message">当前分组方式下没有可展示的接口分组。</div>;
      return (
        <FlowGroupGraph
          key={apiGroup.group.id}
          groupId={apiGroup.group.id}
          groupLabel={apiGroup.group.label}
          endpoints={apiGroup.endpoints}
          onInspect={onNode}
          onEvidence={onEdge}
          onOpenEndpoint={(endpointId) => openEntry(endpointId, { group: apiGroup.group.id })}
        />
      );
    }
    if (recipe.flowLevel === "events") {
      if (!events && eventsState.loading) return <div className="view-message"><span className="spinner" />正在加载异步事件拓扑…</div>;
      if (!events) return <div className="view-message error">异步事件投影不可用，无法展示发布—订阅拓扑。</div>;
      if (!projectedEvents || projectedEvents.channels.length === 0) {
        return <div className="view-message">当前通道聚焦下没有可展示的事件通道。</div>;
      }
      return (
        <FlowEventsGraph
          view={projectedEvents}
          onInspect={onNode}
          onEvidence={onEdge}
          onOpenEntry={(entryId, parent) => openEntry(entryId, { ...(parent.topic ? { topic: parent.topic } : recipe.flowTopic ? { topic: recipe.flowTopic } : {}) })}
          onFocusChannel={(channelId) => onRecipe({ ...recipe, view: "flow", flowLevel: "events", flowTopic: channelId, focus: null })}
        />
      );
    }
    if (!recipe.focus) return <div className="view-message">请从入口全景或左栏选择一个具体入口。</div>;
    if (!flow && flowState.loading) return <div className="view-message"><span className="spinner" />正在构建请求管道与单入口全貌…</div>;
    if (!flow) return <div className="view-message error">执行流程投影不可用。</div>;
    if (!flow.entry) return <div className="view-message error">入口不可解析：请重新选择，或用左栏搜索指定具体函数/端点。</div>;
    return (
      <FlowExecutionCanvas
        view={flow}
        entryId={recipe.focus}
        contracts={contracts}
        events={events}
        recipe={recipe}
        expandedFns={expandedFns}
        outcomeId={highlightedOutcomeId}
        generationKey={generationKey}
        {...(onOutcomeLock ? { onUnlockOutcome: () => onOutcomeLock(null) } : {})}
        onToggleFn={toggleFn}
        onInspect={onNode}
        onEvidence={onEdge}
        onOpenEntry={(entryId, parent) => openEntry(entryId, {
          ...(recipe.flowGroup ? { group: recipe.flowGroup } : {}),
          ...(parent?.topic ? { topic: parent.topic } : recipe.flowTopic ? { topic: recipe.flowTopic } : {}),
        })}
        onOpenDataTable={(tableId) => onRecipe({
          ...recipe,
          view: "data_model",
          dataDisplay: "table",
          dataFocusTable: tableId,
        })}
        onOpenTopology={(channelId) => openEvents(channelId)}
      />
    );
  };

  return (
    <ViewShell
      className={`business-flow-view flow-v2-view level-${recipe.flowLevel}`}
      ariaLabel="业务与数据 · 统一业务流程"
      contextPath={contextPath}
      {...(summaryPill ? { summaryPill } : {})}
      {...(hasBanner ? { banner } : {})}
    >
      <div className="flow-v2-canvas">
        {renderCanvas()}
      </div>
    </ViewShell>
  );
}

function recipesEntrySummary(flow: BusinessFlowView | null): boolean {
  return flow !== null && flow.entry !== null;
}

function sliceEventChannel(view: EventsView, channelId: string): EventsView {
  return sliceEventsByChannel(view, channelId);
}
