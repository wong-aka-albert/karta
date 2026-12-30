import { useMemo, useState } from "react";
import type {
  BusinessFlowView,
  ContractsView,
  EventsView,
} from "../../api/types";
import type { FlowSignal, ViewRecipe } from "../../state/recipe";
import { entryKindLabel } from "../../shared/flowShared";
import { contractMethodToken } from "../../shared/flowContractUi";
import { BROKER_LABELS } from "../../shared/eventsShared";
import {
  flowChannelMatches,
  flowEndpointMatches,
  flowTaskMatches,
} from "../../shared/flowFilters";
import { shortPath } from "../../shared/ui";
import { buildContractOverview } from "../../shared/contractsTopology";

export interface FlowControlsProps {
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  contracts?: ContractsView | null;
  events?: EventsView | null;
  flow?: BusinessFlowView | null;
  searchQuery?: string;
  onSearchQuery?(query: string): void;
}

const SIGNAL_LABELS: Record<FlowSignal, string> = {
  dangling: "悬空",
  overlap: "重合",
  read_write: "GET 写",
  unconsumed: "无人消费",
  orphan_consumer: "孤立订阅",
  consistency_risk: "事务风险",
};

/**
 * 统一业务与数据 Flow 左栏：搜索、动态异常芯片、解析选项、可折叠目录树。
 * 不提供流图形态切刀；层级由目录点击对象（接口分组 / 事件通道 / 任务 / 入口）决定。
 */
