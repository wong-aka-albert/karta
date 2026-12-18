import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient, EventsView } from "../../api/types";
import { defaultRecipe } from "../../state/recipe";
import { EventsView as EventsProjectionView } from "./EventsView";

const noop = () => {};

const emptyView: EventsView = {
  summary: {
    total_channels: 0,
    connected_count: 0,
    unconsumed_count: 0,
    orphan_consumer_count: 0,
    publisher_count: 0,
    consumer_count: 0,
  },
  publisher_groups: [],
  consumer_groups: [],
  channels: [],
  parties: [],
  edges: [],
  truncated: false,
  total_count: 0,
  hints: ["当前图里没有任何事件通道:支持 AsyncAPI JSON、Kafka、RabbitMQ、NATS、Redis Pub/Sub 与显式事件总线。"],
};

describe("视图 11 渲染", () => {
  it("加载中只渲染进度提示,不渲染空的 ReactFlow 假装成功", () => {
    const client = {
      events: async () => emptyView,
    } as unknown as DataClient;
    const html = renderToStaticMarkup(
      <EventsProjectionView
        client={client}
        recipe={{ ...defaultRecipe(), view: "events" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
        onImpact={noop}
        onBusinessEmpty={noop}
      />,
    );
    expect(html).toContain("events-view");
    expect(html).toContain("异步事件流");
    expect(html).toContain("正在投影异步事件流");
    expect(html).not.toContain("react-flow");
  });
});