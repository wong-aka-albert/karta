import ELK from "elkjs/lib/elk.bundled.js";
import { describe, expect, it } from "vitest";
import type { EventsView } from "../api/types";
import {
  EVENT_BUS_ID,
  EVENT_CHANNEL_SIZE,
  EVENT_PARTY_SIZE,
  EVENTS_LAYOUT_OPTIONS,
  eventsEdgeLinks,
  eventsLayoutGraph,
  eventsLayoutOptions,
} from "./eventsLayout";
import { extractElkLayout } from "./routes";
import { eventContainerKey, eventPartyKey } from "../shared/eventsShared";
import type { LayoutPoint, LayoutPosition } from "./types";

const view: EventsView = {
  summary: {
    total_channels: 2,
    connected_count: 1,
    unconsumed_count: 0,
    orphan_consumer_count: 1,
    publisher_count: 1,
    consumer_count: 2,
  },
  publisher_groups: [
    { id: "publisher:crates/a", label: "crates/a", path: "crates/a", channel_count: 1, party_count: 1 },
  ],
  consumer_groups: [
    { id: "consumer:crates/b", label: "crates/b", path: "crates/b", channel_count: 1, party_count: 1 },
    { id: "consumer:crates/c", label: "crates/c", path: "crates/c", channel_count: 1, party_count: 1 },
  ],
  channels: [
    {
      id: "event:kafka:order.created",
      broker: "kafka",
      topic: "order.created",
      label: "kafka:order.created",
      health: "connected",
      file: "docs/asyncapi.json",
      line: 4,
      signature: "publish",
      publisher_count: 1,
      consumer_count: 1,
    },
    {
      id: "event:bus:audit",
      broker: "bus",
      topic: "audit",
      label: "bus:audit",
      health: "unconsumed",
      file: "src/audit.rs",
      line: 8,
      publisher_count: 0,
      consumer_count: 0,
    },
  ],
  parties: [
    {
      side: "publisher",
      container_id: "publisher:crates/a",
      id: "crates/a/src/publish.rs::send",
      label: "send",
      kind: "function",
      file: "crates/a/src/publish.rs",
      line: 12,
    },
    {
      side: "consumer",
      container_id: "consumer:crates/b",
      id: "crates/b/src/consume.rs::handle",
      label: "handle",
      kind: "function",
      file: "crates/b/src/consume.rs",
      line: 22,
    },
    {
      side: "consumer",
      container_id: "consumer:crates/c",
      id: "crates/c/src/legacy.rs::on_old",
      label: "on_old",
      kind: "function",
      file: "crates/c/src/legacy.rs",
      line: 30,
    },
  ],
  edges: [
    {
      src: "crates/a/src/publish.rs::send",
      dst: "event:kafka:order.created",
      relation: "publishes_event",
      confidence: "EXTRACTED",
      file: "crates/a/src/publish.rs",
      line: 12,
    },
    {
      src: "event:kafka:order.created",
      dst: "crates/b/src/consume.rs::handle",
      relation: "subscribes_event",
      confidence: "EXTRACTED",
      file: "crates/b/src/consume.rs",
      line: 22,
    },
    // 两端缺一:通道不存在 → 丢。
    {
      src: "event:kafka:ghost",
      dst: "crates/b/src/consume.rs::handle",
      relation: "subscribes_event",
      confidence: "EXTRACTED",
      file: "crates/b/src/consume.rs",
      line: 23,
    },
    // 参与方不在 parties 里 → 丢。
    {
      src: "event:bus:audit",
      dst: "crates/c/src/legacy.rs::ghost",
      relation: "subscribes_event",
      confidence: "EXTRACTED",
      file: "crates/c/src/legacy.rs",
      line: 31,
    },
  ],
  truncated: false,
  total_count: 2,
  hints: [],
};

describe("视图 11 布局输入", () => {
  it("只保留两端都存在的事件边,命名空间按侧别隔离", () => {
    const links = eventsEdgeLinks(view);
    expect(links).toHaveLength(2);
    expect(links[0]).toMatchObject({
      source: "pub:crates/a/src/publish.rs::send",
      target: "event:kafka:order.created",
    });
    expect(links[1]).toMatchObject({
      source: "event:kafka:order.created",
      target: "sub:crates/b/src/consume.rs::handle",
    });
  });

  it("根图是三列:发布方容器 + 通道总线 + 消费方容器", () => {
    const graph = eventsLayoutGraph(view);
    const ids = graph.children?.map((child) => child.id) ?? [];
    expect(ids).toEqual([
      "pub-container:publisher:crates/a",
      EVENT_BUS_ID,
      "sub-container:consumer:crates/b",
      "sub-container:consumer:crates/c",
    ]);
    const bus = graph.children?.find((child) => child.id === EVENT_BUS_ID);
    expect(bus?.children).toHaveLength(2);
    expect(bus?.children?.[0]).toMatchObject({
      id: "event:kafka:order.created",
      width: EVENT_CHANNEL_SIZE.width,
      height: EVENT_CHANNEL_SIZE.height,
    });
    const publisher = graph.children?.[0];
    expect(publisher?.children?.[0]).toMatchObject({
      id: "pub:crates/a/src/publish.rs::send",
      width: EVENT_PARTY_SIZE.width,
    });
  });

  it("根图边与链接一一对应", () => {
    const graph = eventsLayoutGraph(view);
    expect(graph.edges).toHaveLength(2);
    expect(graph.edges?.[0]).toMatchObject({
      id: "e0",
      sources: ["pub:crates/a/src/publish.rs::send"],
      targets: ["event:kafka:order.created"],
    });
  });
});

