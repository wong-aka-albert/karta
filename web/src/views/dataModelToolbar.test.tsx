import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataModelView, DataTableNode } from "../api/types";
import { defaultRecipe } from "../state/recipe";
import { DataModelToolbar } from "./DataModelToolbar";

const noop = () => {};

function table(overrides: Partial<DataTableNode> = {}): DataTableNode {
  return {
    id: "table:orders",
    label: "orders",
    ownership_status: "shared_write",
    file: "db/migrations/001_init.sql",
    line: 12,
    signature: "id: bigint PK, user_id: bigint FK",
    columns_summary: "id: bigint PK, user_id: bigint FK",
    is_implicit: false,
    is_shared_write: true,
    read_count: 3,
    write_count: 4,
    writer_groups: ["crates/orders", "crates/billing"],
    reader_groups: ["crates/reports"],
    foreign_key_out_count: 1,
    foreign_key_in_count: 0,
    degree: 8,
    hop: 0,
    container_id: "container:db",
    group: "db",
    ...overrides,
  };
}

function fixture(overrides: Partial<DataModelView> = {}): DataModelView {
  return {
    mode: "ownership",
    erd_hops: 1,
    summary: {
      total_tables: 7,
      shared_write_count: 2,
      implicit_count: 1,
      single_owner_count: 3,
      read_only_count: 2,
      foreign_key_count: 5,
    },
    containers: [],
    tables: [table()],
    parties: [],
    edges: [],
    truncated: false,
    total_count: 7,
    hints: [],
    ...overrides,
  };
}

interface Options {
  table?: DataTableNode | null;
  view?: Partial<DataModelView>;
  recipe?: Partial<ReturnType<typeof defaultRecipe>>;
  canResetLayout?: boolean;
}

function markup({ table: selected = null, view, recipe, canResetLayout = false }: Options = {}): string {
  return renderToStaticMarkup(
    <DataModelToolbar
      recipe={{ ...defaultRecipe(), view: "data_model", ...recipe }}
      data={fixture(view)}
      table={selected}
      onRecipe={noop}
      onResetLayout={noop}
      canResetLayout={canResetLayout}
      onImpact={noop}
    />,
  );
}

describe("数据模型兼容摘要条：只组合共享 ViewHeader", () => {
  it("只留摘要胶囊与主动作槽，模式和筛选归左栏、重置布局归控制岛", () => {
    const html = markup();
    expect(html.startsWith('<header class="view-header">')).toBe(true);
    expect(html).not.toContain("business-toolbar");
    expect(html).not.toContain("DATA MODEL");
    expect(html).not.toContain("表读写所有权");
    expect(html).not.toContain("所有权");
    expect(html).not.toContain("局部 ERD");
    expect(html).toContain("1/7 表 · 0 关系");
    expect(html).toContain('class="metrics-pill"');
    expect(html).not.toContain('class="contract-field"');
    expect(html).not.toContain('class="data-hops"');
    expect(html).not.toContain("仅多域共写");
    expect(html).not.toContain("重置筛选");
    expect(html).not.toContain("重置布局");
  });

  it("未选中表时不渲染影响面；选中表时给出真实影响面动作（不再叫 Blast Radius）", () => {
    expect(markup()).not.toContain("影响面");
    const selected = markup({ table: table() });
    expect(selected).toContain("view-action");
    expect(selected).toContain(">影响面</button>");
    expect(selected).toContain("以 table:orders 为震源运行真实影响面查询");
    expect(selected).not.toContain("Blast Radius");
  });

  it("截断口径收进摘要浮层，标签写明表数（未展开面板时由摘要呈现）", () => {
    const html = markup({ view: { truncated: true, total_count: 40 }, table: table() });
    expect(html).toContain("1/40 表 · 0 关系");
    expect(html).toContain("影响面");
    expect(html).not.toContain("business-toolbar");
  });
});
