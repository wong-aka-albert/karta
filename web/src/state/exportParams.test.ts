import { describe, expect, it } from "vitest";
import { defaultRecipe } from "./recipe";
import {
  EXPORT_FORMATS,
  EXPORT_FORMAT_LABELS,
  coreExportView,
  exportParams,
  markdownFence,
} from "./exportParams";

describe("导出参数与 Markdown 围栏", () => {
  it("菜单顺序与文案固定", () => {
    expect(EXPORT_FORMATS).toEqual(["mermaid", "d2", "likec4"]);
    expect(EXPORT_FORMAT_LABELS.likec4).toBe("LikeC4");
  });

  it("只带当前视图真正会用的参数", () => {
    const recipe = defaultRecipe();
    recipe.view = "butterfly";
    recipe.exploreMode = "path";
    recipe.from = "src/a.rs::run";
    recipe.to = "src/b.rs::step";
    recipe.pathDepth = 3;
    expect(exportParams(recipe, "d2")).toEqual({
      view: "path",
      format: "d2",
      focus: "src/a.rs::run",
      to: "src/b.rs::step",
      depth: 3,
    });
    recipe.pathDepth = 0;
    expect(exportParams(recipe, "d2").depth).toBe(0);

    recipe.view = "events";
    recipe.eventsScope = "crates/orders";
    recipe.eventsTopicPrefix = "order.";
    expect(exportParams(recipe, "mermaid")).toMatchObject({
      view: "events",
      scope: "crates/orders",
      topic_prefix: "order.",
    });

    recipe.view = "treemap";
    expect(exportParams(recipe, "mermaid")).toEqual({ view: "treemap", format: "mermaid" });
  });

  it("围栏属性可被 karta export --sync 解析,且剥掉 // 头注释", () => {
    const recipe = defaultRecipe();
    recipe.view = "architecture";
    recipe.reduce = true;
    recipe.expanded = ["crates/core"];
    const fence = markdownFence(recipe, "mermaid", "// header\nflowchart TB\n  n0[\"src\"]\n");
    expect(fence).toContain("<!-- karta:start view=architecture format=mermaid reduce=1 expand=crates/core -->");
    expect(fence).toContain("```mermaid");
    expect(fence).toContain('flowchart TB');
    expect(fence).not.toContain("// header");
    expect(fence.trimEnd().endsWith("<!-- karta:end -->")).toBe(true);
  });

  it("数据模型只在非默认模式时写 mode", () => {
    const recipe = defaultRecipe();
    recipe.view = "data_model";
    expect(markdownFence(recipe, "d2", "a -> b")).not.toContain("mode=");
    recipe.dataMode = "erd";
    expect(markdownFence(recipe, "d2", "a -> b")).toContain("mode=erd");
  });
});

describe("Phase 2 新增形态的导出映射", () => {
  it("域治理 → 模块反射、Alluvial → Treemap，其余形态同名透传", () => {
    expect(coreExportView("domain_governance")).toBe("reflexion");
    expect(coreExportView("alignment")).toBe("treemap");
    expect(coreExportView("architecture")).toBe("architecture");
    expect(coreExportView("treemap")).toBe("treemap");
  });

  it("域治理形态导出时把当前聚焦域作为规则作用域，不会把无关参数塞进请求", () => {
    const recipe = defaultRecipe();
    recipe.view = "domain_governance";
    recipe.focus = "order";
    recipe.contractScope = "ignored";
    expect(exportParams(recipe, "mermaid")).toEqual({
      view: "reflexion",
      format: "mermaid",
      scope: "order",
    });
    // 没有聚焦域时作用域为 null（不读取任何已删除的旧字段）。
    recipe.focus = null;
    expect(exportParams(recipe, "mermaid")).toEqual({
      view: "reflexion",
      format: "mermaid",
      scope: null,
    });
    recipe.view = "alignment";
    expect(exportParams(recipe, "d2")).toEqual({ view: "treemap", format: "d2" });
  });
});
