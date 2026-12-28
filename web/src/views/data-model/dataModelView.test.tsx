import { readFileSync } from "node:fs";
import type { ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ReactFlowProvider } from "@xyflow/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { DataClient, DataModelView as DataModelProjection } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { DATA_SOURCES } from "../../shared/dataModelShared";
import { DataEmptyPanel, DataModelView } from "./DataModelView";
import { richDataModelFixture } from "../../state/dataModelFixture";
import type { GraphDirection, GraphLayoutDirection } from "../../shared/graphDirection";

interface CapturedNode { id: string; type?: string; data: Record<string, unknown>; width?: number; height?: number }
interface CapturedStageProps {
  nodes: CapturedNode[];
  edges: Array<{ id: string; label?: string; source: string; target: string; sourceHandle?: string; targetHandle?: string; data?: Record<string, unknown> }>;
  layoutDirection: GraphLayoutDirection;
  nodeTypes: Record<string, (props: { data: Record<string, unknown>; selected?: boolean }) => ReactNode>;
  miniMap?: boolean;
}

const harness = vi.hoisted(() => ({
  data: null as DataModelProjection | null,
  loading: false,
  error: null as string | null,
  direction: null as GraphDirection | null,
  options: [] as Array<Record<string, string>>,
  stage: null as CapturedStageProps | null,
  requests: [] as unknown[],
}));

vi.mock("../../hooks/useData", () => ({
  useData: () => ({ data: harness.data, loading: harness.loading, error: harness.error }),
}));

vi.mock("../../hooks/useGraphDirection", () => ({
  useGraphDirection: (initial: GraphDirection) => ({
    direction: harness.direction ?? initial,
    setDirection: (next: GraphDirection) => { harness.direction = next; },
    toggleDirection: () => { harness.direction = (harness.direction ?? initial) === "RIGHT" ? "DOWN" : "RIGHT"; },
  }),
}));

vi.mock("../../layout/useElkLayout", () => ({
  useElkLayout: (graph: ElkNode | null, options: Record<string, string>) => {
    harness.options.push({ ...options });
    const positions: Record<string, { x: number; y: number; width: number; height: number; parent?: string }> = {};
    const edges: Record<string, { points: Array<{ x: number; y: number }>; labelPos: { x: number; y: number } }> = {};
    let index = 0;
    const partitionIndex: Record<string, number> = {};
    const visit = (node: ElkNode, depth: number): void => {
      if (node.id !== "root") {
        const width = node.width ?? 300;
        const height = node.height ?? 180;
        const partition = node.layoutOptions?.["elk.partitioning.partition"];
        if (partition !== undefined) {
          const slot = partitionIndex[partition] ?? 0;
          partitionIndex[partition] = slot + 1;
          positions[node.id] = { x: 30 + Number(partition) * 360, y: 40 + slot * 92, width, height };
        } else {
          positions[node.id] = { x: index * 320, y: 10, width, height };
        }
        index += 1;
      }
      for (const child of node.children ?? []) visit(child, depth + 1);
      for (const edge of node.edges ?? []) {
        edges[edge.id] = { points: [{ x: 20, y: 20 }, { x: 120, y: 60 }, { x: 220, y: 60 }], labelPos: { x: 120, y: 42 } };
      }
    };
    if (graph) visit(graph, 0);
    return { positions, edges, loading: false, error: null };
  },
}));

vi.mock("../../components/shell/GraphStage", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/shell/GraphStage")>();
  return {
    ...actual,
    GraphStage: (props: CapturedStageProps): ReactNode => {
      harness.stage = props;
      return <div data-testid="mock-graph-stage" />;
    },
  };
});

const noop = () => {};

function recipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "data_model", ...overrides };
}

function renderModel(currentRecipe: ViewRecipe, onRecipe: (next: ViewRecipe) => void = noop): string {
  harness.stage = null;
  return renderToStaticMarkup(
    <DataModelView
      client={{ dataModel: async (params: unknown) => { harness.requests.push(params); return richDataModelFixture; } } as unknown as DataClient}
      recipe={currentRecipe}
      onRecipe={onRecipe}
      onNode={noop}
      onEdge={noop}
      onBusinessEmpty={noop}
      onDataData={noop}
    />,
  );
}

