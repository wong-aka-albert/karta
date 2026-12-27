import { isValidElement, useContext, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Edge, Node } from "@xyflow/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphDirection, GraphLayoutDirection } from "../../shared/graphDirection";
import {
  DirectedHandles,
  GraphDirectionContext,
  GraphStage,
  type GraphStageInteraction,
  type GraphStageProps,
} from "./GraphStage";
import { CanvasControlIsland } from "./ViewShell";

interface MockNodeProps {
  children?: ReactNode;
}

interface MockHandleProps {
  type?: string;
  position?: string;
  isConnectable?: boolean;
}

const harness = vi.hoisted(() => ({
  rfProps: null as null | Record<string, unknown>,
  controlProps: null as null | Record<string, unknown>,
  spacePan: false,
}));

vi.mock("@xyflow/react", () => ({
  Position: { Left: "left", Right: "right", Top: "top", Bottom: "bottom" },
  ReactFlow: (props: MockNodeProps & Record<string, unknown>) => {
    harness.rfProps = props;
    return <div className="mock-rf">{props.children}</div>;
  },
  Handle: (props: MockHandleProps) => (
    <span
      data-handle-type={props.type}
      data-handlepos={props.position}
      {...(props.isConnectable === undefined ? {} : { "data-connectable": String(props.isConnectable) })}
    />
  ),
  Background: () => null,
  MiniMap: () => null,
}));

vi.mock("../base/CanvasLegend", () => ({ CanvasLegend: () => null }));
vi.mock("./ViewShell", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./ViewShell")>();
  return {
    ...actual,
    // 与真实 CanvasControlIsland 同口径：只有传入 onToggleDirection 才渲染方向按钮。
    FlowCanvasControlIsland: (props: Record<string, unknown>) => {
      harness.controlProps = props;
      return props.onToggleDirection ? (
        <button
          type="button"
          className="canvas-control-direction"
          onClick={props.onToggleDirection as () => void}
        >{props.direction === "RIGHT" ? "LR →" : "TB ↓"}</button>
      ) : null;
    },
  };
});
vi.mock("../base/dataModelFit", () => ({ LayoutFitController: () => null }));
vi.mock("../../hooks/canvasViewport", () => ({
  PRIMARY_MOUSE_BUTTON: 0,
  MIDDLE_MOUSE_BUTTON: 1,
  SPACE_PAN_CLASS: "space-pan",
  useSpacePan: () => harness.spacePan,
}));

type TestNode = Node<{ label?: string }>;
type TestEdge = Edge;

const node: TestNode = { id: "node-a", position: { x: 0, y: 0 }, data: { label: "A" } };

function interaction(overrides: Partial<GraphStageInteraction<TestNode>> = {}): GraphStageInteraction<TestNode> {
  return {
    onNodesChange: vi.fn(),
    resetLayout: vi.fn(),
    canReset: false,
    selectNode: vi.fn(),
    selectEdge: vi.fn(),
    hoverNode: vi.fn(),
    hoverEdge: vi.fn(),
    clearSelection: vi.fn(),
    ...overrides,
  };
}

function renderStage(
  currentInteraction: GraphStageInteraction<TestNode>,
  props: {
    onNodeClick?: (node: TestNode) => void;
    onNodeDoubleClick?: (node: TestNode) => void;
    onPaneClick?: () => void;
    layoutDirection?: GraphLayoutDirection;
    hideReset?: boolean;
    nodesDraggable?: boolean;
    children?: ReactNode;
  } = {},
): string {
  return renderToStaticMarkup(
    <GraphStage<TestNode, TestEdge>
      nodes={[node]}
      edges={[]}
      nodeTypes={{}}
      interaction={currentInteraction}
      onNodeClick={props.onNodeClick ?? (() => {})}
      {...(props.onNodeDoubleClick ? { onNodeDoubleClick: props.onNodeDoubleClick } : {})}
      onEdgeClick={() => {}}
      legendTitle="图例"
      legendItems={[]}
      fitIdentity={null}
      layoutDirection={props.layoutDirection ?? { direction: "RIGHT", onToggle: () => {} }}
      {...(props.onPaneClick ? { onPaneClick: props.onPaneClick } : {})}
      {...(props.hideReset === undefined ? {} : { hideReset: props.hideReset })}
      {...(props.nodesDraggable === undefined ? {} : { nodesDraggable: props.nodesDraggable })}
    >
      {props.children}
    </GraphStage>,
  );
}

