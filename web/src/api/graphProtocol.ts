/**
 * 主线程 ↔ Graph Worker 的消息协议（纯类型 + 纯函数）。
 *
 * 本文件包含:
 * - [`GraphProjection`] —主线程要 worker 执行的 `VizEngine` 投影（已 JSON 序列化好的入参）;
 * - [`GraphRequest`]/[`GraphResponse`] —双向消息，每条请求都带 `requestId`，响应按 id 匹配;
 * - [`serializeError`]/[`deserializeError`] —跨线程错误序列化（DOMException 之类的自定义
 *   `message`/`name` 不会在结构化克隆里丢失）;
 * - [`SupersededRequestError`]/[`GraphWorkerClosedError`] —两种「没有数据」的显式失败;
 * - [`GraphInitOptions`] —worker 抓 `graph.json` / `manifest.json` 与 wasm 模块的地址。

 * 约束（`docs/phase1-deps-plan.md` Step 8 与 ADR-3）:
 * - **这里绝不 import WASM / `VizEngine`**：主线程可以安全导入本文件，只做消息编解码;
 * - 请求只携带可结构化克隆的纯数据（字符串/数字/`null`），引擎对象永远留在 worker 里;
 * - 错误一律走 [`SerializedError`]，不会被 `postMessage` 的克隆算法降级成 `{}`。
 */

/**
 * worker 内可调用的 `VizEngine` 投影方法。
 *
 * 名字与 wasm-bindgen 导出（即 Rust 方法名）逐字一致，`data_model`/`export_diagram`
 * 这类 snake_case 名字不能被「顺手改成驼峰」，否则运行时才会 `TypeError`。
 */
export type GraphProjectionMethod =
  | "status"
  | "search"
  | "symbol_tree"
  | "arch"
  | "flow"
  | "load_flow_snapshot"
  | "domain"
  | "contributing"
  | "butterfly"
  | "path"
  | "dsm"
  | "treemap"
  | "domains"
  | "alignment"
  | "preview_mdl_patch"
  | "recomputeDomainIncremental"
  | "contracts"
  | "data_model"
  | "archDraft"
  | "events"
  | "export_diagram"
  | "audit"
  | "impact";

/**
 * 一次引擎投影。
 *
 * 入参在主线程里已经组装成 core 的 options JSON 字符串（`ArchOptions`/`DsmOptions`…），
 * worker 只负责 `engine[method](...)` 并把返回的 JSON 原样送回，**不做任何加工**：
 * 这样「参数口径」只有一份实现（`api/client.ts` 的纯函数），也不会产生第二套视图模型。
 */
export type GraphProjection =
  | { method: "status" }
  | { method: "search"; query: string; kind: string | null; limit: number }
  | { method: "symbol_tree"; path: string | null }
  | { method: "arch"; options: string }
  | { method: "flow"; entry: string | null; options: string }
  /**
   * 把预构 ICFG 快照灌进引擎（`VizEngine::load_flow_snapshot(json)`）。
   *
   * 只有 `snapshot` 一个字符串参数：主线程负责下载快照文本，worker 负责交给引擎；
   * 引擎没实现该方法时由 `applyProjection` 回一条明确的「不支持」状态，而不是抛异常。
   */
  | { method: "load_flow_snapshot"; snapshot: string }
  | { method: "domain"; options: string }
  /** 证据树：入参是 core `ContributingOptions` JSON，返回 `ContributingView` JSON。 */
  | { method: "contributing"; src: string; dst: string; options: string }
  | { method: "butterfly"; target: string | null; options: string }
  | { method: "path"; from: string; to: string; depth: number; limit: number; relations: string }
  | { method: "dsm"; options: string }
  | { method: "treemap"; options: string; spec?: string }
  | { method: "domains"; spec: string; options: string }
  | { method: "alignment"; spec: string; options: string }
  | { method: "preview_mdl_patch"; spec: string; assignments: string }
  | { method: "recomputeDomainIncremental"; spec: string; assignments: string; options: string }
  | { method: "contracts"; options: string }
  | { method: "data_model"; options: string }
  /**
   * `karta.arch.toml` 草案：`options` 是 `ArchInitOptions` JSON（缺省字段由 Rust 侧 `default` 补齐）。
   * worker 把它交给 `VizEngine::arch_draft(options_json)`，返回 `{ content, modules, format: "toml" }`。
   */
  | { method: "archDraft"; options: string }
  | { method: "events"; options: string }
  | { method: "export_diagram"; request: string }
  | { method: "audit" }
  | { method: "impact"; targets: string; depth: number; limit: number };

/**
 * 竞态隔离的「泳道」：同一泳道内只有最新一次投影会被交付。
 *
 * 按方法分道而不是全局一条闸门：`arch` 的新请求绝不能把并发的 `status`/`audit` 顶掉，
 * 否则顶栏状态栏会随机卡在 loading。
 */
