import type { ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ReactFlowProvider } from "@xyflow/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { DataClient, EventsView as EventsProjection } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { toggleGraphDirection, type GraphDirection, type GraphLayoutDirection } from "../../shared/graphDirection";
import { GraphDirectionContext } from "../../components/shell/GraphStage";
import { richEventsFixture } from "./eventsFixture";
import { EventsView, eventsHeaderContext } from "./EventsView";

const CREATED = "event:kafka:order.created";
const SHIPPED = "event:kafka:order.shipped";
const REFUNDED = "event:nats:payment.refunded";

const harness = vi.hoisted(() => ({
  data: null as EventsProjection | null,
  loading: true,
  error: null as string | null,
  paramKeys: [] as string[],
  directionOverride: null as GraphDirection | null,
  directionInitials: [] as GraphDirection[],
  layoutOptions: [] as Array<Record<string, string>>,
  stageProps: null as null | {
    nodes: Array<{ id: string; type?: string; data: Record<string, unknown> }>;
    edges: Array<{ id: string }>;
    layoutDirection: GraphLayoutDirection;
    fitIdentity?: string | null;
    onNodeClick?: (node: { id: string; type?: string; data: Record<string, unknown> }) => void;
    nodeTypes: Record<string, (props: { data: Record<string, unknown>; selected: boolean }) => ReactNode>;
  },
}));

type StageProps = NonNullable<typeof harness.stageProps>;

function stageDirection(stage: StageProps): GraphDirection {
  if (stage.layoutDirection === "fixed") throw new Error("EventsView 的方向策略不应为 fixed");
  return stage.layoutDirection.direction;
}

function toggleStage(stage: StageProps): void {
  if (stage.layoutDirection === "fixed") throw new Error("EventsView 的方向策略不应为 fixed");
  stage.layoutDirection.onToggle();
}

vi.mock("../../hooks/useData", () => ({
  useData: (_load: unknown, deps: readonly unknown[]) => {
    harness.paramKeys.push(String(deps[1]));
    return { data: harness.data, loading: harness.loading, error: harness.error };
  },
}));

vi.mock("../../hooks/useGraphDirection", () => ({
  useGraphDirection: (initial: GraphDirection) => {
    harness.directionInitials.push(initial);
    return {
      direction: harness.directionOverride ?? initial,
      setDirection: (next: GraphDirection) => { harness.directionOverride = next; },
      toggleDirection: () => {
        harness.directionOverride = toggleGraphDirection(harness.directionOverride ?? initial);
      },
    };
  },
}));

vi.mock("../../layout/useElkLayout", () => ({
  useElkLayout: (graph: ElkNode | null, options: Record<string, string>) => {
    harness.layoutOptions.push({ ...options });
    const positions: Record<string, { x: number; y: number; width: number; height: number }> = {};
    const down = options["elk.direction"] === "DOWN";
    let index = 0;
    const visit = (node: ElkNode): void => {
      if (node.id !== "root") {
        positions[node.id] = {
          x: down ? (index % 2) * 340 : Math.floor(index / 3) * 360,
          y: down ? index * 190 : (index % 3) * 190,
          width: node.width ?? 240,
          height: node.height ?? 100,
        };
        index += 1;
      }
      for (const child of node.children ?? []) visit(child);
    };
    if (graph) visit(graph);
    return { positions, edges: {}, loading: false, error: null };
  },
}));

vi.mock("../../components/shell/GraphStage", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/shell/GraphStage")>();
  return {
    ...actual,
    GraphStage: (props: StageProps): ReactNode => {
      harness.stageProps = props;
      return <div data-testid="mock-graph-stage" />;
    },
  };
});

const noop = () => {};

function recipeWith(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "events", ...overrides };
}

function renderView(
  recipe: ViewRecipe,
  callbacks: {
    onNode?: (...args: never[]) => void;
    onRecipe?: (...args: never[]) => void;
    onEdge?: (...args: never[]) => void;
  } = {},
) {
  const client = { events: vi.fn(async () => richEventsFixture) } as unknown as DataClient;
  return renderToStaticMarkup(
    <EventsView
      client={client}
      recipe={recipe}
      onRecipe={callbacks.onRecipe ?? noop}
      onNode={callbacks.onNode ?? noop}
      onEdge={callbacks.onEdge ?? noop}
    />,
  );
}

