import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  ArchDraft,
  ArchDraftParams,
  ContractParams,
  ContractsView,
  DataModelParams,
  DataModelView,
  FlowParams,
} from "./types";
import { emptyBusinessFlowView } from "./flowFixture";
import {
  HttpBridgeClient,
  archDraftOptions,
  archOptions,
  contractOptions,
  contractQuery,
  dataModelOptions,
  dataModelQuery,
  dsmOptions,
  exportQuery,
} from "./client";

const view: ContractsView = {
  summary: {
    total_endpoints: 0,
    connected_count: 0,
    dangling_client_count: 0,
    orphan_server_count: 0,
  },
  client_groups: [],
  server_groups: [],
  groups: [],
  group_edges: [],
  endpoints: [],
  parties: [],
  edges: [],
  truncated: false,
  total_count: 0,
};

function params(overrides: Partial<ContractParams> = {}): ContractParams {
  return {
    hide_tests: false,
    extracted_only: true,
    relations: ["calls_endpoint", "handled_by"],
    protocols: ["http", "mcp"],
    health: ["connected", "dangling_client"],
    scope: "crates/karta-viz-server",
    path_prefix: "/api/",
    group_by: "path",
    signal: null,
    group: null,
    limit: 40,
    ...overrides,
  };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("HttpBridgeClient.symbolTree", () => {
  it("根目录不传 path，目录与文件路径按同一接口透传", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify({ path: null, entries: [] }), { status: 200 });
    });
    const client = new HttpBridgeClient();
    await client.symbolTree(null);
    await client.symbolTree("crates/karta-model/src/graph.rs");
    const root = new URL(urls[0]!, "http://localhost");
    const file = new URL(urls[1]!, "http://localhost");
    expect(root.pathname).toBe("/api/symbol-tree");
    expect(root.searchParams.has("path")).toBe(false);
    expect(file.pathname).toBe("/api/symbol-tree");
    expect(file.searchParams.get("path")).toBe("crates/karta-model/src/graph.rs");
  });
});

describe("HttpBridgeClient.contracts", () => {
  it("查询串与 Bridge /api/view/contracts 口径一致", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(view), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    const client = new HttpBridgeClient();
    await expect(client.contracts(params({ group: "contract-group:http:/api", signal: "read_write" }))).resolves.toEqual(view);
    expect(urls).toHaveLength(1);

    const url = new URL(urls[0]!, "http://localhost");
    expect(url.pathname).toBe("/api/view/contracts");
    expect(url.searchParams.get("protocols")).toBe("http,mcp");
    expect(url.searchParams.get("health")).toBe("connected,dangling_client");
    expect(url.searchParams.get("scope")).toBe("crates/karta-viz-server");
    expect(url.searchParams.get("path_prefix")).toBe("/api/");
    expect(url.searchParams.get("group_by")).toBe("path");
    expect(url.searchParams.get("signal")).toBe("read_write");
    expect(url.searchParams.get("group")).toBe("contract-group:http:/api");
    expect(url.searchParams.get("limit")).toBe("40");
    expect(url.searchParams.get("hide_tests")).toBe("false");
    expect(url.searchParams.get("extracted_only")).toBe("true");
    expect(url.searchParams.get("relations")).toBe("calls_endpoint,handled_by");
  });

  it("空协议/健康态与空 scope 不写进 URL，limit 默认仍显式传递", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(view), { status: 200 });
    });
    const client = new HttpBridgeClient();
    await client.contracts(params({
      protocols: [],
      health: [],
      scope: null,
      path_prefix: null,
      limit: 100,
    }));
    const url = new URL(urls[0]!, "http://localhost");
    expect(url.searchParams.has("protocols")).toBe(false);
    expect(url.searchParams.has("health")).toBe(false);
    expect(url.searchParams.has("scope")).toBe(false);
    expect(url.searchParams.has("path_prefix")).toBe(false);
    expect(url.searchParams.has("group")).toBe(false);
    expect(url.searchParams.get("limit")).toBe("100");
  });
});

