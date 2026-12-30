/**
 * `web/src` 分层与视图分域守卫（案例 03 回归 + 案例 09 收口）。
 *
 * 物理分层架构视图曾把 `views / api / layout / components / state` 判成同一个强连通分量：
 * 共享常量放在 `views/` 导致下层反向 import，`api` 与 `state` 又通过 TOML 解析/查询参数构造互绕。
 * 案例 09 又把 `views/` 拆成六个二级业务域、`components/` 拆成 base / panels / shell 三组；
 * T6 再把前端公共底座按 `web_api → web_state → web_layout → web_shell` 四个单向域拆开。
 * 这里直接扫源码的相对 import（含 `import type`、`export … from` 与动态 `import()`），锁定：
 * - 顶层目录与二级单元依赖图无环（SCC 全部是单点）；
 * - 每条跨单元边只允许指向更低层（见 [`ALLOWED_TARGETS`]）；
 * - 任何下层目录都不得反向导入 `views/`，六个视图域之间也不得横向互引；
 * - `App.tsx` 只能从各视图域的主 `*View.tsx` 门面导入，不能绕过门面拿域内私有文件。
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

/** 视图域与组件组的稳定白名单（案例 09）。 */
const VIEW_DOMAINS = ["arch", "contracts", "controls", "data-model", "domains", "dsm", "events", "explore", "flow", "registry"] as const;
const VIEW_DOMAIN_SET = new Set<string>(VIEW_DOMAINS);
const COMPONENT_GROUPS = ["base", "panels", "shell"] as const;
const COMPONENT_GROUP_SET = new Set<string>(COMPONENT_GROUPS);

/**
 * 依赖单元：`views/<feature>` 与 `components/<group>` 各自成单元，其余目录仍以顶层目录为单元。
 * 根目录文件（`App.tsx` / `main.tsx`）是装配壳，用 `.` 表示且不设出边限制。
 */
function unitOf(path: string): string {
  const segments = path.split("/");
  if (segments.length === 1) return ".";
  if ((segments[0] === "views" || segments[0] === "components") && segments.length > 2) {
    return `${segments[0]}/${segments[1]}`;
  }
  return segments[0]!;
}

/** 目录若提供 index.ts(x) barrel，则是一组对外只暴露门面、内部可拆分文件的内聚子模块。 */
function barrelIndexIn(moduleDir: string): string | null {
  for (const candidate of [`${moduleDir}/index.ts`, `${moduleDir}/index.tsx`]) {
    if (FILE_PATHS.has(candidate)) return candidate;
  }
  return null;
}

function isIndexOrganizedModuleDir(moduleDir: string): boolean {
  const segments = moduleDir.split("/");
  return segments.length === 3
    && segments[0] === "views"
    && VIEW_DOMAIN_SET.has(segments[1] ?? "")
    && barrelIndexIn(moduleDir) !== null;
}

/** views 合法文件形状：views/<feature>/<file>，或带 index barrel 的 views/<feature>/<module>/<file>。 */
function isValidViewFilePath(path: string): boolean {
  const segments = path.split("/");
  if (segments[0] !== "views" || !VIEW_DOMAIN_SET.has(segments[1] ?? "")) return false;
  if (segments.length === 3) return true;
  if (segments.length === 4) return isIndexOrganizedModuleDir(segments.slice(0, 3).join("/"));
  return false;
}

function viewModuleDirOf(path: string): string | null {
  const segments = path.split("/");
  if (segments.length < 4 || segments[0] !== "views") return null;
  const moduleDir = segments.slice(0, 3).join("/");
  return isIndexOrganizedModuleDir(moduleDir) ? moduleDir : null;
}

/** `web_shell` 可消费的下层：`web_api` 的契约部分、`web_state` 与 `web_layout`（不含 workers 运行时）。 */
const SHELL_LOWER_TARGETS = ["api", "state", "shared", "layout", "hooks"] as const;
const VIEW_ALLOWED_TARGETS = [
  ...SHELL_LOWER_TARGETS,
  "components/base",
  "components/panels",
  "components/shell",
] as const;

