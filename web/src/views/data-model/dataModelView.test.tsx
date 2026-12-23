import { readFileSync } from "node:fs";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient, DataModelView as DataModelProjection } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { BudgetConfirm } from "../../components/base/BudgetConfirm";
import { DATA_SOURCES, dataEmptyState } from "../../shared/dataModelShared";
import { dataModelLayoutGraph } from "../../layout/dataModelGraph";
import { DataEmptyPanel, DataModelView } from "./DataModelView";
import { richDataModelFixture } from "./fixtures";
import { dataSliceFilters, sliceDataModelView } from "./dataModelSlice";

const noop = () => {};

const EMPTY_GRAPH_HINT =
  "当前工作区没有扫描到数据库表:支持 .sql DDL/迁移、Diesel schema.rs、Prisma .prisma、"
  + "SQLAlchemy 模型与源码嵌入式 SQL 的读写;索引时需要制品提取器(data)参与。";

const emptyProjection: DataModelProjection = {
  mode: "ownership",
  erd_hops: 1,
  summary: {
    total_tables: 0,
    shared_write_count: 0,
    implicit_count: 0,
    single_owner_count: 0,
    read_only_count: 0,
    foreign_key_count: 0,
  },
  containers: [],
  tables: [],
  parties: [],
  edges: [],
  truncated: false,
  total_count: 0,
  hints: [EMPTY_GRAPH_HINT],
};

function recipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "data_model", ...overrides };
}

describe("DataModelView 平级数据模型主画布", () => {
  it("加载中只渲染进度提示与 ViewShell，不渲染空 ReactFlow 或内嵌左右栏", () => {
    const client = {
      dataModel: async () => emptyProjection,
    } as unknown as DataClient;
    const html = renderToStaticMarkup(
      <DataModelView
        client={client}
        recipe={recipe()}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
        onImpact={noop}
        onBusinessEmpty={noop}
        onDataData={noop}
      />,
    );
    expect(html).toContain("data-model-view");
    expect(html).toContain("正在投影数据模型");
    expect(html).not.toContain("react-flow");
    expect(html).not.toContain("data-model-controls");
    expect(html).not.toContain("data-table-dossier");
  });

  it("主画布只消费真实 core 投影 + GraphStage + onDataData 上报，无 onMode/onView/boundary 语义", () => {
    const rawSource = readFileSync(new URL("./DataModelView.tsx", import.meta.url), "utf8");
    const source = rawSource.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
    expect(source).toContain("export function DataModelView(");
    expect(source).toContain("client.dataModel(params)");
    expect(source).toContain("onDataData?.(raw)");
    expect(source).toContain("dataModelLayoutGraph(projected)");
    expect(source).toContain("dataModelFitIdentity({");
    expect(source).toContain("onReset={resetLayoutAndFit}");
    expect(source).toContain("fitIdentity={fitIdentity}");
    expect(source).toContain("fitPadding={0.08}");
    expect(source).toContain("miniMap={baseNodes.length > 6}");
    expect(source).toContain("<GraphStage");
    expect(source).not.toContain("boundary" + "Mode");
    expect(source).not.toContain("Boundary" + "View");
    expect(source).not.toContain("onMode");
    expect(source).not.toContain("onView");
    expect(source).not.toMatch(/<ReactFlow\b/);
    // Props 不接收 onMode / onView
    const propsBlock = source.slice(source.indexOf("export interface DataModelViewProps"), source.indexOf("export function DataModelView("));
    expect(propsBlock).not.toContain("onMode");
    expect(propsBlock).not.toContain("onView");
  });

  it("非空所有权与 ERD 切片投影都能生成真实非空 ELK 布局，切片不伪造布局节点", () => {
    const filtered = sliceDataModelView(richDataModelFixture, dataSliceFilters({ ...recipe(), dataSearch: "createOrder" }));
    expect(filtered.tables.length).toBe(2);
    const ownershipGraph = dataModelLayoutGraph(filtered);
    expect(ownershipGraph.children?.length).toBeGreaterThan(0);
    expect(ownershipGraph.edges?.length).toBeGreaterThan(0);
    for (const edge of ownershipGraph.edges ?? []) {
      expect(typeof edge.sources?.[0]).toBe("string");
    }

    const erdProjection: DataModelProjection = {
      ...richDataModelFixture,
      mode: "erd",
      focus_table: "table:orders",
      erd_hops: 1,
      parties: [],
      containers: [],
    };
    const erdSliced = sliceDataModelView(erdProjection, dataSliceFilters(recipe()));
    const erdGraph = dataModelLayoutGraph(erdSliced);
    expect(erdGraph.children?.map((node) => node.id)).toEqual(filteredTableIds(erdSliced));
  });
});