describe("EventsView 平级异步事件主画布", () => {
  beforeEach(() => {
    harness.data = richEventsFixture;
    harness.loading = false;
    harness.error = null;
    harness.paramKeys = [];
    harness.stageProps = null;
    harness.directionOverride = null;
    harness.directionInitials = [];
    harness.layoutOptions = [];
  });

  it("加载中只渲染进度提示，不渲染空的 ReactFlow 假装成功", () => {
    harness.data = null;
    harness.loading = true;
    const html = renderView(recipeWith());
    expect(html).toContain("events-view");
    expect(html).toContain("异步事件流");
    expect(html).toContain("正在投影异步事件流");
    expect(html).not.toContain("react-flow");
    expect(html).not.toContain("mock-graph-stage");
    expect(html).toContain('aria-label="上下文路径"');
    expect(html).toContain("事件全景");
    expect(html).not.toContain("全局");
    expect(html).not.toContain("view-context-chip");
  });

  it("画布头上下文路径覆盖全景、搜索与通道聚焦，并只用根项回退", () => {
    const recipes: ViewRecipe[] = [];
    const root = eventsHeaderContext(recipeWith(), null, (next) => recipes.push(next));
    expect(root.map((item) => item.label)).toEqual(["事件全景"]);
    expect(root[0]?.current).toBe(true);
    expect(root[0]?.onClick).toBeUndefined();

    const searched = eventsHeaderContext(recipeWith({ eventsSearch: " order.created " }), null, (next) => recipes.push(next));
    expect(searched.map((item) => item.label)).toEqual(["事件全景", "搜索：order.created"]);
    expect(searched[1]?.current).toBe(true);
    searched[0]?.onClick?.();
    expect(recipes.at(-1)).toMatchObject({ eventsSearch: "", eventChannel: null });

    const focused = eventsHeaderContext(recipeWith({ eventChannel: REFUNDED }), "payment.refunded", (next) => recipes.push(next));
    expect(focused.map((item) => item.label)).toEqual(["事件全景", "payment.refunded"]);
    expect(focused[1]?.current).toBe(true);
    expect(focused.some((item) => String(item.label).includes("←"))).toBe(false);
    focused[0]?.onClick?.();
    expect(recipes.at(-1)).toMatchObject({ eventChannel: null });
  });

  it("未聚焦时画布三段图节点与 eventsSearch 目录切片一致，且不改变 core 查询参数", () => {
    const first = renderView(recipeWith({ eventsSearch: "order.created" }));
    expect(harness.stageProps).not.toBeNull();
    const ids = harness.stageProps!.nodes.map((node) => node.id);
    expect(ids).toContain(CREATED);
    expect(ids).toContain("event:channel-bus");
    expect(ids).not.toContain(SHIPPED);
    expect(ids).not.toContain(REFUNDED);
    expect(first).toContain("已连通 1 · 无人消费 0 · 孤立消费 0 通道");
    expect(first).toContain("搜索：order.created");
    expect(first).not.toContain("view-context-chip");
    expect(first).not.toContain("✓");
    expect(first).not.toContain("⚠");
    expect(first).not.toContain("○");

    renderView(recipeWith({ eventsSearch: "payment.refunded", eventChannel: SHIPPED }));
    // eventsSearch 与 eventChannel 都是纯前端切片，core 请求参数序列化保持不变
    expect(new Set(harness.paramKeys).size).toBe(1);
  });

  it("eventChannel 非空时聚焦单通道及真实相连参与方/容器，Header 显示通道并可清除聚焦", () => {
    const html = renderView(recipeWith({ eventChannel: REFUNDED }));
    const ids = harness.stageProps!.nodes.map((node) => node.id);
    expect(ids).toContain(REFUNDED);
    expect(ids).not.toContain(CREATED);
    expect(ids).not.toContain(SHIPPED);
    // 只保留真实相连的 on_refund 消费方节点，没有任何发布方节点
    const partyNodes = harness.stageProps!.nodes.filter((node) => node.data.party !== undefined);
    expect(partyNodes).toHaveLength(1);
    expect(partyNodes[0]!.data.party).toMatchObject({ label: "on_refund", side: "consumer" });
    expect(harness.stageProps!.edges).toHaveLength(1);

    expect(html).toContain("payment.refunded");
    expect(html).toContain('aria-label="上下文路径"');
    expect(html).toContain("清除通道聚焦，回到事件全景");
    expect(html).toContain("已连通 0 · 无人消费 0 · 孤立消费 1 通道");
    expect(html).not.toContain("view-context-chip");
    expect(html).not.toContain("←");
  });

  it("空仓库与过滤后为空区分口径，不渲染空图", () => {
    const emptyRepo: EventsProjection = {
      ...richEventsFixture,
      channels: [],
      parties: [],
      edges: [],
      publisher_groups: [],
      consumer_groups: [],
      total_count: 0,
      summary: {
        total_channels: 0, connected_count: 0, unconsumed_count: 0,
        orphan_consumer_count: 0, publisher_count: 0, consumer_count: 0,
      },
    };
    harness.data = emptyRepo;
    const emptyHtml = renderView(recipeWith());
    expect(emptyHtml).toContain("当前索引未发现异步事件");
    expect(emptyHtml).toContain("支持 AsyncAPI");
    expect(harness.stageProps).toBeNull();

    harness.data = richEventsFixture;
    const filteredHtml = renderView(recipeWith({ eventsSearch: "no-such-topic-xyz" }));
    expect(filteredHtml).toContain("当前过滤下没有事件通道");
    expect(filteredHtml).toContain("清除过滤");
    expect(harness.stageProps).toBeNull();
  });

  it("方向契约：默认 RIGHT；DOWN 同步 options、三段 Handles、fitIdentity 与边集合且不改 recipe；再切回 RIGHT", () => {
    const onRecipe = vi.fn();
    const onNode = vi.fn();
    const callbacks = { onRecipe, onNode };
    const handlesOf = (node: StageProps["nodes"][number], direction: GraphDirection) => {
      const stage = harness.stageProps!;
      const markup = renderToStaticMarkup(
        <GraphDirectionContext.Provider value={direction}>
          <ReactFlowProvider>{stage.nodeTypes[node.type ?? ""]!({ data: node.data, selected: false })}</ReactFlowProvider>
        </GraphDirectionContext.Provider>,
      );
      const pairs = [...markup.matchAll(/<div data-handlepos="([^"]+)"([^>]*)><\/div>/g)].map((match) => ({
        position: match[1],
        type: (match[2]!.match(/class="([^"]*)"/)?.[1] ?? "").split(/\s+/).includes("target") ? "target" : "source",
      }));
      return { pairs, markup };
    };

    renderView(recipeWith(), callbacks);
    const rightStage = harness.stageProps!;
    expect(stageDirection(rightStage)).toBe("RIGHT");
    expect(typeof rightStage.layoutDirection).toBe("object");
    expect(harness.directionInitials).toEqual(["RIGHT"]);
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    expect(rightStage.fitIdentity).toContain("RIGHT");
    const rightEdges = rightStage.edges.map((edge) => edge.id).sort();
    const publisher = rightStage.nodes.find((node) => node.type === "eventParty" && (node.data.party as { side: string }).side === "publisher")!;
    const consumer = rightStage.nodes.find((node) => node.type === "eventParty" && (node.data.party as { side: string }).side === "consumer")!;
    const channel = rightStage.nodes.find((node) => node.type === "eventChannel")!;
    expect(publisher.data).not.toHaveProperty("direction");
    expect(consumer.data).not.toHaveProperty("direction");
    expect(channel.data).not.toHaveProperty("direction");
    expect(handlesOf(publisher, "RIGHT").pairs).toEqual([{ type: "source", position: "right" }]);
    expect(handlesOf(consumer, "RIGHT").pairs).toEqual([{ type: "target", position: "left" }]);
    expect(handlesOf(channel, "RIGHT").pairs).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);
    expect(handlesOf(publisher, "RIGHT").markup).toContain("event-party-card publisher");
    expect(handlesOf(consumer, "RIGHT").markup).toContain("event-party-card consumer");

    rightStage.onNodeClick!(consumer);
    expect(onNode).toHaveBeenCalledWith(expect.objectContaining({ id: consumer.data.party && (consumer.data.party as { id: string }).id }));
    expect(onRecipe).not.toHaveBeenCalled();
    onNode.mockClear();

    toggleStage(rightStage);
    expect(harness.directionOverride).toBe("DOWN");
    renderView(recipeWith(), callbacks);
    const downStage = harness.stageProps!;
    expect(stageDirection(downStage)).toBe("DOWN");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("DOWN");
    expect(downStage.fitIdentity).not.toBe(rightStage.fitIdentity);
    expect(downStage.fitIdentity).toContain("DOWN");
    expect(downStage.edges.map((edge) => edge.id).sort()).toEqual(rightEdges);
    expect(downStage.nodes.length).toBe(rightStage.nodes.length);

    const downPublisher = downStage.nodes.find((node) => node.id === publisher.id)!;
    const downConsumer = downStage.nodes.find((node) => node.id === consumer.id)!;
    const downChannel = downStage.nodes.find((node) => node.id === channel.id)!;
    expect(handlesOf(downPublisher, "DOWN").pairs).toEqual([{ type: "source", position: "bottom" }]);
    expect(handlesOf(downConsumer, "DOWN").pairs).toEqual([{ type: "target", position: "top" }]);
    expect(handlesOf(downChannel, "DOWN").pairs).toEqual([
      { type: "target", position: "top" },
      { type: "source", position: "bottom" },
    ]);
    for (const card of downStage.nodes.filter((node) => node.type === "eventChannel" || node.type === "eventParty")) {
      expect(card.data).not.toHaveProperty("direction");
    }
    const busNode = downStage.nodes.find((node) => node.data.side === "bus");
    expect(busNode).toBeDefined();
    expect(onRecipe).not.toHaveBeenCalled();
    expect(onNode).not.toHaveBeenCalled();

    toggleStage(downStage);
    renderView(recipeWith(), callbacks);
    expect(stageDirection(harness.stageProps!)).toBe("RIGHT");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    expect(harness.stageProps!.fitIdentity).toBe(rightStage.fitIdentity);
  });
});