/**
 * 每层只允许依赖自己或更低层（叶在左），对应 T6 四个底座域：
 * `web_api(api/workers) → web_state(state/shared/hooks) → web_layout(layout) → web_shell(base→panels→shell) → views/<feature>`。
 * `workers` 只依赖 `api` 与自身（`LatestRequest` 已归位到 workers）；`hooks` 不得反向依赖 `layout`；
 * `views/<feature>` 之间互不授权。
 */
const ALLOWED_TARGETS: Readonly<Record<string, readonly string[]>> = {
  api: ["api"],
  workers: ["api", "workers"],
  state: ["api", "state"],
  shared: ["api", "state", "shared"],
  hooks: ["api", "state", "shared", "hooks"],
  layout: ["api", "workers", "state", "shared", "hooks", "layout"],
  "components/base": [...SHELL_LOWER_TARGETS, "components/base"],
  "components/panels": [...SHELL_LOWER_TARGETS, "components/base", "components/panels"],
  "components/shell": [...SHELL_LOWER_TARGETS, "components/base", "components/panels", "components/shell"],
  ...Object.fromEntries(VIEW_DOMAINS.map((domain) => [
    `views/${domain}`,
    [
      ...VIEW_ALLOWED_TARGETS,
      `views/${domain}`,
      ...(domain === "registry" ? VIEW_DOMAINS.filter((target) => target !== domain).map((target) => `views/${target}`) : []),
    ],
  ])),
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
    const fromDir = unitOf(file.path);
    RELATIVE_IMPORT_RE.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = RELATIVE_IMPORT_RE.exec(file.text)) !== null) {
      const specifier = match[1]!;
      const target = resolveRelative(file.path, specifier);
      if (!target) {
        unresolved.push(`${file.path} -> ${specifier}`);
        continue;
      }
      const toDir = unitOf(target);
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

describe("web/src 分层与视图分域守卫（案例 03 + 案例 09）", () => {
  const edges = directoryEdges();

  it("顶层目录与二级单元依赖图无环：每个单元都是独立 SCC，没有互绕", () => {
    expect(findDirectoryCycles(edges)).toEqual([]);
  });

  it("跨单元 import 只指向更低层，任何下层都不反向导入 views/", () => {
    const violations = edges.filter((edge) => {
      if (edge.from === ".") return false;
      const allowed = ALLOWED_TARGETS[edge.from];
      return !allowed || !allowed.includes(edge.to);
    }).map((edge) => `${edge.from} -> ${edge.to}: ${edge.sites.slice(0, 3).join(", ")}`);
    expect(violations).toEqual([]);

    const reverseViews = edges
      .filter((edge) => (
        (edge.to === "views" || edge.to.startsWith("views/"))
        && edge.from !== "."
        && !edge.from.startsWith("views/")
      ))
      .map((edge) => `${edge.from} -> ${edge.to}: ${edge.sites.slice(0, 3).join(", ")}`);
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

  it("views 按自治视图与唯一 registry 归位；index 组织子模块不越界私引且内聚模块无环", () => {
    const misplaced = FILES
      .filter((file) => file.path.startsWith("views/"))
      .filter((file) => !isValidViewFilePath(file.path))
      .map((file) => file.path);
    expect(
      misplaced,
      "views/ 只允许 views/<feature>/<file>，或带 index.ts(x) barrel 的 views/<feature>/<module>/<file>；禁止无 barrel 子目录与更深嵌套",
    ).toEqual([]);

    // 通用负例：缺 barrel 的子目录、带 barrel 模块内部的再下一层嵌套都不能蒙混过关。
    expect(isValidViewFilePath("views/contracts/no-barrel-folder/catalog.ts")).toBe(false);
    expect(isValidViewFilePath("views/contracts/some-module/nested/private.ts")).toBe(false);
    expect(isValidViewFilePath("views/unknown-feature/catalog.ts")).toBe(false);

    // 模块外（包括其它 feature 与 registry）只能消费 barrel 门面，不能直接深引内部文件；
    // 同时按真实内聚模块目录检查模块间 SCC，避免 feature 内部被聚合掩盖循环依赖。
    const privateImports: string[] = [];
    const moduleEdgeMap = new Map<string, DirectoryEdge>();
    for (const file of FILES) {
      if (!/\.(ts|tsx)$/.test(file.path)) continue;
      const fromModule = viewModuleDirOf(file.path);
      RELATIVE_IMPORT_RE.lastIndex = 0;
      let match: RegExpExecArray | null;
      while ((match = RELATIVE_IMPORT_RE.exec(file.text)) !== null) {
        const target = resolveRelative(file.path, match[1]!);
        if (!target) continue;
        const toModule = viewModuleDirOf(target);
        if (toModule && !file.path.startsWith(`${toModule}/`) && target !== barrelIndexIn(toModule)) {
          privateImports.push(`${file.path} -> ${target}（应经 ${barrelIndexIn(toModule)}）`);
        }
        if (fromModule && toModule && fromModule !== toModule) {
          const key = `${fromModule} -> ${toModule}`;
          const existing = moduleEdgeMap.get(key) ?? { from: fromModule, to: toModule, sites: [] };
          existing.sites.push(`${file.path} -> ${target}`);
          moduleEdgeMap.set(key, existing);
        }
      }
    }
    expect(privateImports, "带 index barrel 的内聚模块对外只暴露 index 门面，禁止深路径私 import").toEqual([]);
    expect(findDirectoryCycles([...moduleEdgeMap.values()]), "内聚子模块之间不得形成循环依赖").toEqual([]);

    const crossView = edges
      .filter((edge) => (
        edge.from.startsWith("views/")
        && edge.from !== "views/registry"
        && edge.to.startsWith("views/")
        && edge.from !== edge.to
      ))
      .map((edge) => `${edge.from} -> ${edge.to}: ${edge.sites.slice(0, 3).join(", ")}`);
    expect(crossView, "视图域之间禁止横向互引，公共逻辑应下沉 shared / components/base").toEqual([]);
  });

  it("components 只按 base / panels / shell 三组归位，组间只允许 shell → panels → base 单向依赖", () => {
    const misplaced = FILES
      .filter((file) => file.path.startsWith("components/"))
      .filter((file) => {
        const segments = file.path.split("/");
        return segments.length !== 3 || !COMPONENT_GROUP_SET.has(segments[1] ?? "");
      })
      .map((file) => file.path);
    expect(misplaced, "components/ 下只允许 components/<group>/<file>，不再平铺").toEqual([]);

    const violations = edges.filter((edge) => (
      edge.from.startsWith("components/")
      && edge.to.startsWith("components/")
      && edge.from !== edge.to
      && !(ALLOWED_TARGETS[edge.from] ?? []).includes(edge.to)
    )).map((edge) => `${edge.from} -> ${edge.to}: ${edge.sites.slice(0, 3).join(", ")}`);
    expect(violations).toEqual([]);
  });

  it("App 只消费唯一视图 registry，registry 显式覆盖八个活动视图", () => {
    const app = FILES.find((file) => file.path === "App.tsx");
    const registry = FILES.find((file) => file.path === "views/registry/index.tsx");
    expect(app).toBeDefined();
    expect(registry).toBeDefined();
    const viewImports: string[] = [];
    RELATIVE_IMPORT_RE.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = RELATIVE_IMPORT_RE.exec(app!.text)) !== null) {
      const target = resolveRelative(app!.path, match[1]!);
      if (target?.startsWith("views/")) viewImports.push(target);
    }
    // ArchView 仅提供自动展开纯函数与 PendingExpansion 类型，不提供任何私有表单。
    expect(viewImports).toEqual(["views/arch/ArchView.tsx", "views/registry/index.tsx"]);
    expect(app!.text).toContain("VIEW_MODULES[recipe.view]");
    expect(app!.text).toContain("explorer={slots.left}");
    expect(app!.text).toContain("{slots.canvas}");
    expect(app!.text).toContain("detail={slots.right}");
    for (const key of [
      "architecture", "dsm", "data_model", "butterfly",
      "domain_governance", "treemap", "alignment", "flow",
    ]) {
      expect(registry!.text).toMatch(new RegExp(`\\b${key}[,:]`));
    }
    expect(registry!.text).toContain("as Record<ActiveViewKind, ViewModule>");
    expect(registry!.text).not.toContain("boundaries");
  });
});
