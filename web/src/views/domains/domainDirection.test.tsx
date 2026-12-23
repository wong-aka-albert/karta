import { isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ReactFlowProvider } from "@xyflow/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import type {
  DataClient,
  DomainFile,
  DomainGovernanceDomain,
  DomainGovernanceView as DomainProjection,
  DomainTypeNode,
} from "../../api/types";
import type { GraphDirection, GraphLayoutDirection } from "../../shared/graphDirection";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { GraphDirectionContext, GraphStage } from "../../components/shell/GraphStage";
import { DomainGovernanceView, domainNodeTypes } from "./DomainGovernanceView";

interface SimSlot {
  kind: string;
  value?: unknown;
  deps?: readonly unknown[] | null;
  set?: (action: unknown) => void;
  cleanup?: (() => void) | void;
}

const sim = vi.hoisted(() => {
  const slots: SimSlot[] = [];
  let cursor = 0;
  let active = false;
  let pending: Array<{ index: number; run: () => void | (() => void) }> = [];
  const sameDeps = (left: readonly unknown[] | null | undefined, right: readonly unknown[] | undefined) => (
    left != null && right !== undefined && left.length === right.length
    && left.every((item, index) => Object.is(item, right[index]))
  );
  return {
    slots,
    get active() { return active; },
    begin() { active = true; cursor = 0; pending = []; },
    end() { active = false; },
    reset() {
      for (const slot of slots) if (typeof slot?.cleanup === "function") slot.cleanup();
      slots.length = 0;
      cursor = 0;
      pending = [];
      active = false;
    },
    state<T>(initial: T | (() => T)): [T, (action: T | ((prev: T) => T)) => void] {
      const index = cursor++;
      let slot = slots[index];
      if (!slot || slot.kind !== "state") {
        const entry: SimSlot = {
          kind: "state",
          value: typeof initial === "function" ? (initial as () => T)() : initial,
        };
        entry.set = (action: unknown) => {
          const current = entry.value as T;
          entry.value = typeof action === "function" ? (action as (prev: T) => T)(current) : action;
        };
        slots[index] = entry;
        slot = entry;
      }
      return [slot.value as T, slot.set as (action: T | ((prev: T) => T)) => void];
    },
    memo<T>(factory: () => T, deps: readonly unknown[] | undefined): T {
      const index = cursor++;
      const previous = slots[index];
      if (previous?.kind === "memo" && sameDeps(previous.deps, deps)) return previous.value as T;
      const value = factory();
      slots[index] = { kind: "memo", deps: deps ? [...deps] : null, value };
      return value;
    },
    effect(run: () => void | (() => void), deps: readonly unknown[] | undefined): void {
      const index = cursor++;
      const previous = slots[index];
      if (previous?.kind === "effect" && sameDeps(previous.deps, deps)) return;
      slots[index] = { kind: "effect", deps: deps ? [...deps] : null, cleanup: previous?.cleanup };
      pending.push({ index, run });
    },
    flush(): void {
      const batch = pending.splice(0);
      for (const item of batch) {
        const slot = slots[item.index]!;
        if (typeof slot.cleanup === "function") slot.cleanup();
        slot.cleanup = item.run();
      }
    },
  };
});

vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  return {
    ...actual,
    useState: <T,>(initial: T | (() => T)) => sim.active ? sim.state(initial) : actual.useState(initial),
    useMemo: <T,>(factory: () => T, deps: readonly unknown[]) => sim.active ? sim.memo(factory, deps) : actual.useMemo(factory, deps),
    useCallback: <T extends (...args: never[]) => unknown>(callback: T, deps: readonly unknown[]) => (
      sim.active ? sim.memo(() => callback, deps) : actual.useCallback(callback, deps)
    ),
    useEffect: (run: () => void | (() => void), deps?: readonly unknown[]) => {
      if (sim.active) sim.effect(run, deps);
      else actual.useEffect(run, deps);
    },
  };
});

vi.mock("../../hooks/useData", () => ({
  useData: () => ({ data: projectionFixture(), loading: false, error: null }),
}));