describe("WASM ContractOptions 口径", () => {
  it("组装 core ContractOptions 的 filters/protocols/health/scope/path_prefix/group_by/signal/group/limit", () => {
    const source = params();
    expect(contractOptions(source)).toEqual({
      filters: {
        hide_tests: false,
        extracted_only: true,
        relations: ["calls_endpoint", "handled_by"],
      },
      protocols: ["http", "mcp"],
      health: ["connected", "dangling_client"],
      scope: "crates/karta-viz-server",
      path_prefix: "/api/",
      group_by: "path",
      signal: null,
      group: null,
      limit: 40,
    });
  });

  it("不把协议/健康态数组共享给引擎，也不混入 Bridge 专用扁平字段", () => {
    const source = params();
    const options = contractOptions(source);
    options.protocols.push("rpc");
    options.health.push("orphan_server");
    expect(source.protocols).toEqual(["http", "mcp"]);
    expect(source.health).toEqual(["connected", "dangling_client"]);
    expect(Object.keys(options).sort()).toEqual([
      "filters",
      "group",
      "group_by",
      "health",
      "limit",
      "path_prefix",
      "protocols",
      "scope",
      "signal",
    ]);
  });

  it("Bridge 扁平查询与 WASM 嵌套 options 来自同一份参数", () => {
    const source = params({ protocols: [], health: [], scope: null, path_prefix: null });
    const query = contractQuery(source);
    expect(query.protocols).toEqual([]);
    expect(query.health).toEqual([]);
    expect(query.scope).toBeNull();
    expect(query.path_prefix).toBeNull();
    expect(query.limit).toBe(40);
    expect(contractOptions(source).filters).toEqual({
      hide_tests: source.hide_tests,
      extracted_only: source.extracted_only,
      relations: source.relations,
    });
  });
});

describe("HttpBridgeClient.dataModel", () => {
  function dataParams(overrides: Partial<DataModelParams> = {}): DataModelParams {
    return {
      hide_tests: true,
      extracted_only: false,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "erd",
      focus_table: "table:orders",
      scope: "crates/orders",
      shared_writes_only: true,
      erd_hops: 2,
      limit: 80,
      ...overrides,
    };
  }

  function dataView(): DataModelView {
    return {
      mode: "ownership",
      erd_hops: 1,
      summary: {
        total_tables: 1,
        shared_write_count: 1,
        implicit_count: 0,
        single_owner_count: 0,
        read_only_count: 0,
        foreign_key_count: 0,
      },
      containers: [],
      tables: [],
      parties: [],
      edges: [],
      truncated: false,
      total_count: 1,
      hints: [],
    };
  }

  it("查询串与 Bridge /api/view/data 口径一致，返回正式 DataModelView", async () => {
    const urls: string[] = [];
    const payload = dataView();
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(payload), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    const client = new HttpBridgeClient();
    await expect(client.dataModel(dataParams())).resolves.toEqual(payload);
    const url = new URL(urls[0]!, "http://localhost");
    expect(url.pathname).toBe("/api/view/data");
    expect(url.searchParams.get("mode")).toBe("erd");
    expect(url.searchParams.get("focus_table")).toBe("table:orders");
    expect(url.searchParams.get("scope")).toBe("crates/orders");
    expect(url.searchParams.get("shared_writes_only")).toBe("true");
    expect(url.searchParams.get("erd_hops")).toBe("2");
    expect(url.searchParams.get("limit")).toBe("80");
    expect(url.searchParams.get("hide_tests")).toBe("true");
    expect(url.searchParams.get("extracted_only")).toBe("false");
    expect(url.searchParams.get("relations")).toBe(
      "reads_table,writes_table,foreign_key",
    );
  });

  it("默认口径（ownership / 无焦点 / 无 scope / 不只看共写）不写入空参数", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(dataView()), { status: 200 });
    });
    const client = new HttpBridgeClient();
    await client.dataModel(dataParams({
      mode: "ownership",
      focus_table: null,
      scope: null,
      shared_writes_only: false,
      erd_hops: 1,
      limit: 80,
    }));
    const url = new URL(urls[0]!, "http://localhost");
    expect(url.searchParams.get("mode")).toBe("ownership");
    expect(url.searchParams.has("focus_table")).toBe(false);
    expect(url.searchParams.has("scope")).toBe(false);
    expect(url.searchParams.get("shared_writes_only")).toBe("false");
    expect(url.searchParams.get("erd_hops")).toBe("1");
    expect(url.searchParams.get("limit")).toBe("80");
  });
});

