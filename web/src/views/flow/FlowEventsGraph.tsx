import { useMemo, useState } from "react";
import { type Edge, type Node, type NodeProps } from "@xyflow/react";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { EventChannelCard, EventPartyNode, EventsView, PathEdge } from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { DirectedHandles, GraphStage } from "../../components/shell/GraphStage";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { layoutSignature, useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { EVENTS_LAYOUT_OPTIONS, eventsEdgeLinks, type EventEdgeLink } from "../../layout/eventsLayout";
import { useElkLayout } from "../../layout/useElkLayout";
import {
  BROKER_LABELS,
  HEALTH_LABELS,
  eventPartyKey,
  inspectorFromChannel,
  inspectorFromParty,
  pathEdgeFromEventEdge,
} from "../../shared/eventsShared";
import { kindIcon, shortPath, type InspectorNode } from "../../shared/ui";

export interface FlowEventsGraphProps {
  view: EventsView;
  onInspect(node: InspectorNode): void;
  onEvidence(title: string, links: PathEdge[]): void;
  onOpenEntry(entryId: string, parent: { topic?: string }): void;
  onFocusChannel(channelId: string | null): void;
}

interface EventGraphNodeData extends Record<string, unknown> {
  kind: "party" | "channel";
  party?: EventPartyNode;
  channel?: EventChannelCard;
}
type FlowEventNode = Node<EventGraphNodeData, "flowEventParty" | "flowEventChannel">;

const PARTY_WIDTH = 228;
const PARTY_HEIGHT = 76;
const CHANNEL_WIDTH = 288;
const CHANNEL_HEIGHT = 104;

function PartyBox({ data, selected }: NodeProps<FlowEventNode>) {
  const party = data.party!;
  return (
    <div
      className={`flow-event-party ${party.side}${selected ? " selected" : ""}`}
      style={{ width: PARTY_WIDTH, height: PARTY_HEIGHT }}
    >
      {party.side === "publisher" ? <DirectedHandles target={false} /> : <DirectedHandles source={false} />}
      <span className="flow-event-side">{party.side === "publisher" ? "发布方" : "消费方"}</span>
      <strong title={party.label}>{party.label}</strong>
      <small>{kindIcon(party.kind)} {shortPath(party.file, 26)}:{party.line}</small>
    </div>
  );
}

function ChannelBox({ data, selected }: NodeProps<FlowEventNode>) {
  const channel = data.channel!;
  return (
    <div
      className={`flow-event-channel health-${channel.health}${selected ? " selected" : ""}`}
      style={{ width: CHANNEL_WIDTH, height: CHANNEL_HEIGHT }}
    >
      <DirectedHandles />
      <div className="flow-event-channel-top">
        <span>{BROKER_LABELS[channel.broker]}</span>
        <span className={`flow-card-health health-${channel.health}`}>{HEALTH_LABELS[channel.health]}</span>
      </div>
      <strong title={channel.topic}>{channel.topic}</strong>
      <div className="flow-event-channel-meta tabular">
        <span>↑ {channel.publisher_count}</span>
        <span>↓ {channel.consumer_count}</span>
      </div>
    </div>
  );
}

const NODE_TYPES = { flowEventParty: PartyBox, flowEventChannel: ChannelBox };
const EDGE_TYPES = { elk: ElkOrthogonalEdge };

interface PartyPlacement {
  id: string;
  width: number;
  height: number;
  partition: number;
  data: EventGraphNodeData;
}

function eventsGraphOptions(direction: "RIGHT" | "DOWN"): Record<string, string> {
  return {
    ...EVENTS_LAYOUT_OPTIONS,
    "elk.direction": direction,
    // 三段根节点按发布方 / 通道 / 消费方锁定次序，孤立节点也留在自己的语义层。
    "elk.partitioning.activate": "true",
    "elk.separateConnectedComponents": "false",
    "elk.padding": "[top=28,left=28,bottom=28,right=28]",
  };
}

/** L2B 事件发布—订阅拓扑：ELK Worker 三层正交布线，事实全部来自同一代 EventsView。 */
export function FlowEventsGraph({
  view,
  onInspect,
  onEvidence,
  onOpenEntry,
  onFocusChannel,
}: FlowEventsGraphProps) {
  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const links = useMemo(() => eventsEdgeLinks(view), [view]);
  const publishers = useMemo(() => view.parties.filter((party) => party.side === "publisher"), [view.parties]);
  const consumers = useMemo(() => view.parties.filter((party) => party.side === "consumer"), [view.parties]);
  const [lockedId, setLockedId] = useState<string | null>(null);
  const [hoverId, setHoverId] = useState<string | null>(null);
  const activeId = hoverId ?? lockedId;

  const placements = useMemo<PartyPlacement[]>(() => [
    ...publishers.map((party): PartyPlacement => ({
      id: eventPartyKey(party),
      width: PARTY_WIDTH,
      height: PARTY_HEIGHT,
      partition: 0,
      data: { kind: "party", party },
    })),
    ...view.channels.map((channel): PartyPlacement => ({
      id: channel.id,
      width: CHANNEL_WIDTH,
      height: CHANNEL_HEIGHT,
      partition: 1,
      data: { kind: "channel", channel },
    })),
    ...consumers.map((party): PartyPlacement => ({
      id: eventPartyKey(party),
      width: PARTY_WIDTH,
      height: PARTY_HEIGHT,
      partition: 2,
      data: { kind: "party", party },
    })),
  ], [consumers, publishers, view.channels]);

  const elkGraph = useMemo<ElkNode | null>(() => {
    if (placements.length === 0) return null;
    return {
      id: "flow-events",
      children: placements.map((placement) => ({
        id: placement.id,
        width: placement.width,
        height: placement.height,
        layoutOptions: { "elk.partitioning.partition": String(placement.partition) },
      })),
      edges: links.map((link) => ({ id: link.id, sources: [link.source], targets: [link.target] })),
    };
  }, [links, placements]);
  const options = useMemo(() => eventsGraphOptions(direction), [direction]);
  const layout = useElkLayout(elkGraph, options);

  const baseNodes = useMemo<FlowEventNode[]>(() => {
    if (layout.loading || layout.error) return [];
    return placements.flatMap((placement) => {
      const position = layout.positions[placement.id];
      if (!position) return [];
      return [{
        id: placement.id,
        type: placement.data.kind === "party" ? "flowEventParty" as const : "flowEventChannel" as const,
        position: { x: position.x, y: position.y },
        width: position.width || placement.width,
        height: position.height || placement.height,
        data: placement.data,
      }];
    });
  }, [layout.error, layout.loading, layout.positions, placements]);
  const baseEdges = useMemo<Edge<RoutedEdgeData>[]>(() => {
    if (layout.loading || layout.error) return [];
    return links.map((link) => {
      const route = layout.edges[link.id];
      return {
        id: link.id,
        type: "elk" as const,
        source: link.source,
        target: link.target,
        label: link.edge.relation === "publishes_event" ? "发布" : "订阅",
        data: { ...(route ? { route } : {}) },
        animated: false,
        style: {
          stroke: link.edge.relation === "publishes_event" ? "var(--sem-fn)" : "var(--sem-trait)",
          opacity: activeId && activeId !== link.source && activeId !== link.target ? 0.12 : 1,
        },
      };
    });
  }, [activeId, layout.edges, layout.error, layout.loading, links]);
  const interaction = useInteractiveGraph<FlowEventNode, Edge<RoutedEdgeData>>(baseNodes, baseEdges);
  const fitIdentity = useMemo(
    () => `flow-events:${direction}:${layoutSignature(baseNodes)}`,
    [baseNodes, direction],
  );

  const linkById = useMemo(() => new Map(links.map((link) => [link.id, link] as const)), [links]);
  const openPartyEntry = (party: EventPartyNode) => {
    const key = eventPartyKey(party);
    const link = links.find((candidate) => candidate.source === key || candidate.target === key);
    const channelId = link
      ? (link.edge.relation === "publishes_event" ? link.edge.dst : link.edge.src)
      : null;
    const channel = view.channels.find((item) => item.id === channelId);
    onOpenEntry(party.id, { ...(channel ? { topic: channel.id } : {}) });
  };

  return (
    <div className="flow-events-graph" aria-label="异步事件发布订阅拓扑">
      {layout.error ? (
        <div className="view-message error">事件拓扑布局失败：{layout.error}</div>
      ) : layout.loading ? (
        <div className="view-message"><span className="spinner" />正在布局事件发布—订阅拓扑…</div>
      ) : (
        <GraphStage<FlowEventNode, Edge<RoutedEdgeData>>
          nodes={interaction.nodes}
          edges={interaction.edges}
          nodeTypes={NODE_TYPES}
          edgeTypes={EDGE_TYPES}
          interaction={{
            ...interaction,
            hoverNode: (id) => setHoverId(id),
            clearSelection: () => {
              interaction.clearSelection();
              setHoverId(null);
            },
          }}
          onNodeClick={(graphNode) => {
            const data = graphNode.data;
            if (data.party) {
              setLockedId(graphNode.id);
              onInspect(inspectorFromParty(data.party));
              onFocusChannel(null);
              if (data.party.side === "consumer") openPartyEntry(data.party);
              return;
            }
            if (data.channel) {
              setLockedId(graphNode.id);
              onInspect(inspectorFromChannel(data.channel));
              onFocusChannel(data.channel.id);
            }
          }}
          onNodeDoubleClick={(graphNode) => {
            const party = graphNode.data.party;
            if (party) openPartyEntry(party);
          }}
          onEdgeClick={(edge) => {
            const link = linkById.get(edge.id) as EventEdgeLink | undefined;
            if (!link) return;
            onEvidence(
              link.edge.relation === "publishes_event" ? "事件发布证据" : "事件订阅证据",
              [pathEdgeFromEventEdge(link.edge)],
            );
          }}
          onPaneClick={() => {
            setLockedId(null);
            setHoverId(null);
            onFocusChannel(null);
          }}
          legendTitle="事件拓扑图例"
          legendItems={[
            { swatch: "solid", color: "var(--sem-fn)", label: "发布方 → 事件通道" },
            { swatch: "solid", color: "var(--sem-trait)", label: "事件通道 → 消费方" },
            { swatch: "text", symbol: "击", label: "单击发布方 / 消费方进入单入口全貌" },
          ]}
          layoutDirection={{ direction, onToggle: toggleDirection }}
          fitIdentity={fitIdentity}
          fitPadding={0.1}
          miniMap={placements.length > 6}
          miniMapLabel="事件拓扑缩略图"
          minZoom={0.2}
          maxZoom={1.8}
        />
      )}
    </div>
  );
}