function filteredTableIds(view: DataModelProjection): string[] {
  return view.tables.map((table) => table.id);
}

describe("DataEmptyPanel 诚实空态（去 onMode/onView 后）", () => {
  it("诚实空态：列出受支持的 DDL/ORM/SQL 来源与口径说明，不渲染重置或空图", () => {
    const state = dataEmptyState(emptyProjection, recipe());
    expect(state?.kind).toBe("no_source");
    const html = renderToStaticMarkup(
      <DataEmptyPanel state={state!} recipe={recipe()} onRecipe={noop} />,
    );
    expect(html).toContain("当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作");
    for (const source of DATA_SOURCES) {
      expect(html).toContain(source.slice(0, 12));
    }
    expect(html).toContain(".sql DDL / 迁移脚本");
    expect(html).toContain("Diesel");
    expect(html).toContain("Prisma");
    expect(html).toContain("SQLAlchemy");
    expect(html).toContain("嵌入式 SQL");
    expect(html).not.toContain("重置筛选");
    expect(html).not.toContain("查看接口契约");
    expect(html).not.toContain("react-flow");
  });

  it("被 core 或纯前端筛选清空：文案区分口径并给出可一键恢复的重置筛选", () => {
    const filtered: DataModelProjection = {
      ...emptyProjection,
      hints: ["索引里扫描到了数据库表,但全部被 filters 排除(例如 hide_tests);请放宽过滤条件后重试。"],
    };
    const r = recipe({ dataSharedWritesOnly: true, dataImplicitOnly: false, dataSearch: "orders" });
    const state = dataEmptyState(filtered, r);
    expect(state?.kind).toBe("filtered");

    const recipes: ViewRecipe[] = [];
    const html = renderToStaticMarkup(
      <DataEmptyPanel state={state!} recipe={r} onRecipe={(next) => recipes.push(next)} />,
    );
    expect(html).toContain("当前筛选条件下没有匹配的数据表");
    expect(html).toContain("仅多域共写");
    expect(html).toContain("重置筛选");
    expect(html).not.toContain(".sql DDL / 迁移脚本");

    // 找到重置按钮并触发真实 onClick 验证清掉搜索/隐式/共写/焦点
    const panel = DataEmptyPanel({ state: state!, recipe: r, onRecipe: (next) => recipes.push(next) });
    const findButton = (node: unknown): unknown => {
      if (Array.isArray(node)) return node.map(findButton).find(Boolean) ?? null;
      if (!node || typeof node !== "object") return null;
      const el = node as { type?: unknown; props?: { children?: unknown; onClick?: () => void } };
      if (typeof el.props?.onClick === "function") return el;
      return findButton(el.props?.children);
    };
    const resetButton = findButton(panel) as { props: { onClick: () => void } } | null;
    expect(resetButton).not.toBeNull();
    resetButton!.props.onClick();
    expect(recipes.at(-1)).toMatchObject({
      dataSearch: "",
      dataImplicitOnly: false,
      dataSharedWritesOnly: false,
      dataFocusTable: null,
    });
    expect(html).toBeDefined();
  });

  it("焦点表不存在：显示 core hints（含候选表），不擅自换表，重置清除焦点", () => {
    const hints = [
      "焦点表 table:ghosts 不在索引里;当前图共有 2 张表。",
      "可选表: table:orders, table:users",
    ];
    const r = recipe({ dataMode: "erd", dataFocusTable: "table:ghosts" });
    const state = dataEmptyState({ ...emptyProjection, hints }, r);
    expect(state?.kind).toBe("focus_missing");
    const html = renderToStaticMarkup(
      <DataEmptyPanel state={state!} recipe={r} onRecipe={noop} />,
    );
    expect(html).toContain("table:ghosts");
    expect(html).toContain("可选表: table:orders, table:users");
    expect(html).toContain("重置筛选");
  });

  it("柔性护栏确认条：给原因与「仍然渲染」普通按钮，不弹原生对话框", () => {
    const html = renderToStaticMarkup(
      <BudgetConfirm
        message="节点较多：活跃节点 556（建议上限 400）；可仍以当前规模渲染。"
        onForce={noop}
      />,
    );
    expect(html).toContain("节点较多：活跃节点 556");
    expect(html).toContain("仍然渲染");
    expect(html).toContain('role="status"');
  });
});