describe("WASM DataModelOptions 口径", () => {
  it("组装 core DataModelOptions 的 filters/mode/focus_table/scope/shared_writes_only/erd_hops/limit", () => {
    const source: DataModelParams = {
      hide_tests: true,
      extracted_only: true,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "ownership",
      focus_table: null,
      scope: "web",
      shared_writes_only: false,
      erd_hops: 1,
      limit: 60,
    };
    expect(dataModelOptions(source)).toEqual({
      filters: {
        hide_tests: true,
        extracted_only: true,
        relations: ["reads_table", "writes_table", "foreign_key"],
      },
      mode: "ownership",
      focus_table: null,
      scope: "web",
      shared_writes_only: false,
      erd_hops: 1,
      limit: 60,
    });
  });

  it("不把关系数组共享给引擎，也不混入 Bridge 专用扁平字段", () => {
    const source: DataModelParams = {
      hide_tests: false,
      extracted_only: false,
      relations: ["reads_table"],
      mode: "erd",
      focus_table: "table:orders",
      scope: null,
      shared_writes_only: true,
      erd_hops: 2,
      limit: 10,
    };
    const options = dataModelOptions(source);
    options.filters.relations.push("foreign_key");
    options.scope = "changed";
    expect(source.relations).toEqual(["reads_table"]);
    expect(source.scope).toBeNull();
    expect(Object.keys(options).sort()).toEqual([
      "erd_hops",
      "filters",
      "focus_table",
      "limit",
      "mode",
      "scope",
      "shared_writes_only",
    ]);
  });

  it("Bridge 扁平查询与 WASM 嵌套 options 来自同一份参数", () => {
    const source: DataModelParams = {
      hide_tests: true,
      extracted_only: false,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "erd",
      focus_table: "table:orders",
      scope: null,
      shared_writes_only: false,
      erd_hops: 2,
      limit: 80,
    };
    const query = dataModelQuery(source);
    const options = dataModelOptions(source);
    expect(query.mode).toBe(options.mode);
    expect(query.focus_table).toBe(options.focus_table);
    expect(query.scope).toBeNull();
    expect(query.shared_writes_only).toBe(false);
    expect(query.erd_hops).toBe(2);
    expect(query.limit).toBe(80);
    expect(options.filters).toEqual({
      hide_tests: source.hide_tests,
      extracted_only: source.extracted_only,
      relations: source.relations,
    });
  });

  it("WASM 侧调用真实的 data_model 导出，参数结构与 core DataModelOptions 一致", () => {
    // 引擎调用搬到 `workers/wasmProjection.ts`（见 `workers/wasmProjection.test.ts`）；
    // 这里只锁定主线程组装出的 options 结构与字段顺序。
    const source: DataModelParams = {
      hide_tests: true,
      extracted_only: false,
      relations: ["reads_table", "writes_table", "foreign_key"],
      mode: "erd",
      focus_table: "table:ghosts",
      scope: null,
      shared_writes_only: false,
      erd_hops: 2,
      limit: 40,
    };
    expect(Object.keys(dataModelOptions(source)).sort()).toEqual([
      "erd_hops",
      "filters",
      "focus_table",
      "limit",
      "mode",
      "scope",
      "shared_writes_only",
    ]);
    expect(JSON.parse(JSON.stringify(dataModelOptions(source)))).toEqual(dataModelOptions(source));
  });
});
describe("导出查询串", () => {
  it("Bridge 查询串只带非空参数，视图/格式始终显式", () => {
    const query = exportQuery({
      view: "events",
      format: "d2",
      focus: null,
      to: null,
      scope: "crates/orders",
      mode: null,
      reduce: false,
      expand: [],
      topic_prefix: "order.",
      depth: 4,
    });
    expect(query.view).toBe("events");
    expect(query.format).toBe("d2");
    expect(query.scope).toBe("crates/orders");
    expect(query.topic_prefix).toBe("order.");
    expect(query.focus).toBeNull();
    expect(query.depth).toBe(4);
  });
});

