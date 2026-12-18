import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContributingView, DataClient, PathEdge } from "../../api/types";
import { RightInspector } from "./RightInspector";
import type { InspectorNode, InspectorValue } from "../../shared/ui";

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

  it("对象头只说人话：去 group: 前缀与证据徽章，计数改「组文件 / 处引用」，关系胶囊可筛选并带解释", () => {
    const html = markup({ type: "evidence", title: "DSM · karta-core → web", view: evidence });
    expect(html).toContain('class="right-inspector panel evidence-mode"');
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
    expect(html).toContain('<span class="evidence-target" title="arch::architecture_view → types::ArchNode">→ ArchNode</span>');
    // 行内不再重复文件路径前缀。
    expect(html).not.toContain(">arch.rs:412<");
    // 常规「精确」弱化；启发式与构建/开发作用域突出。
    expect(html).toContain('class="evidence-flag confidence-extracted"');
    expect(html).toContain('class="evidence-flag confidence-inferred"');
    expect(html).toContain(">启发式</span>");
    expect(html).toContain('class="evidence-flag scope-build_dev"');
    expect(html).toContain(">构建/开发</span>");
    expect(html).toContain("#7");
    expect(html).toContain("#8");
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
    expect(html).toContain('<span class="evidence-target" title="crates/karta-cli/src/sync.rs::SyncCore::sync → crates/karta-mcp/src/service.rs::QuerySyncHint">→ QuerySyncHint</span>');
    expect(html).toContain('<span class="evidence-target" title="crates/karta-cli/src/sync.rs::SyncCore::sync → crates/karta-mcp/src/service.rs::SyncTelemetry">→ SyncTelemetry</span>');
    expect(html).toContain("#3955");
    expect(html).toContain("#3956");
    expect(html).not.toContain('class="evidence-row active" title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → SyncTelemetry"');
    expect(html).toContain('title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → QuerySyncHint"');
    expect(html).toContain('title="跳到 crates/karta-cli/src/sync.rs:2631 · SyncCore::sync → SyncTelemetry"');
    // 两行同文件同行，但初始只高亮一条原始边（#3955），不再两行同时 active。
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

describe("右侧检视器：三段顺序与唯一源码预览", () => {
  it("对象头 → 证据 → 唯一源码预览依次出现，符号数/LOC 留在对象头", () => {
    const html = renderToStaticMarkup(
      <RightInspector
        client={{
          mode: "http",
          capabilities: { source: true, gitDiff: true },
          source: async () => ({ file: "a.rs", start: 1, end: 1, total_lines: 1, lines: [], available: true, truncated: false }),
        } as unknown as DataClient}
        root="/repo"
        value={{ type: "node", node: node({ symbol_count: 9, loc: 40600, file_count: 12, in_degree: 2, out_degree: 5 }) }}
        sourceRequest={{ file: "a.rs", line: 1 }}
        onSource={noop}
        onClose={noop}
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
      <RightInspector
        client={{ mode: "http", capabilities: { source: true, gitDiff: false } } as unknown as DataClient}
        root="/repo"
        value={{ type: "edge", title: "Contributing · a → b", links: [link(), link({ line: 9 })] }}
        sourceRequest={{ file: "a.rs", line: 7 }}
        onSource={noop}
        onClose={noop}
      />,
    );
    expect((html.match(/class="source-viewer/g) ?? []).length).toBeLessThanOrEqual(1);
    expect((html.match(/class="inspector-section inspector-source"/g) ?? []).length).toBe(1);
  });
});

/** 右栏主标签：Tab1 证据与源码（默认）/ Tab2 域审计（按需出现，与证据互斥显示）。 */
describe("检视器插槽：域审计队列", () => {
  it("传入 auditPanel 时出现「域审计」第二主标签，默认仍停在证据与源码", () => {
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
    expect(withPanel).toContain('class="inspector-main-tabs"');
    expect(withPanel).toMatch(/role="tab"[^>]*aria-selected="true"[^>]*>证据与源码<\/button>/);
    expect(withPanel).toMatch(/role="tab"[^>]*aria-selected="false"[^>]*>域审计<\/button>/);
    // 域审计内容只在切到 Tab2 时出现；默认证据标签仍显示空态，不把队列压在源码上方。
    expect(withPanel).not.toContain("审计队列占位");
    expect(withPanel).toContain("inspector-empty");

    const customLabel = renderToStaticMarkup(
      <RightInspector
        client={panelClient}
        root="/repo"
        value={null}
        sourceRequest={null}
        onSource={() => undefined}
        onClose={() => undefined}
        auditLabel="错放明细"
        auditPanel={<section className="alluvial-misplaced">错放占位</section>}
      />,
    );
    expect(customLabel).toMatch(/role="tab"[^>]*aria-selected="false"[^>]*>错放明细<\/button>/);
    expect(customLabel).not.toContain(">域审计<");
    expect(customLabel).not.toContain("错放占位");
    expect(customLabel).toContain("证据与源码");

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
    expect(withoutPanel).not.toContain("inspector-main-tabs");
    expect(withoutPanel).not.toContain(">域审计<");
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

describe("右侧检视器：Alluvial 合成节点不再伪造数据", () => {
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
describe("检视器：缺失规则原文", () => {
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
    expect(html).toContain("right-inspector panel rule-mode");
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
