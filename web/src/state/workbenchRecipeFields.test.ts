import { describe, expect, it } from "vitest";
import { defaultRecipe, normalizeRecipe, type ViewRecipe } from "./recipe";
import { parseRecipe, serializeRecipe } from "./recipeUrl";

describe("工作台布局新增的 recipe 投影字段", () => {
  it("默认值完整：领域开关/对齐权重/Treemap 口径/路径关系范围", () => {
    const recipe = defaultRecipe();
    expect(recipe.domainShowRules).toBe(true);
    expect(recipe.domainShowDock).toBe(true);
    expect(recipe.alignmentWeight).toBe("file_count");
    expect(recipe.alignmentOnlyMisplaced).toBe(false);
    expect(recipe.alignmentSelected).toBeNull();
    expect(recipe.treemapArea).toBe("loc");
    expect(recipe.treemapTint).toBe("auto");
    expect(recipe.treemapColorMetric).toBe("cross_coupling");
    expect(recipe.pathCallsOnly).toBe(true);
  });

  it("URL 序列化往返保留全部新字段，旧链接缺省回落默认值", () => {
    const recipe: ViewRecipe = {
      ...defaultRecipe(),
      view: "alignment",
      domainShowRules: false,
      domainShowDock: false,
      alignmentWeight: "loc",
      alignmentOnlyMisplaced: true,
      alignmentSelected: "  ribbon:orders  ",
      treemapArea: "symbol_count",
      treemapTint: "domain",
      treemapColorMetric: "loc",
      pathCallsOnly: false,
    };
    const encoded = serializeRecipe(recipe);
    expect(encoded).toContain("domain_show_rules=0");
    expect(encoded).toContain("domain_show_dock=0");
    expect(encoded).toContain("alignment_weight=loc");
    expect(encoded).toContain("alignment_only_misplaced=1");
    expect(encoded).toContain("treemap_area=symbol_count");
    expect(encoded).toContain("treemap_tint=domain");
    expect(encoded).toContain("treemap_color_metric=loc");
    expect(encoded).toContain("path_calls_only=0");
    const parsed = parseRecipe(encoded);
    expect(parsed.domainShowRules).toBe(false);
    expect(parsed.domainShowDock).toBe(false);
    expect(parsed.alignmentWeight).toBe("loc");
    expect(parsed.alignmentOnlyMisplaced).toBe(true);
    expect(parsed.alignmentSelected).toBe("ribbon:orders");
    expect(parsed.treemapArea).toBe("symbol_count");
    expect(parsed.treemapTint).toBe("domain");
    expect(parsed.treemapColorMetric).toBe("loc");
    expect(parsed.pathCallsOnly).toBe(false);

    const legacy = parseRecipe("#v=architecture");
    expect(legacy.domainShowRules).toBe(true);
    expect(legacy.alignmentWeight).toBe("file_count");
    expect(legacy.treemapArea).toBe("loc");
    expect(legacy.pathCallsOnly).toBe(true);
  });

  it("normalizeRecipe 校验枚举与修剪选中流带", () => {
    const normalized = normalizeRecipe({
      ...defaultRecipe(),
      alignmentWeight: "bogus",
      treemapArea: "bogus",
      treemapTint: "bogus",
      treemapColorMetric: "bogus",
      alignmentSelected: "   ",
    } as unknown as ViewRecipe);
    expect(normalized.alignmentWeight).toBe("file_count");
    expect(normalized.treemapArea).toBe("loc");
    expect(normalized.treemapTint).toBe("auto");
    expect(normalized.treemapColorMetric).toBe("cross_coupling");
    expect(normalized.alignmentSelected).toBeNull();
  });
});
