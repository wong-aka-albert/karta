import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataModelView as DataModelProjection, ViewFilters } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { DataModelControls } from "./DataModelControls";
import { richDataModelFixture } from "../../state/dataModelFixture";

const noop = () => {};
interface HostElement extends ReactElement { props: Record<string, unknown> & { children?: ReactNode } }

function hostElements(node: ReactNode): HostElement[] {
  if (Array.isArray(node)) return node.flatMap(hostElements);
  if (!isValidElement(node)) return [];
  const element = node as HostElement;
  const self = typeof element.type === "string" ? [element] : [];
  return [...self, ...hostElements(element.props.children)];
}

function recipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "data_model", ...overrides };
}

function renderControls(options: { view?: DataModelProjection | null; recipe?: ViewRecipe; filters?: ViewFilters } = {}) {
  return renderToStaticMarkup(
    <DataModelControls
      view={options.view === undefined ? richDataModelFixture : options.view}
      recipe={options.recipe ?? recipe()}
      onRecipe={noop}
      filters={options.filters ?? defaultRecipe().filters}
    />,
  );
}

function controlsElement(currentRecipe: ViewRecipe, onRecipe: (next: ViewRecipe) => void, view: DataModelProjection = richDataModelFixture) {
  return DataModelControls({ view, recipe: currentRecipe, onRecipe });
}

