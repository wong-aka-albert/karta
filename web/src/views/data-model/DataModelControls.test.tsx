import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataModelView as DataModelProjection, ViewFilters } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { DataModelControls } from "./DataModelControls";
import { richDataModelFixture, richErdFixture } from "./fixtures";
import { sliceDataModelView, dataSliceFilters } from "./dataModelSlice";

const noop = () => {};

interface HostElement extends ReactElement {
  props: Record<string, unknown> & { children?: ReactNode };
}

function hostElements(node: ReactNode): HostElement[] {
  if (Array.isArray(node)) return node.flatMap(hostElements);
  if (!isValidElement(node)) return [];
  const element = node as HostElement;
  const self = typeof element.type === "string" ? [element] : [];
  return [...self, ...hostElements(element.props.children)];
}

function textOf(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (!isValidElement(node)) return "";
  return textOf((node as HostElement).props.children);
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
  return DataModelControls({
    view,
    recipe: currentRecipe,
    onRecipe,
  });
}

describe("DataModelControls 自治左栏（非空夹具）", () => {
  it("顺序：模式切换在最前 → 唯一搜索 → 风险芯片 → 单行表目录 → 底部默认折叠解析选项", () => {
    const html = renderControls();
    const modeIdx = html.indexOf("读写所有权");
    const searchIdx = html.indexOf("搜索表名、列或读写函数");
    const dirIdx = html.indexOf('aria-label="数据表目录"');
    const parseIdx = html.lastIndexOf("解析选项");
    expect(modeIdx).toBeGreaterThan(0);
    expect(modeIdx).toBeLessThan(searchIdx);
    expect(searchIdx).toBeLessThan(dirIdx);
    expect(dirIdx).toBeLessThan(parseIdx);

    // 唯一搜索框为 type=text，默认无值时无 × 清除按钮
    expect(html.match(/type="text"/g)).toHaveLength(1);
    expect(html).not.toContain('aria-label="清空搜索"');

    // 解析选项默认折叠（<details> 无 open 属性）
    const element = controlsElement(recipe(), noop);
    const details = hostElements(element).find((node) => node.type === "details")!;
    expect(details.props.open).toBeUndefined();
  });

  it("无焦点 ID 输入、无作用域前缀框、无 limit 数字框", () => {
    const html = renderControls();
    expect(html).not.toContain("作用域");
    expect(html).not.toContain('type="number"');
    expect(html).not.toContain('placeholder="table:orders"');
    expect(html).not.toContain("焦点表（");
    expect(html).not.toContain('aria-label="焦点表"');
  });

  it("搜索即时写 dataSearch，命中 × 清空；不触发解析抽屉 dirty", () => {
    const recipes: ViewRecipe[] = [];
    const withSearch = recipe({ dataSearch: "orders" });
    const html = renderControls({ recipe: withSearch });
    expect(html).toContain('aria-label="清空搜索"');
    expect(html).not.toContain("已调整");

    const element = controlsElement(withSearch, (next) => recipes.push(next));
    const input = hostElements(element).find((node) => node.type === "input" && node.props.type === "text")!;
    (input.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "email" } });
    expect(recipes[0]).toMatchObject({ dataSearch: "email", dataMode: "ownership" });

    const clearBtn = hostElements(element).find(
      (node) => node.type === "button" && node.props["aria-label"] === "清空搜索",
    )!;
    (clearBtn.props.onClick as () => void)();
    expect(recipes[1]).toMatchObject({ dataSearch: "" });
  });

  it("风险芯片只在命中或激活时显示，计数来自同代投影 summary", () => {
    const html = renderControls();
    expect(html).toContain('aria-label="数据表风险筛选"');
    expect(html).toContain("多域共写");
    expect(html).toContain("隐式表");

    // 零风险非空投影不渲染两枚芯片
    const zeroRiskView: DataModelProjection = {
      ...richDataModelFixture,
      tables: richDataModelFixture.tables.filter((t) => !t.is_shared_write && !t.is_implicit),
      summary: { ...richDataModelFixture.summary, shared_write_count: 0, implicit_count: 0, total_tables: 3 },
    };
    const zeroHtml = renderControls({ view: zeroRiskView });
    expect(zeroHtml).not.toContain('aria-label="数据表风险筛选"');
    expect(zeroHtml).not.toContain("多域共写");

    // 激活芯片即使交叉筛选下计数为 0 也保留，确保可退出
    const activeHtml = renderControls({
      recipe: recipe({ dataImplicitOnly: true }),
      view: sliceDataModelView(richDataModelFixture, dataSliceFilters({ dataSearch: "", dataImplicitOnly: true, dataSharedWritesOnly: false })),
    });
    expect(activeHtml).toContain('aria-pressed="true"');
  });

  it("风险互斥：点多域共写关闭隐式表；点隐式表关闭多域共写；再点取消自身", () => {
    const recipes: ViewRecipe[] = [];
    const findChip = (element: ReactNode, label: string) => hostElements(element).find(
      (node) => node.type === "button" && node.props.className?.toString().includes("contract-signal-chip") && textOf(node).startsWith(label),
    )!;

    let element = controlsElement(recipe({ dataImplicitOnly: true }), (next) => recipes.push(next));
    (findChip(element, "多域共写").props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataSharedWritesOnly: true, dataImplicitOnly: false });

    element = controlsElement(recipe({ dataSharedWritesOnly: true }), (next) => recipes.push(next));
    (findChip(element, "隐式表").props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataImplicitOnly: true, dataSharedWritesOnly: false });

    element = controlsElement(recipe({ dataImplicitOnly: true }), (next) => recipes.push(next));
    (findChip(element, "隐式表").props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataImplicitOnly: false, dataSharedWritesOnly: false });
  });

  it("单行表目录：高亮共写/隐式且不加中性标签；点击写 dataFocusTable，ERD 保持 1–2 跳", () => {
    const html = renderControls();
    const rows = html.match(/data-table-id="table:/g) ?? [];
    expect(rows).toHaveLength(5);
    // 中性表行只显示表名，不贴「单域持有」「只读」标签墙（卡片 class 除外，这里检查目录文本）
    const dirStart = html.indexOf('aria-label="数据表目录"');
    const dirHtml = html.slice(dirStart, html.indexOf("解析选项", dirStart));
    expect(dirHtml).not.toContain("单域持有");
    expect(dirHtml).toContain("共写");
    expect(dirHtml).toContain("隐式");

    const recipes: ViewRecipe[] = [];
    const ownershipEl = controlsElement(recipe({ dataMode: "ownership" }), (next) => recipes.push(next));
    const userRow = hostElements(ownershipEl).find(
      (node) => node.type === "button" && node.props["data-table-id"] === "table:users",
    )!;
    (userRow.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataMode: "ownership", dataFocusTable: "table:users" });

    const erdEl = controlsElement(recipe({ dataMode: "erd", dataErdHops: 2 }), (next) => recipes.push(next));
    const erdUsersRow = hostElements(erdEl).find(
      (node) => node.type === "button" && node.props["data-table-id"] === "table:users",
    )!;
    (erdUsersRow.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataMode: "erd", dataFocusTable: "table:users", dataErdHops: 2 });

    // ERD 跳数切换与 ownership 不显示跳数控件
    expect(html).not.toContain('aria-label="ERD 跳数"');
    const erdHtml = renderControls({ view: richErdFixture, recipe: recipe({ dataMode: "erd", dataFocusTable: "table:orders" }) });
    expect(erdHtml).toContain('aria-label="ERD 跳数"');
    const erdButtons = hostElements(erdEl).filter((node) => node.type === "button" && textOf(node) === "2 跳");
    (erdButtons[0]!.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataErdHops: 2 });
  });

  it("目录搜索切片后目录行与切片表完全一致（图/目录同口径），接受 onDataData 原始投影自行切片", () => {
    const r = recipe({ dataSearch: "listUsers" });
    const sliced = sliceDataModelView(richDataModelFixture, dataSliceFilters(r));
    // 直接传原始 core 投影（onDataData 的真实上报形态），左栏内部按 recipe 切出同样目录
    const html = renderControls({ view: richDataModelFixture, recipe: r });
    const rows = html.match(/data-table-id="table:/g) ?? [];
    expect(sliced.tables.map((t) => t.id)).toEqual(["table:users"]);
    expect(rows).toHaveLength(1);
    expect(html).toContain('data-table-id="table:users"');

    const implicitHtml = renderControls({ view: richDataModelFixture, recipe: recipe({ dataImplicitOnly: true }) });
    expect(implicitHtml.match(/data-table-id="table:/g)).toHaveLength(2);
  });

  it("ERD 搜索 users 时目录只列 users，不混入为画布保留的 FK 邻表", () => {
    const html = renderControls({
      view: { ...richErdFixture, focus_table: "table:users" },
      recipe: recipe({ dataMode: "erd", dataSearch: "users", dataFocusTable: "table:users" }),
    });
    expect(html.match(/data-table-id="table:/g)).toHaveLength(1);
    expect(html).toContain('data-table-id="table:users"');
    expect(html).not.toContain('data-table-id="table:orders"');
    expect(html).not.toContain('data-table-id="table:order_items"');
  });

  it("解析选项只放排除测试/只看精确连线；dirty 显示已调整；恢复默认不碰搜索", () => {
    const recipes: ViewRecipe[] = [];
    const r = recipe({ dataHideTests: false, dataSearch: "orders", dataSharedWritesOnly: true });
    const filters: ViewFilters = { ...defaultRecipe().filters, extracted_only: true };
    const html = renderControls({ recipe: r, filters });
    expect(html).toContain("解析选项 · 已调整");
    expect(html).toContain("排除测试");
    expect(html).toContain("只看精确连线");
    expect(html).not.toContain("传递约简");
    expect(html).not.toContain("样本策略");

    const element = DataModelControls({ view: richDataModelFixture, recipe: r, filters, onRecipe: (next) => recipes.push(next) });
    const resetBtn = hostElements(element).find(
      (node) => node.type === "button" && textOf(node) === "恢复默认",
    )!;
    (resetBtn.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({
      dataHideTests: true,
      dataSearch: "orders",
      dataSharedWritesOnly: true,
      filters: { extracted_only: false },
    });

    // 提供 onFilters 时勾选只看精确连线走 onFilters（与 ContractsControls 约定一致）
    const filterUpdates: ViewFilters[] = [];
    const el2 = DataModelControls({
      view: richDataModelFixture,
      recipe: recipe(),
      onRecipe: noop,
      filters: defaultRecipe().filters,
      onFilters: (next) => filterUpdates.push(next),
    });
    const exactBox = hostElements(el2).filter((node) => node.type === "input" && node.props.type === "checkbox")[1]!;
    (exactBox.props.onChange as (event: { target: { checked: boolean } }) => void)({ target: { checked: true } });
    expect(filterUpdates.at(-1)?.extracted_only).toBe(true);
  });

  it("左栏模式切换写 recipe.dataMode，ERD 模式使用 1–2 跳", () => {
    const recipes: ViewRecipe[] = [];
    const el = controlsElement(recipe({ dataMode: "ownership", dataErdHops: 2 }), (next) => recipes.push(next));
    const erdButton = hostElements(el).find((node) => node.type === "button" && textOf(node) === "外键关系图 (ERD)")!;
    (erdButton.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataMode: "erd", dataErdHops: 2 });
  });
});