describe("架构/DSM 的新参数贯通", () => {
  it("HttpBridgeClient 透传 scope 与「全部不截断」的 limit=0", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify({ items: [], cells: [], cycle_blocks: [], truncated: false, total_items: 0 }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });
    const client = new HttpBridgeClient();
    const filters = { hide_tests: false, extracted_only: false, relations: ["calls" as const] };

    await client.arch({
      ...filters,
      expanded: ["src"],
      reduce: true,
      expand_cross: false,
      scope: "src/api",
    });
    const arch = new URL(urls[0]!, "http://127.0.0.1");
    expect(arch.pathname).toBe("/api/view/arch");
    expect(arch.searchParams.get("scope")).toBe("src/api");

    await client.dsm({ ...filters, granularity: "directory", scope: "src/api", limit: 0 });
    const dsm = new URL(urls[1]!, "http://127.0.0.1");
    expect(dsm.pathname).toBe("/api/view/dsm");
    expect(dsm.searchParams.get("granularity")).toBe("directory");
    expect(dsm.searchParams.get("scope")).toBe("src/api");
    // `0` 是有效值，不能被当成空串丢掉。
    expect(dsm.searchParams.get("limit")).toBe("0");
  });

  it("WASM 选项 JSON 逐字段对齐 core ArchOptions/DsmOptions", () => {
    const filters = { hide_tests: true, extracted_only: false, relations: ["calls" as const] };
    const arch = archOptions({
      ...filters,
      expanded: ["src", "src/api"],
      reduce: false,
      expand_cross: true,
      scope: null,
    });
    expect(Object.keys(arch).sort()).toEqual([
      "expand_cross_edges",
      "expanded_containers",
      "filters",
      "inline_samples",
      "reduce",
      "scope",
      "tree_mode",
    ]);
    expect(arch.scope).toBeNull();
    expect(arch.tree_mode).toBe("physical");
    expect(arch.inline_samples).toBe(false);

    const dsm = dsmOptions({ ...filters, granularity: "file", scope: "src/api", limit: 0 });
    expect(Object.keys(dsm).sort()).toEqual([
      "filters",
      "granularity",
      "indirect",
      "limit",
      "scope",
      "sequencing",
    ]);
    expect(dsm.limit).toBe(0);
    expect(dsm.granularity).toBe("file");
    expect(dsm.scope).toBe("src/api");
    expect(dsm.sequencing).toBe("component_partition");
    expect(dsm.indirect).toBe(false);
  });
});

