import { describe, expect, it } from "vitest";
import type {
  GraphInitOptions,
  GraphProjection,
  GraphRequest,
  GraphResponse,
} from "../api/graphProtocol";
import { createGraphHandler, domainCacheKey } from "./graphHandler";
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
    expect(domainCacheKey({ method: "status" })).toBeNull();
    expect(domainCacheKey({ method: "recomputeDomainIncremental", spec: "null", assignments: "[]", options: "{}" })).toBeNull();
    expect(domainCacheKey({ method: "domains", spec: "s", options: "o" })).toBe(
      JSON.stringify(["domains", "s", "o"]),
    );
  });
});
