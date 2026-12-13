import { describe, expect, it } from "vitest";
import {
  ALL_RELATIONS,
  BOUNDARY_RELATIONS,
  MANIFEST_RELATIONS,
  SOURCE_RELATIONS,
  defaultRecipe,
  normalizeRecipe,
} from "./recipe";
import { archParams, dsmParams } from "../api/params";
import { parseRecipe, serializeRecipe } from "./recipeUrl";

describe("v1 默认配方", () => {
  it("默认关系集覆盖源码、清单与跨边界三类，且不含 contains/defines", () => {
    expect(ALL_RELATIONS).toEqual([...SOURCE_RELATIONS, ...MANIFEST_RELATIONS, ...BOUNDARY_RELATIONS]);
    expect(ALL_RELATIONS).toContain("manifest_dep");
    expect(ALL_RELATIONS).not.toContain("contains");
    expect(ALL_RELATIONS).not.toContain("defines");
    expect(defaultRecipe().filters.relations).toEqual(ALL_RELATIONS);
  });

  it("默认架构口径：物理包含树 + 不内联样本（大仓靠 evidence_ids 按需下钻）", () => {
    const recipe = defaultRecipe();
    expect(recipe.archTreeMode).toBe("physical");
    expect(recipe.archInlineSamples).toBe(false);
    expect(archParams(recipe)).toMatchObject({ tree_mode: "physical", inline_samples: false });
  });

  it("默认 DSM 口径：Lattix 分区 + Direct（不展开传递闭包）", () => {
    const recipe = defaultRecipe();
    expect(recipe.dsmSequencing).toBe("component_partition");
    expect(recipe.dsmIndirect).toBe(false);
    expect(dsmParams(recipe)).toMatchObject({
      sequencing: "component_partition",
      indirect: false,
    });
  });

  it("normalizeRecipe 收敛排序模式与包含树非法值", () => {
    const recipe = normalizeRecipe({
      ...defaultRecipe(),
      archTreeMode: "bogus" as never,
      dsmSequencing: "bogus" as never,
    });
    expect(recipe.archTreeMode).toBe("physical");
    expect(recipe.dsmSequencing).toBe("component_partition");
  });

  it("13 个子形态与新增开关都能在 URL 里完整往返", () => {
    const recipe = defaultRecipe();
    recipe.view = "dsm";
    recipe.dsmGranularity = "package";
    recipe.dsmSequencing = "aeap_banding";
    recipe.dsmIndirect = true;
    recipe.archTreeMode = "logical_domain";
    recipe.archInlineSamples = true;
    const encoded = serializeRecipe(recipe);
    const params = new URLSearchParams(encoded);
    expect(params.get("dsm_granularity")).toBe("package");
    expect(params.get("dsm_sequencing")).toBe("aeap_banding");
    expect(params.get("dsm_indirect")).toBe("1");
    expect(params.get("arch_tree_mode")).toBe("logical_domain");
    expect(params.get("inline_samples")).toBe("1");
    expect(params.get("treemap_mode")).toBe("physical");

    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toMatchObject({
      ...normalizeRecipe(recipe),
      // URL 序列化会把关系去重排序：解出来是同一集合的有序副本。
      filters: { ...normalizeRecipe(recipe).filters, relations: [...recipe.filters.relations].sort() },
    });
    expect(dsmParams(decoded)).toMatchObject({ granularity: "package", sequencing: "aeap_banding", indirect: true });
    expect(archParams(decoded)).toMatchObject({ tree_mode: "logical_domain", inline_samples: true });
  });

  it("非法粒度/排序/包含树安全回落默认值", () => {
    expect(parseRecipe("v=dsm&dsm_granularity=module").dsmGranularity).toBe("group");
    expect(parseRecipe("v=dsm&dsm_sequencing=bogus").dsmSequencing).toBe("component_partition");
    expect(parseRecipe("v=dsm&dsm_indirect=maybe").dsmIndirect).toBe(false);
    expect(parseRecipe("v=architecture&arch_tree_mode=bogus").archTreeMode).toBe("physical");
    expect(parseRecipe("v=architecture&inline_samples=maybe").archInlineSamples).toBe(false);
  });
});