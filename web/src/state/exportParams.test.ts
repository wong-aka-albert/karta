import { describe, expect, it } from "vitest";
import { defaultRecipe } from "./recipe";
import { parseRecipe } from "./recipeUrl";
import {
  EXPORT_FORMATS,
  EXPORT_FORMAT_LABELS,
  coreExportView,
  exportDegradationNotice,
  exportParams,
  markdownFence,
  withExportNotice,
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

    const contractRecipe = {
      ...defaultRecipe(),
      view: "flow" as const,
      flowLevel: "group" as const,
      contractProtocols: ["http" as const],
      contractSignal: "dangling" as const,
      contractSearch: "orders",
      contractGroup: "contract-group:route:src/routes/orders.rs",
      contractEndpoint: "endpoint:http:GET:/api/orders",
    };
    const contractExport = exportParams(contractRecipe, "d2");
    expect(contractExport).toEqual({ view: "contracts", format: "d2" });
    for (const hidden of ["scope", "group", "health", "path_prefix"] as const) {
      expect(hidden in contractExport).toBe(false);
    }

    const eventsRecipe = {
      ...defaultRecipe(),
      view: "flow" as const,
      flowLevel: "events" as const,
      flowTopic: "event:kafka:order.created",
    };
    expect(exportParams(eventsRecipe, "mermaid")).toEqual({
      view: "events",
      format: "mermaid",
      topic_prefix: "order.created",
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

  it("旧契约碎链回落统一 Flow L1；L1 导出全量 contracts 且不把旧参数复活为 scope/group", () => {
    const legacy = parseRecipe(
      "v=contracts&contract_display=group&contract_group=contract-group%3Ahttp%3Aapi&health=connected&scope=web&path_prefix=%2Fold",
    );
    expect(legacy.view).toBe("flow");
    expect(legacy.flowLevel).toBe("overview");
    expect(legacy.contractDisplay).toBe("group");
    expect(legacy.contractGroup).toBeNull();
    expect(exportParams(legacy, "mermaid")).toEqual({ view: "contracts", format: "mermaid" });
    const fence = markdownFence(legacy, "mermaid", "graph LR\n  a --> b\n");
    expect(fence).toContain("view=contracts format=mermaid");
    expect(fence).toContain("导出说明");
    expect(fence).not.toContain("scope=");
    expect(fence).not.toContain("group=");
    expect(fence).not.toContain("health=");
    expect(fence).not.toContain("path_prefix=");
  });

  it("统一 Flow 四层导出是诚实降级投影：L1/L2A→contracts、L2B→events、L3→旧 flow 调用步骤，并标注说明", () => {
    const base = { ...defaultRecipe(), view: "flow" as const, flowDepth: 4, reduce: true };
    const l1 = { ...base, flowLevel: "overview" as const };
    const l2a = { ...base, flowLevel: "group" as const, flowGroup: "route:orders" };
    expect(exportParams(l1, "mermaid")).toEqual({ view: "contracts", format: "mermaid" });
    expect(exportParams(l2a, "d2")).toEqual({ view: "contracts", format: "d2" });

    const l2b = { ...base, flowLevel: "events" as const, flowTopic: "event:kafka:order.created" };
    expect(exportParams(l2b, "mermaid")).toEqual({
      view: "events",
      format: "mermaid",
      topic_prefix: "order.created",
    });
    const allEvents = { ...base, flowLevel: "events" as const, flowTopic: null };
    expect(exportParams(allEvents, "mermaid")).toEqual({ view: "events", format: "mermaid" });

    const l3 = { ...base, flowLevel: "entry" as const, focus: "handler:orders.create", flowGroup: "route:orders" };
    expect(exportParams(l3, "d2")).toEqual({
      view: "flow",
      format: "d2",
      focus: "handler:orders.create",
      depth: 4,
      reduce: true,
    });
    for (const recipe of [l1, l2a, l2b, l3]) {
      const notice = exportDegradationNotice(recipe);
      expect(notice).toBeTruthy();
      expect(withExportNotice("mermaid", "graph LR", notice)).toMatch(/^%% .+\ngraph LR$/);
      expect(markdownFence(recipe, "mermaid", "graph LR")).toContain("导出说明");
    }
    expect(exportDegradationNotice(defaultRecipe())).toBeNull();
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
    expect(coreExportView("data_model")).toBe("data_model");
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
