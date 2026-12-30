import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { InspectorNode } from "../../shared/ui";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { TableDossierPanel, type TableDossierPanelProps } from "./TableDossierPanel";
import { richDataModelFixture } from "../../state/dataModelFixture";

interface HostElement extends ReactElement { props: Record<string, unknown> & { children?: ReactNode } }

function hostElements(node: ReactNode): HostElement[] {
  if (Array.isArray(node)) return node.flatMap(hostElements);
  if (!isValidElement(node)) return [];
  const element = node as HostElement;
  const self = typeof element.type === "string" ? [element] : [];
  return [...self, ...hostElements(element.props.children)];
}

function recipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "data_model", dataDisplay: "table", dataFocusTable: "table:orders", ...overrides };
}

function makeProps(overrides: Partial<TableDossierPanelProps> = {}): TableDossierPanelProps {
  return {
    view: richDataModelFixture,
    recipe: recipe(),
    onRecipe: () => {},
    onNode: () => {},
    ...overrides,
  };
}

describe("TableDossierPanel L1 全景摘要", () => {
  it("只有 2×2 健康摘要与风险清单：总表数/单域持有/多域共写/隐式表；不复读全仓表清单", () => {
    const html = renderToStaticMarkup(<TableDossierPanel {...makeProps({ recipe: recipe({ dataDisplay: "overview", dataFocusTable: null }) })} />);
    expect(html).toContain('aria-label="全景摘要"');
    expect(html).toContain("数据健康摘要");
    for (const label of ["总表数", "单域持有", "多域共写", "隐式表"]) expect(html).toContain(label);
    expect(html.match(/data-health-cell/g)).toHaveLength(4);
    expect(html).toContain("风险与待核查");
    // 风险清单只列共写/隐式；普通单域表 order_items 与只读 users 不应被复读成全仓表清单。
    expect(html).not.toContain(">order_items<");
    expect(html).not.toContain(">users<");
    expect(html).toContain(">audit_logs<");
    expect(html).toContain(">idempotency_keys<");
    expect(html).not.toContain("列定义");
    expect(html).not.toContain("data-table-dossier");
  });

  it("点击风险条目直达 L3 单表解剖图", () => {
    const recipes: ViewRecipe[] = [];
    const element = TableDossierPanel(makeProps({
      recipe: recipe({ dataDisplay: "overview", dataFocusTable: null }),
      onRecipe: (next) => recipes.push(next),
    }));
    const orders = hostElements(element).find((node) => node.type === "button" && String(node.props.title).includes("orders"))!;
    (orders.props.onClick as () => void)();
    expect(recipes[0]).toMatchObject({ dataDisplay: "table", dataFocusTable: "table:orders" });
  });
});

