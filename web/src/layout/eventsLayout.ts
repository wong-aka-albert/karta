/**
 * 视图 11 的三段式 ELK 布局输入。
 *
 * 本文件包含:
 * - [`EVENTS_LAYOUT_OPTIONS`] —分层 RIGHT + 正交路由 + `INCLUDE_CHILDREN`;
 * - [`eventsEdgeLinks`] —把 `publishes_event`/`subscribes_event` 解析成带命名空间的端点;
 * - [`eventsLayoutGraph`] —左「发布方模块容器」/中「事件通道总线」/右「消费方模块容器」的根图。
 *
 * 口径:
 * - 同一个模块可能既发布又消费，容器与参与方节点都按 `pub:`/`sub:` 命名空间隔离;
 * - 通道卡统一放进中间「事件通道总线」复合容器:没有真实边的通道（AsyncAPI 声明但代码
 *   还没接）也不会被 ELK 的孤立节点规则甩到左右栏;
 * - 两端都在 `parties`/`channels` 里的边才进布局，缺一端就丢——不画悬空线;
 * - 跨容器边挂在 root，由 `extractElkLayout` 按容器原点转成画布绝对坐标。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type { EventEdge, EventPartyNode, EventsView } from "../api/types";
import { BUSINESS_LAYOUT_OPTIONS } from "./businessGraph";
import { eventContainerKey, eventPartyKey } from "../shared/eventsShared";
import type { GraphDirection } from "../shared/graphDirection";

export const EVENTS_LAYOUT_OPTIONS: Record<string, string> = {
  ...BUSINESS_LAYOUT_OPTIONS,
  "elk.spacing.nodeNode": "36",
  "elk.layered.spacing.nodeNodeBetweenLayers": "110",
};

/** 按方向生成事件三段图选项：LR 为左→右三段，TB 为上→下三段。 */
export function eventsLayoutOptions(direction: GraphDirection): Record<string, string> {
  return {
    ...EVENTS_LAYOUT_OPTIONS,
    "elk.direction": direction,
    // 三段根节点按语义分区锁定次序，孤立的发布方/通道/消费方不会被连通分量打包挤到别的段。
    "elk.partitioning.activate": "true",
    "elk.separateConnectedComponents": "false",
  };
}

const CONTAINER_PADDING = "[top=56,left=20,bottom=20,right=20]";

/** 中间「事件通道总线」复合容器 ID。 */
export const EVENT_BUS_ID = "event:channel-bus";

export const EVENT_CHANNEL_SIZE = { width: 296, height: 118 } as const;
export const EVENT_PARTY_SIZE = { width: 232, height: 76 } as const;

export interface EventEdgeLink {
  /** ELK/React Flow 边 ID;保留原始 edges 数组下标,便于回取 route。 */
  id: string;
  edge: EventEdge;
  source: string;
  target: string;
}

/**
 * 把事件边解析成可布局端点。
 *
 * 只有两端都真实存在的边才进入布局:发布边是 `pub:<party>` → `event:...`,
 * 订阅边是 `event:...` → `sub:<party>`。缺参与方或通道就丢,不画悬空线。
 */
export function eventsEdgeLinks(view: Pick<EventsView, "channels" | "parties" | "edges">): EventEdgeLink[] {
  const channels = new Set(view.channels.map((channel) => channel.id));
  const publishers = new Set<string>();
  const consumers = new Set<string>();
  for (const party of view.parties) {
    if (party.side === "publisher") publishers.add(party.id);
    else consumers.add(party.id);
  }
  const links: EventEdgeLink[] = [];
  view.edges.forEach((edge, index) => {
    if (edge.relation === "publishes_event") {
      if (!publishers.has(edge.src) || !channels.has(edge.dst)) return;
      links.push({
        id: `e${index}`,
        edge,
        source: eventPartyKey({ side: "publisher", id: edge.src }),
        target: edge.dst,
      });
      return;
    }
    if (!channels.has(edge.src) || !consumers.has(edge.dst)) return;
    links.push({
      id: `e${index}`,
      edge,
      source: edge.src,
      target: eventPartyKey({ side: "consumer", id: edge.dst }),
    });
  });
  return links;
}

function containerChildren(
  view: Pick<EventsView, "parties">,
  side: EventPartyNode["side"],
  containerId: string,
): ElkNode[] {
  return view.parties
    .filter((party) => party.side === side && party.container_id === containerId)
    .map((party) => ({
      id: eventPartyKey(party),
      width: EVENT_PARTY_SIZE.width,
      height: EVENT_PARTY_SIZE.height,
    }));
}

/** 三段式 ELK 根图：发布方段（0）→ 通道总线段（1）→ 消费方段（2），横/纵由根 direction 决定。 */
export function eventsLayoutGraph(
  view: Pick<EventsView, "publisher_groups" | "consumer_groups" | "channels" | "parties" | "edges">,
): ElkNode {
  const root: ElkNode = { id: "root", children: [], edges: [] };
  const publisherContainers: ElkNode[] = view.publisher_groups.map((group) => ({
    id: eventContainerKey("publisher", group.id),
    children: containerChildren(view, "publisher", group.id),
    layoutOptions: {
      "elk.partitioning.activate": "false",
      "elk.partitioning.partition": "0",
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "16",
    },
  }));
  const consumerContainers: ElkNode[] = view.consumer_groups.map((group) => ({
    id: eventContainerKey("consumer", group.id),
    children: containerChildren(view, "consumer", group.id),
    layoutOptions: {
      "elk.partitioning.activate": "false",
      "elk.partitioning.partition": "2",
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "16",
    },
  }));
  const bus: ElkNode = {
    id: EVENT_BUS_ID,
    children: view.channels.map((channel) => ({
      id: channel.id,
      width: EVENT_CHANNEL_SIZE.width,
      height: EVENT_CHANNEL_SIZE.height,
    })),
    layoutOptions: {
      "elk.partitioning.activate": "false",
      "elk.partitioning.partition": "1",
      "elk.padding": CONTAINER_PADDING,
      "elk.spacing.nodeNode": "18",
    },
  };
  root.children = [...publisherContainers, bus, ...consumerContainers];
  root.edges = eventsEdgeLinks(view).map((link) => ({
    id: link.id,
    sources: [link.source],
    targets: [link.target],
  }));
  return root;
}