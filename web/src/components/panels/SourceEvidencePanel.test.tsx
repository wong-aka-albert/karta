import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { ContributingView, DataClient, PathEdge, SourceLine } from "../../api/types";
import { SourceEvidencePanel, centerSourceLineInPre, restorePreAnchorPosition } from "./SourceEvidencePanel";
import type { InspectorNode, InspectorValue } from "../../shared/ui";

const panelHooks = vi.hoisted(() => {
  interface HookSlot { value?: unknown; deps: readonly unknown[] | null; cleanup?: (() => void) | undefined }
  const slots: HookSlot[] = [];
  let cursor = 0;
  let active = false;
  let dirty = false;
  let pending: Array<{ index: number; run: () => void | (() => void) }> = [];
  const state = <T,>(initial: T | (() => T)): [T, (next: unknown) => void] => {
    const index = cursor++;
    if (!slots[index]) {
      slots[index] = { value: typeof initial === "function" ? (initial as () => T)() : initial, deps: null };
    }
    const setValue = (next: unknown): void => {
      const slot = slots[index]!;
      const value = typeof next === "function" ? (next as (prev: unknown) => unknown)(slot.value) : next;
      if (!Object.is(slot.value, value)) {
        slot.value = value;
        dirty = true;
      }
    };
    return [slots[index]!.value as T, setValue];
  };
  const ref = <T,>(initial: T): { current: T } => {
    const index = cursor++;
    if (!slots[index]) slots[index] = { value: { current: initial }, deps: null };
    return slots[index]!.value as { current: T };
  };
  const effect = (run: () => void | (() => void), deps: readonly unknown[]): void => {
    const index = cursor++;
    const prev = slots[index];
    const changed = !prev || prev.deps === null || prev.deps.length !== deps.length
      || deps.some((value, i) => !Object.is(value, prev.deps![i]));
    slots[index] = { value: prev?.value, deps: [...deps], ...(prev?.cleanup ? { cleanup: prev.cleanup } : {}) };
    if (changed) pending.push({ index, run });
  };
  return {
    state,
    ref,
    effect,
    isActive: () => active,
    setActive: (value: boolean) => { active = value; },
    beginRender() { cursor = 0; pending = []; },
    flush() {
      const batch = pending.splice(0);
      for (const item of batch) {
        const slot = slots[item.index]!;
        slot.cleanup?.();
        slot.cleanup = undefined;
        const cleanup = item.run();
        if (typeof cleanup === "function") slot.cleanup = cleanup;
      }
    },
    takeDirty() { const value = dirty; dirty = false; return value; },
    reset() {
      for (const slot of slots) slot?.cleanup?.();
      slots.length = 0;
      pending = [];
      cursor = 0;
      active = false;
      dirty = false;
    },
  };
});

vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  return {
    ...actual,
    useState: ((initial: unknown) => (
      panelHooks.isActive() ? panelHooks.state(initial) : actual.useState(initial as never)
    )) as typeof actual.useState,
    useRef: ((initial: unknown) => (
      panelHooks.isActive() ? panelHooks.ref(initial) : actual.useRef(initial)
    )) as typeof actual.useRef,
    useEffect: ((run: () => void | (() => void), deps?: readonly unknown[]) => {
      if (panelHooks.isActive()) panelHooks.effect(run, deps ?? []);
      else actual.useEffect(run, deps as unknown[]);
    }) as typeof actual.useEffect,
  };
});

type AnyComponent = (props: Record<string, unknown>) => ReactElement;

function renderComponentControlled(Component: AnyComponent, props: Record<string, unknown>): ReactElement {
  panelHooks.setActive(true);
  try {
    let tree: ReactElement | null = null;
    for (let pass = 0; pass < 16; pass++) {
      panelHooks.takeDirty();
      panelHooks.beginRender();
      tree = Component(props);
      panelHooks.flush();
      if (!panelHooks.takeDirty()) break;
    }
    return tree!;
  } finally {
    panelHooks.setActive(false);
  }
}

const PanelComponent = SourceEvidencePanel as unknown as AnyComponent;

function collectElements(node: ReactNode, predicate: (el: ReactElement<Record<string, unknown>>) => boolean): ReactElement<Record<string, unknown>>[] {
  const out: ReactElement<Record<string, unknown>>[] = [];
  const visit = (value: ReactNode): void => {
    if (Array.isArray(value)) { value.forEach(visit); return; }
    if (!isValidElement<Record<string, unknown>>(value)) return;
    if (predicate(value)) out.push(value);
    if (value.props.children !== undefined) visit(value.props.children as ReactNode);
  };
  visit(node);
  return out;
}

function jsxText(node: ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(jsxText).join("");
  if (isValidElement<{ children?: ReactNode }>(node)) return jsxText(node.props.children);
  return "";
}

async function flushMicrotasks(): Promise<void> {
  for (let index = 0; index < 8; index++) await Promise.resolve();
}

function stubBrowserStorage(fullPref: boolean) {
  vi.stubGlobal("window", {
    localStorage: {
      getItem: (key: string) => (fullPref && key.includes("full-file") ? "1" : null),
      setItem: () => undefined,
    },
    requestAnimationFrame: (callback: (time: number) => void) => {
      callback(0);
      return 1;
    },
  });
}

const noop = () => {};

const client = {
  mode: "http",
  capabilities: { source: false, gitDiff: false },
} as unknown as DataClient;

function node(overrides: Partial<InspectorNode> = {}): InspectorNode {
  return {
    id: "crates/karta-core/src/view/arch.rs::architecture_view",
    label: "architecture_view",
    kind: "function",
    file: "crates/karta-core/src/view/arch.rs",
    line: 41,
    end_line: 96,
    ...overrides,
  };
}

function markup(
  value: InspectorValue | null,
  handlers: { onFocusButterfly?: (id: string) => void; onBlast?: (id: string) => void; onTraceFlow?: (id: string) => void } = {},
): string {
  return renderToStaticMarkup(
    <SourceEvidencePanel
      client={client}
      root="E:/repo"
      value={value}
      sourceRequest={null}
      onSource={noop}
      {...handlers}
    />,
  );
}

function link(overrides: Partial<PathEdge> = {}): PathEdge {
  const base: PathEdge = {
    src: "a.rs::caller",
    dst: "b.rs::callee",
    relation: "calls",
    confidence: "EXTRACTED",
    file: "a.rs",
    line: 7,
  };
  return { ...base, ...overrides };
}

