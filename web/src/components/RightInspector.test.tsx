import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContributingView, DataClient, PathEdge } from "../api/types";
import { RightInspector } from "./RightInspector";
import type { InspectorNode, InspectorValue } from "./ui";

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
    <RightInspector
      client={client}
      root="E:/repo"
      value={value}
      sourceRequest={null}
      onSource={noop}
      onClose={noop}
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

describe("右侧检视器：源码 | 引用 双标签与跨视图枢纽", () => {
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
    expect(html).toContain("聚焦蝴蝶流");
    expect(html).toContain("查看爆炸半径");
    expect(html).toContain("追踪执行流");
    // 后端模式（http/wasm）不再作为调试标签裸露在标题栏。
    expect(html).not.toContain(">http<");
    expect(html).not.toContain(">wasm<");
  });

  it("非可执行符号没有「追踪执行流」；容器节点降级成只读度数且不给空引用页", () => {
    const struct = markup({ type: "node", node: node({ kind: "struct", in_degree: 1 }) }, handlers);
    expect(struct).toContain("聚焦蝴蝶流");
    expect(struct).not.toContain("追踪执行流");
    expect(struct).toContain("结构体");

    const group = markup({ type: "node", node: node({ id: "group:crates", kind: "group", in_degree: 4, out_degree: 2 }) }, handlers);
    expect(group).not.toContain('class="inspector-actions"');
    expect(group).not.toContain("聚焦蝴蝶流");
    expect(group).not.toContain("查看爆炸半径");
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
              { label: "web/src/components/ui.ts" },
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
describe("右侧检视器：v1 证据树（Package → FilePair → file:line）", () => {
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

  it("逐层渲染包对 / 文件对 / 调用点，并标出来源精度与作用域", () => {
    const html = markup({ type: "evidence", title: "DSM · karta-core → web", view: evidence });
    expect(html).toContain('class="right-inspector panel evidence-mode"');
    expect(html).toContain('class="evidence-tree"');
    expect(html).toContain("karta-core");
    expect(html).toContain("web");
    expect(html).toContain("1 文件对");
    expect(html).toContain("arch.rs");
    expect(html).toContain("types.ts");
    expect(html).toContain("接口调用");
    // 12 个调用点里只带回 2 条：截断要明说，不能假装完整。
    expect(html).toContain("12 调用点");
    expect(html).toContain("已截断");
    expect(html).toContain("契约锚定");
    expect(html).toContain("推测");
    expect(html).toContain("生产");
    expect(html).toContain("构建/开发");
    expect(html).toContain("#7");
    // 证据模式没有节点/引用双标签：这里只讲证据与源码。
    expect(html).not.toContain('class="inspector-tabs"');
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

/** Phase 2：域审计队列通过 `auditPanel` 槽位挂在检视器顶部，不影响原有源码/引用面板。 */
describe("检视器插槽：域审计队列", () => {
  it("传入 auditPanel 时渲染在空态之前；不传时不出现任何审计节点", () => {
    const panelClient = {
      mode: "http",
      capabilities: { source: false, gitDiff: false },
      source: async () => ({ file: "a.rs", start: 1, end: 1, total_lines: 1, lines: [], available: true, truncated: false }),
      butterfly: async () => ({ edges: [] }),
    } as unknown as DataClient;
    const withPanel = renderToStaticMarkup(
      <RightInspector
        client={panelClient}
        root="/repo"
        value={null}
        sourceRequest={null}
        onSource={() => undefined}
        onClose={() => undefined}
        auditPanel={<section className="domain-audit-queue">审计队列占位</section>}
      />,
    );
    expect(withPanel).toContain("审计队列占位");
    expect(withPanel.indexOf("审计队列占位")).toBeLessThan(withPanel.indexOf("inspector-empty"));

    const withoutPanel = renderToStaticMarkup(
      <RightInspector
        client={panelClient}
        root="/repo"
        value={null}
        sourceRequest={null}
        onSource={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(withoutPanel).not.toContain("domain-audit-queue");
    expect(withoutPanel).toContain("inspector-empty");
  });
});

/** Phase 3：业务流程节点在检视器里展示谓词、终态、多态消歧与副作用（含回滚风险）。 */
describe("检视器：业务流程节点事实", () => {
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
      <RightInspector
        client={client}
        root="/repo"
        value={folded}
        sourceRequest={null}
        onSource={noop}
        onClose={noop}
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
