import { describe, expect, it } from "vitest";
import type { EventsView } from "../../api/types";
import { richEventsFixture } from "./eventsFixture";
import {
  eventChannelParties,
  findEventChannel,
  projectEventsView,
  sliceEventsByChannel,
  sliceEventsBySearch,
} from "./eventsProjection";

const CREATED = "event:kafka:order.created";
const SHIPPED = "event:kafka:order.shipped";
const REFUNDED = "event:nats:payment.refunded";

describe("异步事件确定性投影切片", () => {
  it("按 Topic 搜索：目录/画布口径一致，只保留真实相连参与方、边与容器并重算计数", () => {
    const sliced = sliceEventsBySearch(richEventsFixture, "order.created");
    expect(sliced.channels.map((c) => c.id)).toEqual([CREATED]);
    expect(sliced.summary).toEqual({
      total_channels: 1,
      connected_count: 1,
      unconsumed_count: 0,
      orphan_consumer_count: 0,
      publisher_count: 2,
      consumer_count: 2,
    });
    expect(sliced.parties.map((p) => p.id).sort()).toEqual([
      "src/audit/listener.rs::audit_order",
      "src/orders/consume.rs::handle_order",
      "src/orders/publish.rs::emit_order",
      "src/orders/retry.rs::retry_emit",
    ]);
    expect(sliced.edges).toHaveLength(4);
    expect(sliced.publisher_groups.map((g) => [g.id, g.party_count, g.channel_count])).toEqual([
      ["group:orders", 2, 1],
    ]);
    expect(sliced.consumer_groups.map((g) => [g.id, g.party_count, g.channel_count])).toEqual([
      ["group:orders", 1, 1],
      ["group:audit", 1, 1],
    ]);
    expect(sliced.parties.some((p) => p.label === "ghost_publish")).toBe(false);
  });

  it("按发布方与消费方搜索：通道保留其全部真实参与方，不补孤立参与方或缺失端点的边", () => {
    const byPublisher = sliceEventsBySearch(richEventsFixture, "emit_shipment");
    expect(byPublisher.channels.map((c) => c.id)).toEqual([SHIPPED]);
    // order.shipped 的真实发布方还有 emit_order，完整保留
    expect(byPublisher.parties.filter((p) => p.side === "publisher").map((p) => p.label).sort())
      .toEqual(["emit_order", "emit_shipment"]);
    expect(byPublisher.summary.consumer_count).toBe(0);
    expect(byPublisher.consumer_groups).toEqual([]);
    expect(byPublisher.edges.every((e) => e.dst === SHIPPED)).toBe(true);

    const byConsumer = sliceEventsBySearch(richEventsFixture, "on_refund");
    expect(byConsumer.channels.map((c) => c.id)).toEqual([REFUNDED]);
    expect(byConsumer.parties.map((p) => p.label)).toEqual(["on_refund"]);
    expect(byConsumer.publisher_groups).toEqual([]);
    // 缺失发布方端点的脏边不进入投影
    expect(byConsumer.edges).toHaveLength(1);
    expect(byConsumer.edges[0]!.relation).toBe("subscribes_event");
  });

  it("无边孤立参与方不会被搜索猜成通道参与方", () => {
    const sliced = sliceEventsBySearch(richEventsFixture, "ghost_publish");
    expect(sliced.channels).toHaveLength(0);
    expect(sliced.parties).toHaveLength(0);
    expect(sliced.edges).toHaveLength(0);
  });

  it("支持大小写不敏感多词 AND 搜索；空查询原样返回引用且幂等", () => {
    expect(sliceEventsBySearch(richEventsFixture, "   ")).toBe(richEventsFixture);
    const multi = sliceEventsBySearch(richEventsFixture, "KAFKA  shipped");
    expect(multi.channels.map((c) => c.id)).toEqual([SHIPPED]);
    const once = sliceEventsBySearch(richEventsFixture, "kafka");
    const twice = sliceEventsBySearch(once, "kafka");
    expect(once.channels.map((c) => c.id)).toHaveLength(2);
    expect(twice.channels.map((c) => c.id)).toEqual(once.channels.map((c) => c.id));
    expect(twice.parties.map((p) => p.id)).toEqual(once.parties.map((p) => p.id));
    expect(twice.edges).toEqual(once.edges);
  });

  it("eventChannel 聚焦单通道：只含该通道、真实相连参与方/边/容器，容器计数据实重算", () => {
    const focused = sliceEventsByChannel(richEventsFixture, SHIPPED);
    expect(focused.channels.map((c) => c.id)).toEqual([SHIPPED]);
    expect(focused.summary).toEqual({
      total_channels: 1,
      connected_count: 0,
      unconsumed_count: 1,
      orphan_consumer_count: 0,
      publisher_count: 2,
      consumer_count: 0,
    });
    expect(focused.parties.map((p) => p.id).sort()).toEqual([
      "src/orders/publish.rs::emit_order",
      "src/shipping/emit.rs::emit_shipment",
    ]);
    expect(focused.edges).toHaveLength(2);
    // group:orders 原本连接 2 个通道 2 个发布方，聚焦后只剩 1 个发布方连到 1 个通道
    expect(focused.publisher_groups).toEqual([
      { id: "group:orders", label: "orders", path: "src/orders", party_count: 1, channel_count: 1 },
      { id: "group:shipping", label: "shipping", path: "src/shipping", party_count: 1, channel_count: 1 },
    ]);
    expect(focused.consumer_groups).toEqual([]);
  });

  it("聚焦标识支持真实 ID 与精确 Topic；未知 ID 返回空切片而不猜其他通道", () => {
    expect(findEventChannel(richEventsFixture, ` ${CREATED} `)?.topic).toBe("order.created");
    expect(findEventChannel(richEventsFixture, "payment.refunded")?.id).toBe(REFUNDED);
    expect(findEventChannel(richEventsFixture, null)).toBeNull();

    const byTopic = sliceEventsByChannel(richEventsFixture, "order.created");
    expect(byTopic.channels.map((c) => c.id)).toEqual([CREATED]);
    expect(sliceEventsByChannel(richEventsFixture, null)).toBe(richEventsFixture);

    const unknown = sliceEventsByChannel(richEventsFixture, "event:kafka:not-real");
    expect(unknown.channels).toHaveLength(0);
    expect(unknown.parties).toHaveLength(0);
    expect(unknown.edges).toHaveLength(0);
  });

  it("projectEventsView：eventChannel 非空优先聚焦单通道，否则走 eventsSearch 切片", () => {
    const focused = projectEventsView(richEventsFixture, {
      eventsSearch: "payment",
      eventChannel: CREATED,
    });
    expect(focused.channels.map((c) => c.id)).toEqual([CREATED]);
    expect(focused.parties).toHaveLength(4);

    const searched = projectEventsView(richEventsFixture, {
      eventsSearch: "payment",
      eventChannel: null,
    });
    expect(searched.channels.map((c) => c.id)).toEqual([REFUNDED]);
  });

  it("eventChannelParties 严格从真实边与参与方取全集并去重", () => {
    const createdParties = eventChannelParties(richEventsFixture, CREATED);
    expect(createdParties.publishers.map((p) => p.label)).toEqual(["emit_order", "retry_emit"]);
    expect(createdParties.consumers.map((p) => p.label)).toEqual(["handle_order", "audit_order"]);

    const refundParties = eventChannelParties(richEventsFixture, REFUNDED);
    expect(refundParties.publishers).toEqual([]);
    expect(refundParties.consumers.map((p) => p.id)).toEqual(["src/payments/refund.rs::on_refund"]);

    const empty: EventsView = { ...richEventsFixture, channels: [] };
    expect(eventChannelParties(empty, CREATED)).toEqual({ publishers: [], consumers: [] });
  });
});
