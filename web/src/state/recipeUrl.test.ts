import { describe, expect, it } from "vitest";
import { defaultRecipe, normalizeRecipe, type ViewRecipe } from "./recipe";
import { parseRecipe, serializeRecipe } from "./recipeUrl";
import { categoryOfView, isViewKind } from "./navCategories";

/** 关系数组在 URL 里会被去重排序：比对前先归一化，避免拿顺序差异当失败。 */
function normalizeFlow(recipe: ViewRecipe): ViewRecipe {
  return normalizeRecipe({
    ...recipe,
    filters: { ...recipe.filters, relations: [...recipe.filters.relations].sort() },
  });
}

describe("View Recipe URL 持久化", () => {
  it("所有语义字段完整往返且坐标不存在", () => {
    const recipe = defaultRecipe();
    recipe.view = "butterfly";
    recipe.exploreMode = "path";
    recipe.focus = "src/lib.rs::run";
    recipe.from = "a";
    recipe.to = "b";
    recipe.expanded = ["crates/z", "crates/a", "crates/a"];
    recipe.filters = { hide_tests: true, extracted_only: true, relations: ["uses", "calls"] };
    recipe.reduce = true;
    recipe.expandCross = true;
    recipe.typeOnly = true;
    recipe.audit = true;
    recipe.impact = true;
    recipe.hopsIn = 3;
    recipe.hopsOut = 2;
    recipe.pathDepth = 2;
    recipe.flowDepth = 7;
    recipe.flowNodes = 240;
    recipe.flowHideTests = false;
    recipe.flowIncludeCallers = false;
    recipe.flowShowPure = true;
    recipe.flowMode = "decision_tree";
    recipe.archScope = "crates/karta-core";
    recipe.dsmScope = "crates/karta-viz-server";
    recipe.dsmGranularity = "directory";
    recipe.dsmLimit = 500;
    const encoded = serializeRecipe(recipe);
    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toEqual({
      ...recipe,
      expanded: ["crates/a", "crates/z"],
      filters: { ...recipe.filters, relations: ["calls", "uses"] },
    });
    expect(serializeRecipe(decoded)).toBe(encoded);
    expect(encoded).not.toContain("position");
    expect(encoded).not.toContain("x=");
  });

  it("业务流程四种形态与两个开关都能在 URL 里完整往返；旧 timeline/topology 被拒绝", () => {
    for (const mode of ["swimlane", "sequence", "decision_tree", "side_effects"] as const) {
      const recipe = { ...defaultRecipe(), view: "flow" as const, flowMode: mode };
      const encoded = serializeRecipe(recipe);
      expect(encoded).toContain(`flow_mode=${mode}`);
      expect(parseRecipe(`#${encoded}`).flowMode).toBe(mode);
    }
    // 旧形态不是合法值：一律回落默认 swimlane，而不是再造一条平行通道。
    expect(parseRecipe("v=flow&flow_mode=timeline").flowMode).toBe("swimlane");
    expect(parseRecipe("v=flow&flow_mode=topology").flowMode).toBe("swimlane");
    expect(parseRecipe("v=flow&flow_mode=bogus").flowMode).toBe("swimlane");

    const recipe = {
      ...defaultRecipe(),
      view: "flow" as const,
      flowIncludeCallers: false,
      flowShowPure: true,
      flowDepth: 3,
      flowNodes: 42,
    };
    const encoded = serializeRecipe(recipe);
    expect(encoded).toContain("include_callers=0");
    expect(encoded).toContain("show_pure=1");
    expect(encoded).toContain("flow_depth=3");
    expect(encoded).toContain("max_nodes=42");
    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded.flowIncludeCallers).toBe(false);
    expect(decoded.flowShowPure).toBe(true);
    expect(decoded.flowDepth).toBe(3);
    expect(decoded.flowNodes).toBe(42);
    expect(normalizeFlow(decoded)).toEqual(normalizeFlow(recipe));
  });

  it("业务流程预算收敛在 1..=8 / 10..=400，脏值回落默认", () => {
    expect(parseRecipe("v=flow&flow_depth=0").flowDepth).toBe(1);
    expect(parseRecipe("v=flow&flow_depth=99").flowDepth).toBe(8);
    expect(parseRecipe("v=flow&flow_depth=NaN").flowDepth).toBe(defaultRecipe().flowDepth);
    expect(parseRecipe("v=flow&max_nodes=1").flowNodes).toBe(10);
    expect(parseRecipe("v=flow&max_nodes=9999").flowNodes).toBe(400);
    expect(parseRecipe("v=flow&show_pure=maybe").flowShowPure).toBe(false);
    expect(parseRecipe("v=flow&include_callers=0").flowIncludeCallers).toBe(false);
  });

  it("未知视图、非法数字和关系使用安全回退", () => {
    const decoded = parseRecipe("v=unknown&in=NaN&out=99&depth=99&relations=calls,invalid,calls");
    expect(decoded.view).toBe("architecture");
    expect(decoded.hopsIn).toBe(1);
    expect(decoded.hopsOut).toBe(3);
    expect(decoded.pathDepth).toBe(0);
    expect(decoded.filters.relations).toEqual(["calls"]);
    expect(decoded.flowDepth).toBe(defaultRecipe().flowDepth);
    expect(decoded.flowHideTests).toBe(true);
    expect(parseRecipe("").view).toBe("architecture");
    expect(parseRecipe("v=flow").flowMode).toBe("swimlane");
    expect(parseRecipe("v=flow").flowIncludeCallers).toBe(true);
    expect(parseRecipe("v=flow").flowShowPure).toBe(false);
    // 旧版领域类型模型已下线：旧 `v=domain` 深链回退默认物理架构，旧参数不再进入配方或 URL。
    const legacy = parseRecipe("v=domain&domain_id=order&domain_scope=src/order");
    expect(legacy.view).toBe("architecture");
    expect("domainId" in legacy).toBe(false);
    expect("domainScope" in legacy).toBe(false);
    expect(serializeRecipe(legacy)).not.toContain("domain_id");
    expect(serializeRecipe(legacy)).not.toContain("domain_scope");
  });

  it("邻域允许单侧 0 跳，并把非法的 0/0 确定性归一化为 0/1", () => {
    const outboundOnly = parseRecipe("v=butterfly&in=0&out=2");
    expect(outboundOnly.hopsIn).toBe(0);
    expect(outboundOnly.hopsOut).toBe(2);
    const inboundOnly = parseRecipe("v=butterfly&in=2&out=0");
    expect(inboundOnly.hopsIn).toBe(2);
    expect(inboundOnly.hopsOut).toBe(0);
    expect(serializeRecipe(outboundOnly)).toContain("in=0");
    expect(serializeRecipe(inboundOnly)).toContain("out=0");

    const invalid = normalizeRecipe({ ...defaultRecipe(), hopsIn: 0, hopsOut: 0 });
    expect(invalid.hopsIn).toBe(0);
    expect(invalid.hopsOut).toBe(1);
    expect(parseRecipe("v=butterfly&in=0&out=0")).toMatchObject({ hopsIn: 0, hopsOut: 1 });
  });

  it("路径默认不限深度，缺省/0 不污染 URL，旧正整数深度仍可往返", () => {
    const unlimited = defaultRecipe();
    expect(unlimited.pathDepth).toBe(0);
    expect(parseRecipe("v=butterfly&explore_mode=path").pathDepth).toBe(0);
    expect(parseRecipe("v=butterfly&explore_mode=path&depth=0").pathDepth).toBe(0);
    expect(parseRecipe("v=butterfly&explore_mode=path&depth=-2").pathDepth).toBe(0);
    expect(parseRecipe("v=butterfly&explore_mode=path&depth=4").pathDepth).toBe(0);
    expect(new URLSearchParams(serializeRecipe(unlimited)).has("depth")).toBe(false);
    const bounded = parseRecipe("v=butterfly&explore_mode=path&depth=3");
    expect(bounded.pathDepth).toBe(3);
    expect(serializeRecipe(bounded)).toContain("depth=3");
    expect(normalizeRecipe({ ...unlimited, pathDepth: Number.NaN }).pathDepth).toBe(0);
  });

  it("contracts 视图的协议/健康态/作用域/前缀/预算完整往返", () => {
    const recipe = defaultRecipe();
    recipe.view = "contracts";
    recipe.focus = null;
    recipe.filters = { hide_tests: true, extracted_only: true, relations: ["calls", "references"] };
    recipe.contractProtocols = ["mcp", "http"];
    recipe.contractHealth = ["orphan_server", "dangling_client"];
    recipe.contractScope = "crates/karta-viz-server";
    recipe.contractPathPrefix = "/api/";
    recipe.contractLimit = 120;
    recipe.contractHideTests = false;
    const encoded = serializeRecipe(recipe);
    expect(encoded).toContain("v=contracts");
    expect(encoded).toContain("protocols=http%2Cmcp");
    expect(encoded).toContain("health=dangling_client%2Corphan_server");
    expect(encoded).toContain("contract_scope=crates%2Fkarta-viz-server");
    expect(encoded).toContain("contract_path_prefix=%2Fapi%2F");
    expect(encoded).toContain("contract_limit=120");
    expect(encoded).toContain("contract_hide_tests=0");
    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toEqual({
      ...recipe,
      contractProtocols: ["http", "mcp"],
      contractHealth: ["dangling_client", "orphan_server"],
    });
    expect(serializeRecipe(decoded)).toBe(encoded);
  });

  it("data_model 是合法视图；无契约字段的旧 URL 仍按默认值恢复", () => {
    expect(parseRecipe("v=data_model").view).toBe("data_model");
    expect(serializeRecipe({ ...defaultRecipe(), view: "data_model" })).toContain("v=data_model");

    const legacy = "v=butterfly&explore_mode=path&focus=a&from=a&to=b&in=1&out=2&depth=3&expanded=crates%2Fa"
      + "&hide_tests=0&extracted=1&relations=calls,references&reduce=1&expand_cross=0"
      + "&type=0&audit=0&impact=0&lane=file&flow_depth=6&max_steps=200&max_nodes=90"
      + "&flow_hide_tests=0&collapse_same_lane=1&collapse_fanout_over=12&flow_mode=topology"
      + "&domain_limit=120&domain_hide_tests=0&hide_isolated=0&hide_scaffolding=0&signature_refs=1";
    const decoded = parseRecipe(`#${legacy}`);
    expect(decoded.view).toBe("butterfly");
    expect(decoded.exploreMode).toBe("path");
    expect(decoded.from).toBe("a");
    expect(decoded.to).toBe("b");
    expect(decoded.pathDepth).toBe(3);
    expect(decoded.expanded).toEqual(["crates/a"]);
    expect(decoded.filters).toEqual({
      hide_tests: false,
      extracted_only: true,
      relations: ["calls", "references"],
    });
    expect(decoded.flowDepth).toBe(6);
    expect(decoded.flowNodes).toBe(90);
    expect(decoded.flowHideTests).toBe(false);
    // 已删除的旧形态（`topology`/`timeline`）不再合法：回落到默认 `swimlane`，
    // 但 `include_callers`/`show_pure` 这类新开关按默认值补齐。
    expect(decoded.flowMode).toBe("swimlane");
    expect(decoded.flowIncludeCallers).toBe(true);
    expect(decoded.flowShowPure).toBe(false);
    expect(decoded.contractProtocols).toEqual([]);
    expect(decoded.contractHealth).toEqual([]);
    expect(decoded.contractScope).toBeNull();
    expect(decoded.contractPathPrefix).toBeNull();
    expect(decoded.contractLimit).toBe(100);
    expect(decoded.contractHideTests).toBe(true);
  });

  it("现有核心视图值保持可解析，非法协议/健康态被过滤并收敛预算", () => {
    for (const view of ["architecture", "dsm", "treemap", "flow", "butterfly"]) {
      expect(parseRecipe(`v=${view}`).view).toBe(view);
    }
    const decoded = parseRecipe(
      "v=contracts&protocols=mcp,unknown,mcp&health=connected,weird"
      + "&contract_scope=%20%20web%20%20&contract_path_prefix=%2Fapi%2F&contract_limit=500",
    );
    expect(decoded.view).toBe("contracts");
    expect(decoded.contractProtocols).toEqual(["mcp"]);
    expect(decoded.contractHealth).toEqual(["connected"]);
    expect(decoded.contractScope).toBe("web");
    expect(decoded.contractPathPrefix).toBe("/api/");
    expect(decoded.contractLimit).toBe(200);
    expect(parseRecipe("v=contracts&contract_limit=0").contractLimit).toBe(10);
    expect(parseRecipe("v=contracts&contract_limit=NaN").contractLimit).toBe(100);
    expect(parseRecipe("v=contracts&contract_hide_tests=0").contractHideTests).toBe(false);
    expect(parseRecipe("v=contracts&contract_hide_tests=garbage").contractHideTests).toBe(true);
  });

  it("数据模型字段完整往返：模式/焦点/作用域/共写/跳数/预算/独立隐藏测试", () => {
    const recipe = defaultRecipe();
    recipe.view = "data_model";
    recipe.dataMode = "erd";
    recipe.dataFocusTable = "table:orders";
    recipe.dataScope = "crates/orders";
    recipe.dataSharedWritesOnly = true;
    recipe.dataErdHops = 2;
    recipe.dataLimit = 40;
    recipe.dataHideTests = false;
    // 序列化会把 relations 排序，先归一化再比对完整往返。
    recipe.filters = { ...recipe.filters, relations: [...recipe.filters.relations].sort() };
    const encoded = serializeRecipe(recipe);
    expect(encoded).toContain("v=data_model");
    expect(encoded).toContain("data_mode=erd");
    expect(encoded).toContain("data_focus_table=table%3Aorders");
    expect(encoded).toContain("data_scope=crates%2Forders");
    expect(encoded).toContain("shared_writes_only=1");
    expect(encoded).toContain("erd_hops=2");
    expect(encoded).toContain("data_limit=40");
    expect(encoded).toContain("data_hide_tests=0");
    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toEqual(recipe);
    expect(serializeRecipe(decoded)).toBe(encoded);
  });

  it("旧 data_model URL 缺省时按默认值恢复，非法模式/跳数/预算安全收敛", () => {
    const decoded = parseRecipe("v=data_model");
    expect(decoded.view).toBe("data_model");
    expect(decoded.dataMode).toBe("ownership");
    expect(decoded.dataFocusTable).toBeNull();
    expect(decoded.dataScope).toBeNull();
    expect(decoded.dataSharedWritesOnly).toBe(false);
    expect(decoded.dataErdHops).toBe(1);
    expect(decoded.dataLimit).toBe(80);
    // 独立开关默认 1，与 core DataModelOptions 一致。
    expect(decoded.dataHideTests).toBe(true);

    expect(parseRecipe("v=data_model&data_mode=graph").dataMode).toBe("ownership");
    expect(parseRecipe("v=data_model&data_mode=erd&erd_hops=9").dataErdHops).toBe(2);
    expect(parseRecipe("v=data_model&erd_hops=0").dataErdHops).toBe(1);
    expect(parseRecipe("v=data_model&data_limit=500").dataLimit).toBe(200);
    expect(parseRecipe("v=data_model&data_limit=1").dataLimit).toBe(10);
    expect(parseRecipe("v=data_model&data_limit=NaN").dataLimit).toBe(80);
    expect(parseRecipe("v=data_model&data_hide_tests=0").dataHideTests).toBe(false);
    expect(parseRecipe("v=data_model&data_hide_tests=garbage").dataHideTests).toBe(true);
    // 空白作用域/焦点归一为 null，不写脏值。
    expect(parseRecipe("v=data_model&data_scope=%20%20&data_focus_table=%20").dataScope).toBeNull();
    expect(parseRecipe("v=data_model&data_scope=%20%20").dataFocusTable).toBeNull();
    // 其他视图不受新字段影响。
    expect(parseRecipe("v=contracts").dataMode).toBe("ownership");
  });
});

