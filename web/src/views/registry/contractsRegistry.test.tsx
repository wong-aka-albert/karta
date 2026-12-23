import { isValidElement, type ReactElement } from "react";
import { describe, expect, it, vi } from "vitest";
import type {
  ContractEndpointCard,
  ContractFlowNode,
  ContractGroupCard,
  ContractsView,
  DataClient,
} from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import type { InspectorNode } from "../../shared/ui";
import { recipeForContractEndpoint, recipeForContractGroup } from "../contracts/contractsTopology";
import { ContractsView as ContractsCanvas } from "../contracts/ContractsView";
import { ContractDossierPanel } from "../contracts/contractsDiagnostic";
import { VIEW_MODULES, type ViewModuleEnvironment } from "./index";

function makeEndpoint(
  id: string,
  path: string,
  groupId: string,
  extraFlowNodes: ContractFlowNode[] = [],
): ContractEndpointCard {
  const endpointNode: ContractFlowNode = {
    id,
    label: `GET ${path}`,
    kind: "api_endpoint",
    role: "endpoint",
    file: `src/routes/${groupId}.rs`,
    line: 12,
    signature: null,
    is_test: false,
  };
  const handlerNode: ContractFlowNode = {
    id: `${groupId}::handler_${path.replace(/\W/g, "_")}`,
    label: "handler",
    kind: "function",
    role: "handler",
    file: endpointNode.file,
    line: 13,
    signature: null,
    is_test: false,
  };
  return {
    id,
    protocol: "http",
    method: "GET",
    path,
    label: `GET ${path}`,
    health: "connected",
    file: endpointNode.file,
    line: 12,
    caller_count: 1,
    handler_count: 1,
    domain_id: null,
    handler_signatures: ["fn handler()"],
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
      zero_in_repo_callers: false,
      zero_test_refs: false,
      no_downstream_effects: true,
      read_method_has_write_effect: null,
      cross_domain_drift: [],
      similar_endpoints: [],
    },
    deprecated: false,
    doc: null,
    group_ids: [groupId],
    flow: {
      nodes: [endpointNode, handlerNode, ...extraFlowNodes],
      edges: [
        {
          src: id,
          dst: handlerNode.id,
          relation: "handled_by",
          confidence: "EXTRACTED",
          file: endpointNode.file,
          line: 12,
          effect: null,
          modality: null,
          call_count: 1,
          occurrences: [{ file: endpointNode.file, line: 12 }],
          contract_role: null,
        },
        ...extraFlowNodes.map((node) => ({
          src: handlerNode.id,
          dst: node.id,
          relation: node.role === "table" ? ("reads_table" as const) : ("calls" as const),
          confidence: "EXTRACTED" as const,
          file: node.file,
          line: 20,
          effect: null,
          modality: null,
          call_count: 1,
          occurrences: [{ file: node.file, line: 20 }],
          contract_role: null,
        })),
      ],
    },
  };
}

function makeGroup(id: string, label: string, routeFile: string): ContractGroupCard {
  return {
    id,
    label,
    protocol: "http",
    prefix: "",
    domain_id: null,
    route_files: [routeFile],
    tables: [],
    signal_counts: { dangling: 0, read_write: 0, overlap: 0, cross_domain: 0, deprecated: 0 },
    summary: { total_endpoints: 2, connected_count: 2, dangling_client_count: 0, orphan_server_count: 0 },
  };
}

function fixture() {
  // group-a 故意排在第一位；测试当前组为 group-b 时绝不误用第一组。
  const groupA = makeGroup("group-a", "src/routes/group-a.rs", "src/routes/group-a.rs");
  const groupB = makeGroup("group-b", "src/routes/group-b.rs", "src/routes/group-b.rs");
  const sharedService: ContractFlowNode = {
    id: "src/services/shared.rs::SharedService",
    label: "SharedService",
    kind: "struct",
    role: "service",
    file: "src/services/shared.rs",
    line: 5,
    signature: null,
    is_test: false,
  };
  const epA1 = makeEndpoint("endpoint:http:GET:/a/1", "/a/1", groupA.id, [sharedService]);
  const epA2 = makeEndpoint("endpoint:http:GET:/a/2", "/a/2", groupA.id, [sharedService]);
  const epB1 = makeEndpoint("endpoint:http:GET:/b/1", "/b/1", groupB.id, [sharedService]);
  const epB2 = makeEndpoint("endpoint:http:GET:/b/2", "/b/2", groupB.id, [sharedService]);
  const view: ContractsView = {
    summary: { total_endpoints: 4, connected_count: 4, dangling_client_count: 0, orphan_server_count: 0 },
    client_groups: [],
    server_groups: [],
    groups: [groupA, groupB],
    group_edges: [],
    endpoints: [epA1, epA2, epB1, epB2],
    parties: [],
    edges: [],
    truncated: false,
    total_count: 4,
  };
  return { view, groupA, groupB, epA1, epB1, epB2, sharedService };
}

