import { describe, expect, it } from "vitest";
import type { ContractPartyNode } from "../api/types";
import { defaultRecipe } from "../state/recipe";
import { flowFromHandler, isFlowEntryHandler, pathFromEntry } from "./viewShortcuts";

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

describe("Flow → Path 上下文快捷动作", () => {
  it("已选入口时进入路径追踪并携带 from=entry，保留用户已有终点", () => {
    const recipe = {
      ...defaultRecipe(),
      view: "path" as const,
      focus: "src/main.rs::run",
      from: "old",
      to: "target",
    };
    const next = pathFromEntry(recipe);
    expect(next).toEqual({
      ...recipe,
      view: "path",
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

describe("Contract Handler → Flow 上下文快捷动作", () => {
  it("真实服务端函数/方法 Handler 进入执行流并以 handler id 为焦点", () => {
    const handler = party();
    const next = flowFromHandler({ ...defaultRecipe(), view: "contracts" }, handler);
    expect(next).toEqual({
      ...defaultRecipe(),
      view: "flow",
      focus: handler.id,
    });
    expect(next?.from).toBeNull();
    expect(next?.to).toBeNull();

    const method = party({ kind: "method" });
    expect(flowFromHandler({ ...defaultRecipe(), view: "contracts" }, method)?.focus)
      .toBe(method.id);
    const fn = party({ kind: "function" });
    expect(flowFromHandler({ ...defaultRecipe(), view: "contracts" }, fn)?.focus).toBe(fn.id);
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