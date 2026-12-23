/**
 * 异步事件一等视图的纯前端确定性投影切片。
 *
 * 纪律:
 * - 所有事实（通道、参与方、边、容器、健康态）只来自 core `EventsView`；
 * - 切片只做「保留 / 丢弃」并据实重算汇总与容器计数，绝不补边、补参与方或猜 Topic；
 * - `eventsSearch` 与 `eventChannel` 都不改变 core 请求，目录、画布与档案共用这里的函数。
 */

import type {
  EventChannelCard,
  EventContainer,
  EventPartyNode,
  EventsView,
} from "../../api/types";
import { BROKER_LABELS } from "../../shared/eventsShared";

/** 通道自身的可检索文本（不含未证实的参与方）。 */
function channelSearchText(channel: EventChannelCard): string {
  return [
    channel.topic,
    channel.label,
    channel.id,
    channel.broker,
    BROKER_LABELS[channel.broker] ?? "",
    channel.file,
  ].join("\n").toLowerCase();
}

/** 参与方自身的可检索文本。 */
function partySearchText(party: EventPartyNode): string {
  return [party.label, party.file, party.id, party.kind].join("\n").toLowerCase();
}

function partyKeyOf(side: EventPartyNode["side"], id: string): string {
  return `${side}:${id}`;
}

/** 把 `view` 收窄到指定通道集合，并只保留这些通道真实相连的边、参与方与容器。 */
export function sliceEventsToChannels(
  view: EventsView,
  channelIds: ReadonlySet<string>,
): EventsView {
  const channels = view.channels.filter((channel) => channelIds.has(channel.id));
  const keptChannelIds = new Set(channels.map((channel) => channel.id));

  const partyKeys = new Set(view.parties.map((party) => partyKeyOf(party.side, party.id)));
  const connectedPartyKeys = new Set<string>();

  const edges = view.edges.filter((edge) => {
    if (edge.relation === "publishes_event") {
      const key = partyKeyOf("publisher", edge.src);
      if (!keptChannelIds.has(edge.dst) || !partyKeys.has(key)) return false;
      connectedPartyKeys.add(key);
      return true;
    }
    if (edge.relation === "subscribes_event") {
      const key = partyKeyOf("consumer", edge.dst);
      if (!keptChannelIds.has(edge.src) || !partyKeys.has(key)) return false;
      connectedPartyKeys.add(key);
      return true;
    }
    return false;
  });

  const parties = view.parties.filter((party) =>
    connectedPartyKeys.has(partyKeyOf(party.side, party.id)));

  const projectContainers = (
    groups: readonly EventContainer[],
    side: EventPartyNode["side"],
  ): EventContainer[] => {
    const result: EventContainer[] = [];
    for (const group of groups) {
      const members = parties.filter(
        (party) => party.side === side && party.container_id === group.id,
      );
      if (members.length === 0) continue;
      const memberIds = new Set(members.map((member) => member.id));
      const linkedChannels = new Set<string>();
      for (const edge of edges) {
        if (side === "publisher" && edge.relation === "publishes_event" && memberIds.has(edge.src)) {
          linkedChannels.add(edge.dst);
        }
        if (side === "consumer" && edge.relation === "subscribes_event" && memberIds.has(edge.dst)) {
          linkedChannels.add(edge.src);
        }
      }
      result.push({
        ...group,
        party_count: members.length,
        channel_count: linkedChannels.size,
      });
    }
    return result;
  };

  const publisher_groups = projectContainers(view.publisher_groups, "publisher");
  const consumer_groups = projectContainers(view.consumer_groups, "consumer");

  let connected_count = 0;
  let unconsumed_count = 0;
  let orphan_consumer_count = 0;
  for (const channel of channels) {
    if (channel.health === "connected") connected_count += 1;
    else if (channel.health === "unconsumed") unconsumed_count += 1;
    else if (channel.health === "orphan_consumer") orphan_consumer_count += 1;
  }

  return {
    summary: {
      total_channels: channels.length,
      connected_count,
      unconsumed_count,
      orphan_consumer_count,
      publisher_count: new Set(parties.filter((p) => p.side === "publisher").map((p) => p.id)).size,
      consumer_count: new Set(parties.filter((p) => p.side === "consumer").map((p) => p.id)).size,
    },
    publisher_groups,
    consumer_groups,
    channels,
    parties,
    edges,
    truncated: view.truncated,
    total_count: channels.length,
    hints: [...view.hints],
  };
}

