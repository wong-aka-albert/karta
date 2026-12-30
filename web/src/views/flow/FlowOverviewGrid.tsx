import type { BusinessFlowView, ContractsView, EventsView } from "../../api/types";
import type { FlowSignal } from "../../state/recipe";
import { BROKER_LABELS } from "../../shared/eventsShared";
import { entryKindLabel } from "../../shared/flowShared";
import { flowChannelMatches, flowEndpointMatches, flowTaskMatches } from "../../shared/flowFilters";
import { buildContractOverview } from "../../shared/contractsTopology";

export interface FlowOverviewGridProps {
  contracts: ContractsView | null;
  events: EventsView | null;
  flow: BusinessFlowView | null;
  query?: string;
  signal?: FlowSignal | null;
  onOpenGroup(groupId: string): void;
  onOpenEvents(channelId: string | null): void;
  onOpenEntry(entryId: string, parent?: { group?: string; topic?: string }): void;
}

/**
 * L1 入口全景：只读三投影计数概览条 + 对外接口分组、异步事件通道、核心任务三组卡片。
 * 卡片跟随左栏搜索词与异常芯片联动；无数据大类整段隐藏。不画定时调度与跨投影因果箭头。
 */
export function FlowOverviewGrid({
  contracts,
  events,
  flow,
  query = "",
  signal = null,
  onOpenGroup,
  onOpenEvents,
  onOpenEntry,
}: FlowOverviewGridProps) {
  const riskMap = flow?.entry_risks ?? {};
  const fullOverview = contracts ? buildContractOverview(contracts, contracts.endpoints) : null;
  const filteredEndpoints = contracts
    ? contracts.endpoints.filter((endpoint) => flowEndpointMatches(endpoint, query, signal, riskMap[endpoint.id]))
    : [];
  const filteredOverview = contracts ? buildContractOverview(contracts, filteredEndpoints) : null;
  const groups = filteredOverview?.groups ?? [];
  const allChannels = events?.channels ?? [];
  const channels = allChannels.filter((channel) => flowChannelMatches(channel, query, signal));
  const allTasks = flow?.tasks ?? [];
  const tasks = allTasks.filter((task) => flowTaskMatches(task, query, signal, riskMap[task.id]));

  const apiCount = contracts?.endpoints.length ?? 0;
  const groupCount = fullOverview?.groups.length ?? 0;
  const eventCount = events?.channels.length ?? events?.total_count ?? 0;
  const connected = events?.summary.connected_count ?? 0;
  const broken = (events?.summary.unconsumed_count ?? 0) + (events?.summary.orphan_consumer_count ?? 0);
  const taskTotal = flow?.task_total ?? allTasks.length;
  const hasContractsCategory = contracts === null || apiCount > 0;
  const hasEventsCategory = events === null || eventCount > 0;
  const hasTasksCategory = flow === null || taskTotal > 0;
  const filtered = query.trim().length > 0 || signal !== null;

  return (
    <div className="flow-overview-v2">
      <div className="flow-count-bar" role="status" aria-label="三投影计数概览">
        <span><strong className="tabular">{apiCount}</strong> 对外接口（{groupCount} 组）</span>
        <span className="flow-count-sep">·</span>
        <span><strong className="tabular">{eventCount}</strong> 异步事件（已连通 <strong className="tabular">{connected}</strong> / 断链 <strong className="tabular">{broken}</strong>）</span>
        <span className="flow-count-sep">·</span>
        <span>
          <strong className="tabular">{taskTotal}</strong> 核心任务
          {flow?.task_truncated && <em className="flow-count-truncated">（Top 50 截断，仅显示前 {allTasks.length} 个）</em>}
        </span>
      </div>

      <div className="flow-overview-grid">
        {hasContractsCategory && (
          <section className="flow-overview-section" aria-label="对外接口分组">
            <header className="flow-overview-section-head">
              <div>
                <span className="card-kicker">接口契约</span>
                <h2>对外接口</h2>
              </div>
              <span className="flow-overview-meta">
                {filtered ? `${filteredEndpoints.length} / ${apiCount} 个入口` : `${apiCount} 个入口`} · {groups.length} 组
              </span>
            </header>
            {!contracts ? (
              <div className="flow-overview-empty">接口投影尚未载入或加载失败。</div>
            ) : apiCount === 0 ? null : groups.length === 0 ? (
              <div className="flow-overview-empty">当前筛选下没有匹配的对外接口。</div>
            ) : (
              <div className="flow-overview-cards">
                {groups.map(({ group, endpoints, downstreamServiceCount }) => {
                  const groupRisk = endpoints.some((endpoint) => riskMap[endpoint.id]?.has_consistency_risk);
                  const groupWrite = endpoints.some((endpoint) => riskMap[endpoint.id]?.has_write_effect);
                  return (
                    <button
                      key={group.id}
                      type="button"
                      className="flow-overview-card api-group-card"
                      onClick={() => onOpenGroup(group.id)}
                    >
                      <div className="flow-overview-card-top">
                        <span className="flow-card-kind">接口分组</span>
                        <span className="flow-card-count tabular">{endpoints.length} 个接口</span>
                      </div>
                      <strong title={group.label}>{group.label}</strong>
                      <div className="flow-overview-card-meta tabular">
                        <span>{endpoints.length} 端点</span>
                        <span>{downstreamServiceCount} 共享服务</span>
                        {groupWrite && <span className="flow-card-badge write">写效果</span>}
                        {groupRisk && <span className="flow-card-badge risk">事务风险</span>}
                      </div>
                      <div className="flow-overview-card-preview">
                        {endpoints.slice(0, 3).map((endpoint) => (
                          <code key={endpoint.id}>{endpoint.path || endpoint.label}</code>
                        ))}
                        {endpoints.length > 3 && <span>+{endpoints.length - 3}</span>}
                      </div>
                    </button>
                  );
                })}
              </div>
            )}
          </section>
        )}

        {hasEventsCategory && (
          <section className="flow-overview-section" aria-label="异步事件通道">
            <header className="flow-overview-section-head">
              <div>
                <span className="card-kicker">异步事件</span>
                <h2>事件通道</h2>
              </div>
              <div className="flow-overview-meta">
                {filtered ? `${channels.length} / ${eventCount} 通道` : `${eventCount} 通道`}
                {eventCount > 0 && <button type="button" className="flow-inline-link" onClick={() => onOpenEvents(null)}>查看事件拓扑 →</button>}
              </div>
            </header>
            {!events ? (
              <div className="flow-overview-empty">事件投影尚未载入或加载失败。</div>
            ) : eventCount === 0 ? null : channels.length === 0 ? (
              <div className="flow-overview-empty">当前筛选下没有匹配的事件通道。</div>
            ) : (
              <div className="flow-overview-cards">
                {channels.map((channel) => (
                  <button
                    key={channel.id}
                    type="button"
                    className={`flow-overview-card event-channel-summary health-${channel.health}`}
                    onClick={() => onOpenEvents(channel.id)}
                  >
                    <div className="flow-overview-card-top">
                      <span className="flow-card-kind">{BROKER_LABELS[channel.broker]}</span>
                      <span className={`flow-card-health health-${channel.health}`}>
                        {channel.health === "connected" ? "已连通" : channel.health === "unconsumed" ? "无人消费" : "孤立订阅"}
                      </span>
                    </div>
                    <strong title={channel.topic}>{channel.topic}</strong>
                    <div className="flow-overview-card-meta tabular">
                      <span>↑ {channel.publisher_count} 发布</span>
                      <span>↓ {channel.consumer_count} 消费</span>
                    </div>
                  </button>
                ))}
              </div>
            )}
          </section>
        )}

        {hasTasksCategory && (
          <section className="flow-overview-section" aria-label="核心任务">
            <header className="flow-overview-section-head">
              <div>
                <span className="card-kicker">独立入口</span>
                <h2>核心任务</h2>
              </div>
              <span className="flow-overview-meta">
                {filtered ? `${tasks.length} / ${taskTotal} 个入口` : `${taskTotal} 个独立入口`}
                {flow?.task_truncated && <em className="flow-count-truncated"> · Top 50</em>}
              </span>
            </header>
            {!flow ? (
              <div className="flow-overview-empty">执行流投影尚未载入或加载失败。</div>
            ) : taskTotal === 0 ? null : tasks.length === 0 ? (
              <div className="flow-overview-empty">当前筛选下没有匹配的核心任务。</div>
            ) : (
              <div className="flow-overview-task-list">
                {tasks.map((task) => {
                  const risk = riskMap[task.id] ?? {
                    has_write_effect: task.has_write_effect === true,
                    has_consistency_risk: task.has_consistency_risk === true,
                  };
                  return (
                    <button
                      key={task.id}
                      type="button"
                      className="flow-overview-task"
                      title={`${task.file}:${task.line}`}
                      onClick={() => onOpenEntry(task.id)}
                    >
                      <span className="flow-task-kind">{entryKindLabel(task.entry_kind)}</span>
                      <strong>{task.label}</strong>
                      <span className="flow-task-file">{task.file}:{task.line}</span>
                      <span className="flow-task-flags">
                        {risk.has_write_effect && <em className="flow-card-badge write">写效果</em>}
                        {risk.has_consistency_risk && <em className="flow-card-badge risk">事务风险</em>}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
          </section>
        )}
      </div>
    </div>
  );
}