describe("架构/DSM 作用域与矩阵上限的 URL 往返", () => {
  it("arch_scope / dsm_scope / dsm_granularity / dsm_limit 完整往返（含 0）", () => {
    const recipe = defaultRecipe();
    recipe.view = "dsm";
    recipe.archScope = "src/api";
    recipe.dsmScope = "/src/db/";
    recipe.dsmGranularity = "directory";
    recipe.dsmLimit = 0;
    const encoded = serializeRecipe(recipe);
    const params = new URLSearchParams(encoded);
    expect(params.get("arch_scope")).toBe("src/api");
    expect(params.get("dsm_scope")).toBe("src/db");
    expect(params.get("dsm_granularity")).toBe("directory");
    expect(params.get("dsm_limit")).toBe("0");

    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded.archScope).toBe("src/api");
    expect(decoded.dsmScope).toBe("src/db");
    expect(decoded.dsmGranularity).toBe("directory");
    expect(decoded.dsmLimit).toBe(0);
    expect(serializeRecipe(decoded)).toBe(encoded);
  });

  it("旧 URL 缺省回默认值，非法粒度与超限数字安全收敛", () => {
    const legacy = parseRecipe("#v=architecture");
    expect(legacy.archScope).toBeNull();
    expect(legacy.dsmScope).toBeNull();
    expect(legacy.dsmGranularity).toBe("group");
    expect(legacy.dsmLimit).toBe(0);

    const invalid = parseRecipe("#dsm_granularity=module&dsm_limit=999999&arch_scope=%20.%20");
    expect(invalid.dsmGranularity).toBe("group");
    expect(invalid.dsmLimit).toBe(20000);
    expect(invalid.archScope).toBeNull();
  });
});

