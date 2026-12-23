import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { InspectorNode } from "../../shared/ui";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { TableDossierPanel, type TableDossierPanelProps } from "./TableDossierPanel";
import { richDataModelFixture, richErdFixture } from "./fixtures";
import { sliceDataModelView, dataSliceFilters } from "./dataModelSlice";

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

function makeProps(overrides: Partial<TableDossierPanelProps> = {}): TableDossierPanelProps {
  return {
    view: richDataModelFixture,
    recipe: { ...defaultRecipe(), view: "data_model", dataFocusTable: "table:orders" },
    onRecipe: () => {},
    onNode: () => {},
    ...overrides,
  };
}

function dossierElement(props: TableDossierPanelProps) {
  return TableDossierPanel(props);
}

describe("TableDossierPanel 右栏表档案（非空夹具）", () => {
  it("当前表列、DDL file:line、写方/读方、共写事实与外键邻接完整呈现，无内部字段名", () => {
    const html = renderToStaticMarkup(<TableDossierPanel {...makeProps()} />);
    expect(html).toContain("contract-dossier data-table-dossier");
    expect(html).toContain("orders");
    expect(html).toContain("amount: numeric(10,2)");
    expect(html).toContain('aria-label="列定义"');
    expect(html).toContain("DDL/ORM");
    expect(html).toContain("db/migrations/001_orders.sql:12");

    expect(html).toContain('aria-label="写方"');
    expect(html).toContain("createOrder");
    expect(html).toContain("submitOrder");
    expect(html).toContain('aria-label="读方"');
    expect(html).toContain("loadOrder");

    expect(html).toContain('aria-label="共写与隐式事实"');
    expect(html).toContain("billing");
    expect(html).toContain("checkout");

    expect(html).toContain('aria-label="外键邻接"');
    expect(html).toContain('data-neighbor-table="table:users"');
    expect(html).toContain('data-neighbor-table="table:order_items"');

    // 用户可见文本不泄露后端字段名
    expect(html).not.toContain("columns_summary");
    expect(html).not.toContain("ownership_status");
    expect(html).not.toContain("writer_groups");
    expect(html).not.toContain("reads_table");
    expect(html).not.toContain("writes_table");
  });

  it("点击参与方走 onNode 且精确到该表的读写行；点击 DDL/位置走 onSource", () => {
    const nodes: InspectorNode[] = [];
    const sources: Array<[string, number]> = [];
    const props = makeProps({
      onNode: (node) => nodes.push(node),
      onSource: (file, line) => sources.push([file, line]),
    });
    const element = dossierElement(props);
    const all = hostElements(element);

    const writerBtn = all.find(
      (node) => node.type === "button" && node.props["data-party-id"] === "src/billing/orders.ts::createOrder",
    )!;
    (writerBtn.props.onClick as () => void)();
    expect(nodes.at(-1)).toMatchObject({ id: "src/billing/orders.ts::createOrder", file: "src/billing/orders.ts", line: 44 });

    const readerBtn = all.find(
      (node) => node.type === "button" && node.props["data-party-id"] === "src/checkout/orders.ts::loadOrder",
    )!;
    (readerBtn.props.onClick as () => void)();
    expect(nodes.at(-1)).toMatchObject({ file: "src/checkout/orders.ts", line: 62 });

    // DDL 定义位置按钮
    const ddlBtn = all.find((node) => node.type === "button" && textOf(node).includes("001_orders.sql:12"))!;
    (ddlBtn.props.onClick as () => void)();
    expect(sources.at(-1)).toEqual(["db/migrations/001_orders.sql", 12]);

    // 列点击跳定义源码
    const colBtn = all.find((node) => node.type === "button" && textOf(node) === "amount: numeric(10,2)")!;
    (colBtn.props.onClick as () => void)();
    expect(sources.at(-1)).toEqual(["db/migrations/001_orders.sql", 12]);

    // 外键定义行跳转
    const fkLineBtn = all.find((node) => node.type === "button" && textOf(node) === ":18")!;
    (fkLineBtn.props.onClick as () => void)();
    expect(sources.at(-1)).toEqual(["db/migrations/001_orders.sql", 18]);
  });

  it("同一函数在不同表的档案里定位到各自的那条边（audit_logs 上 createOrder 为 :48）", () => {
    const nodes: InspectorNode[] = [];
    const html = renderToStaticMarkup(
      <TableDossierPanel {...makeProps({ recipe: { ...defaultRecipe(), dataFocusTable: "table:audit_logs" }, onNode: (n) => nodes.push(n) })} />,
    );
    expect(html).toContain("src/ops/audit.ts:9");
    expect(html).not.toContain("orderCreate");

    const element = dossierElement(makeProps({
      recipe: { ...defaultRecipe(), dataFocusTable: "table:audit_logs" },
      onNode: (n) => nodes.push(n),
    }));
    const btn = hostElements(element).find(
      (node) => node.type === "button" && node.props["data-party-id"] === "src/billing/orders.ts::createOrder",
    )!;
    (btn.props.onClick as () => void)();
    expect(nodes.at(-1)).toMatchObject({ file: "src/billing/orders.ts", line: 48 });
  });

  it("点击外键邻表：写 dataFocusTable 保持图/档案一致，并回调 onNode", () => {
    const recipes: ViewRecipe[] = [];
    const nodes: InspectorNode[] = [];
    const props = makeProps({
      onRecipe: (next) => recipes.push(next),
      onNode: (node) => nodes.push(node),
    });
    const element = dossierElement(props);
    const neighborBtn = hostElements(element).find(
      (node) => node.type === "button" && node.props["data-neighbor-table"] === "table:users",
    )!;
    (neighborBtn.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataFocusTable: "table:users" });
    expect(nodes.at(-1)).toMatchObject({ id: "table:users", kind: "db_table", file: "src/models/user.rs", line: 4 });
  });

  it("空节不占位：users 无写方节/无风险节，audit_logs 无列定义节且隐式表不伪装 DDL", () => {
    const usersHtml = renderToStaticMarkup(
      <TableDossierPanel {...makeProps({ recipe: { ...defaultRecipe(), dataFocusTable: "table:users" } })} />,
    );
    expect(usersHtml).toContain('aria-label="列定义"');
    expect(usersHtml).toContain('aria-label="读方"');
    expect(usersHtml).not.toContain('aria-label="写方"');
    expect(usersHtml).not.toContain('aria-label="共写与隐式事实"');
    expect(usersHtml).toContain('aria-label="外键邻接"'); // users 被 orders 与 order_items 引用

    const auditHtml = renderToStaticMarkup(
      <TableDossierPanel {...makeProps({ recipe: { ...defaultRecipe(), dataFocusTable: "table:audit_logs" } })} />,
    );
    expect(auditHtml).not.toContain('aria-label="列定义"');
    expect(auditHtml).not.toContain('aria-label="读方"');
    expect(auditHtml).not.toContain('aria-label="外键邻接"');
    expect(auditHtml).not.toContain("DDL/ORM：");
    expect(auditHtml).toContain("多域共写");
    expect(auditHtml).toContain("未扫描到 DDL 或 ORM 表定义");

    const keyHtml = renderToStaticMarkup(
      <TableDossierPanel {...makeProps({ recipe: { ...defaultRecipe(), dataFocusTable: "table:idempotency_keys" } })} />,
    );
    expect(keyHtml).not.toContain('aria-label="外键邻接"');
    expect(keyHtml).not.toContain('aria-label="读方"');
  });

  it("焦点被切片排除时不擅自换表，并提供清除焦点入口；ERD 无显式焦点时用 core 焦点表", () => {
    const implicitSlice = sliceDataModelView(
      richDataModelFixture,
      dataSliceFilters({ dataSearch: "", dataImplicitOnly: true, dataSharedWritesOnly: false }),
    );
    const recipes: ViewRecipe[] = [];
    // 传 onDataData 原始投影 + dataImplicitOnly recipe：档案内部切片同样排除 orders，不越过滤镜渲染
    const missingHtml = renderToStaticMarkup(
      <TableDossierPanel
        view={richDataModelFixture}
        recipe={{ ...defaultRecipe(), dataImplicitOnly: true, dataFocusTable: "table:orders" }}
        onNode={() => {}}
        onRecipe={(next) => recipes.push(next)}
      />,
    );
    expect(missingHtml).not.toContain('data-table-id="table:');
    expect(missingHtml).toContain("未擅自切换");
    expect(missingHtml).toContain("清除焦点表");

    const element = dossierElement({
      view: implicitSlice,
      recipe: { ...defaultRecipe(), dataFocusTable: "table:orders" },
      onNode: () => {},
      onRecipe: (next) => recipes.push(next),
    });
    const clearBtn = hostElements(element).find(
      (node) => node.type === "button" && textOf(node) === "清除焦点表",
    )!;
    (clearBtn.props.onClick as () => void)();
    expect(recipes.at(-1)).toMatchObject({ dataFocusTable: null });

    const erdHtml = renderToStaticMarkup(
      <TableDossierPanel
        view={richErdFixture}
        recipe={{ ...defaultRecipe(), dataMode: "erd", dataFocusTable: null }}
        onNode={() => {}}
      />,
    );
    expect(erdHtml).toContain('data-table-id="table:orders"');

    const loadingHtml = renderToStaticMarkup(
      <TableDossierPanel view={null} recipe={defaultRecipe()} onNode={() => {}} />,
    );
    expect(loadingHtml).toContain("正在加载表档案");
  });
});