vi.mock("../../layout/useElkLayout", () => ({
  useElkLayout: (graph: ElkNode | null, options: Record<string, string>) => {
    harness.layoutOptions.push({ ...options });
    const positions: Record<string, { x: number; y: number; width: number; height: number }> = {};
    const edges: Record<string, { points: Array<{ x: number; y: number }>; labelPos: { x: number; y: number } }> = {};
    const down = options["elk.direction"] === "DOWN";
    let index = 0;
    const visit = (node: ElkNode, isRoot: boolean): void => {
      if (!isRoot) {
        const nested = (node.children?.length ?? 0) > 0;
        positions[node.id] = {
          x: down ? (index % 4) * 45 : index * 210,
          y: down ? index * 130 : (index % 4) * 45,
          width: node.width ?? (nested ? 1100 : 212),
          height: node.height ?? (nested ? 900 : 78),
        };
        index += 1;
      }
      for (const edge of node.edges ?? []) {
        edges[edge.id] = { points: [{ x: 0, y: 0 }, { x: 30, y: 20 }], labelPos: { x: 15, y: 10 } };
      }
      for (const child of node.children ?? []) visit(child, false);
    };
    if (graph) visit(graph, true);
    return { positions, edges, loading: false, error: null };
  },
}));

vi.mock("../../hooks/useInteractiveGraph", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../hooks/useInteractiveGraph")>();
  return {
    ...actual,
    useInteractiveGraph: <N, E>(nodes: N[], edges: E[]) => ({
      nodes,
      edges,
      onNodesChange: () => {},
      resetLayout: () => {},
      canReset: false,
      selectNode: () => {},
      selectEdge: () => {},
      hoverNode: () => {},
      hoverEdge: () => {},
      clearSelection: () => {},
    }),
  };
});

vi.mock("../../components/shell/GraphStage", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/shell/GraphStage")>();
  return {
    ...actual,
    GraphStage: () => null,
  };
});

const SERVICE_FILE = "src/order/service.rs";
const ENTRY_FILE = "src/order/http.rs";

function domainFile(path: string, role: DomainFile["boundary_role"], domainId = "order", label = "订单"): DomainFile {
  return {
    file: path,
    domain_id: domainId,
    domain_label: label,
    boundary_role: role,
    confidence: 0.9,
    entropy: 0.2,
    churn_score: 0.1,
    revision_count: 3,
    loc: 120,
    margin: 0.4,
    provenance_tier: "anchor_direct",
    conflict: false,
    signals: [],
    secondary_roles: [],
    encapsulation_leak: false,
    leak_evidence: [],
    mixed_direct_db_access: false,
  };
}

function projectionFixture(): DomainProjection {
  const typeNode: DomainTypeNode = {
    id: "type:OrderService",
    label: "OrderService",
    kind: "struct",
    role: "entity",
    container_id: SERVICE_FILE,
    file: SERVICE_FILE,
    line: 10,
    end_line: 30,
    group: "order",
    method_count: 2,
    sample_methods: [],
    field_out_count: 1,
    impl_count: 1,
    in_degree: 1,
    out_degree: 1,
    is_external_to_scope: false,
  };
  const orderFiles = [
    domainFile(ENTRY_FILE, "entrypoint"),
    domainFile(SERVICE_FILE, "internal"),
  ];
  const billingFiles = [domainFile("src/billing/invoice.rs", "exported_api", "billing", "账单")];
  const domains: DomainGovernanceDomain[] = [
    { id: "order", label: "订单", kind: "closed", file_count: orderFiles.length, loc: 240, files: orderFiles, smells: [] },
    { id: "billing", label: "账单", kind: "closed", file_count: billingFiles.length, loc: 120, files: billingFiles, smells: [] },
  ];
  return {
    domains,
    dock: [{ id: "shared_kernel", label: "SharedKernel", files: [domainFile("src/shared/money.rs", "internal", "shared_kernel", "SharedKernel")] }],
    edges: [{ src: "order", dst: "billing", state: "convergent", ref_count: 2, sample_callsites: [] }],
    file_edges: [{ src: ENTRY_FILE, dst: SERVICE_FILE, ref_count: 3 }],
    file_symbols: [{
      file: SERVICE_FILE,
      types: [typeNode],
      type_total: 1,
      types_truncated: false,
      symbols: [{ id: "fn:saveOrder", label: "saveOrder", kind: "function", file: SERVICE_FILE, line: 40, end_line: 60, is_entry: true }],
      symbol_total: 1,
      symbols_truncated: false,
    }],
    symbol_edges: [{ src: typeNode.id, dst: "fn:saveOrder", kind: "calls", count: 1, confidence: "EXTRACTED", sample_locations: [] }],
    audit_queue: [],
    metrics: { v_measure: 0.8, homogeneity: 0.8, completeness: 0.8, mean_dos: 0.8, mean_dof: 0.1, directory_purity: 0.8 },
    warnings: [],
    truncated: false,
  };
}