describe("HttpBridgeClient.contributing：v1 证据树查询串", () => {
  it("src/dst/limit/scope/tree_mode/edge_ids 与可选过滤位一起发出", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify({
        src: "group:core",
        dst: "group:web",
        total: 0,
        truncated: false,
        links: [],
        packages: [],
      }), { status: 200, headers: { "content-type": "application/json" } });
    });

    const client = new HttpBridgeClient();
    await client.contributing("group:core", "group:web", {
      limit: 300,
      scope: "crates",
      tree_mode: "logical_domain",
      edge_ids: [7, 8],
      filters: {
        hide_tests: true,
        extracted_only: true,
        relations: ["calls"],
        include_type_only: true,
        include_build_dev: false,
        min_provenance: "contract_anchored",
      },
    });

    const url = new URL(urls[0]!, "http://localhost");
    expect(url.pathname).toBe("/api/view/contributing");
    expect(url.searchParams.get("src")).toBe("group:core");
    expect(url.searchParams.get("dst")).toBe("group:web");
    expect(url.searchParams.get("limit")).toBe("300");
    expect(url.searchParams.get("scope")).toBe("crates");
    expect(url.searchParams.get("tree_mode")).toBe("logical_domain");
    expect(url.searchParams.get("edge_ids")).toBe("7,8");
    expect(url.searchParams.get("include_type_only")).toBe("true");
    expect(url.searchParams.get("include_build_dev")).toBe("false");
    expect(url.searchParams.get("min_provenance")).toBe("contract_anchored");
    expect(url.searchParams.get("extracted_only")).toBe("true");
    vi.unstubAllGlobals();
  });

  it("缺省参数：limit=100、physical、不带 scope/edge_ids", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify({
        src: "a", dst: "b", total: 0, truncated: false, links: [], packages: [],
      }), { status: 200, headers: { "content-type": "application/json" } });
    });
    const client = new HttpBridgeClient();
    await client.contributing("a", "b");
    const url = new URL(urls[0]!, "http://localhost");
    expect(url.searchParams.get("limit")).toBe("100");
    expect(url.searchParams.get("tree_mode")).toBe("physical");
    expect(url.searchParams.has("scope")).toBe(false);
    expect(url.searchParams.has("edge_ids")).toBe(false);
    vi.unstubAllGlobals();
  });
});