interface EventRect { x: number; y: number; width: number; height: number }

function absoluteRect(positions: Record<string, LayoutPosition>, id: string): EventRect {
  const position = positions[id];
  if (!position) throw new Error(`缺少事件布局节点 ${id}`);
  let x = position.x;
  let y = position.y;
  let parent = position.parent;
  while (parent) {
    const owner = positions[parent];
    if (!owner) throw new Error(`缺少事件父容器 ${parent}`);
    x += owner.x;
    y += owner.y;
    parent = owner.parent;
  }
  return { x, y, width: position.width, height: position.height };
}

function distanceToRect(point: LayoutPoint, rect: EventRect): number {
  const dx = Math.max(rect.x - point.x, 0, point.x - (rect.x + rect.width));
  const dy = Math.max(rect.y - point.y, 0, point.y - (rect.y + rect.height));
  return Math.hypot(dx, dy);
}

function expectNoOverlaps(rects: EventRect[]): void {
  for (let i = 0; i < rects.length; i += 1) {
    for (let j = i + 1; j < rects.length; j += 1) {
      const a = rects[i]!;
      const b = rects[j]!;
      const overlapX = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
      const overlapY = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
      expect(overlapX > 0.5 && overlapY > 0.5, `事件卡重叠: ${JSON.stringify([a, b])}`).toBe(false);
    }
  }
}

describe("事件三段方向布局（真实 ELK）", () => {
  it("eventsLayoutOptions 返回新对象且默认常量保持 RIGHT", () => {
    const before = { ...EVENTS_LAYOUT_OPTIONS };
    const options = eventsLayoutOptions("DOWN");
    expect(options["elk.direction"]).toBe("DOWN");
    expect(eventsLayoutOptions("RIGHT")["elk.direction"]).toBe("RIGHT");
    options["elk.spacing.nodeNode"] = "1";
    expect(EVENTS_LAYOUT_OPTIONS).toEqual(before);
  });

  for (const direction of ["RIGHT", "DOWN"] as const) {
    it(`${direction}：发布→总线→消费三段严格按主轴排列，孤立消费组也不串段，真实边端点对齐 Handle`, async () => {
      const graph = eventsLayoutGraph(view);
      expect(graph.edges).toHaveLength(2);
      expect(graph.edges?.every((edge) => edge.sources && edge.targets)).toBe(true);
      const laidOut = await new ELK().layout(graph, { layoutOptions: eventsLayoutOptions(direction) });
      const { positions, edges } = extractElkLayout(laidOut);

      const bus = absoluteRect(positions, EVENT_BUS_ID);
      const pubContainers = view.publisher_groups.map((group) => absoluteRect(positions, eventContainerKey("publisher", group.id)));
      const conContainers = view.consumer_groups.map((group) => absoluteRect(positions, eventContainerKey("consumer", group.id)));
      for (const container of pubContainers) {
        if (direction === "RIGHT") expect(container.x + container.width).toBeLessThanOrEqual(bus.x + 0.5);
        else expect(container.y + container.height).toBeLessThanOrEqual(bus.y + 0.5);
      }
      for (const container of conContainers) {
        // 包含无边孤立消费组 consumer:crates/c：必须留在第三段，不能被打包到左上。
        if (direction === "RIGHT") expect(container.x).toBeGreaterThanOrEqual(bus.x + bus.width - 0.5);
        else expect(container.y).toBeGreaterThanOrEqual(bus.y + bus.height - 0.5);
      }

      const leafIds = [
        ...view.parties.map((party) => eventPartyKey(party)),
        ...view.channels.map((channel) => channel.id),
      ];
      expectNoOverlaps(leafIds.map((id) => absoluteRect(positions, id)));
      expectNoOverlaps([...pubContainers, bus, ...conContainers]);
      for (const party of view.parties) {
        const child = absoluteRect(positions, eventPartyKey(party));
        const parent = absoluteRect(positions, eventContainerKey(party.side, party.container_id));
        expect(child.x).toBeGreaterThanOrEqual(parent.x - 0.5);
        expect(child.y).toBeGreaterThanOrEqual(parent.y - 0.5);
        expect(child.x + child.width).toBeLessThanOrEqual(parent.x + parent.width + 0.5);
        expect(child.y + child.height).toBeLessThanOrEqual(parent.y + parent.height + 0.5);
      }

      const links = eventsEdgeLinks(view);
      expect(Object.keys(edges).sort()).toEqual(links.map((link) => link.id).sort());
      for (const link of links) {
        const route = edges[link.id]!;
        const start = route.points[0]!;
        const end = route.points.at(-1)!;
        const source = absoluteRect(positions, link.source);
        const target = absoluteRect(positions, link.target);
        expect(route.points.length).toBeGreaterThanOrEqual(2);
        expect(distanceToRect(start, source)).toBeLessThan(1);
        expect(distanceToRect(end, target)).toBeLessThan(1);
        if (direction === "RIGHT") {
          expect(start.x).toBeCloseTo(source.x + source.width, 0);
          expect(end.x).toBeCloseTo(target.x, 0);
        } else {
          expect(start.y).toBeCloseTo(source.y + source.height, 0);
          expect(end.y).toBeCloseTo(target.y, 0);
        }
      }
    });
  }
});