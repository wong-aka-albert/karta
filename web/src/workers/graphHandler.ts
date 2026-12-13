/**
 * Graph Worker 的请求处理器：引擎装载 + 投影分发 + 竞态隔离。
 *
 * 本文件包含:
 * - [`createGraphHandler`] —消息驱动的处理器（`init` / `project`），每「泳道」一条
 *   [`LatestRequest`] 闸门，同泳道只交付最新一次结果;
 * - [`loadVizEngine`] —抓 `graph.json`/`manifest.json` 并动态 import wasm-bindgen 模块。
 *
 * 为什么要单独抽一层而不是直接写进 `graph.worker.ts`:
 * - `self.onmessage` 无法在单测里驱动，处理器注入 [`GraphHandlerDeps`] 后可以用假引擎
 *   逐条断言「初始化顺序 / 最新请求胜出 / 错误可序列化」;
 * - `graph.worker.ts` 只剩 3 行接线，主线程永远不会 import 到这里。
 *
 * 域治理缓存（`domains` / `alignment`）:
 * - 这两条投影在「域治理 / 对齐 / Treemap」之间来回切换时会被重复请求，而输入
 *   只是 `filters + ArchSpec`，同一份输入算两遍纯属浪费用户 1~4 秒；
 * - 缓存键 = 方法 + spec + options 原文，容量 4（两个视角 + 两种过滤足够用），
 *   命中即回同一份 JSON；`init` 换引擎时整表清空，避免拿旧图的结果冒充新图。
 *
 * 业务流程缓存（`flow`）与快照装载（`load_flow_snapshot`）:
 * - `flow` 的输入是「入口 + options」，同一入口反复切换形态不必重算；
 * - 但 `load_flow_snapshot` 会改变引擎里的事实（从「没有快照」变成「命中 cached_snapshot」），
 *   因此收到装载请求时就要**同步**执行一次失效（在排队等引擎之前），否则同一 tick 内
 *   紧跟着的 `flow` 请求会命中装载前的降级结果；装载**成功、`loaded:false` 或抛错**
 *   之后再失效一次，丢掉装载期间算出来并落盘的旧结果。
 *
 * 约束:
 * - 引擎调用是同步的，因此竞态窗口真实存在于 **`init` 未完成时的排队投影**：
 *   同一泳道排队的第 1 条在拿到引擎后发现已有第 2 条，就回 `superseded` 而不是白算一遍;
 * - 错误一律序列化（[`serializeError`]）；`superseded` 响应不带任何数据。
 */

import { LatestRequest } from "../layout/race";
import {
  laneOf,
  serializeError,
  type GraphInitOptions,
  type GraphProjection,
  type GraphRequest,
  type GraphResponse,
} from "../api/graphProtocol";
import { applyProjection, type WasmEngine, type WasmModule } from "./wasmProjection";

/** 处理器依赖：真实实现由 `graph.worker.ts` 注入，单测注入假引擎。 */
export interface GraphHandlerDeps {
  /** 装载引擎（抓图数据 + 动态 import wasm 模块）。 */
  load(options: GraphInitOptions): Promise<WasmEngine>;
  /** 把响应送回主线程（真实实现是 `postMessage`）。 */
  post(response: GraphResponse): void;
}

export interface GraphRequestHandler {
  /** 处理一条主线程消息；同步返回，结果异步 `post`。 */
  handle(request: GraphRequest): void;
}

const NOT_INITIALIZED = "Graph Worker 尚未初始化：主线程必须先发送 init。";

/** 参与缓存的投影方法：只缓存「纯读 + 输入即全部事实」的视图。 */
const CACHED_METHODS: ReadonlySet<string> = new Set(["domains", "alignment", "flow"]);
/** 缓存容量：够放下两个视角的常用过滤组合，又不至于把大仓视图常驻在 WASM 堆外。 */
const CACHE_LIMIT = 4;

/**
 * 缓存键：方法 + 全部输入原文；不参与缓存的方法返回 null。
 *
 * `flow` 的输入是「入口 + options JSON」：ICFG 构建是整套流程里最贵的一步，
 * 同一入口在同一过滤口径下反复切换形态（泳道/时序/决策树/副作用切片）不该重算。
 */