beforeEach(() => {
  harness.data = richDataModelFixture;
  harness.loading = false;
  harness.error = null;
  harness.direction = null;
  harness.options = [];
  harness.stage = null;
  harness.requests = [];
});

describe("DataModelView v2 L1 数据全景", () => {
  it("加载中只渲染进度提示与 ViewShell，不渲染空图或内嵌左右栏", () => {
    harness.data = null;
    harness.loading = true;
    const html = renderModel(recipe());
    expect(html).toContain("data-model-view");
    expect(html).toContain("正在投影数据模型");
    expect(html).not.toContain("react-flow");
    expect(html).not.toContain("data-model-controls");
    expect(html).not.toContain("data-table-dossier");
    expect(html).toContain('aria-label="上下文路径"');
    expect(html).toContain("数据全景");
    expect(html).not.toContain("全局");
  });

  it("报错态也保持数据全景路径，不回退成全局", () => {
    harness.data = null;
    harness.loading = false;
    harness.error = "boom";
    const html = renderModel(recipe());
    expect(html).toContain("数据模型查询失败：boom");
    expect(html).toContain('aria-label="上下文路径"');
    expect(html).toContain("数据全景");
    expect(html).not.toContain("全局");
  });

  it("默认 L1 唯一形态纯表关系骨架图：只放表与显式 FK/JOIN，画布头仅公共 MetricsPopover，无任何模式切换器", () => {
    const html = renderModel(recipe());
    expect(html).toContain('data-data-display="overview"');
    expect(html).not.toContain("data-overview-mode");
    expect(html).not.toContain("资产网格");
    expect(html).not.toContain("表关系图");
    expect(html).not.toContain("叠加业务协同");
    expect(html).not.toContain("1 跳");
    expect(html).not.toContain("2 跳");
    expect(html).not.toContain("segmented-control");
    expect(html).not.toContain("data-l1-grid");
    expect(html).not.toContain("summary-pill data-v2-metrics");
    expect(html.match(/class="metrics-pill"/g)).toHaveLength(1);
    expect(html).toContain('aria-haspopup="dialog"');
    expect(html).toContain('title="数据全景指标（点击展开完整口径）"');
    expect(html).toContain(">5 表 · 2 共写<");
    expect(html).toContain("数据全景");
    expect(html).not.toContain("已选表");
    expect(html).not.toContain("读写所有权");
    expect(html).not.toContain("展开1跳ERD");
    expect(html).not.toContain("展开2跳ERD");
    expect(html).toContain("data-testid=\"mock-graph-stage\"");

    const stage = harness.stage!;
    expect(stage.nodes.every((node) => node.type === "dataOverviewTable")).toBe(true);
    expect(stage.nodes).toHaveLength(5);
    expect(stage.nodes.every((node) => !String(node.id).includes("party:"))).toBe(true);
    expect(stage.edges.map((edge) => edge.label).sort()).toEqual(["FK", "FK", "FK", "JOIN"]);
    expect(stage.edges.some((edge) => edge.label === "读" || edge.label === "写" || edge.label === "同事务" || edge.label === "协同 · 1 函数")).toBe(false);
    expect(stage.miniMap).toBe(false);
    expect(harness.options.at(-1)?.["elk.direction"]).toBe("RIGHT");
  });

  it("0 显式关系仓库自动以业务协同虚线兜底；只看精确连线时隐藏推断协同且仍只画表", () => {
    const noExplicit: DataModelProjection = {
      ...richDataModelFixture,
      summary: { ...richDataModelFixture.summary, foreign_key_count: 0, sql_join_count: 0 },
      edges: richDataModelFixture.edges.filter((edge) => edge.relation !== "foreign_key" && edge.relation !== "sql_join"),
    };
    harness.data = noExplicit;
    const html = renderModel(recipe());
    expect(html).not.toContain("叠加业务协同");
    expect(html).not.toContain("segmented-control");
    expect(harness.stage!.nodes).toHaveLength(5);
    expect(harness.stage!.nodes.every((node) => node.type === "dataOverviewTable")).toBe(true);
    expect(harness.stage!.edges.map((edge) => edge.label).sort()).toEqual(["协同 · 1 函数", "同事务"]);
    expect(harness.stage!.edges.every((edge) => !String(edge.source).includes("::") && !String(edge.target).includes("::"))).toBe(true);

    renderModel(recipe({ filters: { ...defaultRecipe().filters, extracted_only: true } }));
    expect(harness.stage!.nodes).toHaveLength(5);
    expect(harness.stage!.edges).toHaveLength(0);
  });

  it("筛选同时作用于 L1 与目录：搜索无命中渲染诚实过滤空态而非空图", () => {
    const html = renderModel(recipe({ dataSearch: "不存在的表" }));
    expect(html).toContain("当前筛选条件下没有匹配的数据表");
    expect(html).toContain("重置筛选");
    expect(harness.stage).toBeNull();
  });

  it("诚实无源空态列出受支持 DDL/ORM/SQL 来源，不渲染重置", () => {
    const empty: DataModelProjection = {
      ...richDataModelFixture,
      tables: [],
      parties: [],
      edges: [],
      containers: [],
      total_count: 0,
      summary: { total_tables: 0, shared_write_count: 0, implicit_count: 0, single_owner_count: 0, read_only_count: 0, foreign_key_count: 0, sql_join_count: 0, co_transaction_count: 0, co_access_count: 0 },
      hints: ["当前工作区没有扫描到数据库表: 支持 .sql DDL/迁移"],
    };
    const html = renderToStaticMarkup(<DataEmptyPanel state={{ kind: "no_source", title: "当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作", detail: "真实空态", hints: empty.hints, sources: DATA_SOURCES }} recipe={recipe()} onRecipe={noop} />);
    expect(html).toContain("支持的数据库来源");
    expect(html).toContain("Prisma");
    expect(html).not.toContain("重置筛选");
  });
});

