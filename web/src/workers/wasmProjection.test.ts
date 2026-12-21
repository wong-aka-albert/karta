import { describe, expect, it } from "vitest";
import type { ArchDraft, ArchDraftParams, DataModelParams, DataModelView, ExportParams } from "../api/types";
import type { GraphProjection, GraphProjectionMethod } from "../api/graphProtocol";
import { archDraftOptions, dataModelOptions } from "../api/client";
import { applyProjection, type WasmEngine } from "./wasmProjection";

/** `VizEngine` 投影方法（wasm-bindgen 导出名；`archDraft` 动作映射到 `arch_draft`）。 */
const METHODS: readonly GraphProjectionMethod[] = [
  "status",
  "search",
  "symbol_tree",
  "arch",
  "flow",
  "load_flow_snapshot",
  "domain",
  "contributing",
  "butterfly",
  "path",
  "dsm",
  "treemap",
  "contracts",
  "data_model",
  "archDraft",
  "events",
  "export_diagram",
  "audit",
  "impact",
];

interface RecordedCall {
  method: string;
  args: unknown[];
}

/**
 * 记录型假引擎：按 [`METHODS`] 挂方法名，返回值里带回方法名，
 * 这样「分发到哪个方法」可以在断言里直接看出来（名字写错会 TypeError，而不是静默通过）。
 *
 * 唯一不是逐字同名的是 `archDraft` 动作 → wasm-bindgen 导出 `arch_draft`。
 */
function recordingEngine(
  calls: RecordedCall[],
  overrides: Record<string, (...args: unknown[]) => string> = {},
): WasmEngine {
  const engine: Record<string, (...args: unknown[]) => string> = {};
  const record = (method: string, run: (...args: unknown[]) => string) =>
    (...args: unknown[]): string => {
      calls.push({ method, args });
      return run(...args);
    };
  for (const method of METHODS) {
    const exportName = method === "archDraft" ? "arch_draft" : method;
    engine[exportName] = record(method, () => JSON.stringify({ engine: method }));
  }
  for (const [method, run] of Object.entries(overrides)) {
    engine[method] = record(method, run);
  }
  return engine as unknown as WasmEngine;
}

/** 每个方法一条最小请求；覆盖表若漏了一个方法，第一个用例会直接失败。 */
const PROJECTIONS: readonly GraphProjection[] = [
  { method: "status" },
  { method: "search", query: "orders", kind: null, limit: 20 },
  { method: "symbol_tree", path: "src/lib.rs" },
  { method: "arch", options: "{\"scope\":null}" },
  { method: "flow", entry: null, options: "{}" },
  { method: "load_flow_snapshot", snapshot: "{\"entries\":{}}" },
  { method: "domain", options: "{}" },
  { method: "contributing", src: "a", dst: "b", options: "{}" },
  { method: "butterfly", target: "src/lib.rs::run", options: "{}" },
  { method: "path", from: "a", to: "b", depth: 4, limit: 50, relations: "[\"calls\"]" },
  { method: "dsm", options: "{}" },
  { method: "treemap", options: "{}" },
  { method: "contracts", options: "{}" },
  { method: "data_model", options: "{}" },
  { method: "archDraft", options: "{}" },
  { method: "events", options: "{}" },
  { method: "export_diagram", request: "{\"view\":\"events\"}" },
  { method: "audit" },
  { method: "impact", targets: "[\"src/lib.rs::run\"]", depth: 3, limit: 50 },
];

