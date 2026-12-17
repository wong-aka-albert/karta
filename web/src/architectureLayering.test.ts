/**
 * `web/src` 顶层目录分层守卫（案例 03 回归门禁）。
 *
 * 物理分层架构视图曾把 `views / api / layout / components / state` 判成同一个强连通分量：
 * 共享常量放在 `views/` 导致下层反向 import，`api` 与 `state` 又通过 TOML 解析/查询参数构造互绕。
 * 这里直接扫源码的相对 import（含 `import type`、`export … from` 与动态 `import()`），锁定：
 * - 顶层目录依赖图无环（SCC 全部是单点）；
 * - 每条跨目录边只允许指向更低层（见 [`ALLOWED_TARGETS`]）；
 * - 任何下层目录都不得反向导入 `views/`。
 */

import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, posix, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const SRC_ROOT = dirname(fileURLToPath(import.meta.url));

interface SourceFile {
  /** 相对 `src/` 的 POSIX 路径，如 `shared/flowShared.ts`。 */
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
    if (!/\.(ts|tsx|css)$/.test(entry.name)) continue;
    files.push({
      path: relative(SRC_ROOT, full).split("\\").join("/"),
      text: readFileSync(full, "utf8"),
    });
  }
  return files;
}

const FILES = sourceFiles(SRC_ROOT);
const FILE_PATHS = new Set(FILES.map((file) => file.path));

/** 相对 import 的静态口径：含 `import type`、副作用 import、`export … from` 与 `import()`。 */
const RELATIVE_IMPORT_RE = /(?:(?:import|export)\s+(?:type\s+)?(?:[^'";]*?\s+from\s+)?|import\(\s*)["'](\.[^"']+)["']/g;

function resolveRelative(fromPath: string, specifier: string): string | null {
  const clean = specifier.split(/[?#]/)[0] ?? specifier;
  const base = posix.normalize(posix.join(posix.dirname(fromPath), clean));
  for (const candidate of [base, `${base}.ts`, `${base}.tsx`, `${base}/index.ts`, `${base}/index.tsx`]) {
    if (FILE_PATHS.has(candidate)) return candidate;
  }
  return null;
}

function topLevelDir(path: string): string {
  const slash = path.indexOf("/");
  return slash < 0 ? "." : path.slice(0, slash);
}

/**
 * 每层只允许依赖自己或更低层（叶在左）。`hooks` 与 `layout` 同属纯逻辑层，互不依赖；
 * `components` 可以使用画布 hook，`views` 才能组合全部下层，`App.tsx` 属根层不设限。
 */
const ALLOWED_TARGETS: Readonly<Record<string, readonly string[]>> = {
  api: ["api"],
  state: ["api", "state"],
  shared: ["api", "state", "shared"],
  layout: ["api", "shared", "layout"],
  hooks: ["api", "state", "shared", "layout", "hooks"],
  components: ["api", "state", "shared", "layout", "hooks", "components"],
  views: ["api", "state", "shared", "layout", "hooks", "components", "views"],
  workers: ["api", "state", "shared", "layout", "hooks", "workers"],
  mcp: ["mcp"],
};

interface DirectoryEdge {
  from: string;
  to: string;
  sites: string[];
}

function directoryEdges(): DirectoryEdge[] {
  const edges = new Map<string, DirectoryEdge>();
  const unresolved: string[] = [];
  for (const file of FILES) {
    if (!/\.(ts|tsx)$/.test(file.path)) continue;
    const fromDir = topLevelDir(file.path);
    RELATIVE_IMPORT_RE.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = RELATIVE_IMPORT_RE.exec(file.text)) !== null) {
      const specifier = match[1]!;
      const target = resolveRelative(file.path, specifier);
      if (!target) {
        unresolved.push(`${file.path} -> ${specifier}`);
        continue;
      }
      const toDir = topLevelDir(target);
      if (toDir === fromDir) continue;
      const key = `${fromDir} -> ${toDir}`;
      const existing = edges.get(key) ?? { from: fromDir, to: toDir, sites: [] };
      existing.sites.push(`${file.path} -> ${target}`);
      edges.set(key, existing);
    }
  }
  expect(unresolved, "存在无法解析的相对 import（测试扫描口径需要同步）").toEqual([]);
  return [...edges.values()].sort((left, right) => (
    left.from.localeCompare(right.from) || left.to.localeCompare(right.to)
  ));
}

function findDirectoryCycles(edges: readonly DirectoryEdge[]): string[][] {
  const adjacency = new Map<string, Set<string>>();
  for (const edge of edges) {
    const set = adjacency.get(edge.from) ?? new Set<string>();
    set.add(edge.to);
    adjacency.set(edge.from, set);
  }
  const cycles: string[][] = [];
  const reaches = (start: string, goal: string): boolean => {
    const seen = new Set<string>();
    const stack = [start];
    while (stack.length > 0) {
      const current = stack.pop()!;
      for (const next of adjacency.get(current) ?? []) {
        if (next === goal) return true;
        if (seen.has(next)) continue;
        seen.add(next);
        stack.push(next);
      }
    }
    return false;
  };
  for (const edge of edges) {
    if (reaches(edge.to, edge.from)) cycles.push([edge.from, edge.to]);
  }
  return cycles;
}

describe("web/src 顶层目录分层依赖守卫（案例 03）", () => {
  const edges = directoryEdges();

  it("顶层目录依赖图无环：每个目录都是独立 SCC，没有互绕", () => {
    expect(findDirectoryCycles(edges)).toEqual([]);
  });

  it("跨目录 import 只指向更低层，任何下层目录都不反向导入 views/", () => {
    const violations = edges.filter((edge) => {
      if (edge.from === ".") return false;
      const allowed = ALLOWED_TARGETS[edge.from];
      return !allowed || !allowed.includes(edge.to);
    }).map((edge) => `${edge.from} -> ${edge.to}: ${edge.sites.slice(0, 3).join(", ")}`);
    expect(violations).toEqual([]);

    const reverseViews = edges
      .filter((edge) => edge.to === "views" && edge.from !== "." && edge.from !== "views")
      .map((edge) => `${edge.from} -> views: ${edge.sites.slice(0, 3).join(", ")}`);
    expect(reverseViews).toEqual([]);
  });

  it("契约层 api/ 与纯状态层 state/ 保持叶向：api 无跨目录依赖、state 只依赖 api", () => {
    const outgoing = (dir: string) => edges
      .filter((edge) => edge.from === dir)
      .map((edge) => edge.to)
      .sort();
    expect(outgoing("api")).toEqual([]);
    expect(outgoing("state")).toEqual(["api"]);
  });
});