/** Phase 2 文件级域接口的 Bridge 契约：URL 口径、If-Match 强 ETag 与错误如实冒泡。 */
describe("HttpBridgeClient 域治理与 arch spec 写回", () => {
  const filters = { hide_tests: true, extracted_only: false, relations: ["calls" as const] };

  function stubFetch(requests: Array<{ url: string; init: RequestInit | undefined }>, body: unknown, status = 200) {
    vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
      requests.push({ url: String(input), init });
      return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
    });
  }

  it("domains/alignment 走 GET 只读视图端点，过滤参数原样进查询串", async () => {
    const requests: Array<{ url: string; init: RequestInit | undefined }> = [];
    stubFetch(requests, { domains: [], dock: [], edges: [], audit_queue: [], metrics: {}, warnings: [], truncated: false });
    const client = new HttpBridgeClient();
    await client.domains(filters);
    await client.alignment(filters);
    expect(requests.map((request) => new URL(request.url, "http://localhost").pathname)).toEqual([
      "/api/view/domains",
      "/api/view/alignment",
    ]);
    for (const request of requests) {
      expect(request.init?.method).toBeUndefined();
      const query = new URL(request.url, "http://localhost").searchParams;
      expect(query.get("hide_tests")).toBe("true");
      expect(query.get("relations")).toBe("calls");
      expect(query.has("scope")).toBe(false);
    }
    await client.alignment({ ...filters, scope: "web/src" });
    const scoped = new URL(requests[2]!.url, "http://localhost").searchParams;
    expect(scoped.get("scope")).toBe("web/src");
    expect(scoped.get("hide_tests")).toBe("true");
  });

  it("archSpec / preview-diff 只用 GET/POST，预览不改盘", async () => {
    const requests: Array<{ url: string; init: RequestInit | undefined }> = [];
    stubFetch(requests, { diff: "", next_toml: "", sha256: "abc" });
    const client = new HttpBridgeClient();
    await client.archSpec();
    await client.previewArchDiff([{ file: "src/a.rs", target: "order" }]);
    expect(requests.map((request) => new URL(request.url, "http://localhost").pathname)).toEqual([
      "/api/arch/spec",
      "/api/arch/spec/preview-diff",
    ]);
    expect(requests[0]!.init).toBeUndefined();
    expect(requests[1]!.init?.method).toBe("POST");
    expect(requests[1]!.init?.body).toBe(JSON.stringify({ assignments: [{ file: "src/a.rs", target: "order" }] }));
  });

  it("PUT 带强 ETag：去引号、去 W/ 前缀后重新包一层双引号", async () => {
    const requests: Array<{ url: string; init: RequestInit | undefined }> = [];
    stubFetch(requests, { sha256: "next", bytes: 10, spec: {} });
    const client = new HttpBridgeClient();
    await client.applyArchSpec([{ file: "src/a.rs", target: "billing", locked: true }], 'W/"deadbeef"');
    const [request] = requests;
    expect(request!.init?.method).toBe("PUT");
    const headers = request!.init?.headers as Record<string, string>;
    expect(headers["If-Match"]).toBe('"deadbeef"');
    expect(headers["Content-Type"]).toBe("application/json");
    expect(request!.init?.body).toBe(JSON.stringify({
      assignments: [{ file: "src/a.rs", target: "billing", locked: true }],
    }));
  });

  it("412/428 不吞掉：服务端文案原样冒泡给 UI", async () => {
    const bodies: Array<[number, string]> = [
      [412, JSON.stringify({ error: { message: "Precondition Failed: sha256 不匹配" } })],
      [428, "Precondition Required: 缺少 If-Match 头"],
      [403, JSON.stringify({ error: { message: "Forbidden: 需要以 karta viz --allow-write 启动" } })],
    ];
    const client = new HttpBridgeClient();
    for (const [status, body] of bodies) {
      vi.stubGlobal("fetch", async () => new Response(body, { status }));
      await expect(client.applyArchSpec([], '"stale"')).rejects.toThrow(
        status === 428 ? /缺少 If-Match/ : status === 412 ? /sha256 不匹配/ : /--allow-write/,
      );
    }
  });

  it("Bridge 不提供局部 ACL Push：明确拒绝而不是伪造一份视图", async () => {
    const client = new HttpBridgeClient();
    await expect(client.recomputeDomainIncremental([], filters)).rejects.toThrow(/仅在 WASM Graph Worker/);
  });

  it("archDraft 走只读 GET /api/arch/draft：只带 hide_tests 与显式预算，返回同形状草案", async () => {
    const requests: Array<{ url: string; init: RequestInit | undefined }> = [];
    const draft: ArchDraft = {
      content: "version = 2\nmode = \"allowlist\"\n\n[domains.order]\nlabel = \"订单\"\n",
      modules: 1,
      format: "toml",
    };
    stubFetch(requests, draft);
    const client = new HttpBridgeClient();
    const params: ArchDraftParams = { hide_tests: true };
    await expect(client.archDraft(params)).resolves.toEqual(draft);
    await client.archDraft({ hide_tests: false, max_modules: 12, max_rules: 80 });
    expect(requests.map((request) => new URL(request.url, "http://localhost").pathname)).toEqual([
      "/api/arch/draft",
      "/api/arch/draft",
    ]);
    expect(requests[0]!.init?.method).toBeUndefined();
    const first = new URL(requests[0]!.url, "http://localhost").searchParams;
    expect(first.get("hide_tests")).toBe("true");
    // 未显式给出的预算不进查询串：缺省值由后端 `ArchInitOptions::default()` 决定。
    expect(first.has("max_modules")).toBe(false);
    expect(first.has("max_rules")).toBe(false);
    expect([...first.keys()].sort()).toEqual(["hide_tests"]);
    const second = new URL(requests[1]!.url, "http://localhost").searchParams;
    expect(second.get("hide_tests")).toBe("false");
    expect(second.get("max_modules")).toBe("12");
    expect(second.get("max_rules")).toBe("80");
    // 查询串口径与 WASM options JSON 同源。
    expect(archDraftOptions(params)).toEqual({ hide_tests: true });
    expect(archDraftOptions({ hide_tests: false, max_modules: 12, max_rules: 80 })).toEqual({
      hide_tests: false,
      max_modules: 12,
      max_rules: 80,
    });
  });
});

