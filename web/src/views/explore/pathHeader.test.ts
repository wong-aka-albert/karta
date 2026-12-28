import { describe, expect, it } from "vitest";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { pathHeaderContext } from "./PathQueryPane";

function pathRecipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return {
    ...defaultRecipe(),
    view: "butterfly",
    exploreMode: "path",
    ...overrides,
  };
}

describe("路径追踪画布头上下文", () => {
  it("未选齐端点时根项始终是路径追踪，不回退全局", () => {
    const root = pathHeaderContext(pathRecipe(), () => {});
    expect(root.map((item) => item.label)).toEqual(["路径追踪"]);
    expect(root[0]?.current).toBe(true);
    expect(root[0]?.onClick).toBeUndefined();

    const partial = pathHeaderContext(pathRecipe({ from: "src/a.rs::a", to: null }), () => {});
    expect(partial.map((item) => item.label)).toEqual(["路径追踪"]);
    expect(partial[0]?.current).toBe(true);
  });

  it("完整路径显示 路径追踪 / from → to，点根清空两端", () => {
    const calls: ViewRecipe[] = [];
    const recipe = pathRecipe({ from: "src/a.rs::a", to: "src/b.rs::b" });
    const items = pathHeaderContext(recipe, (next) => calls.push(next));
    expect(items.map((item) => item.label)).toEqual(["路径追踪", "src/a.rs::a → src/b.rs::b"]);
    expect(items[0]?.onClick).toBeTypeOf("function");
    expect(items[1]?.current).toBe(true);
    expect(items.some((item) => String(item.label).includes("←"))).toBe(false);

    items[0]?.onClick?.();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({ view: "butterfly", exploreMode: "path", from: null, to: null });
  });
});