const harness = vi.hoisted(() => ({
  layoutOptions: [] as Array<Record<string, string>>,
}));

interface StageNode {
  id: string;
  type: string;
  data: Record<string, unknown>;
}

interface CapturedStageProps {
  nodes: StageNode[];
  layoutDirection: GraphLayoutDirection;
  fitIdentity: string | null;
  fitRequest?: number;
}

function stageDirection(stage: CapturedStageProps): GraphDirection {
  if (stage.layoutDirection === "fixed") throw new Error("DomainGovernanceView 的方向策略不应为 fixed");
  return stage.layoutDirection.direction;
}

function toggleStage(stage: CapturedStageProps): void {
  if (stage.layoutDirection === "fixed") throw new Error("DomainGovernanceView 的方向策略不应为 fixed");
  stage.layoutDirection.onToggle();
}

type SimProps = Parameters<typeof DomainGovernanceView>[0];

function renderSimulatedDomain(props: SimProps): CapturedStageProps {
  sim.begin();
  let tree: ReactNode;
  try {
    tree = DomainGovernanceView(props);
  } finally {
    sim.end();
  }
  sim.flush();
  const visit = (current: ReactNode): CapturedStageProps | null => {
    if (Array.isArray(current)) {
      for (const child of current) {
        const found = visit(child);
        if (found) return found;
      }
      return null;
    }
    if (!isValidElement<{ children?: ReactNode }>(current)) return null;
    if (current.type === GraphStage) return current.props as unknown as CapturedStageProps;
    return visit(current.props.children);
  };
  const stage = visit(tree);
  if (!stage) throw new Error("未找到 GraphStage 元素");
  return stage;
}

function baseSimProps(recipe: ViewRecipe, expandedFiles?: readonly string[]): SimProps {
  return {
    client: {} as DataClient,
    recipe,
    filters: { hide_tests: false, extracted_only: false, relations: [] },
    onRecipe: () => {},
    onNode: () => {},
    onEdge: () => {},
    onBusinessEmpty: () => {},
    ...(expandedFiles ? { expandedFiles, onToggleExpandedFile: () => {} } : {}),
  };
}

function handlePairs(markup: string): Array<{ position: string; type: "target" | "source" }> {
  return [...markup.matchAll(/<div data-handlepos="([^"]+)"([^>]*)><\/div>/g)].map((match) => ({
    position: match[1]!,
    type: (match[2]!.match(/class="([^"]*)"/)?.[1] ?? "").split(/\s+/).includes("target") ? "target" : "source",
  }));
}

function renderHandles(node: StageNode, direction: GraphDirection): Array<{ position: string; type: "target" | "source" }> {
  const renderer = domainNodeTypes[node.type as keyof typeof domainNodeTypes] as unknown as (props: {
    data: Record<string, unknown>;
    selected: boolean;
    width: number;
    height: number;
  }) => ReactNode;
  const markup = renderToStaticMarkup(
    <GraphDirectionContext.Provider value={direction}>
      <ReactFlowProvider>{renderer({ data: node.data, selected: false, width: 320, height: 220 })}</ReactFlowProvider>
    </GraphDirectionContext.Provider>,
  );
  return handlePairs(markup);
}