function findDirectionButton(node: ReactNode): ReactElement<{ onClick?: () => void }> | null {
  if (Array.isArray(node)) {
    for (const child of node) {
      const found = findDirectionButton(child);
      if (found) return found;
    }
    return null;
  }
  if (!isValidElement<{ className?: string; children?: ReactNode }>(node)) return null;
  if (node.props.className?.split(/\s+/).includes("canvas-control-direction")) {
    return node as ReactElement<{ onClick?: () => void }>;
  }
  return findDirectionButton(node.props.children);
}

interface HandleAttr {
  type: string;
  position: string;
  connectable?: string;
}

function handleAttrs(markup: string): HandleAttr[] {
  return [...markup.matchAll(/<span ([^>]*data-handle-type="[^"]+"[^>]*)><\/span>/g)].map((match) => {
    const attrs = match[1]!;
    const type = attrs.match(/data-handle-type="([^"]+)"/)![1]!;
    const position = attrs.match(/data-handlepos="([^"]+)"/)![1]!;
    const connectable = attrs.match(/data-connectable="([^"]+)"/)?.[1];
    return {
      type,
      position,
      ...(connectable === undefined ? {} : { connectable }),
    };
  });
}

/** 模拟自定义节点：通过公共 context 读取方向并渲染公共句柄。 */
function DirectionProbe() {
  const direction = useContext(GraphDirectionContext);
  return (
    <div data-direction-probe={direction}>
      <DirectedHandles />
    </div>
  );
}

describe("GraphStage 单击/双击/空白透传契约", () => {
  beforeEach(() => {
    harness.rfProps = null;
    harness.controlProps = null;
    harness.spacePan = false;
  });

  it("onNodeDoubleClick 透传节点对象且不干扰既有单击回调", () => {
    const onClick = vi.fn();
    const onDoubleClick = vi.fn();
    const onSelectNode = vi.fn();
    renderStage(interaction({ selectNode: onSelectNode }), { onNodeClick: onClick, onNodeDoubleClick: onDoubleClick });

    const props = harness.rfProps!;
    (props.onNodeClick as (event: unknown, clicked: TestNode) => void)({}, node);
    expect(onSelectNode).toHaveBeenCalledWith(node.id);
    expect(onClick).toHaveBeenCalledWith(node);
    expect(onDoubleClick).not.toHaveBeenCalled();

    (props.onNodeDoubleClick as (event: unknown, clicked: TestNode) => void)({}, node);
    expect(onDoubleClick).toHaveBeenCalledTimes(1);
    expect(onDoubleClick).toHaveBeenCalledWith(node);
  });

  it("不传双击回调时不注册 ReactFlow onNodeDoubleClick；空格平移态不触发下钻", () => {
    renderStage(interaction(), {});
    expect(harness.rfProps!).not.toHaveProperty("onNodeDoubleClick");

    harness.spacePan = true;
    const onDoubleClick = vi.fn();
    renderStage(interaction(), { onNodeDoubleClick: onDoubleClick });
    (harness.rfProps!.onNodeDoubleClick as (event: unknown, clicked: TestNode) => void)({}, node);
    expect(onDoubleClick).not.toHaveBeenCalled();
  });

  it("空白点击先 interaction.clearSelection 再调用视图 onPaneClick，节点透传不变", () => {
    const order: string[] = [];
    renderStage(interaction({
      clearSelection: () => { order.push("clear"); },
    }), {
      onPaneClick: () => { order.push("pane"); },
    });
    (harness.rfProps!.onPaneClick as (event: unknown) => void)({});
    expect(order).toEqual(["clear", "pane"]);
    expect(harness.rfProps!.nodes).toEqual([node]);
    expect(harness.rfProps!.elementsSelectable).toBe(true);
  });

  it("全站图画布统一为滚轮缩放、主键/中键拖动；只读局部图仍可平移缩放但不可拖节点", () => {
    renderStage(interaction());
    expect(harness.rfProps).toMatchObject({
      zoomOnScroll: true,
      panOnScroll: false,
      panOnDrag: [0, 1],
      nodesDraggable: true,
    });

    renderStage(interaction(), { nodesDraggable: false, hideReset: true });
    expect(harness.rfProps).toMatchObject({ panOnDrag: [0, 1], zoomOnScroll: true, nodesDraggable: false });
    expect(harness.controlProps).not.toHaveProperty("onReset");
    expect(harness.controlProps).not.toHaveProperty("canReset");

    harness.spacePan = true;
    renderStage(interaction());
    expect(harness.rfProps!.nodesDraggable).toBe(false);
  });
});

