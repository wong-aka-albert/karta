import { useSyncExternalStore } from "react";
import type {
  BusinessFlowView,
  ContractEndpointCard,
  ContractsView,
  EntryKind,
  EventsView,
} from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import { BROKER_LABELS, HEALTH_LABELS } from "../../shared/eventsShared";
import { eventChannelParties } from "../../shared/eventsProjection";
import { contractHealthText, contractMethodToken } from "../../shared/flowContractUi";
import { buildContractOverview } from "../../shared/contractsTopology";
import { buildContractGroupGraph } from "../../shared/contractsGroupGraph";
import {
  consistencyRiskText,
  effectsSummary,
  entryKindLabel,
  flowEffectResourceLabel,
  flowHintText,
} from "../../shared/flowShared";
import { portStructuresFor } from "../../shared/flowPortStructures";
import {
  flowPortExpansionAll,
  getFlowPortExpansionVersion,
  setFlowPortExpansionAll,
  subscribeFlowPortExpansion,
} from "../../shared/flowPortExpansion";

export interface FlowRightPanelProps {
  recipe: ViewRecipe;
  contracts: ContractsView | null;
  events: EventsView | null;
  flow: BusinessFlowView | null;
  onRecipe(recipe: ViewRecipe): void;
  activeOutcomeId?: string | null;
  lockedOutcomeId?: string | null;
  hoveredOutcomeId?: string | null;
  onHoverOutcome?(id: string | null): void;
  onLockOutcome?(id: string | null): void;
}

interface ResourceItem {
  name: string;
  operations: string[];
}

interface ResourceSection {
  key: string;
  label: string;
  items: ResourceItem[];
}

const RESOURCE_GROUPS: ReadonlyArray<{
  key: string;
  label: string;
  kinds: Readonly<Record<string, string>>;
}> = [
  { key: "tables", label: "数据表", kinds: { db_read: "读取", db_write: "写入" } },
  {
    key: "caches",
    label: "缓存",
    kinds: { cache_read: "读取", cache_write: "写入", cache_invalidate: "失效" },
  },
  { key: "events", label: "消息事件", kinds: { event_emit: "发布" } },
  { key: "external", label: "外部调用", kinds: { external_read: "读取", external_write: "调用" } },
];

/** 从真实副作用投影聚合「数据与外部变更」，只展示非事务控制类的资源读写。 */
function resourceSections(flow: BusinessFlowView): ResourceSection[] {
  const effects = flow.outcomes.flatMap((outcome) => outcome.effects);
  const source = effects.length > 0 ? effects : flow.icfg_nodes.flatMap((node) => node.effects);
  return RESOURCE_GROUPS.flatMap((group) => {
    const byResource = new Map<string, Set<string>>();
    for (const effect of source) {
      const operation = group.kinds[effect.kind];
      const name = flowEffectResourceLabel(effect.kind, effect.resource);
      if (!operation || !name) continue;
      const operations = byResource.get(name) ?? new Set<string>();
      operations.add(operation);
      byResource.set(name, operations);
    }
    const items = [...byResource.entries()]
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([name, operations]) => ({ name, operations: [...operations] }));
    return items.length > 0 ? [{ key: group.key, label: group.label, items }] : [];
  });
}

function endpointCard(endpoint: ContractEndpointCard, onOpen: () => void) {
  const token = contractMethodToken(endpoint.protocol, endpoint.method);
  return (
    <button key={endpoint.id} type="button" className="flow-dossier-row" onClick={onOpen}>
      <span className={`contract-method-tag ${token.className}`}>{token.label}</span>
      <span className="flow-dossier-row-main">
        <strong>{endpoint.path}</strong>
        <small>{contractHealthText(endpoint.health)} · {endpoint.handler_count} 个处理方</small>
      </span>
    </button>
  );
}

