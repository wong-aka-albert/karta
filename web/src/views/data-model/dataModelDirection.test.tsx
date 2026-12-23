import { isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ReactFlowProvider } from "@xyflow/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { DataModelView as DataModelProjection } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { toggleGraphDirection, type GraphDirection, type GraphLayoutDirection } from "../../shared/graphDirection";
import { GraphDirectionContext } from "../../components/shell/GraphStage";
import { richDataModelFixture, richErdFixture } from "./fixtures";
import { DataModelView } from "./DataModelView";

interface CapturedNode {
  id: string;
  type?: string;
  data: Record<string, unknown>;
  selected?: boolean;
}

interface CapturedStageProps {
  nodes: CapturedNode[];
  edges: Array<{ id: string }>;
  layoutDirection: GraphLayoutDirection;
  fitIdentity?: string | null;
  nodeTypes: Record<string, (props: { data: Record<string, unknown>; selected: boolean }) => ReactNode>;
  children?: ReactNode;
}

function stageDirection(stage: CapturedStageProps): GraphDirection {
  if (stage.layoutDirection === "fixed") throw new Error("DataModelView 的方向策略不应为 fixed");
  return stage.layoutDirection.direction;
}

function toggleStage(stage: CapturedStageProps): void {
  if (stage.layoutDirection === "fixed") throw new Error("DataModelView 的方向策略不应为 fixed");
  stage.layoutDirection.onToggle();
}

const harness = vi.hoisted(() => ({
  data: null as DataModelProjection | null,
  loading: false,
  error: null as string | null,
  directionOverride: null as GraphDirection | null,
  directionInitials: [] as GraphDirection[],
  layoutOptions: [] as Array<Record<string, string>>,
  stageProps: null as CapturedStageProps | null,
}));

vi.mock("../../hooks/useData", () => ({
  useData: () => ({ data: harness.data, loading: harness.loading, error: harness.error }),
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
    const direction = options["elk.direction"] === "DOWN" ? "DOWN" : "RIGHT";
    const positions: Record<string, { x: number; y: number; width: number; height: number }> = {};
    let index = 0;
    const visit = (node: ElkNode, depth: number): void => {
      if (node.id !== "root") {
        const width = node.width ?? (node.children?.length ? 420 : 240);
        const height = node.height ?? (node.children?.length ? 320 : 110);
        positions[node.id] = {
          x: direction === "RIGHT" ? (index % 3) * 70 + depth * 10 : (index % 2) * 30,
          y: direction === "DOWN" ? index * 175 : (index % 4) * 36,
          width,
          height,
        };
        index += 1;
      }
      for (const child of node.children ?? []) visit(child, depth + 1);
    };
    if (graph) visit(graph, 0);
    return { positions, edges: {}, loading: false, error: null };
  },
}));

vi.mock("../../components/shell/GraphStage", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/shell/GraphStage")>();
  return {
    ...actual,
    GraphStage: (props: CapturedStageProps): ReactNode => {
      harness.stageProps = props;
      return <div data-testid="mock-graph-stage" />;
    },
  };
});

const noop = () => {};

function recipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "data_model", ...overrides };
}

function renderModel(currentRecipe: ViewRecipe, onRecipe = vi.fn()): void {
  harness.stageProps = null;
  renderToStaticMarkup(
    <DataModelView
      client={{} as never}
      recipe={currentRecipe}
      onRecipe={onRecipe}
      onNode={noop}
      onEdge={noop}
      onImpact={noop}
      onBusinessEmpty={noop}
      onDataData={noop}
    />,
  );
}

function handlePairs(markup: string): Array<{ position: string; type: "target" | "source" }> {
  return [...markup.matchAll(/<div data-handlepos="([^"]+)"([^>]*)><\/div>/g)].map((match) => ({
    position: match[1]!,
    type: (match[2]!.match(/class="([^"]*)"/)?.[1] ?? "").split(/\s+/).includes("target") ? "target" : "source",
  }));
}

function cardHandles(
  stage: CapturedStageProps,
  node: CapturedNode,
  direction: GraphDirection,
): Array<{ position: string; type: string }> {
  const renderer = stage.nodeTypes[node.type ?? ""]!;
  return handlePairs(renderToStaticMarkup(
    <GraphDirectionContext.Provider value={direction}>
      <ReactFlowProvider>{renderer({ data: node.data, selected: Boolean(node.selected) })}</ReactFlowProvider>
    </GraphDirectionContext.Provider>,
  ));
}

function focusViewportPosition(stage: CapturedStageProps): { posX: number | undefined; posY: number | undefined } {
  const child = stage.children;
  if (!isValidElement<{ tableId: string | null; posX?: number; posY?: number }>(child)) {
    throw new Error("GraphStage 内缺少 FocusTableViewport");
  }
  return { posX: child.props.posX, posY: child.props.posY };
}