describe("v1 URL 协议：10 个子形态与三工作台", () => {
  /** 10 个子形态 ID 与所属工作台的权威清单（URL 只保存子形态，不保存工作台 ID）。 */
  const VIEW_WORKBENCH: ReadonlyArray<[string, string]> = [
    ["architecture", "dependencies"],
    ["dsm", "dependencies"],
    ["contracts", "dependencies"],
    ["data_model", "dependencies"],
    ["events", "dependencies"],
    ["butterfly", "dependencies"],
    ["domain_governance", "domains"],
    ["treemap", "domains"],
    ["alignment", "domains"],
    ["flow", "flow"],
  ];

  it("10 个子形态都能解析、落到正确工作台，且往返不改写 v=", () => {
    expect(VIEW_WORKBENCH).toHaveLength(10);
    for (const [view, workbench] of VIEW_WORKBENCH) {
      const parsed = parseRecipe(`#v=${view}`);
      expect(parsed.view).toBe(view);
      expect(isViewKind(parsed.view)).toBe(true);
      expect(categoryOfView(parsed.view)).toBe(workbench);
      const roundTrip = new URLSearchParams(serializeRecipe(parsed));
      expect(roundTrip.get("v")).toBe(view);
      if (view !== workbench) expect(roundTrip.get("v")).not.toBe(workbench);
    }
  });

  it("子形态夹带其它参数时形态与工作台都不受影响", () => {
    const cases: Array<[string, string, string]> = [
      ["#hide_tests=1&v=dsm&dsm_granularity=file", "dsm", "dependencies"],
      ["#v=contracts&protocols=http&limit=40", "contracts", "dependencies"],
      ["#v=data_model&data_mode=erd", "data_model", "dependencies"],
      ["#v=events&event_brokers=kafka", "events", "dependencies"],
      ["#v=butterfly&focus=src/lib.rs::run", "butterfly", "dependencies"],
      ["#v=butterfly&explore_mode=path&from=a&to=b&depth=3", "butterfly", "dependencies"],
      ["#v=domain_governance&treemap_mode=logical", "domain_governance", "domains"],
      ["#v=domain_governance&domain_violations_only=1", "domain_governance", "domains"],
      ["#v=alignment&treemap_mode=logical", "alignment", "domains"],
      ["#v=treemap&audit=1", "treemap", "domains"],
      ["#v=flow&lane=file&flow_mode=topology", "flow", "flow"],
    ];
    for (const [hash, view, workbench] of cases) {
      const parsed = parseRecipe(hash);
      expect(parsed.view).toBe(view);
      expect(categoryOfView(parsed.view)).toBe(workbench);
    }
  });

  it("工作台 ID、未知 v= 与已下线的旧形态都不是合法形态：回退默认形态", () => {
    for (const hash of ["#v=dependencies", "#v=domains", "#v=reflexion", "#v=path", "#v=unknown", ""]) {
      const parsed = parseRecipe(hash);
      expect(isViewKind(parsed.view)).toBe(true);
      expect(parsed.view).toBe("architecture");
      expect(categoryOfView(parsed.view)).toBe("dependencies");
    }
  });
});
