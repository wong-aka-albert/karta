import { readFileSync } from "node:fs";
import { Children, isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import { ReactFlowProvider } from "@xyflow/react";
import ELK from "elkjs/lib/elk.bundled.js";
import { toggleGraphDirection, type GraphDirection, type GraphLayoutDirection } from "../../shared/graphDirection";
import { GraphDirectionContext } from "../../components/shell/GraphStage";
import { extractElkLayout } from "../../layout/routes";
import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowRole,
  ContractGroupCard,
  ContractsView as ContractsProjection,
  DataClient,
  PathEdge,
} from "../../api/types";
import type { ContextPathItem } from "../../components/shell/ViewShell";
import { shortPath, type InspectorNode } from "../../shared/ui";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { buildContractGroupGraph, contractGroupConnectedIds, type ContractGroupGraphModel } from "./contractsGroupGraph";
import { buildContractOverview, recipeForContractGroup } from "./contractsTopology";
import { haloPostsEndpoint } from "./haloPostsFixture";
import {
  CONTRACT_DEFINITION_FIT_MIN_ZOOM,
  ContractsView,
  contractFlowDisplayLocation,
  contractSupplementLimit,
  groupSupplementStillTruncated,
  contractGroupCardShortLabel,
  type ContractL2DisplayPayload,
  contractFlowEvidenceTitle,
  contractGroupFallbackTarget,
  contractGroupActiveFocusId,
  contractPinnedNodeMissingFromGroup,
  contractGroupCardAlertBadge,
  handleContractGroupEscapeKey,
  preferredContractGroup,
  contractGroupLayoutOptions,
} from "./ContractsView";

interface StageNode {
  id: string;
  data: Record<string, unknown>;
  className?: string;
  selected?: boolean;
  width?: number;
  height?: number;
  style?: { opacity?: number; stroke?: unknown };
}

interface StageEdge {
  id: string;
  source: string;
  target: string;
  className?: string;
  data?: Record<string, unknown>;
  style?: { opacity?: number };
}

interface CapturedStageProps {
  nodes: StageNode[];
  edges: StageEdge[];
  interaction: {
    hoverNode(id: string | null): void;
    clearSelection(): void;
  };
  onNodeClick(node: StageNode): void;
  onNodeDoubleClick?(node: StageNode): void;
  onPaneClick?(): void;
  nodeTypes?: Record<string, (props: { data: Record<string, unknown>; selected: boolean }) => ReactElement>;
  onEdgeClick(edge: StageEdge): void;
  miniMap?: boolean;
  fitMinZoom?: number;
  minZoom?: number;
  layoutDirection: GraphLayoutDirection;
  fitIdentity?: string | null;
}

function stageDirection(stage: CapturedStageProps): GraphDirection {
  if (stage.layoutDirection === "fixed") throw new Error("ContractsView 分层图方向策略不应为 fixed");
  return stage.layoutDirection.direction;
}

function toggleStage(stage: CapturedStageProps): void {
  if (stage.layoutDirection === "fixed") throw new Error("ContractsView 分层图方向策略不应为 fixed");
  stage.layoutDirection.onToggle();
}

interface CapturedShellProps {
  contextPath?: ReactNode;
  summaryPill?: ReactNode;
  banner?: ReactNode;
  children?: ReactNode;
}

const harness = vi.hoisted(() => ({
  data: null as ContractsProjection | null,
  loading: false,
  error: null as string | null,
  load: null as null | (() => Promise<unknown>),
  layoutLoading: false,
  layoutError: null as string | null,
  shell: null as null | {
    contextPath?: ReactNode;
    summaryPill?: ReactNode;
    banner?: ReactNode;
    children?: ReactNode;
  },
  contextItems: [] as ContextPathItem[],
  stageProps: null as CapturedStageProps | null,
  useDataCalls: 0,
  supplementData: null as unknown,
  supplementLoading: false,
  supplementError: null as string | null,
  supplementLoad: null as null | (() => Promise<unknown>),
  mainDeps: null as readonly unknown[] | null,
  supplementDeps: null as readonly unknown[] | null,
  dataSimActive: false,
  dataSlots: [] as Array<{
    deps: readonly unknown[] | null;
    data: unknown;
    loading: boolean;
    error: string | null;
    seq: number;
  }>,
  dataTasks: [] as Array<Promise<void>>,
  dataPendingEffects: [] as Array<{
    slot: { deps: readonly unknown[] | null; data: unknown; loading: boolean; error: string | null; seq: number };
    load: () => Promise<unknown>;
  }>,
  simRendering: false,
  directionOverride: null as GraphDirection | null,
  directionInitials: [] as GraphDirection[],
  layoutOptions: [] as Array<Record<string, string>>,
}));

const effectRunner = vi.hoisted(() => {
  type Slot = { deps: readonly unknown[] | null; value: unknown; cleanup: (() => void) | undefined };
  const slots: Slot[] = [];
  let cursor = 0;
  let active = false;
  let pending: Array<{ index: number; run: () => void | (() => void) }> = [];
  const sameDeps = (left: readonly unknown[] | null, right: readonly unknown[] | undefined) => (
    left !== null && right !== undefined && left.length === right.length && left.every((value, i) => Object.is(value, right[i]))
  );
  return {
    get active() { return active; },
    setActive(value: boolean) { active = value; },
    beginRender() { cursor = 0; pending = []; },
    memo<T>(factory: () => T, deps: readonly unknown[] | undefined): T {
      const index = cursor++;
      const previous = slots[index];
      if (previous && sameDeps(previous.deps, deps)) return previous.value as T;
      const value = factory();
      slots[index] = { deps: deps ? [...deps] : null, value, cleanup: previous ? previous.cleanup : undefined };
      return value;
    },
    effect(run: () => void | (() => void), deps: readonly unknown[] | undefined) {
      const index = cursor++;
      const previous = slots[index];
      if (!previous) {
        slots[index] = { deps: deps ? [...deps] : null, value: undefined, cleanup: undefined };
        pending.push({ index, run });
        return;
      }
      if (!sameDeps(previous.deps, deps)) {
        previous.deps = deps ? [...deps] : null;
        pending.push({ index, run });
      }
    },
    flush() {
      const batch = pending.splice(0);
      for (const item of batch) {
        const slot = slots[item.index]!;
        slot.cleanup?.();
        slot.cleanup = undefined;
        const cleanup = item.run();
        if (typeof cleanup === "function") slot.cleanup = cleanup;
      }
    },
    reset() {
      for (const slot of slots) slot.cleanup?.();
      slots.length = 0;
      pending = [];
      cursor = 0;
    },
  };
});

function simDepsChanged(previous: readonly unknown[] | null, next: readonly unknown[]): boolean {
  return previous === null || previous.length !== next.length || next.some((value, index) => !Object.is(value, previous[index]));
}

function runSimDataEffects(): void {
  const batch = harness.dataPendingEffects.splice(0);
  for (const { slot, load } of batch) {
    slot.loading = true;
    slot.error = null;
    slot.seq += 1;
    const seq = slot.seq;
    const task = (async () => {
      try {
        const result = await load();
        if (slot.seq === seq) {
          slot.data = result;
          slot.loading = false;
          slot.error = null;
        }
      } catch (error) {
        if (slot.seq === seq) {
          slot.data = null;
          slot.loading = false;
          slot.error = error instanceof Error ? error.message : String(error);
        }
      }
    })();
    harness.dataTasks.push(task);
  }
}

async function flushSimData(): Promise<void> {
  while (harness.dataTasks.length > 0) {
    const batch = harness.dataTasks.splice(0);
    await Promise.all(batch);
  }
}

function resetSimData(): void {
  harness.dataSimActive = false;
  harness.simRendering = false;
  harness.dataSlots.length = 0;
  harness.dataTasks.length = 0;
  harness.dataPendingEffects.length = 0;
  harness.useDataCalls = 0;
}

vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  type MemoHook = <T>(factory: () => T, deps?: readonly unknown[]) => T;
  type EffectHook = (effect: () => void | (() => void), deps?: readonly unknown[]) => void;
  const realMemo = actual.useMemo as unknown as (factory: () => unknown, deps?: readonly unknown[]) => unknown;
  const realEffect = actual.useEffect as unknown as EffectHook;
  return {
    ...actual,
    useMemo: ((factory: () => unknown, deps?: readonly unknown[]) => (
      effectRunner.active ? effectRunner.memo(factory, deps) : realMemo(factory, deps)
    )) as MemoHook,
    useEffect: ((run: () => void | (() => void), deps?: readonly unknown[]) => {
      if (effectRunner.active) effectRunner.effect(run, deps);
      else realEffect(run, deps);
    }) as EffectHook,
  };
});

vi.mock("../../hooks/useData", () => ({
  useData: (load: () => Promise<unknown>, deps: readonly unknown[]) => {
    if (harness.dataSimActive) {
      const index = harness.useDataCalls++;
      let slot = harness.dataSlots[index];
      if (!slot) {
        slot = { deps: null, data: null, loading: true, error: null, seq: 0 };
        harness.dataSlots[index] = slot;
      }
      if (harness.simRendering && simDepsChanged(slot.deps, deps)) {
        slot.deps = [...deps];
        harness.dataPendingEffects.push({ slot, load });
      }
      return { data: slot.data, loading: slot.loading, error: slot.error };
    }
    const index = harness.useDataCalls++;
    if (index === 0) {
      harness.load = load;
      harness.mainDeps = deps;
      return { data: harness.data, loading: harness.loading, error: harness.error };
    }
    harness.supplementLoad = load;
    harness.supplementDeps = deps;
    return { data: harness.supplementData, loading: harness.supplementLoading, error: harness.supplementError };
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
    graph?.children?.forEach((node, index) => {
      positions[node.id] = {
        x: (index % 5) * 240,
        y: Math.floor(index / 5) * 120,
        width: node.width ?? 184,
        height: node.height ?? 76,
      };
    });
    return { positions, edges: {}, loading: harness.layoutLoading, error: harness.layoutError };
  },
}));

vi.mock("../../components/shell/GraphStage", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/shell/GraphStage")>();
  return {
    ...actual,
    GraphStage: (props: CapturedStageProps): ReactNode => {
      harness.stageProps = props;
      return <div className="mock-graph-stage" />;
    },
  };
});

vi.mock("../../components/shell/ViewShell", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../components/shell/ViewShell")>();
  const Shell = (props: CapturedShellProps): ReactNode => {
    harness.shell = props;
    if (isValidElement<{ items: ContextPathItem[] }>(props.contextPath)) {
      harness.contextItems = props.contextPath.props.items;
    } else {
      harness.contextItems = [];
    }
    return (
      <section className="mock-shell">
        <header>{props.contextPath}{props.summaryPill}</header>
        {props.banner}
        <main>{props.children}</main>
      </section>
    );
  };
  return { ...actual, ViewShell: Shell };
});

const noop = () => {};

const CALLEE_FLOW_KIND: Record<ContractFlowRole, ContractFlowNode["kind"]> = {
  caller: "function",
  endpoint: "api_endpoint",
  handler: "function",
  dto: "struct",
  service: "function",
  table: "db_table",
  event: "event_channel",
  external: "unknown",
  resource: "unknown",
};

function fnNode(id: string, label: string, role: ContractFlowRole, file: string, line: number): ContractFlowNode {
  return { id, label, role, kind: CALLEE_FLOW_KIND[role], file, line, signature: null, is_test: false };
}

function edge(src: string, dst: string, relation: ContractFlowEdge["relation"], line: number, file = "src/routes/orders.rs"): ContractFlowEdge {
  return {
    src,
    dst,
    relation,
    confidence: "EXTRACTED",
    file,
    line,
    effect: null,
    modality: null,
    call_count: 1,
    occurrences: [{ file, line }],
    contract_role: null,
  };
}

interface EndpointSpec {
  id: string;
  method: string;
  path: string;
  groupId: string;
  handler: string;
  services: Array<{ id: string; label: string }>;
  tables?: string[];
  health?: ContractEndpointCard["health"];
  overlap?: boolean;
  callLine?: number;
  file?: string;
}

function makeEndpoint(spec: EndpointSpec): ContractEndpointCard {
  const routeFile = spec.file ?? "src/routes/orders.rs";
  const handlerNode = fnNode(spec.handler, spec.handler.split("::").at(-1) ?? spec.handler, "handler", routeFile, 40);
  const nodes: ContractFlowNode[] = [
    fnNode(`caller:${spec.id}`, "apiClient", "caller", "web/src/api.ts", 9),
    fnNode(spec.id, `${spec.method} ${spec.path}`, "endpoint", routeFile, 11),
    handlerNode,
    ...spec.services.map((service) => fnNode(service.id, service.label, "service", "src/services/order.rs", 21)),
    ...(spec.tables ?? []).map((table) => fnNode(`table:${table}`, table, "table", "db/schema.sql", 3)),
  ];
  const edges: ContractFlowEdge[] = [
    edge(`caller:${spec.id}`, spec.id, "calls_endpoint", spec.callLine ?? 264, "web/src/api.ts"),
    edge(spec.id, handlerNode.id, "handled_by", 12),
    ...spec.services.map((service, index) => edge(handlerNode.id, service.id, "calls", 50 + index)),
    ...(spec.tables ?? []).map((table, index) => edge(spec.services[0]?.id ?? handlerNode.id, `table:${table}`, "reads_table", 70 + index)),
  ];
  const health = spec.health ?? "connected";
  return {
    id: spec.id,
    protocol: "http",
    method: spec.method,
    path: spec.path,
    label: `${spec.method} ${spec.path}`,
    health,
    file: routeFile,
    line: 11,
    caller_count: 1,
    handler_count: 1,
    domain_id: null,
    handler_signatures: [`fn ${handlerNode.label}()`],
    handler_ports: [{
      signature: `fn ${handlerNode.label}()`,
      handler_name: handlerNode.label,
      structured: true,
      inputs: [],
      outputs: [],
      errors: [],
    }],
    referenced_types: [],
    test_caller_count: 0,
    effects: { reads_tables: [], writes_tables: [], emits_events: [], external_calls: [], is_pure_utility: false },
    signals: {
      dangling_client: health === "dangling_client",
      zero_in_repo_callers: false,
      zero_test_refs: true,
      no_downstream_effects: false,
      read_method_has_write_effect: null,
      cross_domain_drift: [],
      similar_endpoints: spec.overlap ? [{
        endpoint_id: "ep-similar",
        label: "GET /api/similar",
        shared_tables: ["orders"],
        shared_calls: [],
        shared_types: [],
        jaccard_bps: 7000,
      }] : [],
    },
    deprecated: false,
    doc: null,
    group_ids: [spec.groupId],
    flow: { nodes, edges },
  };
}

function makeGroup(id: string, label: string, routeFile: string | null): ContractGroupCard {
  return {
    id,
    label,
    protocol: "http",
    prefix: "",
    domain_id: null,
    route_files: routeFile ? [routeFile] : [],
    tables: [],
    signal_counts: { dangling: 0, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
    summary: { total_endpoints: 0, connected_count: 0, dangling_client_count: 0, orphan_server_count: 0 },
  };
}

function fixture() {
  const unresolvedGroup = makeGroup("group-unresolved", "未解析路由", null);
  const ordersGroup = makeGroup("group-orders", "src/routes/orders.rs", "src/routes/orders.rs");
  const usersGroup = makeGroup("group-users", "src/routes/users.rs", "src/routes/users.rs");
  const sharedService = { id: "src/services/order.rs::OrderService::new", label: "new" };
  const ghost = makeEndpoint({
    id: "endpoint:http:GET:/api/ghost",
    method: "GET",
    path: "/api/ghost",
    groupId: unresolvedGroup.id,
    file: "src/routes/ghost.rs",
    handler: "src/handlers/ghost.rs::unused",
    services: [],
    health: "dangling_client",
  });
  // 悬空端点没有真实处理方，清掉 fixture 为方便构造而加的处理方节点/边。
  ghost.flow.nodes = ghost.flow.nodes.filter((node) => node.role !== "handler");
  ghost.flow.edges = ghost.flow.edges.filter((item) => item.relation !== "handled_by");
  ghost.handler_count = 0;
  ghost.caller_count = 1;
  const epOrders = makeEndpoint({
    id: "endpoint:http:GET:/api/orders",
    method: "GET",
    path: "/api/orders",
    groupId: ordersGroup.id,
    handler: "src/routes/orders.rs::listOrders",
    services: [sharedService, { id: "src/services/order.rs::OrderDetail::new", label: "new" }],
    tables: ["orders"],
  });
  const epList = makeEndpoint({
    id: "endpoint:http:GET:/api/orders/list",
    method: "GET",
    path: "/api/orders/list",
    groupId: ordersGroup.id,
    handler: "src/routes/orders.rs::listOrderSummaries",
    services: [sharedService],
    tables: ["orders"],
    overlap: true,
  });
  const epStats = makeEndpoint({
    id: "endpoint:http:GET:/api/orders/stats",
    method: "GET",
    path: "/api/orders/stats",
    groupId: ordersGroup.id,
    handler: "src/routes/orders.rs::orderStats",
    services: [{ id: "src/services/order.rs::StatsService::new", label: "new" }],
    tables: ["order_stats"],
  });
  const epUsers = makeEndpoint({
    id: "endpoint:http:GET:/api/users",
    method: "GET",
    path: "/api/users",
    groupId: usersGroup.id,
    file: "src/routes/users.rs",
    handler: "src/routes/users.rs::listUsers",
    services: [{ id: "src/services/user.rs::UserService::new", label: "new" }],
    tables: ["users"],
  });
  const endpoints = [ghost, epOrders, epList, epStats, epUsers];
  const allEdges = endpoints.flatMap((ep) => ep.flow.edges
    .filter((item) => item.relation === "calls_endpoint" || item.relation === "handled_by")
    .map((item) => ({
      src: item.src,
      dst: item.dst,
      relation: item.relation,
      confidence: item.confidence,
      ...(item.file ? { file: item.file } : {}),
      line: item.line,
    })));
  const projection: ContractsProjection = {
    summary: { total_endpoints: 5, connected_count: 4, dangling_client_count: 1, orphan_server_count: 0 },
    client_groups: [{ id: "container:web", label: "web", path: "web", endpoint_count: 5, party_count: 5 }],
    server_groups: [],
    groups: [ordersGroup, usersGroup, unresolvedGroup],
    group_edges: [],
    endpoints,
    parties: [],
    edges: allEdges,
    truncated: false,
    total_count: endpoints.length,
  };
  return { projection, unresolvedGroup, ordersGroup, usersGroup, ghost, epOrders, epList, epStats, epUsers };
}

function recipe(overrides: Partial<ViewRecipe> = {}): ViewRecipe {
  return { ...defaultRecipe(), view: "contracts", ...overrides };
}

function renderView(
  currentRecipe: ViewRecipe,
  options: {
    onRecipe?: (next: ViewRecipe) => void;
    onNode?: (node: InspectorNode) => void;
    onEdge?: (title: string, links: PathEdge[]) => void;
    hoverNodeId?: string | null;
    onHoverNode?: (id: string | null) => void;
    pinnedNodeId?: string | null;
    onPinNode?: (id: string, kind: "endpoint" | "downstream") => void;
    onClearPinnedNode?: () => void;
    onInspectNode?: (node: InspectorNode) => void;
    client?: DataClient;
  } = {},
): string {
  harness.useDataCalls = 0;
  harness.stageProps = null;
  return renderToStaticMarkup(
    <ContractsView
      client={options.client ?? ({} as DataClient)}
      recipe={currentRecipe}
      onRecipe={options.onRecipe ?? noop}
      onNode={options.onNode ?? noop}
      onEdge={options.onEdge ?? noop}
      onBusinessEmpty={noop}
      onContractsData={noop}
      hoverNodeId={options.hoverNodeId ?? null}
      onHoverNode={options.onHoverNode ?? noop}
      pinnedNodeId={options.pinnedNodeId ?? null}
      onPinNode={options.onPinNode}
      onClearPinnedNode={options.onClearPinnedNode}
      onInspectNode={options.onInspectNode}
    />,
  );
}

function textOf(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children);
  return "";
}

interface ButtonElement {
  props: { children?: ReactNode; onClick?: () => void };
}

/** 只展开 L1 无 hook 的纯展示子树，取出真实卡片按钮以触发其 onClick。 */
function overviewButtons(node: ReactNode): ButtonElement[] {
  const buttons: ButtonElement[] = [];
  const visit = (current: ReactNode): void => {
    if (Array.isArray(current)) {
      current.forEach(visit);
      return;
    }
    if (!isValidElement<{ children?: ReactNode }>(current)) return;
    if (typeof current.type === "function") {
      const renderPure = current.type as unknown as (props: Record<string, unknown>) => ReactNode;
      visit(renderPure(current.props as Record<string, unknown>));
      return;
    }
    if (current.type === "button") buttons.push(current as unknown as ButtonElement);
    visit(current.props.children);
  };
  visit(node);
  return buttons;
}

function flowNodeOf(stageNode: StageNode): ContractFlowNode {
  return stageNode.data.flowNode as ContractFlowNode;
}

interface SimCallbacks {
  onRecipe?: (next: ViewRecipe) => void;
  onContractsData?: (view: ContractsProjection | null) => void;
  onL2GroupData?: (payload: ContractL2DisplayPayload | null) => void;
  pinnedNodeId?: string | null;
  hoverNodeId?: string | null;
  onClearPinnedNode?: () => void;
}

function simRenderControlled(currentRecipe: ViewRecipe, client: DataClient, callbacks: SimCallbacks): ReactElement {
  harness.useDataCalls = 0;
  effectRunner.beginRender();
  effectRunner.setActive(true);
  harness.simRendering = true;
  try {
    return ContractsView({
      client,
      recipe: currentRecipe,
      onRecipe: callbacks.onRecipe ?? noop,
      onNode: noop,
      onEdge: noop,
      onBusinessEmpty: noop,
      onContractsData: callbacks.onContractsData ?? noop,
      onL2GroupData: callbacks.onL2GroupData ?? noop,
      hoverNodeId: callbacks.hoverNodeId ?? null,
      onHoverNode: noop,
      pinnedNodeId: callbacks.pinnedNodeId ?? null,
      onClearPinnedNode: callbacks.onClearPinnedNode ?? noop,
    });
  } finally {
    harness.simRendering = false;
    effectRunner.setActive(false);
  }
}

function simRenderStep(
  currentRecipe: ViewRecipe,
  client: DataClient,
  callbacks: SimCallbacks = {},
  runEffects = true,
): { tree: ReactElement; html: string } {
  const tree = simRenderControlled(currentRecipe, client, callbacks);
  runSimDataEffects();
  if (runEffects) effectRunner.flush();
  harness.useDataCalls = 0;
  harness.stageProps = null;
  harness.shell = null;
  const html = renderToStaticMarkup(
    <ContractsView
      client={client}
      recipe={currentRecipe}
      onRecipe={callbacks.onRecipe ?? noop}
      onNode={noop}
      onEdge={noop}
      onBusinessEmpty={noop}
      onContractsData={callbacks.onContractsData ?? noop}
      onL2GroupData={callbacks.onL2GroupData ?? noop}
      hoverNodeId={callbacks.hoverNodeId ?? null}
      onHoverNode={noop}
      pinnedNodeId={callbacks.pinnedNodeId ?? null}
      onClearPinnedNode={callbacks.onClearPinnedNode ?? noop}
    />,
  );
  return { tree, html };
}