describe("GraphStage 强制方向契约", () => {
  beforeEach(() => {
    harness.rfProps = null;
    harness.controlProps = null;
    harness.spacePan = false;
  });

  it("layoutDirection 在 GraphStageProps 中为必填判别联合（漏声明/旧 prop 即 TS 错误）", () => {
    const base = {
      nodes: [node],
      edges: [] as TestEdge[],
      nodeTypes: {},
      interaction: interaction(),
      onNodeClick: () => {},
      onEdgeClick: () => {},
      legendTitle: "图例",
      legendItems: [],
      fitIdentity: null,
    };
    // @ts-expect-error 缺少必填 layoutDirection
    const missingDirection: GraphStageProps<TestNode, TestEdge> = { ...base };
    // @ts-expect-error 旧 direction 不是兼容别名，仍缺必填 layoutDirection
    const legacyProps: GraphStageProps<TestNode, TestEdge> = { ...base, direction: "RIGHT", onToggleDirection: vi.fn() };
    // @ts-expect-error layoutDirection 只接受 RIGHT/DOWN 对象或 "fixed"
    const invalidString: GraphStageProps<TestNode, TestEdge> = { ...base, layoutDirection: "LEFT" };
    // @ts-expect-error 对象形态必须同时声明 direction 与 onToggle
    const missingToggle: GraphStageProps<TestNode, TestEdge> = { ...base, layoutDirection: { direction: "DOWN" } };
    const toggleable: GraphStageProps<TestNode, TestEdge> = {
      ...base,
      layoutDirection: { direction: "DOWN", onToggle: vi.fn() },
    };
    const fixed: GraphStageProps<TestNode, TestEdge> = { ...base, layoutDirection: "fixed" };
    expect(missingDirection).toBeDefined();
    expect(legacyProps).toBeDefined();
    expect(invalidString).toBeDefined();
    expect(missingToggle).toBeDefined();
    expect(toggleable.layoutDirection).toEqual({ direction: "DOWN", onToggle: expect.any(Function) });
    expect(fixed.layoutDirection).toBe("fixed");
  });

  it("对象形态始终向底层 FlowCanvasControlIsland 传 direction/onToggleDirection，按钮回调真实触发", () => {
    const onToggle = vi.fn();
    const rightHtml = renderStage(interaction(), { layoutDirection: { direction: "RIGHT", onToggle } });
    expect(harness.controlProps).toMatchObject({ direction: "RIGHT", onToggleDirection: onToggle });
    expect(rightHtml).toContain("LR →");

    const downHtml = renderStage(interaction(), { layoutDirection: { direction: "DOWN", onToggle } });
    expect(harness.controlProps).toMatchObject({ direction: "DOWN", onToggleDirection: onToggle });
    expect(downHtml).toContain("TB ↓");

    // 触发真实 CanvasControlIsland 的方向按钮 onClick，而不只检查字符串标签。
    const islandTree = CanvasControlIsland({
      direction: "DOWN",
      onToggleDirection: onToggle,
      onReset: () => {},
    });
    const button = findDirectionButton(islandTree);
    expect(button).not.toBeNull();
    button!.props.onClick?.();
    expect(onToggle).toHaveBeenCalledTimes(1);
  });

  it('"fixed" 不显示方向按钮：不向控制岛传 direction/onToggleDirection，底层也无方向按钮', () => {
    const html = renderStage(interaction(), { layoutDirection: "fixed" });
    expect(harness.controlProps).not.toHaveProperty("direction");
    expect(harness.controlProps).not.toHaveProperty("onToggleDirection");
    expect(harness.controlProps).toMatchObject({ canReset: false, fitPadding: 0.12 });
    expect(html).not.toContain("canvas-control-direction");
    expect(html).not.toContain("LR →");
    expect(html).not.toContain("TB ↓");

    const fixedIsland = CanvasControlIsland({ onReset: () => {} });
    expect(findDirectionButton(fixedIsland)).toBeNull();
  });

  it("context 随 layoutDirection 同步：对象 RIGHT/DOWN 驱动节点句柄，fixed 给出确定性默认 RIGHT", () => {
    const rightHtml = renderStage(interaction(), {
      layoutDirection: { direction: "RIGHT", onToggle: () => {} },
      children: <DirectionProbe />,
    });
    expect(rightHtml).toContain('data-direction-probe="RIGHT"');
    expect(handleAttrs(rightHtml)).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);

    const downHtml = renderStage(interaction(), {
      layoutDirection: { direction: "DOWN", onToggle: () => {} },
      children: <DirectionProbe />,
    });
    expect(downHtml).toContain('data-direction-probe="DOWN"');
    expect(handleAttrs(downHtml)).toEqual([
      { type: "target", position: "top" },
      { type: "source", position: "bottom" },
    ]);

    const fixedHtml = renderStage(interaction(), {
      layoutDirection: "fixed",
      children: <DirectionProbe />,
    });
    expect(fixedHtml).toContain('data-direction-probe="RIGHT"');
    expect(handleAttrs(fixedHtml)).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);
    expect(fixedHtml).not.toContain("canvas-control-direction");
  });
});