/**
 * 按 `eventsSearch` 切片：Topic / 通道名 / Broker，或真实相连发布方 / 消费方的
 * 名称、位置命中即保留该通道；保留通道后仍带出其全部真实相连参与方与边。
 * 空白分词多词 AND、大小写不敏感；空查询原样返回同一引用。
 */
export function sliceEventsBySearch(view: EventsView, search: string): EventsView {
  const terms = search.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return view;

  const publishersByChannel = new Map<string, EventPartyNode[]>();
  const consumersByChannel = new Map<string, EventPartyNode[]>();
  const partyByKey = new Map(
    view.parties.map((party) => [partyKeyOf(party.side, party.id), party] as const),
  );
  for (const edge of view.edges) {
    if (edge.relation === "publishes_event") {
      const party = partyByKey.get(partyKeyOf("publisher", edge.src));
      if (!party) continue;
      const list = publishersByChannel.get(edge.dst) ?? [];
      list.push(party);
      publishersByChannel.set(edge.dst, list);
    } else if (edge.relation === "subscribes_event") {
      const party = partyByKey.get(partyKeyOf("consumer", edge.dst));
      if (!party) continue;
      const list = consumersByChannel.get(edge.src) ?? [];
      list.push(party);
      consumersByChannel.set(edge.src, list);
    }
  }

  const keep = new Set<string>();
  for (const channel of view.channels) {
    const haystack = [
      channelSearchText(channel),
      ...(publishersByChannel.get(channel.id) ?? []).map(partySearchText),
      ...(consumersByChannel.get(channel.id) ?? []).map(partySearchText),
    ].join("\n").toLowerCase();
    if (terms.every((term) => haystack.includes(term))) keep.add(channel.id);
  }
  return sliceEventsToChannels(view, keep);
}

/** 解析通道标识：优先真实节点 ID，兼容跨视图跳转可能传入的精确 Topic。 */
export function findEventChannel(
  view: Pick<EventsView, "channels">,
  channelId: string | null | undefined,
): EventChannelCard | null {
  const token = channelId?.trim();
  if (!token) return null;
  return (
    view.channels.find((channel) => channel.id === token)
    ?? view.channels.find((channel) => channel.topic === token)
    ?? null
  );
}

/** 聚焦单通道及真实相连参与方 / 边 / 容器；找不到该通道时返回空切片，不猜事实。 */
export function sliceEventsByChannel(view: EventsView, channelId: string | null): EventsView {
  if (!channelId) return view;
  const channel = findEventChannel(view, channelId);
  return sliceEventsToChannels(view, new Set(channel ? [channel.id] : []));
}

/** 画布当前同代投影：`eventChannel` 非空时聚焦单通道，否则按 `eventsSearch` 投影。 */
export function projectEventsView(
  view: EventsView,
  recipe: { eventsSearch: string; eventChannel: string | null },
): EventsView {
  const focused = recipe.eventChannel?.trim();
  if (focused) return sliceEventsByChannel(view, focused);
  return sliceEventsBySearch(view, recipe.eventsSearch);
}

/** 取某通道真实相连的全部发布方与消费方（严格来自 edges ∩ parties，保持 core 顺序并去重）。 */
export function eventChannelParties(
  view: Pick<EventsView, "channels" | "parties" | "edges">,
  channelId: string | null | undefined,
): { publishers: EventPartyNode[]; consumers: EventPartyNode[] } {
  const channel = findEventChannel(view, channelId);
  if (!channel) return { publishers: [], consumers: [] };

  const publisherIds = new Set<string>();
  const consumerIds = new Set<string>();
  for (const edge of view.edges) {
    if (edge.relation === "publishes_event" && edge.dst === channel.id) {
      publisherIds.add(edge.src);
    } else if (edge.relation === "subscribes_event" && edge.src === channel.id) {
      consumerIds.add(edge.dst);
    }
  }

  const seenPub = new Set<string>();
  const seenCon = new Set<string>();
  const publishers: EventPartyNode[] = [];
  const consumers: EventPartyNode[] = [];
  for (const party of view.parties) {
    if (party.side === "publisher" && publisherIds.has(party.id) && !seenPub.has(party.id)) {
      seenPub.add(party.id);
      publishers.push(party);
    } else if (party.side === "consumer" && consumerIds.has(party.id) && !seenCon.has(party.id)) {
      seenCon.add(party.id);
      consumers.push(party);
    }
  }
  return { publishers, consumers };
}

/** 状态微标符号（与健康态真实字段一一对应）。 */
export function channelHealthMark(health: EventChannelCard["health"]): "✓" | "⚠" | "○" {
  return health === "connected" ? "✓" : health === "unconsumed" ? "⚠" : "○";
}
