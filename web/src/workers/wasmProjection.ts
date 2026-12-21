/**
 * Worker 侧：`VizEngine`（wasm-bindgen）契约与投影分发。
 *
 * 本文件包含:
 * - [`WasmEngine`]/[`WasmModule`] —wasm-bindgen 产物对外暴露的最小契约（方法名逐字对齐 Rust）;
 * - [`applyProjection`] —把主线程发来的 [`GraphProjection`] 路由到对应引擎方法，原样返回 JSON 文本。
 *
 * 约束（Step 8 / ADR-3）:
 * - **只允许 `web/src/workers/**` 导入本文件**：主线程不得 import 任何会执行 WASM 的模块
 *   （类型 import 也不行——主线程根本用不上这些形状，协议里只有字符串）;
 * - 这里不做任何视图加工：视图语义留在 core，前端只做解析与渲染;
 * - 引擎可能连 wasm 内存，`free?()` 是可选导出，调用方必须用可选调用。
 */

import type { FlowSnapshotLoadStatus, GraphProjection } from "../api/graphProtocol";

/**
 * `VizEngine` 的最小面：wasm-bindgen 按 Rust 方法名导出。
 *
 * `data_model` / `export_diagram` 是 snake_case 的 Rust 方法名，不能写成驼峰。
 */
export interface WasmEngine {
  status(): string;
  search(query: string, kind: string | undefined, limit: number): string;
  symbol_tree(path: string | undefined): string;
  arch(options: string): string;
  flow(entry: string | undefined, options: string): string;
  /**
   * 装载 CLI 预构的 ICFG 快照（可选导出）。
   *
   * ADR-3：浏览器端优先消费 CLI/Server 预构的端点 CFG/ICFG 快照，未装载时
   * `flow()` 必须透明降级为 `degraded_summary_only`。Rust 侧签名是
   * `load_flow_snapshot(json) -> Result<String, JsValue>`，返回
   * `{loaded, views, error?}` 的 JSON 字符串；旧 WASM 产物没有这个方法，因此这里可选，
   * `applyProjection` 会回一条明确的状态而不是崩掉。
   */
  load_flow_snapshot?(snapshot: string): string;
  domain(options: string): string;
  /**
   * 跨端点证据树（v1）。
   *
   * wasm-bindgen 导出与 core `contributing_view` 同口径：
   * `contributing(src, dst, options_json)`，`options_json` 是 `ContributingOptions` JSON，
   * 返回 `ContributingView` JSON。旧的 `contributing(src, dst, limit)` 已删除，
   * 前端只走这一个入口，不保留别名。
   */
  contributing(src: string, dst: string, options: string): string;
  butterfly(target: string | undefined, options: string): string;
  path(from: string, to: string, depth: number, limit: number, relations: string): string;
  dsm(options: string): string;
  treemap(options: string, spec?: string): string;
  /** 文件级领域治理；spec 为 ArchSpec JSON 或 null（无配置自动发现）。 */
  domains(spec: string, options: string): string;
  alignment(spec: string, options: string): string;
  preview_mdl_patch(spec: string, assignments: string): string;
  recomputeDomainIncremental(spec: string, assignments: string, options: string): string;
  contracts(options: string): string;
  /** wasm-bindgen 按 Rust 方法名导出：`VizEngine::data_model`。 */
  data_model(options: string): string;
  /**
   * `karta.arch.toml` 草案（`VizEngine::arch_draft`）。
   *
   * 线协议 action 叫 `archDraft`，wasm-bindgen 导出仍是 Rust 的 snake_case `arch_draft`：
   * 入参是 `ArchInitOptions` JSON 字符串，返回 `{ content, modules, format: "toml" }` JSON。
   */
  arch_draft(options: string): string;
  /** 异步事件流：入参是 core `EventsOptions` JSON。 */
  events(options: string): string;
  /** 导出：入参是 `ExportParams` JSON，返回 `ExportDocument` JSON。 */
  export_diagram(request: string): string;
  audit(): string;
  impact(targets: string, depth: number, limit: number): string;
  free?(): void;
}

