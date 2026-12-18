/**
 * 视图 11:异步事件流。
 *
 * 本文件包含:
 * - [`EventsView`] —三段式 ELK 水平流(左发布方容器 / 中事件通道总线 / 右消费方容器);
 * - [`ContainerCard`]/[`PartyCard`]/[`ChannelCard`] —模块容器、参与方与通道卡片。
 *
 * 硬约束:
 * - 事实全部来自 core `EventsView`(Bridge `/api/view/events` 或 WASM `events()`):
 *   前端不补边、不改健康态、不猜 topic;
 * - ELK 只在 Worker 里跑;父容器坐标没就位时不挂子节点,避免新旧容器混用;
 * - 通道卡上的「Blast Radius」直接把通道 ID 交给真实的 `impact`(事件节点本身就是图节点,
 *   发布/订阅边已在 `DEFAULT_IMPACT_RELATIONS` 里);
 * - 选中消费方函数才提供「展开执行流 →」,发布方与通道不提供。
 */

import { useEffect, useMemo, useState } from "react";
import {
  Background,
  Handle,
  Position,
  ReactFlow,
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
  PathEdge,
} from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { kindIcon, shortPath, type InspectorNode } from "../../shared/ui";
import { useInteractiveGraph, layoutSignature } from "../../hooks/useInteractiveGraph";
import { useData } from "../../hooks/useData";
import { LayoutFitController } from "../../components/base/dataModelFit";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { EVENTS_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextChip,
  ViewShell,
} from "../../components/shell/ViewShell";
import { flowFromEventConsumer } from "../../shared/viewShortcuts";
import { EventToFlowAction } from "../../components/base/viewActions";
import {
  EVENTS_LAYOUT_OPTIONS,
  EVENT_BUS_ID,
  eventsEdgeLinks,
  eventsLayoutGraph,
  type EventEdgeLink,
} from "../../layout/eventsLayout";
import { useElkLayout } from "../../layout/useElkLayout";
import type { ViewRecipe } from "../../state/recipe";
import {
  BROKER_LABELS,
  HEALTH_LABELS,
  channelTitle,
  eventContainerKey,
  eventEdgeTitle,
  eventPartyKey,
  eventsBudgetError,
  inspectorFromChannel,
  inspectorFromContainer,
  inspectorFromParty,
  pathEdgeFromEventEdge,
} from "../../shared/eventsShared";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";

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
      <Handle type={party.side === "publisher" ? "source" : "target"} position={party.side === "publisher" ? Position.Right : Position.Left} />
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
      <Handle type="target" position={Position.Left} />
      <Handle type="source" position={Position.Right} />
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

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  /** 兼容旧调用方；通道卡上的 Blast 按钮已移除，影响面统一从右栏或 ⋯ 更多触发。 */
  onImpact?(targetId: string): void;
  /** 上报「这个仓库根本没有事件资产」,供左栏收起无效筛选。 */
  onBusinessEmpty(empty: boolean): void;
}

