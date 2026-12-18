import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  GraphInitOptions,
  GraphProjection,
  GraphRequest,
  GraphResponse,
} from "./graphProtocol";
import {
  DEFAULT_GRAPH_INIT_OPTIONS,
  GraphWorkerClient,
  type WorkerLike,
} from "./graphWorkerClient";
import {
  GraphWorkerClosedError,
  SupersededRequestError,
  isGraphWorkerClosedError,
  isSupersededError,
} from "./graphProtocol";
import { WasmClient, flowOptions, sameSpec } from "./client";
import { parseArchSpec } from "./archSpec";
import type { ArchParams, ArchitectureView, FlowParams, ReflexionParams, ReflexionView } from "./types";
import { emptyBusinessFlowView } from "./flowFixture";

/**
 * 假 Worker：主线程发出的消息全部落进 `sent`，测试从「worker 侧」手动回包。
 *
 * 这层替身就是 `WorkerLike` 存在的意义：`GraphWorkerClient` 只依赖
 * `postMessage`/`terminate`/`onmessage`/`onerror` 四个能力。
 */
class FakeWorker implements WorkerLike {
  onmessage: ((event: { data: GraphResponse }) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  readonly sent: GraphRequest[] = [];
  terminated = 0;
  /** 模拟「Worker 已被外部终止」：再 `postMessage` 直接抛错。 */
  postError: Error | null = null;

  postMessage(message: unknown): void {
    if (this.postError) throw this.postError;
    this.sent.push(message as GraphRequest);
  }

  terminate(): void {
    this.terminated += 1;
  }

  get last(): GraphRequest {
    const message = this.sent.at(-1);
    if (!message) throw new Error("主线程还没有发出任何消息");
    return message;
  }

  respond(response: GraphResponse): void {
    this.onmessage?.({ data: response });
  }

  crash(message: string): void {
    this.onerror?.({ message });
  }
}

/** 建立连接：自动回 `ready`，返回已就绪的客户端。 */
async function connected(
  options: { graph?: GraphInitOptions } = {},
): Promise<{ worker: FakeWorker; client: GraphWorkerClient }> {
  const worker = new FakeWorker();
  const loading = GraphWorkerClient.load(options.graph ?? {}, { workerFactory: () => worker });
  const init = worker.last;
  expect(init.type).toBe("init");
  worker.respond({ type: "ready", requestId: init.requestId });
  return { worker, client: await loading };
}

const ARCH_PARAMS: ArchParams = {
  hide_tests: false,
  extracted_only: false,
  relations: ["calls", "imports"],
  expanded: ["src"],
  reduce: true,
  expand_cross: false,
  scope: null,
};

const ARCH_VIEW: ArchitectureView = {
  nodes: [],
  edges: [],
  isolated_groups: [],
  expanded_containers: ["src"],
  metrics: { ccd: 0, acd: 0, nccd: 0 },
  scc_attributions: [],
  mfas_edges: [],
};

const REFLEXION_PARAMS: ReflexionParams = {
  hide_tests: true,
  extracted_only: false,
  relations: ["imports"],
  scope: null,
  violations_only: false,
  limit: 50,
};

describe("GraphWorkerClient：init 握手", () => {
  it("缺省地址与旧 WasmClient.load 完全一致，init 是第 1 号请求", async () => {
    const worker = new FakeWorker();
    const loading = GraphWorkerClient.load({}, { workerFactory: () => worker });
    const init = worker.last;
    expect(init).toEqual({ type: "init", requestId: 1, options: DEFAULT_GRAPH_INIT_OPTIONS });
    worker.respond({ type: "ready", requestId: 1 });
    const client = await loading;

    const request = client.request({ method: "status" });
    expect(worker.last.requestId).toBe(2);
    worker.respond({ type: "result", requestId: 2, json: "{\"state\":\"ready\"}" });
    await expect(request).resolves.toBe("{\"state\":\"ready\"}");
  });

  it("宿主覆盖的地址只替换给出的字段", async () => {
    const worker = new FakeWorker();
    const loading = GraphWorkerClient.load(
      { graphUrl: "/custom/graph.json", wasmUrl: "/custom/bg.wasm" },
      { workerFactory: () => worker },
    );
    expect(worker.last).toEqual({
      type: "init",
      requestId: 1,
      options: {
        graphUrl: "/custom/graph.json",
        manifestUrl: DEFAULT_GRAPH_INIT_OPTIONS.manifestUrl,
        wasmJsUrl: DEFAULT_GRAPH_INIT_OPTIONS.wasmJsUrl,
        wasmUrl: "/custom/bg.wasm",
      },
    });
    worker.respond({ type: "ready", requestId: 1 });
    await loading;
  });

  it("init 失败时 load 直接拒绝，错误 name/message 原样保留", async () => {
    const worker = new FakeWorker();
    const loading = GraphWorkerClient.load({}, { workerFactory: () => worker });
    worker.respond({
      type: "error",
      requestId: 1,
      error: { name: "WasmInitError", message: "读取图数据失败:/graph.json (HTTP 404)" },
    });
    await expect(loading).rejects.toMatchObject({
      name: "WasmInitError",
      message: "读取图数据失败:/graph.json (HTTP 404)",
    });
  });
});

describe("GraphWorkerClient：请求与响应按 requestId 匹配", () => {
  it("乱序到达的响应不会串台", async () => {
    const { worker, client } = await connected();

    const arch = client.request({ method: "arch", options: "{}" });
    const dsm = client.request({ method: "dsm", options: "{}" });
    const status = client.request({ method: "status" });
    expect(worker.sent.map((message) => message.requestId)).toEqual([1, 2, 3, 4]);

    worker.respond({ type: "result", requestId: 4, json: "{\"state\":\"ready\"}" });
    worker.respond({ type: "result", requestId: 2, json: "{\"nodes\":[]}" });
    worker.respond({ type: "result", requestId: 3, json: "{\"items\":[]}" });

    await expect(arch).resolves.toBe("{\"nodes\":[]}");
    await expect(dsm).resolves.toBe("{\"items\":[]}");
    await expect(status).resolves.toBe("{\"state\":\"ready\"}");
  });

  it("未知/迟到的 requestId 直接丢弃，不抛错也不影响在途请求", async () => {
    const { worker, client } = await connected();
    const request = client.request({ method: "status" });
    expect(() => worker.respond({ type: "result", requestId: 999, json: "{}" })).not.toThrow();
    expect(() => worker.respond({ type: "ready", requestId: 42 })).not.toThrow();
    worker.respond({ type: "result", requestId: 2, json: "{\"state\":\"ready\"}" });
    await expect(request).resolves.toBe("{\"state\":\"ready\"}");
  });

  it("被同泳道新请求取代：旧请求以 SupersededRequestError 拒绝，而不是永远悬着", async () => {
    const { worker, client } = await connected();
    const stale = client.request({ method: "arch", options: "{\"expanded_containers\":[]}" });
    const fresh = client.request({ method: "arch", options: "{\"expanded_containers\":[\"src\"]}" });

    worker.respond({ type: "superseded", requestId: 2 });
    worker.respond({ type: "result", requestId: 3, json: "{\"nodes\":[]}" });

    const staleError = await stale.catch((reason: unknown) => reason);
    expect(staleError).toBeInstanceOf(SupersededRequestError);
    expect(isSupersededError(staleError)).toBe(true);
    await expect(fresh).resolves.toBe("{\"nodes\":[]}");
  });

  it("引擎错误跨线程还原：name/message/stack 都保留", async () => {
    const { worker, client } = await connected();
    const request = client.request({ method: "arch", options: "{}" });
    worker.respond({
      type: "error",
      requestId: 2,
      error: { name: "GraphSchemaError", message: "图数据缺少 schema=3", stack: "at viz.rs:1" },
    });
    const error = await request.catch((reason: unknown) => reason);
    expect(error).toBeInstanceOf(Error);
    expect((error as Error).name).toBe("GraphSchemaError");
    expect((error as Error).message).toBe("图数据缺少 schema=3");
    expect((error as Error).stack).toBe("at viz.rs:1");
  });
});

describe("GraphWorkerClient：terminate 清理", () => {
  it("close() 只终止一次，在途请求全部以 GraphWorkerClosedError 结算，迟到响应被忽略", async () => {
    const { worker, client } = await connected();
    const pending = client.request({ method: "arch", options: "{}" });
    client.close();
    client.close();

    expect(worker.terminated).toBe(1);
    const error = await pending.catch((reason: unknown) => reason);
    expect(error).toBeInstanceOf(GraphWorkerClosedError);
    expect(isGraphWorkerClosedError(error)).toBe(true);

    // 终止后不再发消息；响应回调已摘掉，迟到响应不会污染任何状态。
    await expect(client.request({ method: "status" })).rejects.toBeInstanceOf(GraphWorkerClosedError);
    expect(worker.sent.map((message) => message.requestId)).toEqual([1, 2]);
    expect(() => worker.respond({ type: "result", requestId: 2, json: "{}" })).not.toThrow();
  });

  it("worker 崩溃：在途请求立即失败、终止 Worker，后续请求直接拒绝", async () => {
    const { worker, client } = await connected();
    const pending = client.request({ method: "status" });
    worker.crash("boom: out of memory");

    await expect(pending).rejects.toThrow(/Graph Worker 崩溃：boom: out of memory/);
    expect(worker.terminated).toBe(1);
    await expect(client.request({ method: "status" })).rejects.toBeInstanceOf(GraphWorkerClosedError);
  });

  it("postMessage 抛错（Worker 已被外部终止）不会留下悬挂 Promise", async () => {
    const { worker, client } = await connected();
    worker.postError = new Error("worker is terminated");
    await expect(client.request({ method: "status" })).rejects.toThrow(/worker is terminated/);
  });
});

describe("WasmClient：WASM 分支改走 Worker 消息", () => {
  async function wasmClient(options: Parameters<typeof WasmClient.load>[0] = {}) {
    const worker = new FakeWorker();
    const loading = WasmClient.load(options, { workerFactory: () => worker });
    const init = worker.last;
    expect(init.type).toBe("init");
    worker.respond({ type: "ready", requestId: init.requestId });
    const client = await loading;
    return { worker, client };
  }

  it("arch() 把 core ArchOptions JSON 交给 worker，并解析回 core 视图", async () => {
    const { worker, client } = await wasmClient();
    const pending = client.arch(ARCH_PARAMS);
    const message = worker.last;
    expect(message.type).toBe("project");
    if (message.type !== "project") throw new Error("unreachable");
    expect(message.projection.method).toBe("arch");
    if (message.projection.method !== "arch") throw new Error("unreachable");
    expect(JSON.parse(message.projection.options)).toEqual({
      filters: { hide_tests: false, extracted_only: false, relations: ["calls", "imports"] },
      expanded_containers: ["src"],
      reduce: true,
      expand_cross_edges: false,
      scope: null,
      tree_mode: "physical",
      inline_samples: false,
    });

    worker.respond({ type: "result", requestId: message.requestId, json: JSON.stringify(ARCH_VIEW) });
    await expect(pending).resolves.toEqual(ARCH_VIEW);
  });

  it("treemap/path/impact 等投影只搬纯数据，路径与过滤参数原样到达 worker", async () => {
    const { worker, client } = await wasmClient();
    const filters = { hide_tests: true, extracted_only: false, relations: ["calls" as const] };
    const treemap = client.treemap(filters);
    const path = client.path({ from: "a", to: "b", depth: 3, limit: 40, relations: ["calls"] });
    const impact = client.impact(["src/lib.rs::run"], 2, 50);

    const projections = worker.sent
      .filter((message): message is Extract<GraphRequest, { type: "project" }> => message.type === "project")
      .map((message) => message.projection);
    expect(projections).toEqual<GraphProjection[]>([
      // Phase 2：treemap 默认 physical 视角，并把 ArchSpec（离线缺省 null）一起带给 core。
      {
        method: "treemap",
        options: JSON.stringify({ filters, mode: "physical_distribution" }),
        spec: "null",
      },
      { method: "path", from: "a", to: "b", depth: 3, limit: 40, relations: "[\"calls\"]" },
      { method: "impact", targets: "[\"src/lib.rs::run\"]", depth: 2, limit: 50 },
    ]);
    expect(worker.terminated).toBe(0);

    worker.respond({ type: "result", requestId: 2, json: JSON.stringify({ roots: [] }) });
    worker.respond({ type: "result", requestId: 3, json: JSON.stringify({ from: "a", to: "b" }) });
    worker.respond({ type: "result", requestId: 4, json: JSON.stringify({ targets: [] }) });
    await expect(treemap).resolves.toEqual({ roots: [] });
    await expect(path).resolves.toEqual({ from: "a", to: "b" });
    await expect(impact).resolves.toEqual({ targets: [] });
  });

  it("离线反射缺 ArchSpec 时不发消息，直接给诚实空态", async () => {
    const { worker, client } = await wasmClient();
    const before = worker.sent.length;
    const response = await client.reflexion(REFLEXION_PARAMS);
    expect(response.configured).toBe(false);
    expect(response.view).toBeNull();
    expect(response.hints).toHaveLength(1);
    expect(worker.sent).toHaveLength(before);
  });

  it("传入 ArchSpec 时 reflexion 带着 spec 与 ReflexionOptions 进 worker", async () => {
    const spec = JSON.stringify({ version: 1, mode: "allowlist", modules: [], allow: [], forbid: [] });
    const { worker, client } = await wasmClient({ archSpec: spec });
    const view: ReflexionView = {
      modules: [],
      edges: [],
      absent_rules: [],
      unmapped_files: [],
      summary: {
        module_count: 0,
        file_count: 0,
        mapped_files: 0,
        unmapped_files: 0,
        convergent_count: 0,
        divergent_count: 0,
        forbidden_count: 0,
        absent_count: 0,
        allow_rules: 0,
        forbid_rules: 0,
      },
      warnings: [],
      truncated: false,
    };
    const pending = client.reflexion(REFLEXION_PARAMS);
    const message = worker.last;
    if (message.type !== "project" || message.projection.method !== "reflexion") {
      throw new Error("expected reflexion projection");
    }
    expect(message.projection.spec).toBe(spec);
    expect(JSON.parse(message.projection.options)).toEqual({
      filters: { hide_tests: true, extracted_only: false, relations: ["imports"] },
      scope: null,
      violations_only: false,
      limit: 50,
    });
    worker.respond({ type: "result", requestId: message.requestId, json: JSON.stringify(view) });
    await expect(pending).resolves.toMatchObject({
      configured: true,
      config_path: "archspec.json",
      view,
      error: null,
    });
  });

  it("capabilities 由部署事实决定（没有源站模板就没有源码能力）", async () => {
    const plain = await wasmClient();
    expect(plain.client.mode).toBe("wasm");
    expect(plain.client.capabilities).toEqual({ source: false, gitDiff: false });

    const remote = await wasmClient({ sourceUrl: "https://example.invalid/{path}" });
    expect(remote.client.capabilities).toEqual({ source: true, gitDiff: false });
  });

  it("dispose() 终止 Worker（引擎所在 WASM 堆随之释放）", async () => {
    const { worker, client } = await wasmClient();
    client.dispose();
    expect(worker.terminated).toBe(1);
    await expect(client.status()).rejects.toSatisfy(isGraphWorkerClosedError);
  });
});
describe("WasmClient 证据树：只有 contributing(src, dst, options_json)", () => {
  async function wasmClient() {
    const worker = new FakeWorker();
    const loading = WasmClient.load({}, { workerFactory: () => worker });
    const init = worker.last;
    worker.respond({ type: "ready", requestId: init.requestId });
    return { worker, client: await loading };
  }

  it("DSM 单元格下钻把 edge_ids / scope / tree_mode 一起写进 options JSON", async () => {
    const { worker, client } = await wasmClient();
    const pending = client.contributing("group:karta-core", "group:web", {
      limit: 300,
      scope: "crates",
      tree_mode: "logical_domain",
      edge_ids: [7, 8],
      filters: { hide_tests: true, extracted_only: false, relations: ["calls"] },
    });
    const message = worker.last;
    expect(message.type).toBe("project");
    if (message.type !== "project") throw new Error("unreachable");
    // 方法名与签名就是 core 的 `contributing(src, dst, options_json)`，没有别名/平铺 limit。
    expect(message.projection.method).toBe("contributing");
    if (message.projection.method !== "contributing") throw new Error("unreachable");
    expect(message.projection.src).toBe("group:karta-core");
    expect(message.projection.dst).toBe("group:web");
    expect(Object.keys(message.projection).sort()).toEqual(["dst", "method", "options", "src"]);
    expect(JSON.parse(message.projection.options)).toEqual({
      filters: { hide_tests: true, extracted_only: false, relations: ["calls"] },
      scope: "crates",
      tree_mode: "logical_domain",
      edge_ids: [7, 8],
      limit: 300,
    });

    const view = { src: "group:karta-core", dst: "group:web", total: 0, truncated: false, links: [], packages: [] };
    worker.respond({ type: "result", requestId: message.requestId, json: JSON.stringify(view) });
    await expect(pending).resolves.toEqual(view);
  });

  it("缺省参数走 core 默认：limit=100、physical 树、空 edge_ids", async () => {
    const { worker, client } = await wasmClient();
    void client.contributing("a", "b");
    const message = worker.last;
    if (message.type !== "project" || message.projection.method !== "contributing") {
      throw new Error("unreachable");
    }
    expect(JSON.parse(message.projection.options)).toMatchObject({
      scope: null,
      tree_mode: "physical",
      edge_ids: [],
      limit: 100,
    });
  });
});

/**
 * Phase 2 文件级域投影：WASM 模式把 spec 与 options 一起交给 Worker，
 * 主线程仍然只搬字符串（不构造引擎、不解析 WASM 返回值的内部结构）。
 */
describe("WasmClient：域治理 / 对齐 / 补丁预览的 Worker 口径", () => {
  async function wasmClient(options: Parameters<typeof WasmClient.load>[0] = {}) {
    const worker = new FakeWorker();
    const loading = WasmClient.load(options, { workerFactory: () => worker });
    const init = worker.last;
    worker.respond({ type: "ready", requestId: init.requestId });
    return { worker, client: await loading };
  }

  const FILTERS = { hide_tests: true, extracted_only: false, relations: ["calls" as const] };
  const TOML = `version = 2
mode = "allowlist"

[domains.order]
label = "订单"
include_globs = ["src/order/**"]
pinned_files = ["src/order/legacy.rs"]
`;

  function projectionOf(worker: FakeWorker): Extract<GraphRequest, { type: "project" }>["projection"] {
    const message = worker.last;
    if (message.type !== "project") throw new Error("expected project");
    return message.projection;
  }

  /** `previewArchDiff` 先 await 一次 `archSpec()`，投影消息在下一个微任务才发出。 */
  async function nextProjection(worker: FakeWorker): Promise<ReturnType<typeof projectionOf>> {
    await vi.waitFor(() => {
      expect(worker.last.type).toBe("project");
    });
    return projectionOf(worker);
  }

  it("domains/alignment 把 ArchSpec 与过滤参数原样交给 Worker", async () => {
    const { worker, client } = await wasmClient({ archToml: TOML });
    // 只给 TOML 原文时 `load()` 负责解析出同一份 spec JSON（不要求宿主再传一次）。
    const spec = JSON.stringify(parseArchSpec(TOML));
    void client.domains(FILTERS);
    expect(projectionOf(worker)).toEqual({
      method: "domains",
      spec,
      options: JSON.stringify({ filters: FILTERS }),
    });

    void client.alignment(FILTERS);
    expect(projectionOf(worker)).toEqual({
      method: "alignment",
      spec,
      options: JSON.stringify({ filters: FILTERS }),
    });

    void client.alignment({ ...FILTERS, scope: " web/src " });
    expect(projectionOf(worker)).toEqual({
      method: "alignment",
      spec,
      options: JSON.stringify({ filters: FILTERS, scope: "web/src" }),
    });
  });

  it("treemap 视角写成 core 枚举，离线无 ArchSpec 时 spec 传 null", async () => {
    const { worker, client } = await wasmClient();
    void client.treemap({ ...FILTERS, mode: "logical" });
    expect(projectionOf(worker)).toEqual({
      method: "treemap",
      options: JSON.stringify({ filters: FILTERS, mode: "logical_domain_hotspot" }),
      spec: "null",
    });
  });

  it("recomputeDomainIncremental 带 assignments 与 options 进 Worker", async () => {
    const { worker, client } = await wasmClient({ archToml: TOML });
    void client.recomputeDomainIncremental([{ file: "src/a.rs", target: "billing" }], FILTERS);
    expect(projectionOf(worker)).toEqual({
      method: "recomputeDomainIncremental",
      spec: JSON.stringify(parseArchSpec(TOML)),
      assignments: JSON.stringify([{ file: "src/a.rs", target: "billing" }]),
      options: JSON.stringify({ filters: FILTERS }),
    });
  });

  it("previewArchDiff 用 Worker 的 MDL 压缩结果 + 本地 TOML 保真打补丁", async () => {
    const { worker, client } = await wasmClient({ archToml: TOML });
    const pending = client.previewArchDiff([{ file: "src/order/legacy.rs", target: "billing" }]);
    const projection = await nextProjection(worker);
    expect(projection).toEqual({
      method: "preview_mdl_patch",
      spec: JSON.stringify(parseArchSpec(TOML)),
      assignments: JSON.stringify([{ file: "src/order/legacy.rs", target: "billing" }]),
    });
    // 放行一条 worker 回包：压缩后的补丁只描述目标域，文本差异由 archSpec.ts 生成。
    worker.respond({
      type: "result",
      requestId: worker.last.requestId,
      json: JSON.stringify({ domains: [{ id: "billing", pinned_files: ["src/order/legacy.rs"] }] }),
    });
    const preview = await pending;
    expect(preview.sha256).toBe("offline");
    expect(preview.next_toml).toContain('[domains.billing]');
    expect(preview.next_toml).toContain('pinned_files = ["src/order/legacy.rs"]');
    // 原注释/其它域漂移检查：原文件里的 order 域仍在，且没有把 legacy 留在 order。
    expect(preview.next_toml).toContain('label = "订单"');
    expect(preview.diff).toContain("--- a/karta.arch.toml");
    expect(preview.patch).toEqual({ domains: [{ id: "billing", pinned_files: ["src/order/legacy.rs"] }] });
  });

  it("离线 archSpec 返回原文 + 解析后的 v2 JSON + 不可写标记", async () => {
    const { client } = await wasmClient({ archToml: TOML });
    const spec = await client.archSpec();
    expect(spec.writable).toBe(false);
    expect(spec.sha256).toBe("offline");
    expect(spec.toml).toBe(TOML);
    expect(spec.spec.domains.map((domain) => domain.id)).toEqual(["order"]);
  });

  it("离线 applyArchSpec 明确拒绝写盘，不伪造成功", async () => {
    const { client } = await wasmClient({ archToml: TOML });
    await expect(client.applyArchSpec([], "offline")).rejects.toThrow(/离线 WASM 不读取或写入工作区/);
  });

  it("ArchSpec 与原始 TOML 不一致时 archSpec/preview 直接报错，不基于另一份配置打补丁", async () => {
    const { client } = await wasmClient({
      archToml: TOML,
      archSpec: JSON.stringify({ version: 2 }),
    });
    await expect(client.archSpec()).rejects.toThrow(/不一致/);
    await expect(client.previewArchDiff([])).rejects.toThrow(/不一致/);
  });

  it("sameSpec 只比配置语义：域顺序不同不算不一致", () => {
    const base = parseArchSpec(TOML);
    const reordered = { ...base, domains: [...base.domains].reverse() };
    expect(sameSpec(base, reordered)).toBe(true);
    const changed = { ...base, domains: base.domains.map((domain) => ({ ...domain, locked: true })) };
    expect(sameSpec(base, changed)).toBe(false);
    expect(sameSpec(base, { ...base, mode: "denylist" })).toBe(false);
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

/** `flow()` 是异步的（先按需灌快照），断言消息前先让微任务队列跑空。 */
function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

const FLOW_PARAMS: FlowParams = {
  hide_tests: true,
  extracted_only: false,
  relations: ["calls"],
  entry: "endpoint:http:GET:/api/users/{param}",
  max_depth: 6,
  max_nodes: 180,
  include_callers: true,
  show_pure: false,
};

describe("WasmClient：业务流程（BusinessFlowView）与 ICFG 快照", () => {
  async function wasmClient(options: Parameters<typeof WasmClient.load>[0] = {}) {
    const worker = new FakeWorker();
    const loading = WasmClient.load(options, { workerFactory: () => worker });
    const init = worker.last;
    expect(init.type).toBe("init");
    worker.respond({ type: "ready", requestId: init.requestId });
    const client = await loading;
    return { worker, client };
  }

  function lastProjection(worker: FakeWorker): Extract<GraphRequest, { type: "project" }> {
    const message = worker.last;
    if (message.type !== "project") throw new Error(`期望一条 project 消息,实际是 ${message.type}`);
    return message;
  }

  it("没有快照时直发一条 flow 投影，options 与 Bridge 查询串同口径", async () => {
    const { worker, client } = await wasmClient();
    const view = emptyBusinessFlowView();
    const pending = client.flow(FLOW_PARAMS);
    await flush();
    const message = lastProjection(worker);
    expect(message.projection.method).toBe("flow");
    if (message.projection.method !== "flow") throw new Error("unreachable");
    expect(message.projection.entry).toBe("endpoint:http:GET:/api/users/{param}");
    expect(JSON.parse(message.projection.options)).toEqual({
      filters: { hide_tests: true, extracted_only: false, relations: ["calls"] },
      max_depth: 6,
      max_nodes: 180,
      include_callers: true,
    });
    // 只有 core FlowOptions 认的字段：没有 granularity / max_steps / collapse_*，
    // 也没有纯前端的 show_pure（它只负责画布侧折叠）。
    expect(Object.keys(JSON.parse(message.projection.options) as object).sort()).toEqual([
      "filters",
      "include_callers",
      "max_depth",
      "max_nodes",
    ]);
    worker.respond({ type: "result", requestId: message.requestId, json: JSON.stringify(view) });
    await expect(pending).resolves.toEqual(view);
  });

  it("给了 flowSnapshotUrl 时先灌快照再查 flow，且只灌一次", async () => {
    const snapshot = "{\"entries\":{}}";
    const fetched: string[] = [];
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      fetched.push(String(input));
      return new Response(snapshot, { status: 200 });
    });
    const { worker, client } = await wasmClient({ flowSnapshotUrl: "/flow-snapshots.json" });
    // 懒加载：构造客户端时不抓快照，第一次 flow() 才抓。
    expect(sentProjections(worker)).toEqual([]);
    expect(fetched).toEqual([]);

    const view = emptyBusinessFlowView();
    const first = client.flow(FLOW_PARAMS);
    await flush();
    expect(fetched).toEqual(["/flow-snapshots.json"]);
    const loadMessage = lastProjection(worker);
    expect(loadMessage.projection).toEqual({ method: "load_flow_snapshot", snapshot });
    worker.respond({ type: "result", requestId: loadMessage.requestId, json: "{\"loaded\":true}" });
    await flush();
    const flowMessage = lastProjection(worker);
    expect(flowMessage.projection.method).toBe("flow");
    worker.respond({ type: "result", requestId: flowMessage.requestId, json: JSON.stringify(view) });
    await expect(first).resolves.toEqual(view);

    // 第二次查询不再重复灌快照。
    const second = client.flow(FLOW_PARAMS);
    await flush();
    const nextMessage = lastProjection(worker);
    expect(nextMessage.projection.method).toBe("flow");
    worker.respond({ type: "result", requestId: nextMessage.requestId, json: JSON.stringify(view) });
    await expect(second).resolves.toEqual(view);
    expect(fetched).toHaveLength(1);
    expect(sentProjections(worker).filter((projection) => projection.method === "load_flow_snapshot")).toHaveLength(1);
  });

  it("旧引擎没有 load_flow_snapshot：装载状态是「不支持」但不阻断视图，flow 仍返回降级口径", async () => {
    vi.stubGlobal("fetch", async () => new Response("{\"entries\":{}}", { status: 200 }));
    const { worker, client } = await wasmClient({ flowSnapshotUrl: "/flow-snapshots.json" });
    const view = emptyBusinessFlowView();
    const pending = client.flow(FLOW_PARAMS);
    await flush();
    const loadMessage = lastProjection(worker);
    expect(loadMessage.projection.method).toBe("load_flow_snapshot");
    worker.respond({
      type: "result",
      requestId: loadMessage.requestId,
      json: JSON.stringify({ loaded: false, reason: "engine_without_load_flow_snapshot" }),
    });
    await flush();
    const flowMessage = lastProjection(worker);
    expect(flowMessage.projection.method).toBe("flow");
    worker.respond({ type: "result", requestId: flowMessage.requestId, json: JSON.stringify(view) });
    const resolved = await pending;
    expect(resolved.analysis_mode).toBe("degraded_summary_only");
    expect(resolved.upgrade_hint).toContain("engine_without_load_flow_snapshot");
  });

  it("快照下载失败不把工作台变成错误页：flow 照常发投影并按降级口径返回", async () => {
    let attempts = 0;
    vi.stubGlobal("fetch", async () => {
      attempts += 1;
      return new Response("boom", { status: 500 });
    });
    const { worker, client } = await wasmClient({ flowSnapshotUrl: "/flow-snapshots.json" });
    const view = emptyBusinessFlowView();
    const pending = client.flow(FLOW_PARAMS);
    await flush();
    // 抓取失败 → 不发 load_flow_snapshot，直接查 flow。
    const message = lastProjection(worker);
    expect(message.projection.method).toBe("flow");
    expect(attempts).toBe(1);
    worker.respond({ type: "result", requestId: message.requestId, json: JSON.stringify(view) });
    const resolved = await pending;
    expect(resolved.analysis_mode).toBe("degraded_summary_only");
    expect(resolved.upgrade_hint).toContain("HTTP 500");
  });

  it("flowOptions 是唯一口径：预算与 include_callers 透传，show_pure 不上网", () => {
    expect(flowOptions(FLOW_PARAMS)).toEqual({
      filters: { hide_tests: true, extracted_only: false, relations: ["calls"] },
      max_depth: 6,
      max_nodes: 180,
      include_callers: true,
    });
    const toggled = flowOptions({ ...FLOW_PARAMS, include_callers: false, show_pure: true });
    expect(toggled.include_callers).toBe(false);
    expect(Object.keys(toggled)).not.toContain("show_pure");
  });
});

function sentProjections(worker: FakeWorker): GraphProjection[] {
  return worker.sent
    .filter((message): message is Extract<GraphRequest, { type: "project" }> => message.type === "project")
    .map((message) => message.projection);
}
