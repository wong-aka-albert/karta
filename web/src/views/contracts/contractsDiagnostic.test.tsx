import { readFileSync } from "node:fs";
import { Children, isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractGroupCard,
  ContractLocalFlow,
  ContractPartyNode,
  ContractsView,
} from "../../api/types";
import { extractElkLayout } from "../../layout/routes";
import { inspectorFromEndpoint } from "../../shared/contractsShared";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import {
  CONTRACT_FLOW_LAYOUT_OPTIONS,
  CONTRACT_ROW_SINGLE_CLICK_DELAY_MS,
  ContractDossierPanel,
  ContractEndpointDossier,
  ContractGroupDossier,
  ContractOverviewDossier,
  ContractsOutline,
  commonRoutePrefix,
  contractGroupContextLabel,
  commonUrlPrefix,
  compactEndpointPath,
  contractCallerEvidence,
  contractEndpointSummary,
  contractEventIdForResource,
  contractTableIdForResource,
  contractTestCallerEvidence,
  contractFlowEdgeStyle,
  contractFlowLayoutGraph,
  contractFlowLayoutOptions,
  contractGroupHasDanger,
  contractHealthTone,
  endpointBadges,
  endpointEvidenceKinds,
  endpointIsDanger,
  endpointMatchesSearch,
  firstFlowHandler,
  groupBadges,
  inspectorFromCallerEvidence,
  inspectorFromFlowNode,
  inspectorFromTestCallerEvidence,
  inspectorFromTypeRef,
  pinnedEndpointInContractGroup,
  pathEdgeFromFlowEdge,
  recipeForContractEvent,
  recipeForContractFlow,
  recipeForContractTable,
  recipeWithContractGroupBy,
  recipeWithContractSearch,
  recipeWithContractSignal,
  readContractSignalInventory,
  stableContractSignalOptions,
  resolveSelectedEndpoint,
  shortSymbolLabel,
  visibleContractEndpoints,
} from "./contractsDiagnostic";
import {
  recipeForContractEndpoint,
  recipeForContractGroup,
  recipeForContractOverview,
  type ContractOverviewModel,
} from "./contractsTopology";
import { buildContractGroupGraph } from "./contractsGroupGraph";

const outlineHookHarness = vi.hoisted(() => {
  const slots: unknown[] = [];
  let pendingEffects: Array<() => unknown> = [];
  let cursor = 0;
  let active = false;
  return {
    slots,
    get active() { return active; },
    setActive(value: boolean) { active = value; },
    begin() { cursor = 0; pendingEffects = []; },
    reset() { slots.length = 0; pendingEffects = []; cursor = 0; },
    slot(init: () => unknown): { index: number; value: unknown } {
      const index = cursor++;
      if (!(index in slots)) slots[index] = init();
      return { index, value: slots[index] };
    },
    setSlot(index: number, value: unknown) { slots[index] = value; },
    memo<T>(factory: () => T): T { cursor++; return factory(); },
    effect(effect: () => unknown) { cursor++; pendingEffects.push(effect); },
    flushEffects() {
      const batch = [...pendingEffects];
      pendingEffects = [];
      for (const run of batch) run();
    },
  };
});

vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  type StateHook = <S>(init: S | (() => S)) => [S, (next: S | ((prev: S) => S)) => void];
  type MemoHook = <T>(factory: () => T, deps?: readonly unknown[]) => T;
  type EffectHook = (effect: () => void | (() => void), deps?: readonly unknown[]) => void;
  type RefHook = <T>(initial: T) => { current: T };
  const realState = actual.useState as unknown as (init: unknown) => unknown;
  const realMemo = actual.useMemo as unknown as (factory: () => unknown, deps?: readonly unknown[]) => unknown;
  const realEffect = actual.useEffect as unknown as EffectHook;
  const realRef = actual.useRef as unknown as (initial: unknown) => { current: unknown };
  return {
    ...actual,
    useState: ((initial: unknown) => {
      if (!outlineHookHarness.active) return realState(initial);
      const { index, value } = outlineHookHarness.slot(() => (
        typeof initial === "function" ? (initial as () => unknown)() : initial
      ));
      const setState = (next: unknown) => {
        const current = outlineHookHarness.slots[index];
        outlineHookHarness.setSlot(
          index,
          typeof next === "function" ? (next as (prev: unknown) => unknown)(current) : next,
        );
      };
      return [value, setState];
    }) as StateHook,
    useMemo: ((factory: () => unknown, deps?: readonly unknown[]) => (
      outlineHookHarness.active ? outlineHookHarness.memo(factory) : realMemo(factory, deps)
    )) as MemoHook,
    useEffect: ((effect: () => void | (() => void), deps?: readonly unknown[]) => {
      if (outlineHookHarness.active) outlineHookHarness.effect(effect);
      else realEffect(effect, deps);
    }) as EffectHook,
    useRef: ((initial: unknown) => (
      outlineHookHarness.active
        ? outlineHookHarness.slot(() => ({ current: initial })).value
        : realRef(initial)
    )) as RefHook,
  };
});

