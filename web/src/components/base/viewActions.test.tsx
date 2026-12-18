import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContractPartyNode } from "../../api/types";
import { defaultRecipe } from "../../state/recipe";
import { ContractToFlowAction, FlowToPathAction } from "./viewActions";

const noop = () => {};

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

describe("视图工具栏内的跨视图上下文动作", () => {
  it("执行流已选入口时，在画布头主动作槽显示「查下游路径 →」并设置 from", () => {
    const recipe = { ...defaultRecipe(), view: "flow" as const, focus: "src/main.rs::run" };
    const html = renderToStaticMarkup(<FlowToPathAction recipe={recipe} onRecipe={noop} />);
    expect(html).toContain('class="view-action"');
    expect(html).toContain("查下游路径 →");
    expect(html).toContain("以 src/main.rs::run 为起点追踪下游");
  });

  it("执行流未选入口时不渲染任何动作（不新增空行占位）", () => {
    expect(renderToStaticMarkup(
      <FlowToPathAction recipe={{ ...defaultRecipe(), view: "flow", focus: null }} onRecipe={noop} />,
    )).toBe("");
  });

  it("契约选中服务端 Handler 时，在契约工具栏显示「展开执行流 →」", () => {
    const html = renderToStaticMarkup(
      <ContractToFlowAction
        recipe={{ ...defaultRecipe(), view: "contracts" }}
        handler={party()}
        onRecipe={noop}
      />,
    );
    expect(html).toContain('class="view-action"');
    expect(html).toContain("展开执行流 →");
    expect(html).toContain("以 Bridge::api 为入口展开执行流");
  });

  it("客户端参与方、文件级 Handler 与空选择都不渲染动作", () => {
    const recipe = { ...defaultRecipe(), view: "contracts" as const };
    for (const handler of [
      null,
      party({ side: "client" }),
      party({ kind: "file" }),
      party({ kind: "struct" }),
    ]) {
      expect(renderToStaticMarkup(
        <ContractToFlowAction recipe={recipe} handler={handler} onRecipe={noop} />,
      )).toBe("");
    }
  });
});