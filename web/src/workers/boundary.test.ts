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

  it("协议文件保持零执行依赖：主线程与 worker 都能安全导入", () => {
    const protocol = fileOf("api/graphProtocol.ts");
    // 注释里点名 `VizEngine` 是为了说清楚它**不在这里**；禁止的是执行侧引用。
    expect(protocol.text).not.toMatch(/new\s+(module\.)?VizEngine\s*\(/);
    expect(protocol.text).not.toContain("module_or_path");
    expect(protocol.text).not.toMatch(/from\s+["'][^"']*wasmProjection["']/);
    expect(protocol.text).not.toMatch(/from\s+["']\.\/client["']/);
  });
});