describe("SourceEvidencePanel：源码 | 引用 双标签与跨视图枢纽", () => {
  const handlers = { onFocusButterfly: noop, onBlast: noop, onTraceFlow: noop };

  it("节点模式给出两个标签、可点的入/出度与三个跨视图动作", () => {
    const html = markup(
      { type: "node", node: node({ in_degree: 2, out_degree: 5 }) },
      handlers,
    );
    expect(html).toContain('class="inspector-tabs"');
    expect(html).toContain("源码");
    expect(html).toContain("引用 (0)");
    expect(html).toContain('class="degree-pill-btn"');
    expect(html).toContain("入度 2");
    expect(html).toContain("出度 5");
    expect(html).toContain("蝴蝶流");
    expect(html).toContain("影响面");
    expect(html).toContain("执行流");
    // 右栏固定三段顺序：① 对象头与跳转 → ② 证据/诊断 → ③ 唯一源码预览。
    expect(html.indexOf('class="inspector-section inspector-object"')).toBeGreaterThan(-1);
    expect(html.indexOf('class="inspector-section inspector-object"'))
      .toBeLessThan(html.indexOf('class="inspector-section inspector-evidence"'));
    expect(html.indexOf('class="inspector-section inspector-evidence"'))
      .toBeLessThan(html.indexOf('class="inspector-section inspector-source"'));
    // 后端模式（http/wasm）不再作为调试标签裸露在标题栏。
    expect(html).not.toContain(">http<");
    expect(html).not.toContain(">wasm<");
  });

  it("非可执行符号没有「追踪执行流」；容器节点降级成只读度数且不给空引用页", () => {
    const struct = markup({ type: "node", node: node({ kind: "struct", in_degree: 1 }) }, handlers);
    expect(struct).toContain("蝴蝶流");
    expect(struct).toContain("影响面");
    expect(struct).not.toContain("执行流");
    expect(struct).toContain("结构体");

    const group = markup({ type: "node", node: node({ id: "group:crates", kind: "group", in_degree: 4, out_degree: 2 }) }, handlers);
    expect(group).not.toContain('class="inspector-actions"');
    expect(group).not.toContain("蝴蝶流");
    expect(group).not.toContain("影响面");
    // 没有符号级引用：不渲染空「引用」标签，度数只读，并给出跨组依赖的指引。
    expect(group).not.toContain('class="inspector-tabs"');
    expect(group).not.toContain("引用 (");
    expect(group).toContain('class="degree-static"');
    expect(group).not.toContain('class="degree-pill-btn"');
    expect(group).toContain("跨组依赖请点画布上的聚合边查看明细");
  });

  it("搜索命中的节点没有度数时不先摆一个 0", () => {
    const html = markup({ type: "node", node: node() }, handlers);
    expect(html).not.toContain("入度 0");
    expect(html).not.toContain("出度 0");
    expect(html).not.toContain('class="degree-cards');
  });

  it("带明细的节点（业务域可能放错的文件）在检视器里逐行列出并可点", () => {
    const html = markup({
      type: "node",
      node: node({
        id: "cluster:7",
        label: "web · types.ts",
        kind: "domain",
        file: null,
        line: 0,
        end_line: 900,
        details: [
          {
            title: "可能放错目录的文件 · 2",
            hint: "这些文件跟本域的来往比跟自己所在目录还多。",
            items: [
              {
                label: "web/src/views/arch/ArchCanvas.tsx",
                note: "现在在 web · 本域 6.5 / 本目录 0.5",
                file: "web/src/state/recipe.ts",
                line: 42,
              },
              { label: "web/src/shared/ui.ts" },
            ],
          },
        ],
      }),
    }, handlers);
    expect(html).toContain('class="inspector-details"');
    expect(html).toContain("可能放错目录的文件 · 2");
    expect(html).toContain("本域 6.5 / 本目录 0.5");
    expect(html).toContain("ArchCanvas.tsx");
    // 有证据的行可点，没有位置的行禁用（不假装能跳）。
    expect(html).toContain('class="detail-row"');
    expect(html).toContain("disabled");
  });

  it("边模式不显示双标签，直接列出全部关系证据", () => {
    const html = markup({ type: "edge", title: "Contributing · a → b", links: [link(), link({ line: 9 })] });
    expect(html).not.toContain('class="inspector-tabs"');
    expect(html).toContain("全部关系 · 2");
    expect(html).toContain("Contributing · a → b");
  });
});
describe("SourceEvidencePanel：v1 证据树（Package → FilePair → file:line）", () => {
  const evidence: ContributingView = {
    src: "group:core",
    dst: "group:web",
    total: 12,
    truncated: true,
    links: [],
    packages: [
      {
        id: "karta-core→web",
        src_package: "karta-core",
        dst_package: "web",
        file_pairs: [
          {
            src_file: "crates/karta-core/src/view/arch.rs",
            dst_file: "web/src/api/types.ts",
            callsites: [
              {
                edge_id: 7,
                src: "arch::architecture_view",
                dst: "types::ArchNode",
                relation: "calls_endpoint",
                confidence: "EXTRACTED",
                file: "crates/karta-core/src/view/arch.rs",
                line: 412,
                scope: "production",
                provenance: "contract_anchored",
              },
              {
                edge_id: 8,
                src: "arch::MfasBreakEdge",
                dst: "types::MfasBreakEdge",
                relation: "manifest_dep",
                confidence: "INFERRED",
                file: null,
                line: 0,
                scope: "build_dev",
                provenance: "speculative",
              },
            ],
          },
        ],
      },
    ],
  };

  it("对象头只说人话：去 group: 前缀与证据徽章，计数改「组文件 / 处引用」，关系胶囊可筛选并带解释", () => {
    const html = markup({ type: "evidence", title: "DSM · karta-core → web", view: evidence });
    expect(html).toContain('class="inspector-sections source-evidence-panel"');
    expect(html).toContain('class="evidence-tree"');
    expect(html).toContain('<strong title="core">core</strong>');
    expect(html).toContain('<strong title="web">web</strong>');
    expect(html).toContain("涉及 1 组文件");
    expect(html).toContain("共 12 处引用");
    // 12 处引用里只带回 2 条：截断要明说，不能假装完整。
    expect(html).toContain("已截断");
    expect(html).not.toContain("1 文件对");
    expect(html).not.toContain("12 调用点");
    expect(html).not.toContain("group:core");
    expect(html).not.toContain(">证据</span>");
    expect(html).toContain('class="dependency-relations"');
    expect(html).toContain('class="relation-chip active"');
    expect(html).toContain('title="A 的客户端/前端发请求调用了 B 的后端接口"');
    expect(html).toContain('title="A 的配置文件（如 Cargo.toml、package.json）声明依赖了 B"');
    expect(html).toContain('class="dependency-hint tone-amber"');
    expect(html).toContain("含 1 处测试依赖；查看生产架构可开启「隐藏测试」");
    // 证据模式没有节点/引用双标签：这里只讲证据与源码。
    expect(html).not.toContain('class="inspector-tabs"');
  });

  it("文件对卡片化 + 固定列宽行：短文件名、仅 :行号、只突出启发式与测试标记", () => {
    const html = markup({ type: "evidence", title: "DSM · karta-core → web", view: evidence });
    expect(html).toContain('<section class="evidence-pair">');
    expect(html).toContain(
      '<button type="button" class="evidence-pair-head" aria-expanded="true" title="crates/karta-core/src/view/arch.rs → web/src/api/types.ts">',
    );
    expect(html).toContain('<strong class="evidence-pair-file" title="crates/karta-core/src/view/arch.rs">arch.rs</strong>');
    expect(html).toContain('<strong class="evidence-pair-file" title="web/src/api/types.ts">types.ts</strong>');
    expect(html).toContain('<span class="evidence-pair-count tabular">2 处</span>');
    expect(html).toContain('<span class="evidence-relation" title="A 的客户端/前端发请求调用了 B 的后端接口">接口调用</span>');
    expect(html).toContain('<span class="evidence-location" title="crates/karta-core/src/view/arch.rs:412 · architecture_view → ArchNode">');
    expect(html).toContain('<span class="evidence-line tabular">:412</span>');
    expect(html).toContain('<span class="evidence-target" title="architecture_view → ArchNode">→ ArchNode</span>');
    // 行内不再重复文件路径前缀。
    expect(html).not.toContain(">arch.rs:412<");
    // 常规「精确」弱化；启发式与构建/开发代码范围突出。
    expect(html).toContain('class="evidence-flag confidence-extracted"');
    expect(html).toContain('class="evidence-flag confidence-inferred"');
    expect(html).toContain(">启发式</span>");
    expect(html).toContain('class="evidence-flag scope-build_dev"');
    expect(html).toContain(">构建/开发</span>");
    expect(html).toContain('title="代码范围：构建/开发"');
    expect(html).not.toContain("evidence-edge-id");
    expect(html).not.toContain("原始边 #");
    expect(html).not.toContain("作用域");
    expect(html).not.toContain('title="karta-core→web"');
    // 新证据树不再渲染旧来源精度/作用域宽徽章。
    expect(html).not.toContain("provenance-badge");
    expect(html).not.toContain(">契约锚定<");
  });

  it("同一行引用多个目标符号是独立原始边：逐条保留并显示目标名，不再看起来像重复引用", () => {
    const view: ContributingView = {
      src: "group:crates/karta-cli",
      dst: "group:crates/karta-mcp",
      total: 2,
      truncated: false,
      links: [],
      packages: [
        {
          id: "crates/karta-cli → crates/karta-mcp",
          src_package: "crates/karta-cli",
          dst_package: "crates/karta-mcp",
          file_pairs: [
            {
              src_file: "crates/karta-cli/src/sync.rs",
              dst_file: "crates/karta-mcp/src/service.rs",
              callsites: [
                {
                  edge_id: 3955,
                  src: "crates/karta-cli/src/sync.rs::SyncCore::sync",
                  dst: "crates/karta-mcp/src/service.rs::QuerySyncHint",
                  relation: "references",
                  confidence: "INFERRED",
                  file: "crates/karta-cli/src/sync.rs",
                  line: 2631,
                  scope: "production",
                  provenance: "static_normalized",
                },
                {
                  edge_id: 3956,
                  src: "crates/karta-cli/src/sync.rs::SyncCore::sync",
                  dst: "crates/karta-mcp/src/service.rs::SyncTelemetry",
                  relation: "references",
                  confidence: "INFERRED",
                  file: "crates/karta-cli/src/sync.rs",
                  line: 2631,
                  scope: "production",
                  provenance: "static_normalized",
                },
              ],
            },
          ],
        },
      ],
    };
    const html = markup({ type: "evidence", title: "聚合依赖 · karta-cli → karta-mcp", view });
    expect(html).toContain('<span class="evidence-pair-count tabular">2 处</span>');
    // 两条独立边的行号/关系/置信度相同，但目标符号不同，必须可见地区分。
    expect(html).toContain('<span class="evidence-target" title="SyncCore::sync → QuerySyncHint">→ QuerySyncHint</span>');
    expect(html).toContain('<span class="evidence-target" title="SyncCore::sync → SyncTelemetry">→ SyncTelemetry</span>');
    expect(html).not.toContain("crates/karta-cli/src/sync.rs::SyncCore::sync →");
    expect(html).not.toContain("#3955");
    expect(html).not.toContain("#3956");
    expect(html).not.toContain('class="evidence-row active" title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → SyncTelemetry"');
    expect(html).toContain('title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → QuerySyncHint"');
    expect(html).toContain('title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → SyncTelemetry"');
    // 两行同文件同行，但初始只高亮第一条独立证据边，不再两行同时 active。
    expect((html.match(/class="evidence-row active"/g) ?? []).length).toBe(1);
    expect(html).toContain('<button type="button" class="evidence-row active" title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → QuerySyncHint"');
  });

  it("没有位置的调用点禁用（不假装能跳），有位置的可点", () => {
    const html = markup({ type: "evidence", title: "DSM · a → b", view: evidence });
    expect(html).toContain('class="evidence-row"');
    expect(html).toContain("disabled");
    expect(html).toContain("无位置");
  });

  it("空证据树给出明确空状态，而不是空白面板", () => {
    const html = markup({
      type: "evidence",
      title: "DSM · 空",
      view: { src: "a", dst: "b", total: 0, truncated: false, links: [], packages: [] },
    });
    expect(html).toContain("此耦合没有文件级证据");
  });
});