function expectDirectionForNodes(
  nodes: StageNode[],
  direction: GraphDirection,
  options: { expectedTypes?: string[]; frameMustHaveHandles?: boolean } = {},
): void {
  const target = direction === "DOWN" ? "top" : "left";
  const source = direction === "DOWN" ? "bottom" : "right";
  for (const expected of options.expectedTypes ?? []) {
    expect(nodes.some((node) => node.type === expected), `缺少节点类型 ${expected}`).toBe(true);
  }
  for (const node of nodes) {
    // 方向只由 GraphStage 的 layoutDirection → GraphDirectionContext 提供，不再灌进节点 data。
    expect(node.data).not.toHaveProperty("direction");
    const handles = renderHandles(node, direction);
    if (node.type === "dockCard") {
      expect(handles).toEqual([{ type: "target", position: target }]);
    } else if (node.type === "domainFrame" && node.data.onCollapse === undefined) {
      expect(handles).toEqual([]);
    } else {
      expect(handles).toEqual([
        { type: "target", position: target },
        { type: "source", position: source },
      ]);
    }
  }
}

describe("DomainGovernanceView 全节点类型方向契约（真实 useGraphDirection）", () => {
  beforeEach(() => {
    sim.reset();
    harness.layoutOptions = [];
  });

  it("聚焦域：文件、展开容器、TypeRow、EntryRow、Frame、Dock 与 ELK options/fitRequest 同步 RIGHT→DOWN→RIGHT", () => {
    const recipe: ViewRecipe = { ...defaultRecipe(), view: "domain_governance", focus: "order" };
    const props = baseSimProps(recipe, [SERVICE_FILE]);
    const initial = renderSimulatedDomain(props);
    expect(stageDirection(initial)).toBe("RIGHT");
    expect(harness.layoutOptions.every((item) => item["elk.direction"] === "RIGHT")).toBe(true);
    expectDirectionForNodes(initial.nodes, "RIGHT", {
      expectedTypes: ["domainFrame", "domainFile", "domainFileContainer", "domainTypeRow", "domainEntryRow", "dockCard"],
    });

    toggleStage(initial);
    const down = renderSimulatedDomain(props);
    expect(stageDirection(down)).toBe("DOWN");
    expect(down.fitRequest).toBe((initial.fitRequest ?? 0) + 1);
    expect(down.fitIdentity).not.toBe(initial.fitIdentity);
    expect(down.fitIdentity).toContain(":DOWN:");
    expect(harness.layoutOptions.slice(-3).every((item) => item["elk.direction"] === "DOWN")).toBe(true);
    expectDirectionForNodes(down.nodes, "DOWN", {
      expectedTypes: ["domainFrame", "domainFile", "domainFileContainer", "domainTypeRow", "domainEntryRow", "dockCard"],
    });

    toggleStage(down);
    const back = renderSimulatedDomain(props);
    expect(stageDirection(back)).toBe("RIGHT");
    expectDirectionForNodes(back.nodes, "RIGHT");
  });

  it("全景原地展开：expanded frame/files 与 DomainCard/Dock 在 RIGHT/DOWN 下由 context 换 Handles 且节点 data 不带 direction", () => {
    const recipe: ViewRecipe = { ...defaultRecipe(), view: "domain_governance", focus: null };
    const props = baseSimProps(recipe);
    const initial = renderSimulatedDomain(props);
    const card = initial.nodes.find((node) => node.type === "domainCard" && node.data.domain && (node.data.domain as DomainGovernanceDomain).id === "order")!;
    expect(card).toBeDefined();
    (card.data.onToggleExpand as () => void)();
    const expandedRight = renderSimulatedDomain(props);
    expect(expandedRight.nodes.some((node) => node.type === "domainFrame" && typeof node.data.onCollapse === "function")).toBe(true);
    expectDirectionForNodes(expandedRight.nodes, "RIGHT", {
      expectedTypes: ["domainFrame", "domainFile", "domainCard", "dockCard"],
    });

    toggleStage(expandedRight);
    const expandedDown = renderSimulatedDomain(props);
    expect(stageDirection(expandedDown)).toBe("DOWN");
    expectDirectionForNodes(expandedDown.nodes, "DOWN", {
      expectedTypes: ["domainFrame", "domainFile", "domainCard", "dockCard"],
    });
    const expandedFrame = expandedDown.nodes.find((node) => node.type === "domainFrame" && node.data.onCollapse !== undefined)!;
    expect(renderHandles(expandedFrame, "DOWN")).toEqual([
      { type: "target", position: "top" },
      { type: "source", position: "bottom" },
    ]);
  });
});
