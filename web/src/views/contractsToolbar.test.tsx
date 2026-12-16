import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ContractPartyNode, ContractsView as ContractsViewModel } from "../api/types";
import { defaultRecipe } from "../state/recipe";
import { ContractsToolbar } from "./ContractsToolbar";

const noop = () => {};

function fixture(): ContractsViewModel {
  return {
    summary: {
      total_endpoints: 4,
      connected_count: 3,
      dangling_client_count: 1,
      orphan_server_count: 0,
    },
    client_groups: [],
    server_groups: [],
    endpoints: [],
    parties: [],
    edges: [],
    truncated: false,
    total_count: 4,
  };
}

function party(overrides: Partial<ContractPartyNode> = {}): ContractPartyNode {
  return {
    side: "server",
    container_id: "container:crates/karta-viz-server",
    id: "crates/karta-viz-server/src/api.rs::Bridge::api",
    label: "Bridge::api",
    kind: "method",
    file: "karta-viz-server/src/api.rs",
    line: 42,
    ...overrides,
  };
}

function markup(handler: ContractPartyNode | null, data: ContractsViewModel = fixture()): string {
  return renderToStaticMarkup(
    <ContractsToolbar
      recipe={{ ...defaultRecipe(), view: "contracts" }}
      data={data}
      handler={handler}
      onRecipe={noop}
      onResetLayout={noop}
      canResetLayout={false}
    />,
  );
}

describe("接口契约兼容摘要条：只组合共享 ViewHeader", () => {
  it("选中服务端 Handler 时，在画布头主动作槽出现「展开执行流 →」", () => {
    const html = markup(party());
    expect(html.startsWith('<header class="view-header">')).toBe(true);
    expect(html).not.toContain("business-toolbar");
    expect(html).not.toContain("接口契约与跨端通信");
    expect(html).toContain('class="view-action"');
    expect(html).toContain("展开执行流 →");
    expect(html).toContain("以 Bridge::api 为入口展开执行流");
    expect(html).toContain("✓ 3 · ⚠ 1 · ○ 0");
    // 筛选、重置筛选、重置布局分别在左栏与左下角控制岛，不再堆在摘要条里。
    expect(html).not.toContain("仅已联通");
    expect(html).not.toContain("重置筛选");
    expect(html).not.toContain("重置布局");
    expect(html).not.toContain('class="contract-protocols"');
  });

  it("未选中可执行服务端 Handler 时不渲染跨视图动作槽", () => {
    for (const handler of [null, party({ side: "client" }), party({ kind: "file" })]) {
      const html = markup(handler);
      expect(html).not.toContain("view-action");
      expect(html).not.toContain("展开执行流");
      expect(html).not.toContain("view-header-primary");
      expect(html).toContain('class="metrics-pill"');
    }
  });

  it("截断时保留独立 banner 槽，动作不占第二行", () => {
    const data = { ...fixture(), truncated: true, total_count: 40 };
    const html = markup(party(), data);
    expect(html).toContain("显示 0/40 端点");
    expect(html).toContain('class="view-banner warning"');
    expect(html).toContain("展开执行流 →");
    expect(html).not.toContain("business-toolbar");
  });
});
