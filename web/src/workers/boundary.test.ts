/**
 * 架构红线守卫（Step 8 / ADR-3）：主线程绝不 import 任何会执行 WASM 的模块。
 *
 * 这条边界光靠约定守不住——一次「顺手 import」就会把 `VizEngine` 拖回主线程，
 * 仓库级 `graph.json` 的长任务又回来了。因此直接扫源码做静态断言：
 * - `wasmProjection`（引擎契约 + 投影分发）只允许 `src/workers/**` 导入;
 * - `api/client.ts`（主线程 WASM 客户端）不得出现 `VizEngine`、wasm 产物地址或动态 import。
 */

import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const SRC_ROOT = dirname(dirname(fileURLToPath(import.meta.url)));

interface SourceFile {
  /** 相对 `src/` 的 POSIX 路径，如 `api/client.ts`。 */
  path: string;
  text: string;
}

function sourceFiles(directory: string): SourceFile[] {
  const files: SourceFile[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const full = join(directory, entry.name);
    if (entry.isDirectory()) {
      files.push(...sourceFiles(full));
      continue;
    }
    if (!entry.name.endsWith(".ts") && !entry.name.endsWith(".tsx")) continue;
    files.push({
      path: relative(SRC_ROOT, full).split("\\").join("/"),
      text: readFileSync(full, "utf8"),
    });
  }
  return files;
}

const FILES = sourceFiles(SRC_ROOT);

function fileOf(path: string): SourceFile {
  const found = FILES.find((file) => file.path === path);
  if (!found) throw new Error(`找不到源文件:${path}`);
  return found;
}

describe("主线程 / Graph Worker 边界", () => {
  it("只有 src/workers/** 可以 import 会执行 WASM 的 wasmProjection", () => {
    const importers = FILES
      .filter((file) => /from\s+["'][^"']*wasmProjection["']/.test(file.text))
      .map((file) => file.path)
      .sort();
    expect(importers.length).toBeGreaterThan(0);
    // 允许清单：worker 目录下的处理器/入口与它们的单测。
    expect(importers.filter((path) => !path.startsWith("workers/"))).toEqual([]);
  });

  it("api/client.ts 只做消息编解码：不构造 VizEngine、不抓 wasm 产物、没有动态 import", () => {
    const client = fileOf("api/client.ts");
    // 注释里出现 `VizEngine` 只是说明它跑在 worker 里；真正要守住的是「不构造、不加载」。
    expect(client.text).not.toMatch(/new\s+(module\.)?VizEngine\s*\(/);
    expect(client.text).not.toContain("module_or_path");
    expect(client.text).not.toContain("karta_viz_web");
    expect(client.text).not.toMatch(/import\(\s*\/\*/);
    // 主线程侧只允许出现「请 worker 投影」这一条通道。
    expect(client.text).toContain("GraphWorkerClient");
  });

  it("Graph Worker 入口把引擎加载与消息处理放在 worker 目录内", () => {
    const entry = fileOf("workers/graph.worker.ts");
    expect(entry.text).toContain("createGraphHandler");
    expect(entry.text).toContain("loadVizEngine");
    // worker 入口不 import 主线程的 HTTP 客户端，避免两份传输实现混在一个包里。
    expect(entry.text).not.toContain("HttpBridgeClient");
  });

  it("ELK 执行引擎只在 worker 与单测里：布局模块只 import 类型，视图不 import elkjs 运行时", () => {
    const isTestFile = (path: string): boolean => /\.test\.tsx?$/.test(path);
    // `elkjs/lib/elk-api` 是纯类型/接口，编译后不进包；`elk.bundled.js` 才是真引擎。
    const runtime = FILES.filter((file) => /from\s+["']elkjs\/lib\/elk\.bundled(\.js)?["']/.test(file.text));
    for (const file of runtime) {
      expect(
        file.path === "layout/elk-engine.worker.ts" || isTestFile(file.path),
        `${file.path} 直接 import 了 ELK 执行引擎`,
      ).toBe(true);
    }
    // 视图只允许 `import type { ElkNode }`，不得把引擎拖到主线程（单测除外）。
    for (const file of FILES.filter((entry) => (
      entry.path.startsWith("views/") && entry.text.includes("elkjs") && !isTestFile(entry.path)
    ))) {
      expect(file.text, `${file.path} 出现了 elkjs 运行时 import`).toMatch(/import\s+type\s+\{[^}]*\}\s+from\s+["']elkjs\/lib\/elk-api["']/);
    }
  });

  it("主线程的域治理/对齐/表格视图都不直接碰 Worker 模块", () => {
    const modules = [
      "views/domains/DomainGovernanceView.tsx",
      "views/domains/DomainAlignmentView.tsx",
      "views/domains/TreemapView.tsx",
      "views/domains/DomainAuditQueue.tsx",
      "shared/domainGovernanceShared.ts",
      "layout/domainPartitionLayout.ts",
      "layout/alluvialLayout.ts",
    ];
    for (const path of modules) {
      const file = fileOf(path);
      expect(file.text, `${path} 不得 import src/workers/**`).not.toMatch(/from\s+["'][^"']*workers\//);
      // WASM 运行时的唯一入口是 api/client 的 WASM 分支，它自己再经由 GraphWorkerClient。
      expect(file.text, `${path} 不得直接引用 wasm 产物`).not.toContain("karta_viz_web");
      // 浏览器离线 TOML 解析必须是纯 TS（不引 toml/toml_edit 的 JS 移植包）。
      expect(file.text).not.toMatch(/from\s+["'](@iarna\/toml|toml[-_]?edit|smol-toml)["']/);
    }
  });

  it("统一 Flow 画布与共享投影纯模块都不直接 import WASM / Worker 或 ELK 运行时", () => {
    const modules = [
      "views/flow/FlowView.tsx",
      "views/flow/FlowOverviewGrid.tsx",
      "views/flow/FlowGroupGraph.tsx",
      "views/flow/FlowEventsGraph.tsx",
      "views/flow/FlowExecutionCanvas.tsx",
      "views/flow/FlowRightPanel.tsx",
      "views/controls/FlowControls.tsx",
      "shared/flowShared.ts",
      "shared/contractsTopology.ts",
      "shared/contractsGroupGraph.ts",
      "shared/eventsProjection.ts",
    ];
    for (const path of modules) {
      const file = fileOf(path);
      expect(file.text, `${path} 不得 import src/workers/**`).not.toMatch(/from\s+["'][^"']*workers\//);
      expect(file.text, `${path} 不得直接引用 wasm 产物`).not.toContain("karta_viz_web");
      // 布局模块只能 import elkjs 的类型，不得把执行引擎拖到主线程。
      expect(file.text, `${path} 不得 import ELK 运行时`).not.toMatch(/elkjs\/lib\/elk\.bundled/);
    }
  });

  it("协议文件保持零执行依赖：主线程与 worker 都能安全导入", () => {
    const protocol = fileOf("api/graphProtocol.ts");
    // 注释里点名 `VizEngine` 是为了说清楚它**不在这里**；禁止的是执行侧引用。
    expect(protocol.text).not.toMatch(/new\s+(module\.)?VizEngine\s*\(/);
    expect(protocol.text).not.toContain("module_or_path");
    expect(protocol.text).not.toMatch(/from\s+["'][^"']*wasmProjection["']/);
    expect(protocol.text).not.toMatch(/from\s+["']\.\/client["']/);
  });
});