describe("DataModelView 方向切换集成（ownership 与 ERD）", () => {
  beforeEach(() => {
    harness.data = richDataModelFixture;
    harness.loading = false;
    harness.error = null;
    harness.directionOverride = null;
    harness.directionInitials = [];
    harness.layoutOptions = [];
    harness.stageProps = null;
  });

  it("ownership：默认 RIGHT，切 DOWN 同步 options/两类 Handles/fitIdentity/focus 坐标且不写 recipe，再切回 RIGHT", () => {
    const onRecipe = vi.fn();
    const current = recipe({ dataMode: "ownership", dataFocusTable: "table:orders" });
    renderModel(current, onRecipe);
    const rightStage = harness.stageProps!;
    expect(stageDirection(rightStage)).toBe("RIGHT");
    expect(typeof rightStage.layoutDirection).toBe("object");
    expect(harness.directionInitials).toEqual(["RIGHT"]);
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    expect(rightStage.fitIdentity).toContain("RIGHT");

    const rightCards = rightStage.nodes.filter((node) => node.type === "dataParty" || node.type === "dataTable");
    expect(rightCards.some((node) => node.type === "dataParty")).toBe(true);
    expect(rightCards.some((node) => node.type === "dataTable")).toBe(true);
    for (const card of rightCards) {
      expect(card.data).not.toHaveProperty("direction");
      expect(cardHandles(rightStage, card, "RIGHT")).toEqual([
        { type: "target", position: "left" },
        { type: "source", position: "right" },
      ]);
    }
    const rightIds = rightStage.nodes.map((node) => node.id).sort();
    const rightFocus = focusViewportPosition(rightStage);

    toggleStage(rightStage);
    expect(harness.directionOverride).toBe("DOWN");
    expect(onRecipe).not.toHaveBeenCalled();
    renderModel(current, onRecipe);
    const downStage = harness.stageProps!;
    expect(stageDirection(downStage)).toBe("DOWN");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("DOWN");
    expect(downStage.fitIdentity).not.toBe(rightStage.fitIdentity);
    expect(downStage.fitIdentity).toContain("DOWN");
    expect(downStage.nodes.map((node) => node.id).sort()).toEqual(rightIds);
    const downCards = downStage.nodes.filter((node) => node.type === "dataParty" || node.type === "dataTable");
    for (const card of downCards) {
      expect(card.data).not.toHaveProperty("direction");
      expect(cardHandles(downStage, card, "DOWN")).toEqual([
        { type: "target", position: "top" },
        { type: "source", position: "bottom" },
      ]);
    }
    const downFocus = focusViewportPosition(downStage);
    expect(downFocus).not.toEqual(rightFocus);
    expect(downStage.nodes.find((node) => node.id === "table:orders")?.selected).toBe(true);

    toggleStage(downStage);
    renderModel(current, onRecipe);
    const backStage = harness.stageProps!;
    expect(stageDirection(backStage)).toBe("RIGHT");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    expect(backStage.fitIdentity).toBe(rightStage.fitIdentity);
    for (const card of backStage.nodes.filter((node) => node.type === "dataTable")) {
      expect(cardHandles(backStage, card, "RIGHT")).toEqual([
        { type: "target", position: "left" },
        { type: "source", position: "right" },
      ]);
    }
    expect(onRecipe).not.toHaveBeenCalled();
  });

  it("ERD：LR/DOWN 均可切，TableCard Handles 与 focus viewport 随方向更新，节点集合仍是真实表邻域", () => {
    harness.data = richErdFixture;
    const onRecipe = vi.fn();
    const current = recipe({ dataMode: "erd", dataFocusTable: "table:orders", dataErdHops: 1 });
    renderModel(current, onRecipe);
    const rightStage = harness.stageProps!;
    const tableIds = rightStage.nodes.filter((node) => node.type === "dataTable").map((node) => node.id).sort();
    expect(tableIds.length).toBeGreaterThanOrEqual(2);
    expect(rightStage.nodes.some((node) => node.type === "dataParty")).toBe(false);
    expect(stageDirection(rightStage)).toBe("RIGHT");

    toggleStage(rightStage);
    renderModel(current, onRecipe);
    const downStage = harness.stageProps!;
    expect(stageDirection(downStage)).toBe("DOWN");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("DOWN");
    expect(downStage.fitIdentity).not.toBe(rightStage.fitIdentity);
    expect(downStage.nodes.filter((node) => node.type === "dataTable").map((node) => node.id).sort()).toEqual(tableIds);
    for (const card of downStage.nodes.filter((node) => node.type === "dataTable")) {
      expect(card.data).not.toHaveProperty("direction");
      expect(cardHandles(downStage, card, "DOWN")).toEqual([
        { type: "target", position: "top" },
        { type: "source", position: "bottom" },
      ]);
    }
    expect(focusViewportPosition(downStage)).not.toEqual(focusViewportPosition(rightStage));
    expect(onRecipe).not.toHaveBeenCalled();
  });
});