/** 右栏 Tab1：随统一 Flow 层级切换的全景摘要 / 分组档案 / 通道档案 / 流程档案。 */
export function FlowRightPanel({
  recipe,
  contracts,
  events,
  flow,
  onRecipe,
  activeOutcomeId = null,
  lockedOutcomeId = null,
  onHoverOutcome,
  onLockOutcome,
}: FlowRightPanelProps) {
  useSyncExternalStore(
    subscribeFlowPortExpansion,
    getFlowPortExpansionVersion,
    getFlowPortExpansionVersion,
  );
  const allPortsExpanded = flowPortExpansionAll();

  if (recipe.flowLevel === "overview") {
    const apiCount = contracts?.endpoints.length ?? 0;
    const groupCount = contracts ? buildContractOverview(contracts, contracts.endpoints).groups.length : 0;
    const eventCount = events?.channels.length ?? events?.total_count ?? 0;
    const tasks = flow?.tasks ?? [];
    const entryRisks = flow?.entry_risks ?? {};
    const risky = Object.values(entryRisks).filter((risk) => risk.has_consistency_risk).length;
    return (
      <div className="flow-dossier">
        <section className="flow-dossier-section">
          <h3>入口全景摘要</h3>
          <p className="flow-dossier-summary">对外接口 {apiCount}（{groupCount} 组） · 异步事件 {eventCount} · 核心任务 {flow?.task_total ?? tasks.length}</p>
          <div className="flow-dossier-facts">
            <span><strong>{Object.values(entryRisks).filter((risk) => risk.has_write_effect).length}</strong> 个入口有写效果</span>
            <span><strong>{risky}</strong> 个入口在同代快照观测到事务风险</span>
          </div>
          {risky === 0 && (
            <p className="flow-dossier-hint">当前没有已结算快照报告一致性风险；这不代表已确认无风险。</p>
          )}
          {flow?.task_truncated && <p className="flow-dossier-hint">核心任务仅显示前 50 个，共 {flow.task_total} 个。</p>}
        </section>
        <section className="flow-dossier-section">
          <h3>继续查看</h3>
          <p className="flow-dossier-hint">点击对外接口分组进入共享下游去重图；点击异步事件查看发布—订阅拓扑；点击核心任务进入单入口全貌。</p>
        </section>
      </div>
    );
  }

  if (recipe.flowLevel === "group") {
    const groups = contracts ? buildContractOverview(contracts, contracts.endpoints).groups : [];
    const active = groups.find((item) => item.group.id === recipe.flowGroup) ?? groups[0] ?? null;
    const model = active ? buildContractGroupGraph(active.endpoints) : null;
    return (
      <div className="flow-dossier">
        <section className="flow-dossier-section">
          <h3>分组档案 · {active?.group.label ?? "未选择"}</h3>
          {!active ? <p className="flow-dossier-hint">接口契约投影不可用。</p> : (
            <>
              <p className="flow-dossier-summary">{active.endpoints.length} 个接口 · {active.downstreamServiceCount} 个共享服务</p>
              <div className="flow-dossier-list">
                {active.endpoints.map((endpoint) => endpointCard(endpoint, () => onRecipe({
                  ...recipe,
                  view: "flow",
                  flowLevel: "entry",
                  flowGroup: active.group.id,
                  flowTopic: null,
                  focus: endpoint.id,
                })))}
              </div>
              {(model?.sharedResources.length ?? 0) > 0 && (
                <>
                  <h4>共享下游资源</h4>
                  <div className="flow-dossier-list">
                    {model!.sharedResources.map((node) => (
                      <div key={node.id} className="flow-dossier-static">
                        <strong>{node.label}</strong>
                        <small>{node.sharedLabel} · {node.column === "services" ? "服务" : "表 / 事件 / 资源"}</small>
                      </div>
                    ))}
                  </div>
                </>
              )}
              <p className="flow-dossier-hint">单击画布节点锁定摘要；双击接口进入单入口全貌。</p>
            </>
          )}
        </section>
      </div>
    );
  }

  if (recipe.flowLevel === "events") {
    const channel = events?.channels.find((item) => item.id === recipe.flowTopic) ?? null;
    const parties = channel && events ? eventChannelParties(events, channel.id) : null;
    return (
      <div className="flow-dossier">
        <section className="flow-dossier-section">
          <h3>通道档案{channel ? ` · ${channel.topic}` : ""}</h3>
          {!events ? <p className="flow-dossier-hint">异步事件投影不可用。</p> : channel ? (
            <>
              <div className="flow-dossier-facts">
                <span>协议族 <strong>{BROKER_LABELS[channel.broker]}</strong></span>
                <span>状态 <strong>{HEALTH_LABELS[channel.health]}</strong></span>
                <span>发布方 <strong>{channel.publisher_count}</strong></span>
                <span>消费方 <strong>{channel.consumer_count}</strong></span>
              </div>
              <p className="flow-dossier-hint">{channel.file}:{channel.line}</p>
              <h4>发布方</h4>
              <div className="flow-dossier-list">
                {parties?.publishers.length ? parties.publishers.map((party) => (
                  <button key={party.id} type="button" className="flow-dossier-row" onClick={() => onRecipe({
                    ...recipe,
                    view: "flow",
                    flowLevel: "entry",
                    flowGroup: null,
                    flowTopic: channel.id,
                    focus: party.id,
                  })}>
                    <span className="flow-dossier-row-main"><strong>{party.label}</strong><small>{party.file}:{party.line}</small></span>
                  </button>
                )) : <p className="flow-dossier-hint">未识别到发布方（孤立订阅通道）。</p>}
              </div>
              <h4>消费方</h4>
              <div className="flow-dossier-list">
                {parties?.consumers.length ? parties.consumers.map((party) => (
                  <button key={party.id} type="button" className="flow-dossier-row" onClick={() => onRecipe({
                    ...recipe,
                    view: "flow",
                    flowLevel: "entry",
                    flowGroup: null,
                    flowTopic: channel.id,
                    focus: party.id,
                  })}>
                    <span className="flow-dossier-row-main"><strong>{party.label}</strong><small>{party.file}:{party.line}</small></span>
                  </button>
                )) : <p className="flow-dossier-hint">未识别到消费方（无人消费通道）。</p>}
              </div>
            </>
          ) : (
            <>
              <p className="flow-dossier-summary">当前拓扑展示 {events.channels.length} 条通道（已连通 {events.summary.connected_count} / 断链 {events.summary.unconsumed_count + events.summary.orphan_consumer_count}）。</p>
              <div className="flow-dossier-list">
                {events.channels.map((item) => (
                  <button key={item.id} type="button" className="flow-dossier-row" onClick={() => onRecipe({ ...recipe, view: "flow", flowLevel: "events", flowTopic: item.id, focus: null })}>
                    <span className="flow-dossier-row-main"><strong>{item.topic}</strong><small>{BROKER_LABELS[item.broker]} · ↑{item.publisher_count} ↓{item.consumer_count}</small></span>
                  </button>
                ))}
              </div>
            </>
          )}
        </section>
      </div>
    );
  }

  const entry = flow?.entry ?? null;
  const risk = entry ? flow?.entry_risks?.[entry.id] : undefined;
  const endpoint = contractEndpoint(contracts, entry?.id ?? null);
  const structures = flow && endpoint ? portStructuresFor(endpoint, flow) : [];
  const resources = flow ? resourceSections(flow) : [];
  return (
    <div className="flow-dossier">
      <section className="flow-dossier-section">
        <h3>流程档案{entry ? ` · ${entry.label}` : ""}</h3>
        {!flow ? <p className="flow-dossier-hint">执行流程投影不可用。</p> : !entry ? (
          <p className="flow-dossier-hint">入口不可解析。</p>
        ) : (
          <>
            <div className="flow-dossier-facts">
              <span>入口类型 <strong>{entryKindLabel(entry.entry_kind)}</strong></span>
              <span>位置 <strong>{entry.file}:{entry.line}</strong></span>
              <span>节点 / 边 <strong>{flow.icfg_nodes.length} / {flow.icfg_edges.length}</strong></span>
              <span>终态 <strong>{flow.outcomes.length}</strong></span>
            </div>
            {risk?.has_write_effect && <p className="flow-dossier-hint">该入口含写效果。</p>}
            {risk?.has_consistency_risk && <p className="flow-dossier-risk">同代快照观测到事务 / 一致性风险。</p>}
            {flow.truncated && <p className="flow-dossier-hint">已按{truncateReasonText(flow.truncate_reason)}截断。</p>}
            {flow.upgrade_hint && <p className="flow-dossier-hint">{flowHintText(flow.upgrade_hint)}</p>}

            {structures.length > 0 && (
              <button
                type="button"
                className="flow-parse-reset flow-expand-all-ports"
                disabled={structures.length === 0}
                onClick={() => setFlowPortExpansionAll(!allPortsExpanded)}
              >{allPortsExpanded ? "收起全部出入参" : "展开全部出入参"}（{structures.length}）</button>
            )}

            {resources.length > 0 && (
              <>
                <h4>数据与外部变更</h4>
                <div className="flow-resource-groups">
                  {resources.map((section) => (
                    <div key={section.key} className="flow-resource-group">
                      <span className="flow-resource-label">{section.label}</span>
                      {section.items.map((item) => (
                        <div key={item.name} className="flow-resource-row">
                          <strong title={item.name}>{item.name}</strong>
                          <span>{item.operations.join(" / ")}</span>
                        </div>
                      ))}
                    </div>
                  ))}
                </div>
              </>
            )}

            <h4>终态结果</h4>
            <div className="flow-dossier-list">
              {flow.outcomes.length === 0 && <p className="flow-dossier-hint">当前入口没有可达终态。</p>}
              {flow.outcomes.map((outcome) => {
                const outcomeRisk = outcome.effects.some((effect) => effect.consistency_risk !== null);
                const locked = lockedOutcomeId === outcome.id;
                const active = activeOutcomeId === outcome.id;
                const httpEntry = entry.entry_kind === "http_endpoint";
                const exitLabel = outcomeStatusText(entry.entry_kind, outcome, flow);
                return (
                  <button
                    key={outcome.id}
                    type="button"
                    className={`flow-dossier-outcome${outcomeRisk ? " has-risk" : ""}${active ? " is-active" : ""}${locked ? " is-locked" : ""}`}
                    aria-pressed={locked}
                    title={locked ? "已锁定，再次单击解除" : "悬停预览路径，单击锁定/解除"}
                    onMouseEnter={() => onHoverOutcome?.(outcome.id)}
                    onMouseLeave={() => onHoverOutcome?.(null)}
                    onFocus={() => onHoverOutcome?.(outcome.id)}
                    onBlur={() => onHoverOutcome?.(null)}
                    onClick={() => onLockOutcome?.(locked ? null : outcome.id)}
                  >
                    <div>
                      {httpEntry ? (
                        <>
                          <span className="tabular">HTTP {outcome.http_status}</span>
                          <strong>{outcome.outcome_label}</strong>
                          {outcome.is_early_exit && <em>提前返回</em>}
                        </>
                      ) : <strong>{exitLabel}</strong>}
                      {locked && <span className="flow-outcome-lock">已锁定</span>}
                    </div>
                    <small>{effectsSummary(outcome.effects, 4) || "无副作用"}</small>
                    {outcome.effects.filter((effect) => effect.consistency_risk).map((effect, index) => (
                      <small key={`${effect.resource}:${index}`} className="flow-dossier-risk">
                        {consistencyRiskText(effect.consistency_risk ?? "")}
                      </small>
                    ))}
                  </button>
                );
              })}
            </div>
          </>
        )}
      </section>
    </div>
  );
}