describe("SourceEvidencePanel：三段顺序与唯一源码预览", () => {
  it("对象头 → 证据 → 唯一源码预览依次出现，符号数/LOC 留在对象头", () => {
    const html = renderToStaticMarkup(
      <SourceEvidencePanel
        client={{
          mode: "http",
          capabilities: { source: true, gitDiff: true },
          source: async () => ({ file: "a.rs", start: 1, end: 1, total_lines: 1, lines: [], available: true, truncated: false }),
        } as unknown as DataClient}
        root="/repo"
        value={{ type: "node", node: node({ symbol_count: 9, loc: 40600, file_count: 12, in_degree: 2, out_degree: 5 }) }}
        sourceRequest={{ file: "a.rs", line: 1 }}
        onSource={noop}
      />,
    );
    const objectAt = html.indexOf('class="inspector-section inspector-object"');
    const evidenceAt = html.indexOf('class="inspector-section inspector-evidence"');
    const sourceAt = html.indexOf('class="inspector-section inspector-source"');
    expect(objectAt).toBeGreaterThan(-1);
    expect(objectAt).toBeLessThan(evidenceAt);
    expect(evidenceAt).toBeLessThan(sourceAt);
    expect((html.match(/class="source-viewer/g) ?? []).length).toBeLessThanOrEqual(1);
    // 右栏不再承载影响面槽；符号数已从架构卡片移入右栏对象头。
    expect(html).not.toContain("impact-slot-marker");
    expect(html).toContain("符号数 9");
    expect(html).toContain("精确 LOC 40600");
  });

  it("聚合边证据模式不再重复第二份命中源码块", () => {
    const html = renderToStaticMarkup(
      <SourceEvidencePanel
        client={{ mode: "http", capabilities: { source: true, gitDiff: false } } as unknown as DataClient}
        root="/repo"
        value={{ type: "edge", title: "Contributing · a → b", links: [link(), link({ line: 9 })] }}
        sourceRequest={{ file: "a.rs", line: 7 }}
        onSource={noop}
      />,
    );
    expect((html.match(/class="source-viewer/g) ?? []).length).toBeLessThanOrEqual(1);
    expect((html.match(/class="inspector-section inspector-source"/g) ?? []).length).toBe(1);
  });
});

describe("SourceEvidencePanel 纯证据契约", () => {
  it("源码定位（value=null + sourceRequest）渲染对象头、位置与 VS Code 直达，不含任何视图专用槽", () => {
    const html = renderToStaticMarkup(
      <SourceEvidencePanel
        client={{
          mode: "http",
          capabilities: { source: true, gitDiff: false },
        } as unknown as DataClient}
        root={"E:\\repo"}
        value={null}
        sourceRequest={{ file: "crates/karta-cli/src/main.rs", line: 42 }}
        onSource={noop}
      />,
    );
    expect(html).toContain("源码定位");
    expect(html).toContain("crates/karta-cli/src/main.rs:42");
    expect(html).toContain('href="vscode://file/E:/repo/crates/karta-cli/src/main.rs:42"');
    expect(html).not.toContain("inspector-main-tabs");
    expect(html).not.toContain("auditPanel");
  });

  it("纯 WASM 模式不读取磁盘；源码工具条含折行、完整文件与统一 80 行展开窗口", () => {
    const wasmHtml = renderToStaticMarkup(
      <SourceEvidencePanel
        client={{ mode: "wasm", capabilities: { source: false, gitDiff: false } } as unknown as DataClient}
        root="/repo"
        value={{ type: "node", node: node() }}
        sourceRequest={null}
        onSource={noop}
      />,
    );
    expect(wasmHtml).toContain("纯 WASM 模式不读取磁盘");

    const source = readFileSync(fileURLToPath(new URL("./SourceEvidencePanel.tsx", import.meta.url)), "utf8");
    expect(source).toContain("SOURCE_EXPAND_CHUNK");
    expect(source).not.toContain("FULL_EXPAND_CHUNK");
    expect(source).not.toContain("SNIPPET_EXPAND_CHUNK");
    expect(source).not.toContain("2000");
    expect(source).toContain("toggleWrapLines");
    expect(source).toContain("toggleExpandedFull");
    expect(source).toContain("loadEarlier");
    expect(source).toContain("loadLater");
    expect(source).toContain("wrap-lines");
    for (const forbidden of ["auditPanel", "auditLabel", "defaultMainTab", "auditFocusToken", "RightInspector"]) {
      expect(source).not.toContain(forbidden);
    }
  });
});

/** Phase 3：业务流程节点在检视器里展示谓词、终态、多态消歧与副作用（含回滚风险）。 */
describe("SourceEvidencePanel：业务流程节点事实", () => {
  it("谓词 / 终态 / 消歧等级 / 副作用逐项展示，回滚风险标红", () => {
    const html = markup({
      type: "node",
      node: node({
        id: "o:409",
        label: "409 Conflict",
        kind: "early_exit",
        flow: {
          lane: "Domain / Handler",
          predicate: "stock_available?",
          httpStatus: 409,
          dispatchProvenance: "DI 容器绑定",
          foldedPure: false,
          backEdge: false,
          effects: [
            {
              label: "写表 orders · 必经 · 已回滚",
              tone: "risk",
              status: "rolled_back",
              risk: "非 Outbox 事件在事务回滚后仍已发出",
            },
          ],
        },
      }),
    });
    expect(html).toContain("流程事实");
    expect(html).toContain("Domain / Handler");
    expect(html).toContain("stock_available?");
    expect(html).toContain("flow-fact-status status-4xx");
    expect(html).toContain("DI 容器绑定");
    expect(html).toContain("状态变更 · 1");
    expect(html).toContain("tone-risk");
    expect(html).toContain("写表 orders · 必经 · 已回滚");
    expect(html).toContain("非 Outbox 事件在事务回滚后仍已发出");
  });

  it("纯工具折叠节点提供「展开纯工具节点」按钮；不传回调时不渲染按钮", () => {
    const folded = {
      type: "node" as const,
      node: node({
        flow: {
          lane: "Domain / Handler",
          predicate: null,
          httpStatus: null,
          dispatchProvenance: null,
          foldedPure: true,
          backEdge: false,
          effects: [],
        },
      }),
    };
    const withAction = renderToStaticMarkup(
      <SourceEvidencePanel
        client={client}
        root="/repo"
        value={folded}
        sourceRequest={null}
        onSource={noop}
        onExpandPure={noop}
      />,
    );
    expect(withAction).toContain("被折叠的纯工具/胶水函数");
    expect(withAction).toContain("展开纯工具节点");

    const withoutAction = markup(folded);
    expect(withoutAction).toContain("被折叠的纯工具/胶水函数");
    expect(withoutAction).not.toContain("展开纯工具节点");
  });

  it("普通节点不渲染流程事实块（不给别的视图加空壳）", () => {
    const html = markup({ type: "node", node: node() });
    expect(html).not.toContain("流程事实");
    expect(html).not.toContain("inspector-flow-facts");
  });
});

describe("SourceEvidencePanel：Alluvial 合成节点不再伪造数据", () => {
  it("文件节点显示真实路径与整文件源码区，不出现空的源码/引用标签或假入度出度", () => {
    const html = markup({
      type: "node",
      node: {
        id: "alignment:file:web/src/views/domains/DomainGovernanceView.tsx",
        label: "DomainGovernanceView.tsx",
        kind: "file",
        file: "web/src/views/domains/DomainGovernanceView.tsx",
        line: 1,
        end_line: 1,
        file_count: 1,
        loc: 1410,
        parent_scope: "web/src/views/domains",
        details: [{
          title: "归属与错放",
          items: [{ label: "工作台·业务领域与治理", note: "一致 · 1 文件 · 1410 LOC" }],
        }],
      },
    });
    expect(html).not.toContain('class="inspector-tabs"');
    expect(html).not.toContain("引用 (0)");
    expect(html).not.toContain("入度");
    expect(html).not.toContain("出度");
    expect(html).toContain("LOC 1410");
    expect(html).not.toContain("文件 1 · LOC 1410");
    expect(html).toContain(">web/src/views/domains/DomainGovernanceView.tsx</div>");
    expect(html).not.toContain("DomainGovernanceView.tsx:1–1");
    expect(html).toContain('class="inspector-section inspector-source"');
    expect(html).toContain("归属与错放");
    expect(html).not.toContain('class="context-filter-hint"');
  });

  it("流带节点不渲染空源码区，样本文件行带真实路径可直接打开源码", () => {
    const html = markup({
      type: "node",
      node: {
        id: "ribbon:top_dir:web->domain:tooling",
        label: "web → 构建与脚本",
        kind: "ribbon",
        file: null,
        line: 0,
        end_line: 0,
        file_count: 4,
        loc: 195,
        details: [{
          title: "错放文件（物理 ≠ 逻辑）",
          items: [{ label: "web/vite.config.ts", note: "错放样本 · 2/4", file: "web/vite.config.ts", line: 1 }],
        }],
      },
    });
    expect(html).not.toContain('class="inspector-tabs"');
    expect(html).not.toContain("入度");
    expect(html).not.toContain("出度");
    expect(html).toContain("文件 4 · LOC 195");
    expect(html).toContain("对齐流带");
    expect(html).not.toContain('class="inspector-section inspector-source"');
    expect(html).toContain('title="跳到 web/vite.config.ts:1"');
    expect(html).not.toMatch(/<button[^>]*class="detail-row"[^>]*disabled/);
    expect(html).not.toContain('class="context-filter-hint"');
  });
});

/** §3.4.1：缺失规则（Absent）点击后的检视器只展示规则原文与清理提示，不伪造证据。 */
describe("SourceEvidencePanel：缺失规则原文", () => {
  it("rule 值渲染 from → to、relations、reason 与清理提示，不出现源码区或聚合边证据", () => {
    const html = markup({
      type: "rule",
      title: "缺失规则 · order → billing",
      rule: {
        from: "order",
        to: "billing",
        relations: ["calls", "uses"],
        reason: "订单确认后通知计费",
      },
    });
    expect(html).toContain("source-evidence-panel");
    expect(html).toContain("缺失规则");
    expect(html).toContain("规则允许但代码里没有这条依赖");
    expect(html).toContain("order → billing");
    expect(html).toContain("from <code>order</code>");
    expect(html).toContain("to <code>billing</code>");
    expect(html).toContain("relations <code>calls / uses</code>");
    expect(html).toContain("reason <code>订单确认后通知计费</code>");
    // 清理提示来自统一口径：过时规则可从 allowed_dependencies 移除。
    expect(html).toContain("allowed_dependencies");
    expect(html).toContain("karta.arch.toml");
    // 缺失规则没有调用点证据：不渲染源码预览、双标签或聚合边卡片。
    expect(html).not.toContain('class="inspector-section inspector-source"');
    expect(html).not.toContain('class="inspector-tabs"');
    expect(html).not.toContain("聚合边");
    expect(html).not.toContain("条位置证据");
  });

  it("规则未声明 relations 与 reason 时不编造内容：relations 写明未声明，原因行不出现", () => {
    const html = markup({
      type: "rule",
      title: "缺失规则 · mcp → core",
      rule: { from: "mcp", to: "core", relations: [] },
    });
    expect(html).toContain("mcp → core");
    expect(html).toContain("relations <code>未声明</code>");
    expect(html).not.toContain("reason <code>");
    expect(html).not.toContain("undefined");
  });
});

describe("SourceEvidencePanel：中文 kind、无机器 ID 源码证据与 200/80 源码窗口", () => {
  it("对象类型徽章只显示中文 kind，impl/const/static/unknown 与未知机器枚举不回显原始 kind title", () => {
    for (const [kind, label] of [
      ["struct", "结构体"],
      ["impl", "实现块"],
      ["const", "常量"],
      ["static", "静态变量"],
      ["unknown", "未知类型"],
      ["future_machine_kind", "未知类型"],
    ] as const) {
      const html = markup({ type: "node", node: node({ kind }) });
      expect(html).toContain(`<span class="kind-badge">${label}</span>`);
      expect(html).not.toContain(`title="${kind}"`);
      if (kind === "future_machine_kind") expect(html).not.toContain(kind);
    }
    const scoped = markup({ type: "node", node: node({ kind: "impl", parent_scope: "src/service.rs" }) });
    expect(scoped).toContain("代码范围 · src/service.rs");
    expect(scoped).not.toContain("作用域");
  });

  it("证据行移除 #edge_id/原始边/原始节点 title，点击仍按真实 file/line/edge_id 回调外层并精确高亮", () => {
    const view: ContributingView = {
      src: "group:alpha", dst: "group:beta", total: 2, truncated: false, links: [],
      packages: [{
        id: "pkg-internal-id-888",
        src_package: "alpha", dst_package: "beta",
        file_pairs: [{
          src_file: "src/raw_a.rs", dst_file: "src/raw_b.rs",
          callsites: [
            {
              edge_id: 501, src: "src/raw_a.rs::RawCaller::call", dst: "src/raw_b.rs::RawTargetOne",
              relation: "calls", confidence: "EXTRACTED", file: "src/raw_a.rs", line: 88,
              scope: "test", provenance: "contract_anchored",
            },
            {
              edge_id: 502, src: "src/raw_a.rs::RawCaller::call", dst: "src/raw_b.rs::RawTargetTwo",
              relation: "calls", confidence: "INFERRED", file: "src/raw_a.rs", line: 88,
              scope: "production", provenance: "heuristic_ast",
            },
          ],
        }],
      }],
    };
    const value: InspectorValue = { type: "evidence", title: "A → B", view };
    const html = markup(value);
    for (const forbidden of [
      "evidence-edge-id", "原始边", "作用域", "pkg-internal-id-888",
      "src/raw_a.rs::RawCaller::call", "src/raw_b.rs::RawTargetOne", "src/raw_b.rs::RawTargetTwo",
      "#501", "#502",
    ]) {
      expect(html).not.toContain(forbidden);
    }
    expect(html).toContain('title="代码范围：测试"');
    expect(html).not.toContain("代码范围：生产");
    expect(html).toContain("RawTargetOne");

    const sourceClient = { mode: "http", capabilities: { source: false, gitDiff: false } } as unknown as DataClient;
    const onSourceSpy = vi.fn();
    stubBrowserStorage(false);
    panelHooks.reset();
    try {
      const outerProps = { client: sourceClient, root: "/repo", value, sourceRequest: null, onSource: onSourceSpy };
      const outerTree = renderComponentControlled(PanelComponent, outerProps as unknown as Record<string, unknown>);
      const evidenceTreeEl = collectElements(outerTree, (el) => el.props.view === view)[0]!;
      // 外层桥接把 EvidenceTree 的 (file, line, edgeId) 原样传给外层 onSource 三参回调，并更新精确 activeEdgeId。
      (evidenceTreeEl.props.onSource as (file: string, line: number, edgeId: number) => void)("src/raw_a.rs", 88, 502);
      expect(onSourceSpy).toHaveBeenCalledWith("src/raw_a.rs", 88, 502);
      const updatedOuter = renderComponentControlled(PanelComponent, outerProps as unknown as Record<string, unknown>);
      const updatedTreeEl = collectElements(updatedOuter, (el) => el.props.view === view)[0]!;
      expect(updatedTreeEl.props.activeEdgeId).toBe(502);

      // 真实行按钮 onClick 直接把该行 edge_id 传进内部 onSource，不依赖 DOM data-*。
      panelHooks.reset();
      const rowOnSource = vi.fn();
      const EvidenceTreeComponent = evidenceTreeEl.type as unknown as AnyComponent;
      const treeDom = renderComponentControlled(EvidenceTreeComponent, {
        ...(evidenceTreeEl.props as unknown as Record<string, unknown>),
        onSource: rowOnSource,
      });
      const rowButtons = collectElements(treeDom, (el) => el.type === "button" && String(el.props.className).startsWith("evidence-row"));
      expect(rowButtons).toHaveLength(2);
      (rowButtons[1]!.props.onClick as () => void)();
      expect(rowOnSource).toHaveBeenCalledWith("src/raw_a.rs", 88, 502);
    } finally {
      panelHooks.reset();
      vi.unstubAllGlobals();
    }
  });

  it("实际 client.source 三种模式初始窗口均为 200 行、上下展开统一 80 行且保留默认展开偏好", async () => {
    const makeSourceClient = (totalLines: number) => {
      const source = vi.fn(async (requestedFile: string, reqStart: number, reqEnd: number) => {
        const start = Math.max(1, reqStart);
        const end = Math.min(totalLines, reqEnd);
        const lines: SourceLine[] = [];
        for (let n = start; n <= end; n++) lines.push({ number: n, text: `pub fn line_${n}() {}` });
        return { file: requestedFile, start, end, total_lines: totalLines, lines, available: true, truncated: start > 1 || end < totalLines };
      });
      const client = {
        mode: "http",
        capabilities: { source: true, gitDiff: false },
        source,
        butterfly: async () => ({ edges: [], nodes: [] }),
      } as unknown as DataClient;
      return { source, client };
    };
    const sourceLinesCount = (tree: ReactElement) => collectElements(tree, (el) => (
      el.type === "div" && typeof el.props.className === "string" && el.props.className.startsWith("source-line")
    )).length;
    const moreButton = (tree: ReactElement, arrow: "↑" | "↓") => collectElements(tree, (el) => (
      el.type === "button" && el.props.className === "source-more-btn" && jsxText(el).startsWith(arrow)
    ))[0];

    const mountSource = async (
      value: InspectorValue | null,
      sourceRequest: { file: string; line: number } | null,
      totalLines: number,
      fullPref = false,
    ) => {
      panelHooks.reset();
      stubBrowserStorage(fullPref);
      const { source, client } = makeSourceClient(totalLines);
      const props = { client, root: "/repo", value, sourceRequest, onSource: noop };
      let tree = renderComponentControlled(PanelComponent, props as unknown as Record<string, unknown>);
      await flushMicrotasks();
      tree = renderComponentControlled(PanelComponent, props as unknown as Record<string, unknown>);
      return { source, props: props as unknown as Record<string, unknown>, tree };
    };

    const rerenderAfterClick = async (button: ReactElement<Record<string, unknown>> | undefined, props: Record<string, unknown>) => {
      expect(button, "期望出现对应方向的展开按钮").toBeDefined();
      (button!.props.onClick as () => void)();
      await flushMicrotasks();
      return renderComponentControlled(PanelComponent, props);
    };

    try {
      // full（文件节点）：行首初始 1–200，向下步长 80。
      const head = await mountSource(
        { type: "node", node: node({ kind: "file", file: "big.rs", line: 1, end_line: 600 }) },
        null, 600,
      );
      expect(head.source.mock.calls[0]).toEqual(["big.rs", 1, 200]);
      expect(sourceLinesCount(head.tree)).toBe(200);
      expect(moreButton(head.tree, "↑")).toBeUndefined();
      const headDown = moreButton(head.tree, "↓")!;
      expect(jsxText(headDown)).toContain("后 80 行");
      const headAfter = await rerenderAfterClick(headDown, head.props);
      expect(head.source.mock.calls[1]).toEqual(["big.rs", 201, 280]);
      expect(sourceLinesCount(headAfter)).toBe(280);

      // full 中部目标行：目标行 300 在 220–419 内且 active，向上也扩 80 行。
      const mid = await mountSource(
        { type: "node", node: node({ kind: "file", file: "big.rs", line: 300, end_line: 310 }) },
        null, 600,
      );
      expect(mid.source.mock.calls[0]).toEqual(["big.rs", 220, 419]);
      const activeLines = collectElements(mid.tree, (el) => el.props.className === "source-line active");
      expect(activeLines).toHaveLength(1);
      expect(jsxText(activeLines[0]!).trim().startsWith("300")).toBe(true);
      const midUp = await rerenderAfterClick(moreButton(mid.tree, "↑"), mid.props);
      expect(mid.source.mock.calls[1]).toEqual(["big.rs", 140, 219]);
      expect(mid.source.mock.calls[1]![2] - mid.source.mock.calls[1]![1] + 1).toBe(80);
      expect(sourceLinesCount(midUp)).toBe(280);

      // 接近行首边界：向上按钮只标剩余可拉行数（19 行），拉取 1–19 后不超 80 且到达顶部后隐藏按钮。
      const nearTop = await mountSource(
        { type: "node", node: node({ kind: "file", file: "big.rs", line: 100, end_line: 105 }) },
        null, 600,
      );
      expect(jsxText(moreButton(nearTop.tree, "↑"))).toContain("前 19 行");
      const topAfter = await rerenderAfterClick(moreButton(nearTop.tree, "↑"), nearTop.props);
      expect(nearTop.source.mock.calls[1]).toEqual(["big.rs", 1, 19]);
      expect(moreButton(topAfter, "↑")).toBeUndefined();

      // evidence 模式：保留模式名但初始也拉 200 行（line-80 起锚，非旧 ±4 的 9 行），向下仍扩 80 行。
      const evidenceMode = await mountSource(
        { type: "edge", title: "A → B", links: [link({ file: "ev.rs", line: 200 })] },
        { file: "ev.rs", line: 200 }, 600,
      );
      expect(evidenceMode.source.mock.calls[0]).toEqual(["ev.rs", 120, 319]);
      expect(evidenceMode.source.mock.calls[0]).not.toEqual(["ev.rs", 196, 204]);
      expect(sourceLinesCount(evidenceMode.tree)).toBe(200);
      const evActive = collectElements(evidenceMode.tree, (el) => el.props.className === "source-line active");
      expect(evActive).toHaveLength(1);
      expect(jsxText(evActive[0]!).trim().startsWith("200")).toBe(true);
      await rerenderAfterClick(moreButton(evidenceMode.tree, "↓"), evidenceMode.props);
      expect(evidenceMode.source.mock.calls[1]).toEqual(["ev.rs", 320, 399]);
      expect(evidenceMode.source.mock.calls[1]![2] - evidenceMode.source.mock.calls[1]![1] + 1).toBe(80);

      // 普通短定义与超长 snippet：初始都实际拉 200 行（不是 endLine+3 的 7–31 行小窗）。
      const shortSnippet = await mountSource(
        { type: "node", node: node({ kind: "function", file: "big.rs", line: 263, end_line: 287 }) },
        null, 600,
      );
      expect(shortSnippet.source.mock.calls[0]).toEqual(["big.rs", 260, 459]);
      expect(shortSnippet.source.mock.calls[0]![2]).not.toBe(290);
      expect(sourceLinesCount(shortSnippet.tree)).toBe(200);

      const longSnippet = await mountSource(
        { type: "node", node: node({ kind: "function", file: "big.rs", line: 10, end_line: 500 }) },
        null, 600,
      );
      expect(longSnippet.source.mock.calls[0]).toEqual(["big.rs", 7, 206]);

      const fullPref = await mountSource(
        { type: "node", node: node({ kind: "function", file: "big.rs", line: 263, end_line: 287 }) },
        null, 600, true,
      );
      expect(fullPref.source.mock.calls[0]).toEqual(["big.rs", 183, 382]);
      const fullToggle = collectElements(fullPref.tree, (el) => el.type === "button" && jsxText(el).includes("查看完整文件"))[0]!;
      expect(fullToggle.props["aria-pressed"]).toBe(true);

      for (const call of [...head.source.mock.calls, ...mid.source.mock.calls, ...evidenceMode.source.mock.calls, ...shortSnippet.source.mock.calls, ...longSnippet.source.mock.calls, ...fullPref.source.mock.calls]) {
        const [, start, end] = call as [string, number, number];
        expect(end - start + 1).toBeLessThanOrEqual(200);
        expect(end - start + 1).not.toBe(500);
        expect(end - start + 1).not.toBe(2000);
      }
    } finally {
      panelHooks.reset();
      vi.unstubAllGlobals();
    }
  });

  it("居中与锚点保持 helper 只改 <pre>.scrollTop，不与原生 scroll anchoring 双重补偿", () => {
    const pre = { scrollTop: 100, clientHeight: 300, getBoundingClientRect: () => ({ top: 50 }) };
    const line = { getBoundingClientRect: () => ({ top: 450, height: 20 }) };
    centerSourceLineInPre(pre as unknown as HTMLPreElement, line as unknown as HTMLDivElement);
    // 100 + (450-50) - (300-20)/2 = 360；此时行中心相对 pre 顶部恰为 150。
    expect(pre.scrollTop).toBe(360);

    // 浏览器原生锚定已把锚定行保持在原位（offset 40 不变）-> 残余 delta 为 0，不再多推 1600px。
    restorePreAnchorPosition(pre as unknown as HTMLPreElement, { getBoundingClientRect: () => ({ top: 90 }) } as unknown as HTMLElement, 40);
    expect(pre.scrollTop).toBe(360);
    // 原生锚定未生效时锚定行在屏幕上被推下 1600px -> 向下滚 +1600px 使其回到原 offset 40。
    restorePreAnchorPosition(pre as unknown as HTMLPreElement, { getBoundingClientRect: () => ({ top: 90 + 1600 }) } as unknown as HTMLElement, 40);
    expect(pre.scrollTop).toBe(360 + 1600);
  });

  it("evidence/snippet/full 新响应都把 active 行居中进 <pre>；80 行展开、重复渲染不回拽且不滚整页", async () => {
    const makeClient = (totalLines: number) => {
      const source = vi.fn(async (file: string, reqStart: number, reqEnd: number) => {
        const start = Math.max(1, reqStart), end = Math.min(totalLines, reqEnd);
        const lines: SourceLine[] = [];
        for (let n = start; n <= end; n++) lines.push({ number: n, text: `line ${n}` });
        return { file, start, end, total_lines: totalLines, lines, available: true, truncated: start > 1 || end < totalLines };
      });
      return { source, client: { mode: "http", capabilities: { source: true, gitDiff: false }, source, butterfly: async () => ({ edges: [], nodes: [] }) } as unknown as DataClient };
    };
    const refOf = (el: ReactElement<Record<string, unknown>>) => (
      (el.props.ref ?? (el as unknown as { ref?: unknown }).ref) as { current: unknown }
    );

    const runScenario = async (
      initialProps: Record<string, unknown>,
      initialBaseOffset: number,
      options?: { expandBoth?: boolean; switchToProps?: Record<string, unknown>; switchBaseOffset?: number },
    ) => {
      panelHooks.reset();
      stubBrowserStorage(false);
      const win = globalThis.window as unknown as Record<string, unknown>;
      win.scrollY = 777;
      const windowScrollTo = vi.fn();
      win.scrollTo = windowScrollTo;

      let baseOffset = initialBaseOffset;
      const anchorLineMock = { getBoundingClientRect: () => ({ top: 140, bottom: 160, height: 20 }) };
      const preMock = {
        scrollTop: 0, clientHeight: 300, scrollHeight: 6000,
        getBoundingClientRect: () => ({ top: 100, bottom: 400, height: 300 }),
        querySelectorAll: () => [anchorLineMock],
      };
      const lineMock = {
        scrollIntoView: vi.fn(),
        getBoundingClientRect: () => ({ top: 100 + baseOffset - preMock.scrollTop, bottom: 100 + baseOffset - preMock.scrollTop + 20, height: 20 }),
      };

      const renderWithMocks = (props: Record<string, unknown>) => {
        panelHooks.setActive(true);
        try {
          panelHooks.takeDirty();
          panelHooks.beginRender();
          const tree = PanelComponent(props);
          const preEl = collectElements(tree, (el) => el.type === "pre")[0]!;
          const activeEl = collectElements(tree, (el) => el.props.className === "source-line active")[0]!;
          refOf(preEl).current = preMock;
          refOf(activeEl).current = lineMock;
          panelHooks.flush();
          return tree;
        } finally {
          panelHooks.setActive(false);
        }
      };

      // 1) 启动初始请求并等响应写入 state；在 flush 滚动 effect 前先挂上 mock refs。
      let tree = renderComponentControlled(PanelComponent, initialProps);
      await flushMicrotasks();
      tree = renderWithMocks(initialProps);
      const activeCenterAfterInitial = (() => { const r = lineMock.getBoundingClientRect(); return r.top + r.height / 2 - 100; })();
      expect(activeCenterAfterInitial).toBeCloseTo(150, 5); // 300px 高的 pre 中心

      const initialCenteredScrollTop = preMock.scrollTop;
      let expandResult: { beforeUpScrollTop: number; afterUpScrollTop: number; beforeDownScrollTop: number; afterDownScrollTop: number; upSpan: number; downSpan: number } | undefined;
      if (options?.expandBoth) {
        const findMore = (arrow: string) => collectElements(tree, (el) => el.type === "button" && el.props.className === "source-more-btn" && jsxText(el).startsWith(arrow))[0]!;
        const sourceMock = (initialProps.client as unknown as { source: ReturnType<typeof vi.fn> }).source;
        const beforeUpScrollTop = preMock.scrollTop, beforeUpCalls = sourceMock.mock.calls.length;
        (findMore("↑").props.onClick as () => void)();
        await flushMicrotasks();
        tree = renderComponentControlled(PanelComponent, initialProps); // 内部 flush effects；mock refs 仍挂在 ref 对象上
        const afterUpScrollTop = preMock.scrollTop;
        const upCall = sourceMock.mock.calls[beforeUpCalls] as [string, number, number];
        const upSpan = upCall[2] - upCall[1] + 1;

        // 在真实 DOM 中向上 prepend 后 rAF 已保持当前视觉位置；模拟组件不把视图拉回居中。
        const beforeDownScrollTop = preMock.scrollTop, beforeDownCalls = sourceMock.mock.calls.length;
        (findMore("↓").props.onClick as () => void)();
        await flushMicrotasks();
        tree = renderComponentControlled(PanelComponent, initialProps);
        const afterDownScrollTop = preMock.scrollTop;
        const downCall = sourceMock.mock.calls[beforeDownCalls] as [string, number, number];
        const downSpan = downCall[2] - downCall[1] + 1;

        // 同一数据重复 render：不产生任何滚动跳动。
        const beforeSameRender = preMock.scrollTop;
        renderComponentControlled(PanelComponent, initialProps);
        expect(preMock.scrollTop).toBe(beforeSameRender);
        expandResult = { beforeUpScrollTop, afterUpScrollTop, beforeDownScrollTop, afterDownScrollTop, upSpan, downSpan };
      }

      let switchedScrollTop: number | undefined;
      if (options?.switchToProps) {
        // 新目标先触发一次加载 render（source 清空但新响应尚未到达，不提前消费标志），再响应并居中。
        renderComponentControlled(PanelComponent, options.switchToProps);
        await flushMicrotasks();
        if (options.switchBaseOffset !== undefined) baseOffset = options.switchBaseOffset;
        renderWithMocks(options.switchToProps);
        switchedScrollTop = preMock.scrollTop;
      }

      expect(lineMock.scrollIntoView).not.toHaveBeenCalled();
      expect(windowScrollTo).not.toHaveBeenCalled();
      expect(win.scrollY).toBe(777);
      return { initialCenteredScrollTop, expandResult, switchedScrollTop, sourceCalls: (initialProps.client as unknown as { source: ReturnType<typeof vi.fn> }).source.mock.calls.length };
    };

    // evidence：初始 200 行（173-80=93 起）居中，展开上下各 80 不拽回；切新目标重新居中。
    const ev = makeClient(600);
    const evProps = { client: ev.client, root: "/repo", value: { type: "edge", title: "A → B", links: [link({ file: "ev.rs", line: 173 })] }, sourceRequest: { file: "ev.rs", line: 173 }, onSource: noop } as unknown as Record<string, unknown>;
    const evRun = await runScenario(evProps, 1530, { expandBoth: true, switchToProps: { ...evProps, sourceRequest: { file: "ev.rs", line: 243 } }, switchBaseOffset: 2230 });
    expect(ev.source.mock.calls[0]).toEqual(["ev.rs", 93, 292]);
    expect(evRun.initialCenteredScrollTop).toBe(1530 - 140);
    expect(evRun.expandResult).toBeDefined();
    // 向上 80 不触发居中 effect（scrollHeight 固定时锚点补偿增量为 0，scrollTop 完全不变）。
    expect(evRun.expandResult!.afterUpScrollTop).toBe(evRun.expandResult!.beforeUpScrollTop);
    expect(evRun.expandResult!.upSpan).toBe(80);
    expect(evRun.expandResult!.downSpan).toBe(80);
    // 切到新行 243：重新居中而非沿用旧位置。
    expect(evRun.switchedScrollTop).toBe(2230 - 140);

    // snippet（function 短定义）：初始 200 行窗口同样居中。
    const sn = makeClient(600);
    const snRun = await runScenario({
      client: sn.client, root: "/repo",
      value: { type: "node", node: node({ kind: "function", file: "fn.rs", line: 263, end_line: 287 }) },
      sourceRequest: null, onSource: noop,
    } as unknown as Record<string, unknown>, 800);
    expect(sn.source.mock.calls[0]).toEqual(["fn.rs", 260, 459]);
    expect(snRun.initialCenteredScrollTop).toBe(800 - 140);

    // full（文件节点行 1 及中部）也不回归居中，且不调用 scrollIntoView。
    const fu = makeClient(600);
    const fuRun = await runScenario({
      client: fu.client, root: "/repo",
      value: { type: "node", node: node({ kind: "file", file: "big.rs", line: 300, end_line: 310 }) },
      sourceRequest: null, onSource: noop,
    } as unknown as Record<string, unknown>, 900);
    expect(fu.source.mock.calls[0]).toEqual(["big.rs", 220, 419]);
    expect(fuRun.initialCenteredScrollTop).toBe(900 - 140);

    panelHooks.reset();
    vi.unstubAllGlobals();
  });
});