export function EventsView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onBusinessEmpty,
}: Props) {
  const spacePan = useSpacePan();
  const params = useMemo(() => eventsParams(recipe), [recipe]);
  // 稳定序列化做请求身份:Audit/Blast 等无关 recipe 字段变化不重发查询。
  const key = JSON.stringify(params);
  const query = useData(() => client.events(params), [client, key]);
  const data = query.data;

  const budgetError = data ? eventsBudgetError(data) : null;
  const graph = useMemo(
    () => (data && !budgetError && data.total_count > 0 ? eventsLayoutGraph(data) : null),
    [budgetError, data],
  );
  const layout = useElkLayout(graph, EVENTS_LAYOUT_OPTIONS);
  const links = useMemo<EventEdgeLink[]>(() => (data ? eventsEdgeLinks(data) : []), [data]);

  const [selectedConsumer, setSelectedConsumer] = useState<string | null>(null);
  const consumer = data?.parties.find(
    (party) => party.side === "consumer" && party.id === selectedConsumer,
  ) ?? null;

  const empty = data !== null && data.total_count === 0;
  useEffect(() => {
    onBusinessEmpty(empty);
  }, [empty, onBusinessEmpty]);

  const baseNodes = useMemo<Node<Record<string, unknown>>[]>(() => {
    if (!data || budgetError) return [];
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
    appendContainers(data.publisher_groups, "publisher");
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
            channel_count: data.channels.length,
            party_count: data.summary.publisher_count + data.summary.consumer_count,
          },
          side: "bus",
        },
      });
    }
    appendContainers(data.consumer_groups, "consumer");
    for (const channel of data.channels) {
      const position = layout.positions[channel.id];
      // 通道只挂在总线容器里;总线没就位就不渲染,避免新旧父容器混用。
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
    for (const party of data.parties) {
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
  }, [budgetError, data, layout.positions]);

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
  // 三段流的边缘列(尤其 Blast Radius 之后的新高亮)必须重新适配一次视口:
  // 身份只吃布局坐标签名,hover/选中/overlay 不触发,不会抢用户的缩放。
  const [fitRequest, setFitRequest] = useState(0);
  const fitIdentity = useMemo(
    () => (baseNodes.length > 0 ? `events::${layoutSignature(baseNodes)}` : null),
    [baseNodes],
  );

  const resetLayout = () => {
    interaction.resetLayout();
    setFitRequest((previous) => previous + 1);
  };
  const contextPath = (recipe.eventsTopicPrefix || recipe.eventsScope) ? (
    <>
      {recipe.eventsTopicPrefix && (
        <ViewContextChip
          label="topic"
          value={recipe.eventsTopicPrefix}
          clearLabel="清除主题前缀"
          onClear={() => onRecipe({ ...recipe, eventsTopicPrefix: null })}
        />
      )}
      {recipe.eventsScope && (
        <ViewContextChip
          label="scope"
          value={recipe.eventsScope}
          clearLabel="清除作用域"
          onClear={() => onRecipe({ ...recipe, eventsScope: null })}
        />
      )}
    </>
  ) : undefined;
  const summaryPill = data ? (
    <MetricsPopover
      title="事件流健康摘要"
      summary={`✓ ${data.summary.connected_count} · ⚠ ${data.summary.unconsumed_count} · ○ ${data.summary.orphan_consumer_count} 通道`}
      metrics={[
        { label: "通道总数（过滤后、截断前）", value: data.summary.total_channels, hint: "括号汇总口径" },
        { label: "✓ 已连通通道", value: data.summary.connected_count, tone: "good", hint: "既有发布也有消费" },
        { label: "⚠ 无人消费通道", value: data.summary.unconsumed_count, tone: data.summary.unconsumed_count > 0 ? "warn" : "default", hint: "只有发布方" },
        { label: "○ 孤立消费通道", value: data.summary.orphan_consumer_count, tone: data.summary.orphan_consumer_count > 0 ? "warn" : "default", hint: "未识别到发布方" },
        { label: "发布方参与数", value: data.summary.publisher_count, hint: "发布函数/方法" },
        { label: "消费方参与数", value: data.summary.consumer_count, hint: "订阅函数/方法" },
        { label: "当前渲染通道", value: data.channels.length, hint: data.truncated ? `已截断（上限 ${recipe.eventsLimit}）` : "未截断", tone: data.truncated ? "warn" : "default" },
        { label: "当前活跃节点 / 边", value: `${interaction.nodes.length} / ${links.length}`, hint: "三段流实际入图规模" },
      ]}
    >
      {data.truncated && (
        <div className="metrics-note">
          显示 {data.channels.length}/{data.total_count} 通道：通道按协议/topic 稳定排序后截断。
        </div>
      )}
      {data.hints.length > 0 && (
        <div className="metrics-note">{data.hints.join(" · ")}</div>
      )}
    </MetricsPopover>
  ) : undefined;
  const primaryAction = consumer && flowFromEventConsumer(recipe, consumer) ? (
    <EventToFlowAction recipe={recipe} consumer={consumer} onRecipe={onRecipe} />
  ) : undefined;
  const banner = data?.truncated ? (
    <div className="view-banner warning" role="status">
      <strong>事件通道已按预算截断</strong>
      <span>显示 {data.channels.length}/{data.total_count} 通道（上限 {recipe.eventsLimit}）；按协议/topic 稳定排序后截断。</span>
    </div>
  ) : undefined;

  if (query.error) {
    return (
      <ViewShell className="events-view" ariaLabel="异步事件流" {...(contextPath ? { contextPath } : {})}>
        <div className="view-message error">事件流查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || query.loading) {
    return (
      <ViewShell className="events-view" ariaLabel="异步事件流" {...(contextPath ? { contextPath } : {})}>
        <div className="view-message"><span className="spinner" />正在投影异步事件流…</div>
      </ViewShell>
    );
  }

  return (
    <ViewShell
      className="events-view"
      ariaLabel="异步事件流"
      {...(contextPath ? { contextPath } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas events-canvas">
        {budgetError ? (
          <div className="view-message error">{budgetError}</div>
        ) : data.total_count === 0 ? (
          <div className="view-message events-empty">
            <strong>{hasFilters(recipe) ? "当前过滤下没有事件通道" : "当前索引未发现异步事件"}</strong>
            {data.hints.map((hint) => <span key={hint}>{hint}</span>)}
            {hasFilters(recipe) && <span className="muted">可点左栏「重置筛选」恢复全部通道。</span>}
          </div>
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局三段事件流…</div>
        ) : layout.error ? (
          <div className="view-message error">ELK 布局失败：{layout.error}</div>
        ) : (
          <ReactFlow
            className={spacePan ? SPACE_PAN_CLASS : undefined}
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            onNodesChange={interaction.onNodesChange}
            elevateNodesOnSelect={false}
            minZoom={0.04}
            maxZoom={1.8}
            nodesDraggable={!spacePan}
            nodesConnectable={false}
            onPaneClick={() => {
              interaction.clearSelection();
              setSelectedConsumer(null);
            }}
            onNodeClick={(_, node) => {
              interaction.selectNode(node.id);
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
            onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
            onNodeMouseLeave={() => interaction.hoverNode(null)}
            onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
            onEdgeMouseLeave={() => interaction.hoverEdge(null)}
            onEdgeClick={(_, edge) => {
              interaction.selectEdge(edge.id);
              const link = links.find((candidate) => candidate.id === edge.id);
              if (!link) return;
              const fill = (id: string) => {
                const channel = data.channels.find((candidate) => candidate.id === id);
                if (channel) return channel.topic;
                const party = data.parties.find((candidate) => candidate.id === id);
                return party ? party.label : id;
              };
              onEdge(eventEdgeTitle(link.edge, fill), [pathEdgeFromEventEdge(link.edge)]);
            }}
          >
            <Background gap={24} size={1} color="var(--grid-dot)" />
            <LayoutFitController
              identity={fitIdentity}
              nodeCount={baseNodes.length}
              // Blast 开关会改变高亮集合而布局不变:显式换一个 request 序号再适配一次。
              request={fitRequest + (recipe.impact ? 1 : 0)}
            />
            <FlowCanvasControlIsland
              onReset={resetLayout}
              canReset={interaction.canReset}
              fitPadding={0.08}
            />
          </ReactFlow>
        )}
        {data.total_count > 0 && (
          <CanvasLegend title="事件流图例" items={EVENTS_LEGEND_ITEMS} />
        )}
      </div>
    </ViewShell>
  );
}

/** 左侧是否设置了任何会收窄结果的筛选(空态文案据此区分「没有」与「被筛掉」)。 */
function hasFilters(recipe: ViewRecipe): boolean {
  return recipe.eventsBrokers.length > 0
    || recipe.eventsHealth.length > 0
    || recipe.eventsScope !== null
    || recipe.eventsTopicPrefix !== null;
}

/** 通道卡片标题在检视器里也用同一份口径。 */
export { channelTitle };
