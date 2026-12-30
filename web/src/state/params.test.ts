import { describe, expect, it } from "vitest";
import {
  archParams,
  butterflyParams,
  contractParams,
  dataModelParams,
  dsmParams,
  eventsParams,
  flowParams,
} from "./params";
import { defaultRecipe } from "./recipe";

describe("DataClient 参数投影", () => {
  it("过滤器、展开容器和约简变更完整传给架构客户端", () => {
    const recipe = defaultRecipe();
    recipe.filters = {
      hide_tests: true,
      extracted_only: true,
      relations: ["imports", "calls"],
    };
    recipe.expanded = ["crates/core"];
    recipe.reduce = true;
    recipe.expandCross = true;
    recipe.archScope = "src";
    expect(archParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: true,
      relations: ["imports", "calls"],
      expanded: ["crates/core"],
      reduce: true,
      expand_cross: true,
      scope: "src",
      tree_mode: "physical",
      inline_samples: false,
    });
  });

  it("DSM 参数透传粒度、作用域、排序与「全部不截断」的 limit=0", () => {
    const recipe = defaultRecipe();
    expect(dsmParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: false,
      relations: recipe.filters.relations,
      granularity: "group",
      scope: null,
      limit: 0,
      sequencing: "component_partition",
      indirect: false,
    });
    recipe.dsmGranularity = "package";
    recipe.dsmScope = "src/api";
    recipe.dsmLimit = 500;
    expect(dsmParams(recipe)).toMatchObject({
      granularity: "package",
      scope: "src/api",
      limit: 500,
    });
  });

  it("蝴蝶流默认保留完整关系集合，避免枢纽候选与邻域口径脱节", () => {
    const recipe = defaultRecipe();
    expect(butterflyParams(recipe).relations).toEqual([...recipe.filters.relations]);
    expect(butterflyParams(recipe).relations).toContain("references");
    expect(butterflyParams(recipe).relations).not.toEqual(["calls"]);
  });

  it("蝴蝶流传递焦点、深度、关系与类型镜头", () => {
    const recipe = defaultRecipe();
    recipe.focus = "src/lib.rs::run";
    recipe.hopsIn = 2;
    recipe.hopsOut = 3;
    recipe.filters.relations = ["references"];
    expect(butterflyParams(recipe)).toMatchObject({
      target: "src/lib.rs::run",
      hops_in: 2,
      hops_out: 3,
      relations: ["references"],
      type_only: false,
    });
    recipe.typeOnly = true;
    expect(butterflyParams(recipe).relations).toEqual(["implements", "inherits", "references", "has_field"]);
    expect(butterflyParams(recipe).type_only).toBe(true);
  });

  it("业务流程参数保留独立默认值：ICFG 预算 + 串联前端 + 纯工具开关 + 仅 L3 带入口与展开函数", () => {
    const recipe = defaultRecipe();
    recipe.focus = "src/lib.rs::main";
    expect(flowParams(recipe).entry).toBeNull();
    recipe.flowLevel = "entry";
    recipe.focus = "src/lib.rs::main";
    expect(flowParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: false,
      relations: ["calls"],
      entry: "src/lib.rs::main",
      max_depth: 6,
      max_nodes: 180,
      include_callers: true,
      show_pure: false,
    });
    recipe.flowDepth = 3;
    recipe.flowNodes = 42;
    recipe.flowIncludeCallers = false;
    recipe.flowShowPure = true;
    recipe.flowHideTests = false;
    expect(flowParams(recipe)).toMatchObject({
      hide_tests: false,
      max_depth: 3,
      max_nodes: 42,
      include_callers: false,
      show_pure: true,
    });
    // 入口可以是端点（HTTP/RPC/MCP）或事件通道，参数层不做任何种类假设。
    recipe.focus = "endpoint:http:GET:/api/users/{param}";
    expect(flowParams(recipe).entry).toBe("endpoint:http:GET:/api/users/{param}");
    expect(flowParams(recipe).relations).toEqual(["calls"]);
    expect(flowParams(recipe, ["z::helper", "a::util"])).toMatchObject({
      expanded: ["a::util", "z::helper"],
    });
    expect(flowParams(recipe)).not.toHaveProperty("expanded");
  });

  it("契约视图只传两条跨端边，协议空数组表示全部，隐藏旧筛选固定关闭", () => {
    const recipe = defaultRecipe();
    expect(contractParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: false,
      relations: ["calls_endpoint", "handled_by"],
      protocols: [],
      health: [],
      scope: null,
      path_prefix: null,
      group_by: "route_file",
      signal: null,
      group: null,
      limit: 200,
    });
    const explicitFilters = contractParams({
      ...recipe,
      contractGroup: "contract-group:http:/api",
      contractProtocols: ["http", "mcp"],
      contractSignal: "overlap",
    });
    expect(explicitFilters).toMatchObject({
      protocols: ["http", "mcp"],
      signal: "overlap",
      group: null,
      scope: null,
      path_prefix: null,
      health: [],
    });
  });

  it("契约协议/信号/预算投影给后端，分组聚焦不裁剪后端目录请求", () => {
    const recipe = defaultRecipe();
    recipe.filters = {
      hide_tests: true,
      extracted_only: true,
      relations: ["imports"],
    };
    recipe.contractHideTests = false;
    recipe.contractProtocols = ["mcp", "http"];
    recipe.contractGroupBy = "path";
    recipe.contractSignal = "overlap";
    recipe.contractGroup = "contract-group:http:/api";
    recipe.contractLimit = 40;
    expect(contractParams(recipe)).toEqual({
      hide_tests: false,
      extracted_only: true,
      relations: ["calls_endpoint", "handled_by"],
      protocols: ["mcp", "http"],
      health: [],
      scope: null,
      path_prefix: null,
      group_by: "path",
      signal: "overlap",
      group: null,
      limit: 40,
    });
    // 聚焦分组只影响前端展示，后端请求与未聚焦分组完全一致。
    expect(contractParams(recipe)).toEqual(contractParams({ ...recipe, contractGroup: null }));
    // 返回副本：视图内修改不会污染 recipe。
    const projected = contractParams(recipe);
    projected.protocols.push("rpc");
    expect(recipe.contractProtocols).toEqual(["mcp", "http"]);
  });

  it("数据模型只传三条表关系边，默认 ownership/80 与共享过滤口径解耦", () => {
    const recipe = defaultRecipe();
    expect(dataModelParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: false,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "ownership",
      focus_table: null,
      scope: null,
      shared_writes_only: false,
      erd_hops: 1,
      limit: 80,
    });
    // 共享 filters.hide_tests 与 relations 不会污染数据模型口径。
    recipe.filters = { hide_tests: false, extracted_only: true, relations: ["imports"] };
    const params = dataModelParams(recipe);
    expect(params.hide_tests).toBe(true);
    expect(params.extracted_only).toBe(true);
    expect(params.relations).toEqual(["reads_table", "writes_table", "foreign_key"]);
    params.relations.push("calls");
    expect(recipe.filters.relations).toEqual(["imports"]);
  });

  it("数据模型筛选与预算完整投影：主批次固定完整目录且跳数恒为 1", () => {
    const recipe = defaultRecipe();
    recipe.dataDisplay = "table";
    recipe.dataFocusTable = "table:orders";
    recipe.dataScope = "crates/orders";
    recipe.dataSharedWritesOnly = true;
    recipe.dataLimit = 40;
    recipe.dataHideTests = false;
    expect(dataModelParams(recipe)).toEqual({
      hide_tests: false,
      extracted_only: false,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "ownership",
      focus_table: null,
      scope: "crates/orders",
      shared_writes_only: true,
      erd_hops: 1,
      limit: 40,
    });
  });

  it("纯前端目录搜索与事件选中字段不改变 core 请求参数", () => {
    const base = defaultRecipe();
    const dataBaseline = dataModelParams({ ...base, view: "data_model" });
    const dataChanged = dataModelParams({
      ...base,
      view: "data_model",
      dataSearch: "orders created_at",
      dataImplicitOnly: true,
      dataFocusTable: null,
    });
    expect(dataChanged).toEqual(dataBaseline);
    // UI 上与 dataSharedWritesOnly 互斥；即使状态同时出现，core 也只接收共写参数。
    expect(dataModelParams({
      ...base,
      dataImplicitOnly: true,
      dataSharedWritesOnly: true,
    }).shared_writes_only).toBe(true);
    // v2 主批次固定返回完整表目录，焦点只驱动前端 L3 切片（截断时再定向补拉）。
    expect(dataModelParams({ ...base, view: "data_model", dataDisplay: "table", dataFocusTable: "table:orders" }).focus_table)
      .toBeNull();

    const contractBaseline = contractParams(base);
    expect(contractParams({ ...base, contractSearch: "orders" })).toEqual(contractBaseline);
    expect(contractParams({ ...base, contractGroup: "contract-group:http:/api" }))
      .toEqual(contractBaseline);

    const eventBaseline = eventsParams(base);
    expect(eventsParams({
      ...base,
      eventsSearch: "order.created",
      eventChannel: "event:kafka:order.created",
    })).toEqual(eventBaseline);
  });
});