export function FlowControls({
  recipe,
  onRecipe,
  contracts,
  events,
  flow,
  searchQuery,
  onSearchQuery,
}: FlowControlsProps) {
  const [localQuery, setLocalQuery] = useState("");
  const query = searchQuery ?? localQuery;
  const setQuery = (next: string) => {
    if (onSearchQuery) onSearchQuery(next);
    else setLocalQuery(next);
  };
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(() => new Set());
  const riskMap = flow?.entry_risks ?? {};
  const overview = useMemo(
    () => (contracts ? buildContractOverview(contracts, contracts.endpoints) : null),
    [contracts],
  );
  const tasks = flow?.tasks ?? [];

  const chipCounts = useMemo(() => {
    const counts: Record<FlowSignal, number> = {
      dangling: 0,
      overlap: 0,
      read_write: 0,
      unconsumed: 0,
      orphan_consumer: 0,
      consistency_risk: 0,
    };
    for (const endpoint of contracts?.endpoints ?? []) {
      const risk = riskMap[endpoint.id];
      if (endpoint.health === "dangling_client") counts.dangling += 1;
      if (endpoint.signals.similar_endpoints.length > 0) counts.overlap += 1;
      if (endpoint.signals.read_method_has_write_effect) counts.read_write += 1;
      if (risk?.has_consistency_risk) counts.consistency_risk += 1;
    }
    for (const channel of events?.channels ?? []) {
      if (channel.health === "unconsumed") counts.unconsumed += 1;
      if (channel.health === "orphan_consumer") counts.orphan_consumer += 1;
    }
    for (const task of tasks) {
      if (riskMap[task.id]?.has_consistency_risk || task.has_consistency_risk) {
        counts.consistency_risk += 1;
      }
    }
    return counts;
  }, [contracts, events, riskMap, tasks]);

  const groupSections = useMemo(() => (overview?.groups ?? []).map(({ group, endpoints }) => ({
    id: group.id,
    label: group.label,
    endpoints: endpoints.filter((endpoint) => (
      flowEndpointMatches(endpoint, query, recipe.flowSignal, riskMap[endpoint.id])
    )),
  })).filter((section) => section.endpoints.length > 0), [overview, query, recipe.flowSignal, riskMap]);

  const eventSections = useMemo(() => {
    if (!events) return [];
    const byBroker = new Map<string, EventsView["channels"]>();
    for (const channel of events.channels) {
      if (!flowChannelMatches(channel, query, recipe.flowSignal)) continue;
      const list = byBroker.get(channel.broker) ?? [];
      list.push(channel);
      byBroker.set(channel.broker, list);
    }
    return [...byBroker.entries()].sort(([left], [right]) => left.localeCompare(right));
  }, [events, query, recipe.flowSignal]);

  const visibleTasks = tasks.filter((task) => flowTaskMatches(task, query, recipe.flowSignal, riskMap[task.id]));

  const resetSignal = () => onRecipe({ ...recipe, flowSignal: null });
  const enterGroup = (groupId: string) => {
    onRecipe({
      ...recipe,
      view: "flow",
      flowLevel: "group",
      flowGroup: groupId,
      flowTopic: null,
      focus: null,
    });
  };
  const enterEntry = (entryId: string, parent: { group?: string; topic?: string }) => {
    onRecipe({
      ...recipe,
      view: "flow",
      flowLevel: "entry",
      flowGroup: parent.group ?? null,
      flowTopic: parent.topic ?? null,
      focus: entryId,
    });
  };
  const enterEvents = (channelId: string | null) => {
    onRecipe({
      ...recipe,
      view: "flow",
      flowLevel: "events",
      flowGroup: null,
      flowTopic: channelId,
      focus: null,
    });
  };
  const toggleGroup = (id: string) => {
    setCollapsedGroups((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const optionsChanged = recipe.flowHideTests !== true
    || recipe.flowIncludeCallers !== true
    || recipe.flowShowPure !== false
    || recipe.flowDepth !== 6
    || recipe.filters.extracted_only !== false;
  const resetOptions = () => {
    onRecipe({
      ...recipe,
      flowHideTests: true,
      flowIncludeCallers: true,
      flowShowPure: false,
      flowDepth: 6,
      filters: { ...recipe.filters, extracted_only: false },
    });
  };
  const activeChips = (Object.keys(SIGNAL_LABELS) as FlowSignal[]).filter((signal) => chipCounts[signal] > 0);
  const showContractsCategory = contracts == null || contracts.endpoints.length > 0;
  const showEventsCategory = events == null || events.channels.length > 0 || (events.total_count ?? 0) > 0;
  const showTasksCategory = flow == null || (flow.task_total ?? tasks.length) > 0;

  return (
    <div className="flow-controls-v2">
      <section className="sidebar-section" aria-label="统一搜索">
        <div className="filter-body">
          <div className="field-input flow-search-field">
            <input
              className="filter-input"
              type="text"
              value={query}
              aria-label="搜索入口、接口或事件"
              placeholder="搜索入口 / 接口 / 事件 topic"
              onChange={(event) => setQuery(event.target.value)}
            />
            {query && (
              <button type="button" className="flow-search-clear" aria-label="清除搜索" onClick={() => setQuery("")}>×</button>
            )}
          </div>
          {activeChips.length > 0 && (
            <div className="flow-signal-chips" role="group" aria-label="异常与风险筛选">
              {activeChips.map((signal) => (
                <button
                  key={signal}
                  type="button"
                  className={`flow-signal-chip signal-${signal}${recipe.flowSignal === signal ? " active" : ""}`}
                  aria-pressed={recipe.flowSignal === signal}
                  onClick={() => onRecipe({
                    ...recipe,
                    flowSignal: recipe.flowSignal === signal ? null : signal,
                  })}
                >
                  {SIGNAL_LABELS[signal]} <span className="tabular">{chipCounts[signal]}</span>
                </button>
              ))}
              {recipe.flowSignal !== null && (
                <button type="button" className="flow-chip-clear" onClick={resetSignal}>清除芯片</button>
              )}
            </div>
          )}
        </div>
      </section>

      <section className="sidebar-section flow-parse-section" aria-label="解析选项">
        <div className="filter-body">
          <details className="flow-parse-options">
            <summary className="flow-parse-summary">
              <span>解析选项{optionsChanged ? " · 已调整" : ""}</span>
              <button
                type="button"
                className="flow-parse-reset"
                disabled={!optionsChanged}
                onClick={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  resetOptions();
                }}
              >重置</button>
            </summary>
            <div className="flow-parse-body">
              <label className="toggle-row" title="隐藏测试函数与测试文件">
                <input
                  type="checkbox"
                  checked={recipe.flowHideTests}
                  onChange={(event) => onRecipe({ ...recipe, flowHideTests: event.target.checked })}
                />隐藏测试
              </label>
              <label className="toggle-row" title="只保留静态可证实的精确连线">
                <input
                  type="checkbox"
                  checked={recipe.filters.extracted_only}
                  onChange={(event) => onRecipe({
                    ...recipe,
                    filters: { ...recipe.filters, extracted_only: event.target.checked },
                  })}
                />只看精确连线
              </label>
              <label className="toggle-row" title="把前端发起函数与请求/响应拦截器串到接口入口之前">
                <input
                  type="checkbox"
                  checked={recipe.flowIncludeCallers}
                  onChange={(event) => onRecipe({ ...recipe, flowIncludeCallers: event.target.checked })}
                />包含前端触发端
              </label>
              <label className="toggle-row" title="只显示折叠摘要卡，不自动全展；点击卡片 + 展开 按函数加载完整 CFG">
                <input
                  type="checkbox"
                  checked={recipe.flowShowPure}
                  onChange={(event) => onRecipe({ ...recipe, flowShowPure: event.target.checked })}
                />显示辅助函数
              </label>
              <label className="flow-depth-range">
                <span>调用展开深度 <strong className="tabular">{recipe.flowDepth} 层</strong></span>
                <input
                  type="range"
                  min={1}
                  max={8}
                  value={recipe.flowDepth}
                  onChange={(event) => onRecipe({ ...recipe, flowDepth: Number(event.target.value) })}
                />
              </label>
            </div>
          </details>
        </div>
      </section>

      {showContractsCategory && (
      <section className="sidebar-section flow-directory-section" aria-label="入口目录">
        <div className="filter-body">
          <div className="flow-dir-heading">
            <span className="section-title">对外接口</span>
            <select
              aria-label="对外接口分组方式"
              className="flow-dir-select"
              value={recipe.flowGroupBy}
              onChange={(event) => onRecipe({
                ...recipe,
                flowGroupBy: event.target.value as ViewRecipe["flowGroupBy"],
              })}
            >
              <option value="domain">按业务域</option>
              <option value="route_file">按路由文件</option>
              <option value="path">按 URL 前缀</option>
              <option value="table">按数据表</option>
            </select>
          </div>
          {!contracts && <p className="sidebar-hint">正在加载接口目录…</p>}
          {contracts && groupSections.length === 0 && <p className="sidebar-hint">当前筛选下没有对外接口。</p>}
          <div className="flow-dir-tree" role="tree" aria-label="对外接口分组">
            {groupSections.map((section) => {
              const collapsed = collapsedGroups.has(section.id);
              const active = recipe.flowLevel === "group" && recipe.flowGroup === section.id;
              return (
                <div key={section.id} className="flow-dir-group" role="treeitem" aria-expanded={!collapsed}>
                  <div className={`flow-dir-row group-row${active ? " active" : ""}`}>
                    <button
                      type="button"
                      className="flow-dir-twisty"
                      aria-label={collapsed ? `展开 ${section.label}` : `折叠 ${section.label}`}
                      onClick={() => toggleGroup(section.id)}
                    >{collapsed ? "▸" : "▾"}</button>
                    <button type="button" className="flow-dir-label" onClick={() => enterGroup(section.id)}>
                      <span title={section.label}>{section.label}</span>
                      <span className="flow-dir-count tabular">{section.endpoints.length}</span>
                    </button>
                  </div>
                  {!collapsed && (
                    <div className="flow-dir-children" role="group">
                      {section.endpoints.map((endpoint) => {
                        const selected = recipe.flowLevel === "entry" && recipe.focus === endpoint.id;
                        return (
                          <button
                            key={endpoint.id}
                            type="button"
                            className={`flow-dir-row entry-row${selected ? " active" : ""}`}
                            title={`${endpoint.label} · ${endpoint.file}:${endpoint.line}`}
                            onClick={() => enterEntry(endpoint.id, { group: section.id })}
                          >
                            <span className={`contract-method-tag ${contractMethodToken(endpoint.protocol, endpoint.method).className}`}>
                              {contractMethodToken(endpoint.protocol, endpoint.method).label}
                            </span>
                            <span className="flow-dir-entry-label">{endpoint.path || endpoint.label}</span>
                            {endpoint.health === "dangling_client" && <span className="flow-dir-micro is-danger">悬空</span>}
                            {endpoint.signals.similar_endpoints.length > 0 && <span className="flow-dir-micro is-warn">重合</span>}
                            {endpoint.signals.read_method_has_write_effect !== null && <span className="flow-dir-micro is-warn">GET 写</span>}
                            {riskMap[endpoint.id]?.has_consistency_risk && (
                              <span className="flow-dir-risk-dot" title="同代快照观测到事务/一致性风险">事务风险</span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      </section>
      )}

      {showEventsCategory && (
      <section className="sidebar-section flow-directory-section" aria-label="异步事件目录">
        <div className="filter-body">
          <div className="flow-dir-heading">
            <button
              type="button"
              className={`flow-dir-section-link${recipe.flowLevel === "events" && recipe.flowTopic === null ? " active" : ""}`}
              onClick={() => enterEvents(null)}
            >异步事件</button>
          </div>
          {!events && <p className="sidebar-hint">正在加载事件目录…</p>}
          {events && eventSections.length === 0 && <p className="sidebar-hint">当前筛选下没有事件通道。</p>}
          <div className="flow-dir-tree" role="tree" aria-label="异步事件分组">
            {eventSections.map(([broker, channels]) => {
              const collapsed = collapsedGroups.has(`broker:${broker}`);
              return (
                <div key={broker} className="flow-dir-group" role="treeitem" aria-expanded={!collapsed}>
                  <div className="flow-dir-row group-row">
                    <button type="button" className="flow-dir-twisty" aria-label={collapsed ? `展开 ${broker}` : `折叠 ${broker}`} onClick={() => toggleGroup(`broker:${broker}`)}>{collapsed ? "▸" : "▾"}</button>
                    <span className="flow-dir-label"><span>{BROKER_LABELS[broker as keyof typeof BROKER_LABELS] ?? broker}</span><span className="flow-dir-count tabular">{channels.length}</span></span>
                  </div>
                  {!collapsed && channels.map((channel) => (
                    <button
                      key={channel.id}
                      type="button"
                      className={`flow-dir-row entry-row${recipe.flowLevel === "events" && recipe.flowTopic === channel.id ? " active" : ""}`}
                      title={`${channel.topic} · ${channel.file}:${channel.line}`}
                      onClick={() => enterEvents(channel.id)}
                    >
                      <span className="flow-dir-entry-label">{channel.topic}</span>
                      {channel.health !== "connected" && (
                        <span className={`flow-dir-health health-${channel.health}`}>{channel.health === "unconsumed" ? "无人消费" : "孤立订阅"}</span>
                      )}
                    </button>
                  ))}
                </div>
              );
            })}
          </div>
        </div>
      </section>
      )}

      {showTasksCategory && (
      <section className="sidebar-section flow-directory-section" aria-label="核心任务目录">
        <div className="filter-body">
          <div className="flow-dir-heading">
            <span className="section-title">核心任务</span>
            <span className="flow-dir-count tabular">{flow?.task_total ?? tasks.length}</span>
          </div>
          {!flow && <p className="sidebar-hint">正在加载任务目录…</p>}
          {flow && visibleTasks.length === 0 && <p className="sidebar-hint">当前筛选下没有独立核心任务。</p>}
          <div className="flow-dir-tree" role="tree" aria-label="核心任务">
            {visibleTasks.map((task) => (
              <button
                key={task.id}
                type="button"
                role="treeitem"
                className={`flow-dir-row entry-row${recipe.flowLevel === "entry" && recipe.focus === task.id ? " active" : ""}`}
                title={`${shortPath(task.file, 30)}:${task.line}`}
                onClick={() => enterEntry(task.id, {})}
              >
                <span className="flow-dir-entry-label">{task.label}</span>
                <span className="flow-dir-kind">{entryKindLabel(task.entry_kind)}</span>
                {(riskMap[task.id]?.has_consistency_risk || task.has_consistency_risk) && (
                  <span className="flow-dir-risk-dot">事务风险</span>
                )}
              </button>
            ))}
          </div>
          {flow?.task_truncated && (
            <p className="sidebar-hint" role="status">任务过多：仅显示前 {tasks.length} 个（共 {flow.task_total ?? tasks.length} 个）。</p>
          )}
        </div>
      </section>
      )}

    </div>
  );
}