function l2GroupModelOf(node: ReactNode): ContractGroupGraphModel | null {
  if (isValidElement<Record<string, unknown>>(node)) {
    if (typeof node.props.groupId === "string" && node.props.model && typeof node.props.model === "object"
      && "endpointCount" in node.props.model) {
      return node.props.model as ContractGroupGraphModel;
    }
    for (const child of Children.toArray(node.props.children as ReactNode)) {
      const found = l2GroupModelOf(child);
      if (found) return found;
    }
  }
  return null;
}

function truncatedGroupProjection(): ReturnType<typeof fixture> & {
  mainPartial: ContractsProjection;
  ordersSupplement: ContractsProjection;
  usersSecond: ContractEndpointCard;
} {
  const base = fixture();
  base.ordersGroup.summary = { total_endpoints: 3, connected_count: 3, dangling_client_count: 0, orphan_server_count: 0 };
  base.usersGroup.summary = { total_endpoints: 2, connected_count: 2, dangling_client_count: 0, orphan_server_count: 0 };
  const usersSecond = makeEndpoint({
    id: "endpoint:http:GET:/api/users/active",
    method: "GET",
    path: "/api/users/active",
    groupId: base.usersGroup.id,
    file: "src/routes/users.rs",
    handler: "src/routes/users.rs::listActiveUsers",
    services: [{ id: "src/services/user.rs::ActiveUserService::list", label: "list" }],
  });
  // 主批次只覆盖 orders 1/3、users 1/2；orders 和 users 元数据均完整保留在主 groups 中。
  const mainEndpoints = [base.epOrders, base.epUsers];
  const mainPartial: ContractsProjection = {
    ...base.projection,
    endpoints: mainEndpoints,
    total_count: 5,
    truncated: true,
  };
  const ordersSupplement: ContractsProjection = {
    ...base.projection,
    endpoints: [base.epOrders, base.epList, base.epList, base.epStats, base.epUsers],
    total_count: 3,
    truncated: false,
  };
  return { ...base, mainPartial, ordersSupplement, usersSecond };
}

async function settleSim(
  currentRecipe: ViewRecipe,
  client: DataClient,
  callbacks: SimCallbacks = {},
): Promise<{ tree: ReactElement; html: string }> {
  for (let pass = 0; pass < 5; pass++) {
    simRenderStep(currentRecipe, client, callbacks, true);
    await flushSimData();
    simRenderStep(currentRecipe, client, callbacks, true);
    if (harness.dataPendingEffects.length === 0 && harness.dataTasks.length === 0) {
      return simRenderStep(currentRecipe, client, callbacks, true);
    }
  }
  return simRenderStep(currentRecipe, client, callbacks, true);
}

function definitionEndpointFixture(): {
  endpoint: ContractEndpointCard;
  group: ContractGroupCard;
  ids: {
    endpointId: string;
    handlerId: string;
    auditHandlerId: string;
    prodCallerId: string;
    testCallerId: string;
    reqDtoId: string;
    respDtoId: string;
    errorDtoId: string;
    emptyDtoId: string;
    statusEnumId: string;
    tableId: string;
    auditTableId: string;
    serviceId: string;
  };
} {
  const endpointId = "endpoint:http:POST:/api/orders/{order_id}/approve";
  const routeFile = "src/handlers/orders.rs";
  const handlerId = "src/handlers/orders.rs::approve_order";
  const auditHandlerId = "src/handlers/orders.rs::approve_order_audit";
  const prodCallerId = "web/src/client.ts::submitOrder";
  const testCallerId = "tests/api/orders_test.rs::test_approve_rejects_guest";
  const reqDtoId = "src/dto/orders.rs::ApproveOrderReq";
  const respDtoId = "src/dto/orders.rs::OrderResp";
  const errorDtoId = "src/dto/orders.rs::OrderError";
  const emptyDtoId = "src/dto/orders.rs::LegacyPayload";
  const statusEnumId = "src/dto/orders.rs::OrderStatus";
  const tableId = "table:orders";
  const auditTableId = "table:order_audit";
  const serviceId = "src/services/order.rs::OrderService::approve";
  const signatureMain = "pub async fn approve_order(State(state): State<AppState>, Extension(actor): Extension<Actor>, Path(order_id): Path<u64>, Json(payload): Json<ApproveOrderReq>) -> Result<Json<OrderResp>, OrderError>";
  const signatureAudit = "pub fn approve_order_audit(State(state): State<AppState>) -> Result<(), AuditError>";

  const node = (
    id: string,
    label: string,
    role: ContractFlowRole,
    kind: ContractFlowNode["kind"],
    file: string,
    line: number,
    extra: Partial<ContractFlowNode> = {},
  ): ContractFlowNode => ({ id, label, role, kind, file, line, signature: null, is_test: false, ...extra });
  const flowEdge = (
    src: string,
    dst: string,
    relation: ContractFlowEdge["relation"],
    line: number,
    file: string,
    extra: Partial<ContractFlowEdge> = {},
  ): ContractFlowEdge => ({
    src,
    dst,
    relation,
    confidence: "EXTRACTED",
    file,
    line,
    effect: null,
    modality: null,
    call_count: 1,
    occurrences: [{ file, line }],
    contract_role: null,
    ...extra,
  });

  const nodes: ContractFlowNode[] = [
    node(prodCallerId, "submitOrder", "caller", "function", "web/src/client.ts", 10, { signature: "fn submitOrder()" }),
    node(testCallerId, "test_approve_rejects_guest", "caller", "function", "tests/api/orders_test.rs", 5, { is_test: true, signature: "fn test_approve_rejects_guest()" }),
    node(endpointId, "POST /api/orders/{order_id}/approve", "endpoint", "api_endpoint", routeFile, 36, { signature: "approve_order - Approve order" }),
    node(handlerId, "approve_order", "handler", "function", routeFile, 42, { signature: signatureMain }),
    node(auditHandlerId, "approve_order_audit", "handler", "function", routeFile, 70, { signature: signatureAudit }),
    node(reqDtoId, "ApproveOrderReq", "dto", "struct", "src/dto/orders.rs", 12, { signature: "reason: String, notify: bool, metadata: HashMap<String, Vec<OrderTag>>" }),
    node(respDtoId, "OrderResp", "dto", "struct", "src/dto/orders.rs", 28, { signature: "id: u64, status: OrderStatus, items: Vec<OrderItem>" }),
    node(errorDtoId, "OrderError", "dto", "enum", "src/dto/orders.rs", 40, { signature: "NotFound, Conflict(String), Validation { field: String }" }),
    node(emptyDtoId, "LegacyPayload", "dto", "struct", "src/dto/orders.rs", 60, { signature: null }),
    node(statusEnumId, "OrderStatus", "dto", "enum", "src/dto/orders.rs", 52, { signature: "Draft, Pending, Approved { approver: String, note: Option<String> }, Rejected(RejectReason, u32)" }),
    node(tableId, "orders", "table", "db_table", "db/schema.sql", 3, { signature: "id: bigint PK, status: varchar(32), approved_at: timestamp, approver_id: bigint FK" }),
    node(auditTableId, "order_audit", "table", "db_table", "db/schema.sql", 21, { signature: null }),
    node(serviceId, "OrderService::approve", "service", "method", "src/services/order.rs", 88),
  ];
  const edges: ContractFlowEdge[] = [
    flowEdge(prodCallerId, endpointId, "calls_endpoint", 18, "web/src/client.ts"),
    flowEdge(testCallerId, handlerId, "calls", 22, "tests/api/orders_test.rs"),
    flowEdge(testCallerId, handlerId, "calls", 26, "tests/api/orders_test.rs"),
    flowEdge(endpointId, handlerId, "handled_by", 37, routeFile),
    flowEdge(endpointId, auditHandlerId, "handled_by", 38, routeFile),
    flowEdge(endpointId, reqDtoId, "references", 43, routeFile, { contract_role: "request" }),
    flowEdge(endpointId, respDtoId, "references", 44, routeFile, { contract_role: "response" }),
    flowEdge(endpointId, errorDtoId, "references", 45, routeFile, { contract_role: "error" }),
    flowEdge(endpointId, emptyDtoId, "references", 46, routeFile, { contract_role: "reference" }),
    flowEdge(respDtoId, statusEnumId, "has_field", 29, "src/dto/orders.rs"),
    flowEdge(handlerId, serviceId, "calls", 50, routeFile),
    flowEdge(handlerId, serviceId, "calls", 52, routeFile),
    flowEdge(handlerId, serviceId, "calls", 54, routeFile),
    flowEdge(handlerId, tableId, "reads_table", 60, routeFile, { effect: "db_read", modality: "must" }),
    flowEdge(handlerId, auditTableId, "writes_table", 62, routeFile, { effect: "db_write", modality: "may" }),
  ];
  const group = makeGroup("group-definition", "src/handlers/orders.rs", routeFile);
  const endpoint: ContractEndpointCard = {
    id: endpointId,
    protocol: "http",
    method: "POST",
    path: "/api/orders/{order_id}/approve",
    label: "POST /api/orders/{order_id}/approve",
    health: "connected",
    file: routeFile,
    line: 36,
    signature: "approve_order - Approve order",
    caller_count: 1,
    handler_count: 2,
    domain_id: null,
    handler_signatures: [signatureMain, signatureAudit],
    handler_ports: [
      {
        signature: signatureMain,
        handler_name: "approve_order",
        structured: true,
        inputs: [
          { binding: "order_id", source: "path", type_text: "u64", raw_type: "Path<u64>", dto_id: null },
          { binding: "payload", source: "json", type_text: "ApproveOrderReq", raw_type: "Json<ApproveOrderReq>", dto_id: reqDtoId },
        ],
        outputs: [
          { binding: null, source: "json", type_text: "OrderResp", raw_type: "Json<OrderResp>", dto_id: respDtoId },
        ],
        errors: [
          { binding: null, source: "error", type_text: "OrderError", raw_type: "OrderError", dto_id: errorDtoId },
        ],
      },
      {
        signature: signatureAudit,
        handler_name: "approve_order_audit",
        structured: true,
        inputs: [],
        outputs: [],
        errors: [
          { binding: null, source: "error", type_text: "AuditError", raw_type: "AuditError", dto_id: null },
        ],
      },
    ],
    referenced_types: [
      { id: reqDtoId, label: "ApproveOrderReq", kind: "struct", file: "src/dto/orders.rs", line: 12, role: "request", summary: "reason: String, notify: bool" },
      { id: respDtoId, label: "OrderResp", kind: "struct", file: "src/dto/orders.rs", line: 28, role: "response", summary: "id: u64, status: OrderStatus" },
      { id: errorDtoId, label: "OrderError", kind: "enum", file: "src/dto/orders.rs", line: 40, role: "error", summary: "NotFound, Conflict(String)" },
      { id: emptyDtoId, label: "LegacyPayload", kind: "struct", file: "src/dto/orders.rs", line: 60, role: "reference", summary: null },
    ],
    test_caller_count: 1,
    effects: {
      reads_tables: [{ resource: "orders", modality: "must" }],
      writes_tables: [{ resource: "order_audit", modality: "may" }],
      emits_events: [],
      external_calls: [],
      is_pure_utility: false,
    },
    signals: {
      dangling_client: false,
      zero_in_repo_callers: false,
      zero_test_refs: false,
      no_downstream_effects: false,
      read_method_has_write_effect: null,
      cross_domain_drift: [],
      similar_endpoints: [],
    },
    deprecated: false,
    doc: "Approve a pending order and record the approver.",
    group_ids: [group.id],
    flow: { nodes, edges },
  };
  return {
    endpoint,
    group,
    ids: {
      endpointId, handlerId, auditHandlerId, prodCallerId, testCallerId,
      reqDtoId, respDtoId, errorDtoId, emptyDtoId, statusEnumId,
      tableId, auditTableId, serviceId,
    },
  };
}

