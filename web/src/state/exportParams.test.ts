import { describe, expect, it } from "vitest";
import { defaultRecipe } from "./recipe";
import { parseRecipe } from "./recipeUrl";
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

  it("只带当前视图真正会用的参数，三个业务视图各自平级导出", () => {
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

    recipe.view = "contracts";
    recipe.contractProtocols = ["http"];
    recipe.contractSignal = "dangling";
    recipe.contractSearch = "orders";
    recipe.contractGroup = "contract-group:route:src/routes/orders.rs";
    recipe.contractEndpoint = "endpoint:http:GET:/api/orders";
    const contractExport = exportParams(recipe, "d2");
    expect(contractExport).toEqual({ view: "contracts", format: "d2" });
    for (const hidden of ["scope", "group", "health", "path_prefix"] as const) {
      expect(hidden in contractExport).toBe(false);
    }

    recipe.view = "events";
    recipe.eventsScope = "crates/orders";
    recipe.eventsTopicPrefix = "order.";
    recipe.eventChannel = "event:kafka:order.created";
    recipe.eventsSearch = "created";
    expect(exportParams(recipe, "mermaid")).toEqual({
      view: "events",
      format: "mermaid",
      scope: "crates/orders",
      topic_prefix: "order.",
    });

    recipe.view = "data_model";
    recipe.dataDisplay = "table";
    expect(exportParams(recipe, "d2")).toEqual({
      view: "data_model",
      format: "d2",
      scope: recipe.dataScope,
      mode: "erd",
    });

    recipe.view = "treemap";
    expect(exportParams(recipe, "mermaid")).toEqual({ view: "treemap", format: "mermaid" });
  });

  it("契约导出不把 L2 分组焦点或旧 URL 隐藏筛选复活为 scope/group", () => {
    const legacy = parseRecipe(
      "v=contracts&contract_display=group&contract_group=contract-group%3Ahttp%3Aapi&health=connected&scope=web&path_prefix=%2Fold",
    );
    expect(legacy.contractDisplay).toBe("group");
    expect(legacy.contractGroup).toBe("contract-group:http:api");
    expect(exportParams(legacy, "mermaid")).toEqual({ view: "contracts", format: "mermaid" });
    const fence = markdownFence(legacy, "mermaid", "graph LR\n  a --> b\n");
    expect(fence).toContain("view=contracts format=mermaid");
    expect(fence).not.toContain("scope=");
    expect(fence).not.toContain("group=");
    expect(fence).not.toContain("health=");
    expect(fence).not.toContain("path_prefix=");
  });

  it("围栏属性可被 karta export --sync 解析,且剥掉 // 头注释", () => {
    const recipe = defaultRecipe();
    recipe.view = "architecture";
    recipe.reduce = true;
    recipe.expanded = ["crates/core"];
    const fence = markdownFence(recipe, "mermaid", "// header\nflowchart TB\n  n0[\"src\"]\n");
    expect(fence).toContain("<!-- karta:start view=architecture format=mermaid reduce=1 expand=crates/core -->");
    expect(fence).toContain("```mermaid");
    expect(fence).toContain("flowchart TB");
    expect(fence).not.toContain("// header");
    expect(fence.trimEnd().endsWith("<!-- karta:end -->")).toBe(true);
  });

  it("数据模型导出兼容旧 mode：L1 全景为默认 ownership，L3 单表写 erd", () => {
    const recipe = defaultRecipe();
    recipe.view = "data_model";
    expect(markdownFence(recipe, "d2", "a -> b")).not.toContain("mode=");
    recipe.dataDisplay = "table";
    expect(markdownFence(recipe, "d2", "a -> b")).toContain("mode=erd");
  });
});

describe("导出映射", () => {
  it("域治理 → 模块反射、Alluvial → Treemap，其余形态同名透传", () => {
    expect(coreExportView("domain_governance")).toBe("reflexion");
    expect(coreExportView("alignment")).toBe("treemap");
    expect(coreExportView("architecture")).toBe("architecture");
    expect(coreExportView("contracts")).toBe("contracts");
    expect(coreExportView("data_model")).toBe("data_model");
    expect(coreExportView("events")).toBe("events");
    expect(coreExportView("treemap")).toBe("treemap");
  });

  it("域治理形态导出时把当前聚焦域作为规则作用域，不会把无关参数塞进请求", () => {
    const recipe = defaultRecipe();
    recipe.view = "domain_governance";
    recipe.focus = "order";
    recipe.contractGroup = "contract-group:domain:ignored";
    recipe.contractSearch = "ignored";
    expect(exportParams(recipe, "mermaid")).toEqual({
      view: "reflexion",
      format: "mermaid",
      scope: "order",
    });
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
