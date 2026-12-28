/**
 * 异步事件平级一等视图（ViewKind = `events`）主画布。
 *
 * - 保留真实的「发布方容器 → 事件通道 → 消费方容器」三段 ELK 图；
 * - 纯前端按 `eventsSearch` 切片、按 `eventChannel` 聚焦单通道，核心请求参数保持不变；
 * - 通过 `onEventsData(view | null)` 向装配层上报当前同代 core 投影，供自治左栏与右栏档案复用；
 * - 事实只来自 core `EventsView`：不补边、不改健康态、不猜 Topic；消费方执行流只用真实 `consumer.id`。
 */

import { useEffect, useMemo, useState } from "react";
import {
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { eventsParams } from "../../state/params";
import type {
  DataClient,
  EventChannelCard,
  EventContainer,
  EventEdge,
  EventPartyNode,
  EventsView as EventsProjection,
  PathEdge,
} from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { kindIcon, shortPath, type InspectorNode } from "../../shared/ui";
import { useInteractiveGraph, layoutSignature } from "../../hooks/useInteractiveGraph";
import { useData } from "../../hooks/useData";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { EVENTS_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  MetricsPopover,
  ViewContextPath,
  ViewShell,
  type ContextPathItem,
} from "../../components/shell/ViewShell";
import { DirectedHandles, GraphStage } from "../../components/shell/GraphStage";
import { EventToFlowAction } from "../../components/base/viewActions";
import {
  EVENT_BUS_ID,
  eventsEdgeLinks,
  eventsLayoutGraph,
  eventsLayoutOptions,
  type EventEdgeLink,
} from "../../layout/eventsLayout";
import { useElkLayout } from "../../layout/useElkLayout";
import type { ViewRecipe } from "../../state/recipe";
import {
  BROKER_LABELS,
  HEALTH_LABELS,
  eventContainerKey,
  eventEdgeTitle,
  eventPartyKey,
  eventsBudgetError,
  inspectorFromChannel,
  inspectorFromContainer,
  inspectorFromParty,
  pathEdgeFromEventEdge,
} from "../../shared/eventsShared";
import { findEventChannel, projectEventsView } from "./eventsProjection";

type ContainerData = {
  container: EventContainer;
  side: EventPartyNode["side"] | "bus";
} & Record<string, unknown>;
type PartyData = { party: EventPartyNode } & Record<string, unknown>;
type ChannelData = { channel: EventChannelCard } & Record<string, unknown>;

function ContainerCard({ data }: NodeProps<Node<ContainerData, "eventContainer">>) {
  const side = data.side === "publisher" ? "发布方" : data.side === "consumer" ? "消费方" : "BUS";
  return (
    <div className={`event-container ${data.side}`}>
      <div className="event-container-head">
        <span>{side}</span>
        <strong title={data.container.path}>{data.container.label}</strong>
        <span className="tabular">{data.container.party_count} 方 · {data.container.channel_count} 通道</span>
      </div>
    </div>
  );
}

function PartyCard({ data, selected }: NodeProps<Node<PartyData, "eventParty">>) {
  const party = data.party;
  return (
    <div className={`event-party-card ${party.side} ${selected ? "selected" : ""}`}>
      {party.side === "publisher" ? <DirectedHandles target={false} /> : <DirectedHandles source={false} />}
      <div className="card-kicker">
        <span>{party.side === "publisher" ? "PRODUCER" : "CONSUMER"}</span>
        <span>{kindIcon(party.kind)} {party.kind}</span>
      </div>
      <div className="symbol-title"><strong title={party.label}>{party.label}</strong></div>
      <div className="card-path" title={`${party.file}:${party.line}`}>
        {shortPath(party.file, 30)}:{party.line}
      </div>
    </div>
  );
}

function ChannelCard({ data, selected }: NodeProps<Node<ChannelData, "eventChannel">>) {
  const channel = data.channel;
  return (
    <div className={`event-channel-card health-${channel.health} ${selected ? "selected" : ""}`}>
      <DirectedHandles />
      <div className="card-kicker">
        <span className="event-broker">{BROKER_LABELS[channel.broker]}</span>
        <span className={`event-health health-${channel.health}`}>{HEALTH_LABELS[channel.health]}</span>
      </div>
      <div className="symbol-title"><strong title={channel.topic}>{channel.topic}</strong></div>
      <div className="event-channel-metrics tabular">
        <span title="发布方数量">↑ {channel.publisher_count}</span>
        <span title="消费方数量">↓ {channel.consumer_count}</span>
        {channel.signature && (
          <span className="muted" title="AsyncAPI 声明的方向">{channel.signature}</span>
        )}
      </div>
    </div>
  );
}

const nodeTypes = {
  eventContainer: ContainerCard,
  eventParty: PartyCard,
  eventChannel: ChannelCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

const EDGE_STYLE: Record<EventEdge["relation"], { stroke: string; strokeWidth: number }> = {
  publishes_event: { stroke: "var(--sem-fn)", strokeWidth: 1.6 },
  subscribes_event: { stroke: "var(--sem-trait)", strokeWidth: 1.6 },
};

const EDGE_LABEL: Record<EventEdge["relation"], string> = {
  publishes_event: "发布",
  subscribes_event: "订阅",
};

export interface EventsViewProps {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  /** 上报「这个仓库根本没有事件资产」，供外壳在菜单标注 `(0)`。 */
  onBusinessEmpty?(empty: boolean): void;
  /** 将当前同代 core 投影上报给装配层，供自治左栏目录与右栏通道档案复用。 */
  onEventsData?(view: EventsProjection | null): void;
}

/**
 * 画布头左槽的纯上下文路径：根始终是 `事件全景`，聚焦通道或搜索只作为可清除的下一级，
 * 不再用裸筛选芯片替代面包屑，也不回退到全局历史。
 */
export function eventsHeaderContext(
  recipe: ViewRecipe,
  focusedTopic: string | null | undefined,
  onRecipe: (recipe: ViewRecipe) => void,
): ContextPathItem[] {
  const focused = recipe.eventChannel;
  const search = recipe.eventsSearch.trim();
  if (focused) {
    const label = focusedTopic ?? focused;
    return [
      {
        label: "事件全景",
        title: "清除通道聚焦，回到事件全景",
        onClick: () => onRecipe({ ...recipe, eventChannel: null }),
      },
      { label, title: label, current: true },
    ];
  }
  if (search) {
    const label = `搜索：${search}`;
    return [
      {
        label: "事件全景",
        title: "清除事件搜索，回到事件全景",
        onClick: () => onRecipe({ ...recipe, eventsSearch: "" }),
      },
      { label, title: label, current: true },
    ];
  }
  return [{ label: "事件全景", title: "当前视图根：事件全景", current: true }];
}

export function EventsView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onBusinessEmpty,
  onEventsData,
}: EventsViewProps) {
  const params = useMemo(() => eventsParams(recipe), [recipe]);
  // 稳定序列化做请求身份：eventsSearch / eventChannel 等纯前端字段变化不重发查询。
  const paramsKey = JSON.stringify(params);
  const query = useData(() => client.events(params), [client, paramsKey]);
  const data = query.data;

  useEffect(() => {
    onEventsData?.(data ?? null);
  }, [data, onEventsData]);
  useEffect(() => () => {
    onEventsData?.(null);
    // 仅在卸载时清空上报，避免上报回调引用变化导致短暂清空。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const search = recipe.eventsSearch;
  const focusChannelId = recipe.eventChannel;
  const projected = useMemo(
    () => (data ? projectEventsView(data, { eventsSearch: search, eventChannel: focusChannelId }) : null),
    [data, search, focusChannelId],
  );

  const budgetError = projected ? eventsBudgetError(projected) : null;
  const graph = useMemo(
    () => (projected && !budgetError && projected.channels.length > 0 ? eventsLayoutGraph(projected) : null),
    [projected, budgetError],
  );
  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const layoutOptions = useMemo(() => eventsLayoutOptions(direction), [direction]);
  const layout = useElkLayout(graph, layoutOptions);
  const links = useMemo<EventEdgeLink[]>(() => (projected ? eventsEdgeLinks(projected) : []), [projected]);

  const [selectedConsumer, setSelectedConsumer] = useState<string | null>(null);
  useEffect(() => {
    setSelectedConsumer(null);
  }, [data, focusChannelId]);
  const consumer = projected?.parties.find(
    (party) => party.side === "consumer" && party.id === selectedConsumer,
  ) ?? null;

  const businessEmpty = data !== null && data.total_count === 0;
  useEffect(() => {
    onBusinessEmpty?.(businessEmpty);
  }, [businessEmpty, onBusinessEmpty]);

  const baseNodes = useMemo<Node<Record<string, unknown>>[]>(() => {
    if (!projected || budgetError) return [];
    const result: Node<Record<string, unknown>>[] = [];
    const appendContainers = (
      groups: EventContainer[],
      side: EventPartyNode["side"],
    ) => {
      for (const container of groups) {
        const id = eventContainerKey(side, container.id);
        const position = layout.positions[id];
        if (!position) continue;
        result.push({
          id,
          type: "eventContainer",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          zIndex: 0,
          data: { container, side },
        });
      }
    };
    appendContainers(projected.publisher_groups, "publisher");
    const busPosition = layout.positions[EVENT_BUS_ID];
    if (busPosition) {
      result.push({
        id: EVENT_BUS_ID,
        type: "eventContainer",
        position: { x: busPosition.x, y: busPosition.y },
        width: busPosition.width,
        height: busPosition.height,
        zIndex: 0,
        data: {
          container: {
            id: EVENT_BUS_ID,
            label: "事件通道",
            path: "event:",
            channel_count: projected.channels.length,
            party_count: projected.summary.publisher_count + projected.summary.consumer_count,
          },
          side: "bus",
        },
      });
    }
    appendContainers(projected.consumer_groups, "consumer");
    for (const channel of projected.channels) {
      const position = layout.positions[channel.id];
      // 通道只挂在总线容器里；总线没就位就不渲染，避免新旧父容器混用。
      if (!position || !busPosition) continue;
      result.push({
        id: channel.id,
        type: "eventChannel",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        parentId: EVENT_BUS_ID,
        extent: "parent",
        zIndex: 1,
        data: { channel },
      });
    }
    for (const party of projected.parties) {
      const id = eventPartyKey(party);
      const parentId = eventContainerKey(party.side, party.container_id);
      const position = layout.positions[id];
      const parentPosition = layout.positions[parentId];
      if (!position || !parentPosition) continue;
      result.push({
        id,
        type: "eventParty",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        parentId,
        extent: "parent",
        zIndex: 2,
        data: { party },
      });
    }
    return result;
  }, [projected, budgetError, layout.positions]);

  const baseEdges = useMemo<Edge<RoutedEdgeData>[]>(() => {
    return links.map((link) => {
      const route = layout.edges[link.id];
      return {
        id: link.id,
        type: "elk",
        source: link.source,
        target: link.target,
        label: EDGE_LABEL[link.edge.relation],
        data: { ...(route ? { route } : {}), labelClass: `event-edge-${link.edge.relation}` },
        style: EDGE_STYLE[link.edge.relation],
      };
    });
  }, [layout.edges, links]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges);
  const [fitRequest, setFitRequest] = useState(0);
  const fitIdentity = useMemo(
    () => (baseNodes.length > 0 ? `events:${direction}:${layoutSignature(baseNodes)}` : null),
    [baseNodes, direction],
  );

  const resetLayout = () => {
    interaction.resetLayout();
    setFitRequest((previous) => previous + 1);
  };

  const focusedChannel = focusChannelId && data ? findEventChannel(data, focusChannelId) : null;
  const contextPath = (
    <ViewContextPath items={eventsHeaderContext(recipe, focusedChannel?.topic, onRecipe)} />
  );

  const summary = projected?.summary;
  const summaryPill = projected && summary ? (
    <MetricsPopover
      title="事件流健康摘要"
      summary={`已连通 ${summary.connected_count} · 无人消费 ${summary.unconsumed_count} · 孤立消费 ${summary.orphan_consumer_count} 通道`}
      metrics={[
        { label: "当前投影通道", value: projected.channels.length, hint: focusChannelId ? "单通道聚焦切片" : search.trim() ? "搜索过滤切片" : "当前全部通道" },
        { label: "已连通通道", value: summary.connected_count, tone: "good", hint: "既有发布也有消费" },
        { label: "无人消费通道", value: summary.unconsumed_count, tone: summary.unconsumed_count > 0 ? "warn" : "default", hint: "只有发布方" },
        { label: "孤立消费通道", value: summary.orphan_consumer_count, tone: summary.orphan_consumer_count > 0 ? "warn" : "default", hint: "未识别到发布方" },
        { label: "发布方参与数", value: summary.publisher_count, hint: "当前切片内真实发布函数/方法" },
        { label: "消费方参与数", value: summary.consumer_count, hint: "当前切片内真实订阅函数/方法" },
        { label: "当前画布节点 / 边", value: `${baseNodes.length} / ${links.length}`, hint: "三段流实际入图规模" },
      ]}
    >
      {data?.truncated && (
        <div className="metrics-note">
          core 投影已按单次返回预算截断：原始返回 {data.channels.length}/{data.total_count} 通道。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const primaryAction = consumer ? (
    <EventToFlowAction recipe={recipe} consumer={consumer} onRecipe={onRecipe} />
  ) : undefined;
  const banner = data?.truncated ? (
    <div className="view-banner warning" role="status">
      <strong>事件通道已按预算截断</strong>
      <span>显示 {data.channels.length}/{data.total_count} 通道（已达单次返回上限），按协议/topic 稳定排序后截断。</span>
    </div>
  ) : undefined;

  const resetFilters = () => {
    onRecipe({
      ...recipe,
      eventsSearch: "",
      eventChannel: null,
      eventsBrokers: [],
      eventsHealth: [],
      eventsScope: null,
      eventsTopicPrefix: null,
    });
  };
  const narrowed = recipe.eventsSearch.trim() !== ""
    || recipe.eventChannel !== null
    || recipe.eventsBrokers.length > 0
    || recipe.eventsHealth.length > 0
    || recipe.eventsScope !== null
    || recipe.eventsTopicPrefix !== null;

  if (query.error) {
    return (
      <ViewShell className="events-view" ariaLabel="异步事件流" contextPath={contextPath}>
        <div className="view-message error">事件流查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || query.loading || !projected) {
    return (
      <ViewShell className="events-view" ariaLabel="异步事件流" contextPath={contextPath}>
        <div className="view-message"><span className="spinner" />正在投影异步事件流…</div>
      </ViewShell>
    );
  }

  return (
    <ViewShell
      className="events-view"
      ariaLabel="异步事件流"
      contextPath={contextPath}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas events-canvas">
        {budgetError ? (
          <div className="view-message error">{budgetError}</div>
        ) : projected.channels.length === 0 ? (
          <div className="view-message events-empty">
            <strong>{narrowed ? "当前过滤下没有事件通道" : "当前索引未发现异步事件"}</strong>
            {!narrowed && data.hints.map((hint) => <span key={hint}>{hint}</span>)}
            {narrowed && <span className="muted">可清除搜索、通道聚焦或筛选芯片恢复全部通道。</span>}
            {narrowed && (
              <button type="button" className="view-action" onClick={resetFilters}>清除过滤</button>
            )}
          </div>
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局三段事件流…</div>
        ) : layout.error ? (
          <div className="view-message error">ELK 布局失败：{layout.error}</div>
        ) : (
          <GraphStage<Node<Record<string, unknown>>, Edge<RoutedEdgeData>>
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            interaction={interaction}
            onPaneClick={() => setSelectedConsumer(null)}
            onReset={resetLayout}
            onNodeClick={(node) => {
              const payload = node.data as {
                container?: EventContainer;
                side?: EventPartyNode["side"] | "bus";
                party?: EventPartyNode;
                channel?: EventChannelCard;
              };
              if (payload.party) {
                onNode(inspectorFromParty(payload.party));
                setSelectedConsumer(payload.party.side === "consumer" ? payload.party.id : null);
                return;
              }
              setSelectedConsumer(null);
              if (payload.channel) {
                onNode(inspectorFromChannel(payload.channel));
                return;
              }
              if (payload.container && payload.side && payload.side !== "bus") {
                onNode(inspectorFromContainer(payload.container, payload.side));
              }
            }}
            onEdgeClick={(edge) => {
              setSelectedConsumer(null);
              const link = links.find((candidate) => candidate.id === edge.id);
              if (!link) return;
              const fill = (id: string) => {
                const channel = projected.channels.find((candidate) => candidate.id === id);
                if (channel) return channel.topic;
                const party = projected.parties.find((candidate) => candidate.id === id);
                return party ? party.label : id;
              };
              onEdge(eventEdgeTitle(link.edge, fill), [pathEdgeFromEventEdge(link.edge)]);
            }}
            legendTitle="事件流图例"
            legendItems={EVENTS_LEGEND_ITEMS}
            layoutDirection={{ direction, onToggle: toggleDirection }}
            fitIdentity={fitIdentity}
            fitRequest={fitRequest + (recipe.impact ? 1 : 0)}
            fitPadding={0.08}
            miniMap
            miniMapLabel="事件流缩略图"
            minZoom={0.04}
            maxZoom={1.8}
          />
        )}
      </div>
    </ViewShell>
  );
}
