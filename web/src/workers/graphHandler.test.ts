import { describe, expect, it } from "vitest";
import type {
  GraphInitOptions,
  GraphProjection,
  GraphRequest,
  GraphResponse,
} from "../api/graphProtocol";
import { createGraphHandler, isFlowCacheKey, projectionCacheKey } from "./graphHandler";
import type { WasmEngine } from "./wasmProjection";

const OPTIONS: GraphInitOptions = {
  graphUrl: "/graph.json",
  manifestUrl: "/manifest.json",
  wasmJsUrl: "/wasm/karta_viz_web.js",
  wasmUrl: "/wasm/karta_viz_web_bg.wasm",
};

/** 假引擎：只实现测试用到的投影，其余方法调用即失败。 */
function fakeEngine(overrides: Record<string, (...args: unknown[]) => string> = {}): WasmEngine {
  const engine: Record<string, (...args: unknown[]) => string> = {
    status: () => JSON.stringify({ state: "ready" }),
    arch: () => JSON.stringify({ nodes: [], edges: [] }),
    dsm: () => JSON.stringify({ items: [], cells: [] }),
    audit: () => JSON.stringify({ unresolved: [] }),
    ...overrides,
  };
  return engine as unknown as WasmEngine;
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve(value: T): void;
  reject(error: unknown): void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** 让 handler 里挂上的 promise 回调全部跑完。 */
function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function harness(load: (options: GraphInitOptions) => Promise<WasmEngine>) {
  const responses: GraphResponse[] = [];
  const handler = createGraphHandler({
    load,
    post: (response) => responses.push(response),
  });
  return { responses, handler };
}

const INIT: GraphRequest = { type: "init", requestId: 1, options: OPTIONS };
const project = (requestId: number, projection: GraphProjection): GraphRequest =>
  ({ type: "project", requestId, projection });

describe("Graph Worker 请求处理器", () => {
  it("init 成功先回 ready，随后投影按 requestId 回 result（引擎 JSON 原文）", async () => {
    const { responses, handler } = harness(() => Promise.resolve(fakeEngine()));
    handler.handle(INIT);
    handler.handle(project(2, { method: "status" }));
    handler.handle(project(3, { method: "arch", options: "{\"scope\":null}" }));
    await flush();

    expect(responses).toEqual([
      { type: "ready", requestId: 1 },
      { type: "result", requestId: 2, json: JSON.stringify({ state: "ready" }) },
      { type: "result", requestId: 3, json: JSON.stringify({ nodes: [], edges: [] }) },
    ]);
  });

  it("未 init 就投影：回可序列化错误而不是崩掉 worker", async () => {
    const { responses, handler } = harness(() => Promise.resolve(fakeEngine()));
    handler.handle(project(7, { method: "status" }));
    await flush();
    expect(responses).toHaveLength(1);
    const [response] = responses;
    expect(response?.type).toBe("error");
    if (response?.type !== "error") return;
    expect(response.requestId).toBe(7);
    expect(response.error.name).toBe("Error");
    expect(response.error.message).toContain("尚未初始化");
  });

  it("init 失败：init 与排队的投影都拿到同一条可序列化错误", async () => {
    const { responses, handler } = harness(() => Promise.reject(new RangeError("wasm 实例化失败")));
    handler.handle(INIT);
    handler.handle(project(2, { method: "audit" }));
    await flush();

    expect(responses).toHaveLength(2);
    for (const response of responses) {
      expect(response.type).toBe("error");
      if (response.type !== "error") continue;
      // stack 也一起过线（便于浏览器里定位），但 name/message 必须逐字保留。
      expect(response.error).toMatchObject({ name: "RangeError", message: "wasm 实例化失败" });
      expect(typeof response.error.stack).toBe("string");
    }
    expect(responses.map((response) => response.requestId)).toEqual([1, 2]);
  });

  it("同一泳道只交付最新：init 未完成时排队的旧 arch 回 superseded，其它方法照常", async () => {
    const loading = deferred<WasmEngine>();
    const { responses, handler } = harness(() => loading.promise);
    handler.handle(INIT);
    handler.handle(project(2, { method: "arch", options: "{}" }));
    handler.handle(project(3, { method: "arch", options: "{\"expanded_containers\":[\"src\"]}" }));
    handler.handle(project(4, { method: "status" }));
    loading.resolve(fakeEngine());
    await flush();

    expect(responses.map((response) => [response.requestId, response.type])).toEqual([
      [1, "ready"],
      [2, "superseded"],
      [3, "result"],
      [4, "result"],
    ]);
    // superseded 不带任何数据。
    const superseded = responses.find((response) => response.requestId === 2);
    expect(superseded).toEqual({ type: "superseded", requestId: 2 });
  });

  it("引擎抛错：错误跨线程序列化（name/message 保留），不冒出未捕获异常", async () => {
    const engine = fakeEngine({
      arch() {
        const error = new Error("图数据缺少 schema=3");
        error.name = "GraphSchemaError";
        throw error;
      },
    });
    const { responses, handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    handler.handle(project(2, { method: "arch", options: "{}" }));
    await flush();

    expect(responses[1]).toMatchObject({
      type: "error",
      requestId: 2,
      error: { name: "GraphSchemaError", message: "图数据缺少 schema=3" },
    });
  });

  it("畸形消息被忽略：不抛错、不产生响应，Worker 继续可用", async () => {
    const { responses, handler } = harness(() => Promise.resolve(fakeEngine()));
    expect(() => handler.handle("oops" as unknown as GraphRequest)).not.toThrow();
    expect(() => handler.handle(null as unknown as GraphRequest)).not.toThrow();
    handler.handle(INIT);
    handler.handle(project(2, { method: "status" }));
    await flush();
    expect(responses.map((response) => response.type)).toEqual(["ready", "result"]);
  });

  it("重复 init：后到的 init 胜出，旧引擎被释放并回 superseded", async () => {
    const first = deferred<WasmEngine>();
    const second = deferred<WasmEngine>();
    const loads = [first, second];
    let call = 0;
    const freed: string[] = [];
    const { responses, handler } = harness(() => {
      const pending = loads[call];
      call += 1;
      if (!pending) throw new Error("unexpected load");
      return pending.promise;
    });

    handler.handle(INIT);
    handler.handle({ type: "init", requestId: 2, options: { ...OPTIONS, graphUrl: "/other.json" } });
    second.resolve(fakeEngine());
    await flush();
    // 旧 init 的引擎带着 wasm 堆：被取代时必须释放，不能两份同时存活。
    first.resolve({ free: () => freed.push("first") } as unknown as WasmEngine);
    await flush();

    expect(call).toBe(2);
    expect(freed).toEqual(["first"]);
    expect(responses).toEqual([
      { type: "ready", requestId: 2 },
      { type: "superseded", requestId: 1 },
    ]);
  });
});
/** Phase 2：域治理/对齐投影的 Worker 侧缓存（同一输入不重复算，换引擎即失效）。 */
describe("域治理投影缓存", () => {
  const DOMAIN_VIEW = JSON.stringify({ domains: [], dock: [], edges: [], audit_queue: [] });

  function countingEngine(): { engine: WasmEngine; calls: string[] } {
    const calls: string[] = [];
    const engine = fakeEngine({
      domains: (...args: unknown[]) => {
        calls.push(`domains:${String(args[0])}:${String(args[1])}`);
        return DOMAIN_VIEW;
      },
      alignment: (...args: unknown[]) => {
        calls.push(`alignment:${String(args[0])}:${String(args[1])}`);
        return DOMAIN_VIEW;
      },
      recomputeDomainIncremental: (...args: unknown[]) => {
        calls.push(`recompute:${String(args[1])}`);
        return DOMAIN_VIEW;
      },
    });
    return { engine, calls };
  }

  it("同一 spec+options 只调一次引擎，不同过滤各算一次", async () => {
    const { engine, calls } = countingEngine();
    const { responses, handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    const domains = (requestId: number, options: string): GraphRequest => project(requestId, {
      method: "domains",
      spec: "{\"version\":2}",
      options,
    });
    // 同一泳道里连续两条会互相取代（既有语义），因此逐条 flush 才能验证缓存命中。
    handler.handle(domains(2, "{\"filters\":{\"hide_tests\":true}}"));
    await flush();
    handler.handle(domains(3, "{\"filters\":{\"hide_tests\":true}}"));
    await flush();
    handler.handle(domains(4, "{\"filters\":{\"hide_tests\":false}}"));
    await flush();
    expect(calls).toEqual([
      "domains:{\"version\":2}:{\"filters\":{\"hide_tests\":true}}",
      "domains:{\"version\":2}:{\"filters\":{\"hide_tests\":false}}",
    ]);
    // 三次请求都拿到结果（第 2 次来自缓存，不是空响应）。
    expect(responses.filter((response) => response.type === "result")).toHaveLength(3);
    expect(responses.filter((response) => response.type === "result").every(
      (response) => response.type === "result" && response.json === DOMAIN_VIEW,
    )).toBe(true);
  });

  it("换引擎（新 init）后缓存整表失效，不拿旧图结果冒充新图", async () => {
    const first = countingEngine();
    const second = countingEngine();
    const engines = [first.engine, second.engine];
    let index = 0;
    const { handler } = harness(() => Promise.resolve(engines[index++]!));
    handler.handle(INIT);
    await flush();
    handler.handle(project(2, { method: "domains", spec: "null", options: "{}" }));
    await flush();
    // 同一个 init 内再问一次：命中缓存，不再调引擎。
    handler.handle(project(3, { method: "domains", spec: "null", options: "{}" }));
    await flush();
    expect(first.calls).toHaveLength(1);
    // 换引擎后必须重算，而不是回放上一张图的结果。
    handler.handle({ ...INIT, requestId: 4 });
    await flush();
    handler.handle(project(5, { method: "domains", spec: "null", options: "{}" }));
    await flush();
    expect(first.calls).toHaveLength(1);
    expect(second.calls).toHaveLength(1);
  });

  it("其它投影与交互式 recompute 不进缓存", async () => {
    const { engine, calls } = countingEngine();
    const { handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    await flush();
    handler.handle(project(2, { method: "recomputeDomainIncremental", spec: "null", assignments: "[]", options: "{}" }));
    await flush();
    handler.handle(project(3, { method: "recomputeDomainIncremental", spec: "null", assignments: "[]", options: "{}" }));
    await flush();
    expect(calls.filter((call) => call.startsWith("recompute"))).toHaveLength(2);
    expect(projectionCacheKey({ method: "status" })).toBeNull();
    expect(projectionCacheKey({ method: "recomputeDomainIncremental", spec: "null", assignments: "[]", options: "{}" })).toBeNull();
    expect(projectionCacheKey({ method: "domains", spec: "s", options: "o" })).toBe(
      JSON.stringify(["domains", "s", "o"]),
    );
  });

  it("业务流程投影按「入口 + options」缓存：切形态不重算，换入口/换口径各算一次", async () => {
    const calls: string[] = [];
    const engine = fakeEngine({
      flow: (...args: unknown[]) => {
        calls.push(`flow:${String(args[0])}:${String(args[1])}`);
        return JSON.stringify({ analysis_mode: "full_icfg", icfg_nodes: [], icfg_edges: [] });
      },
    });
    const { responses, handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    await flush();
    const flow = (requestId: number, entry: string | null, options: string): GraphRequest =>
      project(requestId, { method: "flow", entry, options });
    handler.handle(flow(2, "endpoint:http:GET:/api/users/{param}", "{\"max_depth\":6}"));
    await flush();
    // 同一入口同一口径再问一次（例如从泳道切到时序）：命中缓存。
    handler.handle(flow(3, "endpoint:http:GET:/api/users/{param}", "{\"max_depth\":6}"));
    await flush();
    handler.handle(flow(4, "endpoint:http:GET:/api/users/{param}", "{\"max_depth\":3}"));
    await flush();
    handler.handle(flow(5, null, "{\"max_depth\":3}"));
    await flush();
    expect(calls).toEqual([
      "flow:endpoint:http:GET:/api/users/{param}:{\"max_depth\":6}",
      "flow:endpoint:http:GET:/api/users/{param}:{\"max_depth\":3}",
      "flow:undefined:{\"max_depth\":3}",
    ]);
    expect(responses.filter((response) => response.type === "result")).toHaveLength(4);
    expect(projectionCacheKey({ method: "flow", entry: null, options: "{}" })).toBe(
      JSON.stringify(["flow", null, "{}"]),
    );
  });

  it("load_flow_snapshot 不进缓存：每次装载都真的交给引擎，装载状态原样回传", async () => {
    const snapshots: string[] = [];
    const status = JSON.stringify({ loaded: true, views: 1 });
    const engine = fakeEngine({
      load_flow_snapshot: (snapshot: unknown) => {
        snapshots.push(String(snapshot));
        return status;
      },
    });
    const { responses, handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    await flush();
    handler.handle(project(2, { method: "load_flow_snapshot", snapshot: "{\"entries\":{}}" }));
    await flush();
    // 同一入口不会因为「刚刚灌过」就跳过：装载是显式动作，不进结果缓存。
    handler.handle(project(3, { method: "load_flow_snapshot", snapshot: "{\"entries\":{}}" }));
    await flush();
    expect(snapshots).toHaveLength(2);
    const results = responses.filter((response) => response.type === "result");
    expect(results).toHaveLength(2);
    // 交付的 JSON 就是 Rust 的装载状态：worker 不再自造 `{loaded:true,bytes}`。
    for (const result of results) {
      if (result.type !== "result") continue;
      expect(JSON.parse(result.json)).toEqual({ loaded: true, views: 1 });
    }
    expect(projectionCacheKey({ method: "load_flow_snapshot", snapshot: "{}" })).toBeNull();
  });

  it("装载快照后业务流程缓存整类失效：同入口重新调引擎，域治理缓存不受影响", async () => {
    const flowCalls: string[] = [];
    const domainCalls: string[] = [];
    const engine = fakeEngine({
      flow: (...args: unknown[]) => {
        flowCalls.push(`${String(args[0])}:${String(args[1])}`);
        return JSON.stringify({ analysis_mode: "degraded_summary_only" });
      },
      domains: () => {
        domainCalls.push("domains");
        return JSON.stringify({ domains: [], dock: [], edges: [], audit_queue: [] });
      },
      load_flow_snapshot: () => JSON.stringify({ loaded: true, views: 1 }),
    });
    const { responses, handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    await flush();
    const flow = (requestId: number): GraphRequest => project(requestId, {
      method: "flow",
      entry: "endpoint:http:GET:/api/users/{param}",
      options: "{\"max_depth\":6}",
    });
    handler.handle(flow(2));
    await flush();
    handler.handle(flow(3));
    await flush();
    // 装载前：同入口同口径命中缓存，只算一次。
    expect(flowCalls).toHaveLength(1);
    handler.handle(project(4, { method: "domains", spec: "null", options: "{}" }));
    await flush();

    handler.handle(project(5, { method: "load_flow_snapshot", snapshot: "{\"schema\":1,\"views\":{\"x\":{}}}" }));
    await flush();
    handler.handle(flow(6));
    await flush();
    // 装载后：降级结果必须作废，否则用户永远看不到刚灌进去的快照。
    expect(flowCalls).toHaveLength(2);
    handler.handle(project(7, { method: "domains", spec: "null", options: "{}" }));
    await flush();
    // 域治理缓存与快照无关，不该被连坐清空。
    expect(domainCalls).toHaveLength(1);
    expect(responses.filter((response) => response.type === "result")).toHaveLength(6);
  });

  /**
   * 三种装载结果都必须在**收到请求的同一 tick**就保持 `flow` 缓存失效。
   *
   * 旧实现只在引擎调用返回（成功/抛错）后失效：同一 tick 里紧接着的 `flow` 请求会在
   * `handleProject` 的同步路径上直接命中装载前的降级 JSON，用户切形态时看不到刚灌进去的快照。
   */
  const SNAPSHOT_OUTCOMES: Array<[string, "result" | "error", () => string]> = [
    ["装载成功", "result", () => JSON.stringify({ loaded: true, views: 1 })],
    ["引擎明确回 loaded:false", "result", () => JSON.stringify({ loaded: false, views: 0, error: "没有可用视图" })],
    ["引擎抛错", "error", () => {
      throw new Error("快照解码失败");
    }],
  ];

  it.each(SNAPSHOT_OUTCOMES)(
    "%s：同一 tick 紧接的 flow 不命中装载前缓存，其它视图缓存不受影响",
    async (_label, expectedType, loadSnapshot) => {
      const flowCalls: string[] = [];
      const domainCalls: string[] = [];
      const engine = fakeEngine({
        flow: () => {
          flowCalls.push("flow");
          return JSON.stringify({
            analysis_mode: flowCalls.length === 1 ? "degraded_summary_only" : "cached_snapshot",
          });
        },
        domains: () => {
          domainCalls.push("domains");
          return JSON.stringify({ domains: [], dock: [], edges: [], audit_queue: [] });
        },
        load_flow_snapshot: loadSnapshot,
      });
      const { responses, handler } = harness(() => Promise.resolve(engine));
      handler.handle(INIT);
      await flush();
      const flow = (requestId: number): GraphRequest => project(requestId, {
        method: "flow",
        entry: "endpoint:http:GET:/api/users/{param}",
        options: "{\"max_depth\":6}",
      });
      const domains = (requestId: number): GraphRequest =>
        project(requestId, { method: "domains", spec: "null", options: "{}" });

      // 装载前：同入口算一次并进缓存，域治理也进缓存。
      handler.handle(flow(2));
      await flush();
      handler.handle(domains(3));
      await flush();
      expect(flowCalls).toHaveLength(1);
      expect(domainCalls).toHaveLength(1);

      // 同一 tick：装载请求与紧随其后的 flow/domains 之间没有任何 await。
      handler.handle(project(4, { method: "load_flow_snapshot", snapshot: "{\"schema\":1,\"views\":{}}" }));
      handler.handle(flow(5));
      handler.handle(domains(6));
      await flush();

      // 旧实现会在这里直接交付装载前的降级 JSON（命中缓存、根本不调引擎）。
      expect(flowCalls).toHaveLength(2);
      const reloaded = responses.find((response) => response.requestId === 5);
      expect(reloaded).toMatchObject({ type: "result", requestId: 5 });
      if (reloaded?.type === "result") {
        expect(JSON.parse(reloaded.json).analysis_mode).toBe("cached_snapshot");
      }
      // 域治理缓存与快照无关：同一 tick 里照旧命中，不被连坐清空。
      expect(domainCalls).toHaveLength(1);
      // 装载本身按真实结果回传：成功/loaded:false 是 result，抛错是跨线程错误。
      const load = responses.find((response) => response.requestId === 4);
      expect(load?.type).toBe(expectedType);
    },
  );

  it("装载快照抛错也失效业务流程缓存，错误照常跨线程回传", async () => {
    const flowCalls: string[] = [];
    const engine = fakeEngine({
      flow: () => {
        flowCalls.push("flow");
        return JSON.stringify({ analysis_mode: "degraded_summary_only" });
      },
      load_flow_snapshot: () => {
        throw new Error("快照解码失败");
      },
    });
    const { responses, handler } = harness(() => Promise.resolve(engine));
    handler.handle(INIT);
    await flush();
    const flow = (requestId: number): GraphRequest => project(requestId, {
      method: "flow",
      entry: "endpoint:http:GET:/api/users/{param}",
      options: "{}",
    });
    handler.handle(flow(2));
    await flush();
    handler.handle(flow(3));
    await flush();
    expect(flowCalls).toHaveLength(1);

    handler.handle(project(4, { method: "load_flow_snapshot", snapshot: "{}" }));
    await flush();
    expect(responses.find((response) => response.requestId === 4)).toMatchObject({
      type: "error",
      error: { message: "快照解码失败" },
    });
    handler.handle(flow(5));
    await flush();
    // 失败路径同样是「状态可能已变」：旧 `flow` 结果不能再交付。
    expect(flowCalls).toHaveLength(2);
  });

  it("isFlowCacheKey 只认业务流程键：域治理/对齐键不会被误清", () => {
    expect(isFlowCacheKey(projectionCacheKey({ method: "flow", entry: null, options: "{}" })!)).toBe(true);
    expect(isFlowCacheKey(projectionCacheKey({
      method: "flow",
      entry: "endpoint:http:GET:/api/users/{param}",
      options: "{\"max_depth\":6}",
    })!)).toBe(true);
    expect(isFlowCacheKey(projectionCacheKey({ method: "domains", spec: "null", options: "{}" })!)).toBe(false);
    expect(isFlowCacheKey(projectionCacheKey({ method: "alignment", spec: "null", options: "{}" })!)).toBe(false);
  });
});
