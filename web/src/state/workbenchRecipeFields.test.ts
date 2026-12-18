import { describe, expect, it } from "vitest";
import { defaultRecipe, normalizeRecipe, type ViewRecipe } from "./recipe";
import { parseRecipe, serializeRecipe } from "./recipeUrl";

describe("工作台布局新增的 recipe 投影字段", () => {
  it("默认值完整：领域开关/对齐权重/Treemap 口径/路径关系范围", () => {
    const recipe = defaultRecipe();
    expect(recipe.domainShowRules).toBe(true);
    expect(recipe.domainShowDock).toBe(true);
    expect(recipe.domainViolationsOnly).toBe(false);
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
      domainViolationsOnly: true,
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
    expect(encoded).toContain("domain_violations_only=1");
    expect(encoded).toContain("alignment_weight=loc");
    expect(encoded).toContain("alignment_only_misplaced=1");
    expect(encoded).toContain("treemap_area=symbol_count");
    expect(encoded).toContain("treemap_tint=domain");
    expect(encoded).toContain("treemap_color_metric=loc");
    expect(encoded).toContain("path_calls_only=0");
    const parsed = parseRecipe(encoded);
    expect(parsed.domainShowRules).toBe(false);
    expect(parsed.domainShowDock).toBe(false);
    expect(parsed.domainViolationsOnly).toBe(true);
    expect(parsed.alignmentWeight).toBe("loc");
    expect(parsed.alignmentOnlyMisplaced).toBe(true);
    expect(parsed.alignmentSelected).toBe("ribbon:orders");
    expect(parsed.treemapArea).toBe("symbol_count");
    expect(parsed.treemapTint).toBe("domain");
    expect(parsed.treemapColorMetric).toBe("loc");
    expect(parsed.pathCallsOnly).toBe(false);

    const legacy = parseRecipe("#v=architecture");
    expect(legacy.domainShowRules).toBe(true);
    expect(legacy.domainShowDock).toBe(true);
    expect(legacy.domainViolationsOnly).toBe(false);
    expect(legacy.alignmentWeight).toBe("file_count");
    expect(legacy.treemapArea).toBe("loc");
    expect(legacy.pathCallsOnly).toBe(true);
    // 旧链接显式带 domain_violations_only=0 / 非法值都收敛为默认 false。
    expect(parseRecipe("#v=domain_governance&domain_violations_only=0").domainViolationsOnly).toBe(false);
    expect(parseRecipe("#v=domain_governance&domain_violations_only=yes").domainViolationsOnly).toBe(false);
    expect(parseRecipe("#v=domain_governance&domain_violations_only=1").domainViolationsOnly).toBe(true);
  });

  it("旧聚类/反射配方字段与 URL 参数彻底移除：不读、不写、不归一化", () => {
    const recipe = defaultRecipe();
    const legacyKeys = Object.keys(recipe).filter((key) => /^(cluster|reflexion)/.test(key));
    expect(legacyKeys).toEqual([]);
    // `domainViolationsOnly` 是新字段：默认 false，且只在 domain_governance 投影区使用。
    expect(recipe.domainViolationsOnly).toBe(false);
    const encoded = serializeRecipe({ ...recipe, view: "domain_governance", domainViolationsOnly: true });
    expect(encoded).not.toMatch(/reflex|cluster/);
    // 夹带旧参数与新参数的深链只认新参数，旧参数既不进配方也不再写回 URL。
    const legacy = parseRecipe("#v=domain_governance&domain_violations_only=1&domain_show_rules=0&limit=40");
    expect(legacy.view).toBe("domain_governance");
    expect(legacy.domainViolationsOnly).toBe(true);
    expect(legacy.domainShowRules).toBe(false);
    expect(legacy.domainShowDock).toBe(true);
    expect(Object.keys(legacy).filter((key) => /^(cluster|reflexion)/.test(key))).toEqual([]);
    expect(serializeRecipe(legacy)).not.toMatch(/reflex|cluster/);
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