describe("DirectedHandles 公共句柄组件", () => {
  const withDirection = (direction: GraphDirection, children: ReactNode) => (
    renderToStaticMarkup(
      <GraphDirectionContext.Provider value={direction}>{children}</GraphDirectionContext.Provider>,
    )
  );

  it("默认同时渲染 target + source，方位由 context 决定（DOWN: Top/Bottom）", () => {
    expect(handleAttrs(withDirection("RIGHT", <DirectedHandles />))).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);
    expect(handleAttrs(withDirection("DOWN", <DirectedHandles />))).toEqual([
      { type: "target", position: "top" },
      { type: "source", position: "bottom" },
    ]);
  });

  it("未提供 Provider 时使用确定性默认 RIGHT（fixed 图默认左右）", () => {
    expect(handleAttrs(renderToStaticMarkup(<DirectedHandles />))).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);
  });

  it("支持仅单侧节点：target={false} 仅 source，source={false} 仅 target", () => {
    expect(handleAttrs(withDirection("RIGHT", <DirectedHandles target={false} />))).toEqual([
      { type: "source", position: "right" },
    ]);
    expect(handleAttrs(withDirection("DOWN", <DirectedHandles target={false} />))).toEqual([
      { type: "source", position: "bottom" },
    ]);
    expect(handleAttrs(withDirection("RIGHT", <DirectedHandles source={false} />))).toEqual([
      { type: "target", position: "left" },
    ]);
    expect(handleAttrs(withDirection("DOWN", <DirectedHandles source={false} />))).toEqual([
      { type: "target", position: "top" },
    ]);
    expect(handleAttrs(withDirection("RIGHT", <DirectedHandles target={false} source={false} />))).toEqual([]);
  });

  it("透传 isConnectable：缺省时不额外声明，false 时两端都带上", () => {
    expect(handleAttrs(withDirection("RIGHT", <DirectedHandles />))).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);
    expect(handleAttrs(withDirection("RIGHT", <DirectedHandles isConnectable={false} />))).toEqual([
      { type: "target", position: "left", connectable: "false" },
      { type: "source", position: "right", connectable: "false" },
    ]);
  });
});