const noop = () => {};
function groupEndpointRowCount(html: string): number {
  const listStart = html.indexOf('<ul class="contract-group-endpoint-list">');
  if (listStart < 0) return 0;
  const listEnd = html.indexOf("</ul>", listStart);
  return (html.slice(listStart, listEnd).match(/class="contract-group-endpoint-main/g) ?? []).length;
}

type L2GroupPayloadFixture = NonNullable<Parameters<typeof ContractDossierPanel>[0]["l2GroupData"]>;

function contractsRecipe(): ViewRecipe {
  return { ...defaultRecipe(), view: "contracts" };
}

function flowNode(
  partial: Partial<ContractFlowNode> & Pick<ContractFlowNode, "id" | "label" | "kind" | "role" | "file" | "line">,
): ContractFlowNode {
  return { is_test: false, ...partial };
}

function flowEdge(partial: Partial<ContractFlowEdge> & Pick<ContractFlowEdge, "src" | "dst" | "relation" | "line">): ContractFlowEdge {
  const file = partial.file;
  const line = partial.line;
  return {
    confidence: "EXTRACTED",
    effect: null,
    modality: null,
    call_count: 1,
    occurrences: file ? [{ file, line }] : [{ file: null, line }],
    contract_role: null,
    ...partial,
  };
}

const CALLER_ID = "web/src/api.ts::listOrders";
const ORDER_ENDPOINT_ID = "endpoint:http:GET:/api/orders";
const ORDER_HANDLER_ID = "src/api/orders.rs::list_orders";
const ORPHAN_ID = "endpoint:http:POST:/api/public/hook";
const DANGLING_ID = "endpoint:http:GET:/api/ghost";

const orderCaller: ContractPartyNode = {
  side: "client",
  container_id: "container:web",
  id: CALLER_ID,
  label: "listOrders",
  kind: "function",
  file: "web/src/api.ts",
  line: 8,
  signature: "fn listOrders()",
};

const orderHandler: ContractPartyNode = {
  side: "server",
  container_id: "container:api",
  id: ORDER_HANDLER_ID,
  label: "list_orders",
  kind: "function",
  file: "src/api/orders.rs",
  line: 11,
  signature: "fn list_orders(State(state): State<AppState>) -> Vec<Order>",
};

const orderFlowNodes: ContractFlowNode[] = [
  flowNode({ id: CALLER_ID, label: "listOrders", kind: "function", role: "caller", file: "web/src/api.ts", line: 8, signature: "fn listOrders()" }),
  flowNode({ id: ORDER_ENDPOINT_ID, label: "GET /api/orders", kind: "api_endpoint", role: "endpoint", file: "src/api/orders.rs", line: 10, signature: "listOrders - List orders" }),
  flowNode({ id: ORDER_HANDLER_ID, label: "list_orders", kind: "function", role: "handler", file: "src/api/orders.rs", line: 11, signature: "fn list_orders(State(state): State<AppState>) -> Vec<Order>" }),
  flowNode({ id: "src/services/orders.rs::OrdersService", label: "OrdersService", kind: "struct", role: "service", file: "src/services/orders.rs", line: 5 }),
  flowNode({ id: "table:orders", label: "orders", kind: "db_table", role: "table", file: "db/schema.sql", line: 3 }),
  flowNode({ id: "event:orders.created", label: "orders.created", kind: "event_channel", role: "event", file: "src/api/orders.rs", line: 16 }),
  flowNode({ id: "external:payments", label: "payments.charge", kind: "unknown", role: "external", file: "src/api/orders.rs", line: 17 }),
];

const orderFlowEdges: ContractFlowEdge[] = [
  flowEdge({ src: CALLER_ID, dst: ORDER_ENDPOINT_ID, relation: "calls_endpoint", file: "web/src/api.ts", line: 9 }),
  flowEdge({ src: ORDER_ENDPOINT_ID, dst: ORDER_HANDLER_ID, relation: "handled_by", file: "src/api/orders.rs", line: 10 }),
  flowEdge({ src: ORDER_HANDLER_ID, dst: "src/services/orders.rs::OrdersService", relation: "calls", line: 14 }),
  flowEdge({ src: ORDER_HANDLER_ID, dst: "table:orders", relation: "reads_table", line: 15, effect: "db_read", modality: "must" }),
  flowEdge({ src: ORDER_HANDLER_ID, dst: "event:orders.created", relation: "publishes_event", line: 16, effect: "event_emit", modality: "may" }),
  flowEdge({ src: ORDER_HANDLER_ID, dst: "external:payments", relation: "calls_endpoint", line: 17, effect: "external_write", modality: "must" }),
];

const ordersEndpoint: ContractEndpointCard = {
  id: ORDER_ENDPOINT_ID,
  protocol: "http",
  method: "GET",
  path: "/api/orders",
  label: "GET /api/orders",
  health: "connected",
  file: "src/api/orders.rs",
  line: 10,
  signature: "listOrders - List orders",
  caller_count: 1,
  handler_count: 1,
  domain_id: "sales",
  handler_signatures: ["fn list_orders(State(state): State<AppState>) -> Vec<Order>"],
  referenced_types: [{
    id: "src/types.rs::Order",
    label: "Order",
    kind: "struct",
    file: "src/types.rs",
    line: 4,
    role: "reference",
    summary: null,
  }],
  test_caller_count: 2,
  effects: {
    reads_tables: [{ resource: "orders", modality: "must" }],
    writes_tables: [{ resource: "orders", modality: "must" }],
    emits_events: [{ resource: "orders.created", modality: "may" }],
    external_calls: [{ resource: "payments.charge", modality: "must" }],
    is_pure_utility: false,
  },
  signals: {
    dangling_client: false,
    zero_in_repo_callers: false,
    zero_test_refs: false,
    no_downstream_effects: false,
    read_method_has_write_effect: "must",
    cross_domain_drift: [{ source_domain: "sales", target_domain: "billing", resource: "orders", relation: "writes_table" }],
    similar_endpoints: [{
      endpoint_id: "endpoint:http:GET:/api/users",
      label: "GET /api/users",
      shared_tables: ["orders"],
      shared_calls: ["src/services/orders.rs::OrdersService"],
      shared_types: ["Order"],
      jaccard_bps: 6200,
    }],
  },
  deprecated: false,
  doc: "List orders",
  group_ids: ["contract-group:domain:sales"],
  flow: { nodes: orderFlowNodes, edges: orderFlowEdges },
};

const orphanFlow: ContractLocalFlow = {
  nodes: [
    flowNode({ id: ORPHAN_ID, label: "POST /api/public/hook", kind: "api_endpoint", role: "endpoint", file: "src/api/public.rs", line: 20 }),
    flowNode({ id: "src/api/public.rs::public_hook", label: "public_hook", kind: "function", role: "handler", file: "src/api/public.rs", line: 21 }),
  ],
  edges: [flowEdge({ src: ORPHAN_ID, dst: "src/api/public.rs::public_hook", relation: "handled_by", file: "src/api/public.rs", line: 20 })],
};

const orphanEndpoint: ContractEndpointCard = {
  id: ORPHAN_ID,
  protocol: "http",
  method: "POST",
  path: "/api/public/hook",
  label: "POST /api/public/hook",
  health: "orphan_server",
  file: "src/api/public.rs",
  line: 20,
  signature: "publicHook",
  caller_count: 0,
  handler_count: 1,
  domain_id: null,
  handler_signatures: ["fn public_hook()"],
  referenced_types: [],
  test_caller_count: 0,
  effects: {
    reads_tables: [],
    writes_tables: [],
    emits_events: [],
    external_calls: [],
    is_pure_utility: true,
  },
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
  group_ids: ["contract-group:route:src/api/public.rs"],
  flow: orphanFlow,
};

const danglingFlow: ContractLocalFlow = {
  nodes: [
    flowNode({ id: "web/src/api.ts::ghostCaller", label: "ghostCaller", kind: "function", role: "caller", file: "web/src/api.ts", line: 19 }),
    flowNode({ id: DANGLING_ID, label: "GET /api/ghost", kind: "api_endpoint", role: "endpoint", file: "web/src/api.ts", line: 20 }),
  ],
  edges: [flowEdge({ src: "web/src/api.ts::ghostCaller", dst: DANGLING_ID, relation: "calls_endpoint", file: "web/src/api.ts", line: 19 })],
};

const danglingEndpoint: ContractEndpointCard = {
  id: DANGLING_ID,
  protocol: "http",
  method: "GET",
  path: "/api/ghost",
  label: "GET /api/ghost",
  health: "dangling_client",
  file: "web/src/api.ts",
  line: 20,
  signature: "ghost - missing handler",
  caller_count: 1,
  handler_count: 0,
  domain_id: null,
  handler_signatures: [],
  referenced_types: [],
  test_caller_count: 0,
  effects: {
    reads_tables: [],
    writes_tables: [],
    emits_events: [],
    external_calls: [],
    is_pure_utility: false,
  },
  signals: {
    dangling_client: true,
    zero_in_repo_callers: false,
    zero_test_refs: true,
    no_downstream_effects: true,
    read_method_has_write_effect: null,
    cross_domain_drift: [],
    similar_endpoints: [],
  },
  deprecated: false,
  doc: null,
  group_ids: ["contract-group:route:src/api/public.rs"],
  flow: danglingFlow,
};

const salesGroup: ContractGroupCard = {
  id: "contract-group:domain:sales",
  label: "sales",
  protocol: "http",
  prefix: "/api/orders",
  domain_id: "sales",
  route_files: ["src/api/orders.rs"],
  tables: ["orders"],
  signal_counts: { dangling: 0, read_write: 1, overlap: 1, cross_domain: 1, deprecated: 0 },
  summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
};

const publicGroup: ContractGroupCard = {
  id: "contract-group:route:src/api/public.rs",
  label: "src/api/public.rs",
  protocol: "http",
  prefix: "/api/public",
  domain_id: null,
  route_files: ["src/api/public.rs"],
  tables: [],
  signal_counts: { dangling: 1, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
  summary: { total_endpoints: 2, connected_count: 0, dangling_client_count: 1, orphan_server_count: 1 },
};

function diagnosticView(): ContractsView {
  return {
    summary: {
      total_endpoints: 3,
      connected_count: 1,
      dangling_client_count: 1,
      orphan_server_count: 1,
    },
    client_groups: [{ id: "container:web", label: "web", path: "web/src", endpoint_count: 2, party_count: 1 }],
    server_groups: [{ id: "container:api", label: "api", path: "src/api", endpoint_count: 2, party_count: 1 }],
    groups: [salesGroup, publicGroup],
    group_edges: [
      {
        src_container_id: "container:web",
        group_id: salesGroup.id,
        dst_container_id: null,
        call_count: 1,
        handler_count: 0,
        dangling_count: 0,
      },
      {
        src_container_id: null,
        group_id: salesGroup.id,
        dst_container_id: "container:api",
        call_count: 0,
        handler_count: 1,
        dangling_count: 0,
      },
    ],
    endpoints: [ordersEndpoint, orphanEndpoint, danglingEndpoint],
    parties: [orderCaller, orderHandler],
    edges: [
      { src: CALLER_ID, dst: ORDER_ENDPOINT_ID, relation: "calls_endpoint", confidence: "EXTRACTED", file: "web/src/api.ts", line: 9 },
      { src: ORDER_ENDPOINT_ID, dst: ORDER_HANDLER_ID, relation: "handled_by", confidence: "EXTRACTED", file: "src/api/orders.rs", line: 10 },
      { src: "web/src/api.ts::ghostCaller", dst: DANGLING_ID, relation: "calls_endpoint", confidence: "EXTRACTED", file: "web/src/api.ts", line: 19 },
    ],
    truncated: false,
    total_count: 3,
  };
}

const TREE_ROW_PATTERN = /<button[^>]*class="[^"]*contract-tree-row[^"]*"[^>]*>[\s\S]*?<\/button>/g;

function rowMarkup(html: string, pathFragment: string): string {
  const rows = html.match(TREE_ROW_PATTERN) ?? [];
  const row = rows.find((candidate) => candidate.includes(pathFragment));
  expect(row, `缺少包含路径片段 ${pathFragment} 的接口行`).toBeDefined();
  return row!;
}

interface HostNodeProps {
  children?: ReactNode;
  className?: string;
  [key: string]: unknown;
}

function collectHosts(
  node: ReactNode,
  match: (element: ReactElement<HostNodeProps>) => boolean,
  out: Array<ReactElement<HostNodeProps>> = [],
): Array<ReactElement<HostNodeProps>> {
  if (isValidElement<HostNodeProps>(node)) {
    if (match(node)) out.push(node);
    Children.forEach(node.props.children, (child) => { collectHosts(child, match, out); });
  } else if (Array.isArray(node)) {
    for (const child of node) collectHosts(child, match, out);
  }
  return out;
}

function textOf(node: ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children);
  if (Array.isArray(node)) return node.map(textOf).join("");
  return "";
}

interface ClickEventLike {
  stopPropagation(): void;
}

function renderOutlineTree(
  view: ContractsView | null,
  recipe: ViewRecipe,
  onRecipe: (next: ViewRecipe) => void,
): ReactElement {
  outlineHookHarness.begin();
  outlineHookHarness.setActive(true);
  try {
    return ContractsOutline({ view, recipe, onRecipe });
  } finally {
    outlineHookHarness.setActive(false);
  }
}

function renderDossierTree(props: Parameters<typeof ContractEndpointDossier>[0]): ReactElement {
  outlineHookHarness.begin();
  outlineHookHarness.setActive(true);
  try {
    return ContractEndpointDossier(props);
  } finally {
    outlineHookHarness.setActive(false);
  }
}

function renderGroupDossierTree(props: Parameters<typeof ContractGroupDossier>[0]): ReactElement {
  outlineHookHarness.begin();
  outlineHookHarness.setActive(true);
  try {
    return ContractGroupDossier(props);
  } finally {
    outlineHookHarness.setActive(false);
  }
}

function renderDossierPanelTree(
  props: Parameters<typeof ContractDossierPanel>[0],
): ReactElement {
  outlineHookHarness.begin();
  outlineHookHarness.setActive(true);
  try {
    return ContractDossierPanel(props);
  } finally {
    outlineHookHarness.setActive(false);
  }
}

function findFoldButton(tree: ReactNode, label: string) {
  const button = collectHosts(tree, (el) => (
    typeof el.props.className === "string"
    && el.props.className.includes("contract-dir-fold")
    && textOf(el).includes("")
    && String(el.props["aria-label"]).includes(label)
  ))[0];
  expect(button, `缺少分组 ${label} 的折展按钮`).toBeDefined();
  return button!;
}

function findGroupLink(tree: ReactNode, label: string) {
  const button = collectHosts(tree, (el) => (
    el.type === "button"
    && typeof el.props.className === "string"
    && el.props.className.includes("contract-tree-group-link")
    && textOf(el).includes(label)
  ))[0];
  expect(button, `缺少分组 ${label} 的组名按钮`).toBeDefined();
  return button!;
}

function clickHost(element: ReactElement<HostNodeProps>): void {
  const onClick = element.props.onClick as ((event: ClickEventLike) => void) | undefined;
  expect(onClick).toBeDefined();
  onClick!({ stopPropagation: () => {} });
}

function multiGroupOutlineView(): ContractsView {
  const keys = ["alpha", "beta", "gamma", "delta"] as const;
  const groups: ContractGroupCard[] = keys.map((key) => ({
    ...publicGroup,
    id: `group-${key}`,
    label: `src/routes/${key}.rs`,
    prefix: `/api/${key}`,
    route_files: [`src/routes/${key}.rs`],
    signal_counts: { ...publicGroup.signal_counts, dangling: 0 },
    summary: { total_endpoints: 1, connected_count: 1, dangling_client_count: 0, orphan_server_count: 0 },
  }));
  const endpoints: ContractEndpointCard[] = keys.map((key) => ({
    ...orphanEndpoint,
    id: `endpoint-${key}`,
    method: "GET",
    path: `/api/${key}`,
    label: `GET /api/${key}`,
    file: `src/routes/${key}.rs`,
    health: "connected",
    group_ids: [`group-${key}`],
    signals: {
      ...orphanEndpoint.signals,
      dangling_client: false,
      zero_in_repo_callers: false,
    },
  }));
  return { ...diagnosticView(), groups, endpoints, total_count: endpoints.length };
}

describe("契约诊断三栏组件（左栏目录 + 右栏档案）", () => {
  it("ContractsOutline 直接渲染真实单行分组树，裁掉公共前缀，绝不堆签名或常态噪声胶囊", () => {
    const view = diagnosticView();
    const recipe = contractsRecipe();
    expect(recipe.contractDisplay).toBe("group");
    const html = renderToStaticMarkup(
      <ContractsOutline view={view} recipe={recipe} onRecipe={noop} />,
    );
    expect(html).toContain("contracts-outline");
    expect(html).toContain("contracts-outline-tree");
    expect(html.match(TREE_ROW_PATTERN)).toHaveLength(view.endpoints.length);
    for (const fragment of ["/api/orders", "/hook", "/ghost"]) {
      expect(rowMarkup(html, fragment)).toBeTruthy();
    }
    for (const attr of ["data-endpoint-id", "data-group-id", "data-danger", "data-tone"]) {
      expect(html).not.toContain(attr);
    }
    expect(html).toContain("/api/orders");
    expect(html).toContain("/api/public/hook");
    expect(html).toContain("/api/ghost");
    for (const label of ["业务域", "路由文件", "路径前缀", "关联表"]) {
      expect(html).toContain(label);
    }
    expect(html).toContain("悬空");
    expect(html).toContain("GET 写");
    expect(html).toContain("重合");
    expect(html).toContain("越界");
    // 砍掉常态噪声芯片与零命中芯片；不出现第二行函数签名噪音。
    expect(html).not.toContain("0 调用");
    expect(html).not.toContain(">已废弃<");
    expect(html).not.toContain("fn list_orders");
    expect(html).toContain("sales");
    expect(html).toContain("src/api/public.rs");
    // 禁止置顶「全部端点」扁平块与内部术语泄露。
    expect(html).not.toContain("全部端点");
    expect(html).not.toContain("只看此组");
    expect(html).not.toContain("card.flow");
    expect(html).not.toContain("api_endpoint");
    expect(html).not.toContain("unresolved_endpoint");
    expect(html).not.toContain("group_edges");
    expect(html).not.toContain("中性事实，不计为异常");

    expect(commonRoutePrefix([
      "crates/halo-app/src/routes/console/attachments.rs",
      "crates/halo-app/src/routes/api_docs.rs",
    ])).toBe("crates/halo-app/src/routes/");
    expect(commonRoutePrefix(["sales", "public"])).toBe("");
    // 面包屑里的分组段与左栏共用前缀裁剪；完整分组名放 title，正文只保留可辨别的相对段。
    expect(contractGroupContextLabel("crates/halo-app/src/routes/console/attachments.rs", "crates/halo-app/src/routes/")).toBe("console/attachments.rs");
    expect(contractGroupContextLabel(["crates","halo-app","src","routes","console","attachments.rs"].join(String.fromCharCode(92)), "crates/halo-app/src/routes/")).toBe("console/attachments.rs");
    expect(contractGroupContextLabel("public/themes.rs", "crates/halo-app/src/routes/")).toBe("public/themes.rs");
    expect(contractGroupContextLabel("订单业务域", "src/routes/")).toBe("订单业务域");
    expect(contractGroupContextLabel("routes/", "routes/")).toBe("routes/");

    expect(shortSymbolLabel("crates/halo-app/src/services/extension.rs::ExtensionService::new")).toBe("ExtensionService::new");
    expect(shortSymbolLabel("crates/halo-app/src/error.rs::AppError")).toBe("AppError");
    expect(shortSymbolLabel("orders")).toBe("orders");

    const extPrefix = commonUrlPrefix([
      "/apis/console/extensions",
      "/apis/console/extensions/{param}/{param}",
      "/apis/console/extensions/{param}/logs",
    ]);
    expect(extPrefix).toBe("/apis/console/extensions");
    expect(compactEndpointPath("/apis/console/extensions", extPrefix)).toBe("/extensions");
    expect(compactEndpointPath("/apis/console/extensions/{param}/{param}", extPrefix)).toBe("…/{param}/{param}");

    // 无业务域时，分组下拉所见即所得，不显示无效的「业务域」选项。
    const noDomainView: ContractsView = {
      ...view,
      groups: [publicGroup],
      endpoints: [orphanEndpoint, danglingEndpoint],
    };
    const noDomainHtml = renderToStaticMarkup(
      <ContractsOutline view={noDomainView} recipe={recipe} onRecipe={noop} />,
    );
    expect(noDomainHtml).not.toContain(">业务域<");
    expect(noDomainHtml).toContain("路由文件");
  });

  it("左栏严格按 搜索 → 异常芯片 → 解析选项 → 目录 排列", () => {
    const html = renderToStaticMarkup(
      <ContractsOutline view={diagnosticView()} recipe={contractsRecipe()} onRecipe={noop}>
        <section className="test-parse-options">解析选项</section>
      </ContractsOutline>,
    );
    const search = html.indexOf("contracts-search");
    const signals = html.indexOf("contracts-signals");
    const parse = html.indexOf("test-parse-options");
    const tree = html.indexOf("contracts-outline-tree");
    expect(search).toBeGreaterThanOrEqual(0);
    expect(search).toBeLessThan(signals);
    expect(signals).toBeLessThan(parse);
    expect(parse).toBeLessThan(tree);
  });

  it("目录双按钮互不串扰：折展只改本地且跨切组/搜索保留，组名按钮才进 L2 且不裁完整目录", () => {
    const view = multiGroupOutlineView();
    outlineHookHarness.reset();
    try {
      const onRecipe = vi.fn();
      let current = contractsRecipe();
      let tree = renderOutlineTree(view, current, onRecipe);
      expect(findFoldButton(tree, "delta.rs").props["aria-expanded"]).toBe(false);

      // ▸/▾ 只折展：完全不写 recipe。
      clickHost(findFoldButton(tree, "delta.rs"));
      tree = renderOutlineTree(view, current, onRecipe);
      expect(onRecipe).not.toHaveBeenCalled();
      expect(findFoldButton(tree, "delta.rs").props["aria-expanded"]).toBe(true);
      expect(textOf(findFoldButton(tree, "delta.rs"))).toBe("▾");

      clickHost(findFoldButton(tree, "alpha.rs"));
      tree = renderOutlineTree(view, current, onRecipe);
      expect(findFoldButton(tree, "alpha.rs").props["aria-expanded"]).toBe(false);
      expect(findFoldButton(tree, "delta.rs").props["aria-expanded"]).toBe(true);
      expect(onRecipe).not.toHaveBeenCalled();

      // 组名按钮才进 L2：切到 beta 组，alpha 手动折叠与 delta 手动展开都保留，四组标题都在。
      clickHost(findGroupLink(tree, "beta.rs"));
      expect(onRecipe).toHaveBeenCalledTimes(1);
      current = onRecipe.mock.calls[0]![0] as ViewRecipe;
      expect(current).toMatchObject({ contractDisplay: "group", contractGroup: "group-beta", contractEndpoint: null });
      tree = renderOutlineTree(view, current, onRecipe);
      for (const label of ["alpha.rs", "beta.rs", "gamma.rs", "delta.rs"]) {
        expect(textOf(findGroupLink(tree, label))).toContain(label);
      }
      expect(findGroupLink(tree, "beta.rs").props["aria-current"]).toBe("true");
      for (const label of ["alpha.rs", "gamma.rs", "delta.rs"]) {
        expect(findGroupLink(tree, label).props["aria-current"]).toBeUndefined();
      }
      expect(findFoldButton(tree, "alpha.rs").props["aria-expanded"]).toBe(false);
      expect(findFoldButton(tree, "delta.rs").props["aria-expanded"]).toBe(true);

      // 搜索改变分组集合后清空搜索，原有各组折叠覆盖未被误删。
      const searchInput = collectHosts(tree, (el) => el.type === "input")[0]!;
      (searchInput.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "beta" } });
      current = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      expect(current).toMatchObject({ contractDisplay: "group", contractGroup: "group-beta", contractSearch: "beta" });
      tree = renderOutlineTree(view, current, onRecipe);
      expect(collectHosts(tree, (el) => el.type === "section" && el.props.className === "contract-tree-group")).toHaveLength(1);
      (collectHosts(tree, (el) => el.type === "input")[0]!.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "" } });
      current = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      tree = renderOutlineTree(view, current, onRecipe);
      expect(collectHosts(tree, (el) => el.type === "section" && el.props.className === "contract-tree-group")).toHaveLength(4);
      expect(findFoldButton(tree, "alpha.rs").props["aria-expanded"]).toBe(false);
      expect(findFoldButton(tree, "delta.rs").props["aria-expanded"]).toBe(true);

      // 任何层级 DOM 节点都不携带内部状态 data-* 属性。
      expect(collectHosts(tree, () => true).flatMap((el) => Object.keys(el.props).filter((key) => key.startsWith("data-"))))
        .toEqual([]);
    } finally {
      outlineHookHarness.reset();
    }
  });

  it("L2/L3 只精确高亮当前组/端点；null 或失效端点不选首行；多组端点行使用所在组上下文", () => {
    const base = multiGroupOutlineView();
    const shared: ContractEndpointCard = {
      ...base.endpoints[0]!,
      id: "endpoint-shared-alpha-beta",
      path: "/api/shared",
      label: "GET /api/shared",
      group_ids: ["group-alpha", "group-beta"],
    };
    const view: ContractsView = { ...base, endpoints: [shared, ...base.endpoints], total_count: base.endpoints.length + 1 };

    // L2：即使 contractEndpoint 意外残留非空，也不选中任何接口行。
    outlineHookHarness.reset();
    try {
      const onRecipe = vi.fn();
      const groupRecipe: ViewRecipe = {
        ...contractsRecipe(),
        contractDisplay: "group",
        contractGroup: "group-beta",
        contractEndpoint: null,
      };
      let tree = renderOutlineTree(view, groupRecipe, onRecipe);
      expect(findGroupLink(tree, "beta.rs").props["aria-current"]).toBe("true");
      expect(findGroupLink(tree, "alpha.rs").props["aria-current"]).toBeUndefined();
      const rowPressed = (nodesTree: ReactNode) => collectHosts(nodesTree, (el) => (
        typeof el.props.className === "string" && el.props.className.includes("contract-tree-row")
      )).map((row) => row.props["aria-pressed"]);
      expect(rowPressed(tree).every((pressed) => pressed === false)).toBe(true);

      const l2StaleEndpoint = { ...groupRecipe, contractEndpoint: shared.id };
      tree = renderOutlineTree(view, l2StaleEndpoint, onRecipe);
      expect(rowPressed(tree).every((pressed) => pressed === false)).toBe(true);

      // L3：只精确选中共享端点的行；分组链接不冒充当前激活组。
      const endpointRecipe = recipeForContractEndpoint(groupRecipe, shared.id, "group-beta");
      tree = renderOutlineTree(view, endpointRecipe, onRecipe);
      const sharedRows = collectHosts(tree, (el) => (
        typeof el.props.className === "string"
        && el.props.className.includes("contract-tree-row")
        && textOf(el).includes("/api/shared")
      ));
      expect(sharedRows).toHaveLength(2);
      expect(sharedRows.every((row) => row.props["aria-pressed"] === true)).toBe(true);
      for (const label of ["alpha.rs", "beta.rs"]) {
        expect(findGroupLink(tree, label).props["aria-current"]).toBeUndefined();
      }

      const sections = collectHosts(tree, (el) => el.type === "section" && el.props.className === "contract-tree-group");
      const sectionOf = (label: string) => sections.find((section) => (
        collectHosts(section, (el) => el.props.className === "contract-tree-label")
          .some((node) => textOf(node) === label)
      ))!;
      const sharedRowIn = (label: string) => collectHosts(sectionOf(label), (el) => (
        typeof el.props.className === "string"
        && el.props.className.includes("contract-tree-row")
        && textOf(el).includes("/api/shared")
      ))[0]!;

      // 共享端点 group_ids[0] 是 alpha，但用户在 beta 组行点击，且当前焦点在 alpha：仍保留 beta 所在组上下文。
      clickHost(sharedRowIn("beta.rs"));
      const fromBeta = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      expect(fromBeta).toMatchObject({ contractDisplay: "endpoint", contractEndpoint: shared.id, contractGroup: "group-beta" });
      clickHost(sharedRowIn("alpha.rs"));
      const fromAlpha = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      expect(fromAlpha.contractGroup).toBe("group-alpha");
      // 未指定 sectionGroupId 的多组行回调仍通过真实行按钮验证：上面两组行点击已覆盖优先所在组。

      // 非法 contractEndpoint 不回落可见第一条。
      tree = renderOutlineTree(view, { ...endpointRecipe, contractEndpoint: "endpoint-missing" }, onRecipe);
      expect(rowPressed(tree).every((pressed) => pressed === false)).toBe(true);
    } finally {
      outlineHookHarness.reset();
    }
  });

  it("搜索/信号不清选择；切换分组下拉落 L2 group 并清空旧选择；未解析置顶、截断继续加载在树末尾", () => {
    const view = diagnosticView();
    outlineHookHarness.reset();
    try {
      const onRecipe = vi.fn();
      let current: ViewRecipe = {
        ...contractsRecipe(),
        contractDisplay: "endpoint",
        contractGroup: salesGroup.id,
        contractEndpoint: ORDER_ENDPOINT_ID,
        contractGroupBy: "domain",
        contractSearch: "orders",
        contractProtocols: ["http"],
        contractSignal: null,
        contractHideTests: false,
        filters: { ...contractsRecipe().filters, extracted_only: true },
      };
      renderOutlineTree(view, current, onRecipe);
      outlineHookHarness.flushEffects();
      let tree = renderOutlineTree(view, current, onRecipe);

      const searchInput = collectHosts(tree, (el) => el.type === "input")[0]!;
      (searchInput.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "api" } });
      const searched = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      expect(searched).toMatchObject({
        contractDisplay: "endpoint",
        contractGroup: salesGroup.id,
        contractEndpoint: ORDER_ENDPOINT_ID,
        contractSearch: "api",
        contractProtocols: ["http"],
        contractHideTests: false,
      });
      current = searched;
      tree = renderOutlineTree(view, current, onRecipe);

      const chip = collectHosts(tree, (el) => (
        typeof el.props.className === "string" && el.props.className.includes("contract-signal-chip")
      ))[0];
      expect(chip, "存在非零治理芯片").toBeDefined();
      clickHost(chip!);
      const signalled = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      expect(signalled).toMatchObject({
        contractDisplay: "endpoint",
        contractGroup: salesGroup.id,
        contractEndpoint: ORDER_ENDPOINT_ID,
        contractSearch: "api",
        contractSignal: "dangling",
      });
      current = signalled;
      tree = renderOutlineTree(view, current, onRecipe);

      const select = collectHosts(tree, (el) => el.type === "select" && el.props["aria-label"] === "分组方式")[0]!;
      (select.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: "table" } });
      const groupedByTable = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
      expect(groupedByTable).toMatchObject({
        contractDisplay: "group",
        contractGroupBy: "table",
        contractGroup: null,
        contractEndpoint: null,
        contractSearch: "api",
        contractProtocols: ["http"],
        contractSignal: "dangling",
        contractHideTests: false,
      });
      expect(groupedByTable.filters.extracted_only).toBe(true);
    } finally {
      outlineHookHarness.reset();
    }

    // 未解析路由组即使排在 view.groups 末尾也置顶，每行只含 Method/路径/必要异常点且无内部 data-*。
    const base = multiGroupOutlineView();
    const unresolvedGroup: ContractGroupCard = {
      ...publicGroup,
      id: "group-unresolved-top",
      label: "未解析路由",
      signal_counts: { ...publicGroup.signal_counts, dangling: 1 },
    };
    const looseTopDangling: ContractEndpointCard = {
      ...danglingEndpoint,
      id: "endpoint-unresolved-top",
      path: "/api/missing-unresolved",
      label: "GET /api/missing-unresolved",
      group_ids: [unresolvedGroup.id],
    };
    const unresolvedFirstView: ContractsView = {
      ...base,
      groups: [base.groups[1]!, unresolvedGroup, base.groups[0]!],
      endpoints: [base.endpoints[0]!, base.endpoints[1]!, looseTopDangling],
      truncated: true,
      total_count: 200,
    };
    const onRecipe = vi.fn();
    const focusedRecipe = { ...contractsRecipe(), contractGroup: "group-alpha", contractLimit: 100 };
    const tree = renderOutlineTree(unresolvedFirstView, focusedRecipe, onRecipe);
    const sections = collectHosts(tree, (el) => el.type === "section" && el.props.className === "contract-tree-group");
    const headerLabels = sections.map((section) => textOf(collectHosts(section, (el) => el.props.className === "contract-tree-label")[0]));
    expect(headerLabels).toEqual(["未解析路由", "beta.rs", "alpha.rs"]);
    expect(textOf(sections[0])).toContain("悬空");
    expect(textOf(sections[0])).toContain("/api/missing-unresolved");
    const firstRow = collectHosts(sections[0]!, (el) => typeof el.props.className === "string" && el.props.className.includes("contract-tree-row"))[0]!;
    expect(collectHosts(firstRow, (el) => el.type === "code")).toHaveLength(1);
    expect(textOf(firstRow)).not.toContain(looseTopDangling.id);

    const treeRoot = collectHosts(tree, (el) => el.props.className === "contracts-outline-tree")[0]!;
    const lastChild = Children.toArray(treeRoot.props.children).at(-1);
    expect(isValidElement<HostNodeProps>(lastChild)).toBe(true);
    const tail = lastChild as ReactElement<HostNodeProps>;
    expect(String(tail.props.className)).toContain("contract-catalog-truncated");
    const moreButton = collectHosts(tail, (el) => el.type === "button" && textOf(el) === "继续加载")[0]!;
    clickHost(moreButton);
    expect(onRecipe.mock.calls.at(-1)![0]).toMatchObject({
      contractGroup: "group-alpha",
      contractLimit: 200,
    });
    expect(collectHosts(tree, (el) => el.props.type === "number")).toHaveLength(0);
    expect(collectHosts(tree, () => true).flatMap((el) => Object.keys(el.props).filter((key) => key.startsWith("data-"))))
      .toEqual([]);
  });

  it("ContractDossierPanel 按三层 display 与分组/接口选择渲染全景摘要、分组档案或接口档案", () => {
    const view = diagnosticView();
    const overviewHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractOverview(contractsRecipe())}
        onRecipe={noop}
        onNode={noop}
      />,
    );
    expect(overviewHtml).toContain('aria-label="全景摘要"');
    expect(overviewHtml).toContain('aria-label="全仓健康摘要"');
    expect(overviewHtml).toContain("异常与待核查");
    expect(overviewHtml).not.toContain('data-dim="similar"');
    expect(overviewHtml).not.toContain('aria-label="分组档案"');

    const groupHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractGroup(contractsRecipe(), salesGroup.id)}
        onRecipe={noop}
        onNode={noop}
      />,
    );
    expect(groupHtml).toContain('aria-label="分组档案"');
    expect(groupHtml).toContain("组内接口");
    expect(groupHtml).toContain("共享下游资源");
    expect(groupHtml).not.toContain('data-dim="similar"');
    expect(groupHtml).not.toContain("← 返回分组共享下游图");

    const endpointHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id)}
        onRecipe={noop}
        onNode={noop}
      />,
    );
    expect(endpointHtml).toContain('data-dim="similar"');
    expect(endpointHtml).toContain("← 返回分组共享下游图");
    expect(endpointHtml).not.toContain('aria-label="分组档案"');
    expect(endpointHtml).not.toContain('aria-label="全景摘要"');
  });

  it("DossierPanel 对 null、非法 ID、被筛选排除与精确命中只做精确选择，绝不拿第一条冒充", () => {
    const view = diagnosticView();
    const onRecipe = vi.fn();

    const nullEndpointHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={{ ...recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id), contractEndpoint: null }}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    expect(nullEndpointHtml).toContain("请在左侧选择一条接口端点查看接口档案。");
    expect(nullEndpointHtml).not.toContain('data-dim="evidence"');
    expect(nullEndpointHtml).not.toContain('class="contract-detail-head"');

    const invalidEndpointHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={{ ...recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id), contractEndpoint: "endpoint:http:GET:/invalid" }}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    expect(invalidEndpointHtml).toContain("所选接口不在当前契约投影中");
    expect(invalidEndpointHtml).not.toContain('data-dim="evidence"');

    const hiddenEndpointHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={{ ...recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id), contractSearch: "ghost" }}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    // 搜索 ghost 后可见第一条是悬空接口，但所选 orders 已被排除：必须提示而非展示 ghost。
    expect(hiddenEndpointHtml).toContain("所选接口已被当前筛选条件隐藏");
    expect(hiddenEndpointHtml).not.toContain('data-dim="evidence"');
    expect(hiddenEndpointHtml).not.toContain("GET /api/ghost");

    const exactEndpointHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id)}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    expect(exactEndpointHtml).toContain('data-dim="evidence"');
    expect(exactEndpointHtml).toContain("src/api/orders.rs:10");

    const noGroupFocusHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={{ ...recipeForContractGroup(contractsRecipe(), salesGroup.id), contractGroup: null }}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    expect(noGroupFocusHtml).toContain("请在左侧选择一个分组查看分组档案。");
    expect(noGroupFocusHtml).not.toContain('aria-label="分组档案"');

    const invalidGroupHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={{ ...recipeForContractGroup(contractsRecipe(), salesGroup.id), contractGroup: "group-does-not-exist" }}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    expect(invalidGroupHtml).toContain("所选分组不在当前可见分组中");
    expect(invalidGroupHtml).not.toContain('aria-label="分组档案"');

    const hiddenGroupHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={{ ...recipeForContractGroup(contractsRecipe(), salesGroup.id), contractSearch: "ghost" }}
        onRecipe={onRecipe}
        onNode={noop}
      />,
    );
    // sales 组不含 ghost，而 public 组含 ghost：不能自动换成 public 分组档案。
    expect(hiddenGroupHtml).not.toContain('aria-label="分组档案"');
    expect(onRecipe).not.toHaveBeenCalled();
  });

  it("接口档案扁平文档流：真实告警置顶，相似接口下沉至底部并默认折叠超 3 项且仅显示短符号名", () => {
    const view = diagnosticView();
    const html = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id)}
        onRecipe={noop}
        onNode={noop}
      />,
    );
    expect(html).toContain("contract-detail-head");
    for (const dim of ["evidence", "signature", "callers", "effects", "similar"]) {
      expect(html).toContain(`data-dim="${dim}"`);
    }
    expect(html.indexOf('data-dim="evidence"')).toBeLessThan(html.indexOf('data-dim="signature"'));
    expect(html.indexOf('data-dim="signature"')).toBeLessThan(html.indexOf('data-dim="callers"'));
    expect(html.indexOf('data-dim="callers"')).toBeLessThan(html.indexOf('data-dim="effects"'));
    expect(html.indexOf('data-dim="effects"')).toBeLessThan(html.indexOf('data-dim="similar"'));
    expect(html).toContain("List orders");
    expect(html).toContain("/api/orders");
    expect(html).not.toContain("域 sales");
    expect(html).not.toContain("raw-domain");
    expect(html).toContain("src/api/orders.rs:10");
    expect(html).toContain("fn list_orders(State(state): State&lt;AppState&gt;) -&gt; Vec&lt;Order&gt;");
    // L3 态右栏不复读中栏 DTO：不渲染类型胶囊/分组/字段摘要，只保留原始完整签名等补充信息。
    expect(html).not.toContain("contract-type-chip");
    expect(html).not.toContain("contract-type-groups");
    expect(html).not.toContain("contract-type-group");
    expect(html).not.toContain("contract-type-kind");
    expect(html).not.toContain("src/types.rs::Order");
    expect(html).toContain("contract-caller");
    expect(html).toContain("web");
    expect(html).toContain("listOrders");
    expect(html).toContain("web/src/api.ts:9");
    expect(html).toContain("1 处理方");
    expect(html).toContain("1 仓内调用");
    expect(html).toContain("2 测试");
    expect(html).toContain("orders");
    expect(html).toContain("orders.created");
    expect(html).toContain("payments.charge");
    expect(html).toContain("Must");
    expect(html).toContain("May");
    expect(html).toContain("GET 下游存在写副作用（Must）");
    expect(html).toContain("/api/users");
    expect(html).toContain("62%");
    expect(html).toContain(">OrdersService<");
    expect(html).not.toContain("src/services/orders.rs::OrdersService");
    expect(html).not.toContain("src/types.rs::Order");
    expect(html).not.toContain("sales → billing");
    expect(html).toContain("跨业务域写表");
    expect(html).toContain("展开执行流 →");

    // 超过 3 条相似接口默认折叠为「展开其余 N 个」。
    const manySimilar: ContractEndpointCard = {
      ...ordersEndpoint,
      signals: {
        ...ordersEndpoint.signals,
        similar_endpoints: [1, 2, 3, 4, 5].map((n) => ({
          endpoint_id: `endpoint:http:GET:/api/sim-${n}`,
          label: `GET /api/sim-${n}`,
          shared_tables: ["orders"],
          shared_calls: [`src/services/s.rs::svc_${n}`],
          shared_types: [],
          jaccard_bps: 7000 - n * 100,
        })),
      },
    };
    const collapsedHtml = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={manySimilar} view={view} onNode={noop} onExpandFlow={noop} />,
    );
    expect(collapsedHtml).toContain("/api/sim-1");
    expect(collapsedHtml).toContain("/api/sim-3");
    expect(collapsedHtml).not.toContain("/api/sim-4");
    expect(collapsedHtml).toContain("展开其余 2 个");
    expect(collapsedHtml).not.toContain("endpoint:http:GET:/api/sim-");

    // 点击调用方传给 Inspector 的行号必须来自调用边真实行号，而非文件节点第 1 行。
    const callers = contractCallerEvidence(view, ORDER_ENDPOINT_ID);
    const fileCallerEvidence = {
      ...callers[0]!,
      party: { ...callers[0]!.party, kind: "file" as const, line: 1 },
      line: 264,
    };
    expect(inspectorFromCallerEvidence(fileCallerEvidence).line).toBe(264);
  });

  it("接口档案相似项跨组解析真实目标、缺失项仅人类标签降级且不可假跳转，超 3 折叠与切接口重置", () => {
    const crossTarget: ContractEndpointCard = {
      ...ordersEndpoint,
      id: "endpoint:http:POST:/api/billing",
      method: "POST",
      path: "/api/billing",
      label: "POST /api/billing",
      file: "src/api/billing.rs",
      line: 31,
      domain_id: null,
      group_ids: ["group-billing-only"],
    };
    const rich: ContractEndpointCard = {
      ...ordersEndpoint,
      domain_id: "domain:orders_internal_raw",
      signals: {
        ...ordersEndpoint.signals,
        similar_endpoints: [
          {
            endpoint_id: crossTarget.id,
            label: "GET /api/stale-path-should-not-show",
            shared_tables: ["table:orders"],
            shared_calls: ["src/services/orders.rs::OrdersService", "crates/api/src/services/billing.rs::BillingService::charge"],
            shared_types: ["src/types.rs::Order"],
            jaccard_bps: 8100,
          },
          {
            endpoint_id: "endpoint:http:GET:/api/missing-readable",
            label: "GET /api/missing-readable",
            shared_tables: [],
            shared_calls: [],
            shared_types: [],
            jaccard_bps: 7000,
          },
          {
            endpoint_id: "endpoint:opaque:987654",
            label: "endpoint:opaque:987654",
            shared_tables: [],
            shared_calls: [],
            shared_types: [],
            jaccard_bps: 6500,
          },
          {
            endpoint_id: ORPHAN_ID,
            label: "POST /api/public/hook",
            shared_tables: [],
            shared_calls: [],
            shared_types: [],
            jaccard_bps: 6000,
          },
          {
            endpoint_id: "endpoint:http:POST:/api/missing-four",
            label: "POST /api/missing-four",
            shared_tables: [],
            shared_calls: [],
            shared_types: [],
            jaccard_bps: 5500,
          },
        ],
      },
    };
    const view: ContractsView = {
      ...diagnosticView(),
      endpoints: [...diagnosticView().endpoints, crossTarget],
    };
    const html = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={rich} view={view} onNode={noop} onExpandFlow={noop} onSelectEndpoint={noop} />,
    );
    expect(html).toContain("/api/billing");
    expect(html).toContain("/api/missing-readable");
    expect(html).toContain("展开其余 2 个");
    expect(html).toContain("OrdersService");
    expect(html).toContain("BillingService::charge");
    expect(html).toContain("表 orders");
    for (const leaked of [
      crossTarget.id,
      "/api/stale-path-should-not-show",
      "endpoint:http:GET:/api/missing-readable",
      "endpoint:opaque:987654",
      "domain:orders_internal_raw",
      "table:orders",
      "src/services/orders.rs::OrdersService",
      "crates/api/src/services/billing.rs",
      "src/types.rs::Order",
      "data-target-id",
      "data-tone",
    ]) {
      expect(html).not.toContain(leaked);
    }

    outlineHookHarness.reset();
    try {
      const onSelectEndpoint = vi.fn();
      const props = { endpoint: rich, view, onNode: noop, onExpandFlow: noop, onSelectEndpoint };
      const itemsOf = (tree: ReactNode) => collectHosts(tree, (el) => el.props.className === "contract-similar-item");
      const pathsOf = (tree: ReactNode) => collectHosts(tree, (el) => el.props.className === "contract-similar-path");

      let tree = renderDossierTree(props);
      expect(itemsOf(tree)).toHaveLength(3);
      expect(pathsOf(tree)[0]!.type).toBe("button");
      expect(pathsOf(tree)[1]!.type).toBe("span");
      expect(pathsOf(tree)[1]!.props.onClick).toBeUndefined();
      expect(pathsOf(tree)[2]!.type).toBe("span");
      expect(textOf(pathsOf(tree)[2])).toBe("未在当前投影中的相似接口");

      clickHost(pathsOf(tree)[0]!);
      expect(onSelectEndpoint.mock.calls.at(-1)).toEqual([crossTarget.id]);

      const toggle = collectHosts(tree, (el) => el.props.className === "contract-link contract-similar-toggle")[0]!;
      clickHost(toggle);
      tree = renderDossierTree(props);
      expect(itemsOf(tree)).toHaveLength(5);
      const expandedPaths = pathsOf(tree);
      expect(expandedPaths[3]!.type).toBe("button");
      clickHost(expandedPaths[3]!);
      expect(onSelectEndpoint.mock.calls.at(-1)).toEqual([ORPHAN_ID]);
      expect(expandedPaths[4]!.type).toBe("span");
      expect(textOf(expandedPaths[4])).toBe("/api/missing-four");

      // 切到另一条接口后，effect 重置相似展开状态。
      const otherEndpoint: ContractEndpointCard = {
        ...rich,
        id: "endpoint:http:GET:/api/other-current",
        signals: { ...rich.signals, similar_endpoints: rich.signals.similar_endpoints.slice(0, 4) },
      };
      const otherProps = { ...props, endpoint: otherEndpoint };
      renderDossierTree(otherProps);
      outlineHookHarness.flushEffects();
      tree = renderDossierTree(otherProps);
      expect(itemsOf(tree)).toHaveLength(3);
      expect(textOf(collectHosts(tree, (el) => el.props.className === "contract-link contract-similar-toggle")[0]))
        .toBe("展开其余 1 个");
    } finally {
      outlineHookHarness.reset();
    }
  });

  it("接口档案只有 dangling_client 为红色，域原始 ID 不外露，调用行与真实跳转回调保持不变", () => {
    const baseView = diagnosticView();
    const mixed: ContractEndpointCard = {
      ...orphanEndpoint,
      id: "endpoint:neutral-mixed",
      health: "orphan_server",
      domain_id: "raw-domain-id-42",
      deprecated: true,
      doc: "Deprecated notice only",
      caller_count: 2,
      signals: {
        ...orphanEndpoint.signals,
        dangling_client: false,
        read_method_has_write_effect: "may",
        cross_domain_drift: [{
          source_domain: "domain-src-raw",
          target_domain: "domain-dst-raw",
          resource: "table:ledger",
          relation: "writes_table",
        }],
      },
    };
    // view.edges 没有指向 mixed 的真实 calls_endpoint 边：如实提示超出边输出。
    const html = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={mixed} view={baseView} onNode={noop} onExpandFlow={noop} onOpenTable={noop} onOpenEvent={noop} />,
    );
    expect(html).toContain("contract-health-tag tone-neutral");
    expect(html).not.toContain("data-tone");
    expect(html).not.toContain("contract-evidence-item danger");
    expect(html).not.toContain("danger");
    expect(html.match(/contract-evidence-item warn/g)).toHaveLength(2);
    expect(html.match(/contract-evidence-item muted/g)).toHaveLength(1);
    for (const raw of ["raw-domain-id-42", "domain-src-raw", "domain-dst-raw", "table:ledger", "域 "]) {
      expect(html).not.toContain(raw);
    }
    expect(html).toContain("跨业务域写表");
    expect(html).toContain("ledger");
    expect(html).toContain("调用方存在，对应调用边超出当前边输出上限。");
    expect(html).not.toContain('class="contract-caller"');

    const danglingHtml = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={{ ...mixed, health: "dangling_client" }} view={baseView} onNode={noop} onExpandFlow={noop} />,
    );
    expect(danglingHtml).toContain("contract-health-tag tone-danger");
    expect(danglingHtml.match(/contract-evidence-item danger/g)).toHaveLength(1);
    expect(danglingHtml.match(/contract-evidence-item warn/g)).toHaveLength(2);

    // 真实表/事件跨视图回调、调用方真实边行号、类型/执行流/返回分组回调仍收到内部真实 ID。
    outlineHookHarness.reset();
    try {
      const onNode = vi.fn();
      const onExpandFlow = vi.fn();
      const onOpenTable = vi.fn();
      const onOpenEvent = vi.fn();
      const onBackGroup = vi.fn();
      const props = {
        endpoint: ordersEndpoint,
        view: baseView,
        onNode,
        onExpandFlow,
        onOpenTable,
        onOpenEvent,
        onBackGroup,
      };
      const tree = renderDossierTree(props);
      const buttonByClass = (fragment: string) => collectHosts(tree, (el) => (
        el.type === "button" && typeof el.props.className === "string" && el.props.className.includes(fragment)
      ))[0]!;

      clickHost(buttonByClass("contract-caller"));
      expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ file: "web/src/api.ts", line: 9, end_line: 9 });
      // L3 态不渲染类型胶囊（DTO 字段已在画布中）；L2 锁定态保留并仍可点击到精确源码行。
      expect(collectHosts(tree, (el) => typeof el.props.className === "string" && el.props.className.includes("contract-type-chip"))).toEqual([]);

      clickHost(buttonByClass("contract-effect-item is-link reads"));
      expect(onOpenTable).toHaveBeenCalledWith("table:orders");
      clickHost(buttonByClass("contract-effect-item is-link events"));
      expect(onOpenEvent).toHaveBeenCalledWith("event:orders.created");
      clickHost(buttonByClass("contract-expand-flow"));
      expect(onExpandFlow).toHaveBeenCalledWith(ORDER_HANDLER_ID);
      clickHost(buttonByClass("contract-back-group"));
      expect(onBackGroup).toHaveBeenCalledTimes(1);

      const allPropsKeys = collectHosts(tree, () => true).flatMap((el) => Object.keys(el.props));
      expect(allPropsKeys).not.toContain("data-target-id");
      expect(allPropsKeys).not.toContain("data-tone");

      outlineHookHarness.reset();
      const lockedTree = renderDossierTree({ ...props, lockedInGroup: true, onBackToGroup: vi.fn(), onOpenEndpointFlow: vi.fn() });
      const lockedButtonByClass = (fragment: string) => collectHosts(lockedTree, (el) => (
        el.type === "button" && typeof el.props.className === "string" && el.props.className.includes(fragment)
      ))[0]!;
      clickHost(lockedButtonByClass("contract-type-chip"));
      expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ id: "src/types.rs::Order", label: "Order" });
      expect(String(lockedButtonByClass("contract-type-chip").props.title)).toBe("src/types.rs:4");
    } finally {
      outlineHookHarness.reset();
    }
  });

  it("已废弃是真实可筛选证据；仍不冒充红色悬空调用", () => {
    const deprecated: ContractEndpointCard = {
      ...ordersEndpoint,
      deprecated: true,
      doc: "Use GET /api/v2/orders instead",
    };
    const html = renderToStaticMarkup(
      <ContractEndpointDossier
        endpoint={deprecated}
        view={diagnosticView()}
        onNode={noop}
        onExpandFlow={noop}
      />,
    );
    expect(html).toContain("已废弃");
    expect(html).toContain("Use GET /api/v2/orders instead");
    expect(endpointEvidenceKinds(deprecated)).toContain("deprecated");
    expect(endpointBadges(deprecated).find((badge) => badge.key === "deprecated")?.tone).toBe("muted");
    expect(endpointBadges(deprecated).some((badge) => badge.tone === "danger")).toBe(false);
    expect(recipeWithContractSignal(contractsRecipe(), "deprecated").contractSignal).toBe("deprecated");
  });

  it("只有 dangling_client 是 danger；左栏单行树绝不渲染无仓内调用/无测试/无副作用噪声，空维度整节隐藏", () => {
    const view = diagnosticView();
    const recipe = contractsRecipe();
    const html = renderToStaticMarkup(
      <ContractsOutline view={view} recipe={recipe} onRecipe={noop} />,
    );
    const orphanRow = rowMarkup(html, "/hook");
    expect(orphanRow).not.toContain("is-danger");
    expect(orphanRow).not.toContain("tone-danger");
    expect(orphanRow).not.toContain("无仓内调用");
    expect(orphanRow).not.toContain("无测试引用");
    expect(orphanRow).not.toContain("无下游副作用");
    expect(orphanRow).not.toContain("contract-signal-dot");

    const danglingRow = rowMarkup(html, "/ghost");
    expect(danglingRow).toContain("is-danger");
    expect(danglingRow).toContain("contract-signal-dot tone-danger");

    const connectedRow = rowMarkup(html, "/orders");
    expect(connectedRow).not.toContain("is-danger");
    expect(connectedRow).not.toContain("tone-danger");
    expect(connectedRow).toContain("contract-signal-dot tone-warn");

    for (const endpoint of view.endpoints) {
      for (const badge of endpointBadges(endpoint)) {
        if (badge.tone === "danger") expect(badge.key).toBe("dangling_client");
      }
    }
    expect(endpointBadges(danglingEndpoint).filter((badge) => badge.tone === "danger").map((badge) => badge.key))
      .toEqual(["dangling_client"]);
    expect(endpointBadges(ordersEndpoint).some((badge) => badge.tone === "danger")).toBe(false);
    expect(endpointBadges(ordersEndpoint).find((badge) => badge.key === "read_write")?.tone).toBe("warn");
    expect(endpointBadges(orphanEndpoint)).toEqual([]);

    expect(endpointIsDanger(danglingEndpoint)).toBe(true);
    expect(endpointIsDanger(orphanEndpoint)).toBe(false);
    expect(contractHealthTone("connected")).toBe("good");
    expect(contractHealthTone("dangling_client")).toBe("danger");
    expect(contractHealthTone("orphan_server")).toBe("neutral");
    expect(endpointEvidenceKinds(orphanEndpoint)).toEqual([]);

    // 空端点（无签名/DTO/调用方/副作用/证据）不渲染空占位卡片或说明箱。
    const bareDanglingHtml = renderToStaticMarkup(
      <ContractEndpointDossier
        endpoint={{ ...danglingEndpoint, signature: "unresolved_endpoint" }}
        view={view}
        onNode={noop}
        onExpandFlow={noop}
      />,
    );
    expect(bareDanglingHtml).toContain("悬空调用");
    expect(bareDanglingHtml).not.toContain("unresolved_endpoint");
    expect(bareDanglingHtml).not.toContain('data-dim="signature"');
    expect(bareDanglingHtml).not.toContain('data-dim="effects"');
    expect(bareDanglingHtml).not.toContain("未提取到处理方函数签名");
    expect(bareDanglingHtml).not.toContain("未引用请求 / 响应 DTO 类型");

    const orphanOnlyGroup: ContractGroupCard = {
      ...salesGroup,
      signal_counts: { dangling: 0, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
      summary: { total_endpoints: 3, connected_count: 0, dangling_client_count: 0, orphan_server_count: 3 },
    };
    expect(contractGroupHasDanger(orphanOnlyGroup)).toBe(false);
    expect(groupBadges(orphanOnlyGroup)).toEqual([]);
    expect(contractGroupHasDanger(publicGroup)).toBe(true);
    expect(groupBadges(publicGroup).filter((badge) => badge.tone === "danger").map((badge) => badge.key))
      .toEqual(["group-dangling"]);
    expect(contractGroupHasDanger(salesGroup)).toBe(false);
  });

  it("选中重合后，筛选响应为 0 的其它真实选项仍按未筛选基线稳定显示", () => {
    const view = diagnosticView();
    const inventory = readContractSignalInventory(view);
    const filteredGroups = view.groups.map((group) => ({
      ...group,
      signal_counts: {
        dangling: 0,
        read_write: 0,
        overlap: group.signal_counts.overlap,
        cross_domain: 0,
        deprecated: 0,
      },
    }));
    const options = stableContractSignalOptions({ groups: filteredGroups }, "overlap", inventory);
    expect(options.map(({ chip }) => chip.signal)).toEqual([
      "dangling", "read_write", "overlap", "cross_domain",
    ]);
    expect(options.map(({ count }) => count)).toEqual([
      inventory.dangling, inventory.read_write, inventory.overlap, inventory.cross_domain,
    ]);
    expect(options.some(({ chip }) => chip.signal === "deprecated")).toBe(false);
  });

  it("搜索、筛选与三层导航写回 recipe；目录选中解析与三层 recipe 状态分离", () => {
    const view = diagnosticView();
    const recipe = contractsRecipe();

    expect(endpointMatchesSearch(ordersEndpoint, "orders")).toBe(true);
    expect(endpointMatchesSearch(ordersEndpoint, "get /api/orders")).toBe(true);
    expect(endpointMatchesSearch(ordersEndpoint, "Order")).toBe(true);
    expect(endpointMatchesSearch(orphanEndpoint, "hook")).toBe(true);
    expect(endpointMatchesSearch(orphanEndpoint, "orders")).toBe(false);
    expect(visibleContractEndpoints(view.endpoints, "hook").map((endpoint) => endpoint.id)).toEqual([ORPHAN_ID]);
    expect(visibleContractEndpoints(view.endpoints, "  ").map((endpoint) => endpoint.id))
      .toEqual([ORDER_ENDPOINT_ID, ORPHAN_ID, DANGLING_ID]);

    expect(resolveSelectedEndpoint(view.endpoints, null)?.id).toBe(ORDER_ENDPOINT_ID);
    expect(resolveSelectedEndpoint(view.endpoints, DANGLING_ID)?.id).toBe(DANGLING_ID);
    expect(resolveSelectedEndpoint(visibleContractEndpoints(view.endpoints, "hook"), DANGLING_ID)?.id)
      .toBe(ORPHAN_ID);
    expect(resolveSelectedEndpoint([], ORDER_ENDPOINT_ID)).toBeNull();
    expect(contractEndpointSummary(ordersEndpoint)).toBe("List orders");
    expect(contractEndpointSummary(orphanEndpoint)).toBe("publicHook");

    expect(recipeWithContractSearch(recipe, "orders").contractSearch).toBe("orders");
    const fromL3 = { ...recipe, contractDisplay: "endpoint" as const, contractGroup: publicGroup.id, contractEndpoint: ORDER_ENDPOINT_ID, contractGroupBy: "route_file" as const };
    const regrouped = recipeWithContractGroupBy(fromL3, "path");
    expect(regrouped).toMatchObject({
      contractDisplay: "group",
      contractGroupBy: "path",
      contractGroup: null,
      contractEndpoint: null,
    });
    expect(recipeWithContractGroupBy(recipe, recipe.contractGroupBy)).toBe(recipe);

    const danglingSignal = recipeWithContractSignal(recipe, "dangling");
    expect(danglingSignal.contractSignal).toBe("dangling");
    expect(recipeWithContractSignal(danglingSignal, "dangling").contractSignal).toBeNull();
    expect(recipeWithContractSignal(recipeWithContractSignal(recipe, "unused"), "read_write").contractSignal)
      .toBe("read_write");

    const grouped = recipeForContractGroup({ ...recipe, contractEndpoint: ORDER_ENDPOINT_ID }, salesGroup.id);
    expect(grouped).toMatchObject({
      contractDisplay: "group",
      contractGroup: salesGroup.id,
      contractEndpoint: null,
    });

    const picked = recipeForContractEndpoint({ ...recipe, contractGroup: publicGroup.id }, DANGLING_ID, salesGroup.id);
    expect(picked).toMatchObject({
      contractDisplay: "endpoint",
      contractEndpoint: DANGLING_ID,
      contractGroup: salesGroup.id,
    });
    expect(recipeForContractEndpoint(grouped, DANGLING_ID).contractGroup).toBe(salesGroup.id);

    const overviewNav = recipeForContractOverview({
      ...picked,
      contractDisplay: "endpoint",
    });
    expect(overviewNav).toMatchObject({
      contractDisplay: "overview",
      contractGroup: null,
      contractEndpoint: null,
    });
    for (const navigated of [grouped, picked, overviewNav]) {
      expect(["overview", "group", "endpoint"]).toContain(navigated.contractDisplay);
    }
    expect(recipe.contractDisplay).toBe("group");
  });

  it("单接口局部图只含当前 card.flow：统一保留独立处理方、入参反向、其余真实节点边不混入其它端点", () => {
    const view = diagnosticView();
    const flow = ordersEndpoint.flow;
    const graph = contractFlowLayoutGraph(flow, ordersEndpoint);
    expect(graph).not.toBeNull();
    // display 展示模型：原始 7 节点（含单 handler）全部保留，按稳定优先序 caller → main → right1 handler → right2 下游。
    expect(graph?.children?.map((node) => node.id)).toEqual([
      CALLER_ID,
      ORDER_ENDPOINT_ID,
      ORDER_HANDLER_ID,
      "src/services/orders.rs::OrdersService",
      "table:orders",
      "event:orders.created",
      "external:payments",
    ]);
    expect(graph?.children?.some((node) => node.id === ORDER_HANDLER_ID)).toBe(true);
    // 真实 handled_by 保留（主卡 → handler）；handler 的 calls/reads/publishes/外调边仍以 handler 为 src。
    expect(graph?.edges?.map((edge) => [edge.sources?.[0], edge.targets?.[0]])).toEqual([
      [CALLER_ID, ORDER_ENDPOINT_ID],
      [ORDER_ENDPOINT_ID, ORDER_HANDLER_ID],
      [ORDER_HANDLER_ID, "src/services/orders.rs::OrdersService"],
      [ORDER_HANDLER_ID, "table:orders"],
      [ORDER_HANDLER_ID, "event:orders.created"],
      [ORDER_HANDLER_ID, "external:payments"],
    ]);
    expect(graph?.edges?.some((edge) => edge.sources?.[0] === ORDER_ENDPOINT_ID && edge.targets?.[0] === "src/services/orders.rs::OrdersService")).toBe(false);
    const rawModelGraph = contractFlowLayoutGraph(flow);
    expect(rawModelGraph?.children?.map((node) => node.id)).toEqual(graph?.children?.map((node) => node.id));

    // 孤儿端点同样只有 1 个 handler：独立保留（不再约简），主卡→处理方 handled_by 真实保留，不造其它下游节点。
    const orphanGraph = contractFlowLayoutGraph(orphanEndpoint.flow);
    expect(orphanGraph?.children?.map((node) => node.id)).toEqual([ORPHAN_ID, "src/api/public.rs::public_hook"]);
    expect(orphanGraph?.edges?.map((edge) => [edge.sources?.[0], edge.targets?.[0]])).toEqual([
      [ORPHAN_ID, "src/api/public.rs::public_hook"],
    ]);
    expect(orphanGraph?.children?.some((node) => node.id === "src/api/public.rs::public_hook")).toBe(true);
    expect(orphanGraph?.children?.some((node) => node.id === ORDER_HANDLER_ID)).toBe(false);
    expect(orphanGraph?.children?.some((node) => node.id === "table:orders")).toBe(false);

    const danglingGraph = contractFlowLayoutGraph(danglingEndpoint.flow);
    expect(danglingGraph?.children?.map((node) => node.id)).toEqual(danglingFlow.nodes.map((node) => node.id));
    expect(danglingGraph?.edges).toHaveLength(1);

    // 边指向不存在的节点时直接丢弃，绝不补出幽灵节点。
    const strayEdge = flowEdge({ src: CALLER_ID, dst: "ghost:node", relation: "uses", line: 30 });
    const strayGraph = contractFlowLayoutGraph({
      nodes: danglingFlow.nodes,
      edges: [...danglingFlow.edges, { ...strayEdge, src: danglingFlow.nodes[0]!.id }],
    });
    expect(strayGraph?.children?.map((node) => node.id)).toEqual(danglingFlow.nodes.map((node) => node.id));
    expect(strayGraph?.edges).toHaveLength(1);

    expect(contractFlowLayoutGraph({ nodes: [], edges: [] })).toBeNull();
    expect(contractFlowLayoutOptions("RIGHT")["elk.direction"]).toBe("RIGHT");
    expect(contractFlowLayoutOptions("DOWN")["elk.direction"]).toBe("DOWN");
    expect(Number(CONTRACT_FLOW_LAYOUT_OPTIONS["elk.layered.spacing.nodeNodeBetweenLayers"])).toBeGreaterThanOrEqual(84);

    const handler = firstFlowHandler(ordersEndpoint.flow);
    expect(handler?.id).toBe(ORDER_HANDLER_ID);
    expect(firstFlowHandler(danglingEndpoint.flow)).toBeNull();
    const flowRecipe = recipeForContractFlow(contractsRecipe(), ORDER_HANDLER_ID);
    expect(flowRecipe.view).toBe("flow");
    expect(flowRecipe.focus).toBe(ORDER_HANDLER_ID);
    expect(flowRecipe.contractSearch).toBe("");

    // Inspector / 证据树映射来自真实字段。
    const typeRef = ordersEndpoint.referenced_types[0]!;
    expect(inspectorFromTypeRef(typeRef)).toEqual({
      id: "src/types.rs::Order",
      label: "Order",
      kind: "struct",
      file: "src/types.rs",
      line: 4,
      end_line: 4,
    });
    const handlerNode = orderFlowNodes[2]!;
    const inspector = inspectorFromFlowNode(handlerNode);
    expect(inspector.id).toBe(ORDER_HANDLER_ID);
    expect(inspector.file).toBe("src/api/orders.rs");
    expect(inspector.signature).toContain("fn list_orders");
    const handledEdge = orderFlowEdges[1]!;
    expect(pathEdgeFromFlowEdge(handledEdge)).toEqual({
      src: ORDER_ENDPOINT_ID,
      dst: ORDER_HANDLER_ID,
      relation: "handled_by",
      confidence: "EXTRACTED",
      file: "src/api/orders.rs",
      line: 10,
    });
    // 只有悬空端点的 calls_endpoint 边是红色；其它关系（含写表）不是告警红。
    const callsEdge = danglingFlow.edges[0]!;
    expect(contractFlowEdgeStyle(callsEdge, true).stroke).toBe("var(--sem-risk)");
    expect(contractFlowEdgeStyle(callsEdge, false).stroke).not.toBe("var(--sem-risk)");
    const writeEdge = orderFlowEdges[4]!;
    expect(contractFlowEdgeStyle(writeEdge, false).stroke).not.toBe("var(--sem-risk)");

    // 调用方证据只来自真实 calls_endpoint 边。
    const callers = contractCallerEvidence(view, ORDER_ENDPOINT_ID);
    expect(callers).toHaveLength(1);
    expect(callers[0]!.moduleLabel).toBe("web");
    expect(callers[0]!.file).toBe("web/src/api.ts");
    expect(callers[0]!.line).toBe(9);
    expect(callers[0]!.confidence).toBe("EXTRACTED");
    expect(contractCallerEvidence(view, ORPHAN_ID)).toEqual([]);
  });

  it("局部流向按 调用方 → 主卡 → 右1 上独立处理方 → 右2 下游 四段分区真实 ELK 分层", async () => {
    const graph = contractFlowLayoutGraph(ordersEndpoint.flow, ordersEndpoint);
    expect(graph).not.toBeNull();
    const laidOut = await new ELK().layout(graph!, {
      layoutOptions: contractFlowLayoutOptions("RIGHT"),
    });
    const { positions } = extractElkLayout(laidOut);
    const xOf = (id: string): number => positions[id]?.x ?? Number.NaN;
    const caller = orderFlowNodes.find((node) => node.role === "caller")!;
    const endpoint = orderFlowNodes.find((node) => node.role === "endpoint")!;
    const handlerPos = positions[ORDER_HANDLER_ID];
    expect(handlerPos).toBeDefined();
    expect(xOf(caller.id)).toBeLessThan(xOf(endpoint.id));
    const main = positions[endpoint.id]!;
    expect(main.x + main.width).toBeLessThan(handlerPos!.x);
    for (const role of ["service", "table", "event", "external"] as const) {
      const downstream = orderFlowNodes.find((node) => node.role === role)!;
      const downstreamPos = positions[downstream.id]!;
      expect(xOf(endpoint.id), `${role} 应在主卡右侧`).toBeLessThan(xOf(downstream.id));
      expect(handlerPos!.x + handlerPos!.width, `${role} 应在独立处理方右侧`).toBeLessThan(downstreamPos.x);
    }
    const sortedByY = ["service", "table", "event", "external"].map((role) => {
      const node = orderFlowNodes.find((candidate) => candidate.role === role)!;
      return positions[node.id]!;
    });
    // 右区下层按服务 → 表 → 事件 → 外调稳定排序（y 单调递增，无交错）。
    for (let index = 1; index < sortedByY.length; index += 1) {
      expect(sortedByY[index - 1]!.y).toBeLessThan(sortedByY[index]!.y);
    }
    for (const p of sortedByY) expect(main.x + main.width).toBeLessThan(p.x);
  });

  it("L3 右栏不复读 DTO 字段；L2 锁定态保留的 DTO 芯片可点击到 Inspector（回调接线由视图传入 onNode）", () => {
    // L3 画布已画 DTO 卡，右栏只保留原始完整签名，不再出现类型胶囊。
    const view = diagnosticView();
    const l3Html = renderToStaticMarkup(
      <ContractEndpointDossier
        endpoint={ordersEndpoint}
        view={view}
        onNode={noop}
        onExpandFlow={noop}
      />,
    );
    expect(l3Html).not.toContain("contract-type-chip");
    expect(l3Html).not.toContain("contract-type-groups");
    expect(l3Html).toContain("原始签名");
    expect(l3Html).toContain("fn list_orders(State(state): State&lt;AppState&gt;) -&gt; Vec&lt;Order&gt;");
    // L2 原地锁定态画布没有 DTO，保留类型清单作为补充；按钮存在且映射可用于 onNode。
    const lockedHtml = renderToStaticMarkup(
      <ContractEndpointDossier
        endpoint={ordersEndpoint}
        view={view}
        onNode={noop}
        onExpandFlow={noop}
        lockedInGroup
      />,
    );
    expect(lockedHtml).toMatch(/<button[^>]*class="contract-type-chip"[^>]*>.*Order/);
    expect(lockedHtml).toContain("单接口契约图 →");
    const ref = ordersEndpoint.referenced_types[0]!;
    expect(inspectorFromTypeRef(ref).kind).toBe("struct");
  });

  it("ContractsOutline 在 view 为 null（加载态）与已加载态均可安全渲染", () => {
    const recipe = contractsRecipe();
    const loadingHtml = renderToStaticMarkup(
      <ContractsOutline view={null} recipe={recipe} onRecipe={noop} />,
    );
    expect(loadingHtml).toContain("正在加载接口目录");
    const loadedHtml = renderToStaticMarkup(
      <ContractsOutline view={diagnosticView()} recipe={{ ...recipe, contractSearch: "orders" }} onRecipe={noop} />,
    );
    expect(loadedHtml).toContain("/api/orders");
    // 搜索框必须使用 text（由自绘清空 × 控制），防止 Chrome 原生 search 框出现双 ××。
    expect(loadedHtml).toContain('type="text"');
    expect(loadedHtml).not.toContain('type="search"');
    expect(loadedHtml).toContain('aria-label="清空搜索"');
    expect(visibleContractEndpoints(diagnosticView().endpoints, "api/orders").map((ep) => ep.id)).toEqual([
      ORDER_ENDPOINT_ID,
    ]);
  });

  it("跨视图 Recipe：表直跳 data_model 的 ERD 并聚焦真实表 ID，事件直跳 events 并聚焦真实通道", () => {
    const base: ViewRecipe = {
      ...contractsRecipe(),
      contractSearch: "orders",
      dataDisplay: "overview",
      dataFocusTable: null,
      eventChannel: null,
    };
    const toTable = recipeForContractTable(base, "table:orders");
    expect(toTable.view).toBe("data_model");
    expect(toTable.dataDisplay).toBe("table");
    expect("dataHops" in toTable).toBe(false);
    expect(toTable.dataFocusTable).toBe("table:orders");
    expect(toTable.contractSearch).toBe("orders");
    expect(base.view).toBe("contracts");
    expect(base.dataDisplay).toBe("overview");

    const toEvent = recipeForContractEvent(base, "event:kafka:orders.created");
    expect(toEvent.view).toBe("events");
    expect(toEvent.eventChannel).toBe("event:kafka:orders.created");
    expect(toEvent.dataFocusTable).toBeNull();
    expect(toEvent.contractSearch).toBe("orders");

    expect(contractTableIdForResource(ordersEndpoint, "orders")).toBe("table:orders");
    expect(contractTableIdForResource(ordersEndpoint, "table:orders")).toBe("table:orders");
    expect(contractEventIdForResource(ordersEndpoint, "orders.created")).toBe("event:orders.created");
    const flowless = { flow: { nodes: [], edges: [] } };
    expect(contractTableIdForResource(flowless, "table:orders")).toBe("table:orders");
    expect(contractEventIdForResource(flowless, "event:kafka:orders.created"))
      .toBe("event:kafka:orders.created");
    expect(contractTableIdForResource(flowless, "orders")).toBeNull();
    expect(contractEventIdForResource(flowless, "orders.created")).toBeNull();
  });

  it("分组档案消费精确匹配的 L2 派生数据：与画布同源同筛选，陈旧/跨层忽略，状态空态真实", () => {
    const view = diagnosticView();
    const groupRecipe: ViewRecipe = {
      ...contractsRecipe(),
      contractDisplay: "group",
      contractGroup: publicGroup.id,
      contractSearch: "api",
      contractProtocols: ["http"],
      contractSignal: null,
    };
    const baselineFallback = renderToStaticMarkup(
      <ContractDossierPanel view={view} recipe={groupRecipe} onRecipe={noop} onNode={noop} />,
    );
    // 无 payload 时主 projection 在 "api" 搜索下仍有两条 public 行；payload 能给出更精确的可视图集合。
    expect(groupEndpointRowCount(baselineFallback)).toBe(2);

    const payloadEndpoints = [orphanEndpoint];
    const payload: L2GroupPayloadFixture = {
      group: publicGroup,
      endpoints: payloadEndpoints,
      contractSearch: "api",
      contractProtocols: ["http"],
      contractSignal: null,
      status: "ready",
      message: null,
    };
    const html = renderToStaticMarkup(
      <ContractDossierPanel view={view} recipe={groupRecipe} onRecipe={noop} onNode={noop} l2GroupData={payload} />,
    );
    const expectedModel = buildContractGroupGraph(payloadEndpoints);
    expect(html).toContain('aria-label="分组档案"');
    expect(html).toContain(`${payloadEndpoints.length} 条接口 · ${expectedModel.sharedResourceCount} 个共享下游资源`);
    expect(groupEndpointRowCount(html)).toBe(1);
    expect(html).not.toContain("data-endpoint-id");
    expect(html).toContain("/api/public/hook");
    expect(html).not.toContain("/api/ghost");

    // 组、搜索、信号或协议任一不匹配都视为陈旧 payload，回退主 projection 精确逻辑而不混用。
    const mismatches: L2GroupPayloadFixture[] = [
      { ...payload, group: salesGroup },
      { ...payload, contractSearch: "stale-query" },
      { ...payload, contractSignal: "dangling" },
      { ...payload, contractProtocols: [] },
    ];
    for (const stale of mismatches) {
      const staleHtml = renderToStaticMarkup(
        <ContractDossierPanel view={view} recipe={groupRecipe} onRecipe={noop} onNode={noop} l2GroupData={stale} />,
      );
      expect(groupEndpointRowCount(staleHtml)).toBe(2);
      expect(staleHtml).toContain("/api/ghost");
    }

    // overview / endpoint 分支完全忽略 payload。
    const overviewHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractOverview(contractsRecipe())}
        onRecipe={noop}
        onNode={noop}
        l2GroupData={payload}
      />,
    );
    expect(overviewHtml).toContain('aria-label="全景摘要"');
    expect(overviewHtml).not.toContain('aria-label="分组档案"');
    const endpointHtml = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractEndpoint(contractsRecipe(), ORPHAN_ID, publicGroup.id)}
        onRecipe={noop}
        onNode={noop}
        l2GroupData={payload}
      />,
    );
    expect(endpointHtml).toContain('aria-label="接口档案"');
    expect(endpointHtml).not.toContain('aria-label="单接口档案"');
    expect(endpointHtml).toContain('data-dim="signature"');
    expect(endpointHtml).not.toContain('aria-label="分组档案"');

    // 首批 0 端点且补拉中/失败：明确加载/错误中文空态，不伪造空分组档案；有部分端点时提示与档案并存。
    const loadingEmpty = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={groupRecipe}
        onRecipe={noop}
        onNode={noop}
        l2GroupData={{ ...payload, endpoints: [], status: "loading", message: "正在加载当前分组的完整接口…" }}
      />,
    );
    expect(loadingEmpty).toContain('role="status"');
    expect(loadingEmpty).toContain("正在加载当前分组的完整接口");
    expect(loadingEmpty).not.toContain('aria-label="分组档案"');

    const errorEmpty = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={groupRecipe}
        onRecipe={noop}
        onNode={noop}
        l2GroupData={{ ...payload, endpoints: [], status: "error", message: "定向分组读取超时" }}
      />,
    );
    expect(errorEmpty).toContain('role="alert"');
    expect(errorEmpty).toContain("当前分组接口加载失败");
    expect(errorEmpty).toContain("定向分组读取超时");
    expect(errorEmpty).not.toContain('aria-label="分组档案"');

    const loadingPartial = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={groupRecipe}
        onRecipe={noop}
        onNode={noop}
        l2GroupData={{ ...payload, status: "loading" }}
      />,
    );
    expect(loadingPartial).toContain('role="status"');
    expect(loadingPartial).toContain('aria-label="分组档案"');
    expect(groupEndpointRowCount(loadingPartial)).toBe(1);
  });

  it("L1 全景摘要只呈现健康计数与异常清单、计数取 model 可见口径且只悬空标红、点击异常进 L2 并保留筛选、无裸 ID 与假空态", () => {
    const groupA: ContractGroupCard = {
      ...salesGroup,
      id: "group-uuid-raw-alpha",
      label: "订单路由目录",
      domain_id: "domain-uuid-raw-99",
    };
    const groupB: ContractGroupCard = {
      ...salesGroup,
      id: "group-uuid-raw-beta",
      label: "用户路由目录",
      domain_id: null,
    };
    const unresolvedGroupCard: ContractGroupCard = {
      ...publicGroup,
      id: "group-uuid-raw-unresolved",
      label: "未解析路由",
      domain_id: null,
      route_files: [],
      prefix: "",
    };
    const shared: ContractEndpointCard = {
      ...ordersEndpoint,
      id: "endpoint:uuid:raw-shared",
      path: "/api/overview/shared",
      label: "GET /api/overview/shared",
      group_ids: [groupA.id, groupB.id],
    };
    const orphan: ContractEndpointCard = {
      ...orphanEndpoint,
      id: "endpoint:uuid:raw-orphan",
      path: "/api/overview/orphan",
      label: "POST /api/overview/orphan",
      group_ids: [groupB.id],
      signals: {
        ...orphanEndpoint.signals,
        similar_endpoints: [],
        read_method_has_write_effect: null,
        cross_domain_drift: [],
      },
    };
    const dangling: ContractEndpointCard = {
      ...danglingEndpoint,
      id: "endpoint:uuid:raw-dangling",
      path: "/api/overview/ghost",
      label: "GET /api/overview/ghost",
      group_ids: [unresolvedGroupCard.id],
    };
    // 故意把未解析组放输入最后，并让 shared 同时出现在两个组里：摘要端点应按唯一可见集合 3 计而非 4。
    const model: ContractOverviewModel = {
      groups: [
        { group: groupB, endpoints: [shared, orphan], downstreamServiceCount: 1 },
        { group: groupA, endpoints: [shared], downstreamServiceCount: 1 },
        { group: unresolvedGroupCard, endpoints: [dangling], downstreamServiceCount: 0 },
      ],
      clusters: [],
      clientModuleCount: 2,
      clientEndpointCount: 2,
      serverModuleCount: 1,
      serverEndpointCount: 2,
      endpointCount: 3,
    };
    const customFilters: ViewRecipe["filters"] = { hide_tests: false, extracted_only: true, relations: ["calls"] };
    const currentRecipe: ViewRecipe = {
      ...contractsRecipe(),
      contractDisplay: "overview",
      contractSearch: "overview",
      contractSignal: "overlap",
      contractProtocols: ["http"],
      contractGroupBy: "path",
      contractHideTests: false,
      filters: customFilters,
    };
    const onRecipe = vi.fn();
    const props = { model, recipe: currentRecipe, onRecipe };
    const tree = ContractOverviewDossier(props);
    const html = renderToStaticMarkup(<ContractOverviewDossier {...props} />);

    const sectionByLabel = (label: string) => collectHosts(tree, (el) => el.props["aria-label"] === label)[0]!;
    const healthNumbers = collectHosts(sectionByLabel("全仓健康摘要"), (el) => el.type === "strong").map((el) => textOf(el));
    expect(healthNumbers).toEqual(["3", "1", "1", "1"]);
    // L1 右栏只保留 2×2 健康摘要与异常清单：与中栏顶部/分组网格重复的模块耦合、分组清单不再渲染。
    expect(html).not.toContain("模块耦合摘要");
    expect(html).not.toContain(">模块耦合<");
    expect(html).not.toContain("全景分组清单");
    expect(html).not.toContain(">分组清单");
    expect(html).not.toContain("contract-overview-coupling");
    expect(html).not.toContain("contract-overview-group-list");
    const overviewSections = collectHosts(tree, (el) => el.type === "section");
    expect(overviewSections.map((el) => el.props["aria-label"])).toEqual(["全仓健康摘要", "异常与待核查"]);

    // 异常清单只含真实有 badge 的接口（中性 orphan 不进清单）；点击异常进入所属 L2 而非直接 L3。
    const alertsSection = sectionByLabel("异常与待核查");
    expect(textOf(alertsSection)).not.toContain("/api/overview/orphan");
    const alertButtons = collectHosts(alertsSection, (el) => el.type === "button");
    expect(alertButtons).toHaveLength(2);
    // 非悬空的真实异常项也可从异常清单进入所属 L2，并保留全部筛选与 options。
    const sharedAlert = alertButtons.find((button) => textOf(button).includes("/api/overview/shared"))!;
    clickHost(sharedAlert);
    expect(onRecipe.mock.calls.at(-1)![0]).toMatchObject({
      contractDisplay: "group",
      contractGroup: groupB.id,
      contractEndpoint: null,
      contractSearch: "overview",
      contractSignal: "overlap",
      contractGroupBy: "path",
      contractHideTests: false,
    });
    const danglingAlert = alertButtons.find((button) => textOf(button).includes("/api/overview/ghost"))!;
    clickHost(danglingAlert);
    const fromAlert = onRecipe.mock.calls.at(-1)![0] as ViewRecipe;
    expect(fromAlert).toMatchObject({
      contractDisplay: "group",
      contractGroup: unresolvedGroupCard.id,
      contractEndpoint: null,
      contractSearch: "overview",
      contractSignal: "overlap",
    });
    expect(fromAlert.filters).toBe(customFilters);

    // 可见文本/title/aria 与整个 HTML 均无 group.id、domain_id、endpoint.id 机器标识，也没有 data-*。
    for (const raw of [groupA.id, groupB.id, unresolvedGroupCard.id, groupA.domain_id, shared.id, orphan.id, dangling.id]) {
      expect(html).not.toContain(raw!);
    }
    expect(collectHosts(tree, () => true).flatMap((el) => Object.keys(el.props).filter((key) => key.startsWith("data-"))))
      .toEqual([]);

    // 零命中/空目录：明确中文空态，不渲染假按钮、假卡片或假分组清单。
    const emptyModel: ContractOverviewModel = { ...model, groups: [], endpointCount: 0 };
    const emptyHtml = renderToStaticMarkup(<ContractOverviewDossier {...props} model={emptyModel} />);
    expect(emptyHtml).toContain("当前筛选条件下没有可展示的接口契约");
    expect(emptyHtml).not.toContain("<button");
    expect(emptyHtml).not.toContain("全景分组清单");

    // 仅中性事实（orphan、0 模块耦合、0 信号）绝不染红，异常区为空时无假链接按钮。
    const neutralGroup: ContractGroupCard = {
      ...groupB,
      signal_counts: { dangling: 0, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
    };
    const neutralModel: ContractOverviewModel = {
      ...model,
      groups: [{ group: neutralGroup, endpoints: [orphan], downstreamServiceCount: 0 }],
      endpointCount: 1,
      clientModuleCount: 0,
      clientEndpointCount: 0,
      serverModuleCount: 0,
      serverEndpointCount: 0,
    };
    const neutralTree = ContractOverviewDossier({ ...props, model: neutralModel });
    const neutralHtml = renderToStaticMarkup(<ContractOverviewDossier {...props} model={neutralModel} />);
    expect(neutralHtml).not.toContain("tone-danger");
    const neutralHealth = collectHosts(neutralTree, (el) => el.props["aria-label"] === "全仓健康摘要")[0];
    expect(collectHosts(neutralHealth, (el) => el.type === "strong").map((el) => textOf(el))).toEqual(["1", "0", "0", "0"]);
    const neutralAlerts = collectHosts(neutralTree, (el) => el.props["aria-label"] === "异常与待核查")[0];
    expect(textOf(neutralAlerts)).toContain("当前筛选下没有异常或待核查项");
    expect(collectHosts(neutralAlerts, (el) => el.type === "button")).toHaveLength(0);
  });

  it("L2 分组档案共享权重/hover-focus/当前组导航/真实 Inspector 一致，无内部属性与裸 ID 且仅悬空红点", () => {
    const groupId = "contract-group:domain:raw-orders-domain-id";
    const sharedServiceId = "src/services/orders.rs::BillingService::charge";
    const otherServiceId = "src/services/other.rs::OtherService::run";
    const tableNodeId = "table:orders";
    const groupCard: ContractGroupCard = {
      ...salesGroup,
      id: groupId,
      label: "订单业务域",
      domain_id: "raw-orders-domain-id",
    };
    const makeGroupEndpoint = (
      key: string,
      path: string,
      health: ContractEndpointCard["health"],
      service: { id: string; label: string } | null,
    ): ContractEndpointCard => {
      const id = `endpoint:raw-group-${key}`;
      const routeFile = `src/api/${key}.rs`;
      const handlerId = `${routeFile}::handle_${key}`;
      const nodes: ContractFlowNode[] = [
        flowNode({ id, label: `${health === "dangling_client" ? "GET" : "POST"} ${path}`, kind: "api_endpoint", role: "endpoint", file: routeFile, line: 10 }),
      ];
      const edges: ContractFlowEdge[] = [];
      if (health !== "dangling_client" && health !== "orphan_server") {
        nodes.push(flowNode({ id: handlerId, label: `handle_${key}`, kind: "function", role: "handler", file: routeFile, line: 12 }));
        edges.push(flowEdge({ src: id, dst: handlerId, relation: "handled_by", line: 10, file: routeFile }));
      }
      if (service && (health === "connected")) {
        nodes.push(flowNode({ id: service.id, label: service.label, kind: "function", role: "service", file: "src/services/orders.rs", line: 30 }));
        edges.push(flowEdge({ src: handlerId, dst: service.id, relation: "calls", line: 14, file: routeFile }));
        if (service.id === sharedServiceId) {
          nodes.push(flowNode({ id: tableNodeId, label: "orders", kind: "db_table", role: "table", file: "db/schema.sql", line: 4 }));
          edges.push(flowEdge({ src: service.id, dst: tableNodeId, relation: "reads_table", line: 22, file: routeFile }));
        }
      }
      const method = health === "dangling_client" || health === "orphan_server" ? "GET" : "POST";
      return {
        ...ordersEndpoint,
        id,
        method,
        path,
        label: `${method} ${path}`,
        health,
        file: routeFile,
        line: 10,
        domain_id: "raw-orders-domain-id",
        group_ids: [groupId],
        handler_count: nodes.some((node) => node.role === "handler") ? 1 : 0,
        signals: {
          ...ordersEndpoint.signals,
          dangling_client: health === "dangling_client",
          similar_endpoints: [],
          read_method_has_write_effect: null,
          cross_domain_drift: [],
        },
        deprecated: key === "gamma",
        flow: { nodes, edges },
      };
    };
    const sharedService = { id: sharedServiceId, label: "BillingService::charge" };
    const otherService = { id: otherServiceId, label: "OtherService::run" };
    const epAlpha = makeGroupEndpoint("alpha", "/api/group-alpha", "connected", sharedService);
    const epBeta = makeGroupEndpoint("beta", "/api/group-beta", "connected", sharedService);
    const epGamma = makeGroupEndpoint("gamma", "/api/group-gamma", "connected", otherService);
    const epGhost = makeGroupEndpoint("ghost", "/api/group-ghost", "dangling_client", null);
    const epOrphan = makeGroupEndpoint("orphan", "/api/group-orphan", "orphan_server", null);
    const endpoints = [epAlpha, epBeta, epGamma, epGhost, epOrphan];
    const model = buildContractGroupGraph(endpoints);
    expect(model.endpointCount).toBe(5);
    expect(model.deviations).toHaveLength(1);
    expect(model.deviations[0]!.missingEndpoints.map((item) => item.id)).toEqual([epGamma.id]);
    expect(model.sharedResources).toHaveLength(2);
    expect(model.sharedResources.every((resource) => resource.hitCount === 2)).toBe(true);

    const group = { group: groupCard, endpoints, downstreamServiceCount: 2 };
    const onRecipe = vi.fn();
    const onNode = vi.fn();
    const onHoverNode = vi.fn();
    const onPinNode = vi.fn();
    const onInspectNode = vi.fn();
    // recipe 故意带另一个组上下文，点击接口仍必须使用当前 group.group.id。
    const currentRecipe: ViewRecipe = { ...contractsRecipe(), contractGroup: "stale-other-group" };
    const props = { group, model, recipe: currentRecipe, onRecipe, onNode, onHoverNode, onPinNode, onInspectNode };
    outlineHookHarness.reset();
    const tree = renderGroupDossierTree(props);
    const html = renderToStaticMarkup(<ContractGroupDossier {...props} />);

    // 全部宿主元素零 data-*，HTML 文本/title/aria 不含任何原始端点/服务/flow/组/域 ID。
    expect(collectHosts(tree, () => true).flatMap((el) => Object.keys(el.props).filter((key) => key.startsWith("data-"))))
      .toEqual([]);
    for (const rawId of [
      ...endpoints.map((endpoint) => endpoint.id),
      `${epAlpha.file}::`,
      `${epGamma.file}::`,
      sharedServiceId,
      otherServiceId,
      tableNodeId,
      groupId,
      "raw-orders-domain-id",
    ]) {
      expect(html).not.toContain(rawId);
    }

    // 真实共享权重 hitCount/endpointCount，分组头计数字段一致。
    expect(html).toContain("5 条接口");
    expect(html).toContain(`${model.sharedResourceCount} 个共享下游资源`);
    const resourceList = collectHosts(tree, (el) => el.props.className === "contract-group-resource-list")[0]!;
    const resourceButtons = collectHosts(resourceList, (el) => el.type === "button");
    expect(resourceButtons).toHaveLength(2);
    for (const button of resourceButtons) expect(textOf(button)).toContain("2/5");

    // 共享资源 hover/leave 与 focus/blur 双向回调都走同一 onHoverNode，离开即 null。
    const firstResource = model.sharedResources[0]!;
    const firstResourceButton = resourceButtons[0]!;
    (firstResourceButton.props.onMouseEnter as () => void)();
    (firstResourceButton.props.onFocus as () => void)();
    (firstResourceButton.props.onMouseLeave as () => void)();
    (firstResourceButton.props.onBlur as () => void)();
    expect(onHoverNode.mock.calls.map((call) => call[0])).toEqual([
      firstResource.id, firstResource.id, null, null,
    ]);

    // 非接口共享资源点击：先 pin downstream 再 onNode 切证据源码，传真实 flow 文件/行与消歧标签。
    onNode.mockClear();
    onPinNode.mockClear();
    clickHost(firstResourceButton);
    expect(onPinNode).toHaveBeenCalledTimes(1);
    expect(onPinNode).toHaveBeenCalledWith(firstResource.id, "downstream");
    expect(onNode).toHaveBeenCalledTimes(1);
    expect(onPinNode.mock.invocationCallOrder[0]!).toBeLessThan(onNode.mock.invocationCallOrder[0]!);
    expect(onNode.mock.calls[0]![0]).toMatchObject({
      id: firstResource.flowNode.id,
      file: firstResource.flowNode.file,
      line: firstResource.flowNode.line,
      label: firstResource.label,
    });

    // 差异缺失接口：hover/focus 与画布一致，点击保留 group.group.id 而不是 recipe 里的旧组。
    const deviationLinks = collectHosts(tree, (el) => (
      typeof el.props.className === "string" && el.props.className.includes("contract-deviation-links")
    ))[0]!;
    const missingButton = collectHosts(deviationLinks, (el) => el.type === "button")[0]!;
    onHoverNode.mockClear();
    (missingButton.props.onFocus as () => void)();
    (missingButton.props.onBlur as () => void)();
    expect(onHoverNode.mock.calls.map((call) => call[0])).toEqual([epGamma.id, null]);
    onRecipe.mockClear();
    clickHost(missingButton);
    expect(onRecipe.mock.calls.at(-1)![0]).toMatchObject({
      contractDisplay: "endpoint",
      contractEndpoint: epGamma.id,
      contractGroup: groupId,
    });

    // 组内接口行：主按钮与行尾 → 是兄弟节点（绝不 button 套 button），method 语义色 + shortPath。
    const endpointList = collectHosts(tree, (el) => el.props.className === "contract-group-endpoint-list")[0]!;
    const allEndpointButtons = collectHosts(endpointList, (el) => el.type === "button");
    const endpointButtons = collectHosts(endpointList, (el) => (
      typeof el.props.className === "string" && el.props.className.includes("contract-group-endpoint-main")
    ));
    const openButtons = collectHosts(endpointList, (el) => (
      el.props.className === "contract-group-endpoint-open"
    ));
    expect(allEndpointButtons).toHaveLength(10);
    expect(endpointButtons).toHaveLength(5);
    expect(openButtons).toHaveLength(5);
    const listItems = collectHosts(endpointList, (el) => el.type === "li");
    expect(listItems).toHaveLength(5);
    for (const item of listItems) {
      const directChildren = Children.toArray(item.props.children);
      expect(directChildren).toHaveLength(2);
      for (const child of directChildren) expect(isValidElement(child) && child.type === "button").toBe(true);
    }
    expect(collectHosts(Children.toArray(endpointButtons[0]!.props.children), (el) => el.type === "button")).toHaveLength(0);
    expect(html).toContain('class="contract-method-tag method-post">POST</span>');
    expect(html).toContain('class="contract-method-tag method-get">GET</span>');
    expect(textOf(endpointButtons[0])).not.toContain(epBeta.id);

    const betaButton = endpointButtons.find((button) => textOf(button).includes("group-beta"))!;
    const betaOpen = openButtons.find((button) => String(button.props["aria-label"]).includes("group-beta"))!;
    expect(betaOpen).toBeDefined();
    expect(String(betaOpen.props["aria-label"])).toContain("单接口契约图");
    expect(String(betaOpen.props["aria-label"])).not.toContain("单接口流向");
    expect(String(betaOpen.props["aria-label"])).not.toContain(epBeta.id);
    expect(textOf(betaOpen)).toBe("→");

    onHoverNode.mockClear();
    (betaButton.props.onMouseEnter as () => void)();
    (betaButton.props.onMouseLeave as () => void)();
    (betaButton.props.onFocus as () => void)();
    (betaButton.props.onBlur as () => void)();
    expect(onHoverNode.mock.calls.map((call) => call[0])).toEqual([epBeta.id, null, epBeta.id, null]);

    // 主行单击/键盘 click 只 pin 接口 + 静默 Inspector，不进 L3；双击主行进 L3 且带当前 group.group.id。
    onRecipe.mockClear();
    onPinNode.mockClear();
    onInspectNode.mockClear();
    clickHost(betaButton);
    expect(onRecipe).not.toHaveBeenCalled();
    expect(onPinNode).toHaveBeenCalledTimes(1);
    expect(onPinNode).toHaveBeenCalledWith(epBeta.id, "endpoint");
    expect(onInspectNode).toHaveBeenCalledTimes(1);
    expect(onInspectNode).toHaveBeenCalledWith(inspectorFromEndpoint(epBeta));
    expect(onNode).not.toHaveBeenCalledWith(expect.objectContaining({ id: epBeta.id, kind: "api_endpoint" }));

    (betaButton.props.onDoubleClick as () => void)();
    expect(onRecipe).toHaveBeenCalledTimes(1);
    expect(onRecipe.mock.calls[0]![0]).toMatchObject({
      contractDisplay: "endpoint",
      contractEndpoint: epBeta.id,
      contractGroup: groupId,
    });

    // 行尾独立 → 单击进 L3 并阻止冒泡，不触发 pin。
    onRecipe.mockClear();
    onPinNode.mockClear();
    const stopPropagation = vi.fn();
    (betaOpen.props.onClick as (event: { stopPropagation(): void }) => void)({ stopPropagation });
    expect(stopPropagation).toHaveBeenCalledTimes(1);
    expect(onPinNode).not.toHaveBeenCalled();
    expect(onRecipe).toHaveBeenCalledTimes(1);
    expect(onRecipe.mock.calls[0]![0]).toMatchObject({
      contractDisplay: "endpoint",
      contractEndpoint: epBeta.id,
      contractGroup: groupId,
    });

    // pinned 行 active 样式与 aria-pressed（列表换走前的状态表达）。
    const pinnedTree = renderGroupDossierTree({ ...props, pinnedNodeId: epBeta.id });
    const pinnedRow = collectHosts(pinnedTree, (el) => (
      typeof el.props.className === "string" && el.props.className.includes("contract-group-endpoint-main")
        && textOf(el).includes("group-beta")
    ))[0]!;
    expect(pinnedRow.props.className).toContain("is-pinned");
    expect(pinnedRow.props["aria-pressed"]).toBe(true);

    // 只有真实 dangling 行一个红点；共享资源与共性差异区块不含 danger 类或文案染色。
    expect(html.match(/contract-signal-dot tone-danger/g)).toHaveLength(1);
    const orphanButton = endpointButtons.find((button) => textOf(button).includes("group-orphan"))!;
    expect(orphanButton.props.className ?? "").not.toContain("danger");
    expect(collectHosts(orphanButton, (el) => typeof el.props.className === "string" && el.props.className.includes("tone-danger")))
      .toHaveLength(0);
    const deviationSection = collectHosts(tree, (el) => el.props["aria-label"] === "同组共性差异")[0]!;
    const sharedSection = collectHosts(tree, (el) => el.props["aria-label"] === "共享下游资源")[0]!;
    expect(textOf(deviationSection)).not.toContain("danger");
    expect(JSON.stringify(sharedSection.props)).not.toContain("danger");

    // 空文件或 0 行时不显示 “:0” 或空 <small> 伪位置。
    const tweakedResources = [
      { ...model.sharedResources[0]!, file: "", line: 0, flowNode: { ...model.sharedResources[0]!.flowNode, file: "", line: 0 } },
      { ...model.sharedResources[1]!, file: "src/a.rs", line: 0, flowNode: { ...model.sharedResources[1]!.flowNode, file: "src/a.rs", line: 0 } },
    ];
    const tweakedModel = { ...model, sharedResources: tweakedResources };
    const tweakedTree = renderGroupDossierTree({ ...props, model: tweakedModel });
    const tweakedHtml = renderToStaticMarkup(<ContractGroupDossier {...props} model={tweakedModel} />);
    expect(tweakedHtml).not.toContain(":0");
    const tweakedList = collectHosts(tweakedTree, (el) => el.props.className === "contract-group-resource-list")[0]!;
    const tweakedButtons = collectHosts(tweakedList, (el) => el.type === "button");
    expect(collectHosts(tweakedButtons[0]!, (el) => el.type === "small")).toHaveLength(0);
    expect(textOf(collectHosts(tweakedButtons[1]!, (el) => el.type === "small")[0])).toBe("src/a.rs");

    // 空共享/空差异不渲染空区块；组内 0 接口区块也不渲染（由上层空态负责）。
    const noSharedHtml = renderToStaticMarkup(
      <ContractGroupDossier {...props} model={{ ...model, deviations: [], sharedResources: [] }} />,
    );
    expect(noSharedHtml).not.toContain('aria-label="同组共性差异"');
    expect(noSharedHtml).not.toContain('aria-label="共享下游资源"');
    expect(noSharedHtml).toContain('aria-label="组内接口"');
    const zeroEndpointsHtml = renderToStaticMarkup(
      <ContractGroupDossier {...props} model={{ ...model, deviations: [], sharedResources: [], groupEndpoints: [] }} />,
    );
    expect(zeroEndpointsHtml).not.toContain('aria-label="组内接口"');
    outlineHookHarness.reset();
  });

  it("组内接口行单击延迟窗口只锁一次；快速双击取消单击 pin 直接进 L3；行尾点击取消待执行单击", () => {
    vi.useFakeTimers();
    outlineHookHarness.reset();
    try {
      const view = diagnosticView();
      const endpoints = [ordersEndpoint, orphanEndpoint];
      const model = buildContractGroupGraph(endpoints);
      const group = {
        group: salesGroup,
        endpoints,
        downstreamServiceCount: model.sharedResourceCount,
      };
      const onRecipe = vi.fn();
      const onNode = vi.fn();
      const onPinNode = vi.fn();
      const onInspectNode = vi.fn();
      const props = {
        group,
        model,
        recipe: recipeForContractGroup(contractsRecipe(), salesGroup.id),
        onRecipe,
        onNode,
        onHoverNode: noop,
        onPinNode,
        onInspectNode,
      };
      const renderRow = (index = 0) => {
        const tree = renderGroupDossierTree(props);
        const list = collectHosts(tree, (el) => el.props.className === "contract-group-endpoint-list")[0]!;
        const mains = collectHosts(list, (el) => (
          typeof el.props.className === "string" && el.props.className.includes("contract-group-endpoint-main")
        ));
        const opens = collectHosts(list, (el) => el.props.className === "contract-group-endpoint-open");
        return { main: mains[index]!, open: opens[index]! };
      };
      const invokeClick = (btn: ReactElement<HostNodeProps>, detail: number) => {
        (btn.props.onClick as (event: { detail: number; stopPropagation(): void }) => void)({ detail, stopPropagation: noop });
      };

      // 鼠标单击（detail=1）：不在当前 tick 换走列表，超过窗口后只锁一次且不进 L3。
      const single = renderRow(0);
      invokeClick(single.main, 1);
      expect(onPinNode).not.toHaveBeenCalled();
      vi.advanceTimersByTime(CONTRACT_ROW_SINGLE_CLICK_DELAY_MS + 20);
      expect(onPinNode).toHaveBeenCalledTimes(1);
      expect(onPinNode).toHaveBeenCalledWith(ordersEndpoint.id, "endpoint");
      expect(onInspectNode).toHaveBeenCalledTimes(1);
      expect(onRecipe).not.toHaveBeenCalled();

      // 快速双击（detail=1 -> detail=2 -> dblclick）：单击 pin 被取消，只写一次 L3 recipe。
      onPinNode.mockClear();
      onInspectNode.mockClear();
      onRecipe.mockClear();
      const dbl = renderRow(1);
      invokeClick(dbl.main, 1);
      invokeClick(dbl.main, 2);
      (dbl.main.props.onDoubleClick as () => void)();
      vi.advanceTimersByTime(CONTRACT_ROW_SINGLE_CLICK_DELAY_MS * 2);
      expect(onPinNode).not.toHaveBeenCalled();
      expect(onInspectNode).not.toHaveBeenCalled();
      expect(onRecipe).toHaveBeenCalledTimes(1);
      expect(onRecipe).toHaveBeenCalledWith(
        recipeForContractEndpoint(props.recipe, orphanEndpoint.id, salesGroup.id),
      );

      // 先点主行再点行尾 →：待执行的单击 pin 被取消，只执行行尾 L3 跳转。
      onRecipe.mockClear();
      const combo = renderRow(0);
      invokeClick(combo.main, 1);
      (combo.open.props.onClick as (event: { stopPropagation(): void }) => void)({ stopPropagation: noop });
      vi.advanceTimersByTime(CONTRACT_ROW_SINGLE_CLICK_DELAY_MS * 2);
      expect(onPinNode).not.toHaveBeenCalled();
      expect(onRecipe).toHaveBeenCalledTimes(1);
      expect(onRecipe).toHaveBeenCalledWith(
        recipeForContractEndpoint(props.recipe, ordersEndpoint.id, salesGroup.id),
      );
      expect(view).toBeDefined();
    } finally {
      outlineHookHarness.reset();
      vi.useRealTimers();
    }
  });

  it("L2 锁定接口原地显示完整接口档案（payload 与主 projection fallback 一致），顶部操作与返回语义精确", () => {
    outlineHookHarness.reset();
    try {
      const view = diagnosticView();
      const groupRecipe = recipeForContractGroup(contractsRecipe(), salesGroup.id);
      const payload: L2GroupPayloadFixture = {
        group: salesGroup,
        endpoints: [ordersEndpoint],
        contractSearch: groupRecipe.contractSearch,
        contractProtocols: groupRecipe.contractProtocols,
        contractSignal: groupRecipe.contractSignal,
        status: "ready",
        message: null,
      };

      for (const l2GroupData of [payload, null] as const) {
        const onRecipe = vi.fn();
        const onNode = vi.fn();
        const onClearPinnedNode = vi.fn();
        const onPinNode = vi.fn();
        const onInspectNode = vi.fn();
        const props = {
          view,
          recipe: groupRecipe,
          onRecipe,
          onNode,
          onClearPinnedNode,
          onPinNode,
          onInspectNode,
          pinnedNodeId: ORDER_ENDPOINT_ID,
          l2GroupData,
        };

        const html = renderToStaticMarkup(<ContractDossierPanel {...props} />);
        expect(html).toContain('class="contract-dossier is-locked-in-group"');
        expect(html).toContain('aria-label="接口档案"');
        expect(html).toContain("← 分组档案");
        expect(html).toContain("单接口契约图 →");
        expect(html).not.toContain("单接口流向");
        expect(html).toContain("展开执行流 →");
        expect(html).toContain("contract-type-groups");
        for (const dim of ["evidence", "signature", "callers", "effects", "similar"]) {
          expect(html).toContain(`data-dim="${dim}"`);
        }
        expect(html).not.toContain("← 返回分组共享下游图");
        expect(html).not.toContain("contract-back-group");
        expect(html).not.toContain('aria-label="分组档案"');
        expect(pinnedEndpointInContractGroup(view, groupRecipe, l2GroupData, ORDER_ENDPOINT_ID)?.id).toBe(ORDER_ENDPOINT_ID);

        const panelTree = renderDossierPanelTree(props);
        const endpointElements = collectHosts(panelTree, (el) => el.type === ContractEndpointDossier);
        expect(endpointElements).toHaveLength(1);
        const dossierProps = endpointElements[0]!.props as unknown as Parameters<typeof ContractEndpointDossier>[0];
        expect(dossierProps.endpoint.id).toBe(ORDER_ENDPOINT_ID);
        expect(dossierProps.lockedInGroup).toBe(true);
        expect(dossierProps.onBackGroup).toBeUndefined();

        const fullTree = renderDossierTree(dossierProps);
        const buttons = collectHosts(fullTree, (el) => el.type === "button");
        const backButton = buttons.find((button) => textOf(button).trim() === "← 分组档案")!;
        const flowButton = buttons.find((button) => textOf(button).trim() === "单接口契约图 →")!;
        expect(backButton).toBeDefined();
        expect(flowButton).toBeDefined();

        clickHost(backButton);
        expect(onClearPinnedNode).toHaveBeenCalledTimes(1);
        expect(onRecipe).not.toHaveBeenCalled();

        clickHost(flowButton);
        expect(onClearPinnedNode).toHaveBeenCalledTimes(1); // → 只进 L3，不解组语义回调
        expect(onRecipe).toHaveBeenCalledTimes(1);
        expect(onRecipe.mock.calls[0]![0]).toMatchObject(
          recipeForContractEndpoint(groupRecipe, ORDER_ENDPOINT_ID, salesGroup.id),
        );

        // 锁定态内点击源码/DTO 仍保留既有 Inspector 回调。
        const sourceButton = buttons.find((button) => textOf(button).includes("src/api/orders.rs:10"))!;
        clickHost(sourceButton);
        expect(onNode).toHaveBeenCalledWith(inspectorFromEndpoint(ordersEndpoint));
      }

      // 当前组是 publicGroup（第二组）：pin 其中接口命中 orphan，不取第一组 sales 的接口。
      const publicRecipe = recipeForContractGroup(contractsRecipe(), publicGroup.id);
      const orphanPinnedProps = {
        view,
        recipe: publicRecipe,
        onRecipe: noop,
        onNode: noop,
        pinnedNodeId: ORPHAN_ID,
      };
      expect(pinnedEndpointInContractGroup(view, publicRecipe, null, ORPHAN_ID)?.id).toBe(ORPHAN_ID);
      const orphanPinnedHtml = renderToStaticMarkup(<ContractDossierPanel {...orphanPinnedProps} />);
      expect(orphanPinnedHtml).toContain("is-locked-in-group");
      expect(orphanPinnedHtml).toContain("/api/public/hook");
      expect(orphanPinnedHtml).not.toContain("/api/orders</code>");

      // pin 其它组接口、被信号/搜索/协议筛选排除或 pin 下游节点时都不冒充接口档案。
      expect(pinnedEndpointInContractGroup(view, publicRecipe, null, ORDER_ENDPOINT_ID)).toBeNull();
      const crossGroupHtml = renderToStaticMarkup(
        <ContractDossierPanel {...orphanPinnedProps} pinnedNodeId={ORDER_ENDPOINT_ID} />,
      );
      expect(crossGroupHtml).toContain('aria-label="分组档案"');
      expect(crossGroupHtml).not.toContain("is-locked-in-group");

      const signalFiltered = { ...publicRecipe, contractSignal: "dangling" as const };
      expect(pinnedEndpointInContractGroup(view, signalFiltered, null, ORPHAN_ID)).toBeNull();
      expect(pinnedEndpointInContractGroup(view, signalFiltered, null, DANGLING_ID)?.id).toBe(DANGLING_ID);
      expect(pinnedEndpointInContractGroup(view, { ...publicRecipe, contractSearch: "ghost" }, null, ORPHAN_ID)).toBeNull();
      expect(pinnedEndpointInContractGroup(view, { ...groupRecipe, contractProtocols: ["rpc"] }, null, ORDER_ENDPOINT_ID)).toBeNull();
      expect(pinnedEndpointInContractGroup(view, groupRecipe, null, "table:orders")).toBeNull();

      // 即使误传 L3 onBackGroup，lockedInGroup 也绝不显示底部 L3 返回按钮；L3 原行为不变。
      const guardedLockedHtml = renderToStaticMarkup(
        <ContractEndpointDossier
          endpoint={ordersEndpoint}
          view={view}
          onNode={noop}
          onExpandFlow={noop}
          lockedInGroup
          onBackGroup={noop}
        />,
      );
      expect(guardedLockedHtml).not.toContain("← 返回分组共享下游图");
      expect(guardedLockedHtml).toContain("← 分组档案");
    } finally {
      outlineHookHarness.reset();
    }
  });

  it("接口档案只为能反查到真实表/事件节点 ID 的资源生成跨视图按钮", () => {
    const view = diagnosticView();
    const html = renderToStaticMarkup(
      <ContractDossierPanel
        view={view}
        recipe={recipeForContractEndpoint(contractsRecipe(), ORDER_ENDPOINT_ID, salesGroup.id)}
        onRecipe={noop}
        onNode={noop}
      />,
    );
    expect(html).not.toContain("data-target-id");
    expect(html).not.toContain("table:orders");
    expect(html).not.toContain("event:orders.created");
    expect(html).toContain("在数据模型中查看 orders");
    expect(html).toContain("在异步事件中查看 orders.created");

    const unmappedEndpoint: ContractEndpointCard = {
      ...ordersEndpoint,
      effects: {
        ...ordersEndpoint.effects,
        reads_tables: [
          ...ordersEndpoint.effects.reads_tables,
          { resource: "unmapped_table", modality: "may" },
        ],
        emits_events: [
          ...ordersEndpoint.effects.emits_events,
          { resource: "missing.topic", modality: "may" },
        ],
      },
      flow: {
        ...ordersEndpoint.flow,
        nodes: [
          ...ordersEndpoint.flow.nodes,
          {
            id: "effect:endpoint:db_read:unmapped_table",
            label: "unmapped_table",
            kind: "unknown",
            role: "table",
            file: "",
            line: 0,
            is_test: false,
          },
          {
            id: "effect:endpoint:event_emit:missing.topic",
            label: "missing.topic",
            kind: "unknown",
            role: "event",
            file: "",
            line: 0,
            is_test: false,
          },
        ],
      },
    };
    expect(contractTableIdForResource(unmappedEndpoint, "unmapped_table")).toBeNull();
    expect(contractEventIdForResource(unmappedEndpoint, "missing.topic")).toBeNull();
    const unmappedHtml = renderToStaticMarkup(
      <ContractEndpointDossier
        endpoint={unmappedEndpoint}
        view={view}
        onNode={noop}
        onExpandFlow={noop}
        onOpenTable={noop}
        onOpenEvent={noop}
      />,
    );
    expect(unmappedHtml).toContain('<span class="contract-effect-item reads"><code>unmapped_table</code>');
    expect(unmappedHtml).toContain('<span class="contract-effect-item events"><code>missing.topic</code>');
    expect(unmappedHtml).not.toContain("data-target-id");
    expect(unmappedHtml).not.toContain("effect:endpoint:");
    expect(unmappedHtml).not.toContain("在数据模型中查看 unmapped_table");
  });

  it("L3 接口档案不复读 DTO；L2 锁定态 DTO 胶囊按 role 分组（入参/返回/错误/引用），旧数据缺 role 归引用且 summary 仅作小注", () => {
    const legacyType = {
      id: "src/types.rs::LegacyPayload",
      label: "LegacyPayload",
      kind: "struct",
      file: "src/types.rs",
      line: 60,
      summary: "legacy: bool",
    } as unknown as ContractEndpointCard["referenced_types"][number];
    const typed: ContractEndpointCard = {
      ...ordersEndpoint,
      referenced_types: [
        { id: "src/types.rs::ListOrdersQuery", label: "ListOrdersQuery", kind: "struct", file: "src/types.rs", line: 20, role: "request", summary: "page: u32, size: u32" },
        { id: "src/types.rs::OrderPage", label: "OrderPage", kind: "struct", file: "src/types.rs", line: 30, role: "response", summary: "items: Vec<Order>" },
        { id: "src/types.rs::OrderError", label: "OrderError", kind: "enum", file: "src/types.rs", line: 40, role: "error", summary: "NotFound, Conflict(String)" },
        { id: "src/types.rs::Order", label: "Order", kind: "struct", file: "src/types.rs", line: 4, role: "reference", summary: null },
        legacyType,
      ],
    };
    // L3 态（未锁定）不渲染类型清单/摘要，即便只靠 referenced_types 也不能造出签名节。
    const l3Html = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={typed} view={diagnosticView()} onNode={noop} onExpandFlow={noop} />,
    );
    expect(l3Html).not.toContain("contract-type-groups");
    expect(l3Html).not.toContain("contract-type-chip");
    expect(l3Html).not.toContain("ListOrdersQuery");
    expect(l3Html).not.toContain("legacy: bool");
    expect(l3Html).toContain('data-dim="signature"'); // ordersEndpoint 仍有真实完整签名

    // 仅 referenced_types、没有任何签名来源的端点在 L3 不造空签名节；L2 锁定态才显示类型清单。
    const typesOnly: ContractEndpointCard = { ...typed, signature: "unresolved_endpoint", handler_signatures: [] };
    const typesOnlyL3 = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={typesOnly} view={diagnosticView()} onNode={noop} onExpandFlow={noop} />,
    );
    expect(typesOnlyL3).not.toContain('data-dim="signature"');
    expect(typesOnlyL3).not.toContain("contract-type");
    const typesOnlyLocked = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={typesOnly} view={diagnosticView()} onNode={noop} onExpandFlow={noop} lockedInGroup />,
    );
    expect(typesOnlyLocked).toContain('data-dim="signature"');
    expect(typesOnlyLocked).toContain("contract-type-groups");

    const html = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={typed} view={diagnosticView()} onNode={noop} onExpandFlow={noop} lockedInGroup />,
    );
    const groupOf = (role: string) => html.match(
      new RegExp(`<div class="contract-type-group role-${role}">([\\s\\S]*?)<\\/div>`),
    )?.[1] ?? "";
    expect(html).toContain("contract-type-groups");
    const requestHtml = groupOf("request");
    const responseHtml = groupOf("response");
    const errorHtml = groupOf("error");
    const referenceHtml = groupOf("reference");
    expect(html.indexOf("contract-type-group role-request")).toBeLessThan(html.indexOf("contract-type-group role-response"));
    expect(html.indexOf("contract-type-group role-response")).toBeLessThan(html.indexOf("contract-type-group role-error"));
    expect(html.indexOf("contract-type-group role-error")).toBeLessThan(html.indexOf("contract-type-group role-reference"));
    expect(requestHtml).toContain(">入参<");
    expect(requestHtml).toContain("ListOrdersQuery");
    expect(requestHtml).toContain("结构体");
    expect(requestHtml).toContain('title="src/types.rs:20"');
    expect(requestHtml).toContain('class="contract-type-summary"');
    expect(requestHtml).toContain("page: u32, size: u32");
    expect(requestHtml).not.toContain("OrderPage");
    expect(responseHtml).toContain(">返回<");
    expect(responseHtml).toContain("OrderPage");
    expect(responseHtml).toContain("items: Vec&lt;Order&gt;");
    expect(errorHtml).toContain(">错误<");
    expect(errorHtml).toContain("OrderError");
    expect(errorHtml).toContain("枚举");
    expect(errorHtml).not.toContain("danger");
    expect(errorHtml).not.toContain("tone-risk");
    expect(referenceHtml).toContain(">引用<");
    expect(referenceHtml).toContain("Order");
    expect(referenceHtml).toContain("LegacyPayload");
    expect(referenceHtml).toContain("legacy: bool");

    // 只出现非空分组：只有 request + error 时不渲染返回/引用分组。
    const partial: ContractEndpointCard = {
      ...typed,
      referenced_types: typed.referenced_types.filter((type) => type.role === "request" || type.role === "error"),
    };
    const partialHtml = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={partial} view={diagnosticView()} onNode={noop} onExpandFlow={noop} lockedInGroup />,
    );
    expect(partialHtml).toContain("contract-type-group role-request");
    expect(partialHtml).toContain("contract-type-group role-error");
    expect(partialHtml).not.toContain("contract-type-group role-response");
    expect(partialHtml).not.toContain("contract-type-group role-reference");

    // 全部为旧数据（缺 role）时全部归引用，不凭类型名或 label 猜角色。
    const legacyOnly: ContractEndpointCard = { ...typed, referenced_types: [legacyType] };
    const legacyHtml = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={legacyOnly} view={diagnosticView()} onNode={noop} onExpandFlow={noop} lockedInGroup />,
    );
    expect(legacyHtml).toContain("contract-type-group role-reference");
    expect(legacyHtml).not.toContain("contract-type-group role-request");
    expect(legacyHtml).not.toContain("contract-type-group role-error");
    expect(legacyHtml).toContain("LegacyPayload");
    expect(legacyHtml).toContain("legacy: bool");
  });

  it("接口档案对象头防裁切：动作容器含状态标签与完整「展开执行流 →」，L2 锁定双按钮文案完整；DOM 结构锁守卫", () => {
    const view = diagnosticView();
    const html = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={ordersEndpoint} view={view} onNode={noop} onExpandFlow={noop} />,
    );
    expect(html).toContain('class="contract-detail-head"');
    const actions = html.match(/<div class="contract-dossier-actions">([\s\S]*?)<\/div>/)?.[1] ?? "";
    expect(actions).toContain("contract-health-tag");
    expect(actions).toMatch(/<button[^>]*class="contract-expand-flow"[^>]*>展开执行流 →<\/button>/);
    expect(actions).not.toContain("…");
    expect(actions).not.toContain("...");
    // 状态标签在按钮之前，按钮是独立不收缩的 flex 子项（CSS 见 contractsView.css / workbenchLayoutContract 守卫）。
    expect(actions.indexOf('class="contract-health-tag')).toBeGreaterThanOrEqual(0);
    expect(actions.indexOf('class="contract-health-tag')).toBeLessThan(actions.indexOf('class="contract-expand-flow"'));
    // 动作按钮不在标题 flex 行里，不与长路径抢占宽度。
    const title = html.match(/<div class="contract-dossier-title">([\s\S]*?)<\/div>/)?.[1] ?? "";
    expect(title).not.toContain("contract-expand-flow");
    expect(title).not.toContain("contract-dossier-actions");

    // L2 原地锁定态：两个操作按钮文字与箭头完整、各自独立可换行。
    const locked = renderToStaticMarkup(
      <ContractEndpointDossier
        endpoint={ordersEndpoint}
        view={view}
        onNode={noop}
        onExpandFlow={noop}
        lockedInGroup
        onBackToGroup={noop}
        onOpenEndpointFlow={noop}
      />,
    );
    const lockedActions = locked.match(/<div class="contract-locked-actions"[^>]*>([\s\S]*?)<\/div>/)?.[1] ?? "";
    expect(lockedActions).toMatch(/<button[^>]*class="contract-locked-back"[^>]*>← 分组档案<\/button>/);
    expect(lockedActions).toMatch(/<button[^>]*class="contract-locked-flow"[^>]*>单接口契约图 →<\/button>/);
    expect(lockedActions).not.toContain("…");
    expect(locked).toContain("展开执行流 →");

    // 长路径/签名容器允许任意断行（CSS 声明守卫：contractsView.css 的 overflow-wrap:anywhere 与 min-width:0）。
    const css = readFileSync(new URL("./contractsView.css", import.meta.url), "utf8");
    expect(css).toMatch(/\.contract-dossier \.contract-dossier-actions\s*\{[^}]*display:\s*flex[^}]*flex-wrap:\s*wrap[^}]*min-width:\s*0[^}]*max-width:\s*100%/s);
    expect(css).toMatch(/\.contract-dossier \.contract-dossier-actions > \.contract-health-tag\s*\{[^}]*flex:\s*0 0 auto[^}]*flex-shrink:\s*0[^}]*white-space:\s*nowrap/s);
    expect(css).toMatch(/\.contract-dossier \.contract-expand-flow\s*\{[^}]*flex:\s*0 0 auto[^}]*flex-shrink:\s*0[^}]*max-width:\s*100%[^}]*white-space:\s*nowrap/s);
    expect(css).toMatch(/\.contract-dossier-title > strong,\s*\.contract-dossier-title > code\s*\{[^}]*overflow-wrap:\s*anywhere/s);
    expect(css).toMatch(/\.contract-locked-actions\s*\{[^}]*flex-wrap:\s*wrap/s);
    expect(css).toMatch(/\.contract-locked-actions button\s*\{[^}]*flex:\s*0 0 auto[^}]*white-space:\s*nowrap/s);
  });

  it("接口档案区分生产调用方与测试引用：测试来自真实 is_test caller 与真实出边，点击精确调用行且不污染生产列表", () => {
    const view = diagnosticView();
    const testHandlerCaller = flowNode({
      id: "tests/orders_test.rs::test_list_orders",
      label: "test_list_orders",
      kind: "function",
      role: "caller",
      file: "tests/orders_test.rs",
      line: 5,
      is_test: true,
      signature: "fn test_list_orders()",
    });
    const testEndpointCaller = flowNode({
      id: "tests/orders_test.rs::test_http_list",
      label: "test_http_list",
      kind: "function",
      role: "caller",
      file: "tests/orders_test.rs",
      line: 31,
      is_test: true,
      signature: "fn test_http_list()",
    });
    const endpointWithTests: ContractEndpointCard = {
      ...ordersEndpoint,
      caller_count: 1,
      test_caller_count: 2,
      flow: {
        nodes: [...ordersEndpoint.flow.nodes, testHandlerCaller, testEndpointCaller],
        edges: [
          ...ordersEndpoint.flow.edges,
          flowEdge({
            src: testHandlerCaller.id,
            dst: ORDER_HANDLER_ID,
            relation: "calls",
            file: "tests/orders_test.rs",
            line: 24,
            call_count: 2,
            occurrences: [
              { file: "tests/orders_test.rs", line: 24 },
              { file: "tests/orders_test.rs", line: 18 },
            ],
          }),
          flowEdge({
            src: testEndpointCaller.id,
            dst: ORDER_ENDPOINT_ID,
            relation: "calls_endpoint",
            file: "tests/orders_test.rs",
            line: 38,
          }),
        ],
      },
    };
    // 真实测试引用证据只认 is_test 与真实出边；聚合边取稳定排序首个真实行，不落测试函数定义行。
    const evidence = contractTestCallerEvidence(endpointWithTests);
    expect(evidence.map((item) => [item.caller.label, item.file, item.line])).toEqual([
      ["test_list_orders", "tests/orders_test.rs", 18],
      ["test_http_list", "tests/orders_test.rs", 38],
    ]);
    expect(inspectorFromTestCallerEvidence(evidence[0]!)).toMatchObject({
      id: testHandlerCaller.id,
      file: "tests/orders_test.rs",
      line: 18,
      end_line: 18,
      signature: "fn test_list_orders()",
    });
    expect(inspectorFromTestCallerEvidence(evidence[0]!).line).not.toBe(5);
    expect(contractCallerEvidence(view, ORDER_ENDPOINT_ID).map((item) => item.party.label)).toEqual(["listOrders"]);

    const html = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={endpointWithTests} view={view} onNode={noop} onExpandFlow={noop} />,
    );
    expect(html).toContain("调用方与测试引用");
    const sectionStart = html.indexOf('data-dim="callers"');
    const sectionEnd = html.indexOf("</section>", sectionStart);
    const callerSection = html.slice(sectionStart, sectionEnd);
    expect(callerSection).toContain('<span class="contract-section-count tabular">1</span>');
    expect(callerSection).toContain('<span class="contract-section-count tabular">2 测试</span>');
    const prodStart = callerSection.indexOf("contract-caller-group is-production");
    const testStart = callerSection.indexOf("contract-caller-group is-test-group");
    expect(prodStart).toBeGreaterThan(-1);
    expect(testStart).toBeGreaterThan(prodStart);
    const prodSegment = callerSection.slice(prodStart, testStart);
    const testSegment = callerSection.slice(testStart);
    expect(prodSegment).toContain(">生产调用方<");
    expect(prodSegment).toContain('class="contract-caller"');
    expect(prodSegment).toContain("listOrders");
    expect(prodSegment).toContain("web/src/api.ts:9");
    expect(prodSegment).not.toContain("is-test-caller");
    expect(prodSegment).not.toContain("test_list_orders");
    expect(prodSegment).not.toContain("tests/orders_test.rs");
    expect(testSegment).toContain(">测试引用<");
    expect(testSegment).toContain('class="contract-caller is-test-caller"');
    expect(testSegment).toContain("contract-test-tag");
    expect(testSegment).toContain(">测试<");
    expect(testSegment).toContain("test_list_orders");
    expect(testSegment).toContain("tests/orders_test.rs:18");
    expect(testSegment).toContain("test_http_list");
    expect(testSegment).toContain("tests/orders_test.rs:38");
    expect(testSegment).not.toContain("listOrders<");
    expect(testSegment).not.toContain("web/src/api.ts");
    expect(testSegment).not.toContain("tone-danger");
    expect(testSegment).not.toContain("danger");

    outlineHookHarness.reset();
    try {
      const onNode = vi.fn();
      const tree = renderDossierTree({
        endpoint: endpointWithTests,
        view,
        onNode,
        onExpandFlow: noop,
      });
      const buttons = collectHosts(tree, (el) => el.type === "button");
      const testButtons = buttons.filter((el) => String(el.props.className).includes("is-test-caller"));
      expect(testButtons).toHaveLength(2);
      expect(textOf(testButtons[0])).toContain("test_list_orders");
      expect(textOf(testButtons[0])).toContain("tests/orders_test.rs:18");
      clickHost(testButtons[0]!);
      expect(onNode.mock.calls.at(-1)![0]).toMatchObject({
        id: testHandlerCaller.id,
        file: "tests/orders_test.rs",
        line: 18,
        end_line: 18,
      });
      clickHost(testButtons[1]!);
      expect(onNode.mock.calls.at(-1)![0]).toMatchObject({
        id: testEndpointCaller.id,
        file: "tests/orders_test.rs",
        line: 38,
        end_line: 38,
      });
      const prodButtons = buttons.filter((el) => el.props.className === "contract-caller");
      expect(prodButtons).toHaveLength(1);
      clickHost(prodButtons[0]!);
      expect(onNode.mock.calls.at(-1)![0]).toMatchObject({ file: "web/src/api.ts", line: 9 });
    } finally {
      outlineHookHarness.reset();
    }

    // 有真实 test_caller_count 但局部流向未含测试边：诚实说明，不伪造测试引用行。
    const noTestFlow = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={{ ...ordersEndpoint, caller_count: 0 }} view={{ ...view, edges: [] }} onNode={noop} onExpandFlow={noop} />,
    );
    expect(noTestFlow).toContain("测试引用存在，但当前局部流向未包含对应测试调用边。");
    expect(noTestFlow).not.toContain("is-test-caller");

    // 空维度整节隐藏：无生产调用方、无测试引用、无调用边时不渲染 callers 节。
    const noCallerHtml = renderToStaticMarkup(
      <ContractEndpointDossier endpoint={orphanEndpoint} view={view} onNode={noop} onExpandFlow={noop} />,
    );
    expect(noCallerHtml).not.toContain('data-dim="callers"');
    expect(noCallerHtml).not.toContain("调用方与测试引用");
  });
});
