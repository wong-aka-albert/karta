import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient } from "../../api/types";
import type { InspectorNode } from "../../shared/ui";
import { RightShell } from "./RightShell";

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

const shellSource = () => readFileSync(
  fileURLToPath(new URL("./RightShell.tsx", import.meta.url)),
  "utf8",
);

describe("RightShell：纯外壳（40px 标题与关闭、固定承载 SourceEvidencePanel）", () => {
  it("没有 detail 时不显示主 Tab，直接渲染 SourceEvidencePanel", () => {
    const html = renderToStaticMarkup(
      <RightShell
        client={client}
        root="E:/repo"
        value={{ type: "node", node: node() }}
        sourceRequest={null}
        onSource={noop}
        onClose={noop}
      />,
    );
    expect(html).toContain("right-shell");
    expect(html).toContain('class="panel-heading"');
    expect(html).toContain('aria-label="收起检视器"');
    expect(html).toContain("panel-close");
    expect(html).toContain("architecture_view");
    expect(html).toContain("source-evidence-panel");
    expect(html).not.toContain("inspector-main-tabs");
    expect(html).not.toContain('aria-label="右栏视图"');
    // 节点内部通用「源码 | 引用」双标签属于 SourceEvidencePanel 自身能力，不属于外壳主 Tab。
    expect(html).not.toContain("right-detail-tab");
  });

  it("固定承载 SourceEvidencePanel 并透传 root/client 与跨视图跳转回调", () => {
    const html = renderToStaticMarkup(
      <RightShell
        client={client}
        root="E:/repo"
        value={{ type: "node", node: node({ in_degree: 1, out_degree: 2 }) }}
        sourceRequest={null}
        onSource={noop}
        onClose={noop}
        title="对象详情"
        onFocusButterfly={noop}
        onBlast={noop}
        onTraceFlow={noop}
      />,
    );
    expect(html).toContain("对象详情");
    expect(html).toContain('href="vscode://file/E:/repo/crates/karta-core/src/view/arch.rs:41"');
    expect(html).toContain("蝴蝶流");
    expect(html).toContain("影响面");
    expect(html).toContain("执行流");

    const source = shellSource();
    expect(source).toContain("<SourceEvidencePanel");
    expect(source).toContain("onFocusButterfly={onFocusButterfly}");
    expect(source).toContain("onBlast={onBlast}");
    expect(source).toContain("onTraceFlow={onTraceFlow}");
    expect(source).toContain("onExpandPure={onExpandPure}");
    expect(source).not.toContain("RightInspector");
    expect(source).not.toMatch(/switch\s*\(\s*view\s*\)/);
    for (const legacy of ["auditPanel", "auditLabel", "defaultMainTab", "auditFocusToken"]) {
      expect(source).not.toContain(legacy);
    }
  });
});

describe("RightShell：可选 detail 双 Tab（专用档案 | 证据与源码）", () => {
  const detail = {
    label: "接口档案",
    node: <section className="dossier-stub">端点档案正文</section>,
  };

  it("有 detail 时显示双 Tab，顺序固定为 专用档案 在前、证据与源码 在后，默认停在证据", () => {
    const html = renderToStaticMarkup(
      <RightShell
        client={client}
        root="/repo"
        value={null}
        sourceRequest={null}
        onSource={noop}
        onClose={noop}
        detail={detail}
      />,
    );
    expect(html).toContain('class="inspector-main-tabs right-shell-tabs"');
    expect(html.indexOf(">接口档案</button>")).toBeLessThan(html.indexOf(">证据与源码</button>"));
    expect(html).toMatch(/role="tab"[^>]*aria-selected="false"[^>]*>接口档案<\/button>/);
    expect(html).toMatch(/role="tab"[^>]*aria-selected="true"[^>]*>证据与源码<\/button>/);
    expect(html).not.toContain("端点档案正文");
    expect(html).toContain("source-evidence-panel");
    expect(html).toContain("inspector-empty");
  });

  it("detail.initiallyActive=true 时默认显示专用档案，双 Tab 顺序不变", () => {
    const html = renderToStaticMarkup(
      <RightShell
        client={client}
        root="/repo"
        value={null}
        sourceRequest={null}
        onSource={noop}
        onClose={noop}
        detail={{ ...detail, initiallyActive: true }}
      />,
    );
    expect(html.indexOf(">接口档案</button>")).toBeLessThan(html.indexOf(">证据与源码</button>"));
    expect(html).toMatch(/role="tab"[^>]*aria-selected="true"[^>]*>接口档案<\/button>/);
    expect(html).toMatch(/role="tab"[^>]*aria-selected="false"[^>]*>证据与源码<\/button>/);
    expect(html).toContain("端点档案正文");
    expect(html).toContain('role="tabpanel" aria-label="接口档案"');
    expect(html).not.toContain("source-evidence-panel");
  });

  it("detail 为空（undefined/null 透传）时回退到纯 SourceEvidencePanel，不残留 Tab", () => {
    const html = renderToStaticMarkup(
      <RightShell
        client={client}
        root="/repo"
        value={null}
        sourceRequest={null}
        onSource={noop}
        onClose={noop}
        detail={undefined}
        detailFocusToken={3}
      />,
    );
    expect(html).not.toContain("inspector-main-tabs");
    expect(html).toContain("source-evidence-panel");
  });

  it("支持 evidenceFocusToken / detailFocusToken 递增令牌切换标签，且 detailFocusToken 在无 detail 时不切换", () => {
    const source = shellSource();
    expect(source).toContain("setMainTab(\"evidence\")");
    expect(source).toContain("setMainTab(\"detail\")");
    expect(source).toMatch(/evidenceFocusRef\.current = evidenceFocusToken;\s*setMainTab\("evidence"\)/);
    expect(source).toMatch(/detailFocusRef\.current = detailFocusToken;\s*if \(hasDetail\) setMainTab\("detail"\)/);
  });
});

describe("RightShell 长路径与长签名防溢出契约", () => {
  it("CSS 强制右栏容器、双 Tab、对象头与签名折行/省略且不撑出容器", () => {
    const css = readFileSync(
      fileURLToPath(new URL("../../styles/workbench-layout.css", import.meta.url)),
      "utf8",
    );
    expect(css).toMatch(/\.right-shell\s*\{[^}]*min-width:\s*0[^}]*overflow-x:\s*hidden/s);
    expect(css).toMatch(/\.right-shell > \.panel-heading\s*\{[^}]*height:\s*40px/s);
    expect(css).toMatch(/\.right-shell-tabs|\.inspector-main-tabs button\s*\{[^}]*min-width:\s*0[^}]*overflow:\s*hidden[^}]*text-overflow:\s*ellipsis/s);
    expect(css).toMatch(/\.source-evidence-panel \.definition-title strong\s*\{[^}]*min-width:\s*0[^}]*overflow-wrap:\s*anywhere/s);
    expect(css).toMatch(/\.source-evidence-panel \.signature-card\s*\{[^}]*max-width:\s*100%[^}]*overflow-wrap:\s*anywhere/s);
    expect(css).toMatch(/\.inspector-sections\s*\{[^}]*min-width:\s*0[^}]*overflow-x:\s*hidden/s);

    const panels = readFileSync(
      fileURLToPath(new URL("../../styles/panels.css", import.meta.url)),
      "utf8",
    );
    expect(panels).toMatch(/\.signature-card\s*\{[^}]*white-space:\s*pre-wrap[^}]*overflow-wrap:\s*anywhere/s);
    expect(panels).toMatch(/\.scope-card, \.location-card\s*\{[^}]*overflow-wrap:\s*anywhere/s);
  });
});
