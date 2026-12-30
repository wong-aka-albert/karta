import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { defaultRecipe } from "../../state/recipe";
import { FlowToPathAction } from "./viewActions";

const noop = () => {};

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
});