const noop = () => {};

function environment(recipe: ViewRecipe, overrides: Partial<ViewModuleEnvironment> = {}): ViewModuleEnvironment {
  return {
    client: {} as DataClient,
    theme: "light",
    recipe,
    onRecipe: noop,
    onFilters: noop,
    architecture: null,
    architectureLoading: false,
    architectureError: null,
    pendingExpansion: null,
    audit: null,
    impact: null,
    contractsProjection: null,
    contractL2GroupData: null,
    onContractL2GroupData: noop,
    dataProjection: null,
    eventsProjection: null,
    flowProjection: null,
    domainProjection: null,
    alignmentProjection: null,
    contractHoverNodeId: null,
    onContractHoverNode: noop,
    contractPinnedNodeId: null,
    onContractPinNode: noop,
    onClearContractPinnedNode: noop,
    onContractInspectNode: noop,
    domainRefresh: 0,
    domainExpandedByDomain: {},
    onToggleDomainFile: noop,
    auditFile: null,
    onAuditFile: noop,
    onNode: noop,
    onOpenInspector: noop,
    onEdge: noop,
    onArchEdge: noop,
    onEvidence: noop,
    onSource: noop,
    onImpact: noop,
    onBusinessEmpty: noop,
    onContractsData: noop,
    onDataData: noop,
    onEventsData: noop,
    onFlowData: noop,
    onDomainData: noop,
    onAlignmentData: noop,
    onDomainRefresh: noop,
    onToggleExpand: noop,
    onEnterScope: noop,
    onForceExpand: noop,
    onDismissExpansion: noop,
    onOpenInDsm: noop,
    onOpenInArch: noop,
    onDomainEdge: noop,
    onAbsentRule: noop,
    onDomainFileEdge: noop,
    ...overrides,
  };
}

function l2Payload(group: ContractGroupCard, endpoints: ContractEndpointCard[], recipe: ViewRecipe) {
  return {
    group,
    endpoints,
    contractSearch: recipe.contractSearch,
    contractProtocols: recipe.contractProtocols,
    contractSignal: recipe.contractSignal,
    status: "ready" as const,
    message: null,
  };
}

