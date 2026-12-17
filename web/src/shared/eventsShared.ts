/**
 * 视图 11 的共享展示口径:键、徽章、标题、检视器映射与预算。
 *
 * 本文件包含:
 * - 节点键:参与方按 `pub:`/`sub:` 命名空间隔离,容器键带侧别;
 * - 文案:协议家族、三态健康、汇总行与边标题;
 * - 预算:[`EVENT_NODE_BUDGET`] 与 [`eventsBudgetError`]（布局前拦截,不给浏览器留空画布）;
 * - `hasEventFilters` —左栏「重置筛选」的可用性;
 * - `inspectorFromChannel`/`inspectorFromParty` —点节点走右侧检视器。
 *
 * 纪律:这里只做映射,不补边、不改健康态、不猜 topic;事实全部来自 core `EventsView`。
 */

import type {
  EventBroker,
  EventChannelCard,
  EventChannelHealth,
  EventContainer,
  EventEdge,
  EventPartyNode,
  EventSide,
  EventSummary,
  EventsView,
  PathEdge,
} from "../api/types";
import type { InspectorNode } from "./ui";
import { shortPath } from "./ui";
import type { ViewRecipe } from "../state/recipe";

/** 参与方节点 ID 命名空间前缀。 */
export const PARTY_PREFIX: Record<EventSide, string> = { publisher: "pub:", consumer: "sub:" };

/** 容器节点 ID 前缀。 */
export const CONTAINER_PREFIX: Record<EventSide, string> = {
  publisher: "pub-container:",
  consumer: "sub-container:",
};

/** 布局预算:三层卡片合计超过这个数就请用户先收窄过滤。 */
export const EVENT_NODE_BUDGET = 200;

export const BROKER_LABELS: Record<EventBroker, string> = {
  kafka: "Kafka",
  amqp: "RabbitMQ",
  nats: "NATS",
  redis: "Redis",
  bus: "进程内总线",
};

/** 左栏协议家族的固定顺序(与 core `EventBroker` 枚举顺序一致)。 */
export const EVENT_BROKER_PILLS: readonly EventBroker[] = ["kafka", "amqp", "nats", "redis", "bus"];

/** 左栏健康态的固定顺序(与 core `EventChannelHealth` 枚举顺序一致)。 */
export const EVENT_HEALTH_PILLS: readonly EventChannelHealth[] = [
  "connected",
  "unconsumed",
  "orphan_consumer",
];

/** 筛选按钮的纯 toggle:保持输入顺序 + 去重,便于 URL 序列化稳定。 */
export function toggleEventValue<T extends string>(values: T[], value: T): T[] {
  return values.includes(value)
    ? values.filter((item) => item !== value)
    : [...values, value];
}

export const HEALTH_LABELS: Record<EventChannelHealth, string> = {
  connected: "已联通",
  unconsumed: "无消费方",
  orphan_consumer: "无发布方",
};

export function eventPartyKey(party: Pick<EventPartyNode, "side" | "id">): string {
  return `${PARTY_PREFIX[party.side]}${party.id}`;
}

export function eventContainerKey(side: EventSide, containerId: string): string {
  return `${CONTAINER_PREFIX[side]}${containerId}`;
}

/** 通道标题:`Kafka · order.created · 1 发布 / 2 消费`。 */
export function channelTitle(channel: EventChannelCard): string {
  return `${BROKER_LABELS[channel.broker]} · ${channel.topic} · ${channel.publisher_count} 发布 / ${channel.consumer_count} 消费`;
}

/** 工具栏汇总:`12 通道 · 已联通 8 · 无消费方 3 · 无发布方 1`。 */
export function eventsSummaryLine(summary: EventSummary): string {
  return `${summary.total_channels} 通道 · 已联通 ${summary.connected_count} · 无消费方 ${summary.unconsumed_count} · 无发布方 ${summary.orphan_consumer_count}`;
}

/** 参与方标题:`place_order · src/orders.rs:12`。 */
export function partyTitle(party: EventPartyNode): string {
  return `${party.label} · ${shortPath(party.file, 40)}:${party.line}`;
}

/** 一条事件边的标题:发布处写发布方,订阅处写消费方。 */
export function eventEdgeTitle(edge: EventEdge, fill: (id: string) => string): string {
  const direction = edge.relation === "publishes_event" ? "发布" : "订阅";
  const src = fill(edge.src);
  const dst = fill(edge.dst);
  return `${src} → ${dst} · ${direction}`;
}

/** 边证据 → 现有 Inspector 的 `PathEdge` 形状。 */
export function pathEdgeFromEventEdge(edge: EventEdge): PathEdge {
  return {
    src: edge.src,
    dst: edge.dst,
    relation: edge.relation,
    confidence: edge.confidence,
    ...(edge.file ? { file: edge.file } : {}),
    line: edge.line,
  };
}

/** 左栏「重置筛选」是否可用。 */
export function hasEventFilters(recipe: ViewRecipe): boolean {
  return recipe.eventsBrokers.length > 0
    || recipe.eventsHealth.length > 0
    || recipe.eventsScope !== null
    || recipe.eventsTopicPrefix !== null
    || recipe.eventsLimit !== 100
    || !recipe.eventsHideTests;
}

/** 卡片预算:通道 + 两侧参与方 + 容器。 */
export function eventNodeCount(view: Pick<EventsView, "channels" | "parties">): number {
  return view.channels.length + view.parties.length;
}

export function eventsBudgetError(view: Pick<EventsView, "channels" | "parties">): string | null {
  const count = eventNodeCount(view);
  if (count <= EVENT_NODE_BUDGET) return null;
  return `当前结果有 ${count} 个事件卡片,超过 ${EVENT_NODE_BUDGET} 的布局预算:请用协议/健康态/topic 前缀或作用域收窄后再看。`;
}

export function inspectorFromChannel(channel: EventChannelCard): InspectorNode {
  return {
    id: channel.id,
    label: channel.label,
    kind: "event_channel",
    file: channel.file,
    line: channel.line,
    end_line: channel.line,
    ...(channel.signature ? { signature: channel.signature } : {}),
  };
}

export function inspectorFromParty(party: EventPartyNode): InspectorNode {
  return {
    id: party.id,
    label: party.label,
    kind: party.kind,
    file: party.file,
    line: party.line,
    end_line: party.line,
  };
}

export function inspectorFromContainer(container: EventContainer, side: EventSide): InspectorNode {
  return {
    id: container.id,
    label: `${side === "publisher" ? "发布方" : "消费方"} · ${container.label}`,
    kind: "group",
    file: null,
    line: 0,
    end_line: 0,
  };
}