describe("TableDossierPanel L3 表档案", () => {
  it("表头 + DDL/ORM 源码直达 + 冲突拆解置顶；绝不复读列定义", () => {
    const html = renderToStaticMarkup(<TableDossierPanel {...makeProps()} />);
    expect(html).toContain('aria-label="表档案"');
    expect(html).toContain("data-table-id=\"table:orders\"");
    expect(html).toContain("db/migrations/001_orders.sql:12");
    expect(html).toContain("多域共写冲突拆解");
    expect(html).toContain("billing");
    expect(html).toContain("checkout");
    expect(html).toContain("createOrder");
    expect(html).toContain("submitOrder");
    expect(html.indexOf("多域共写冲突拆解")).toBeLessThan(html.indexOf("关联表摘要"));
    expect(html).not.toContain('aria-label="列定义"');
    expect(html).not.toContain("amount: numeric");
    expect(html).not.toContain("customer_id: bigint");
    expect(html).toContain('data-relation="foreign_key"');
    expect(html).toContain("FK 外键");
    // 表档案头：状态徽标已表达「多域共写」，不再重复渲染同名风险微标。
    expect((html.match(/>多域共写</g) ?? [])).toHaveLength(1);
  });

  it("关联表摘要按 FK/JOIN/同事务/协同 分组，列级绑定可读，源码定位精确", () => {
    const html = renderToStaticMarkup(<TableDossierPanel {...makeProps()} />);
    expect(html).toContain("JOIN 列级关联");
    expect(html).toContain("同事务共写");
    expect(html).toContain("同函数协同");
    for (const relation of ["foreign_key", "sql_join", "co_transaction", "co_access"]) {
      expect(html).toContain(`data-relation="${relation}"`);
    }
    expect(html).toContain("customer_id → id");
    expect(html).toContain("id → order_id");
    expect(html).toContain("src/checkout/reporting.ts");
    expect(html).toContain("data-neighbor-table=\"table:order_items\"");
    expect(html).toContain("src/billing/orders.ts:44");

    const sources: Array<[string, number]> = [];
    const element = TableDossierPanel(makeProps({ onSource: (file, line) => sources.push([file, line]) }));
    const all = hostElements(element);
    const ddl = all.find((node) => node.type === "button" && String(node.props.title).startsWith("查看定义源码"))!;
    (ddl.props.onClick as () => void)();
    expect(sources.at(-1)).toEqual(["db/migrations/001_orders.sql", 12]);
    const evidence = all.find((node) => node.type === "button" && String(node.props.title).includes("src/billing/orders.ts:44"))!;
    (evidence.props.onClick as () => void)();
    expect(sources.at(-1)).toEqual(["src/billing/orders.ts", 44]);
  });

  it("空维度整节隐藏：非共写单域表不渲染冲突拆解；隐式表诚实提示且无伪造列/DDL", () => {
    const single = renderToStaticMarkup(<TableDossierPanel {...makeProps({ recipe: recipe({ dataFocusTable: "table:users" }) })} />);
    expect(single).toContain("users");
    expect(single).not.toContain("多域共写冲突拆解");
    expect(single).not.toContain('aria-label="列定义"');
    const implicit = renderToStaticMarkup(<TableDossierPanel {...makeProps({ recipe: recipe({ dataFocusTable: "table:audit_logs" }) })} />);
    expect(implicit).toContain("隐式表：仓库内没有 DDL/ORM 定义");
    expect(implicit).toContain("以下读写位置来自代码访问");
    expect(implicit).not.toContain("未伪造");
    expect(implicit).not.toContain("真实代码");
    expect(implicit).not.toContain('aria-label="列定义"');
    expect(implicit).toContain("同事务共写");
    // legacy 隐式+共写：状态标「隐式表」只出现一次，额外风险微标仅保留「多域共写」一次。
    expect((implicit.match(/>隐式表</g) ?? [])).toHaveLength(1);
    expect((implicit.match(/>多域共写</g) ?? [])).toHaveLength(1);
  });

  it("跨视图：从表档案返回统一 Flow 的 L1 入口全景；返回数据全景", () => {
    const recipes: ViewRecipe[] = [];
    const element = TableDossierPanel(makeProps({ onRecipe: (next) => recipes.push(next) }));
    const all = hostElements(element);
    const toFlow = all.find((node) => node.type === "button" && String(node.props.className).includes("data-to-contracts"))!;
    (toFlow.props.onClick as () => void)();
    expect(recipes[0]).toMatchObject({
      view: "flow",
      flowLevel: "overview",
      flowGroup: null,
      flowTopic: null,
      focus: null,
      flowSignal: null,
    });
    const back = all.find((node) => node.type === "button" && String(node.props.className).includes("data-back-overview"))!;
    (back.props.onClick as () => void)();
    expect(recipes[1]).toMatchObject({ view: "data_model", dataDisplay: "overview", dataFocusTable: null });
  });

  it("只看精确连线时表档案关联摘要只保留显式 FK/JOIN，隐藏业务协同分组", () => {
    const html = renderToStaticMarkup(<TableDossierPanel {...makeProps({
      recipe: recipe({ filters: { ...defaultRecipe().filters, extracted_only: true } }),
    })} />);
    expect(html).toContain('data-relation="foreign_key"');
    expect(html).toContain('data-relation="sql_join"');
    expect(html).not.toContain('data-relation="co_transaction"');
    expect(html).not.toContain('data-relation="co_access"');
    expect(html).not.toContain("同事务共写");
    expect(html).not.toContain("同函数协同");
  });

  it("点击关联表切换焦点并进入该表 1 跳解剖图；点击写方函数走 onNode/onSource 真实读写行", () => {
    const recipes: ViewRecipe[] = [];
    const nodes: InspectorNode[] = [];
    const sources: Array<[string, number]> = [];
    const element = TableDossierPanel(makeProps({
      onRecipe: (next) => recipes.push(next),
      onNode: (node) => nodes.push(node),
      onSource: (file, line) => sources.push([file, line]),
    }));
    const all = hostElements(element);
    const neighbor = all.find((node) => node.type === "button" && node.props["data-neighbor-table"] === "table:order_items")!;
    (neighbor.props.onClick as () => void)();
    expect(recipes[0]).toMatchObject({ dataDisplay: "table", dataFocusTable: "table:order_items" });
    const writer = all.find((node) => node.type === "button" && String(node.props.title).includes("createOrder · 写入位置"))!;
    (writer.props.onClick as () => void)();
    expect(sources.at(-1)).toEqual(["src/billing/orders.ts", 44]);
    expect(nodes.length === 0 || nodes.at(-1)?.label === "createOrder").toBe(true);
  });

  it("单表读写方条目提供「查看执行流 →」，直跳对应入口 L3 而不是回到入口全景", () => {
    const recipes: ViewRecipe[] = [];
    const element = TableDossierPanel(makeProps({ onRecipe: (next) => recipes.push(next) }));
    const all = hostElements(element);
    const flowLink = all.find((node) => (
      node.type === "button" && String(node.props.className).includes("data-party-flow")
    ))!;
    expect(flowLink).toBeTruthy();
    (flowLink.props.onClick as () => void)();
    expect(recipes[0]).toMatchObject({
      view: "flow",
      flowLevel: "entry",
      flowGroup: null,
      flowTopic: null,
      flowSignal: null,
    });
    expect(typeof recipes[0]?.focus).toBe("string");
    expect(recipes[0]!.focus!.length).toBeGreaterThan(0);
    const html = renderToStaticMarkup(<TableDossierPanel {...makeProps()} />);
    expect(html).toContain("查看执行流 →");
  });
});
