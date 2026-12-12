/**
 * 主线程侧的 Graph Worker 客户端：请求编号、按 id 匹配响应、错误还原与 terminate 清理。
 *
 * 本文件包含:
 * - [`GraphWorkerClient`] —`load()` 建立 worker + 完成 `init` 握手；`request()` 发一条投影并等结果;
 * - [`WorkerLike`]/[`GraphWorkerRuntime`] —只依赖 4 个 Worker 能力，单测可以注入假实现;
 * - [`DEFAULT_GRAPH_INIT_OPTIONS`] —默认图数据 / wasm 地址（与旧 `WasmClient.load` 完全一致）。
 *
 * 约束（Step 8 / ADR-3）:
 * - 主线程**只**碰字符串与编号：这里没有 `VizEngine`、没有 wasm 模块、没有动态 import;
 * - 每条请求一个 `requestId`，响应按 id 匹配；worker 对同泳道旧请求只回 `superseded`，
 *   因此这里还要把三种「没有数据」的情形变成可 catch 的拒绝，而不是悬挂的 Promise：
 *   引擎错误（[`deserializeError`]）、被取代（[`SupersededRequestError`]）、
 *   worker 终止/崩溃（[`GraphWorkerClosedError`]）;
 * - [`GraphWorkerClient.close`] 先摘掉消息回调再 `terminate()`：终止后的迟到响应不会污染状态，
 *   在途 Promise 全部以 `GraphWorkerClosedError` 结算。
 */

import {
  GraphWorkerClosedError,
  SupersededRequestError,
  deserializeError,
  serializeError,
  type GraphInitOptions,
  type GraphInitOptionsInput,
  type GraphProjection,
  type GraphRequest,
  type GraphResponse,
} from "./graphProtocol";

/** 主线程真正需要的 Worker 能力；真实 `Worker` 一次类型转换即可适配。 */
export interface WorkerLike {
  postMessage(message: unknown): void;
  terminate(): void;
  onmessage: ((event: { data: GraphResponse }) => void) | null;
  onerror: ((event: unknown) => void) | null;
}

/** 可注入的运行时依赖（单测用假 Worker 替换真实 Worker）。 */
export interface GraphWorkerRuntime {
  workerFactory?: (() => WorkerLike) | undefined;
}

export const DEFAULT_GRAPH_INIT_OPTIONS: GraphInitOptions = {
  graphUrl: "/graph.json",
  manifestUrl: "/manifest.json",
  wasmJsUrl: "/wasm/karta_viz_web.js",
  wasmUrl: "/wasm/karta_viz_web_bg.wasm",
};

interface PendingRequest {
  resolve(response: GraphResponse): void;
  reject(error: Error): void;
}

const CLOSED_HINT = "Graph Worker 已终止：视图投影不再可用（请重新加载页面或重新初始化客户端）";

export class GraphWorkerClient {
  private nextRequestId = 0;
  private readonly pending = new Map<number, PendingRequest>();
  private closed = false;

  private constructor(private readonly worker: WorkerLike) {
    worker.onmessage = (event) => this.receive(event.data);
    worker.onerror = (event) => {
      // 崩溃后不再接受新投影：在途请求立即失败，避免界面永远转圈。
      const detail = describeWorkerError(event);
      this.shutdown(new Error(`Graph Worker 崩溃：${detail}`));
    };
  }

  /**
   * 创建 worker 并完成 `init` 握手。
   *
   * 只有 `ready` 才算成功：图数据抓取、wasm 实例化、`VizEngine` 构造全部在 worker 里做，
   * 因此这个 Promise 结算时主线程已经可以安全地发投影。
   */
  static async load(
    options: GraphInitOptionsInput = {},
    runtime: GraphWorkerRuntime = {},
  ): Promise<GraphWorkerClient> {
    const client = new GraphWorkerClient((runtime.workerFactory ?? defaultWorker)());
    await client.init(options);
    return client;
  }

