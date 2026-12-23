import { describe, expect, it } from "vitest";
import {
  ALL_RELATIONS,
  BOUNDARY_RELATIONS,
  MANIFEST_RELATIONS,
  SOURCE_RELATIONS,
  defaultRecipe,
  normalizeRecipe,
} from "./recipe";
import { archParams, contractParams, dsmParams } from "./params";
import { parseRecipe, serializeRecipe } from "./recipeUrl";

describe("v1 默认配方", () => {
  it("默认关系集覆盖源码、清单与跨边界三类，且不含 contains/defines", () => {
    expect(ALL_RELATIONS).toEqual([...SOURCE_RELATIONS, ...MANIFEST_RELATIONS, ...BOUNDARY_RELATIONS]);
    expect(ALL_RELATIONS).toContain("manifest_dep");
    expect(ALL_RELATIONS).not.toContain("contains");
    expect(ALL_RELATIONS).not.toContain("defines");
    expect(defaultRecipe().filters.relations).toEqual(ALL_RELATIONS);
  });

  it("默认架构口径：只绑定物理树、默认隐藏测试看生产架构、不内联样本", () => {
    const recipe = defaultRecipe();
    expect("archTreeMode" in recipe).toBe(false);
    expect(recipe.filters.hide_tests).toBe(true);
    expect(recipe.archInlineSamples).toBe(false);
    expect(archParams(recipe)).toMatchObject({ tree_mode: "physical", hide_tests: true, inline_samples: false });
  });

  it("默认是一等分层架构视图；契约/数据/事件为平级视图且配方无二级模式字段", () => {
    const recipe = defaultRecipe();
    expect(recipe.view).toBe("architecture");
    expect(recipe.dataImplicitOnly).toBe(false);
    expect("boundaryMode" in recipe).toBe(false);
    expect("boundaryMode" in normalizeRecipe(recipe)).toBe(false);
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

  it("normalizeRecipe 收敛排序模式；配方里没有包含树字段", () => {
    const normalized = normalizeRecipe({
      ...defaultRecipe(),
      dsmSequencing: "bogus",
    } as unknown as ReturnType<typeof defaultRecipe>);
    expect("archTreeMode" in normalized).toBe(false);
    expect(normalized.dsmSequencing).toBe("component_partition");
    expect(archParams(normalized).tree_mode).toBe("physical");
  });

  it("语义字段与新增开关都能在 URL 里完整往返", () => {
    const recipe = defaultRecipe();
    recipe.view = "dsm";
    recipe.dsmGranularity = "package";
    recipe.dsmSequencing = "aeap_banding";
    recipe.dsmIndirect = true;
    recipe.archInlineSamples = true;
    const encoded = serializeRecipe(recipe);
    const params = new URLSearchParams(encoded);
    expect(params.get("dsm_granularity")).toBe("package");
    expect(params.get("dsm_sequencing")).toBe("aeap_banding");
    expect(params.get("dsm_indirect")).toBe("1");
    // 包含树参数已彻底移除：既不读取也不序列化。
    expect(params.get("arch_tree_mode")).toBeNull();
    expect(encoded).not.toContain("arch_tree_mode");
    expect(params.get("inline_samples")).toBe("1");
    expect(params.get("treemap_mode")).toBe("physical");

    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toMatchObject({
      ...normalizeRecipe(recipe),
      // URL 序列化会把关系去重排序：解出来是同一集合的有序副本。
      filters: { ...normalizeRecipe(recipe).filters, relations: [...recipe.filters.relations].sort() },
    });
    expect("archTreeMode" in decoded).toBe(false);
    expect(dsmParams(decoded)).toMatchObject({ granularity: "package", sequencing: "aeap_banding", indirect: true });
    expect(archParams(decoded)).toMatchObject({ tree_mode: "physical", inline_samples: true });
  });

  it("非法粒度/排序安全回落默认值；旧链接的包含树参数被忽略且不再写回", () => {
    expect(parseRecipe("v=dsm&dsm_granularity=module").dsmGranularity).toBe("group");
    expect(parseRecipe("v=dsm&dsm_sequencing=bogus").dsmSequencing).toBe("component_partition");
    expect(parseRecipe("v=dsm&dsm_indirect=maybe").dsmIndirect).toBe(false);
    const legacy = parseRecipe("v=architecture&arch_tree_mode=logical_domain&inline_samples=maybe");
    expect("archTreeMode" in legacy).toBe(false);
    expect(legacy.archInlineSamples).toBe(false);
    expect(archParams(legacy).tree_mode).toBe("physical");
    expect(serializeRecipe(legacy)).not.toContain("arch_tree_mode");
  });

  it("契约默认 L2 分组层且按路由文件分组，旧显示值回落 group，contractGroup 不改变后端请求", () => {
    expect(defaultRecipe().contractDisplay).toBe("group");
    expect(defaultRecipe().contractGroupBy).toBe("route_file");
    for (const groupBy of ["domain", "route_file", "path", "table"] as const) {
      expect(normalizeRecipe({ ...defaultRecipe(), contractGroupBy: groupBy }).contractGroupBy).toBe(groupBy);
    }
    expect(normalizeRecipe({
      ...defaultRecipe(),
      contractGroupBy: "invalid-grouping",
    } as unknown as ReturnType<typeof defaultRecipe>).contractGroupBy).toBe("route_file");
    const missingGroupBy: Record<string, unknown> = { ...defaultRecipe() };
    delete missingGroupBy.contractGroupBy;
    expect(normalizeRecipe(missingGroupBy as unknown as ReturnType<typeof defaultRecipe>).contractGroupBy)
      .toBe("route_file");
    for (const display of ["overview", "group", "endpoint"] as const) {
      expect(normalizeRecipe({ ...defaultRecipe(), contractDisplay: display }).contractDisplay).toBe(display);
    }
    for (const legacy of ["diagnostics", "topology", "bogus", ""]) {
      const dirty = normalizeRecipe({
        ...defaultRecipe(),
        contractDisplay: legacy,
      } as unknown as ReturnType<typeof defaultRecipe>);
      expect(dirty.contractDisplay).toBe("group");
    }

    const focused = { ...defaultRecipe(), contractGroup: "contract-group:http:/api" };
    expect(contractParams(focused)).toEqual(contractParams(defaultRecipe()));
    expect(contractParams(focused).group_by).toBe("route_file");
    expect(contractParams(focused).group).toBeNull();
    const explicitDomain = { ...focused, contractGroupBy: "domain" as const };
    expect(contractParams(explicitDomain).group_by).toBe("domain");
    expect(contractParams(explicitDomain).group).toBeNull();
    expect("contractHealth" in defaultRecipe()).toBe(false);
    expect("contractScope" in defaultRecipe()).toBe(false);
    expect("contractPathPrefix" in defaultRecipe()).toBe(false);
  });
});