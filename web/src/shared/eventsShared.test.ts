import { describe, expect, it } from "vitest";
import type { EventChannelCard, EventPartyNode, EventsView } from "../api/types";
import { defaultRecipe } from "../state/recipe";
import {
  BROKER_LABELS,
  EVENT_NODE_BUDGET,
  HEALTH_LABELS,
  channelTitle,
  eventContainerKey,
  eventEdgeTitle,
  eventNodeCount,
  eventPartyKey,
  eventsBudgetError,
  eventsSummaryLine,
  hasEventFilters,
  inspectorFromChannel,
  inspectorFromContainer,
  inspectorFromParty,
  partyTitle,
  pathEdgeFromEventEdge,
  toggleEventValue,
} from "./eventsShared";

const channel: EventChannelCard = {
  id: "event:kafka:order.created",
  broker: "kafka",
  topic: "order.created",
  label: "kafka:order.created",
  health: "connected",
  file: "docs/asyncapi.json",
  line: 4,
  signature: "publish,subscribe",
  publisher_count: 1,
  consumer_count: 2,
};

const consumer: EventPartyNode = {
  side: "consumer",
  container_id: "consumer:crates/b",
  id: "crates/b/src/consume.rs::handle",
  label: "handle",
  kind: "function",
  file: "crates/b/src/consume.rs",
  line: 22,
};

const view: EventsView = {
  summary: {
    total_channels: 3,
    connected_count: 1,
    unconsumed_count: 1,
    orphan_consumer_count: 1,
    publisher_count: 2,
    consumer_count: 2,
  },
  publisher_groups: [],
  consumer_groups: [],
  channels: [channel],
  parties: [consumer],
  edges: [
    {
      src: "crates/a/src/publish.rs::send",
      dst: "event:kafka:order.created",
      relation: "publishes_event",
      confidence: "EXTRACTED",
      file: "crates/a/src/publish.rs",
      line: 12,
    },
  ],
  truncated: false,
  total_count: 1,
  hints: [],
};

describe("事件流的展示口径", () => {
  it("通道标题与汇总行都来自 core 计数", () => {
    expect(channelTitle(channel)).toBe("Kafka · order.created · 1 发布 / 2 消费");
    expect(eventsSummaryLine(view.summary)).toContain("3 通道");
    expect(eventsSummaryLine(view.summary)).toContain("无发布方 1");
    expect(BROKER_LABELS.amqp).toBe("RabbitMQ");
    expect(HEALTH_LABELS.orphan_consumer).toBe("无发布方");
  });

  it("参与方/容器键按侧别命名空间隔离", () => {
    expect(eventPartyKey(consumer)).toBe("sub:crates/b/src/consume.rs::handle");
    expect(eventPartyKey({ side: "publisher", id: "a::b" })).toBe("pub:a::b");
    expect(eventContainerKey("consumer", "consumer:crates/b")).toBe("sub-container:consumer:crates/b");
    expect(eventContainerKey("publisher", "publisher:crates/a")).toBe("pub-container:publisher:crates/a");
  });

  it("边标题按方向写发布/订阅,不把通道当函数", () => {
    const fill = (id: string) => (id === channel.id ? channel.topic : "send");
    expect(eventEdgeTitle(view.edges[0]!, fill)).toBe("send → order.created · 发布");
    expect(partyTitle(consumer)).toContain("handle");
    expect(partyTitle(consumer)).toContain(":22");
  });

  it("边证据映射成 PathEdge 形状,缺文件时省略而不是写 null", () => {
    expect(pathEdgeFromEventEdge(view.edges[0]!)).toMatchObject({
      src: "crates/a/src/publish.rs::send",
      relation: "publishes_event",
      confidence: "EXTRACTED",
      file: "crates/a/src/publish.rs",
      line: 12,
    });
    const { file: _file, ...withoutFile } = view.edges[0]!;
    const anonymous = pathEdgeFromEventEdge(withoutFile);
    expect("file" in anonymous).toBe(false);
  });

  it("筛选可用性与 toggle 保持稳定顺序", () => {
    const base = { ...defaultRecipe(), view: "events" as const };
    expect(hasEventFilters(base)).toBe(false);
    expect(hasEventFilters({ ...base, eventsBrokers: ["kafka"] })).toBe(true);
    expect(hasEventFilters({ ...base, eventsTopicPrefix: "order." })).toBe(true);
    expect(hasEventFilters({ ...base, eventsLimit: 10 })).toBe(true);
    expect(hasEventFilters({ ...base, eventsHideTests: false })).toBe(true);
    expect(toggleEventValue(["kafka"], "bus")).toEqual(["kafka", "bus"]);
    expect(toggleEventValue(["kafka", "bus"], "kafka")).toEqual(["bus"]);
  });

  it("布局预算在超限时给出可操作错误", () => {
    expect(eventsBudgetError({ channels: [channel], parties: [consumer] })).toBeNull();
    expect(eventNodeCount({ channels: [channel], parties: [consumer] })).toBe(2);
    const many = Array.from({ length: EVENT_NODE_BUDGET }, (_, index) => ({
      ...channel,
      id: `event:kafka:t${index}`,
    }));
    expect(eventsBudgetError({ channels: many, parties: [consumer] })).toContain("布局预算");
  });

  it("检视器映射保留 file:line 与通道签名", () => {
    expect(inspectorFromChannel(channel)).toMatchObject({
      id: channel.id,
      kind: "event_channel",
      file: "docs/asyncapi.json",
      line: 4,
      signature: "publish,subscribe",
    });
    expect(inspectorFromParty(consumer)).toMatchObject({
      id: consumer.id,
      kind: "function",
      file: "crates/b/src/consume.rs",
      line: 22,
    });
    expect(inspectorFromContainer(
      { id: "consumer:crates/b", label: "crates/b", path: "crates/b", channel_count: 1, party_count: 1 },
      "consumer",
    )).toMatchObject({ kind: "group", label: "消费方 · crates/b" });
  });
});