import { describe, expect, it } from "vitest";
import type { ContractPartyNode } from "../api/types";
import { defaultRecipe } from "../state/recipe";
import {
  dataModelFromTable,
  eventsFromChannel,
  flowFromHandler,
  isFlowEntryHandler,
  pathFromEntry,
  pathWithEndpoint,
  pathWithSwappedEndpoints,
} from "./viewShortcuts";

function party(overrides: Partial<ContractPartyNode> = {}): ContractPartyNode {
  return {
    side: "server",
    container_id: "container:crates/karta-viz-server",
    id: "crates/karta-viz-server/src/api.rs::Bridge::api",
    label: "Bridge::api",
    kind: "method",
    file: "crates/karta-viz-server/src/api.rs",
    line: 42,
    ...overrides,
  };
}

describe("Flow → 符号关系（路径模式）上下文快捷动作", () => {
  it("已选入口时进入符号关系路径模式并携带 from=entry，保留用户已有终点", () => {
    const recipe = {
      ...defaultRecipe(),
      view: "flow" as const,
      focus: "src/main.rs::run",
      from: "old",
      to: "target",
    };
    const next = pathFromEntry(recipe);
    expect(next).toEqual({
      ...recipe,
      view: "butterfly",
      exploreMode: "path",
      from: "src/main.rs::run",
    });
    expect(next?.to).toBe("target");
    expect(next?.focus).toBe("src/main.rs::run");
  });

  it("未选入口或入口为空白时没有快捷动作，旧 Flow 默认交互不变", () => {
    expect(pathFromEntry({ ...defaultRecipe(), view: "flow", focus: null })).toBeNull();
    expect(pathFromEntry({ ...defaultRecipe(), view: "flow", focus: "   " })).toBeNull();
    expect(pathFromEntry({ ...defaultRecipe(), view: "flow" })).toBeNull();
  });
});

describe("路径端点 GUI 选择器的配方变换", () => {
  it("点击搜索结果只写真实节点 ID，单端选择不依赖另一份本地草稿", () => {
    const initial = { ...defaultRecipe(), view: "architecture" as const };
    const withFrom = pathWithEndpoint(initial, "from", "  src/a.rs::alpha  ");
    expect(withFrom).toMatchObject({
      view: "butterfly",
      exploreMode: "path",
      from: "src/a.rs::alpha",
      to: null,
    });
    const withBoth = pathWithEndpoint(withFrom, "to", "src/b.rs::beta");
    expect(withBoth.from).toBe("src/a.rs::alpha");
    expect(withBoth.to).toBe("src/b.rs::beta");
  });

  it("清空立即同步配方；对调支持完整端点和仅一个端点", () => {
    const complete = {
      ...defaultRecipe(),
      exploreMode: "path" as const,
      from: "src/a.rs::alpha",
      to: "src/b.rs::beta",
    };
    expect(pathWithEndpoint(complete, "to", null)).toMatchObject({ from: "src/a.rs::alpha", to: null });
    expect(pathWithEndpoint(complete, "from", "   ")).toMatchObject({ from: null, to: "src/b.rs::beta" });
    expect(pathWithSwappedEndpoints(complete)).toMatchObject({
      from: "src/b.rs::beta",
      to: "src/a.rs::alpha",
    });
    expect(pathWithSwappedEndpoints({ ...complete, to: null })).toMatchObject({
      from: null,
      to: "src/a.rs::alpha",
    });
  });
});

describe("Contract Handler → Flow 上下文快捷动作", () => {
  it("真实服务端函数/方法 Handler 进入执行流并以 handler id 为焦点", () => {
    const handler = party();
    const next = flowFromHandler(defaultRecipe(), handler);
    expect(next).toEqual({
      ...defaultRecipe(),
      view: "flow",
      flowLevel: "entry",
      flowGroup: null,
      flowTopic: null,
      focus: handler.id,
    });
    expect(next?.from).toBeNull();
    expect(next?.to).toBeNull();

    const method = party({ kind: "method" });
    expect(flowFromHandler(defaultRecipe(), method)?.focus)
      .toBe(method.id);
    const fn = party({ kind: "function" });
    expect(flowFromHandler(defaultRecipe(), fn)?.focus).toBe(fn.id);
  });

  it("客户端参与方、文件级 Handler 与空选择都不提供执行流跳转", () => {
    expect(flowFromHandler(defaultRecipe(), null)).toBeNull();
    expect(flowFromHandler(defaultRecipe(), party({ side: "client" }))).toBeNull();
    expect(flowFromHandler(defaultRecipe(), party({ kind: "file" }))).toBeNull();
    expect(flowFromHandler(defaultRecipe(), party({ kind: "struct" }))).toBeNull();
    expect(flowFromHandler(defaultRecipe(), party({ kind: "unknown" }))).toBeNull();
  });

  it("isFlowEntryHandler 只认服务端函数/方法", () => {
    expect(isFlowEntryHandler(party({ kind: "function" }))).toBe(true);
    expect(isFlowEntryHandler(party({ kind: "method" }))).toBe(true);
    expect(isFlowEntryHandler(party({ kind: "file" }))).toBe(false);
    expect(isFlowEntryHandler(party({ side: "client", kind: "function" }))).toBe(false);
  });
});

describe("契约资源 → 数据模型 / 异步事件跨视图对象跳转", () => {
  it("点接口读写的表直接进入 data_model 的 L3 单表解剖图并聚焦 dataFocusTable", () => {
    const recipe = {
      ...defaultRecipe(),
      view: "flow" as const,
      contractEndpoint: "endpoint:http:GET:/api/orders",
      dataDisplay: "overview" as const,
      dataFocusTable: null,
    };
    const next = dataModelFromTable(recipe, "  table:orders  ");
    expect(next).toEqual({
      ...recipe,
      view: "data_model",
      dataDisplay: "table",
      dataFocusTable: "table:orders",
    });
    expect(next?.contractEndpoint).toBe(recipe.contractEndpoint);
    expect(dataModelFromTable(recipe, "orders")?.dataFocusTable).toBe("orders");
    expect(dataModelFromTable(recipe, "   ")).toBeNull();
    expect(dataModelFromTable(recipe, null)).toBeNull();
  });

  it("点接口发布的事件进入统一 Flow 的事件拓扑 + flowTopic，空通道不跳转", () => {
    const recipe = {
      ...defaultRecipe(),
      view: "flow" as const,
      contractEndpoint: "endpoint:http:POST:/api/orders",
      eventsTopicPrefix: "order.",
    };
    const next = eventsFromChannel(recipe, "  event:kafka:order.created  ");
    expect(next).toEqual({
      ...recipe,
      view: "flow",
      flowLevel: "events",
      flowGroup: null,
      flowTopic: "event:kafka:order.created",
      focus: null,
    });
    expect(eventsFromChannel(recipe, "order.created")?.flowTopic).toBe("order.created");
    expect(eventsFromChannel(recipe, "")).toBeNull();
    expect(eventsFromChannel(recipe, undefined)).toBeNull();
  });
});