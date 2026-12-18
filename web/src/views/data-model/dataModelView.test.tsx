import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient, DataModelView as DataModelProjection } from "../../api/types";
import { defaultRecipe } from "../../state/recipe";
import { DataEmptyPanel, DataModelView } from "./DataModelView";
import { BudgetConfirm } from "../../components/base/BudgetConfirm";
import { DATA_SOURCES, dataEmptyState } from "../../shared/dataModelShared";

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

describe("数据模型视图", () => {
  it("加载中只渲染进度提示，不渲染空的 ReactFlow 假装成功", () => {
    const client = {
      dataModel: async () => emptyProjection,
    } as unknown as DataClient;
    const html = renderToStaticMarkup(
      <DataModelView
        client={client}
        recipe={{ ...defaultRecipe(), view: "data_model" }}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
        onImpact={noop}
        onView={noop}
        onBusinessEmpty={noop}
      />,
    );
    expect(html).toContain("data-model-view");
    expect(html).toContain("正在投影数据表读写所有权");
    expect(html).not.toContain("react-flow");
  });

  it("诚实空态：明确未扫描到 DDL/ORM/表读写，列出受支持数据源并可一键切换其他视图", () => {
    const state = dataEmptyState(emptyProjection, defaultRecipe());
    expect(state).not.toBeNull();
    const html = renderToStaticMarkup(
      <DataEmptyPanel
        state={state!}
        recipe={{ ...defaultRecipe(), view: "data_model" }}
        onRecipe={noop}
        onView={noop}
      />,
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
    expect(html).toContain("查看接口契约");
    expect(html).toContain("查看业务域边界");
    // 完全没有数据源时重置筛选没有意义，因此不渲染。
    expect(html).not.toContain("重置筛选");
    expect(html).not.toContain("react-flow");
  });

  it("有表但被筛选为空：另一套文案并给出重置筛选", () => {
    const filtered: DataModelProjection = {
      ...emptyProjection,
      hints: ["索引里扫描到了数据库表,但全部被 filters 排除(例如 hide_tests);请放宽过滤条件后重试。"],
    };
    const recipe = { ...defaultRecipe(), view: "data_model" as const, dataSharedWritesOnly: true };
    const state = dataEmptyState(filtered, recipe);
    expect(state?.kind).toBe("filtered");
    const html = renderToStaticMarkup(
      <DataEmptyPanel state={state!} recipe={recipe} onRecipe={noop} onView={noop} />,
    );
    expect(html).toContain("当前筛选条件下没有匹配的数据表");
    expect(html).not.toContain("未扫描到数据库 DDL");
    expect(html).toContain("仅多域共写");
    expect(html).toContain("重置筛选");
    expect(html).not.toContain(".sql DDL / 迁移脚本");
  });

  it("焦点表不存在：显示核心 hints（含候选表），不擅自换表", () => {
    const hints = [
      "焦点表 table:ghosts 不在索引里;当前图共有 2 张表。",
      "可选表: table:orders, table:users",
    ];
    const recipe = { ...defaultRecipe(), view: "data_model" as const, dataFocusTable: "table:ghosts" };
    const state = dataEmptyState({ ...emptyProjection, hints }, recipe);
    expect(state?.kind).toBe("focus_missing");
    const html = renderToStaticMarkup(
      <DataEmptyPanel state={state!} recipe={recipe} onRecipe={noop} onView={noop} />,
    );
    expect(html).toContain("table:ghosts");
    expect(html).toContain("可选表: table:orders, table:users");
    expect(html).toContain("绝不会擅自换成另一张表");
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