import { describe, expect, it } from "vitest";
import { defaultRecipe, normalizeRecipe, type ViewRecipe } from "./recipe";
import { parseRecipe, serializeRecipe } from "./recipeUrl";
import { categoryOfView, isViewKind } from "./navCategories";
import { contractParams } from "./params";

/** 关系数组在 URL 里会被去重排序：比对前先归一化。 */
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

  it("契约视图的分组/信号/显示模式/搜索/选中端点与既有筛选完整往返", () => {
    for (const display of ["overview", "group", "endpoint"] as const) {
      const recipe = defaultRecipe();
      recipe.view = "contracts";
      recipe.focus = null;
      recipe.filters = { hide_tests: true, extracted_only: true, relations: ["calls", "references"] };
      recipe.contractProtocols = ["mcp", "http"];
      recipe.contractGroupBy = "path";
      recipe.contractSignal = "read_write";
      recipe.contractDisplay = display;
      recipe.contractSearch = "orders";
      recipe.contractEndpoint = "endpoint:http:GET:/api/orders";
      recipe.contractGroup = "contract-group:http:/api";
      recipe.contractLimit = 120;
      recipe.contractHideTests = false;
      const encoded = serializeRecipe(recipe);
      expect(encoded).toContain("v=contracts");
      expect(encoded).toContain("protocols=http%2Cmcp");
      const encodedParams = new URLSearchParams(encoded);
      expect(encodedParams.has("health")).toBe(false);
      expect(encodedParams.has("contract_scope")).toBe(false);
      expect(encodedParams.has("contract_path_prefix")).toBe(false);
      expect(encodedParams.get("contract_group")).toBe("contract-group:http:/api");
      expect(encodedParams.get("contract_group_by")).toBe("path");
      expect(encodedParams.get("contract_signal")).toBe("read_write");
      expect(encodedParams.get("contract_display")).toBe(display);
      expect(encodedParams.get("contract_query")).toBe("orders");
      expect(encodedParams.get("contract_endpoint")).toBe("endpoint:http:GET:/api/orders");
      expect(encoded).toContain("contract_limit=120");
      expect(encoded).toContain("contract_hide_tests=0");
      const decoded = parseRecipe(`#${encoded}`);
      expect(decoded).toEqual({
        ...recipe,
        contractProtocols: ["http", "mcp"],
      });
      expect(serializeRecipe(decoded)).toBe(encoded);
    }
  });

  it("contract_group_by 缺省/非法回落 route_file，显式 domain/path/table/route_file 原样保留并往返", () => {
    expect(defaultRecipe().contractGroupBy).toBe("route_file");
    for (const raw of ["", "domain-ish", "invalid"]) {
      const parsed = parseRecipe(`v=contracts&contract_group_by=${encodeURIComponent(raw)}`);
      expect(parsed.contractGroupBy).toBe("route_file");
      expect(new URLSearchParams(serializeRecipe(parsed)).get("contract_group_by")).toBe("route_file");
    }
    // 未提供或只有非契约命名空间下的旧 group_by 参数时均用 route_file 默认。
    expect(parseRecipe("v=contracts&group_by=domain").contractGroupBy).toBe("route_file");
    for (const groupBy of ["domain", "route_file", "path", "table"] as const) {
      const parsed = parseRecipe(`v=contracts&contract_group_by=${groupBy}`);
      expect(parsed.contractGroupBy).toBe(groupBy);
      const encoded = serializeRecipe(parsed);
      expect(new URLSearchParams(encoded).get("contract_group_by")).toBe(groupBy);
      expect(parseRecipe(encoded).contractGroupBy).toBe(groupBy);
      expect(contractParams(parsed).group_by).toBe(groupBy);
      expect(contractParams(parsed).group).toBeNull();
    }
  });

  it("contract_display 仅允许 overview/group/endpoint，旧 diagnostics/topology 与非法值统一回落 group", () => {
    expect(parseRecipe("v=contracts").contractDisplay).toBe("group");
    for (const raw of ["diagnostics", "topology", "invalid", ""]) {
      const parsed = parseRecipe(`v=contracts&contract_display=${raw}`);
      expect(parsed.contractDisplay).toBe("group");
      expect(new URLSearchParams(serializeRecipe(parsed)).get("contract_display")).toBe("group");
    }
    for (const display of ["overview", "group", "endpoint"] as const) {
      const parsed = parseRecipe(`v=contracts&contract_display=${display}`);
      expect(parsed.contractDisplay).toBe(display);
      expect(parseRecipe(serializeRecipe(parsed)).contractDisplay).toBe(display);
    }
  });

  it("隐藏旧筛选参数 health/contract_scope/contract_path_prefix 不进入 recipe、不写回 URL、不进请求", () => {
    const legacy = parseRecipe(
      "v=contracts&contract_display=diagnostics&health=connected%2Cdangling_client"
      + "&contract_scope=crates%2Fweb&contract_path_prefix=%2Fapi%2F&contract_group=contract-group:http:/api",
    );
    expect(legacy.contractDisplay).toBe("group");
    expect(legacy.contractGroup).toBe("contract-group:http:/api");
    expect("contractHealth" in legacy).toBe(false);
    expect("contractScope" in legacy).toBe(false);
    expect("contractPathPrefix" in legacy).toBe(false);
    const params = new URLSearchParams(serializeRecipe(legacy));
    expect(params.has("health")).toBe(false);
    expect(params.has("contract_scope")).toBe(false);
    expect(params.has("contract_path_prefix")).toBe(false);
    expect(contractParams(legacy)).toMatchObject({
      health: [],
      scope: null,
      path_prefix: null,
      group: null,
    });
  });

  it("data_model 是平级合法视图；无契约字段的 URL 仍按默认值恢复", () => {
    expect(parseRecipe("v=data_model").view).toBe("data_model");
    const params = new URLSearchParams(serializeRecipe({
      ...defaultRecipe(),
      view: "data_model",
    }));
    expect(params.get("v")).toBe("data_model");
    expect(params.has("boundary_mode")).toBe(false);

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
    expect(decoded.flowMode).toBe("swimlane");
    expect(decoded.flowIncludeCallers).toBe(true);
    expect(decoded.flowShowPure).toBe(false);
    expect(decoded.contractProtocols).toEqual([]);
    expect("contractHealth" in decoded).toBe(false);
    expect("contractScope" in decoded).toBe(false);
    expect("contractPathPrefix" in decoded).toBe(false);
    expect(decoded.contractGroup).toBeNull();
    expect(decoded.contractGroupBy).toBe("route_file");
    expect(decoded.contractSignal).toBeNull();
    expect(decoded.contractDisplay).toBe("group");
    expect(decoded.contractSearch).toBe("");
    expect(decoded.contractEndpoint).toBeNull();
    expect(decoded.contractLimit).toBe(200);
    expect(decoded.contractHideTests).toBe(true);
  });

  it("三个平级业务视图保持可解析，非法协议/显示模式被过滤并收敛预算", () => {
    for (const view of ["architecture", "dsm", "contracts", "data_model", "events", "treemap", "flow", "butterfly"]) {
      expect(parseRecipe(`v=${view}`).view).toBe(view);
    }
    const decoded = parseRecipe(
      "v=contracts&protocols=mcp,unknown,mcp&health=connected,weird"
      + "&contract_scope=%20%20web%20%20&contract_path_prefix=%2Fapi%2F&contract_limit=500"
      + "&contract_group_by=bad&contract_signal=bad&contract_display=bad",
    );
    expect(decoded.view).toBe("contracts");
    expect("boundaryMode" in decoded).toBe(false);
    expect(decoded.contractProtocols).toEqual(["mcp"]);
    expect("contractHealth" in decoded).toBe(false);
    expect(decoded.contractGroupBy).toBe("route_file");
    expect(decoded.contractSignal).toBeNull();
    expect(decoded.contractDisplay).toBe("group");
    expect("contractScope" in decoded).toBe(false);
    expect("contractPathPrefix" in decoded).toBe(false);
    expect(decoded.contractLimit).toBe(200);
    expect(parseRecipe("v=contracts&contract_limit=0").contractLimit).toBe(10);
    expect(parseRecipe("v=contracts&contract_limit=NaN").contractLimit).toBe(200);
    expect(parseRecipe("v=contracts&contract_hide_tests=0").contractHideTests).toBe(false);
    expect(parseRecipe("v=contracts&contract_hide_tests=garbage").contractHideTests).toBe(true);
  });

  it("数据模型 v2 字段完整往返：层级/焦点/目录搜索/作用域/共写/预算/独立隐藏测试，不再序列化旧画布/跳数", () => {
    const recipe = defaultRecipe();
    recipe.view = "data_model";
    recipe.dataDisplay = "table";
    recipe.dataFocusTable = "table:orders";
    recipe.dataSearch = "orders owner";
    recipe.dataScope = "crates/orders";
    recipe.dataSharedWritesOnly = true;
    recipe.dataLimit = 40;
    recipe.dataHideTests = false;
    recipe.filters = { ...recipe.filters, relations: [...recipe.filters.relations].sort() };
    const encoded = serializeRecipe(recipe);
    const params = new URLSearchParams(encoded);
    expect(params.get("v")).toBe("data_model");
    expect(params.has("data_mode")).toBe(false);
    expect(params.has("erd_hops")).toBe(false);
    expect(params.get("data_display")).toBe("table");
    expect(params.has("data_overview_mode")).toBe(false);
    expect(params.has("data_show_coop")).toBe(false);
    expect(params.has("data_hops")).toBe(false);
    expect(params.get("data_focus_table")).toBe("table:orders");
    expect(params.get("data_query")).toBe("orders owner");
    expect(params.get("data_scope")).toBe("crates/orders");
    expect(params.get("shared_writes_only")).toBe("1");
    expect(params.get("data_limit")).toBe("40");
    expect(params.get("data_hide_tests")).toBe("0");
    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toEqual(recipe);
    expect(serializeRecipe(decoded)).toBe(encoded);
  });

  it("数据模型 v2 缺省参数与非法层级/预算安全收敛，旧画布与跳数参数被忽略", () => {
    const decoded = parseRecipe("v=data_model");
    expect(decoded.view).toBe("data_model");
    expect(decoded.dataDisplay).toBe("overview");
    expect(decoded.dataFocusTable).toBeNull();
    expect(decoded.dataSearch).toBe("");
    expect(decoded.dataScope).toBeNull();
    expect(decoded.dataSharedWritesOnly).toBe(false);
    expect(decoded.dataImplicitOnly).toBe(false);
    expect(decoded.dataLimit).toBe(80);
    expect(decoded.dataHideTests).toBe(true);

    expect(parseRecipe("v=data_model&data_display=erd").dataDisplay).toBe("overview");
    const legacy = parseRecipe("v=data_model&data_overview_mode=relations&data_show_coop=1&data_hops=2");
    expect(legacy.dataDisplay).toBe("overview");
    expect("dataOverviewMode" in legacy).toBe(false);
    expect("dataShowCoop" in legacy).toBe(false);
    expect("dataHops" in legacy).toBe(false);
    expect(parseRecipe("v=data_model&data_limit=500").dataLimit).toBe(200);
    expect(parseRecipe("v=data_model&data_limit=1").dataLimit).toBe(10);
    expect(parseRecipe("v=data_model&data_limit=NaN").dataLimit).toBe(80);
    expect(parseRecipe("v=data_model&data_hide_tests=0").dataHideTests).toBe(false);
    expect(parseRecipe("v=data_model&data_hide_tests=garbage").dataHideTests).toBe(true);
    expect(parseRecipe("v=data_model&data_scope=%20%20&data_focus_table=%20").dataScope).toBeNull();
    expect(parseRecipe("v=data_model&data_scope=%20%20").dataFocusTable).toBeNull();
    expect(parseRecipe("v=contracts").dataDisplay).toBe("overview");
  });

  it("dataImplicitOnly 默认 false、data_implicit=1 往返、布尔规范化且清空默认", () => {
    const defaults = defaultRecipe();
    expect(defaults.dataImplicitOnly).toBe(false);
    expect(new URLSearchParams(serializeRecipe(defaults)).has("data_implicit")).toBe(false);

    const enabled = { ...defaults, view: "data_model" as const, dataImplicitOnly: true };
    const encoded = serializeRecipe(enabled);
    expect(new URLSearchParams(encoded).get("data_implicit")).toBe("1");
    const decoded = parseRecipe(encoded);
    expect(decoded.dataImplicitOnly).toBe(true);
    expect(serializeRecipe(decoded)).toBe(encoded);

    expect(serializeRecipe({ ...decoded, dataImplicitOnly: false })).not.toContain("data_implicit=");
    expect(parseRecipe("v=data_model&data_implicit=1").dataImplicitOnly).toBe(true);
    expect(parseRecipe("v=data_model&data_implicit=true").dataImplicitOnly).toBe(true);
    for (const raw of ["0", "false", "yes", ""]) {
      expect(parseRecipe(`v=data_model&data_implicit=${raw}`).dataImplicitOnly).toBe(false);
    }
    expect(normalizeRecipe({
      ...defaults,
      dataImplicitOnly: "true",
    } as unknown as typeof defaults).dataImplicitOnly).toBe(false);
  });

  it("数据目录与事件目录搜索/选中字段规范化、URL 往返并清空默认", () => {
    const defaults = defaultRecipe();
    expect(defaults.dataSearch).toBe("");
    expect(defaults.eventsSearch).toBe("");
    expect(defaults.eventChannel).toBeNull();
    const defaultParams = new URLSearchParams(serializeRecipe(defaults));
    for (const key of ["data_query", "event_query", "event_channel"]) {
      expect(defaultParams.has(key)).toBe(false);
    }

    const dataRecipe = {
      ...defaults,
      view: "data_model" as const,
      dataSearch: "orders paid",
      dataFocusTable: "table:orders",
    };
    const dataEncoded = serializeRecipe(dataRecipe);
    expect(new URLSearchParams(dataEncoded).get("data_query")).toBe("orders paid");
    expect(parseRecipe(dataEncoded).dataSearch).toBe("orders paid");

    const eventsRecipe = {
      ...defaults,
      view: "events" as const,
      eventsSearch: "order created",
      eventChannel: "  event:kafka:order.created  ",
    };
    const eventsEncoded = serializeRecipe(eventsRecipe);
    const eventsParams = new URLSearchParams(eventsEncoded);
    expect(eventsParams.get("event_query")).toBe("order created");
    expect(eventsParams.get("event_channel")).toBe("event:kafka:order.created");
    const decodedEvents = parseRecipe(eventsEncoded);
    expect(decodedEvents.eventsSearch).toBe("order created");
    expect(decodedEvents.eventChannel).toBe("event:kafka:order.created");
    expect(serializeRecipe(decodedEvents)).toBe(eventsEncoded);

    const cleared = serializeRecipe({
      ...decodedEvents,
      dataSearch: "",
      eventsSearch: "",
      eventChannel: null,
    });
    const clearedParams = new URLSearchParams(cleared);
    for (const key of ["data_query", "event_query", "event_channel"]) {
      expect(clearedParams.has(key)).toBe(false);
    }
    expect(parseRecipe("v=data_model&data_query=&event_query=&event_channel=%20%20")).toMatchObject({
      dataSearch: "",
      eventsSearch: "",
      eventChannel: null,
    });

    const dirty = normalizeRecipe({
      ...defaults,
      dataSearch: null,
      eventsSearch: undefined,
      eventChannel: "   ",
    } as unknown as ViewRecipe);
    expect(dirty.dataSearch).toBe("");
    expect(dirty.eventsSearch).toBe("");
    expect(dirty.eventChannel).toBeNull();
  });

  it("v=boundaries 与 boundary_mode 彻底废弃：回退默认架构且绝不写回，不做模式推断", () => {
    for (const hash of [
      "v=boundaries",
      "v=boundaries&boundary_mode=data_model",
      "v=boundaries&boundary_mode=events",
      "v=contracts&boundary_mode=data_model",
      "v=data_model&boundary_mode=events",
    ]) {
      const parsed = parseRecipe(hash);
      expect(parsed.view).toBe(hash.startsWith("v=boundaries") ? "architecture" : hash.slice(2, hash.indexOf("&")));
      expect("boundaryMode" in parsed).toBe(false);
      const encoded = serializeRecipe(parsed);
      expect(new URLSearchParams(encoded).has("boundary_mode")).toBe(false);
      expect(encoded).not.toContain("boundaries");
    }
  });

  it("事件参数完整往返，三个平级视图不互相充当别名", () => {
    const recipe = normalizeFlow({
      ...defaultRecipe(),
      view: "events",
      eventsBrokers: ["nats", "kafka"],
      eventsHealth: ["connected"],
      eventsScope: "src/events",
      eventsTopicPrefix: "order.",
      eventsLimit: 40,
      eventsHideTests: false,
    });
    const decoded = parseRecipe(serializeRecipe(recipe));
    expect(decoded).toEqual(recipe);
    expect(decoded.eventsBrokers).toEqual(["kafka", "nats"]);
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

describe("URL 协议：10 个平级视图与 3 个工作台", () => {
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

  it("10 个视图都能解析、落到正确工作台，且往返不改写 v=", () => {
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

  it("平级视图夹带其它参数时视图与工作台都不受影响", () => {
    const cases: Array<[string, string, string]> = [
      ["#hide_tests=1&v=dsm&dsm_granularity=file", "dsm", "dependencies"],
      ["#v=contracts&protocols=http&contract_limit=40", "contracts", "dependencies"],
      ["#v=data_model&data_query=orders", "data_model", "dependencies"],
      ["#v=events&event_query=order&event_channel=event%3Akafka%3Aorders", "events", "dependencies"],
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

  it("工作台 ID、boundaries、未知 v= 与已下线的旧形态回退默认架构", () => {
    for (const hash of [
      "#v=dependencies", "#v=domains", "#v=reflexion", "#v=path", "#v=unknown", "#v=boundaries", "",
    ]) {
      const parsed = parseRecipe(hash);
      expect(isViewKind(parsed.view)).toBe(true);
      expect(parsed.view).toBe("architecture");
      expect(categoryOfView(parsed.view)).toBe("dependencies");
    }
  });
});
