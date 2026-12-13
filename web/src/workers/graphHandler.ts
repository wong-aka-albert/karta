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
const CACHED_METHODS: ReadonlySet<string> = new Set(["domains", "alignment"]);
/** 缓存容量：够放下两个视角的常用过滤组合，又不至于把大仓视图常驻在 WASM 堆外。 */
const CACHE_LIMIT = 4;

/** 缓存键：方法 + 全部输入原文；不参与缓存的方法返回 null。 */
export function domainCacheKey(projection: GraphProjection): string | null {
  if (!CACHED_METHODS.has(projection.method)) return null;
  switch (projection.method) {
    case "domains":
    case "alignment":
      return JSON.stringify([projection.method, projection.spec, projection.options]);
    default:
      return null;
  }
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
  /** 域治理/对齐结果缓存（LRU：插入顺序即淘汰顺序）。 */
  const domainCache = new Map<string, string>();

  const post = (response: GraphResponse): void => {
    deps.post(response);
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
    const cacheKey = domainCacheKey(request.projection);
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
          // 引擎抛错要变成可序列化响应:`useData` 才能落到错误分支而不是卡住。
          post({ type: "error", requestId: request.requestId, error: serializeError(error) });
          return;
        }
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