/**
 * 终态结果的展示口径（docs/flow-v2-spec.md §2.3）：
 * 只有 HTTP 入口展示提取到的状态码；非 HTTP 入口不伪造 HTTP 语义，
 * 按真实终端节点种类显示 `正常返回` / `提前返回` / `异常退出`。
 */
export function outcomeStatusText(
  entryKind: EntryKind,
  outcome: BusinessFlowView["outcomes"][number],
  flow: BusinessFlowView,
): string {
  if (entryKind === "http_endpoint") return `HTTP ${outcome.http_status}`;
  const kinds = new Set<string>();
  for (const id of outcome.path_node_ids) {
    const node = flow.icfg_nodes.find((item) => item.id === id);
    if (node) kinds.add(node.kind);
  }
  if (kinds.has("exception_exit")) return "异常退出";
  if (kinds.has("early_exit") || outcome.is_early_exit) return "提前返回";
  return "正常返回";
}

function contractEndpoint(contracts: ContractsView | null, id: string | null): ContractEndpointCard | null {
  if (!contracts || !id) return null;
  return contracts.endpoints.find((endpoint) => endpoint.id === id) ?? null;
}

function truncateReasonText(reason: string | null): string {
  switch (reason) {
    case "max_depth": return "深度上限";
    case "max_nodes": return "节点上限";
    case "max_steps": return "步数上限";
    case "max_visited": return "遍历上限";
    case "limit": return "数量上限";
    default: return "预算上限";
  }
}

/** 各层右侧 Tab1 标签。 */
export function flowRightLabel(recipe: ViewRecipe): string {
  switch (recipe.flowLevel) {
    case "overview": return "全景摘要";
    case "group": return "分组档案";
    case "events": return "通道档案";
    case "entry": return "流程档案";
  }
}