describe("DataModelControls v2 左栏", () => {
  it("顺序固定：唯一搜索 → 动态风险芯片 → 默认折叠解析选项 → 单行表目录；无模式切刀", () => {
    const html = renderControls();
    expect(html).not.toContain("读写所有权");
    expect(html).not.toContain("外键关系图 (ERD)");
    const searchIdx = html.indexOf("搜索表名、列或读写函数");
    const chipIdx = html.indexOf('aria-label="数据表风险筛选"');
    const parseIdx = html.indexOf("aria-label=\"解析选项\"");
    const dirIdx = html.indexOf('aria-label="数据表目录"');
    expect(searchIdx).toBeGreaterThan(0);
    expect(searchIdx).toBeLessThan(chipIdx);
    expect(chipIdx).toBeLessThan(parseIdx);
    expect(parseIdx).toBeLessThan(dirIdx);
    expect(html.match(/type="text"/g)).toHaveLength(1);
    expect(html).not.toContain('aria-label="清空搜索"');
    const details = hostElements(controlsElement(recipe(), noop)).find((node) => node.type === "details")!;
    expect(details.props.open).toBeUndefined();
    expect(details.props.className).toBe("advanced-section");
  });

  it("风险芯片只显示命中 >0 的维度：多域共写 2 / 隐式表 2；零风险仓库不渲染芯片", () => {
    const html = renderControls();
    expect(html).toContain("多域共写");
    expect(html).toContain("隐式表");
    const zero = {
      ...richDataModelFixture,
      summary: { ...richDataModelFixture.summary, shared_write_count: 0, implicit_count: 0 },
      tables: richDataModelFixture.tables.filter((table) => !table.is_shared_write && !table.is_implicit),
    };
    const zeroHtml = renderControls({ view: zero });
    expect(zeroHtml).not.toContain('aria-label="数据表风险筛选"');
  });

  it("搜索输入写 dataSearch 且保留当前 L3/画布形态；× 只清搜索；不触发解析 dirty", () => {
    const recipes: ViewRecipe[] = [];
    const withSearch = recipe({ dataSearch: "orders", dataDisplay: "table", dataFocusTable: "table:orders" });
    const html = renderControls({ recipe: withSearch });
    expect(html).toContain('aria-label="清空搜索"');
    expect(html).not.toContain("已调整");
    const element = controlsElement(withSearch, (next) => recipes.push(next));
    const input = hostElements(element).find((node) => node.type === "input" && node.props.type === "text")!;
    (input.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "email" } });
    expect(recipes[0]).toMatchObject({ dataSearch: "email", dataDisplay: "table", dataFocusTable: "table:orders" });
    const clearBtn = hostElements(element).find((node) => node.type === "button" && node.props["aria-label"] === "清空搜索")!;
    (clearBtn.props.onClick as () => void)();
    expect(recipes[1]).toMatchObject({ dataSearch: "", dataDisplay: "table" });
    // 目录过滤只改搜索值，不强制跳层或重置画布形态。
    expect(recipes[0]!.dataDisplay).toBe("table");
  });

  it("风险芯片互斥切换：开启共写关闭隐式，开启隐式关闭共写；不改搜索", () => {
    const recipes: ViewRecipe[] = [];
    const current = recipe({ dataSearch: "order", dataImplicitOnly: true });
    const element = controlsElement(current, (next) => recipes.push(next));
    const shared = hostElements(element).find((node) => node.type === "button" && String(node.props.title).includes("只显示被 2 个"))!;
    (shared.props.onClick as () => void)();
    expect(recipes[0]).toMatchObject({ dataSharedWritesOnly: true, dataImplicitOnly: false, dataSearch: "order" });
    const next = controlsElement(recipes[0]!, (value) => recipes.push(value));
    const implicit = hostElements(next).find((node) => node.type === "button" && String(node.props.title).includes("隐式表；"))!;
    (implicit.props.onClick as () => void)();
    expect(recipes[1]).toMatchObject({ dataImplicitOnly: true, dataSharedWritesOnly: false, dataSearch: "order" });
  });

  it("目录：高风险置顶单行表名 + 共写红标/隐式虚线标，仅两枚徽章；点击任意表直接进 L3", () => {
    const html = renderControls();
    const rows = [...html.matchAll(/data-table-id="([^"]+)"/g)].map((match) => match[1]);
    expect(rows).toEqual(["table:audit_logs", "table:orders", "table:idempotency_keys", "table:order_items", "table:users"]);
    expect(html).toContain(">共写<");
    expect(html).toContain(">隐式<");
    expect(html).not.toContain("展开1跳ERD");
    expect(html).not.toContain("展开2跳ERD");
    const recipes: ViewRecipe[] = [];
    const element = controlsElement(recipe({ dataDisplay: "overview" }), (next) => recipes.push(next));
    const row = hostElements(element).find((node) => node.type === "button" && node.props["data-table-id"] === "table:users")!;
    (row.props.onClick as () => void)();
    expect(recipes[0]).toMatchObject({ dataDisplay: "table", dataFocusTable: "table:users" });
    expect(recipes[0]!.dataSearch).toBe("");
  });

  it("解析选项固定两行；dirty 显示已调整，重置内联在 summary 最右并阻止折展，恢复不碰搜索/焦点", () => {
    const clean = recipe({ dataDisplay: "table", dataFocusTable: "table:orders", dataSearch: "orders" });
    expect(renderControls({ recipe: clean, filters: { ...clean.filters, extracted_only: true } })).toContain("解析选项 · 已调整");
    const dirty = { ...clean, dataHideTests: false };
    const recipes: ViewRecipe[] = [];
    const element = controlsElement(dirty, (next) => recipes.push(next));
    const all = hostElements(element);
    const details = all.find((node) => node.type === "details")!;
    const summary = hostElements(details.props.children).find((node) => node.type === "summary")!;
    const summaryButtons = hostElements(summary.props.children).filter((node) => node.type === "button");
    expect(summaryButtons).toHaveLength(1);
    const reset = summaryButtons[0]!;
    expect(String(reset.props.className)).toContain("data-parse-reset");
    expect(reset.props.children).toBe("重置");
    // 重置必须位于 <summary> 内部（标题行最右），不能动态插入抽屉底部。
    expect(hostElements(details.props.children).filter((node) => node.type === "button")).toHaveLength(1);
    const body = all.find((node) => node.type === "div" && node.props.className === "advanced-body")!;
    const bodyElements = hostElements(body.props.children);
    expect(bodyElements.filter((node) => node.type === "input" && node.props.type === "checkbox")).toHaveLength(2);
    expect(bodyElements.filter((node) => node.type === "button")).toHaveLength(0);
    let prevented = false;
    let stopped = false;
    (reset.props.onClick as (event: { preventDefault(): void; stopPropagation(): void }) => void)({
      preventDefault: () => { prevented = true; },
      stopPropagation: () => { stopped = true; },
    });
    expect(prevented).toBe(true);
    expect(stopped).toBe(true);
    expect(recipes[0]).toMatchObject({
      dataHideTests: true,
      dataSearch: "orders",
      dataDisplay: "table",
      dataFocusTable: "table:orders",
      filters: { ...dirty.filters, extracted_only: false },
    });
    expect(renderControls({ recipe: clean })).toContain("解析选项");
    expect(renderControls({ recipe: clean })).not.toContain("已调整");
    expect(renderControls({ recipe: clean })).not.toContain("data-parse-reset");
    expect(renderControls({ recipe: clean })).not.toContain("恢复默认");
  });
});