/** wasm-bindgen 模块入口（默认导出的 init + `VizEngine` 构造器）。 */
export interface WasmModule {
  default(options: { module_or_path: string }): Promise<unknown>;
  VizEngine: new (graph: string, manifest?: string) => WasmEngine;
}

/**
 * 执行一次投影，返回引擎的 JSON 原文。
 *
 * 只做「协议 → 引擎方法」的一一映射：参数顺序必须与 wasm-bindgen 签名一致，
 * `null` 在传参处还原成 `undefined`（wasm-bindgen 的 `Option<T>` 用 `undefined` 表示 `None`）。
 * 引擎抛错由调用方（worker handler）序列化后送回主线程，这里不吞、不包装。
 */
export function applyProjection(engine: WasmEngine, projection: GraphProjection): string {
  switch (projection.method) {
    case "status":
      return engine.status();
    case "search":
      return engine.search(projection.query, projection.kind ?? undefined, projection.limit);
    case "symbol_tree":
      return engine.symbol_tree(projection.path ?? undefined);
    case "arch":
      return engine.arch(projection.options);
    case "flow":
      return engine.flow(projection.entry ?? undefined, projection.options);
    case "load_flow_snapshot": {
      // 引擎可能还是旧产物（没有 `load_flow_snapshot`）：回一条结构化状态，
      // 让主线程知道「快照没生效、接下来是降级口径」，而不是抛 TypeError。
      if (typeof engine.load_flow_snapshot !== "function") {
        return JSON.stringify({
          loaded: false,
          views: 0,
          reason: "engine_without_load_flow_snapshot",
        } satisfies FlowSnapshotLoadStatus);
      }
      const status = engine.load_flow_snapshot(projection.snapshot);
      // Rust 侧已经给出 `{loaded, views, error?}`：**原样透传**。
      // 这里绝不自造 `loaded: true`——无效 JSON 时 Rust 会回 `loaded:false` + `error`，
      // 改写就等于把装载失败伪装成成功，主线程会据此误报「快照已生效」。
      if (typeof status !== "string" || status.trim() === "") {
        return JSON.stringify({
          loaded: false,
          views: 0,
          reason: "engine_load_flow_snapshot_returned_no_status",
        } satisfies FlowSnapshotLoadStatus);
      }
      return status;
    }
    case "domain":
      return engine.domain(projection.options);
    case "contributing":
      return engine.contributing(projection.src, projection.dst, projection.options);
    case "butterfly":
      return engine.butterfly(projection.target ?? undefined, projection.options);
    case "path":
      return engine.path(
        projection.from,
        projection.to,
        projection.depth,
        projection.limit,
        projection.relations,
      );
    case "dsm":
      return engine.dsm(projection.options);
    case "treemap":
      return projection.spec === undefined
        ? engine.treemap(projection.options)
        : engine.treemap(projection.options, projection.spec);
    case "domains":
      return engine.domains(projection.spec, projection.options);
    case "alignment":
      return engine.alignment(projection.spec, projection.options);
    case "preview_mdl_patch":
      return engine.preview_mdl_patch(projection.spec, projection.assignments);
    case "recomputeDomainIncremental":
      return engine.recomputeDomainIncremental(projection.spec, projection.assignments, projection.options);
    case "contracts":
      return engine.contracts(projection.options);
    case "data_model":
      return engine.data_model(projection.options);
    case "archDraft":
      return engine.arch_draft(projection.options);
    case "events":
      return engine.events(projection.options);
    case "export_diagram":
      return engine.export_diagram(projection.request);
    case "audit":
      return engine.audit();
    case "impact":
      return engine.impact(projection.targets, projection.depth, projection.limit);
  }
}