export function laneOf(projection: GraphProjection): GraphProjectionMethod {
  return projection.method;
}

/**
 * 一次 `load_flow_snapshot` 的装载状态：`VizEngine::load_flow_snapshot` 的真实返回值。
 *
 * Rust 侧返回 `{"loaded": bool, "views": n}`；快照文本无法识别时**不**装载，并额外给出
 * `error` 原因。`loaded=false` 表示引擎里没有任何入口快照，接下来的 `flow()` 仍然是
 * `degraded_summary_only`——主线程据此决定横幅文案，不能把它当成成功。
 */
export interface FlowSnapshotLoadStatus {
  /** 是否真的装进了至少一个入口视图。 */
  loaded: boolean;
  /** 装进引擎的入口视图数量。 */
  views: number;
  /** worker 侧原因：旧引擎没有该方法、引擎没有返回状态字符串。 */
  reason?: string;
  /** Rust 侧解码失败的原因（非法 JSON、views 里没有可识别视图等）。 */
  error?: string;
}

/** worker 侧装载引擎需要的地址；主线程只传字符串，不碰模块对象。 */
export interface GraphInitOptions {
  graphUrl: string;
  manifestUrl: string;
  wasmJsUrl: string;
  wasmUrl: string;
}

/**
 * `GraphInitOptions` 的可选写法。
 *
 * 显式写 `| undefined`（而不是 `Partial<...>`）：仓库开了 `exactOptionalPropertyTypes`，
 * 而 `?graph=<url>` 这类来源本身就可能给出 `undefined`。
 */
export type GraphInitOptionsInput = {
  [K in keyof GraphInitOptions]?: string | undefined;
};

/** 主线程 → worker。 */
export type GraphRequest =
  /** 抓图数据 + 动态 import wasm-bindgen 模块并构造 `VizEngine`；只做一次。 */
  | { type: "init"; requestId: number; options: GraphInitOptions }
  /** 在已有引擎上跑一次投影。 */
  | { type: "project"; requestId: number; projection: GraphProjection };

/** 跨线程错误信封：结构化克隆会丢掉 `Error` 的 `message`，因此逐字段搬运。 */
export interface SerializedError {
  name: string;
  message: string;
  stack?: string;
}

export function serializeError(error: unknown): SerializedError {
  if (error instanceof Error) {
    const serialized: SerializedError = {
      name: error.name === "" ? "Error" : error.name,
      message: error.message,
    };
    if (typeof error.stack === "string" && error.stack !== "") serialized.stack = error.stack;
    return serialized;
  }
  return { name: "Error", message: String(error) };
}

export function deserializeError(serialized: SerializedError): Error {
  const error = new Error(serialized.message);
  error.name = serialized.name;
  if (serialized.stack !== undefined) error.stack = serialized.stack;
  return error;
}

/** worker → 主线程。 */
export type GraphResponse =
  /** `init` 成功：引擎已就绪，可以接受投影。 */
  | { type: "ready"; requestId: number }
  /** 投影成功：`json` 就是 `VizEngine` 返回的视图 JSON 原文。 */
  | { type: "result"; requestId: number; json: string }
  /** `init` 或投影失败；错误已可跨线程序列化。 */
  | { type: "error"; requestId: number; error: SerializedError }
  /** 同一泳道已有更新的请求：本条被丢弃，**不带数据**。 */
  | { type: "superseded"; requestId: number };

/**
 * 请求被同一泳道里更新的请求取代（没有数据可交付）。
 *
 * 出现场景：`init` 尚未完成时同一方法连发了多次（例如用户快速切换筛选）。
 * 调用方通常已经在 `useData` 里按依赖变化丢弃旧结果；这里显式拒绝而不是永远悬挂，
 * 保证每个 Promise 都会结算。
 */
export class SupersededRequestError extends Error {
  constructor(message = "该投影已被同一工作线程内更新的同类请求取代") {
    super(message);
    this.name = "SupersededRequestError";
  }
}

/** worker 已被 `terminate()`（或崩溃）：不再接受任何投影。 */
export class GraphWorkerClosedError extends Error {
  constructor(message = "Graph Worker 已终止，无法再执行投影") {
    super(message);
    this.name = "GraphWorkerClosedError";
  }
}

export function isSupersededError(error: unknown): error is SupersededRequestError {
  return error instanceof SupersededRequestError
    || (error instanceof Error && error.name === "SupersededRequestError");
}

export function isGraphWorkerClosedError(error: unknown): error is GraphWorkerClosedError {
  return error instanceof GraphWorkerClosedError
    || (error instanceof Error && error.name === "GraphWorkerClosedError");
}