export function projectionCacheKey(projection: GraphProjection): string | null {
  if (!CACHED_METHODS.has(projection.method)) return null;
  switch (projection.method) {
    case "domains":
    case "alignment":
      return JSON.stringify([projection.method, projection.spec, projection.options]);
    case "flow":
      return JSON.stringify([projection.method, projection.entry, projection.options]);
    case "load_flow_snapshot":
      return null;
    default:
      return null;
  }
}

/** `projectionCacheKey` 里 `flow` 条目的前缀（`JSON.stringify(["flow", entry, options])`）。 */
const FLOW_CACHE_PREFIX = '["flow",';

/** 缓存键是否属于业务流程投影：`load_flow_snapshot` 之后要整类失效。 */
export function isFlowCacheKey(key: string): boolean {
  return key.startsWith(FLOW_CACHE_PREFIX);
}

export function createGraphHandler(deps: GraphHandlerDeps): GraphRequestHandler {
  /** 每个泳道一条闸门：新请求作废旧请求，但绝不跨方法互相作废。 */
  const lanes = new Map<string, LatestRequest>();
  const gateOf = (lane: string): LatestRequest => {
    let gate = lanes.get(lane);
    if (!gate) {
      gate = new LatestRequest();
      lanes.set(lane, gate);
    }
    return gate;
  };

  /**
   * 当前引擎（最新一次 `init` 的 promise）。
   *
   * 并发投影共享同一个 promise：初始化只跑一次，早到的投影排队等它，
   * 不需要主线程额外做「等 ready 再点」的编排。
   */
  let engine: Promise<WasmEngine> | null = null;
  /** 域治理/对齐/业务流程结果缓存（LRU：插入顺序即淘汰顺序）。 */
  const domainCache = new Map<string, string>();

  const post = (response: GraphResponse): void => {
    deps.post(response);
  };

  /**
   * 让全部业务流程缓存失效。
   *
   * `load_flow_snapshot` 改变了引擎里的事实：装载成功时同入口应立刻变成 `cached_snapshot`，
   * 装载失败（旧引擎 / 无效 JSON）时也可能已经清掉旧快照。两种情况都必须丢掉旧的
   * `flow` 结果，否则会一直交付装载前的降级视图。
   */
  const invalidateFlowCache = (): void => {
    for (const key of [...domainCache.keys()]) {
      if (isFlowCacheKey(key)) domainCache.delete(key);
    }
  };

  const handleInit = (request: Extract<GraphRequest, { type: "init" }>): void => {
    const gate = gateOf("init");
    gate.start(request.requestId);
    // 新引擎 = 新图数据：缓存必须在**同步**路径上清空，否则紧接着排队的投影
    // 会在新引擎 ready 之前命中上一张图的旧结果。
    domainCache.clear();
    const loading = deps.load(request.options);
    // 后到的 init 覆盖引擎引用：即使前一条稍后才 resolve，也不回退到旧引擎。
    engine = loading;
    loading.then(
      (loaded) => {
        if (gate.isLatest(request.requestId)) {
          post({ type: "ready", requestId: request.requestId });
          return;
        }
        // 已被更新的 init 取代：旧引擎立刻释放，避免 WASM 堆双重占用。
        loaded.free?.();
        post({ type: "superseded", requestId: request.requestId });
      },
      (error: unknown) => {
        post({ type: "error", requestId: request.requestId, error: serializeError(error) });
      },
    );
  };

  const handleProject = (request: Extract<GraphRequest, { type: "project" }>): void => {
    /*
     * 快照装载会改变引擎里的事实（「没有快照」→「命中 cached_snapshot」），因此 `flow`
     * 结果缓存必须**在收到请求的同一 tick、任何 await/引擎调用之前**就失效。
     *
     * 只在装载完成后再失效会漏掉一个窗口：同一 tick 里紧跟着发来的 `flow` 请求仍会先命中
     * 装载前的降级结果并同步交付（review.md §5）。这里先剪一次，装载成功后（见下）再剪一次：
     * 后者覆盖「装载期间已启动、装载完成后才落盘」的 `flow` 结果。
     */
    if (request.projection.method === "load_flow_snapshot") invalidateFlowCache();
    const gate = gateOf(laneOf(request.projection));
    gate.start(request.requestId);
    const loading = engine;
    if (!loading) {
      post({
        type: "error",
        requestId: request.requestId,
        error: serializeError(new Error(NOT_INITIALIZED)),
      });
      return;
    }
    const cacheKey = projectionCacheKey(request.projection);
    const cached = cacheKey === null ? undefined : domainCache.get(cacheKey);
    if (cached !== undefined) {
      // 命中缓存也要过一遍闸门：排队期间被新请求取代时同样只回 superseded。
      post({ type: "result", requestId: request.requestId, json: cached });
      return;
    }
    loading.then(
      (loaded) => {
        // 排队期间同泳道又来了新请求：不算这一条，直接回 superseded（不带数据）。
        if (!gate.isLatest(request.requestId)) {
          post({ type: "superseded", requestId: request.requestId });
          return;
        }
        let json: string;
        try {
          json = applyProjection(loaded, request.projection);
        } catch (error: unknown) {
          // 装载失败的路径同样要失效业务流程缓存：引擎状态可能已经变了（旧快照被清空），
          // 继续交付装载前的 `flow` 结果会让用户看到过期视图。
          if (request.projection.method === "load_flow_snapshot") invalidateFlowCache();
          // 引擎抛错要变成可序列化响应:`useData` 才能落到错误分支而不是卡住。
          post({ type: "error", requestId: request.requestId, error: serializeError(error) });
          return;
        }
        // 装载成功或「引擎明确回 loaded:false」都算一次状态变更：`flow` 缓存整类失效。
        // 这是**第二次**失效：覆盖「装载期间已启动、装载完成后才落盘」的 `flow` 结果
        // （请求到达时那次同步失效只挡住了装载前已经缓存的结果）。
        if (request.projection.method === "load_flow_snapshot") invalidateFlowCache();
        if (cacheKey !== null) {
          domainCache.delete(cacheKey);
          domainCache.set(cacheKey, json);
          while (domainCache.size > CACHE_LIMIT) {
            const oldest = domainCache.keys().next().value;
            if (oldest === undefined) break;
            domainCache.delete(oldest);
          }
        }
        post({ type: "result", requestId: request.requestId, json });
      },
      (error: unknown) => {
        post({ type: "error", requestId: request.requestId, error: serializeError(error) });
      },
    );
  };

  return {
    handle(request) {
      // 畸形负载（例如手工 postMessage 的字符串）不该让 Worker 崩掉：直接忽略。
      if (typeof request !== "object" || request === null) return;
      if (request.type === "init") {
        handleInit(request);
        return;
      }
      handleProject(request);
    },
  };
}

/**
 * 装载 `VizEngine`：图数据、清单与 wasm 模块全部在这个线程里取。
 *
 * 注意：相对地址在 Worker 里相对**worker 脚本**解析，因此默认值都是站点绝对路径
 * （`/graph.json`、`/wasm/...`）；`?graph=` 这类宿主覆盖值也按浏览器原生语义处理。
 */
export async function loadVizEngine(options: GraphInitOptions): Promise<WasmEngine> {
  const [graphResponse, manifestResponse] = await Promise.all([
    fetch(options.graphUrl),
    fetch(options.manifestUrl),
  ]);
  if (!graphResponse.ok) {
    throw new Error(`读取图数据失败:${options.graphUrl} (HTTP ${graphResponse.status})`);
  }
  const graph = await graphResponse.text();
  const manifest = manifestResponse.ok ? await manifestResponse.text() : undefined;
  const module = (await import(/* @vite-ignore */ options.wasmJsUrl)) as WasmModule;
  await module.default({ module_or_path: options.wasmUrl });
  return manifest === undefined
    ? new module.VizEngine(graph)
    : new module.VizEngine(graph, manifest);
}