describe("ContractsView 三层中栏画布", () => {
  let dataFixture: ReturnType<typeof fixture>;

  beforeEach(() => {
    dataFixture = fixture();
    harness.data = dataFixture.projection;
    harness.loading = false;
    harness.error = null;
    harness.load = null;
    harness.layoutLoading = false;
    harness.layoutError = null;
    harness.shell = null;
    harness.contextItems = [];
    harness.stageProps = null;
    harness.useDataCalls = 0;
    harness.supplementData = null;
    harness.supplementLoading = false;
    harness.supplementError = null;
    harness.supplementLoad = null;
    harness.supplementDeps = null;
    harness.mainDeps = null;
    effectRunner.reset();
    resetSimData();
    harness.directionOverride = null;
    harness.directionInitials = [];
    harness.layoutOptions = [];
  });

  it("L1 渲染真实聚簇卡片网格和一致计数，点击卡片进入对应 L2 且保留筛选状态", () => {
    const onRecipe = vi.fn();
    const current = recipe({
      contractDisplay: "overview",
      contractGroup: "stale-group-focus",
      contractEndpoint: "endpoint:http:GET:/old",
      contractSearch: "orders",
      contractSignal: "overlap",
      contractProtocols: ["http"],
    });
    // 搜索为 orders 时只剩 orders 组；为覆盖多卡→卡点击，先用空搜索，再单独验证搜索计数。
    const html = renderView({ ...current, contractSearch: "", contractSignal: null }, { onRecipe });
    expect(html).toContain("契约全景");
    expect(html).toContain("contract-coupling-strip");
    expect(html).toContain("contract-overview-grid");
    expect(html).toContain("3 组 · 5 端点");
    expect(html).toContain("未解析路由");
    expect(html).not.toContain("mock-graph-stage");
    expect(harness.stageProps).toBeNull();
    const buttonTexts = overviewButtons(harness.shell?.children).map((button) => textOf(button.props.children));
    expect(buttonTexts).toHaveLength(3);
    expect(buttonTexts[0]).toContain("未解析路由");

    const ordersButton = overviewButtons(harness.shell?.children).find((button) => (
      textOf(button.props.children).includes("routes/orders.rs")
    ))!;
    ordersButton.props.onClick?.();
    expect(onRecipe).toHaveBeenCalledTimes(1);
    const next = onRecipe.mock.calls[0]![0] as ViewRecipe;
    expect(next).toMatchObject({
      view: "contracts",
      contractDisplay: "group",
      contractGroup: dataFixture.ordersGroup.id,
      contractEndpoint: null,
    });

    const searchHtml = renderView(recipe({
      contractDisplay: "overview",
      contractGroup: "stale-group-focus",
      contractEndpoint: null,
      contractSearch: "orders",
      contractProtocols: ["http"],
    }));
    expect(searchHtml).toContain("1 组 · 3 端点");
    expect(searchHtml).not.toContain("src/routes/users.rs</strong>");
  });

  it("L1 卡片点击进入 L2 后只画当前组真实模型，空列隐藏与共享模型一致", () => {
    const onRecipe = vi.fn();
    renderView(recipe({
      contractDisplay: "overview",
      contractSearch: "orders",
      contractProtocols: ["http"],
      contractSignal: "overlap",
    }), { onRecipe });
    const ordersButton = overviewButtons(harness.shell?.children).find((button) => (
      textOf(button.props.children).includes("routes/orders.rs")
    ))!;
    ordersButton.props.onClick?.();
    const l2Recipe = onRecipe.mock.calls[0]![0] as ViewRecipe;
    expect(l2Recipe.contractSearch).toBe("orders");
    expect(l2Recipe.contractProtocols).toEqual(["http"]);
    expect(l2Recipe.contractSignal).toBe("overlap");
    // 因 signal=overlap 只匹配 overlap 端点由后端负责，可见集合为 orders 组搜索子集。
    renderView(l2Recipe, { onRecipe });
    const expectedModel = buildContractGroupGraph([dataFixture.epList]);
    expect(harness.stageProps).not.toBeNull();
    expect(new Set(harness.stageProps!.nodes.map((node) => node.id)))
      .toEqual(new Set(expectedModel.nodes.map((node) => node.id)));
    expect(harness.stageProps!.nodes.some((node) => node.id === dataFixture.epOrders.id)).toBe(false);
    expect(harness.stageProps!.nodes.some((node) => node.id === dataFixture.ghost.id)).toBe(false);
    expect(harness.stageProps!.miniMap).toBe(true); // 门槛统一交给 GraphStage

    renderView({ ...l2Recipe, contractSearch: "", contractSignal: null });
    const fullGroupModel = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList, dataFixture.epStats]);
    expect(new Set(harness.stageProps!.nodes.map((node) => node.id)))
      .toEqual(new Set(fullGroupModel.nodes.map((node) => node.id)));
    const html = renderView({ ...l2Recipe, contractSearch: "", contractSignal: null });
    expect(html).not.toContain("contract-group-column-heads");
    expect(html).not.toContain("同组接口");
    expect(html).toContain(`${fullGroupModel.endpointCount} 接口 · ${fullGroupModel.nodeCount} 去重节点`);
  });

  it("L1 同簇长路径卡可见文本保留不同文件尾名、完整 title 与点击不变；耦合段 6px flex 间距且左右标签一致", () => {
    expect(contractGroupCardShortLabel("crates/halo-app/src/routes/console/alpha.rs")).toBe("console/alpha.rs");
    expect(contractGroupCardShortLabel("crates\\halo-app\\src\\routes\\console\\beta.rs")).toBe("console/beta.rs");
    expect(contractGroupCardShortLabel("src/api_docs.rs")).toBe("src/api_docs.rs");
    expect(contractGroupCardShortLabel("未解析路由")).toBe("未解析路由");

    const alphaFull = "crates/halo-app/src/routes/console/alpha.rs";
    const betaFull = "crates/halo-app/src/routes/console/beta.rs";
    harness.data = {
      ...dataFixture.projection,
      groups: dataFixture.projection.groups.map((group, index) => (
        index === 0 ? { ...group, label: alphaFull } : index === 1 ? { ...group, label: betaFull } : group
      )),
    };
    const onRecipe = vi.fn();
    const html = renderView(recipe({ contractDisplay: "overview", contractSearch: "", contractSignal: null }), { onRecipe });

    const strongPairs = [...html.matchAll(/<strong title="([^"]*)">([^<]*)<\/strong>/g)].map((m) => ({ title: m[1], text: m[2] }));
    const alphaStrong = strongPairs.find((p) => p.title === alphaFull);
    const betaStrong = strongPairs.find((p) => p.title === betaFull);
    expect(alphaStrong?.text).toBe("console/alpha.rs");
    expect(betaStrong?.text).toBe("console/beta.rs");
    expect(alphaStrong!.text).not.toBe(betaStrong!.text);
    expect(alphaStrong!.text).toContain("alpha.rs");
    expect(betaStrong!.text).toContain("beta.rs");
    expect(alphaStrong!.text).not.toMatch(/contract-group:|group-(orders|users)/);
    expect(html).toContain('<strong title="未解析路由">未解析路由</strong>');

    // 点击仍通过原 onClick 进入对应 L2（由 group.id 驱动）。
    const alphaButton = overviewButtons(harness.shell?.children).find((button) => textOf(button.props.children).includes("console/alpha.rs"))!;
    alphaButton.props.onClick?.();
    expect(onRecipe).toHaveBeenCalledTimes(1);
    expect((onRecipe.mock.calls[0]![0] as ViewRecipe).contractGroup).toBe(dataFixture.ordersGroup.id);

    // 耦合段 class 与左右标签一致，CSS 明确 flex + 6px 列间距且窄宽可换行。
    expect(html).toContain('class="contract-coupling-segment is-current"');
    expect((html.match(/class="contract-coupling-segment/g) || []).length).toBe(3);
    expect(html).toContain("当前筛选契约集合");
    const css = readFileSync(new URL("./contractsView.css", import.meta.url), "utf8");
    const segRule = css.match(/\.contract-coupling-segment\s*\{[^}]*\}/s)?.[0] ?? "";
    expect(segRule).toContain("display: flex");
    expect(segRule).toContain("flex-wrap: wrap");
    expect(segRule).toContain("gap: 3px 6px");
    const segSpanRule = css.match(/\.contract-coupling-segment > span\s*\{[^}]*\}/s)?.[0] ?? "";
    expect(segSpanRule).toContain("flex: none");

    // 窄容器用 container query 隐藏换行耦合箭头；宽容器基础箭头规则与 JSX 双箭头保留（非全量删除）。
    expect((html.match(/class="contract-coupling-arrow"/g) || []).length).toBe(2);
    const overviewRule = css.match(/(?:^|\n)\.contracts-overview\s*\{[^}]*\}/s)?.[0] ?? "";
    expect(overviewRule).toContain("container-type: inline-size");
    const baseArrowRule = css.match(/(?:^|\n)\.contract-coupling-arrow\s*\{[^}]*\}/s)?.[0] ?? "";
    expect(baseArrowRule).not.toContain("display: none");
    expect(baseArrowRule).toContain("white-space: nowrap");
    const narrowArrowQuery = css.match(/@container\s*\(max-width:\s*680px\)\s*\{\s*\.contract-coupling-strip \.contract-coupling-arrow\s*\{\s*display:\s*none;\s*\}\s*\}/s)?.[0] ?? "";
    expect(narrowArrowQuery).toContain("@container (max-width: 680px)");
    expect(narrowArrowQuery).toContain(".contract-coupling-strip .contract-coupling-arrow");
    expect(narrowArrowQuery).toContain("display: none");
  });

  it("L2 初始 fitMinZoom 保持 0.8；L3 契约定义图下限降至 0.3 让对称三列多节点全图可见且不限制手动缩放；无静态伪列头", () => {
    expect(CONTRACT_DEFINITION_FIT_MIN_ZOOM).toBe(0.3);
    expect(CONTRACT_DEFINITION_FIT_MIN_ZOOM).toBeLessThan(0.4);
    // 真实 Halo GET /apis/console/posts：单处理方并入主卡后 12 节点对称三列 ELK 布局节点 bounds 约 1986×1166；
    // 776×816 中栏、fitPadding 0.08 下完整适配宽度约 0.328；下限 0.3 不强制放大裁切，minZoom 0.3 允许手动缩小。
    const fitZoomOf = (boundsWidth: number, boundsHeight: number, stageWidth: number, stageHeight: number) => Math.min(
      (stageWidth * (1 - 0.08 * 2)) / boundsWidth,
      (stageHeight * (1 - 0.08 * 2)) / boundsHeight,
    );
    const haloFitZoom = fitZoomOf(2010 - 24, 1190 - 24, 776, 816);
    expect(haloFitZoom).toBeGreaterThan(CONTRACT_DEFINITION_FIT_MIN_ZOOM);
    expect(haloFitZoom).toBeLessThan(0.4);
    expect(haloFitZoom * (2010 - 24)).toBeLessThanOrEqual(776);
    // 新三列布局仍保持紧凑宽高比：高度适配不成为瓶颈。
    expect(haloFitZoom * (1190 - 24)).toBeLessThanOrEqual(816);

    const html = renderView(recipe({
      contractDisplay: "group",
      contractGroup: dataFixture.ordersGroup.id,
    }));
    const l2Stage = harness.stageProps!;
    expect(l2Stage.fitMinZoom).toBe(0.8);
    expect(l2Stage.miniMap).toBe(true);
    expect(l2Stage.minZoom).toBe(0.25); // 只锁初始 fit 下限，用户仍可手动缩小看全图
    expect(html).not.toContain("contract-group-column-heads");

    const css = readFileSync(new URL("./contractsView.css", import.meta.url), "utf8");
    expect(css).not.toContain(".contract-group-column-heads");
    const roleRule = css.match(/\.contract-group-node \.contract-flow-role\s*\{[^}]*\}/s)?.[0] ?? "";
    const titleRule = css.match(/\.contract-group-node \.contract-flow-title,\s*\n\.contract-group-node \.contract-flow-sub\s*\{[^}]*\}/s)?.[0] ?? "";
    expect(roleRule).toContain("flex-wrap: nowrap");
    expect(roleRule).toContain("white-space: nowrap");
    expect(titleRule).toContain("flex: none");

    harness.stageProps = null;
    renderView(recipe({
      contractDisplay: "endpoint",
      contractGroup: dataFixture.ordersGroup.id,
      contractEndpoint: dataFixture.epList.id,
    }));
    expect(harness.stageProps).not.toBeNull();
    expect(harness.stageProps!.fitMinZoom).toBe(CONTRACT_DEFINITION_FIT_MIN_ZOOM);
    expect(harness.stageProps!.fitMinZoom).toBeLessThan(0.5);
    expect(harness.stageProps!.minZoom).toBe(0.3); // 手动缩放仍可到 0.3，放大不受限
    // L3 MiniMap 门槛由展示节点数 > 12 决定；epList 保留独立 handler 后共 5 节点，仍关闭。
    expect(harness.stageProps!.miniMap).toBe(false);
  });

  it("L2 单击接口/下游留在 L2 并 pin；仅双击接口进 L3；L3 只画 contractEndpoint 的 flow", () => {
    const onRecipe = vi.fn();
    const onNode = vi.fn();
    const onPinNode = vi.fn();
    const onInspectNode = vi.fn();
    const current = recipe({
      contractDisplay: "group",
      contractGroup: dataFixture.ordersGroup.id,
      contractSearch: "orders",
    });
    renderView(current, { onRecipe, onNode, onPinNode, onInspectNode });
    const stage = harness.stageProps!;
    const interfaceNode = stage.nodes.find((node) => node.id === dataFixture.epList.id)!;

    // 单击接口卡：不跳层、不发证据 onNode，pin endpoint + 静默设置 Inspector。
    stage.onNodeClick(interfaceNode);
    expect(onRecipe).not.toHaveBeenCalled();
    expect(onNode).not.toHaveBeenCalled();
    expect(onPinNode).toHaveBeenCalledTimes(1);
    expect(onPinNode).toHaveBeenCalledWith(dataFixture.epList.id, "endpoint");
    expect(onInspectNode).toHaveBeenCalledTimes(1);
    expect(onInspectNode.mock.calls[0]![0]).toMatchObject({
      id: dataFixture.epList.id,
      kind: "api_endpoint",
      file: dataFixture.epList.file,
      line: dataFixture.epList.line,
    });

    // 双击接口卡才进入 L3（走 recipeForContractEndpoint）。
    stage.onNodeDoubleClick!(interfaceNode);
    expect(onRecipe).toHaveBeenCalledTimes(1);
    expect(onNode).not.toHaveBeenCalled();
    const l3Recipe = onRecipe.mock.calls[0]![0] as ViewRecipe;
    expect(l3Recipe).toMatchObject({
      contractDisplay: "endpoint",
      contractGroup: dataFixture.ordersGroup.id,
      contractEndpoint: dataFixture.epList.id,
      contractSearch: "orders",
    });

    harness.stageProps = null;
    renderView(l3Recipe, { onRecipe, onNode });
    const l3Stage = harness.stageProps!;
    // L3 只画当前端点展示模型：全部真实节点（含独立 handler）保留，其它端点不混入。
    const l3DisplayIds = dataFixture.epList.flow.nodes.map((node) => node.id);
    expect(new Set(l3Stage.nodes.map((node) => node.id))).toEqual(new Set(l3DisplayIds));
    expect(l3Stage.nodes.some((node) => node.id === dataFixture.epOrders.id)).toBe(false);
    const l3HandlerStageNode = l3Stage.nodes.find((node) => flowNodeOf(node).role === "handler")!;
    expect(l3HandlerStageNode).toBeDefined();
    const l3HandlerNode = flowNodeOf(l3HandlerStageNode);
    expect(l3HandlerNode.label).toBe("listOrderSummaries");
    // 独立处理方节点可点击：onNode 收到真实 handler 定义（函数体位置，而非主卡路由绑定）。
    l3Stage.onNodeClick(l3HandlerStageNode);
    expect(onNode).toHaveBeenCalledWith(expect.objectContaining({
      id: l3HandlerNode.id,
      label: "listOrderSummaries",
      kind: "function",
      file: l3HandlerNode.file,
      line: l3HandlerNode.line,
    }));
    expect(l3Stage.miniMap).toBe(false); // display 节点 ≤ 12：L3 向 GraphStage 传 false（GraphStage 仍有全局 >6 门禁）
    expect(harness.contextItems.map((item) => item.label)).toEqual([
      "契约全景",
      "orders.rs",
      "GET /api/orders/list",
    ]);
    // 中间分组段裁掉与左栏相同的公共目录前缀，完整组名保留在 title，并带限宽省略类。
    const groupLink = harness.contextItems.find((item) => item.label === "orders.rs")!;
    expect(groupLink.title).toBe("src/routes/orders.rs");
    expect(groupLink.className).toBe("contract-context-group");
    groupLink.onClick!();
    const backToGroup = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
    expect(backToGroup).toMatchObject({
      contractDisplay: "group",
      contractGroup: dataFixture.ordersGroup.id,
      contractEndpoint: null,
      contractSearch: "orders",
    });
    const overviewLink = harness.contextItems[0]!;
    overviewLink.onClick!();
    expect(onRecipe.mock.calls.at(-1)![0]).toMatchObject({
      contractDisplay: "overview",
      contractGroup: null,
      contractEndpoint: null,
      contractSearch: "orders",
    });

    // 回到 L2 点非接口节点：先 pin downstream 再 onNode 切证据源码；双击下游不进 L3。
    onRecipe.mockClear();
    onNode.mockClear();
    onPinNode.mockClear();
    onInspectNode.mockClear();
    renderView(current, { onRecipe, onNode, onPinNode, onInspectNode });
    const groupStage = harness.stageProps!;
    const model = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList, dataFixture.epStats]);
    const serviceModelNode = model.nodes.find((node) => node.column === "services")!;
    const serviceNode = groupStage.nodes.find((node) => node.id === serviceModelNode.id)!;
    groupStage.onNodeClick(serviceNode);
    expect(onRecipe).not.toHaveBeenCalled();
    expect(onInspectNode).not.toHaveBeenCalled();
    expect(onPinNode).toHaveBeenCalledTimes(1);
    expect(onPinNode).toHaveBeenCalledWith(serviceModelNode.id, "downstream");
    expect(onPinNode.mock.invocationCallOrder[0]!).toBeLessThan(onNode.mock.invocationCallOrder[0]!);
    expect(onNode).toHaveBeenCalledWith(expect.objectContaining({
      id: serviceModelNode.id,
      label: serviceModelNode.label,
      file: serviceModelNode.file,
      line: serviceModelNode.line,
    }));

    onRecipe.mockClear();
    groupStage.onNodeDoubleClick!(serviceNode);
    expect(onRecipe).not.toHaveBeenCalled();
  });

  it("L3 调用方节点和 calls_endpoint 边都带真实触发行，边标题不裸露内部 ID", () => {
    const onNode = vi.fn();
    const onEdge = vi.fn();
    renderView(recipe({
      contractDisplay: "endpoint",
      contractEndpoint: dataFixture.epOrders.id,
      contractGroup: dataFixture.ordersGroup.id,
    }), { onNode, onEdge });
    const stage = harness.stageProps!;
    const callerStageNode = stage.nodes.find((node) => flowNodeOf(node as unknown as StageNode).role === "caller")!;
    stage.onNodeClick(callerStageNode);
    expect(onNode).toHaveBeenCalledWith(expect.objectContaining({
      file: "web/src/api.ts",
      line: 264,
      end_line: 264,
    }));
    expect(onNode.mock.calls[0]![0].line).not.toBe(9);

    const callEdge = stage.edges.find((candidate) => (
      (candidate.data?.flowEdge as ContractFlowEdge | undefined)?.relation === "calls_endpoint"
    ))!;
    stage.onEdgeClick(callEdge);
    expect(onEdge).toHaveBeenCalledTimes(1);
    const [title, links] = onEdge.mock.calls[0] as [string, PathEdge[]];
    expect(title).toBe("调用 · apiClient → GET /api/orders");
    expect(title).not.toContain("endpoint:http:");
    expect(title).not.toContain("src/routes/orders.rs::");
    expect(links).toHaveLength(1);
    expect(links[0]).toMatchObject({ file: "web/src/api.ts", line: 264, relation: "calls_endpoint" });

    const fallbackTitle = contractFlowEvidenceTitle(
      edge("endpoint:http:GET:/api/a", "table:orders", "calls_endpoint", 33, "web/a.ts"),
      [],
    );
    expect(fallbackTitle).toContain("GET /api/a");
    expect(fallbackTitle).not.toContain("endpoint:http:");
    expect(fallbackTitle).not.toContain("table:");
  });

  it("L3 caller 副行只认真实调用边 file:line：无调用边不回退定义行，空文件诚实提示且不污染原始 flow", () => {
    const onNode = vi.fn();
    renderView(recipe({
      contractDisplay: "endpoint",
      contractEndpoint: dataFixture.epOrders.id,
      contractGroup: dataFixture.ordersGroup.id,
    }), { onNode, onEdge: vi.fn() });
    const stage = harness.stageProps!;
    const ep = dataFixture.epOrders;
    const callerStageNode = stage.nodes.find((node) => flowNodeOf(node as unknown as StageNode).role === "caller")!;
    const callerNode = flowNodeOf(callerStageNode as unknown as StageNode);
    const originalFile = callerNode.file, originalLine = callerNode.line;

    // 纯派生位置：caller 有真实 calls_endpoint 边 -> 与点击 onNode 证据同一 file/line。
    expect(contractFlowDisplayLocation(ep, callerNode)).toBe("web/src/api.ts:264");
    expect(callerNode.line).not.toBe(264);

    // 通过真实 FlowNodeCard 渲染副行，检查 <small class="contract-flow-sub"> 文本与点击证据一致。
    const nodeRenderer = (stage as unknown as { nodeTypes: Record<string, (props: unknown) => ReactElement> }).nodeTypes.contractFlowNode!;
    const cardHtml = renderToStaticMarkup(<ReactFlowProvider>{nodeRenderer({ data: callerStageNode.data, selected: false })}</ReactFlowProvider>);
    expect(cardHtml).toContain('<small class="contract-flow-sub"');
    const subText = cardHtml.match(/<small class="contract-flow-sub"[^>]*>([^<]*)<\/small>/)?.[1] ?? "";
    expect(subText).toBe("web/src/api.ts:264");

    stage.onNodeClick(callerStageNode);
    const clicked = onNode.mock.calls[0]![0] as InspectorNode;
    expect(clicked.file).toBe("web/src/api.ts");
    expect(clicked.line).toBe(264);
    expect(subText.endsWith(`:${clicked.line}`)).toBe(true);

    // 原始 flow 节点和卡片 data.flowNode 均未被改写（仍保留定义行 originalLine）。
    expect(callerNode.file).toBe(originalFile);
    expect(callerNode.line).toBe(originalLine);
    expect(callerNode.line).toBe(9);

    // 单处理方不再并入主卡：画布保留独立可点击 handler 节点；主卡不印处理函数名/位置/头部。
    const rawHandler = ep.flow.nodes.find((node) => node.role === "handler")!;
    const handlerStageNode = stage.nodes.find((node) => flowNodeOf(node).role === "handler")!;
    expect(handlerStageNode).toBeDefined();
    expect(flowNodeOf(handlerStageNode).id).toBe(rawHandler.id);
    const endpointStageNode = stage.nodes.find((node) => flowNodeOf(node).role === "endpoint")!;
    const endpointHtml = renderToStaticMarkup(<ReactFlowProvider>{nodeRenderer({ data: endpointStageNode.data, selected: false })}</ReactFlowProvider>);
    expect(endpointHtml).not.toContain("contract-handler-location");
    expect(endpointHtml).not.toContain("contract-handler-head");
    expect(endpointHtml).not.toContain(rawHandler.label);
    expect(endpointHtml).not.toContain(`title="${rawHandler.file}:${rawHandler.line}"`);
    const handlerHtml = renderToStaticMarkup(<ReactFlowProvider>{nodeRenderer({ data: handlerStageNode.data, selected: false })}</ReactFlowProvider>);
    expect(handlerHtml).toContain("处理方");
    expect(handlerHtml).toContain(rawHandler.label);
    expect(handlerHtml).toContain(`title="${shortPath(rawHandler.file, 26)}:${rawHandler.line}"`);
    expect(handlerHtml).toContain(`${shortPath(rawHandler.file, 26)}:${rawHandler.line}`);
    stage.onNodeClick(handlerStageNode);
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({
      id: rawHandler.id,
      label: rawHandler.label,
      kind: "function",
      file: rawHandler.file,
      line: rawHandler.line,
    });

    // 非 caller / 非合并角色位置完全不变（服务节点仍用节点自身 file:line）。
    const serviceStageNode = stage.nodes.find((node) => flowNodeOf(node as unknown as StageNode).role === "service")!;
    const serviceNode = flowNodeOf(serviceStageNode as unknown as StageNode);
    const serviceHtml = renderToStaticMarkup(<ReactFlowProvider>{nodeRenderer({ data: serviceStageNode.data, selected: false })}</ReactFlowProvider>);
    const serviceSub = serviceHtml.match(/<small class="contract-flow-sub"[^>]*>([^<]*)<\/small>/)?.[1] ?? "";
    expect(serviceSub).toBe(contractFlowDisplayLocation(ep, serviceNode));
    expect(serviceSub).toContain(`:${serviceNode.line}`);
    expect(contractFlowDisplayLocation(ep, serviceNode)).not.toBe("web/src/api.ts:264");
    const handlerNode = rawHandler;

    // 缺真实调用边时诚实提示，绝不把 caller 的函数定义行冒充调用行。
    const emptyCaller: ContractFlowNode = { ...callerNode, file: "   " };
    const epNoCall = {
      ...ep,
      flow: { ...ep.flow, edges: ep.flow.edges.filter((e) => e.relation !== "calls_endpoint") },
    };
    expect(contractFlowDisplayLocation(epNoCall, callerNode)).toBe("无真实调用位置");
    expect(contractFlowDisplayLocation(epNoCall, emptyCaller)).toBe("无真实调用位置");

    // 有真实调用行号但没有任何文件信息时显示“无源码位置”（不回退 caller 定义文件）。
    const callEdge = ep.flow.edges.find((e) => e.relation === "calls_endpoint")!;
    const emptyFileEdgeEp = {
      ...ep,
      flow: {
        ...ep.flow,
        edges: [
          ...ep.flow.edges.filter((e) => e.relation !== "calls_endpoint"),
          { ...callEdge, file: "", line: 88, occurrences: [{ file: null, line: 88 }] },
        ],
      },
    };
    expect(contractFlowDisplayLocation(emptyFileEdgeEp, emptyCaller)).toBe("无源码位置");
    expect(contractFlowDisplayLocation(ep, { ...handlerNode, file: "" })).toBe("无源码位置");
  });

  it("L2 悬停联动直接使用模型完整上下游 BFS：二跳祖先保留、无关节点与边淡化", () => {
    const model = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList, dataFixture.epStats]);
    const sharedServiceId = "src/services/order.rs::OrderService::new";
    const connected = contractGroupConnectedIds(model, sharedServiceId);
    // 悬停服务时接口与处理方都在上游两跳内，必须都在连通集合里。
    expect(connected.nodes.has(dataFixture.epOrders.id)).toBe(true);
    expect(connected.nodes.has(dataFixture.epList.id)).toBe(true);
    expect(connected.nodes.has(dataFixture.epStats.id)).toBe(false);

    const onHoverNode = vi.fn();
    const current = recipe({ contractDisplay: "group", contractGroup: dataFixture.ordersGroup.id });
    renderView(current, { onHoverNode, hoverNodeId: null });
    harness.stageProps!.interaction.hoverNode(sharedServiceId);
    expect(onHoverNode).toHaveBeenCalledWith(sharedServiceId);

    renderView(current, { onHoverNode, hoverNodeId: sharedServiceId });
    const stage = harness.stageProps!;
    for (const node of stage.nodes) {
      if (connected.nodes.has(node.id)) {
        expect(node.style?.opacity).toBe(1);
        expect(node.className).toContain("is-in-chain");
      } else {
        expect(node.style?.opacity).toBeLessThan(1);
        expect(node.className).toContain("is-outside-chain");
      }
      expect(node.className ?? "").not.toContain("dimmed-node");
    }
    expect(stage.nodes.find((node) => node.id === dataFixture.epStats.id)!.style?.opacity).toBeLessThan(1);
    const outsideEdge = model.edges.find((item) => !connected.edges.has(item.id))!;
    const outsideStageEdge = stage.edges.find((item) => item.id === outsideEdge.id)!;
    expect(outsideStageEdge.style?.opacity).toBeLessThan(0.2);

    // 外部右栏停止悬停后恢复全部节点与边。
    renderView(current, { onHoverNode, hoverNodeId: null });
    for (const node of harness.stageProps!.nodes) expect(node.style?.opacity).toBe(1);
  });

  it("默认组/无效组回退优先主分组异常、保留筛选，且有效选择、非分组层和加载态不乱改", () => {
    const visible = [dataFixture.ghost, dataFixture.epOrders, dataFixture.epList, dataFixture.epStats, dataFixture.epUsers];
    const model = buildContractOverview(dataFixture.projection, visible);
    expect(preferredContractGroup(model)?.group.id).toBe(dataFixture.ordersGroup.id);

    const invalid = recipe({
      contractDisplay: "group",
      contractGroup: "missing-group",
      contractSearch: "orders",
      contractSignal: "overlap",
      contractProtocols: ["http"],
      contractGroupBy: "path",
    });
    const fallbackId = contractGroupFallbackTarget(invalid, model, false)!;
    expect(fallbackId).toBe(dataFixture.ordersGroup.id);
    const fallbackRecipe = recipeForContractGroup(invalid, fallbackId);
    expect(fallbackRecipe).toMatchObject({
      contractDisplay: "group",
      contractGroup: fallbackId,
      contractSearch: "orders",
      contractSignal: "overlap",
      contractProtocols: ["http"],
      contractGroupBy: "path",
    });
    renderView(invalid, { onRecipe: noop });
    expect(harness.stageProps).toBeNull();
    expect(harness.shell?.children).toBeTruthy();
    renderView(fallbackRecipe);
    expect(harness.stageProps).not.toBeNull();

    // 筛选仍保留当前有效组时返回 null；overview/endpoint 与加载中也不触发自动改组。
    const validFiltered = { ...invalid, contractGroup: fallbackId };
    expect(contractGroupFallbackTarget(validFiltered, model, false)).toBeNull();
    expect(contractGroupFallbackTarget(invalid, model, true)).toBeNull();
    expect(contractGroupFallbackTarget({ ...invalid, contractDisplay: "overview" }, model, false)).toBeNull();
    expect(contractGroupFallbackTarget({ ...invalid, contractDisplay: "endpoint" }, model, false)).toBeNull();
    const emptyModel = buildContractOverview(dataFixture.projection, []);
    expect(contractGroupFallbackTarget(invalid, emptyModel, false)).toBeNull();

    // 单一接口异常主分组优先于无异常多接口组。
    const singleSignalModel: typeof model = {
      ...model,
      groups: [
        { ...model.groups.find((item) => item.group.id === dataFixture.usersGroup.id)!, group: { ...dataFixture.usersGroup, signal_counts: { dangling: 1, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 } } },
        model.groups.find((item) => item.group.id === dataFixture.ordersGroup.id)!,
      ].map((item) => ({ ...item, group: { ...item.group, signal_counts: item.group.id === dataFixture.usersGroup.id ? { dangling: 1, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 } : { dangling: 0, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 } } })),
    };
    expect(preferredContractGroup(singleSignalModel)?.group.id).toBe(dataFixture.usersGroup.id);
  });

  it("L3 无选中或 contractEndpoint 无效时明确提示，不悄悄回退第一条可见接口", () => {
    for (const endpointId of [null, "endpoint:http:GET:/does-not-exist"]) {
      harness.stageProps = null;
      const html = renderView(recipe({
        contractDisplay: "endpoint",
        contractGroup: dataFixture.ordersGroup.id,
        contractEndpoint: endpointId,
      }));
      expect(harness.stageProps).toBeNull();
      expect(html).toContain("请在左侧选择一条接口端点查看单接口契约定义图。");
      expect(harness.contextItems.at(-1)?.label).toBe("未选择接口");
    }
  });

  it("加载保留旧画布、首次加载、筛选零命中、仓库无契约与错误文案各自对应真实状态", async () => {
    const loadedOverviewHtml = renderView(recipe({ contractDisplay: "overview" }));
    expect(loadedOverviewHtml).toContain("contracts-overview");

    harness.data = null;
    harness.loading = true;
    const initialLoadingHtml = renderView(recipe());
    expect(initialLoadingHtml).toContain("正在投影跨端契约…");
    expect(initialLoadingHtml).not.toContain("contracts-canvas");

    // 有旧数据且正在拉取新筛选：不卸载画布，并标记 aria-busy。
    harness.data = dataFixture.projection;
    harness.loading = true;
    const refreshingHtml = renderView(recipe({ contractDisplay: "group", contractGroup: dataFixture.ordersGroup.id }));
    expect(harness.stageProps).not.toBeNull();
    expect(refreshingHtml).toContain('aria-busy="true"');
    expect(refreshingHtml).not.toContain("正在投影跨端契约");

    harness.loading = false;
    const noHitHtml = renderView(recipe({ contractDisplay: "group", contractGroup: dataFixture.ordersGroup.id, contractSearch: "not-found-anywhere" }));
    expect(harness.stageProps).toBeNull();
    expect(noHitHtml).toContain("当前协议、治理信号或搜索条件下没有端点");
    expect(noHitHtml).not.toContain("正在选择首个可见分组");

    harness.data = {
      ...dataFixture.projection,
      groups: [],
      endpoints: [],
      group_edges: [],
      summary: { total_endpoints: 0, connected_count: 0, dangling_client_count: 0, orphan_server_count: 0 },
      total_count: 0,
    };
    const emptyHtml = renderView(recipe());
    expect(emptyHtml).toContain("当前索引未发现接口契约");

    harness.data = null;
    harness.error = "HTTP 503";
    const errorHtml = renderView(recipe());
    expect(errorHtml).toContain("契约图查询失败：HTTP 503");
    expect(errorHtml).not.toContain("正在投影跨端契约");

    harness.error = null;
    harness.data = dataFixture.projection;
    const clientContracts = vi.fn(async (_params: Record<string, unknown>) => dataFixture.projection);
    const client = { contracts: clientContracts } as unknown as DataClient;
    renderView(recipe({ contractDisplay: "group", contractGroup: dataFixture.ordersGroup.id, contractGroupBy: "route_file" }), { client });
    await harness.load!();
    expect(clientContracts).toHaveBeenCalledTimes(1);
    const requestParams = clientContracts.mock.calls[0]![0];
    expect(requestParams.group).toBeNull();
    expect(requestParams.scope).toBeNull();
    expect(requestParams.health).toEqual([]);
  });

  it("非截断、目标组完整、L1/L3、无组或非法组均零补拉；所有主请求保持 group:null", async () => {
    const fx = truncatedGroupProjection();
    const cases: Array<{ name: string; current: ViewRecipe; view: ContractsProjection }> = [
      {
        name: "非截断",
        current: recipe({ contractDisplay: "group", contractGroup: fx.ordersGroup.id }),
        view: { ...fx.mainPartial, truncated: false },
      },
      {
        name: "主响应目标组已完整",
        current: recipe({ contractDisplay: "group", contractGroup: fx.ordersGroup.id }),
        view: { ...fx.mainPartial, endpoints: [fx.epOrders, fx.epList, fx.epStats, fx.epUsers] },
      },
      {
        name: "L1 overview",
        current: recipe({ contractDisplay: "overview", contractGroup: fx.ordersGroup.id }),
        view: fx.mainPartial,
      },
      {
        name: "L3 endpoint",
        current: recipe({ contractDisplay: "endpoint", contractGroup: fx.ordersGroup.id, contractEndpoint: fx.epOrders.id }),
        view: fx.mainPartial,
      },
      {
        name: "无组",
        current: recipe({ contractDisplay: "group", contractGroup: null }),
        view: fx.mainPartial,
      },
      {
        name: "非法组",
        current: recipe({ contractDisplay: "group", contractGroup: "group-does-not-exist" }),
        view: fx.mainPartial,
      },
    ];
    for (const item of cases) {
      effectRunner.reset();
      resetSimData();
      harness.dataSimActive = true;
      const clientContracts = vi.fn(async (_request: Parameters<DataClient["contracts"]>[0]) => item.view);
      const client = { contracts: clientContracts } as unknown as DataClient;
      const onRecipe = vi.fn();
      const onContractsData = vi.fn();
      await settleSim(item.current, client, { onRecipe, onContractsData });
      expect(clientContracts.mock.calls.length, item.name).toBe(1);
      expect(clientContracts.mock.calls[0]![0].group, item.name).toBeNull();
      if (item.name === "非法组") {
        expect(onRecipe).toHaveBeenCalledTimes(1);
        expect(onRecipe.mock.calls[0]![0]).toMatchObject({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });
      } else if (item.name === "无组") {
        expect(onRecipe).toHaveBeenCalledTimes(1);
        expect(onRecipe.mock.calls[0]![0]).toMatchObject({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });
      } else {
        expect(onRecipe).not.toHaveBeenCalled();
      }
    }
    resetSimData();
  });

  it("截断不完整目标组恰好一次定向补拉：主请求 group:null、合并不污染其它组/overview/onContractsData 且同键不重发", async () => {
    const fx = truncatedGroupProjection();
    harness.dataSimActive = true;
    try {
      const clientContracts = vi.fn(async (request: Parameters<DataClient["contracts"]>[0]) => (
        request.group === fx.ordersGroup.id ? fx.ordersSupplement : fx.mainPartial
      ));
      const client = { contracts: clientContracts } as unknown as DataClient;
      const onContractsData = vi.fn();
      const current = recipe({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });

      const initial = simRenderStep(current, client, { onContractsData }, true);
      const settled = await settleSim(current, client, { onContractsData });

      expect(clientContracts).toHaveBeenCalledTimes(2);
      const mainRequests = clientContracts.mock.calls.filter(([request]) => request.group === null);
      expect(mainRequests).toHaveLength(1);
      const supplementCalls = clientContracts.mock.calls.filter(([request]) => request.group !== null);
      expect(supplementCalls).toHaveLength(1);
      expect(supplementCalls[0]![0]).toEqual({ ...mainRequests[0]![0], group: fx.ordersGroup.id });

      const expectedModel = buildContractGroupGraph([fx.epOrders, fx.epList, fx.epStats]);
      const mergedModel = l2GroupModelOf(settled.tree)!;
      expect(mergedModel.endpointCount).toBe(3);
      expect(mergedModel.nodeCount).toBe(expectedModel.nodeCount);
      expect(new Set(harness.stageProps!.nodes.map((node) => node.id)))
        .toEqual(new Set(expectedModel.nodes.map((node) => node.id)));
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epUsers.id)).toBe(false);
      expect(settled.html).toContain(`${expectedModel.endpointCount} 接口 · ${expectedModel.nodeCount} 去重节点`);
      // overview / visibleEndpoints 仍是主响应口径：全局计数指标未混入补拉组外/多余端点。
      expect(onContractsData.mock.calls.some(([view]) => view === fx.ordersSupplement)).toBe(false);
      expect(onContractsData.mock.calls.filter(([view]) => view !== null).every(([view]) => view === fx.mainPartial)).toBe(true);
      expect(initial.html.length).toBeGreaterThan(0);

      // 同组同服务端筛选重渲染零重发；纯前端搜索直接作用于已补拉集合且也不重发。
      simRenderStep({ ...current }, client, { onContractsData }, true);
      expect(clientContracts).toHaveBeenCalledTimes(2);
      const searched = { ...current, contractSearch: "stats" };
      const searchedStep = simRenderStep(searched, client, { onContractsData }, true);
      expect(clientContracts).toHaveBeenCalledTimes(2);
      expect(l2GroupModelOf(searchedStep.tree)!.endpointCount).toBe(1);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epStats.id)).toBe(true);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epOrders.id)).toBe(false);

      // 信号变化属于服务端筛选参数：允许新键定向请求，但本地仍严格按信号过滤（mock 故意返回全集也不串入非重合接口）。
      const signalRecipe = { ...current, contractSignal: "overlap" as const };
      const signalStep = await settleSim(signalRecipe, client, { onContractsData });
      expect(l2GroupModelOf(signalStep.tree)!.endpointCount).toBe(1);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epList.id)).toBe(true);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epOrders.id)).toBe(false);
    } finally {
      resetSimData();
    }
  });

  it("补拉 limit 取 max(主 limit, 组真实端点数)：主 limit10 组 11 补拉 11；组较小不降低；非有限正数回退 params.limit", async () => {
    const fx = truncatedGroupProjection();
    // 纯函数边界：非有限正数（NaN/Infinity/0/负数）一律保留 params.limit，不放大为 Infinity 或压成 0。
    expect(contractSupplementLimit(10, 11)).toBe(11);
    expect(contractSupplementLimit(10, 8)).toBe(10);
    expect(contractSupplementLimit(10, 10)).toBe(10);
    expect(contractSupplementLimit(10, Number.NaN)).toBe(10);
    expect(contractSupplementLimit(10, Number.POSITIVE_INFINITY)).toBe(10);
    expect(contractSupplementLimit(10, 0)).toBe(10);
    expect(contractSupplementLimit(10, -5)).toBe(10);

    const all11 = Array.from({ length: 11 }, (_, i) => makeEndpoint({
      id: `endpoint:http:GET:/api/orders/bulk-${i}`,
      method: "GET",
      path: `/api/orders/bulk-${i}`,
      groupId: fx.ordersGroup.id,
      handler: `src/routes/orders.rs::bulk${i}`,
      services: [{ id: "src/services/order.rs::OrderService::new", label: "new" }],
      tables: ["orders"],
    }));
    const group11 = { ...fx.ordersGroup, summary: { ...fx.ordersGroup.summary, total_endpoints: 11 } };
    const main10View: ContractsProjection = {
      ...fx.mainPartial,
      endpoints: all11.slice(0, 2),
      groups: [group11],
      total_count: 30,
      truncated: true,
    };
    const supp11View: ContractsProjection = {
      ...fx.mainPartial,
      endpoints: all11,
      groups: [group11],
      total_count: 11,
      truncated: false,
    };

    harness.dataSimActive = true;
    try {
      const clientContracts = vi.fn(async (request: Parameters<DataClient["contracts"]>[0]) => (
        request.group === group11.id ? supp11View : main10View
      ));
      const client = { contracts: clientContracts } as unknown as DataClient;
      const onContractsData = vi.fn();
      const onL2GroupData = vi.fn();
      const current = recipe({ contractDisplay: "group", contractGroup: group11.id, contractLimit: 10 });

      const settled = await settleSim(current, client, { onContractsData, onL2GroupData });

      const mainCalls = clientContracts.mock.calls.filter(([req]) => req.group === null);
      const suppCalls = clientContracts.mock.calls.filter(([req]) => req.group !== null);
      expect(mainCalls).toHaveLength(1);
      expect(mainCalls[0]![0]).toMatchObject({ group: null, limit: 10 });
      expect(suppCalls).toHaveLength(1);
      expect(suppCalls[0]![0]).toEqual({ ...mainCalls[0]![0], group: group11.id, limit: 11 });

      // 合并 L2 画布与上抛右栏负载均为 11，主 onContractsData 与左栏口径仍是主 limit10 响应。
      expect(l2GroupModelOf(settled.tree)!.endpointCount).toBe(11);
      const payload = onL2GroupData.mock.calls.filter(([p]) => p !== null).at(-1)![0] as ContractL2DisplayPayload;
      expect(payload.group.id).toBe(group11.id);
      expect(payload.endpoints).toHaveLength(11);
      expect(payload.status).toBe("ready");
      expect(settled.html).toContain("11 接口");
      expect(settled.html).not.toContain("该组仍受服务端单次输出上限截断");
      expect(onContractsData.mock.calls.filter(([v]) => v !== null).every(([v]) => v === main10View)).toBe(true);
      expect(onContractsData.mock.calls.some(([v]) => v === supp11View)).toBe(false);

      // 重渲染与纯前端搜索不重发。
      simRenderStep({ ...current }, client, { onContractsData, onL2GroupData }, true);
      expect(clientContracts).toHaveBeenCalledTimes(2);
    } finally {
      resetSimData();
    }

    // 目标组真实总数小于主 limit（4 < 10）时，补拉 limit 保持 10，不降成 4。
    effectRunner.reset();
    resetSimData();
    harness.dataSimActive = true;
    try {
      const four = all11.slice(0, 4);
      const group4 = { ...fx.ordersGroup, summary: { ...fx.ordersGroup.summary, total_endpoints: 4 } };
      const mainSmall: ContractsProjection = { ...fx.mainPartial, endpoints: four.slice(0, 1), groups: [group4], total_count: 20, truncated: true };
      const suppSmall: ContractsProjection = { ...fx.mainPartial, endpoints: four, groups: [group4], total_count: 4, truncated: false };
      const smallClient = {
        contracts: vi.fn(async (request: Parameters<DataClient["contracts"]>[0]) => (request.group === group4.id ? suppSmall : mainSmall)),
      } as unknown as DataClient;
      const current = recipe({ contractDisplay: "group", contractGroup: group4.id, contractLimit: 10 });
      const settledSmall = await settleSim(current, smallClient, {});
      const reqs = (smallClient.contracts as ReturnType<typeof vi.fn>).mock.calls.map(([r]) => r);
      expect(reqs).toHaveLength(2);
      expect(reqs[0]).toMatchObject({ group: null, limit: 10 });
      expect(reqs[1]).toEqual({ ...reqs[0], group: group4.id, limit: 10 });
      expect(l2GroupModelOf(settledSmall.tree)!.endpointCount).toBe(4);
    } finally {
      resetSimData();
    }
  });

  it("补拉返回仍 truncated 或端点数不足时显示局部服务端截断警告且不污染主 projection 与首批", async () => {
    const fx = truncatedGroupProjection();
    const all11 = Array.from({ length: 11 }, (_, i) => makeEndpoint({
      id: `endpoint:http:GET:/api/orders/cap-${i}`,
      method: "GET",
      path: `/api/orders/cap-${i}`,
      groupId: fx.ordersGroup.id,
      handler: `src/routes/orders.rs::cap${i}`,
      services: [{ id: "src/services/order.rs::OrderService::new", label: "new" }],
      tables: ["orders"],
    }));
    const group11 = { ...fx.ordersGroup, summary: { ...fx.ordersGroup.summary, total_endpoints: 11 } };
    const main10View: ContractsProjection = {
      ...fx.mainPartial,
      endpoints: all11.slice(0, 2),
      groups: [group11],
      total_count: 40,
      truncated: true,
    };
    // 服务端即使收到 limit=11 仍输出上限为 10：返回 10 个、total_count=11、truncated=true。
    const capped10View: ContractsProjection = {
      ...fx.mainPartial,
      endpoints: all11.slice(0, 10),
      groups: [group11],
      total_count: 11,
      truncated: true,
    };
    const current = recipe({ contractDisplay: "group", contractGroup: group11.id, contractLimit: 10 });

    harness.dataSimActive = true;
    try {
      const clientContracts = vi.fn(async (request: Parameters<DataClient["contracts"]>[0]) => (
        request.group === group11.id ? capped10View : main10View
      ));
      const client = { contracts: clientContracts } as unknown as DataClient;
      const onContractsData = vi.fn();
      const onL2GroupData = vi.fn();
      const onRecipe = vi.fn();

      const settled = await settleSim(current, client, { onContractsData, onL2GroupData, onRecipe });
      const suppReq = clientContracts.mock.calls.find(([req]) => req.group !== null)?.[0];
      expect(suppReq).toMatchObject({ group: group11.id, limit: 11 });
      expect(settled.html).toContain("该组仍受服务端单次输出上限截断");
      expect(settled.html).toContain("当前仅显示已加载的 10 个接口");
      expect(settled.html).not.toContain("该组已完整");
      // 局部警告，主 projection / 左栏 overview 未被补拉响应覆盖，也不触发整仓错误或跳组。
      expect(l2GroupModelOf(settled.tree)!.endpointCount).toBe(10);
      expect(harness.shell?.banner).toBeUndefined();
      expect(onRecipe).not.toHaveBeenCalled();
      expect(onContractsData.mock.calls.filter(([v]) => v !== null).every(([v]) => v === main10View)).toBe(true);
      expect(onContractsData.mock.calls.some(([v]) => v === capped10View)).toBe(false);
      const payload = onL2GroupData.mock.calls.filter(([p]) => p !== null).at(-1)![0] as ContractL2DisplayPayload;
      expect(payload.endpoints).toHaveLength(10);
      expect(groupSupplementStillTruncated(capped10View, group11)).toBe(true);
      expect(groupSupplementStillTruncated({ ...capped10View, endpoints: all11, truncated: false }, group11)).toBe(false);

      // 纯函数分支：即使服务端误报 truncated=false 但组内成员数少于声明总数，也判定不足。
      expect(groupSupplementStillTruncated({ ...capped10View, truncated: false }, group11)).toBe(true);
    } finally {
      resetSimData();
    }
  });

  it("主元数据存在但首批零端点的组在等待补拉时不回退；部分画布加载保留、错误提示为局部、非法组仍回退", async () => {
    const fx = truncatedGroupProjection();
    // 主批次只有 orders 部分接口（users 组 0 个端点，但 users 元数据在 groups 中且 summary=2）。
    const mainUsersEmpty: ContractsProjection = { ...fx.mainPartial, endpoints: [fx.epOrders], total_count: 5 };
    harness.dataSimActive = true;
    try {
      let resolveUsers: ((view: ContractsProjection) => void) | null = null;
      const clientContracts = vi.fn((request: Parameters<DataClient["contracts"]>[0]) => {
        if (request.group === fx.usersGroup.id) {
          return new Promise<ContractsProjection>((resolve) => { resolveUsers = resolve; });
        }
        return Promise.resolve(mainUsersEmpty);
      });
      const client = { contracts: clientContracts } as unknown as DataClient;
      const onRecipe = vi.fn();
      const onContractsData = vi.fn();

      // 先加载 L1 主响应（主 params 与 L2 相同），再切到 users L2，仅补拉请求在飞。
      const overviewRecipe = recipe({ contractDisplay: "overview" });
      await settleSim(overviewRecipe, client, { onRecipe, onContractsData });
      const usersRecipe = recipe({ contractDisplay: "group", contractGroup: fx.usersGroup.id });
      const waiting = simRenderStep(usersRecipe, client, { onRecipe, onContractsData }, true);
      expect(onRecipe).not.toHaveBeenCalled();
      expect(waiting.html).toContain("正在加载当前分组的完整接口");
      expect(waiting.html).not.toContain("正在选择首个可见分组");
      expect(waiting.html).toContain('aria-busy="true"');

      // 非法组不在主 groups 元数据中：不补拉，仍按既有规则回退到首选真实组。
      const invalidRecipe = { ...usersRecipe, contractGroup: "group-invalid-meta" };
      const invalidStep = simRenderStep(invalidRecipe, client, { onRecipe, onContractsData }, true);
      expect(clientContracts.mock.calls.filter(([request]) => request.group === "group-invalid-meta")).toHaveLength(0);
      expect(onRecipe).toHaveBeenCalledTimes(1);
      expect(onRecipe.mock.calls[0]![0]).toMatchObject({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });
      expect(invalidStep.html.length).toBeGreaterThan(0);
      if (resolveUsers) (resolveUsers as (view: ContractsProjection) => void)(fx.ordersSupplement);

      // 独立错误场景：部分主画布保留，局部 alert 报错而非整仓失败。
      effectRunner.reset();
      resetSimData();
      harness.dataSimActive = true;
      const failingClient = {
        contracts: vi.fn(async (request: Parameters<DataClient["contracts"]>[0]) => {
          if (request.group === fx.ordersGroup.id) throw new Error("group supplement boom");
          return fx.mainPartial;
        }),
      } as unknown as DataClient;
      const errorRecipe = recipe({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });
      const errorOnContractsData = vi.fn();
      const errorStep = await settleSim(errorRecipe, failingClient, { onContractsData: errorOnContractsData });
      expect(l2GroupModelOf(errorStep.tree)!.endpointCount).toBe(1);
      expect(errorStep.html).toContain("当前分组完整接口补充失败");
      expect(errorStep.html).toContain("group supplement boom");
      expect(errorStep.html).not.toContain("契约图查询失败");
      expect(harness.shell?.banner).toBeUndefined();
      expect(errorOnContractsData.mock.calls.length).toBeGreaterThan(0);
      expect(errorOnContractsData.mock.calls.filter(([view]) => view !== null).every(([view]) => view === fx.mainPartial)).toBe(true);
    } finally {
      resetSimData();
    }
  });

  it("部分目标组加载时保留当前部分画布与忙碌状态；切组或分组维度后旧键响应绝不串入新组", async () => {
    const fx = truncatedGroupProjection();
    harness.dataSimActive = true;
    try {
      let resolveOrders: ((view: ContractsProjection) => void) | null = null;
      const clientContracts = vi.fn((request: Parameters<DataClient["contracts"]>[0]) => {
        if (request.group === fx.ordersGroup.id) {
          return new Promise<ContractsProjection>((resolve) => { resolveOrders = resolve; });
        }
        return Promise.resolve(fx.mainPartial);
      });
      const client = { contracts: clientContracts } as unknown as DataClient;
      const onRecipe = vi.fn();

      const overviewRecipe = recipe({ contractDisplay: "overview" });
      await settleSim(overviewRecipe, client, { onRecipe });
      const ordersRecipe = recipe({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });
      const loadingPartial = simRenderStep(ordersRecipe, client, { onRecipe }, true);
      // 主批次 epOrders 仍在画布上，同时给出局部忙碌提示，不因 overview 截断子集而跳组。
      expect(l2GroupModelOf(loadingPartial.tree)!.endpointCount).toBe(1);
      expect(loadingPartial.html).toContain("正在补充当前分组的完整接口");
      expect(loadingPartial.html).toContain('aria-busy="true"');
      expect(onRecipe).not.toHaveBeenCalled();

      (resolveOrders as unknown as ((view: ContractsProjection) => void))(fx.ordersSupplement);
      await flushSimData();
      const merged = simRenderStep(ordersRecipe, client, { onRecipe }, true);
      expect(l2GroupModelOf(merged.tree)!.endpointCount).toBe(3);
      expect(merged.html).not.toContain("正在补充当前分组的完整接口");

      // 切到 users 组：useData 插槽里暂时仍保留旧 orders envelope，但 key 守卫使其不合并进 users。
      const switchUsers = recipe({ contractDisplay: "group", contractGroup: fx.usersGroup.id });
      const usersPending = simRenderStep(switchUsers, client, { onRecipe }, true);
      expect(l2GroupModelOf(usersPending.tree)!.endpointCount).toBe(1);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epUsers.id)).toBe(true);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epList.id)).toBe(false);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epStats.id)).toBe(false);

      // 同组切分组维度改变 params.group_by 键：旧 route_file 结果不再合入 path 维度。
      const pathGroupBy = { ...switchUsers, contractGroupBy: "path" as const };
      simRenderStep(pathGroupBy, client, { onRecipe }, true);
      const afterDimension = simRenderStep(pathGroupBy, client, { onRecipe }, true);
      expect(l2GroupModelOf(afterDimension.tree)!.endpointCount).toBe(1);
      expect(harness.stageProps!.nodes.some((node) => node.id === fx.epList.id)).toBe(false);
    } finally {
      resetSimData();
    }
  });

  it("onL2GroupData 与画布共享同一组筛选去重端点：非截断/补拉/切层/失效/卸载清空且无 effect 循环", async () => {
    const plain = fixture();
    harness.data = plain.projection;
    const nonTruncated = recipe({
      contractDisplay: "group",
      contractGroup: plain.ordersGroup.id,
      contractSignal: "overlap",
      contractProtocols: ["http"],
    });
    const plainCallback = vi.fn();
    const callbacks = { onL2GroupData: plainCallback };
    const first = simRenderStep(nonTruncated, {} as DataClient, callbacks, true);
    expect(plainCallback).toHaveBeenCalledTimes(1);
    const plainPayload = plainCallback.mock.calls[0]![0] as ContractL2DisplayPayload;
    expect(plainPayload.group.id).toBe(plain.ordersGroup.id);
    expect(plainPayload.endpoints.map((endpoint) => endpoint.id)).toEqual([plain.epList.id]);
    expect(plainPayload.status).toBe("ready");
    expect(l2GroupModelOf(first.tree)!.endpointCount).toBe(1);

    // 同引用输入反复渲染：memo 与依赖稳定，effect 不重发同一 payload（不会形成 setState→render 循环）。
    for (let index = 0; index < 4; index++) simRenderStep({ ...nonTruncated }, {} as DataClient, callbacks, true);
    expect(plainCallback).toHaveBeenCalledTimes(1);

    // 切层清空、切回再遇非法组/失效数据清空，最后卸载 cleanup 清空。
    simRenderStep({ ...nonTruncated, contractDisplay: "overview" }, {} as DataClient, callbacks, true);
    expect(plainCallback.mock.calls.at(-1)).toEqual([null]);
    simRenderStep(nonTruncated, {} as DataClient, callbacks, true);
    expect(plainCallback.mock.calls.at(-1)).not.toEqual([null]);
    simRenderStep({ ...nonTruncated, contractGroup: "missing-group" }, {} as DataClient, callbacks, true);
    expect(plainCallback.mock.calls.at(-1)).toEqual([null]);
    simRenderStep(nonTruncated, {} as DataClient, callbacks, true);
    expect(plainCallback.mock.calls.at(-1)).not.toEqual([null]);
    effectRunner.reset();
    expect(plainCallback.mock.calls.at(-1)).toEqual([null]);

    // 补拉合并场景：上抛端点与 L2 模型完全一致，主 onContractsData 与主 projection 均不被补拉污染。
    effectRunner.reset();
    resetSimData();
    harness.dataSimActive = true;
    try {
      const fx = truncatedGroupProjection();
      const client = {
        contracts: async (request: Parameters<DataClient["contracts"]>[0]) => (
          request.group === fx.ordersGroup.id ? fx.ordersSupplement : fx.mainPartial
        ),
      } as unknown as DataClient;
      const mainDataSpy = vi.fn();
      const l2DataSpy = vi.fn();
      const l2Callbacks: SimCallbacks = { onContractsData: mainDataSpy, onL2GroupData: l2DataSpy };
      const current = recipe({ contractDisplay: "group", contractGroup: fx.ordersGroup.id });
      await settleSim(current, client, l2Callbacks);
      const payload = l2DataSpy.mock.calls.map((call) => call[0] as ContractL2DisplayPayload | null).filter((value) => value !== null).at(-1)!;
      const modelFromPayload = buildContractGroupGraph(payload.endpoints);
      const step = simRenderStep(current, client, l2Callbacks, true);
      expect(l2GroupModelOf(step.tree)!.endpointCount).toBe(modelFromPayload.endpointCount);
      expect(modelFromPayload.endpointCount).toBe(3);
      expect(payload.endpoints).toHaveLength(3);
      expect(new Set(payload.endpoints.map((endpoint) => endpoint.id))).toEqual(new Set([
        fx.epOrders.id, fx.epList.id, fx.epStats.id,
      ]));
      expect(new Set(harness.stageProps!.nodes.map((node) => node.id))).toEqual(new Set(modelFromPayload.nodes.map((node) => node.id)));
      expect(mainDataSpy.mock.calls.filter(([view]) => view !== null).every(([view]) => view === fx.mainPartial)).toBe(true);
      expect(fx.mainPartial.endpoints).toHaveLength(2);
      expect(fx.ordersSupplement.endpoints).toHaveLength(5);
    } finally {
      resetSimData();
    }
  });

  it("L2 悬停 BFS 临时优先，移开回落 pinned，pinned 节点有细标记且 active chain 不抢 hover", () => {
    const model = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList, dataFixture.epStats]);
    const pinnedId = dataFixture.epOrders.id;
    const hoverOtherId = "src/services/order.rs::StatsService::new";
    const pinnedConnected = contractGroupConnectedIds(model, pinnedId);
    const hoverConnected = contractGroupConnectedIds(model, hoverOtherId);
    expect([...hoverConnected.nodes].some((id) => !pinnedConnected.nodes.has(id))).toBe(true);

    expect(contractGroupActiveFocusId(model, null, null)).toBeNull();
    expect(contractGroupActiveFocusId(model, null, pinnedId)).toBe(pinnedId);
    expect(contractGroupActiveFocusId(model, hoverOtherId, pinnedId)).toBe(hoverOtherId);
    expect(contractGroupActiveFocusId(model, "missing-hover", pinnedId)).toBeNull();
    expect(contractGroupActiveFocusId(model, null, "missing-pin")).toBeNull();

    const current = recipe({ contractDisplay: "group", contractGroup: dataFixture.ordersGroup.id });
    const assertChain = (connected: ReturnType<typeof contractGroupConnectedIds> | null, focusId: string | null, pinId: string | null) => {
      const stage = harness.stageProps!;
      for (const node of stage.nodes) {
        const inChain = connected?.nodes.has(node.id) ?? true;
        expect(node.style?.opacity).toBe(inChain ? 1 : 0.22);
        expect(node.className ?? "").not.toContain("dimmed-node");
        expect(node.className ?? "").not.toContain("focus-neighbor");
        expect(node.selected).toBe(false);
        if (connected) {
          expect(node.className ?? "").toContain(inChain ? "is-in-chain" : "is-outside-chain");
        } else {
          expect(node.className ?? "").not.toContain("is-in-chain");
          expect(node.className ?? "").not.toContain("is-outside-chain");
        }
        expect((node.className ?? "").includes("is-chain-focus")).toBe(focusId !== null && node.id === focusId);
        expect((node.className ?? "").includes("is-pinned-node")).toBe(pinId !== null && node.id === pinId);
      }
      const inEdges = stage.edges.filter((edge) => !connected || connected.edges.has(edge.id));
      const outEdges = stage.edges.filter((edge) => connected && !connected.edges.has(edge.id));
      for (const edge of inEdges) expect(edge.style?.opacity).toBe(1);
      for (const edge of outEdges) expect(edge.style?.opacity).toBeLessThan(0.2);
    };

    // 初始无 pin 无 hover：全亮。
    renderView(current, { hoverNodeId: null, pinnedNodeId: null });
    assertChain(null, null, null);

    // pin endpoint 后无 hover：锁定 BFS 链路。
    renderView(current, { hoverNodeId: null, pinnedNodeId: pinnedId });
    assertChain(pinnedConnected, pinnedId, pinnedId);

    // 悬停另一节点：临时切到 hover BFS，pinned 细标记保留但不抢 is-chain-focus。
    renderView(current, { hoverNodeId: hoverOtherId, pinnedNodeId: pinnedId });
    assertChain(hoverConnected, hoverOtherId, pinnedId);

    // 鼠标移开（hover 清 null）：回落 pinned BFS。
    renderView(current, { hoverNodeId: null, pinnedNodeId: pinnedId });
    assertChain(pinnedConnected, pinnedId, pinnedId);

    // 锁定下游服务同样 BFS；清 pin 回全图。
    renderView(current, { hoverNodeId: null, pinnedNodeId: hoverOtherId });
    assertChain(hoverConnected, hoverOtherId, hoverOtherId);
    renderView(current, { hoverNodeId: null, pinnedNodeId: null });
    assertChain(null, null, null);
  });

  it("L2 pane/Esc 解锁回调顺序与输入控件保护正确；筛选排除 pinned 且非加载态自动清", async () => {
    const onClearPinnedNode = vi.fn();
    const onHoverNode = vi.fn();
    const onRecipe = vi.fn();
    const current = recipe({ contractDisplay: "group", contractGroup: dataFixture.ordersGroup.id });
    renderView(current, {
      pinnedNodeId: dataFixture.epList.id,
      hoverNodeId: dataFixture.epList.id,
      onClearPinnedNode,
      onHoverNode,
      onRecipe,
    });
    const stage = harness.stageProps!;
    // GraphStage 空白点击内部先 clearSelection（stageInteraction.clearSelection），随后视图回调。
    stage.interaction.clearSelection();
    stage.onPaneClick!();
    expect(onHoverNode).toHaveBeenCalledWith(null);
    expect(onClearPinnedNode).toHaveBeenCalledTimes(1);
    expect(onRecipe).not.toHaveBeenCalled();
    expect(stage.nodes.every((node) => node.selected === false)).toBe(true);

    const escContext = () => ({
      hasActivePinOrHover: true,
      clearSelection: vi.fn(),
      onHoverNode: vi.fn(),
      onClearPinnedNode: vi.fn(),
    });
    const escEvent = (target: unknown = null) => ({
      key: "Escape",
      target: target as EventTarget | null,
      defaultPrevented: false,
      preventDefault: vi.fn(),
    });

    const plain = escContext();
    const escape1 = escEvent();
    expect(handleContractGroupEscapeKey(escape1, plain)).toBe(true);
    expect(escape1.preventDefault).toHaveBeenCalledTimes(1);
    expect(plain.clearSelection).toHaveBeenCalledTimes(1);
    expect(plain.onHoverNode).toHaveBeenCalledWith(null);
    expect(plain.onClearPinnedNode).toHaveBeenCalledTimes(1);
    expect(plain.clearSelection.mock.invocationCallOrder[0]!).toBeLessThan(plain.onHoverNode.mock.invocationCallOrder[0]!);
    expect(plain.onHoverNode.mock.invocationCallOrder[0]!).toBeLessThan(plain.onClearPinnedNode.mock.invocationCallOrder[0]!);

    // 只有 hover 没有 pin 也允许 Esc 清；无 pin 无 hover 不处理。
    const hoverOnly = { ...escContext(), hasActivePinOrHover: true };
    expect(handleContractGroupEscapeKey(escEvent(), hoverOnly)).toBe(true);
    const idle = { ...escContext(), hasActivePinOrHover: false };
    expect(handleContractGroupEscapeKey(escEvent(), idle)).toBe(false);
    expect(idle.onClearPinnedNode).not.toHaveBeenCalled();

    for (const target of [
      { isContentEditable: false, closest: (selector: string) => (selector.includes("input") ? {} : null) },
      { isContentEditable: false, closest: (selector: string) => (selector.includes("select") ? {} : null) },
      { isContentEditable: true, closest: () => null },
      {
        isContentEditable: false,
        closest: (selector: string) => (selector === "[contenteditable]" ? { getAttribute: () => "true" } : null),
      },
    ]) {
      const blocked = escContext();
      expect(handleContractGroupEscapeKey(escEvent(target), blocked)).toBe(false);
      expect(blocked.clearSelection).not.toHaveBeenCalled();
      expect(blocked.onHoverNode).not.toHaveBeenCalled();
      expect(blocked.onClearPinnedNode).not.toHaveBeenCalled();
    }

    const model = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList]);
    expect(contractPinnedNodeMissingFromGroup(dataFixture.epList.id, model, { display: "group", loading: true, hasGroup: true })).toBe(false);
    expect(contractPinnedNodeMissingFromGroup(dataFixture.epList.id, model, { display: "endpoint", loading: false, hasGroup: true })).toBe(false);
    expect(contractPinnedNodeMissingFromGroup(dataFixture.epList.id, model, { display: "group", loading: false, hasGroup: false })).toBe(false);
    expect(contractPinnedNodeMissingFromGroup(dataFixture.epList.id, model, { display: "group", loading: false, hasGroup: true })).toBe(false);
    expect(contractPinnedNodeMissingFromGroup(dataFixture.epStats.id, model, { display: "group", loading: false, hasGroup: true })).toBe(true);

    // effect 接线：当前组模型不含 pinned 时调用 onClearPinnedNode。
    effectRunner.reset();
    resetSimData();
    harness.dataSimActive = true;
    try {
      const client = { contracts: vi.fn(async () => dataFixture.projection) } as unknown as DataClient;
      await settleSim(current, client, {});
      const clearSpy = vi.fn();
      simRenderStep(current, client, { pinnedNodeId: dataFixture.epList.id, onClearPinnedNode: clearSpy }, true);
      expect(clearSpy).not.toHaveBeenCalled();
      simRenderStep(
        { ...current, contractSearch: "stats" },
        client,
        { pinnedNodeId: dataFixture.epList.id, onClearPinnedNode: clearSpy },
        true,
      );
      expect(clearSpy).toHaveBeenCalledTimes(1);
    } finally {
      effectRunner.reset();
      resetSimData();
    }
  });

  it("L2 接口卡 DOM：无眉标/伪列头/data-*，Method 色标 + shortPath + 完整 title + 仅异常 badge；非接口卡不变", () => {
    const groupCards = makeGroup("group-cards", "src/routes/cards.rs", "src/routes/cards.rs");
    const cleanGet = makeEndpoint({
      id: "endpoint:http:GET:/api/v1/items",
      method: "GET",
      path: "/api/v1/items",
      groupId: groupCards.id,
      handler: "src/routes/cards.rs::listItems",
      services: [{ id: "svc-shared", label: "Shared" }],
    });
    const overlapOnly = makeEndpoint({
      id: "endpoint:http:GET:/api/v1/items/list",
      method: "GET",
      path: "/api/v1/items/list",
      groupId: groupCards.id,
      handler: "src/routes/cards.rs::listAll",
      services: [{ id: "svc-shared", label: "Shared" }],
      overlap: true,
    });
    const writeGet = makeEndpoint({
      id: "endpoint:http:GET:/api/v1/items/write",
      method: "GET",
      path: "/api/v1/items/write",
      groupId: groupCards.id,
      handler: "src/routes/cards.rs::writeItems",
      services: [{ id: "svc-other", label: "Other" }],
    });
    writeGet.signals.read_method_has_write_effect = "may";
    const delDanger = makeEndpoint({
      id: "endpoint:http:DELETE:/api/v1/items/del",
      method: "DELETE",
      path: "/api/v1/items/del",
      groupId: groupCards.id,
      handler: "src/routes/cards.rs::delItems",
      services: [],
      health: "dangling_client",
      overlap: true,
    });
    const rpcBase = makeEndpoint({
      id: "rpc-tool-items",
      method: "CALL",
      path: "/api/v1/rpc",
      groupId: groupCards.id,
      handler: "src/routes/cards.rs::rpcItems",
      services: [{ id: "svc-other", label: "Other" }],
    });
    delete rpcBase.method;
    const rpcEndpoint: ContractEndpointCard = {
      ...rpcBase,
      protocol: "rpc",
      label: "RPC rpc_items",
    };
    const endpoints = [cleanGet, overlapOnly, writeGet, delDanger, rpcEndpoint];
    harness.data = {
      ...dataFixture.projection,
      groups: [groupCards],
      endpoints,
      total_count: endpoints.length,
      summary: { total_endpoints: 5, connected_count: 3, dangling_client_count: 1, orphan_server_count: 0 },
    };

    const current = recipe({ contractDisplay: "group", contractGroup: groupCards.id });
    const html = renderView(current);
    expect(html).not.toContain("contract-group-column-heads");
    expect(html).not.toContain("同组接口");

    const stage = harness.stageProps!;
    const model = buildContractGroupGraph(endpoints);
    const renderCard = stage.nodeTypes!.contractGroupNode!;
    const endpointNodeIds = new Set(endpoints.map((endpoint) => endpoint.id));
    for (const stageNode of stage.nodes.filter((node) => endpointNodeIds.has(node.id))) {
      const modelNode = model.nodes.find((node) => node.id === stageNode.id)!;
      const expectedItem = model.groupEndpoints.find((item) => item.id === stageNode.id)!;
      const cardHtml = renderToStaticMarkup(
        <ReactFlowProvider>{renderCard({ data: stageNode.data, selected: false })}</ReactFlowProvider>,
      );
      expect(cardHtml).not.toContain("同组接口");
      const ownMarkup = cardHtml.replace(/<div data-handlepos="[^"]*"[^>]*><\/div>/g, "");
      expect(ownMarkup).not.toMatch(/\sdata-[a-z-]+=/);
      expect(stageNode.data.shortPath).toBe(expectedItem.shortPath);
      expect(stageNode.width).toBe(216);
      expect(stageNode.height).toBe(88);

      const titleMatch = cardHtml.match(
        /<strong class="contract-flow-title contract-endpoint-card-title" title="([^"]*)">([^<]*)<\/strong>/,
      );
      expect(titleMatch, `缺少接口主标题: ${stageNode.id}`).not.toBeNull();
      expect(titleMatch![1]).toBe(modelNode.label);
      expect(titleMatch![2]).toBe(expectedItem.shortPath);
      expect(titleMatch![2]).not.toBe(titleMatch![1]);

      const badgeOccurrences = (cardHtml.match(/contract-endpoint-alert-badge/g) ?? []).length;
      const expectedBadge = contractGroupCardAlertBadge(modelNode.endpoint!);
      expect(badgeOccurrences).toBe(expectedBadge ? 1 : 0);
      if (expectedBadge) {
        expect(cardHtml).toContain(`tone-${expectedBadge.tone}`);
        expect(cardHtml).toContain(`>${expectedBadge.label}</span>`);
      }

      if (stageNode.id === cleanGet.id || stageNode.id === overlapOnly.id || stageNode.id === writeGet.id) {
        expect(cardHtml).toContain('<span class="contract-method-tag method-get">GET</span>');
      } else if (stageNode.id === delDanger.id) {
        expect(cardHtml).toContain('<span class="contract-method-tag method-delete">DEL</span>');
      } else if (stageNode.id === rpcEndpoint.id) {
        expect(cardHtml).toContain('<span class="contract-method-tag proto-rpc">RPC</span>');
      }

      if (stageNode.id === overlapOnly.id || stageNode.id === cleanGet.id || stageNode.id === rpcEndpoint.id) {
        expect(badgeOccurrences).toBe(0); // overlap info 不算异常卡片 badge
      }
      if (stageNode.id === delDanger.id) {
        expect(cardHtml).toContain(">悬空</span>");
        expect(cardHtml).not.toContain("重合");
      }
    }

    // 非 endpoint 节点保留角色/共享徽标与原布局，且不带 Method 眉标。
    const serviceStageNode = stage.nodes.find((node) => {
      const modelNode = (node.data as unknown as { node: { isShared: boolean } }).node;
      return modelNode.isShared;
    })!;
    const serviceCardHtml = renderToStaticMarkup(
      <ReactFlowProvider>{renderCard({ data: serviceStageNode.data, selected: false })}</ReactFlowProvider>,
    );
    expect(serviceCardHtml).toContain("contract-flow-role");
    expect(serviceCardHtml).toContain("contract-shared-label");
    expect(serviceCardHtml).toContain("个接口共享");
    expect(serviceCardHtml).toContain("contract-flow-title");
    expect(serviceCardHtml).not.toContain("contract-method-tag");
  });

  it("L2 方向契约：默认 RIGHT，切换 DOWN 后 options/handles/fitIdentity 同步且 pin/hover BFS 保留，再切回 RIGHT", () => {
    const current = recipe({
      contractDisplay: "group",
      contractGroup: dataFixture.ordersGroup.id,
    });
    const pinnedNodeId = dataFixture.epOrders.id;
    const hoverNodeId = dataFixture.epList.id;
    const onPinNode = vi.fn();
    const onClearPinnedNode = vi.fn();
    const onRecipe = vi.fn();
    const onHoverNode = vi.fn();
    const callbacks = { onPinNode, onClearPinnedNode, onRecipe, onHoverNode, pinnedNodeId, hoverNodeId };

    const handlePairs = (markup: string) => [...markup.matchAll(/<div data-handlepos="([^"]+)"([^>]*)><\/div>/g)]
      .map((match) => ({
        position: match[1],
        type: (match[2]!.match(/class="([^"]*)"/)?.[1] ?? "").split(/\s+/).includes("target") ? "target" : "source",
      }));

    renderView(current, callbacks);
    const rightStage = harness.stageProps!;
    expect(stageDirection(rightStage)).toBe("RIGHT");
    expect(typeof rightStage.layoutDirection).toBe("object");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    expect(harness.layoutOptions.at(-1)?.["elk.partitioning.activate"]).toBe("true");
    expect(rightStage.fitIdentity).toContain(":RIGHT:");
    expect(rightStage.nodes.length).toBeGreaterThan(3);
    for (const stageNode of rightStage.nodes) expect(stageNode.data).not.toHaveProperty("direction");
    const renderCard = rightStage.nodeTypes!.contractGroupNode!;
    for (const stageNode of rightStage.nodes) {
      const markup = renderToStaticMarkup(
        <GraphDirectionContext.Provider value="RIGHT">
          <ReactFlowProvider>{renderCard({ data: stageNode.data, selected: false })}</ReactFlowProvider>
        </GraphDirectionContext.Provider>,
      );
      expect(handlePairs(markup)).toEqual([
        { type: "target", position: "left" },
        { type: "source", position: "right" },
      ]);
    }

    // 先单击接口验证 pin 回调语义；随后由上层受控 pin 贯穿方向切换。
    const initialInterfaceNode = rightStage.nodes.find((node) => node.id === dataFixture.epList.id)!;
    rightStage.onNodeClick(initialInterfaceNode);
    expect(onPinNode).toHaveBeenCalledWith(dataFixture.epList.id, "endpoint");
    expect(onRecipe).not.toHaveBeenCalled();
    onPinNode.mockClear();

    toggleStage(rightStage);
    expect(harness.directionOverride).toBe("DOWN");
    expect(onPinNode).not.toHaveBeenCalled();
    expect(onClearPinnedNode).not.toHaveBeenCalled();
    expect(onRecipe).not.toHaveBeenCalled();

    renderView(current, callbacks);
    const downStage = harness.stageProps!;
    const fitAfterRightToggle = rightStage.fitIdentity;
    expect(stageDirection(downStage)).toBe("DOWN");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("DOWN");
    expect(downStage.fitIdentity).not.toBe(fitAfterRightToggle);
    expect(downStage.fitIdentity).toContain(":DOWN:");
    for (const stageNode of downStage.nodes) {
      expect(stageNode.data).not.toHaveProperty("direction");
      const markup = renderToStaticMarkup(
        <GraphDirectionContext.Provider value="DOWN">
          <ReactFlowProvider>{renderCard({ data: stageNode.data, selected: false })}</ReactFlowProvider>
        </GraphDirectionContext.Provider>,
      );
      expect(handlePairs(markup)).toEqual([
        { type: "target", position: "top" },
        { type: "source", position: "bottom" },
      ]);
      if (stageNode.id === dataFixture.epList.id) {
        expect(markup).toContain("contract-method-tag");
        expect(markup).toContain(stageNode.data.shortPath as string);
      }
    }

    // hover BFS 临时优先，pin 的 is-pinned-node 细标记保留；方向切换不清 pin。
    const model = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList, dataFixture.epStats]);
    const hoverChain = contractGroupConnectedIds(model, hoverNodeId);
    for (const stageNode of downStage.nodes) {
      const inChain = hoverChain.nodes.has(stageNode.id);
      expect(stageNode.style?.opacity).toBe(inChain ? 1 : 0.22);
      expect((stageNode.className ?? "").includes("is-in-chain")).toBe(inChain);
      expect((stageNode.className ?? "").includes("is-outside-chain")).toBe(!inChain);
      expect((stageNode.className ?? "").includes("is-pinned-node")).toBe(stageNode.id === pinnedNodeId);
    }
    downStage.interaction.hoverNode(null);
    expect(onHoverNode).toHaveBeenCalledWith(null);

    // 双击接口仍进 L3；再切回 RIGHT 恢复初向 options/handles/identity。
    const downInterfaceNode = downStage.nodes.find((node) => node.id === dataFixture.epList.id)!;
    downStage.onNodeDoubleClick!(downInterfaceNode);
    expect(onRecipe).toHaveBeenCalledTimes(1);
    onRecipe.mockClear();

    toggleStage(downStage);
    expect(harness.directionOverride).toBe("RIGHT");
    renderView(current, callbacks);
    const backStage = harness.stageProps!;
    expect(stageDirection(backStage)).toBe("RIGHT");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    expect(backStage.fitIdentity).toBe(fitAfterRightToggle);
    for (const stageNode of backStage.nodes) expect(stageNode.data).not.toHaveProperty("direction");
  });

  it("L3 迁移公共方向契约：初 RIGHT，切 DOWN 后 options/DirectedHandles/fitIdentity 同步且不改端点选择，再切回 RIGHT", () => {
    const current = recipe({
      contractDisplay: "endpoint",
      contractGroup: dataFixture.ordersGroup.id,
      contractEndpoint: dataFixture.epList.id,
    });
    const onRecipe = vi.fn();
    const handlePairs = (markup: string) => [...markup.matchAll(/<div data-handlepos="([^"]+)"([^>]*)><\/div>/g)]
      .map((match) => ({
        position: match[1],
        type: (match[2]!.match(/class="([^"]*)"/)?.[1] ?? "").split(/\s+/).includes("target") ? "target" : "source",
      }));

    renderView(current, { onRecipe });
    const rightStage = harness.stageProps!;
    expect(stageDirection(rightStage)).toBe("RIGHT");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("RIGHT");
    const rightFit = rightStage.fitIdentity;
    const renderCard = rightStage.nodeTypes!.contractFlowNode!;
    expect(rightStage.nodes[0]!.data).not.toHaveProperty("direction");
    expect(handlePairs(renderToStaticMarkup(
      <GraphDirectionContext.Provider value="RIGHT">
        <ReactFlowProvider>{renderCard({ data: rightStage.nodes[0]!.data, selected: false })}</ReactFlowProvider>
      </GraphDirectionContext.Provider>,
    ))).toEqual([
      { type: "target", position: "left" },
      { type: "source", position: "right" },
    ]);

    toggleStage(rightStage);
    renderView(current, { onRecipe });
    const downStage = harness.stageProps!;
    expect(stageDirection(downStage)).toBe("DOWN");
    expect(harness.layoutOptions.at(-1)?.["elk.direction"]).toBe("DOWN");
    expect(downStage.fitIdentity).not.toBe(rightFit);
    expect(downStage.nodes[0]!.data).not.toHaveProperty("direction");
    expect(handlePairs(renderToStaticMarkup(
      <GraphDirectionContext.Provider value="DOWN">
        <ReactFlowProvider>{renderCard({ data: downStage.nodes[0]!.data, selected: false })}</ReactFlowProvider>
      </GraphDirectionContext.Provider>,
    ))).toEqual([
      { type: "target", position: "top" },
      { type: "source", position: "bottom" },
    ]);
    expect(onRecipe).not.toHaveBeenCalled();

    toggleStage(downStage);
    renderView(current, { onRecipe });
    expect(stageDirection(harness.stageProps!)).toBe("RIGHT");
    expect(harness.stageProps!.fitIdentity).toBe(rightFit);
  });

  it("contractGroupLayoutOptions 在真实 ELK 下 RIGHT 分列、DOWN 分行且所有边路由贴合真实节点边框", async () => {
    const model = buildContractGroupGraph([dataFixture.epOrders, dataFixture.epList, dataFixture.epStats]);
    expect(model.columns.length).toBeGreaterThanOrEqual(3);
    const columnOrder = new Map(model.columns.map((column, index) => [column.id, index] as const));
    const graph: ElkNode = {
      id: "contract-group:l2-direction-test",
      children: model.nodes.map((node) => ({
        id: node.id,
        width: node.endpoint ? 216 : 184,
        height: node.endpoint ? 88 : node.isShared ? 88 : 76,
        layoutOptions: { "elk.partitioning.partition": String(columnOrder.get(node.column) ?? 0) },
      })),
      edges: model.edges.map((edge) => ({ id: edge.id, sources: [edge.source], targets: [edge.target] })),
    };

    for (const direction of ["RIGHT", "DOWN"] as const) {
      const options = contractGroupLayoutOptions(direction);
      expect(options["elk.direction"]).toBe(direction);
      expect(options["elk.partitioning.activate"]).toBe("true");
      const laidOut = await new ELK().layout(structuredClone(graph), { layoutOptions: options });
      const { positions, edges } = extractElkLayout(laidOut);
      expect(Object.keys(positions).sort()).toEqual(model.nodes.map((node) => node.id).sort());

      const rectOf = (id: string) => positions[id]!;
      for (let i = 0; i < model.nodes.length; i += 1) {
        const a = rectOf(model.nodes[i]!.id);
        for (let j = i + 1; j < model.nodes.length; j += 1) {
          const b = rectOf(model.nodes[j]!.id);
          const overlapX = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
          const overlapY = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
          expect(overlapX > 0.5 && overlapY > 0.5).toBe(false);
        }
      }
      for (let index = 1; index < model.columns.length; index += 1) {
        const previousRects = model.columns[index - 1]!.nodes.map((node) => rectOf(node.id));
        const currentRects = model.columns[index]!.nodes.map((node) => rectOf(node.id));
        if (direction === "RIGHT") {
          expect(Math.max(...previousRects.map((rect) => rect.x + rect.width))).toBeLessThan(
            Math.min(...currentRects.map((rect) => rect.x)),
          );
        } else {
          expect(Math.max(...previousRects.map((rect) => rect.y + rect.height))).toBeLessThan(
            Math.min(...currentRects.map((rect) => rect.y)),
          );
        }
      }
      for (const edge of model.edges) {
        const route = edges[edge.id];
        expect(route?.points.length).toBeGreaterThanOrEqual(2);
        const source = rectOf(edge.source);
        const target = rectOf(edge.target);
        const start = route!.points[0]!;
        const end = route!.points.at(-1)!;
        if (direction === "RIGHT") {
          expect(start.x).toBeCloseTo(source.x + source.width, 0);
          expect(end.x).toBeCloseTo(target.x, 0);
        } else {
          expect(start.y).toBeCloseTo(source.y + source.height, 0);
          expect(end.y).toBeCloseTo(target.y, 0);
        }
      }
    }
  });

  it("L3 契约定义图：双处理方保持独立节点、主卡外显端口（无注入噪音/英文叠词），DTO/枚举/表卡只显示中文角色，聚合边与证据精确", () => {
    const rich = definitionEndpointFixture();
    harness.data = {
      ...dataFixture.projection,
      groups: [rich.group],
      endpoints: [rich.endpoint],
      total_count: 1,
      summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
    };
    const onNode = vi.fn();
    const onEdge = vi.fn();
    const html = renderView(recipe({
      contractDisplay: "endpoint",
      contractGroup: rich.group.id,
      contractEndpoint: rich.endpoint.id,
    }), { onNode, onEdge });
    expect(html).toContain('aria-label="单接口契约定义图"');
    const stage = harness.stageProps!;
    expect(stage).not.toBeNull();
    expect(stage.fitMinZoom).toBe(CONTRACT_DEFINITION_FIT_MIN_ZOOM);
    expect(stage.fitMinZoom).toBeLessThan(0.5);
    expect(stage.minZoom).toBe(0.3);
    expect(stage.layoutDirection).not.toBe("fixed");
    const renderCard = stage.nodeTypes!.contractFlowNode!;
    const stageNode = (id: string) => stage.nodes.find((node) => node.id === id)!;
    const cardHtml = (id: string, selected = false) => renderToStaticMarkup(
      <GraphDirectionContext.Provider value="RIGHT">
        <ReactFlowProvider>{renderCard({ data: stageNode(id).data, selected })}</ReactFlowProvider>
      </GraphDirectionContext.Provider>,
    );
    const decode = (fragment: string) => fragment
      .replace(/<[^>]+>/g, "")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&amp;/g, "&")
      .replace(/&quot;/g, '"')
      .replace(/&#x27;/g, "'");
    const portItems = (card: string, kind: "request" | "injected") => [
      ...card.matchAll(new RegExp(`<li class="contract-io-port[^"]*is-${kind}[^"]*"[^>]*>([\\s\\S]*?)<\\/li>`, "g")),
    ].map((match) => ({ html: match[0], text: decode(match[1]!) }));
    const outputPorts = (card: string, kind: "response" | "error") => [
      ...card.matchAll(new RegExp(`<div class="contract-output-port is-${kind}[^"]*"[^>]*>([\\s\\S]*?)<\\/div>`, "g")),
    ].map((match) => ({ html: match[0], text: decode(match[1]!) }));
    const schemaRows = (card: string) => [
      ...card.matchAll(/<div class="contract-schema-row" role="row" data-field="([^"]*)">([\s\S]*?)<\/div>/g),
    ].map((match) => {
      const rowHtml = match[2]!;
      const nameHtml = rowHtml.match(/<span class="contract-schema-name" role="cell">([\s\S]*?)<\/span>/)?.[1] ?? "";
      const typeHtml = rowHtml.match(/<span class="contract-schema-type" role="cell">([\s\S]*)<\/span>\s*$/)?.[1] ?? "";
      return {
        field: match[1]!,
        name: decode(nameHtml),
        type: decode(typeHtml.replace(/<[^>]+>/g, "")),
      };
    });
    const enumVariants = (card: string) => [
      ...card.matchAll(/<li class="contract-enum-variant[^"]*" data-variant="([^"]*)">([\s\S]*?)<\/li>/g),
    ].map((match) => ({ name: match[1]!, text: decode(match[2]!) }));
    const runtimeEdge = (edge: StageEdge) => edge as unknown as {
      label?: string;
      style?: { stroke?: string; strokeDasharray?: string };
    };

    // 双处理方不合并：13 个展示节点全部保留；15 条原始边聚合为 12 条语义边（入参 DTO 边展示为 DTO → 主卡）。
    expect(new Set(stage.nodes.map((node) => node.id))).toEqual(new Set(rich.endpoint.flow.nodes.map((node) => node.id)));
    expect(stage.nodes.some((node) => node.id === "web/src/api.ts::apiClient")).toBe(false);
    expect(stage.nodes.filter((node) => flowNodeOf(node).role === "handler")).toHaveLength(2);
    expect(stage.edges).toHaveLength(12);
    expect(stage.miniMap).toBe(true); // display 13 节点 > 12：L3 传 true，GraphStage 全局 >6 门禁放行

    // ① 接口契约主卡：Method 色标 + 完整 path + doc + 端口化双签名契约（不是 key-value 调试清单；不印处理函数名/位置）
    const endpointCard = cardHtml(rich.ids.endpointId);
    expect(endpointCard).toContain('<span class="contract-method-tag method-post">POST</span>');
    expect(endpointCard).toContain("contract-endpoint-main-path");
    expect(endpointCard).toContain("contract-endpoint-eyebrow-zh");
    expect(decode(endpointCard)).toContain("/api/orders/{order_id}/approve");
    expect(decode(endpointCard)).toContain("Approve a pending order and record the approver.");
    expect(decode(endpointCard)).toContain("接口契约");
    // 主卡视觉减法：无中英叠词、无框架注入占位（State/Extension 只在右栏原始完整签名里）。
    expect(endpointCard).not.toContain("HTTP CONTRACT");
    expect(endpointCard).not.toContain("CLIENT INPUT");
    expect(endpointCard).not.toContain("RAW SIGNATURE");
    expect(endpointCard).not.toContain("eyebrow-en");
    expect(endpointCard).not.toContain("contract-io-hint");
    expect(endpointCard).not.toContain("INJECT");
    expect(endpointCard).not.toContain("服务端注入");
    expect(endpointCard).not.toContain("AppState");
    expect(endpointCard).not.toContain("contract-io-ports is-injected");
    expect(endpointCard).not.toContain("tone-danger");
    expect(endpointCard).not.toContain("is-dangling");
    // 主卡不再有不可点击的处理函数头/名称/位置；处理函数只在独立节点上可点击查看。
    expect(endpointCard).not.toContain("contract-handler-head");
    expect(endpointCard).not.toContain("contract-handler-location");
    expect(endpointCard).not.toContain("contract-handler-name");
    expect(endpointCard).not.toContain("approve_order");
    expect(endpointCard).not.toContain("approve_order_audit");
    expect(endpointCard).not.toContain("src/handlers/orders.rs:42");
    expect(endpointCard).not.toContain("src/handlers/orders.rs:70");
    expect(endpointCard).not.toContain("contract-flow-kv");
    const handlerBlocks = endpointCard.split('<section class="contract-handler-block"').slice(1);
    expect(handlerBlocks).toHaveLength(2);
    const mainBlock = handlerBlocks[0]!;
    const auditBlock = handlerBlocks[1]!;

    const requestPorts = portItems(mainBlock, "request");
    expect(requestPorts).toHaveLength(2);
    expect(requestPorts[0]!.html).toContain("extractor-path");
    expect(requestPorts[0]!.html).toContain('data-extractor="path"');
    expect(requestPorts[0]!.html).toContain('data-binding="order_id"');
    expect(requestPorts[0]!.html).toContain(">路径<");
    expect(requestPorts[0]!.html).not.toContain(">PATH<");
    expect(requestPorts[0]!.text).toContain("order_id");
    expect(requestPorts[0]!.text).toContain("→");
    expect(requestPorts[0]!.text).toContain("u64");
    expect(requestPorts[0]!.html).not.toContain("AppState");
    expect(requestPorts[1]!.html).toContain("extractor-json");
    expect(requestPorts[1]!.html).toContain('data-extractor="json"');
    expect(requestPorts[1]!.html).toContain('data-binding="payload"');
    expect(requestPorts[1]!.html).toContain("has-dto-link");
    expect(requestPorts[1]!.html).toContain('data-linked-dto="ApproveOrderReq"');
    expect(requestPorts[1]!.html).toContain(">JSON<");
    expect(requestPorts[1]!.html).not.toContain(">PARAM<");
    expect(requestPorts[1]!.text).toContain("payload");
    expect(requestPorts[1]!.text).toContain("ApproveOrderReq");
    expect(requestPorts[1]!.text).not.toContain("State");
    expect(requestPorts[1]!.text).not.toContain("Extension");
    // 旧版 join 原文/冒号拼接不作为最终展示。
    expect(requestPorts[0]!.text).not.toContain("Path(order_id)");
    expect(requestPorts[1]!.text).not.toContain("Json(payload)");
    expect(endpointCard).not.toContain("Path(order_id): Path&lt;u64&gt;");
    expect(endpointCard).not.toContain("Json(payload): Json&lt;ApproveOrderReq&gt;");

    // 第二个处理方无客户端入参、`()` 不造返回端口；注入不再占主卡任何高度/DOM。
    expect(portItems(auditBlock, "request")).toHaveLength(0);
    expect(decode(auditBlock)).toContain("无入参");
    expect(decode(auditBlock)).toContain("无返回");
    expect(portItems(endpointCard, "injected")).toHaveLength(0);
    expect(endpointCard).not.toContain("State(state)");
    expect(endpointCard).not.toContain("Extension(actor)");
    expect(decode(mainBlock)).toContain("入参");
    expect(decode(mainBlock)).not.toContain("处理函数");
    expect(decode(mainBlock)).toContain("返回");
    expect(decode(mainBlock)).toContain("错误");
    expect(decode(mainBlock)).not.toContain("服务端注入");
    expect(decode(mainBlock)).not.toContain("HTTP CONTRACT");

    // 输出区：Json<OrderResp> → transport JSON + 裸类型 OrderResp；错误为暖色端口（非告警红）。
    const responsePorts = outputPorts(endpointCard, "response");
    expect(responsePorts).toHaveLength(1);
    expect(responsePorts[0]!.html).toContain("transport-json");
    expect(responsePorts[0]!.html).toContain('data-transport="json"');
    expect(responsePorts[0]!.html).toContain(">JSON<");
    expect(responsePorts[0]!.html).not.toContain("contract-io-hint");
    expect(responsePorts[0]!.html).toContain('data-linked-dto="OrderResp"');
    expect(responsePorts[0]!.text).toContain("OrderResp");
    expect(responsePorts[0]!.text).not.toContain("Json<");
    const errorPorts = outputPorts(endpointCard, "error");
    expect(errorPorts.map((port) => port.text)).toEqual(["OrderError", "AuditError"]);
    expect(errorPorts[0]!.html).toContain('data-linked-dto="OrderError"');
    expect(errorPorts[0]!.html).not.toContain("tone-danger");

    // 所有卡片都通过公共 DirectedHandles 渲染方向句柄。
    expect(endpointCard.match(/data-handlepos="left"/g) ?? []).toHaveLength(1);
    expect(endpointCard.match(/data-handlepos="right"/g) ?? []).toHaveLength(1);

    // ② DTO / 枚举：角色徽标 + Schema 表列 / 枚举胶囊，不再是冒号串或泛化小词
    const requestCard = cardHtml(rich.ids.reqDtoId);
    expect(requestCard).toContain("kind-struct");
    expect(requestCard).toContain("dto-role-request");
    expect(requestCard).toContain('data-dto-role="request"');
    expect(requestCard).toContain("contract-dto-role-badge dto-role-request");
    expect(requestCard).not.toContain("is-nested");
    expect(requestCard).not.toContain("contract-dto-role-code");
    expect(decode(requestCard)).not.toContain("REQUEST");
    expect(decode(requestCard)).toContain("入参结构");
    expect(decode(requestCard)).toContain("结构体");
    expect(decode(requestCard)).toContain("ApproveOrderReq");
    expect(requestCard).toContain("3 字段");
    expect(requestCard).toContain("contract-schema-table");
    expect(requestCard).toContain("contract-schema-col-name");
    expect(requestCard).not.toContain("contract-flow-field");
    expect(schemaRows(requestCard)).toEqual([
      { field: "reason", name: "reason", type: "String" },
      { field: "notify", name: "notify", type: "bool" },
      { field: "metadata", name: "metadata", type: "HashMap<String, Vec<OrderTag>>" },
    ]);
    const selectedRequestCard = cardHtml(rich.ids.reqDtoId, true);
    expect(selectedRequestCard).toContain("contract-flow-node role-dto kind-struct dto-role-request selected");

    // 直接 response 根角色 + 沿真实 HasField 继承并标嵌套的枚举子类型
    const responseCard = cardHtml(rich.ids.respDtoId);
    expect(responseCard).toContain("dto-role-response");
    expect(responseCard).not.toContain("contract-dto-role-code");
    expect(decode(responseCard)).not.toContain("RESPONSE");
    expect(decode(responseCard)).toContain("返回结构");
    expect(responseCard).toContain("3 字段");
    expect(schemaRows(responseCard)).toEqual([
      { field: "id", name: "id", type: "u64" },
      { field: "status", name: "status", type: "OrderStatus" },
      { field: "items", name: "items", type: "Vec<OrderItem>" },
    ]);
    expect(responseCard).toContain('<span class="contract-schema-type-link">OrderStatus</span>');

    const statusCard = cardHtml(rich.ids.statusEnumId);
    expect(statusCard).toContain("kind-enum");
    expect(statusCard).toContain("dto-role-response");
    expect(statusCard).toContain("is-nested");
    expect(statusCard).toContain('data-nested="true"');
    expect(decode(statusCard)).toContain("返回结构");
    expect(decode(statusCard)).toContain("枚举");
    expect(decode(statusCard)).toContain("嵌套");
    expect(statusCard).toContain("4 变体");
    expect(statusCard).toContain("contract-enum-variants");
    expect(statusCard).not.toContain("contract-schema-table");
    expect(enumVariants(statusCard)).toEqual([
      { name: "Draft", text: "Draft" },
      { name: "Pending", text: "Pending" },
      { name: "Approved", text: "Approved{ approver: String, note: Option<String> }" },
      { name: "Rejected", text: "Rejected(RejectReason, u32)" },
    ]);
    expect(statusCard).not.toContain("未提供字段摘要");
    expect(statusCard).not.toContain("暂无列摘要");

    const errorDtoCard = cardHtml(rich.ids.errorDtoId);
    expect(errorDtoCard).toContain("kind-enum");
    expect(errorDtoCard).toContain("dto-role-error");
    expect(errorDtoCard).not.toContain("contract-dto-role-code");
    expect(decode(errorDtoCard)).not.toContain("ERROR");
    expect(decode(errorDtoCard)).toContain("错误类型");
    expect(errorDtoCard).not.toContain("is-nested");
    expect(enumVariants(errorDtoCard)).toEqual([
      { name: "NotFound", text: "NotFound" },
      { name: "Conflict", text: "Conflict(String)" },
      { name: "Validation", text: "Validation{ field: String }" },
    ]);
    expect(errorDtoCard).not.toContain("tone-danger");
    expect(errorDtoCard).toContain("contract-enum-variants");

    // 无依据保持 reference（不按类型名猜）
    const emptyDtoCard = cardHtml(rich.ids.emptyDtoId);
    expect(emptyDtoCard).toContain("dto-role-reference");
    expect(emptyDtoCard).not.toContain("contract-dto-role-code");
    expect(decode(emptyDtoCard)).not.toContain("REFERENCE");
    expect(decode(emptyDtoCard)).toContain("引用类型");
    expect(decode(emptyDtoCard)).toContain("未提供字段摘要");
    expect(emptyDtoCard).not.toContain("contract-schema-table");
    expect(emptyDtoCard).not.toContain("contract-enum-variants");

    // ③ 数据表卡：只显示简洁中文「数据表」，列名/类型分列，PK/FK 原文不丢
    const tableCard = cardHtml(rich.ids.tableId);
    expect(tableCard).toContain("role-table");
    expect(tableCard).toContain("dto-role-data");
    expect(tableCard).not.toContain("contract-dto-role-code");
    expect(decode(tableCard)).not.toContain("DATA TABLE");
    expect(decode(tableCard)).toContain("数据表");
    expect(decode(tableCard)).toContain("orders");
    expect(decode(tableCard)).toContain("4 列");
    expect(decode(tableCard)).toContain("列名");
    expect(decode(tableCard)).toContain("类型");
    expect(tableCard).toContain("contract-schema-table");
    expect(schemaRows(tableCard)).toEqual([
      { field: "id", name: "id", type: "bigint PK" },
      { field: "status", name: "status", type: "varchar(32)" },
      { field: "approved_at", name: "approved_at", type: "timestamp" },
      { field: "approver_id", name: "approver_id", type: "bigint FK" },
    ]);
    expect(tableCard).not.toContain("is-dangling");
    expect(tableCard).not.toContain("tone-danger");
    const emptyTableCard = cardHtml(rich.ids.auditTableId);
    expect(decode(emptyTableCard)).toContain("暂无列摘要");
    expect(decode(emptyTableCard)).toContain("数据表");
    expect(decode(emptyTableCard)).not.toContain("DATA TABLE");
    expect(emptyTableCard).not.toContain("contract-schema-table");
    expect(emptyTableCard).not.toContain("contract-schema-row");
    expect(emptyTableCard).not.toContain("tone-danger");

    // ④ 生产与测试调用方：标签不同、测试中性不红、都展示真实调用行而非定义行
    const prodCard = cardHtml(rich.ids.prodCallerId);
    expect(decode(prodCard)).toContain("生产调用方");
    expect(prodCard).toContain("submitOrder");
    expect(decode(prodCard)).toContain("web/src/client.ts:18");
    expect(prodCard).not.toContain("测试调用方");
    const testCard = cardHtml(rich.ids.testCallerId);
    expect(testCard).toContain("is-test-caller");
    expect(testCard).toContain("contract-node-role-label is-test");
    expect(decode(testCard)).toContain("测试调用方");
    expect(testCard).toContain("test_approve_rejects_guest");
    expect(decode(testCard)).toContain("tests/api/orders_test.rs:22");
    expect(testCard).not.toContain("tone-danger");
    expect(testCard).not.toContain("is-dangling");

    const handlerCard = cardHtml(rich.ids.handlerId);
    expect(decode(handlerCard)).toContain("处理方");
    expect(handlerCard).toContain("approve_order");
    expect(decode(handlerCard)).toContain("src/handlers/orders.rs:42");
    const auditHandlerCard = cardHtml(rich.ids.auditHandlerId);
    expect(decode(auditHandlerCard)).toContain("处理方");
    expect(auditHandlerCard).toContain("approve_order_audit");
    expect(decode(auditHandlerCard)).toContain("src/handlers/orders.rs:70");

    // ⑤ 语义边：request 关联真实绑定名、response/error/reference 带 DTO label、HasField 标真实字段名
    const testCalls = stage.edges.filter((edge) => edge.source === rich.ids.testCallerId && edge.target === rich.ids.handlerId);
    expect(testCalls).toHaveLength(1);
    expect((testCalls[0]!.data?.flowEdge as ContractFlowEdge).occurrences).toHaveLength(2);
    expect(runtimeEdge(testCalls[0]!).label).toBe("调用 ×2");
    const serviceCalls = stage.edges.filter((edge) => edge.source === rich.ids.handlerId && edge.target === rich.ids.serviceId);
    expect(serviceCalls).toHaveLength(1);
    expect(runtimeEdge(serviceCalls[0]!).label).toBe("调用 ×3");
    expect(runtimeEdge(serviceCalls[0]!).style?.stroke).toBe("var(--sem-fn)");
    const requestEdge = stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.contract_role === "request")!;
    // 入参 DTO 边在展示模型中翻转为 DTO → 主卡；标签仍关联真实绑定名。
    expect(requestEdge.source).toBe(rich.ids.reqDtoId);
    expect(requestEdge.target).toBe(rich.ids.endpointId);
    expect(runtimeEdge(requestEdge).label).toBe("入参 · payload");
    expect(requestEdge.data?.labelClass).toContain("role-edge-request");
    expect(requestEdge.data?.labelClass).toContain("sem-request");
    const responseEdge = stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.contract_role === "response")!;
    expect(runtimeEdge(responseEdge).label).toBe("返回 · OrderResp");
    expect(responseEdge.data?.labelClass).toContain("role-edge-response");
    const referenceEdge = stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.contract_role === "reference")!;
    expect(runtimeEdge(referenceEdge).label).toBe("引用 · LegacyPayload");
    const hasFieldEdge = stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.relation === "has_field")!;
    expect(runtimeEdge(hasFieldEdge).label).toBe("字段 · status");
    expect(hasFieldEdge.className).toContain("is-has-field");
    expect(hasFieldEdge.data?.labelClass).toContain("has-field-named");
    expect(runtimeEdge(hasFieldEdge).style?.stroke).toBe("var(--edge-default)");
    expect(runtimeEdge(hasFieldEdge).style?.strokeDasharray).toBe("3 3");
    const errorEdge = stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.contract_role === "error")!;
    expect(runtimeEdge(errorEdge).label).toBe("错误 · OrderError");
    expect(errorEdge.className).not.toContain("is-dangling");
    expect(runtimeEdge(errorEdge).style?.stroke).toBe("var(--sem-fn)");
    expect(runtimeEdge(errorEdge).style?.stroke).not.toBe("var(--sem-risk)");
    for (const edge of stage.edges) expect(runtimeEdge(edge).style?.stroke).not.toBe("var(--sem-risk)");

    // ⑥ 聚合边点击：标题是 human label + 调用计数，证据链接包含全部真实触发行。
    stage.onEdgeClick(serviceCalls[0]!);
    expect(onEdge).toHaveBeenCalledTimes(1);
    const [title, links] = onEdge.mock.calls[0] as [string, PathEdge[]];
    expect(title).toBe("调用 ×3 · approve_order → OrderService::approve");
    expect(title).not.toContain("src/services");
    expect(title).not.toContain("endpoint:http:");
    expect(links).toHaveLength(3);
    expect(links.map((link) => link.line)).toEqual([50, 52, 54]);
    for (const link of links) {
      expect(link).toMatchObject({
        src: rich.ids.handlerId,
        dst: rich.ids.serviceId,
        relation: "calls",
        confidence: "EXTRACTED",
        file: "src/handlers/orders.rs",
      });
    }
    onEdge.mockClear();
    stage.onEdgeClick(requestEdge);
    const [requestTitle, requestLinks] = onEdge.mock.calls[0] as [string, PathEdge[]];
    expect(requestTitle).toBe("入参 · payload · ApproveOrderReq → POST /api/orders/{order_id}/approve");
    expect(requestLinks).toHaveLength(1);
    expect(requestLinks[0]).toMatchObject({ src: rich.ids.reqDtoId, dst: rich.ids.endpointId, relation: "references", line: 43, file: "src/handlers/orders.rs" });
    expect(requestLinks[0]).not.toHaveProperty("contract_role");
    onEdge.mockClear();
    stage.onEdgeClick(hasFieldEdge);
    const [hasFieldTitle, hasFieldLinks] = onEdge.mock.calls[0] as [string, PathEdge[]];
    expect(hasFieldTitle).toBe("字段 · status · OrderResp → OrderStatus");
    expect(hasFieldLinks).toEqual([{
      src: rich.ids.respDtoId,
      dst: rich.ids.statusEnumId,
      relation: "has_field",
      confidence: "EXTRACTED",
      file: "src/dto/orders.rs",
      line: 29,
    }]);

    // ⑦ 节点点击：endpoint / caller(真实调用行) / dto(精确 file:line+签名摘要) / table / handler
    stage.onNodeClick(stageNode(rich.ids.endpointId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: rich.ids.endpointId, kind: "api_endpoint", file: "src/handlers/orders.rs", line: 36 });
    stage.onNodeClick(stageNode(rich.ids.prodCallerId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ file: "web/src/client.ts", line: 18, end_line: 18 });
    expect(onNode.mock.calls.at(-1)![0].line).not.toBe(10);
    stage.onNodeClick(stageNode(rich.ids.testCallerId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ file: "tests/api/orders_test.rs", line: 22, end_line: 22 });
    expect(onNode.mock.calls.at(-1)![0].line).not.toBe(5);
    stage.onNodeClick(stageNode(rich.ids.reqDtoId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({
      id: rich.ids.reqDtoId,
      label: "ApproveOrderReq",
      kind: "struct",
      file: "src/dto/orders.rs",
      line: 12,
      end_line: 12,
      signature: "reason: String, notify: bool, metadata: HashMap<String, Vec<OrderTag>>",
    });
    stage.onNodeClick(stageNode(rich.ids.statusEnumId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: rich.ids.statusEnumId, kind: "enum", file: "src/dto/orders.rs", line: 52 });
    expect(onNode.mock.calls.at(-1)![0].signature).toContain("Approved");
    stage.onNodeClick(stageNode(rich.ids.tableId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: rich.ids.tableId, label: "orders", kind: "db_table", file: "db/schema.sql", line: 3 });
    stage.onNodeClick(stageNode(rich.ids.handlerId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: rich.ids.handlerId, label: "approve_order", kind: "function", file: "src/handlers/orders.rs", line: 42 });
    stage.onNodeClick(stageNode(rich.ids.auditHandlerId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: rich.ids.auditHandlerId, label: "approve_order_audit", kind: "function", file: "src/handlers/orders.rs", line: 70 });
  });

  it("L3 非 Rust 签名展示 raw 原文，空签名诚实提示；悬空/废弃主卡与 calls_endpoint 才用告警红", () => {
    const rich = definitionEndpointFixture();
    const endpointNode = rich.endpoint.flow.nodes.find((node) => node.role === "endpoint")!;
    const prodCallerNode = rich.endpoint.flow.nodes.find((node) => node.id === rich.ids.prodCallerId)!;
    const renderEndpointCard = (endpoint: ContractEndpointCard) => {
      harness.data = {
        ...dataFixture.projection,
        groups: [rich.group],
        endpoints: [endpoint],
        total_count: 1,
        summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
      };
      renderView(recipe({
        contractDisplay: "endpoint",
        contractGroup: rich.group.id,
        contractEndpoint: endpoint.id,
      }));
      const stage = harness.stageProps!;
      const node = stage.nodes.find((candidate) => candidate.id === endpoint.id)!;
      const renderCard = stage.nodeTypes!.contractFlowNode!;
      return {
        stage,
        node,
        html: renderToStaticMarkup(
          <GraphDirectionContext.Provider value="RIGHT">
            <ReactFlowProvider>{renderCard({ data: node.data, selected: false })}</ReactFlowProvider>
          </GraphDirectionContext.Provider>,
        ),
      };
    };

    // 非 Rust / 无法拆解：必须展示 raw 原文，不能只剩函数名或伪造「无入参」。
    const jsSignature = "function legacyApprove(req, res) { return ok; }";
    const rawEndpoint: ContractEndpointCard = {
      ...rich.endpoint,
      handler_signatures: [jsSignature],
      flow: { nodes: [endpointNode], edges: [] },
      caller_count: 0,
      test_caller_count: 0,
    };
    // 旧合成夹具缺省 handler_ports：主卡只诚实展示 raw 签名。
    delete rawEndpoint.handler_ports;
    const rawCard = renderEndpointCard(rawEndpoint);
    expect(rawCard.html).toContain("签名");
    expect(rawCard.html).toContain("contract-handler-raw");
    expect(rawCard.html).toContain("contract-raw-signature");
    expect(decodeHtml(rawCard.html)).toContain(jsSignature);
    expect(rawCard.html).not.toContain("无入参");
    expect(rawCard.html).not.toContain("处理函数");
    expect(rawCard.html).not.toContain("contract-io-port");

    // 后端显式 structured=false 同样只展示 raw 原文，不假装结构化端口。
    const unstructuredEndpoint: ContractEndpointCard = {
      ...rawEndpoint,
      handler_ports: [{
        signature: jsSignature,
        handler_name: "legacyApprove",
        structured: false,
        inputs: [],
        outputs: [],
        errors: [],
      }],
    };
    const unstructuredCard = renderEndpointCard(unstructuredEndpoint);
    expect(unstructuredCard.html).toContain("contract-handler-raw");
    expect(decodeHtml(unstructuredCard.html)).toContain(jsSignature);
    expect(unstructuredCard.html).not.toContain("无入参");
    expect(unstructuredCard.html).not.toContain("contract-io-port");

    // 无任何真实 handler 签名：诚实提示，不造行。
    const noSignatureEndpoint: ContractEndpointCard = { ...rawEndpoint, handler_signatures: [] };
    const noSignatureCard = renderEndpointCard(noSignatureEndpoint);
    expect(decodeHtml(noSignatureCard.html)).toContain("暂无处理函数签名");
    expect(noSignatureCard.html).not.toContain("contract-flow-kv");
    expect(noSignatureCard.html).not.toContain("contract-handler-block");

    // 悬空 + 废弃：真实异常标识可见；只有悬空 calls_endpoint 边是告警红。
    const danglingEndpoint: ContractEndpointCard = {
      ...rawEndpoint,
      health: "dangling_client",
      deprecated: true,
      signals: { ...rawEndpoint.signals, dangling_client: true },
      handler_signatures: [],
      flow: {
        nodes: [prodCallerNode, endpointNode],
        edges: [{
          src: prodCallerNode.id,
          dst: endpointNode.id,
          relation: "calls_endpoint",
          confidence: "EXTRACTED",
          file: "web/src/client.ts",
          line: 18,
          effect: null,
          modality: null,
          call_count: 1,
          occurrences: [{ file: "web/src/client.ts", line: 18 }],
          contract_role: null,
        }],
      },
    };
    const danglingCard = renderEndpointCard(danglingEndpoint);
    expect(danglingCard.html).toContain("contract-flow-node role-endpoint is-dangling is-deprecated");
    expect(danglingCard.html).toContain("contract-endpoint-alert-badge tone-danger");
    expect(decodeHtml(danglingCard.html)).toContain("悬空");
    expect(decodeHtml(danglingCard.html)).toContain("已废弃");
    const danglingEdge = danglingCard.stage.edges.find((edge) => edge.source === prodCallerNode.id)!;
    expect((danglingEdge as unknown as { style?: { stroke?: string } }).style?.stroke).toBe("var(--sem-risk)");
    expect(danglingEdge.className).toContain("is-dangling");
  });

  it("L3 主卡结构化端口：裸 &Query 作为参数带下划线并显示 Query 卡；VizSnapshot 不在 inputs；Json<CreateSnapshotReq> 保留 binding/source/dto 链接；请求边按 dto_id 显示 binding", () => {
    const endpointId = "endpoint:http:POST:/api/snapshots";
    const routeFile = "src/routes/snapshots.rs";
    const handlerId = `${routeFile}::create_snapshot`;
    const queryDtoId = "src/dto/snapshots.rs::Query";
    const createDtoId = "src/dto/snapshots.rs::CreateSnapshotReq";
    const vizDtoId = "src/bridge.rs::VizSnapshot";
    const respDtoId = "src/dto/snapshots.rs::SnapshotResp";
    const group = makeGroup("group-structured", routeFile, routeFile);
    const node = (
      id: string,
      label: string,
      role: ContractFlowRole,
      kind: ContractFlowNode["kind"],
      line: number,
      signature: string | null = null,
    ): ContractFlowNode => ({ id, label, role, kind, file: routeFile, line, signature, is_test: false });
    const nodes: ContractFlowNode[] = [
      node(endpointId, "POST /api/snapshots", "endpoint", "api_endpoint", 10, "create_snapshot - Create snapshot"),
      node(handlerId, "create_snapshot", "handler", "function", 20),
      node(queryDtoId, "Query", "dto", "struct", 30, "limit: Option<u32>"),
      node(createDtoId, "CreateSnapshotReq", "dto", "struct", 31, "name: String"),
      node(vizDtoId, "VizSnapshot", "dto", "struct", 40, null),
      node(respDtoId, "SnapshotResp", "dto", "struct", 32, "id: u64"),
    ];
    const edge = (
      src: string,
      dst: string,
      relation: ContractFlowEdge["relation"],
      contract_role: ContractFlowEdge["contract_role"],
      line: number,
    ): ContractFlowEdge => ({
      src,
      dst,
      relation,
      confidence: "EXTRACTED",
      file: routeFile,
      line,
      effect: null,
      modality: null,
      call_count: 1,
      occurrences: [{ file: routeFile, line }],
      contract_role,
    });
    const signature = "pub async fn create_snapshot(State(state): State<AppState>, snapshot: &VizSnapshot, query: &Query, Json(payload): Json<CreateSnapshotReq>) -> Result<Json<SnapshotResp>, AppError>";
    const card: ContractEndpointCard = {
      id: endpointId,
      protocol: "http",
      method: "POST",
      path: "/api/snapshots",
      label: "POST /api/snapshots",
      health: "connected",
      file: routeFile,
      line: 10,
      signature: "create_snapshot - Create snapshot",
      caller_count: 0,
      handler_count: 1,
      domain_id: null,
      handler_signatures: [signature],
      handler_ports: [{
        signature,
        handler_name: "create_snapshot",
        structured: true,
        inputs: [
          { binding: "query", source: "param", type_text: "&Query", raw_type: "&Query", dto_id: queryDtoId },
          { binding: "payload", source: "json", type_text: "CreateSnapshotReq", raw_type: "Json<CreateSnapshotReq>", dto_id: createDtoId },
        ],
        outputs: [
          { binding: null, source: "json", type_text: "SnapshotResp", raw_type: "Json<SnapshotResp>", dto_id: respDtoId },
        ],
        errors: [],
      }],
      referenced_types: [
        { id: queryDtoId, label: "Query", kind: "struct", file: routeFile, line: 30, role: "request", summary: "limit: Option<u32>" },
        { id: createDtoId, label: "CreateSnapshotReq", kind: "struct", file: routeFile, line: 31, role: "request", summary: "name: String" },
        { id: respDtoId, label: "SnapshotResp", kind: "struct", file: routeFile, line: 32, role: "response", summary: "id: u64" },
      ],
      test_caller_count: 0,
      effects: { reads_tables: [], writes_tables: [], emits_events: [], external_calls: [], is_pure_utility: false },
      signals: {
        dangling_client: false,
        zero_in_repo_callers: true,
        zero_test_refs: true,
        no_downstream_effects: true,
        read_method_has_write_effect: null,
        cross_domain_drift: [],
        similar_endpoints: [],
      },
      deprecated: false,
      doc: null,
      group_ids: [group.id],
      flow: {
        nodes,
        edges: [
          edge(endpointId, handlerId, "handled_by", null, 11),
          edge(endpointId, queryDtoId, "references", "request", 20),
          edge(endpointId, createDtoId, "references", "request", 21),
          edge(endpointId, respDtoId, "references", "response", 22),
        ],
      },
    };
    harness.data = {
      ...dataFixture.projection,
      groups: [group],
      endpoints: [card],
      total_count: 1,
      summary: { total_endpoints: 1, connected_count: 0, dangling_client_count: 0, orphan_server_count: 1 },
    };
    renderView(recipe({ contractDisplay: "endpoint", contractGroup: group.id, contractEndpoint: endpointId }));
    const stage = harness.stageProps!;
    const renderCard = stage.nodeTypes!.contractFlowNode!;
    const stageNode = (id: string) => stage.nodes.find((item) => item.id === id)!;
    const cardHtml = (id: string) => renderToStaticMarkup(
      <GraphDirectionContext.Provider value="RIGHT">
        <ReactFlowProvider>{renderCard({ data: stageNode(id).data, selected: false })}</ReactFlowProvider>
      </GraphDirectionContext.Provider>,
    );
    const decode = (fragment: string) => fragment
      .replace(/<[^>]+>/g, "")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&amp;/g, "&")
      .replace(/&quot;/g, '"')
      .replace(/&#x27;/g, "'");
    const mainHtml = cardHtml(endpointId);
    const mainText = decode(mainHtml);
    const requestPorts = [
      ...mainHtml.matchAll(/<li class="contract-io-port[^"]*is-request[^"]*"[^>]*>([\s\S]*?)<\/li>/g),
    ].map((match) => ({ html: match[0], text: decode(match[1]!) }));
    expect(requestPorts).toHaveLength(2);

    // 裸 &Query：作为参数原样直显（不剥成壳名、不当注入过滤），param source 映射「参数」徽标，dto_id 决定下划线/链接，并显示 Query DTO 卡。
    expect(requestPorts[0]!.html).toContain("extractor-param");
    expect(requestPorts[0]!.html).toContain('data-extractor="param"');
    expect(requestPorts[0]!.html).toContain('data-binding="query"');
    expect(requestPorts[0]!.html).toContain("has-dto-link");
    expect(requestPorts[0]!.html).toContain('data-linked-dto="Query"');
    expect(requestPorts[0]!.html).toContain(">参数<");
    expect(requestPorts[0]!.text).toContain("&Query");
    expect(requestPorts[0]!.text).not.toContain("Query<");
    const queryCard = cardHtml(queryDtoId);
    expect(decode(queryCard)).toContain("Query");
    expect(decode(queryCard)).toContain("入参结构");

    // 显式 Json<CreateSnapshotReq>：binding、JSON 徽标、裸类型直显、dto_id 链接 CreateSnapshotReq。
    expect(requestPorts[1]!.html).toContain("extractor-json");
    expect(requestPorts[1]!.html).toContain('data-extractor="json"');
    expect(requestPorts[1]!.html).toContain('data-binding="payload"');
    expect(requestPorts[1]!.html).toContain("has-dto-link");
    expect(requestPorts[1]!.html).toContain('data-linked-dto="CreateSnapshotReq"');
    expect(requestPorts[1]!.html).toContain(">JSON<");
    expect(requestPorts[1]!.text).toContain("payload");
    expect(requestPorts[1]!.text).toContain("CreateSnapshotReq");
    expect(requestPorts[1]!.html).toContain('title="Json&lt;CreateSnapshotReq&gt;"');

    // VizSnapshot 是后端排除的内部上下文：不在 inputs、不在主卡 DOM（连签名原文也不漏出）。
    expect(mainText).not.toContain("VizSnapshot");
    expect(mainText).not.toContain("State");
    expect(mainText).not.toContain("AppState");
    expect(mainText).not.toContain("无入参");
    expect(stage.edges.some((edge) => edge.source === vizDtoId || edge.target === vizDtoId)).toBe(false);

    // 请求语义边展示方向 dto → 主卡，binding 只按 dto_id 与 inputs 精确匹配。
    const queryEdge = stage.edges.find((edge) => edge.source === queryDtoId)!;
    const createEdge = stage.edges.find((edge) => edge.source === createDtoId)!;
    expect(queryEdge.target).toBe(endpointId);
    expect(createEdge.target).toBe(endpointId);
    expect((queryEdge as unknown as { label?: string }).label).toBe("入参 · query");
    expect((createEdge as unknown as { label?: string }).label).toBe("入参 · payload");
    const responseEdge = stage.edges.find((edge) => edge.target === respDtoId)!;
    expect((responseEdge as unknown as { label?: string }).label).toBe("返回 · SnapshotResp");
  });

  it("L3 单处理方真实 Halo posts：独立保留 list_posts 节点（主卡无 handler 名称/位置/INJECT/叠词），入参边反向仍标真实绑定，handler 下游/证据/点击精确；13 节点显示 MiniMap", () => {
    const card = haloPostsEndpoint;
    const groupId = card.group_ids![0]!;
    harness.data = {
      ...dataFixture.projection,
      groups: [{ ...dataFixture.ordersGroup, id: groupId }],
      endpoints: [card],
      total_count: 1,
      summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
    };
    const onNode = vi.fn();
    const onEdge = vi.fn();
    renderView(recipe({
      contractDisplay: "endpoint",
      contractGroup: groupId,
      contractEndpoint: card.id,
    }), { onNode, onEdge });
    const stage = harness.stageProps!;
    const displayNodes = card.flow.nodes;
    const rawHandler = card.flow.nodes.find((node) => node.role === "handler")!;
    expect(stage.nodes).toHaveLength(13);
    expect(new Set(stage.nodes.map((node) => node.id))).toEqual(new Set(displayNodes.map((node) => node.id)));
    expect(stage.nodes.some((node) => node.id === rawHandler.id)).toBe(true);
    expect(stage.nodes.filter((node) => flowNodeOf(node).role === "handler")).toHaveLength(1);
    expect(stage.edges).toHaveLength(12);
    // display 13 节点（含独立 handler）> 12：L3 向 GraphStage 传 miniMap=true。
    expect(stage.miniMap).toBe(true);
    expect(stage.fitMinZoom).toBe(0.3);
    expect(stage.minZoom).toBe(0.3);

    const renderCard = stage.nodeTypes!.contractFlowNode!;
    const stageNode = (id: string) => stage.nodes.find((node) => node.id === id)!;
    const cardHtml = (id: string, selected = false) => renderToStaticMarkup(
      <GraphDirectionContext.Provider value="RIGHT">
        <ReactFlowProvider>{renderCard({ data: stageNode(id).data, selected })}</ReactFlowProvider>
      </GraphDirectionContext.Provider>,
    );
    const decode = (fragment: string) => fragment
      .replace(/<[^>]+>/g, "")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&amp;/g, "&")
      .replace(/&quot;/g, '"')
      .replace(/&#x27;/g, "'");
    const runtimeEdge = (edge: StageEdge) => edge as unknown as {
      label?: string;
      style?: { stroke?: string; strokeDasharray?: string };
    };
    const requestPorts = (fragment: string) => [
      ...fragment.matchAll(/<li class="contract-io-port[^"]*is-request[^"]*"[^>]*>([\s\S]*?)<\/li>/g),
    ].map((match) => ({ html: match[0], text: decode(match[1]!) }));

    // 主卡：接口契约 + GET 路径 + 入参/返回/错误端口；不再印不可点击的处理函数名与定义位置。
    const endpointCard = cardHtml(card.id);
    const endpointText = decode(endpointCard);
    expect(endpointText).toContain("接口契约");
    expect(endpointText).toContain("/apis/console/posts");
    expect(endpointText).not.toContain("处理函数");
    expect(endpointText).not.toContain("list_posts");
    expect(endpointCard).not.toContain("contract-handler-location");
    expect(endpointCard).not.toContain("contract-handler-head");
    expect(endpointCard).not.toContain(`title="${rawHandler.file}:${rawHandler.line}"`);
    expect(endpointText).not.toContain("halo-app/…/posts.rs:127");
    // 主卡无英文叠词、无 INJECT/框架注入占位、无客户端英文端口代码。
    for (const noise of ["HTTP CONTRACT", "CLIENT INPUT", "RAW SIGNATURE", "INJECT", "服务端注入", "AppState", "State(state)", "contract-io-ports is-injected", "eyebrow-en", "contract-io-hint", ">PARAM<", ">PATH<", ">QUERY<", ">HEADER<"]) {
      expect(endpointCard, `主卡不应包含 ${noise}`).not.toContain(noise);
    }
    expect(endpointText).not.toContain("State");

    // 独立处理方节点：可读角色/名称/真实定义位置，可点击进入 handler 源码。
    const handlerCard = cardHtml(rawHandler.id);
    const handlerText = decode(handlerCard);
    expect(handlerText).toContain("处理方");
    expect(handlerText).toContain("list_posts");
    expect(handlerText).toContain("halo-app/…/posts.rs:127");
    expect(handlerCard).toContain(`title="${shortPath(rawHandler.file, 26)}:${rawHandler.line}"`);
    // 客户端端口：真实绑定 user: AuthUser（参数）与 Query(filter): Query<PostFilter>（查询），中文 extractor 徽标。
    const ports = requestPorts(endpointCard);
    expect(ports).toHaveLength(2);
    expect(ports[0]!.text).toContain("参数");
    expect(ports[0]!.text).toContain("user");
    expect(ports[0]!.text).toContain("AuthUser");
    expect(ports[0]!.html).toContain('data-binding="user"');
    expect(ports[0]!.text).not.toContain("State");
    expect(ports[1]!.text).toContain("查询");
    expect(ports[1]!.text).toContain("filter");
    expect(ports[1]!.text).toContain("PostFilter");
    expect(ports[1]!.html).toContain('data-binding="filter"');
    expect(ports[1]!.html).toContain('data-linked-dto="PostFilter"');
    // 返回 transport JSON 保留为格式语义；错误端口暖色不红。
    expect(endpointCard).toContain('data-transport="json"');
    expect(decode(endpointCard)).toContain("返回");
    expect(decode(endpointCard)).toContain("Post");
    expect(decode(endpointCard)).toContain("AppError");
    expect(endpointCard).not.toContain("tone-danger");

    // DTO 角色只显示简洁中文：入参结构 / 返回结构 / 错误类型；不再有英文角色代码。
    const dtoCard = (label: string) => {
      const node = displayNodes.find((candidate) => candidate.label === label)!;
      return cardHtml(node.id);
    };
    const authCard = dtoCard("AuthUser");
    expect(decode(authCard)).toContain("入参结构");
    expect(authCard).not.toContain("contract-dto-role-code");
    expect(decode(authCard)).not.toContain("REQUEST");
    const filterCard = dtoCard("PostFilter");
    expect(decode(filterCard)).toContain("入参结构");
    expect(decode(filterCard)).toContain("结构体");
    expect(filterCard).not.toContain("contract-dto-role-code");
    const postCard = dtoCard("Post");
    expect(decode(postCard)).toContain("返回结构");
    expect(postCard).not.toContain("contract-dto-role-code");
    expect(decode(postCard)).not.toContain("RESPONSE");
    const appErrorCard = dtoCard("AppError");
    expect(decode(appErrorCard)).toContain("错误类型");
    expect(appErrorCard).not.toContain("contract-dto-role-code");
    expect(decode(appErrorCard)).not.toContain("ERROR");
    const metadataCard = dtoCard("Metadata");
    expect(decode(metadataCard)).toContain("返回结构");
    expect(decode(metadataCard)).toContain("嵌套");
    expect(decode(metadataCard)).not.toContain("RESPONSE");
    expect(decode(metadataCard)).toContain("name");
    expect(decode(metadataCard)).not.toContain("RAW SIGNATURE");

    // 真实语义边：入参 DTO 反向 dto → 主卡且保留绑定名；response/error/has_field/调用保持真实方向与标签。
    const authId = displayNodes.find((node) => node.label === "AuthUser")!.id;
    const filterId = displayNodes.find((node) => node.label === "PostFilter")!.id;
    const postId = displayNodes.find((node) => node.label === "Post")!.id;
    const appErrorId = displayNodes.find((node) => node.label === "AppError")!.id;
    const metadataId = displayNodes.find((node) => node.label === "Metadata")!.id;
    const authEdge = stage.edges.find((edge) => edge.source === authId)!;
    expect(authEdge).toMatchObject({ target: card.id });
    expect(runtimeEdge(authEdge).label).toBe("入参 · user");
    expect(authEdge.data?.labelClass).toContain("role-edge-request");
    const filterEdge = stage.edges.find((edge) => edge.source === filterId)!;
    expect(filterEdge).toMatchObject({ target: card.id });
    expect(runtimeEdge(filterEdge).label).toBe("入参 · filter");
    const responseEdge = stage.edges.find((edge) => edge.source === card.id && edge.target === postId)!;
    expect(runtimeEdge(responseEdge).label).toBe("返回 · Post");
    const errorEdge = stage.edges.find((edge) => edge.source === card.id && edge.target === appErrorId)!;
    expect(runtimeEdge(errorEdge).label).toBe("错误 · AppError");
    expect(runtimeEdge(errorEdge).style?.stroke).toBe("var(--sem-fn)");
    expect(runtimeEdge(errorEdge).style?.stroke).not.toBe("var(--sem-risk)");
    const hasFieldEdge = stage.edges.find((edge) => edge.target === metadataId)!;
    expect(runtimeEdge(hasFieldEdge).label).toBe("字段 · metadata");
    expect(hasFieldEdge.source).toBe(postId);
    expect(hasFieldEdge.className).toContain("is-has-field");
    const serviceNode = displayNodes.find((node) => node.role === "service")!;
    const serviceEdges = stage.edges.filter((edge) => edge.target === serviceNode.id);
    expect(serviceEdges).toHaveLength(1);
    expect(serviceEdges[0]!.source).toBe(rawHandler.id);
    expect(runtimeEdge(serviceEdges[0]!).label).toBe("调用");
    const handledByEdge = stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.relation === "handled_by")!;
    expect(handledByEdge).toMatchObject({ source: card.id, target: rawHandler.id });
    expect(runtimeEdge(handledByEdge).label).toBe("处理");
    expect(stage.edges.some((edge) => edge.source === card.id && edge.target === serviceNode.id)).toBe(false);
    for (const edge of stage.edges) expect(runtimeEdge(edge).style?.stroke).not.toBe("var(--sem-risk)");

    // 点击入参边证据：标题使用展示方向 + 真实绑定名，行号仍为原始 handler 引用行 127。
    stage.onEdgeClick(filterEdge);
    expect(onEdge).toHaveBeenCalledTimes(1);
    const [filterTitle, filterLinks] = onEdge.mock.calls[0] as [string, PathEdge[]];
    expect(filterTitle).toBe("入参 · filter · PostFilter → GET /apis/console/posts");
    expect(filterLinks).toHaveLength(1);
    expect(filterLinks[0]).toMatchObject({
      src: filterId,
      dst: card.id,
      relation: "references",
      confidence: "EXTRACTED",
      file: rawHandler.file,
      line: 127,
    });
    onEdge.mockClear();
    stage.onEdgeClick(serviceEdges[0]!);
    const [serviceTitle, serviceLinks] = onEdge.mock.calls[0] as [string, PathEdge[]];
    expect(serviceTitle).toBe("调用 · list_posts → require_admin");
    expect(serviceLinks).toEqual([expect.objectContaining({
      src: rawHandler.id,
      dst: serviceNode.id,
      relation: "calls",
      file: "crates/halo-app/src/routes/console/posts.rs",
      line: 132,
    })]);

    // 主卡点击仍进入接口档案；DTO / 独立处理方卡点击精确到自身 file:line（含嵌套子 DTO）。
    stage.onNodeClick(stageNode(card.id));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: card.id, kind: "api_endpoint", file: card.file, line: card.line });
    stage.onNodeClick(stageNode(filterId));
    const filterNode = displayNodes.find((node) => node.id === filterId)!;
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: filterId, label: "PostFilter", kind: "struct", file: filterNode.file, line: filterNode.line });
    const postPhaseId = displayNodes.find((node) => node.label === "PostPhase")!.id;
    const postPhase = displayNodes.find((node) => node.id === postPhaseId)!;
    stage.onNodeClick(stageNode(postPhaseId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: postPhaseId, kind: "enum", file: postPhase.file, line: postPhase.line });
    expect(postPhase.line).toBeGreaterThan(0);
    stage.onNodeClick(stageNode(rawHandler.id));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({
      id: rawHandler.id,
      label: "list_posts",
      kind: "function",
      file: rawHandler.file,
      line: rawHandler.line,
    });
  });


  it("L3 单处理方 upload_attachment：独立 handler 节点可点击，主卡无名称/位置/State/叠词；Multipart 徽标用中文「文件」", () => {
    const attachmentFile = "crates/halo-app/src/routes/console/attachments.rs";
    const attachmentHandlerId = `${attachmentFile}::upload_attachment`;
    const uploadId = "endpoint:http:POST:/apis/console/attachments/upload";
    const authId = "crates/halo-app/src/auth.rs::AuthUser";
    const queryId = `${attachmentFile}::UploadQuery`;
    const appErrorId = "crates/halo-app/src/error.rs::AppError";
    const valueId = "crates/halo-app/src/lib.rs::Value";
    const endpointNode: ContractFlowNode = {
      id: uploadId,
      label: "POST /apis/console/attachments/upload",
      kind: "api_endpoint",
      role: "endpoint",
      file: attachmentFile,
      line: 121,
      signature: null,
      is_test: false,
    };
    const handlerNode: ContractFlowNode = {
      id: attachmentHandlerId,
      label: "upload_attachment",
      kind: "function",
      role: "handler",
      file: attachmentFile,
      line: 125,
      signature: "pub async fn upload_attachment(State(state): State<AppState>, user: AuthUser, Query(query): Query<UploadQuery>, mut multipart: Multipart) -> Result<Json<Value>, AppError>",
      is_test: false,
    };
    const dtoNodes: ContractFlowNode[] = [
      { id: authId, label: "AuthUser", kind: "struct", role: "dto", file: "crates/halo-app/src/auth.rs", line: 19, signature: "id: String, username: String, role: Role", is_test: false },
      { id: queryId, label: "UploadQuery", kind: "struct", role: "dto", file: attachmentFile, line: 20, signature: "path: Option<String>", is_test: false },
      { id: appErrorId, label: "AppError", kind: "struct", role: "dto", file: "crates/halo-app/src/error.rs", line: 9, signature: "status: StatusCode, message: String", is_test: false },
      { id: valueId, label: "Value", kind: "enum", role: "dto", file: "crates/halo-app/src/lib.rs", line: 5, signature: "Null, Bool(bool), String(String)", is_test: false },
    ];
    const edge = (src: string, dst: string, relation: ContractFlowEdge["relation"], contract_role: ContractFlowEdge["contract_role"], line: number): ContractFlowEdge => ({
      src, dst, relation, confidence: "EXTRACTED", file: attachmentFile, line, effect: null, modality: null, call_count: 1,
      occurrences: [{ file: attachmentFile, line }], contract_role,
    });
    const uploadCard: ContractEndpointCard = {
      ...haloPostsEndpoint,
      id: uploadId,
      method: "POST",
      path: "/apis/console/attachments/upload",
      label: "POST /apis/console/attachments/upload",
      file: attachmentFile,
      line: 121,
      handler_signatures: ["pub async fn upload_attachment( State(state): State<AppState>, user: AuthUser, Query(query): Query<UploadQuery>, mut multipart: Multipart, ) -> Result<Json<Value>, AppError>"],
      handler_ports: [{
        signature: "pub async fn upload_attachment( State(state): State<AppState>, user: AuthUser, Query(query): Query<UploadQuery>, mut multipart: Multipart, ) -> Result<Json<Value>, AppError>",
        handler_name: "upload_attachment",
        structured: true,
        inputs: [
          { binding: "user", source: "param", type_text: "AuthUser", raw_type: "AuthUser", dto_id: authId },
          { binding: "query", source: "query", type_text: "UploadQuery", raw_type: "Query<UploadQuery>", dto_id: queryId },
          { binding: "multipart", source: "multipart", type_text: "Multipart", raw_type: "Multipart", dto_id: null },
        ],
        outputs: [
          { binding: null, source: "json", type_text: "Value", raw_type: "Json<Value>", dto_id: valueId },
        ],
        errors: [
          { binding: null, source: "error", type_text: "AppError", raw_type: "AppError", dto_id: appErrorId },
        ],
      }],
      referenced_types: [
        { id: authId, label: "AuthUser", kind: "struct", file: "crates/halo-app/src/auth.rs", line: 19, role: "request", summary: "id: String" },
        { id: queryId, label: "UploadQuery", kind: "struct", file: attachmentFile, line: 20, role: "request", summary: "path: Option<String>" },
        { id: valueId, label: "Value", kind: "enum", file: "crates/halo-app/src/lib.rs", line: 5, role: "response", summary: null },
        { id: appErrorId, label: "AppError", kind: "struct", file: "crates/halo-app/src/error.rs", line: 9, role: "error", summary: "status: StatusCode" },
      ],
      flow: {
        nodes: [endpointNode, handlerNode, ...dtoNodes],
        edges: [
          edge(uploadId, attachmentHandlerId, "handled_by", null, 121),
          edge(uploadId, authId, "references", "request", 125),
          edge(uploadId, queryId, "references", "request", 125),
          edge(uploadId, valueId, "references", "response", 125),
          edge(uploadId, appErrorId, "references", "error", 125),
        ],
      },
    };
    const groupId = uploadCard.group_ids![0]!;
    harness.data = {
      ...dataFixture.projection,
      groups: [{ ...dataFixture.ordersGroup, id: groupId }],
      endpoints: [uploadCard],
      total_count: 1,
      summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
    };
    const onNode = vi.fn();
    const onEdge = vi.fn();
    renderView(recipe({ contractDisplay: "endpoint", contractGroup: groupId, contractEndpoint: uploadId }), { onNode, onEdge });
    const stage = harness.stageProps!;
    // 6 个真实节点全部保留：主卡 + 独立 handler + 4 个 DTO；≤12 关闭 MiniMap。
    expect(stage.nodes).toHaveLength(6);
    expect(stage.nodes.map((node) => node.id)).toEqual(expect.arrayContaining([uploadId, attachmentHandlerId, authId, queryId, appErrorId, valueId]));
    expect(stage.nodes.filter((node) => flowNodeOf(node).role === "handler")).toHaveLength(1);
    expect(stage.edges).toHaveLength(5);
    expect(stage.miniMap).toBe(false);
    expect(stage.edges.find((edge) => (edge.data?.flowEdge as ContractFlowEdge | undefined)?.relation === "handled_by"))
      .toMatchObject({ source: uploadId, target: attachmentHandlerId });
    // 入参 DTO 边展示反转为 DTO → 主卡；response/error 仍为主卡 → DTO。
    expect(stage.edges.find((edge) => edge.data && (edge.data.flowEdge as ContractFlowEdge).contract_role === "request" && edge.source === authId))
      .toMatchObject({ target: uploadId });
    expect(stage.edges.find((edge) => edge.data && (edge.data.flowEdge as ContractFlowEdge).contract_role === "request" && edge.source === queryId))
      .toMatchObject({ target: uploadId });
    expect(stage.edges.find((edge) => edge.data && (edge.data.flowEdge as ContractFlowEdge).contract_role === "response"))
      .toMatchObject({ source: uploadId, target: valueId });
    expect(stage.edges.find((edge) => edge.data && (edge.data.flowEdge as ContractFlowEdge).contract_role === "error"))
      .toMatchObject({ source: uploadId, target: appErrorId });

    const renderCard = stage.nodeTypes!.contractFlowNode!;
    const stageNode = (id: string) => stage.nodes.find((node) => node.id === id)!;
    const cardHtml = (id: string, selected = false) => renderToStaticMarkup(
      <GraphDirectionContext.Provider value="RIGHT">
        <ReactFlowProvider>{renderCard({ data: stageNode(id).data, selected })}</ReactFlowProvider>
      </GraphDirectionContext.Provider>,
    );
    const decode = (fragment: string) => fragment
      .replace(/<[^>]+>/g, "")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&amp;/g, "&")
      .replace(/&quot;/g, '"')
      .replace(/&#x27;/g, "'");

    const cardHtmlMain = cardHtml(uploadId);
    const text = decode(cardHtmlMain);
    expect(text).toContain("接口契约");
    expect(text).not.toContain("处理函数");
    expect(text).not.toContain("upload_attachment");
    expect(text).not.toContain("halo-app/…/attachments.rs:125");
    expect(cardHtmlMain).not.toContain(`title="${attachmentFile}:125"`);
    expect(cardHtmlMain).not.toContain("contract-handler-location");
    expect(cardHtmlMain).not.toContain("contract-handler-head");
    expect(cardHtmlMain).not.toContain("State(state)");
    expect(cardHtmlMain).not.toContain("AppState");
    expect(cardHtmlMain).not.toContain("INJECT");
    expect(cardHtmlMain).not.toContain("MULTIPART");
    expect(cardHtmlMain).not.toContain(">PARAM<");
    expect(cardHtmlMain).not.toContain(">QUERY<");
    expect(text).not.toContain("HTTP CONTRACT");
    expect(text).not.toContain("CLIENT INPUT");
    expect(text).not.toContain("RAW SIGNATURE");
    expect(text).toContain("参数");
    expect(text).toContain("查询");
    expect(text).toContain("文件");
    expect(text).toContain("user");
    expect(text).toContain("query");
    expect(text).toContain("multipart");
    expect(text).toContain("Multipart");
    expect(text).toContain("返回");
    expect(text).toContain("错误");

    // 独立处理方卡：显示角色/名称/真实定义位置，并可直接点击查看 handler 源码。
    const handlerHtml = cardHtml(attachmentHandlerId);
    const handlerText = decode(handlerHtml);
    expect(handlerText).toContain("处理方");
    expect(handlerText).toContain("upload_attachment");
    expect(handlerText).toContain("halo-app/…/attachments.rs:125");
    expect(handlerHtml).toContain(`title="${shortPath(attachmentFile, 26)}:125"`);
    stage.onNodeClick(stageNode(attachmentHandlerId));
    expect(onNode).toHaveBeenCalledWith(expect.objectContaining({
      id: attachmentHandlerId,
      label: "upload_attachment",
      kind: "function",
      file: attachmentFile,
      line: 125,
    }));
    stage.onNodeClick(stageNode(uploadId));
    expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: uploadId, kind: "api_endpoint", file: attachmentFile, line: 121 });
  });

  it("L3 MiniMap 门槛只看展示节点数 > 12：posts 13 节点（含独立处理方）显示；加节点 14 仍显示；恰好 12（含处理方）关闭", () => {
    const base = haloPostsEndpoint;
    const groupId = base.group_ids![0]!;
    const extraDto: ContractFlowNode = {
      id: "crates/halo-model/src/extensions/content.rs::PostAudit",
      label: "PostAudit",
      kind: "struct",
      role: "dto",
      file: "crates/halo-model/src/extensions/content.rs",
      line: 130,
      signature: "actor: String, at: String",
      is_test: false,
    };
    const many: ContractEndpointCard = {
      ...base,
      flow: {
        nodes: [...base.flow.nodes, extraDto],
        edges: [
          ...base.flow.edges,
          ...(base.flow.nodes.find((node) => node.role === "endpoint")
            ? [{
              src: base.id,
              dst: extraDto.id,
              relation: "references" as const,
              confidence: "EXTRACTED" as const,
              file: base.file,
              line: base.line,
              effect: null,
              modality: null,
              call_count: 1,
              occurrences: [{ file: base.file, line: base.line }],
              contract_role: "reference" as const,
            }]
            : []),
        ],
      },
    };
    harness.data = {
      ...dataFixture.projection,
      groups: [{ ...dataFixture.ordersGroup, id: groupId }],
      endpoints: [many],
      total_count: 1,
      summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
    };
    renderView(recipe({ contractDisplay: "endpoint", contractGroup: groupId, contractEndpoint: many.id }));
    const manyStage = harness.stageProps!;
    expect(manyStage.nodes).toHaveLength(14); // 原始 14 节点（含单 handler）全部保留
    expect(manyStage.nodes.filter((node) => flowNodeOf(node).role === "handler")).toHaveLength(1);
    expect(manyStage.miniMap).toBe(true);

    // 真实 Halo posts：13 个展示节点（含独立处理方）> 12 → 显示 MiniMap。
    harness.data = { ...harness.data!, endpoints: [base] };
    renderView(recipe({ contractDisplay: "endpoint", contractGroup: groupId, contractEndpoint: base.id }));
    expect(harness.stageProps!.nodes).toHaveLength(13);
    expect(harness.stageProps!.nodes.filter((node) => flowNodeOf(node).role === "handler")).toHaveLength(1);
    expect(harness.stageProps!.miniMap).toBe(true);

    // 恰好 12 个展示节点（含独立处理方）：移除一个真实叶子 DTO 及其边 → 12 ≤ 12，关闭 MiniMap。
    const leafDto = base.flow.nodes.find((node) => node.label === "VisibleEnum")!;
    const exactTwelve: ContractEndpointCard = {
      ...base,
      flow: {
        nodes: base.flow.nodes.filter((node) => node.id !== leafDto.id),
        edges: base.flow.edges.filter((edge) => edge.src !== leafDto.id && edge.dst !== leafDto.id),
      },
    };
    harness.data = { ...harness.data!, endpoints: [exactTwelve] };
    renderView(recipe({ contractDisplay: "endpoint", contractGroup: groupId, contractEndpoint: exactTwelve.id }));
    expect(harness.stageProps!.nodes).toHaveLength(12);
    expect(harness.stageProps!.nodes.filter((node) => flowNodeOf(node).role === "handler")).toHaveLength(1);
    expect(harness.stageProps!.miniMap).toBe(false);
  });
})

function decodeHtml(fragment: string): string {
  return fragment
    .replace(/<[^>]+>/g, "")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"')
    .replace(/&#x27;/g, "'");
}