describe("Worker 侧投影分发", () => {
  it("全部投影方法逐个路由到对应 wasm-bindgen 导出，且只调用一次", () => {
    expect(PROJECTIONS.map((projection) => projection.method).sort()).toEqual([...METHODS].sort());
    for (const projection of PROJECTIONS) {
      const calls: RecordedCall[] = [];
      const engine = recordingEngine(calls);
      const json = applyProjection(engine, projection);
      // 所有方法都把引擎返回值原样送回（`load_flow_snapshot` 也不例外：装载状态由 Rust 给）。
      expect(JSON.parse(json)).toEqual({ engine: projection.method });
      expect(calls).toHaveLength(1);
      // 线协议动作名与 wasm-bindgen 导出名逐字一致（`archDraft` 在引擎侧是 `arch_draft`，另测）。
      expect(calls[0]?.method).toBe(projection.method);
    }
  });

  it("位置参数与 wasm-bindgen 签名逐字对齐（null 还原成 undefined）", () => {
    const expected: Record<string, unknown[]> = {
      status: [],
      search: ["orders", undefined, 20],
      symbol_tree: ["src/lib.rs"],
      arch: ["{\"scope\":null}"],
      flow: [undefined, "{}"],
      load_flow_snapshot: ["{\"entries\":{}}"],
      domain: ["{}"],
      contributing: ["a", "b", "{}"],
      butterfly: ["src/lib.rs::run", "{}"],
      path: ["a", "b", 4, 50, "[\"calls\"]"],
      dsm: ["{}"],
      treemap: ["{}"],
      contracts: ["{}"],
      data_model: ["{}"],
      archDraft: ["{}"],
      events: ["{}"],
      export_diagram: ["{\"view\":\"events\"}"],
      audit: [],
      impact: ["[\"src/lib.rs::run\"]", 3, 50],
    };
    for (const projection of PROJECTIONS) {
      const calls: RecordedCall[] = [];
      applyProjection(recordingEngine(calls), projection);
      expect(calls[0]?.args).toEqual(expected[projection.method]);
    }
  });

  it("snake_case 导出名不能被写成驼峰：data_model / export_diagram", () => {
    const calls: RecordedCall[] = [];
    const engine = recordingEngine(calls);
    applyProjection(engine, { method: "data_model", options: "{}" });
    applyProjection(engine, { method: "export_diagram", request: "{}" });
    expect(calls.map((call) => call.method)).toEqual(["data_model", "export_diagram"]);
    // 假引擎只挂了 snake_case 键：驼峰调用会是 TypeError。
    expect(() => (engine as unknown as { dataModel(): string }).dataModel()).toThrow(TypeError);
  });

  it("data_model 的 options 结构与 core DataModelOptions 一致，返回值原样透传", () => {
    const payload: DataModelView = {
      mode: "erd",
      erd_hops: 2,
      summary: {
        total_tables: 0,
        shared_write_count: 0,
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
      total_count: 0,
      hints: ["焦点表 table:ghosts 不在索引里;当前图共有 0 张表。"],
    };
    const calls: RecordedCall[] = [];
    const engine = recordingEngine(calls, { data_model: () => JSON.stringify(payload) });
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
    const json = applyProjection(engine, {
      method: "data_model",
      options: JSON.stringify(dataModelOptions(source)),
    });
    expect(JSON.parse(json)).toEqual(payload);
    expect(calls).toHaveLength(1);
    expect(JSON.parse(calls[0]!.args[0] as string)).toEqual(dataModelOptions(source));
    // 参数结构逐字段对齐 core：不夹带 Bridge 的扁平字段。
    expect(Object.keys(JSON.parse(calls[0]!.args[0] as string) as object).sort()).toEqual([
      "erd_hops",
      "filters",
      "focus_table",
      "limit",
      "mode",
      "scope",
      "shared_writes_only",
    ]);
  });

  it("export_diagram 把 ExportParams 原样交给引擎并原样透传文档", () => {
    const document = {
      content: [
        "// karta export · view=events format=mermaid",
        "flowchart LR",
        "",
      ].join("\n"),
      format: "mermaid",
      view: "events",
      truncated: false,
      node_count: 2,
      edge_count: 1,
      hints: [],
    };
    const calls: RecordedCall[] = [];
    const engine = recordingEngine(calls, { export_diagram: () => JSON.stringify(document) });
    const params: ExportParams = { view: "events", format: "mermaid", focus: "src/a.rs::send" };
    const json = applyProjection(engine, { method: "export_diagram", request: JSON.stringify(params) });
    expect(JSON.parse(json)).toEqual(document);
    expect(calls).toHaveLength(1);
    expect(JSON.parse(calls[0]!.args[0] as string)).toEqual(params);
  });

  it("旧引擎没有 load_flow_snapshot：回「不支持」状态而不是 TypeError", () => {
    const calls: RecordedCall[] = [];
    const engine = recordingEngine(calls) as unknown as { load_flow_snapshot?: unknown };
    delete engine.load_flow_snapshot;
    const json = applyProjection(engine as unknown as WasmEngine, {
      method: "load_flow_snapshot",
      snapshot: "{\"entries\":{}}",
    });
    expect(JSON.parse(json)).toEqual({
      loaded: false,
      views: 0,
      reason: "engine_without_load_flow_snapshot",
    });
    expect(calls).toHaveLength(0);
  });

  it("load_flow_snapshot 原样透传 Rust 的装载状态（成功/失败都不改写）", () => {
    const statuses = [
      JSON.stringify({ loaded: true, views: 3 }),
      // Rust 在快照无法识别时给的就是这一条：前端不能把它改写成 loaded:true。
      JSON.stringify({ loaded: false, views: 0, error: "快照不是合法 JSON" }),
    ];
    for (const status of statuses) {
      const calls: RecordedCall[] = [];
      const engine = recordingEngine(calls, { load_flow_snapshot: () => status });
      const json = applyProjection(engine, {
        method: "load_flow_snapshot",
        snapshot: "{\"schema\":1,\"views\":{}}",
      });
      expect(json).toBe(status);
      expect(calls).toHaveLength(1);
      expect(calls[0]?.method).toBe("load_flow_snapshot");
    }
  });

  it("引擎没有返回状态字符串时不谎报 loaded", () => {
    const calls: RecordedCall[] = [];
    const engine = recordingEngine(calls, {
      // 老产物/绑定异常：方法存在但没有返回 JSON 状态。
      load_flow_snapshot: () => "" as unknown as string,
    });
    const json = applyProjection(engine, {
      method: "load_flow_snapshot",
      snapshot: "{}",
    });
    expect(JSON.parse(json)).toEqual({
      loaded: false,
      views: 0,
      reason: "engine_load_flow_snapshot_returned_no_status",
    });
  });

  it("引擎抛错原样冒泡（错误序列化由 worker handler 负责，这里不吞）", () => {
    const engine = recordingEngine([], {
      export_diagram() {
        throw new Error("逻辑反射导出需要 karta.arch.toml");
      },
    });
    expect(() => applyProjection(engine, { method: "export_diagram", request: "{\"format\":\"mermaid\"}" }))
      .toThrow(/arch\.toml/);
  });

  it("archDraft 动作映射到 wasm-bindgen 的 arch_draft：唯一 options JSON 字符串进、草案 JSON 原样出", () => {
    const draft: ArchDraft = {
      content: "version = 2\nmode = \"allowlist\"\n\n[domains.order]\nlabel = \"订单\"\n",
      modules: 1,
      format: "toml",
    };
    const params: ArchDraftParams = { hide_tests: false, max_modules: 12, max_rules: 80 };
    const calls: RecordedCall[] = [];
    const engine = recordingEngine(calls, { arch_draft: () => JSON.stringify(draft) });
    const json = applyProjection(engine, {
      method: "archDraft",
      options: JSON.stringify(archDraftOptions(params)),
    });
    expect(JSON.parse(json)).toEqual(draft);
    expect(calls).toHaveLength(1);
    // 引擎导出是 Rust 的 snake_case 方法名，不是线协议动作名 `archDraft`。
    expect(calls[0]?.method).toBe("arch_draft");
    expect(calls[0]?.args).toEqual([JSON.stringify({ hide_tests: false, max_modules: 12, max_rules: 80 })]);
    // 缺失的可选预算不写进 options JSON：由 Rust `ArchInitOptions::default()` 统一补齐。
    expect(JSON.parse(JSON.stringify(archDraftOptions({ hide_tests: true })))).toEqual({ hide_tests: true });
  });
});