describe("DataModelView v2 L3 单表解剖图", () => {
  it("三列：左域容器+合并读写方、中焦点完整列、右显式关联与协同卡片；右栏不复读列定义", () => {
    const html = renderModel(recipe({ dataDisplay: "table", dataFocusTable: "table:orders" }));
    expect(html).toContain("数据全景");
    expect(html).toContain("orders");
    expect(html).not.toContain("1 跳");
    expect(html).not.toContain("2 跳");
    expect(html).not.toContain("data-hops-toggle");
    expect(html).not.toContain("segmented-control");
    expect(html).not.toContain("data-v2-head-tools");
    expect(html.match(/class="metrics-pill"/g)).toHaveLength(1);
    expect(html).toContain('title="单表解剖图指标（点击展开完整口径）"');
    expect(html).toContain(">读 2 · 写 2<");
    expect(html).not.toContain("已选表");
    expect(html).not.toContain("×");

    const nodes = harness.stage!.nodes;
    expect(nodes.filter((node) => node.type === "dataDomain").map((node) => node.id).sort()).toEqual([
      "domain:container:billing", "domain:container:checkout",
    ]);
    expect(nodes.filter((node) => node.type === "dataParty").length).toBeGreaterThanOrEqual(3);
    expect(nodes.filter((node) => node.type === "dataL3Table").map((node) => node.id).sort()).toEqual([
      "table:order_items", "table:orders", "table:users",
    ]);
    expect(nodes.filter((node) => node.type === "dataCoop")).toHaveLength(2);

    const focusNode = nodes.find((node) => node.id === "table:orders")!;
    expect(focusNode.data.focused).toBe(true);
    expect((focusNode.data.ports as unknown[]).length).toBeGreaterThan(0);
    const presentation = focusNode.data.presentation as { columns: Array<{ name: string }>; hiddenCount: number };
    expect(presentation.columns.map((column) => column.name)).toEqual(["id", "amount", "customer_id"]);

    const labels = harness.stage!.edges.map((edge) => edge.label);
    for (const label of ["写", "读", "FK", "JOIN", "同事务", "协同 · 1 函数"]) expect(labels).toContain(label);
    const fkEdge = harness.stage!.edges.find((edge) => edge.label === "FK")!;
    expect(fkEdge.sourceHandle).toContain("::source::");
    expect(fkEdge.targetHandle).toContain("::target::");
    const coopEdge = harness.stage!.edges.find((edge) => edge.label === "同事务")!;
    expect(coopEdge.target).toMatch(/^coop:/);
    expect(coopEdge.sourceHandle).toBeUndefined();
    expect(harness.options.at(-1)?.["elk.partitioning.activate"]).toBe("true");
    expect(harness.stage!.miniMap).toBe(false);

    // 业务域冲突高亮：orders 被 billing/checkout 共写，两容器均带警示类。
    const domainNodes = nodes.filter((node) => node.type === "dataDomain");
    expect(domainNodes.find((node) => node.id === "domain:container:billing")?.data.warning).toBe(true);
    expect(domainNodes.find((node) => node.id === "domain:container:checkout")?.data.warning).toBe(true);

    // 节点组件：焦点卡逐行显示真实列与 PK/FK；邻表有 聚焦 → 按钮；协同卡展示触发函数与源码。
    const renderNode = (id: string) => {
      const node = nodes.find((item) => item.id === id)!;
      const component = harness.stage!.nodeTypes[node.type!]!;
      return renderToStaticMarkup(<ReactFlowProvider>{component({ data: node.data, selected: false })}</ReactFlowProvider>);
    };
    const focusHtml = renderNode("table:orders");
    expect(focusHtml).toContain("id");
    expect(focusHtml).toContain("amount");
    expect(focusHtml).toContain("customer_id");
    expect(focusHtml).toContain("PK");
    expect(focusHtml).toContain("FK");
    expect(focusHtml).toContain("row-port-handle");
    expect((focusHtml.match(/>多域共写</g) ?? [])).toHaveLength(1);
    expect(focusHtml).not.toContain("聚焦 →");
    const neighborHtml = renderNode("table:users");
    expect(neighborHtml).toContain("聚焦 →");
    const coopHtml = renderNode(nodes.find((node) => node.type === "dataCoop")!.id);
    expect(coopHtml).toContain("createOrder");
    expect(coopHtml).toContain("src/billing/orders.ts:44");
    const partyHtml = renderNode(nodes.find((node) => node.type === "dataParty" && (node.data.entry as { party: { label: string } }).party.label === "createOrder")!.id);
    expect(partyHtml).toContain("写");
    expect(partyHtml).toContain("createOrder");
  });

  it("隐式表 L3 用产品化说明代替研发自证文案，读写方路径显示可读短文件名", () => {
    renderModel(recipe({ dataDisplay: "table", dataFocusTable: "table:audit_logs" }));
    const stage = harness.stage!;
    const focus = stage.nodes.find((node) => node.type === "dataL3Table" && node.id === "table:audit_logs")!;
    const focusHtml = renderToStaticMarkup(<ReactFlowProvider>{stage.nodeTypes.dataL3Table!({ data: focus.data, selected: false })}</ReactFlowProvider>);
    expect(focusHtml).toContain("暂无表结构定义 · 仅检测到代码读写");
    expect(focusHtml).not.toContain("伪造");
    expect(focusHtml).not.toContain("无列元数据");
    expect(focusHtml).not.toContain("未抽取");
    const partyNodes = stage.nodes.filter((node) => node.type === "dataParty");
    expect(partyNodes.length).toBeGreaterThan(0);
    for (const node of partyNodes) {
      const partyHtml = renderToStaticMarkup(<ReactFlowProvider>{stage.nodeTypes.dataParty!({ data: node.data, selected: false })}</ReactFlowProvider>);
      expect(partyHtml).not.toMatch(/…\//);
      expect(partyHtml).toMatch(/[a-z_]+\.(?:ts|py):\d+/);
    }
  });

  it("只看精确连线时 L3 固定 1 跳仍保留显式关联，但隐藏业务协同卡片", () => {
    renderModel(recipe({
      dataDisplay: "table",
      dataFocusTable: "table:orders",
      filters: { ...defaultRecipe().filters, extracted_only: true },
    }));
    const nodes = harness.stage!.nodes;
    expect(nodes.filter((node) => node.type === "dataCoop")).toHaveLength(0);
    expect(nodes.filter((node) => node.type === "dataL3Table").map((node) => node.id).sort()).toEqual([
      "table:order_items", "table:orders", "table:users",
    ]);
    const labels = harness.stage!.edges.map((edge) => edge.label ?? "");
    expect(labels).toContain("FK");
    expect(labels).toContain("JOIN");
    expect(labels).not.toContain("同事务");
    expect(labels).not.toContain("协同 · 1 函数");
  });

  it("双击右列关联表或聚焦按钮切换焦点；固定 1 跳；方向切换重算上下端口", () => {
    const recipes: ViewRecipe[] = [];
    const data = {
      ...richDataModelFixture,
      parties: [
        ...richDataModelFixture.parties,
        { side: "reader" as const, container_id: "container:billing", id: "src/billing/orders.ts::createOrder", label: "createOrder", kind: "function" as const, file: "src/billing/orders.ts", line: 40, site_line: 41 },
      ],
      edges: [
        ...richDataModelFixture.edges,
        { src: "src/billing/orders.ts::createOrder", dst: "table:orders", relation: "reads_table" as const, confidence: "EXTRACTED" as const, file: "src/billing/orders.ts", line: 41 },
      ],
    };
    harness.data = data;
    renderModel(recipe({ dataDisplay: "table", dataFocusTable: "table:orders" }), (next) => { recipes.push(next); });
    const stage = harness.stage!;
    const stageOnDoubleClick = (stage as unknown as { onNodeDoubleClick(node: CapturedNode): void }).onNodeDoubleClick;
    expect(typeof stageOnDoubleClick).toBe("function");
    stageOnDoubleClick({ id: "table:users", data: { presentation: { table: data.tables[1] }, focused: false } });
    expect(recipes[0]).toMatchObject({ dataDisplay: "table", dataFocusTable: "table:users" });
    // 同函数既读又写合并一张卡：角标同时显示读/写，边标签 读·写。
    expect(harness.stage!.edges.some((edge) => edge.label === "读·写")).toBe(true);
    const partyNode = harness.stage!.nodes.find((node) => node.type === "dataParty" && (node.data.entry as { party: { label: string } }).party.label === "createOrder")!;
    expect(((partyNode.data.entry as { sides: string[] }).sides).sort()).toEqual(["reader", "writer"]);

    harness.direction = "DOWN";
    renderModel(recipe({ dataDisplay: "table", dataFocusTable: "table:orders" }));
    expect(harness.options.at(-1)?.["elk.direction"]).toBe("DOWN");
    const ports = harness.stage!.nodes.find((node) => node.id === "table:orders")!.data.ports as Array<{ side: string }>;
    expect(ports.length).toBeGreaterThan(0);
    expect(ports.every((port) => port.side === "top" || port.side === "bottom")).toBe(true);
    expect(harness.stage!.layoutDirection !== "fixed" && harness.stage!.layoutDirection.direction).toBe("DOWN");
  });

  it("主画布结构守卫：只消费 core 投影、GraphStage 必填方向、softNodeFocus、无旧废案控件", () => {
    const rawSource = readFileSync(new URL("./DataModelView.tsx", import.meta.url), "utf8");
    const source = rawSource.replace(/\/\*[\\s\\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
    expect(source).toContain("client.dataModel(params)");
    expect(source).toContain("dataModelFitIdentity({");
    expect(source).toContain("<GraphStage");
    expect(source).toContain("softNodeFocus: true");
    expect(source).toContain("<RowPortHandles");
    expect(source).toContain("layoutDirection={{ direction, onToggle: toggleDirection }}");
    expect(source).toContain("clearSelection()");
    expect(source).toContain("lastFocusRef");
    expect(source).toContain("<MetricsPopover");
    expect(source).toContain("MetricsPopover");
    expect(source).not.toContain("<span className=\"summary-pill");
    expect(source).not.toContain("data-v2-head-tools");
    expect(source).not.toContain("segmented-control");
    expect(source).not.toContain("data-overview-modes");
    expect(source).not.toContain("data-coop-toggle");
    expect(source).not.toContain("data-hops-toggle");
    expect(source).not.toContain("L1AssetGrid");
    const appSource = readFileSync(new URL("../../App.tsx", import.meta.url), "utf8");
    expect(appSource).toContain("dataFocusKey");
    expect(appSource).toContain("setInspector(null)");
    expect(appSource).toContain("setInspectorAuditFocus((value) => value + 1)");
    expect(source).not.toMatch(/<ReactFlow\b/);
    expect(source).not.toContain("展开1跳ERD");
    expect(source).not.toContain("展开2跳ERD");
    expect(source).not.toContain("已选表");
    expect(source).not.toContain("ViewContextChip");
    expect(source).not.toContain("boundary" + "Mode");
    expect(source).not.toContain("onMode");
    expect(source).not.toContain("onView");
  });
});
