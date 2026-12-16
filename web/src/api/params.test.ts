import { describe, expect, it } from "vitest";
import {
  archParams,
  butterflyParams,
  contractParams,
  dataModelParams,
  domainParams,
  dsmParams,
  flowParams,
} from "./params";
import { defaultRecipe } from "../state/recipe";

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

  it("业务流程参数保留独立默认值：ICFG 预算 + 串联前端 + 纯工具开关", () => {
    const recipe = defaultRecipe();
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
    expect(domainParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: false,
      relations: ["has_field", "implements", "inherits", "references"],
      scope: null,
      limit: 36,
      hide_isolated: true,
      hide_scaffolding: true,
      include_signature_refs: false,
    });
    recipe.includeSignatureRefs = true;
    expect(domainParams(recipe).include_signature_refs).toBe(true);
    // 旧业务域 L3 参数已移除：domainParams 不再透传 domain_id，仅保留目录兜底 scope。
    recipe.domainScope = "crates/karta-core";
    expect(domainParams(recipe).scope).toBe("crates/karta-core");
    expect("domain_id" in domainParams(recipe)).toBe(false);
  });

  it("契约视图只传两条跨端边，协议/健康态空数组表示全部", () => {
    const recipe = defaultRecipe();
    expect(contractParams(recipe)).toEqual({
      hide_tests: true,
      extracted_only: false,
      relations: ["calls_endpoint", "handled_by"],
      protocols: [],
      health: [],
      scope: null,
      path_prefix: null,
      limit: 100,
    });
  });

  it("契约筛选、作用域、路径前缀、预算与降噪开关完整投影", () => {
    const recipe = defaultRecipe();
    recipe.filters = {
      hide_tests: true,
      extracted_only: true,
      relations: ["imports"],
    };
    recipe.contractHideTests = false;
    recipe.contractProtocols = ["mcp", "http"];
    recipe.contractHealth = ["dangling_client", "orphan_server"];
    recipe.contractScope = "crates/karta-viz-server";
    recipe.contractPathPrefix = "/api/";
    recipe.contractLimit = 40;
    expect(contractParams(recipe)).toEqual({
      hide_tests: false,
      extracted_only: true,
      relations: ["calls_endpoint", "handled_by"],
      protocols: ["mcp", "http"],
      health: ["dangling_client", "orphan_server"],
      scope: "crates/karta-viz-server",
      path_prefix: "/api/",
      limit: 40,
    });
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

  it("数据模型筛选、焦点、跳数与预算完整投影", () => {
    const recipe = defaultRecipe();
    recipe.dataMode = "erd";
    recipe.dataFocusTable = "table:orders";
    recipe.dataScope = "crates/orders";
    recipe.dataSharedWritesOnly = true;
    recipe.dataErdHops = 2;
    recipe.dataLimit = 40;
    recipe.dataHideTests = false;
    expect(dataModelParams(recipe)).toEqual({
      hide_tests: false,
      extracted_only: false,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "erd",
      focus_table: "table:orders",
      scope: "crates/orders",
      shared_writes_only: true,
      erd_hops: 2,
      limit: 40,
    });
  });
});