describe("HttpBridgeClient.flow：统一业务流程口径", () => {
  it("查询串带 entry / include_callers / show_pure / 预算与共享过滤位", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(emptyBusinessFlowView()), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });
    const client = new HttpBridgeClient();
    const params: FlowParams = {
      hide_tests: true,
      extracted_only: false,
      relations: ["calls"],
      entry: "endpoint:http:GET:/api/users/{param}",
      max_depth: 6,
      max_nodes: 180,
      include_callers: false,
      show_pure: true,
    };
    await expect(client.flow(params)).resolves.toEqual(emptyBusinessFlowView());
    const url = new URL(urls[0]!, "http://localhost");
    expect(url.pathname).toBe("/api/view/flow");
    expect(url.searchParams.get("entry")).toBe("endpoint:http:GET:/api/users/{param}");
    expect(url.searchParams.get("include_callers")).toBe("false");
    expect(url.searchParams.get("show_pure")).toBe("true");
    expect(url.searchParams.get("max_depth")).toBe("6");
    expect(url.searchParams.get("max_nodes")).toBe("180");
    expect(url.searchParams.get("hide_tests")).toBe("true");
    expect(url.searchParams.get("relations")).toBe("calls");
    // 旧口径字段不再出现在 URL 里。
    expect(url.searchParams.get("granularity")).toBeNull();
    expect(url.searchParams.get("max_steps")).toBeNull();
    expect(url.searchParams.get("collapse_same_lane")).toBeNull();
  });

  it("入口为空时不写 entry（交给 Bridge 返回置顶候选）", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify(emptyBusinessFlowView()), { status: 200 });
    });
    const client = new HttpBridgeClient();
    await client.flow({
      hide_tests: true,
      extracted_only: false,
      relations: ["calls"],
      entry: null,
      max_depth: 6,
      max_nodes: 180,
      include_callers: true,
      show_pure: false,
    });
    const url = new URL(urls[0]!, "http://localhost");
    expect(url.searchParams.get("entry")).toBeNull();
    expect(url.searchParams.get("include_callers")).toBe("true");
    expect(url.searchParams.get("show_pure")).toBe("false");
  });

  it("批量快照使用同一 Bridge 契约 POST entries", async () => {
    const requests: { url: string; init: RequestInit | undefined }[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
      requests.push({ url: String(input), init });
      return new Response(JSON.stringify({ schema: 1, views: {} }), { status: 200 });
    });
    const client = new HttpBridgeClient();
    await expect(client.flowBatchSnapshots(["endpoint:http:GET:/api/users/{param}"]))
      .resolves.toEqual({ schema: 1, views: {} });
    expect(requests[0]!.url).toBe("/api/view/flow/batch-snapshots");
    expect(requests[0]!.init?.method).toBe("POST");
    expect(requests[0]!.init?.body).toBe(JSON.stringify({
      entries: ["endpoint:http:GET:/api/users/{param}"],
    }));
  });
});

describe("HttpBridgeClient.gitDiff 基线", () => {
  it("未暂存沿用无参端点；相对 HEAD 与 commit 区间显式写 baseline/base/head", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      urls.push(String(input));
      return new Response(JSON.stringify({ files: ["a.rs"], available: true }), { status: 200 });
    });
    const client = new HttpBridgeClient();
    await client.gitDiff();
    await client.gitDiff({ baseline: "head" });
    await client.gitDiff({ baseline: "range", base: "HEAD~2", head: "HEAD" });
    expect(urls).toEqual([
      "/api/git-diff",
      "/api/git-diff?baseline=head",
      "/api/git-diff?baseline=range&base=HEAD%7E2&head=HEAD",
    ]);
  });
});