describe("contracts registry L2 pinned 映射", () => {
  it("L2 未 pin / pin 下游时 Tab 1 为分组档案；pin 当前组内接口时切为接口档案，hover 不改 label", () => {
    const fx = fixture();
    const groupRecipe = recipeForContractGroup(
      { ...defaultRecipe(), view: "contracts" },
      fx.groupB.id,
    );
    const pinEndpoint = vi.fn();
    const clearPinned = vi.fn();
    const inspectNode = vi.fn();
    const baseOverrides: Partial<ViewModuleEnvironment> = {
      contractsProjection: fx.view,
      contractL2GroupData: l2Payload(fx.groupB, [fx.epB1, fx.epB2], groupRecipe),
      onContractPinNode: pinEndpoint,
      onClearContractPinnedNode: clearPinned,
      onContractInspectNode: inspectNode,
    };

    const unpinned = VIEW_MODULES.contracts(environment(groupRecipe, baseOverrides));
    expect(unpinned.right?.label).toBe("分组档案");
    expect(unpinned.right?.initiallyActive).toBe(true);

    const pinned = VIEW_MODULES.contracts(environment(groupRecipe, {
      ...baseOverrides,
      contractPinnedNodeId: fx.epB1.id,
    }));
    expect(pinned.right?.label).toBe("接口档案");
    expect(pinned.right?.initiallyActive).toBe(true);

    // hover 另一个接口或下游不改变 pinned 驱动的右栏 label。
    const pinnedWhileHover = VIEW_MODULES.contracts(environment(groupRecipe, {
      ...baseOverrides,
      contractPinnedNodeId: fx.epB1.id,
      contractHoverNodeId: fx.epB2.id,
    }));
    expect(pinnedWhileHover.right?.label).toBe("接口档案");
    const unpinnedWhileHover = VIEW_MODULES.contracts(environment(groupRecipe, {
      ...baseOverrides,
      contractHoverNodeId: fx.epB2.id,
    }));
    expect(unpinnedWhileHover.right?.label).toBe("分组档案");

    // pin 下游节点：Tab 1 label 保持分组档案（Tab 2 证据由 evidence token 切换）。
    const downstreamPinned = VIEW_MODULES.contracts(environment(groupRecipe, {
      ...baseOverrides,
      contractPinnedNodeId: fx.sharedService.id,
    }));
    expect(downstreamPinned.right?.label).toBe("分组档案");

    const canvas = unpinned.canvas as ReactElement<Record<string, unknown>>;
    expect(isValidElement(canvas)).toBe(true);
    expect(canvas.type).toBe(ContractsCanvas);
    expect(canvas.props.pinnedNodeId).toBeNull();
    expect(canvas.props.onPinNode).toBe(pinEndpoint);
    expect(canvas.props.onClearPinnedNode).toBe(clearPinned);
    expect(canvas.props.onInspectNode).toBe(inspectNode);

    expect(isValidElement(pinned.right!.node)).toBe(true);
    const dossier = pinned.right!.node as ReactElement<Record<string, unknown>>;
    expect(dossier.type).toBe(ContractDossierPanel);
    expect(dossier.props.pinnedNodeId).toBe(fx.epB1.id);
    expect(dossier.props.onPinNode).toBe(pinEndpoint);
    expect(dossier.props.onClearPinnedNode).toBe(clearPinned);
    expect(dossier.props.onInspectNode).toBe(inspectNode);
    expect(dossier.props.onNode).toBe(environment(groupRecipe).onNode);
  });

  it("label 只精确命中当前组：不用第一组冒充、不吃跨组/筛选外 id，主 projection fallback 与 payload 一致", () => {
    const fx = fixture();
    const groupRecipe = recipeForContractGroup(
      { ...defaultRecipe(), view: "contracts" },
      fx.groupB.id,
    );

    // 无 payload：主 projection 对应当前 group-b 的成员。
    const fallbackB = VIEW_MODULES.contracts(environment(groupRecipe, {
      contractsProjection: fx.view,
      contractL2GroupData: null,
      contractPinnedNodeId: fx.epB1.id,
    }));
    expect(fallbackB.right?.label).toBe("接口档案");

    // pin 的是第一组 group-a 的接口：当前 group-b 未锁定该接口，label 仍是分组档案。
    const wrongGroup = VIEW_MODULES.contracts(environment(groupRecipe, {
      contractsProjection: fx.view,
      contractL2GroupData: null,
      contractPinnedNodeId: fx.epA1.id,
    }));
    expect(wrongGroup.right?.label).toBe("分组档案");

    // payload 属于当前组但 endpoints 不含跨组接口。
    const payloadWrong = VIEW_MODULES.contracts(environment(groupRecipe, {
      contractsProjection: fx.view,
      contractL2GroupData: l2Payload(fx.groupB, [fx.epB1, fx.epB2], groupRecipe),
      contractPinnedNodeId: fx.epA1.id,
    }));
    expect(payloadWrong.right?.label).toBe("分组档案");

    // payload group 或筛选键陈旧时回主 projection 当前组筛选成员，且仍只接受当前组。
    const stalePayload = VIEW_MODULES.contracts(environment(
      { ...groupRecipe, contractSearch: "b/2" },
      {
        contractsProjection: fx.view,
        contractL2GroupData: l2Payload(fx.groupB, [fx.epB1, fx.epB2], groupRecipe),
        contractPinnedNodeId: fx.epB1.id,
      },
    ));
    expect(stalePayload.right?.label).toBe("分组档案");

    const staleStillVisible = VIEW_MODULES.contracts(environment(
      { ...groupRecipe, contractSearch: "b/1" },
      {
        contractsProjection: fx.view,
        contractL2GroupData: l2Payload(fx.groupA, [fx.epA1], groupRecipe),
        contractPinnedNodeId: fx.epB1.id,
      },
    ));
    expect(staleStillVisible.right?.label).toBe("接口档案");

    // L1 / L3 固定映射不受 pinned 影响。
    expect(VIEW_MODULES.contracts(environment(
      { ...groupRecipe, contractDisplay: "overview" },
      { contractsProjection: fx.view, contractPinnedNodeId: fx.epB1.id },
    )).right?.label).toBe("全景摘要");
    expect(VIEW_MODULES.contracts(environment(
      recipeForContractEndpoint(groupRecipe, fx.epB1.id, fx.groupB.id),
      { contractsProjection: fx.view, contractPinnedNodeId: null },
    )).right?.label).toBe("接口档案");

    // 未加载主 projection 时不伪造专用档案 slot。
    expect(VIEW_MODULES.contracts(environment(groupRecipe, { contractsProjection: null })).right).toBeUndefined();
  });

  it("onInspectNode 与 onNode 是独立通道：接口点击不需要 onNode", () => {
    const fx = fixture();
    const groupRecipe = recipeForContractGroup({ ...defaultRecipe(), view: "contracts" }, fx.groupB.id);
    const onNode = vi.fn();
    const onInspectNode = vi.fn((_node: InspectorNode) => {});
    const slots = VIEW_MODULES.contracts(environment(groupRecipe, {
      contractsProjection: fx.view,
      onNode,
      onContractInspectNode: onInspectNode,
      contractPinnedNodeId: fx.epB1.id,
    }));
    const dossier = slots.right!.node as ReactElement<Record<string, unknown>>;
    expect(dossier.props.onInspectNode).toBe(onInspectNode);
    expect(dossier.props.onNode).toBe(onNode);
    expect(dossier.props.onInspectNode).not.toBe(dossier.props.onNode);
  });
});
