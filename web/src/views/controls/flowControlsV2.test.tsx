import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { EventsView } from "../../api/types";
import { contractsFixture } from "../../api/contractFixture";
import { sampleBusinessFlowView } from "../../api/flowFixture";
import { defaultRecipe } from "../../state/recipe";
import { FlowControls } from "./FlowControls";

const noop = () => undefined;

const emptyEvents: EventsView = {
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
  hints: [],
};

describe("统一 Flow v2 左栏与 L1 联动", () => {
  it("左栏顺序为搜索 → 解析选项 → 目录，搜索框只有自己的单 × 清除按钮", () => {
    const flow = sampleBusinessFlowView();
    const recipe = { ...defaultRecipe(), view: "flow" as const };
    const html = renderToStaticMarkup(
      <FlowControls recipe={recipe} onRecipe={noop} contracts={contractsFixture} events={emptyEvents} flow={flow} />,
    );
    const search = html.indexOf('aria-label="统一搜索"');
    const parse = html.indexOf('aria-label="解析选项"');
    const directory = html.indexOf('aria-label="入口目录"');
    expect(search).toBeGreaterThanOrEqual(0);
    expect(parse).toBeGreaterThan(search);
    expect(directory).toBeGreaterThan(parse);
    expect(html).toContain('type="text"');
    expect(html).not.toContain('type="search"');
    expect(html.split("flow-search-clear").length - 1).toBe(0);
    expect(html).not.toContain("flow-inline-toolbar");
  });
});