  /** 发一条投影；成功时返回 `VizEngine` 的视图 JSON 原文。 */
  async request(projection: GraphProjection): Promise<string> {
    const response = await this.send({
      type: "project",
      requestId: this.begin(),
      projection,
    });
    if (response.type !== "result") {
      // `init` 的 `ready` 只会出现在 init 请求上；走到这里说明协议被破坏。
      throw new Error(`Graph Worker 对投影返回了异常响应:${response.type}`);
    }
    return response.json;
  }

  /** 终止 worker 并拒绝所有在途请求；可安全重复调用。 */
  close(): void {
    this.shutdown(new GraphWorkerClosedError(CLOSED_HINT));
  }

  private async init(options: GraphInitOptionsInput): Promise<void> {
    const response = await this.send({
      type: "init",
      requestId: this.begin(),
      options: {
        graphUrl: options.graphUrl ?? DEFAULT_GRAPH_INIT_OPTIONS.graphUrl,
        manifestUrl: options.manifestUrl ?? DEFAULT_GRAPH_INIT_OPTIONS.manifestUrl,
        wasmJsUrl: options.wasmJsUrl ?? DEFAULT_GRAPH_INIT_OPTIONS.wasmJsUrl,
        wasmUrl: options.wasmUrl ?? DEFAULT_GRAPH_INIT_OPTIONS.wasmUrl,
      },
    });
    if (response.type !== "ready") {
      throw new Error(`Graph Worker 初始化返回了异常响应:${response.type}`);
    }
  }

  private begin(): number {
    this.nextRequestId += 1;
    return this.nextRequestId;
  }

  private send(request: GraphRequest): Promise<GraphResponse> {
    if (this.closed) return Promise.reject(new GraphWorkerClosedError(CLOSED_HINT));
    return new Promise<GraphResponse>((resolve, reject) => {
      this.pending.set(request.requestId, { resolve, reject });
      try {
        this.worker.postMessage(request);
      } catch (error) {
        // Worker 已不可用（被外部 terminate / 浏览器回收）：不能留下悬挂的 Promise。
        this.pending.delete(request.requestId);
        reject(error instanceof Error ? error : deserializeError(serializeError(error)));
      }
    });
  }

  private receive(response: GraphResponse): void {
    const pending = this.pending.get(response.requestId);
    // 迟到响应（terminate 之后、或已按 id 结算过）直接丢弃：不抛错、不串台。
    if (!pending) return;
    this.pending.delete(response.requestId);
    switch (response.type) {
      case "ready":
      case "result":
        pending.resolve(response);
        return;
      case "error":
        pending.reject(deserializeError(response.error));
        return;
      case "superseded":
        pending.reject(new SupersededRequestError());
        return;
    }
  }

  private shutdown(error: Error): void {
    if (this.closed) return;
    this.closed = true;
    // 先摘回调再终止：terminate() 前后可能还有排队的消息事件。
    this.worker.onmessage = null;
    this.worker.onerror = null;
    try {
      this.worker.terminate();
    } catch {
      // terminate 幂等：已经退出的 Worker 再调用也不该让清理失败。
    }
    const pending = [...this.pending.values()];
    this.pending.clear();
    for (const item of pending) item.reject(error);
  }
}

function describeWorkerError(event: unknown): string {
  if (event instanceof Error) return event.message;
  if (typeof event === "object" && event !== null && "message" in event) {
    const message = (event as { message?: unknown }).message;
    if (typeof message === "string" && message !== "") return message;
  }
  return String(event);
}

/**
 * 真实 Worker 构造。
 *
 * `new URL(..., import.meta.url)` 必须是字面量，Vite 才能在构建期把 worker 打成独立 chunk；
 * 因此这里不做参数化（要替换就注入 `workerFactory`）。
 */
function defaultWorker(): WorkerLike {
  return new Worker(new URL("../workers/graph.worker.ts", import.meta.url), {
    type: "module",
    name: "karta-graph",
  }) as unknown as WorkerLike;
}