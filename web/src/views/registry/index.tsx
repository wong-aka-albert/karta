import { lazy, Suspense, type ReactNode } from "react";
import type {
  AbsentRule,
  ArchEdge,
  ArchNode,
  ArchitectureView,
  AuditOverlay,
  BusinessFlowView,
  ContractsView,
  ContributingView,
  DataClient,
  DataModelView,
  DomainAlignmentView,
  DomainFile,
  DomainFileEdge,
  DomainGovernanceDomain,
  DomainGovernanceEdge,
  DomainGovernanceView,
  EventsView,
  ImpactOverlay,
  PathEdge,
  ViewFilters,
  ViewKind,
} from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import type { InspectorNode } from "../../shared/ui";
import type { DomainEdgeContext } from "../../shared/domainGovernanceShared";
import {
  focusedDomain,
  inspectorFromAlignmentRibbon,
  inspectorFromDock,
  inspectorFromDomain,
  inspectorFromDomainFile,
} from "../../shared/domainGovernanceShared";
import { inspectorFromArch } from "../arch/ArchView";
import type { PendingExpansion } from "../arch/ArchView";
import { ArchView } from "../arch/ArchView";
import { DsmView } from "../dsm/DsmView";
import { ButterflyView } from "../explore/ButterflyView";
import { TreemapView } from "../domains/TreemapView";
import { ArchitectureControls } from "../controls/ArchitectureControls";
import { DsmControls } from "../controls/DsmControls";
import { ButterflyControls } from "../controls/ButterflyControls";
import { DomainControls } from "../controls/DomainControls";
import { TreemapControls } from "../controls/TreemapControls";
import { AlignmentControls } from "../controls/AlignmentControls";
import { FlowControls } from "../controls/FlowControls";
import { ContractsView as ContractsCanvas } from "../contracts/ContractsView";
import type { ContractL2DisplayPayload } from "../contracts/ContractsView";
export type { ContractL2DisplayPayload } from "../contracts/ContractsView";
import { ContractsControls } from "../contracts/ContractsControls";
import { ContractDossierPanel, pinnedEndpointInContractGroup } from "../contracts/contractsDiagnostic";
import { DataModelView as DataModelCanvas } from "../data-model/DataModelView";
import { DataModelControls } from "../data-model/DataModelControls";
import { TableDossierPanel } from "../data-model/TableDossierPanel";
import { EventsView as EventsCanvas } from "../events/EventsView";
import { EventsControls } from "../events/EventsControls";
import { ChannelDossierPanel } from "../events/ChannelDossierPanel";

const FlowView = lazy(() => import("../flow/FlowView").then((module) => ({ default: module.FlowView })));
const loadDomainFeature = () => import("../domains/DomainGovernanceView");
const DomainGovernanceView = lazy(() => loadDomainFeature().then((module) => ({ default: module.DomainGovernanceView })));
const DomainAuditQueue = lazy(() => loadDomainFeature().then((module) => ({ default: module.DomainAuditQueue })));
const DomainOutline = lazy(() => loadDomainFeature().then((module) => ({ default: module.DomainOutline })));
const loadAlignmentFeature = () => import("../domains/DomainAlignmentView");
const DomainAlignmentView = lazy(() => loadAlignmentFeature().then((module) => ({ default: module.DomainAlignmentView })));
const AlignmentMisplacedPanel = lazy(() => loadAlignmentFeature().then((module) => ({ default: module.AlignmentMisplacedPanel })));

export interface ViewDetailSlot {
  label: string;
  node: ReactNode;
  initiallyActive?: boolean;
}

export interface ViewSlots {
  left: ReactNode;
  canvas: ReactNode;
  right?: ViewDetailSlot | undefined;
}

export interface ViewModuleEnvironment {
  client: DataClient;
  theme: "dark" | "light";
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onFilters(filters: ViewFilters): void;
  architecture: ArchitectureView | null;
  architectureLoading: boolean;
  architectureError: string | null;
  pendingExpansion: PendingExpansion | null;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  contractsProjection: ContractsView | null;
  contractL2GroupData: ContractL2DisplayPayload | null;
  onContractL2GroupData(payload: ContractL2DisplayPayload | null): void;
  dataProjection: DataModelView | null;
  eventsProjection: EventsView | null;
  flowProjection: BusinessFlowView | null;
  domainProjection: DomainGovernanceView | null;
  alignmentProjection: DomainAlignmentView | null;
  contractProtocolsAvailable?: readonly ContractsView["endpoints"][number]["protocol"][] | undefined;
  contractHoverNodeId: string | null;
  onContractHoverNode(id: string | null): void;
  contractPinnedNodeId: string | null;
  onContractPinNode(id: string, kind: "endpoint" | "downstream"): void;
  onClearContractPinnedNode(): void;
  onContractInspectNode(node: InspectorNode): void;
  domainRefresh: number;
  domainExpandedByDomain: Record<string, string[]>;
  onToggleDomainFile(file: string): void;
  auditFile: string | null;
  onAuditFile(file: string | null): void;
  onNode(node: InspectorNode): void;
  onOpenInspector(): void;
  onEdge(title: string, links: PathEdge[]): void;
  onArchEdge(edge: ArchEdge): void;
  onEvidence(title: string, view: ContributingView): void;
  onSource(file: string, line: number): void;
  onImpact(id: string): void;
  onBusinessEmpty(empty: boolean): void;
  onContractsData(view: ContractsView | null): void;
  onDataData(view: DataModelView | null): void;
  onEventsData(view: EventsView | null): void;
  onFlowData(view: BusinessFlowView | null): void;
  onDomainData(view: DomainGovernanceView | null): void;
  onAlignmentData(view: DomainAlignmentView | null): void;
  onDomainRefresh(): void;
  onToggleExpand(node: ArchNode): void;
  onEnterScope(path: string | null): void;
  onForceExpand(node: ArchNode): void;
  onDismissExpansion(): void;
  onOpenInDsm(scope: string | null, hasSubdirs: boolean): void;
  onOpenInArch(paths: string[]): void;
  onDomainEdge(edge: DomainGovernanceEdge, context: DomainEdgeContext): void;
  onAbsentRule(rule: AbsentRule): void;
  onDomainFileEdge(edge: DomainFileEdge, domain: DomainGovernanceDomain): void;
}

type ViewModule = (env: ViewModuleEnvironment) => ViewSlots;

function loading(label: string) {
  return <div className="view-message"><span className="spinner" />{label}</div>;
}

function architecture(env: ViewModuleEnvironment): ViewSlots {
  const { recipe } = env;
  return {
    left: (
      <ArchitectureControls
        architecture={env.architecture}
        recipe={recipe}
        filters={recipe.filters}
        reduce={recipe.reduce}
        expandCross={recipe.expandCross}
        onFilters={env.onFilters}
        onReduce={() => env.onRecipe({ ...recipe, reduce: !recipe.reduce })}
        onExpandCross={() => env.onRecipe({ ...recipe, expandCross: !recipe.expandCross })}
        onSelect={(node) => env.onNode(inspectorFromArch(node))}
        onToggleExpand={env.onToggleExpand}
      />
    ),
    canvas: (
      <ArchView
        data={env.architecture}
        loading={env.architectureLoading}
        error={env.architectureError}
        recipe={recipe}
        onRecipe={env.onRecipe}
        scope={recipe.archScope}
        pendingExpansion={env.pendingExpansion}
        audit={env.audit}
        impact={env.impact}
        onNode={env.onNode}
        onToggleExpand={env.onToggleExpand}
        onEnterScope={env.onEnterScope}
        onForceExpand={env.onForceExpand}
        onDismissExpansion={env.onDismissExpansion}
        onOpenInDsm={env.onOpenInDsm}
        onEdge={env.onArchEdge}
      />
    ),
  };
}

function dsm(env: ViewModuleEnvironment): ViewSlots {
  return {
    left: <DsmControls recipe={env.recipe} filters={env.recipe.filters} onRecipe={env.onRecipe} onFilters={env.onFilters} />,
    canvas: (
      <DsmView
        client={env.client}
        theme={env.theme}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        audit={env.audit}
        impact={env.impact}
        onEvidence={env.onEvidence}
        onSource={env.onSource}
        onOpenInArch={env.onOpenInArch}
      />
    ),
  };
}

const CONTRACT_DETAIL_LABELS = {
  overview: { label: "全景摘要" },
  group: { label: "分组档案" },
  endpoint: { label: "接口档案" },
} as const;

function contracts(env: ViewModuleEnvironment): ViewSlots {
  const pinnedGroupEndpoint = env.contractsProjection
    ? pinnedEndpointInContractGroup(
        env.contractsProjection,
        env.recipe,
        env.contractL2GroupData,
        env.contractPinnedNodeId,
      )
    : null;
  const detailLabel = env.recipe.contractDisplay === "group"
    ? (pinnedGroupEndpoint ? "接口档案" : "分组档案")
    : CONTRACT_DETAIL_LABELS[env.recipe.contractDisplay].label;
  return {
    left: (
      <ContractsControls
        view={env.contractsProjection}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        filters={env.recipe.filters}
        onFilters={env.onFilters}
        {...(env.contractProtocolsAvailable ? { contractProtocolsAvailable: env.contractProtocolsAvailable } : {})}
      />
    ),
    canvas: (
      <ContractsCanvas
        client={env.client}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        onNode={env.onNode}
        onEdge={env.onEdge}
        onBusinessEmpty={env.onBusinessEmpty}
        onContractsData={env.onContractsData}
        onL2GroupData={env.onContractL2GroupData}
        hoverNodeId={env.contractHoverNodeId}
        onHoverNode={env.onContractHoverNode}
        pinnedNodeId={env.contractPinnedNodeId}
        onPinNode={env.onContractPinNode}
        onClearPinnedNode={env.onClearContractPinnedNode}
        onInspectNode={env.onContractInspectNode}
      />
    ),
    right: env.contractsProjection ? {
      label: detailLabel,
      initiallyActive: true,
      node: (
        <ContractDossierPanel
          view={env.contractsProjection}
          recipe={env.recipe}
          onRecipe={env.onRecipe}
          onNode={env.onNode}
          onHoverNode={env.onContractHoverNode}
          l2GroupData={env.contractL2GroupData}
          pinnedNodeId={env.contractPinnedNodeId}
          onPinNode={env.onContractPinNode}
          onClearPinnedNode={env.onClearContractPinnedNode}
          onInspectNode={env.onContractInspectNode}
        />
      ),
    } : undefined,
  };
}

const DATA_MODEL_DETAIL_LABEL = {
  overview: { label: "全景摘要" },
  table: { label: "表档案" },
} as const;

function dataModel(env: ViewModuleEnvironment): ViewSlots {
  return {
    left: (
      <DataModelControls
        view={env.dataProjection}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        filters={env.recipe.filters}
        onFilters={env.onFilters}
      />
    ),
    canvas: (
      <DataModelCanvas
        client={env.client}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        onNode={env.onNode}
        onEdge={env.onEdge}
        onImpact={env.onImpact}
        onBusinessEmpty={env.onBusinessEmpty}
        onDataData={env.onDataData}
      />
    ),
    right: env.dataProjection ? {
      label: DATA_MODEL_DETAIL_LABEL[env.recipe.dataDisplay === "table" ? "table" : "overview"].label,
      initiallyActive: true,
      node: (
        <TableDossierPanel
          view={env.dataProjection}
          recipe={env.recipe}
          onRecipe={env.onRecipe}
          onNode={env.onNode}
          onSource={env.onSource}
        />
      ),
    } : undefined,
  };
}

function events(env: ViewModuleEnvironment): ViewSlots {
  return {
    left: (
      <EventsControls
        view={env.eventsProjection}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        filters={env.recipe.filters}
        onFilters={env.onFilters}
      />
    ),
    canvas: (
      <EventsCanvas
        client={env.client}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        onNode={env.onNode}
        onEdge={env.onEdge}
        onBusinessEmpty={env.onBusinessEmpty}
        onEventsData={env.onEventsData}
      />
    ),
    right: env.eventsProjection ? {
      label: "通道档案",
      initiallyActive: true,
      node: (
        <ChannelDossierPanel
          view={env.eventsProjection}
          recipe={env.recipe}
          onRecipe={env.onRecipe}
          onNode={env.onNode}
          onSource={env.onSource}
        />
      ),
    } : undefined,
  };
}

function butterfly(env: ViewModuleEnvironment): ViewSlots {
  return {
    left: <ButterflyControls client={env.client} recipe={env.recipe} onRecipe={env.onRecipe} />,
    canvas: (
      <ButterflyView
        client={env.client}
        recipe={env.recipe}
        audit={env.audit}
        impact={env.impact}
        onRecipe={env.onRecipe}
        onNode={env.onNode}
        onEdge={env.onEdge}
      />
    ),
  };
}

function domainGovernance(env: ViewModuleEnvironment): ViewSlots {
  const { recipe, domainProjection } = env;
  const activeDomain = domainProjection ? focusedDomain(recipe, domainProjection.domains) : null;
  const activeDomainId = activeDomain?.id ?? null;
  const expandedFiles = activeDomainId ? env.domainExpandedByDomain[activeDomainId] ?? [] : [];
  const outline = (
    <Suspense fallback={null}>
      <DomainOutline
        view={domainProjection}
        focus={recipe.focus}
        onSelectDomain={(domain) => env.onNode(inspectorFromDomain(domain))}
        onFocusDomain={(domain) => {
          const active = (recipe.focus ?? "").replace(/^domain:/, "") === domain.id;
          if (!active) env.onRecipe({ ...recipe, view: "domain_governance", focus: domain.id });
        }}
        onSelectFile={(file: DomainFile) => {
          env.onAuditFile(file.file);
          env.onNode(inspectorFromDomainFile(file));
        }}
        onSelectDockGroup={(group) => env.onNode(inspectorFromDock(group))}
        expandedFiles={expandedFiles}
        onToggleFile={env.onToggleDomainFile}
      />
    </Suspense>
  );
  return {
    left: <DomainControls domainOutline={outline} recipe={recipe} filters={recipe.filters} onRecipe={env.onRecipe} onFilters={env.onFilters} />,
    canvas: (
      <Suspense fallback={loading("正在加载四角色域边界…")}>
        <DomainGovernanceView
          client={env.client}
          recipe={recipe}
          filters={recipe.filters}
          onRecipe={env.onRecipe}
          onNode={env.onNode}
          onEdge={env.onDomainEdge}
          onAbsentRule={env.onAbsentRule}
          onFileEdge={env.onDomainFileEdge}
          onSelectFile={(file) => {
            env.onAuditFile(file);
            env.onOpenInspector();
          }}
          onBusinessEmpty={env.onBusinessEmpty}
          onViewData={env.onDomainData}
          refreshToken={env.domainRefresh}
          expandedFiles={expandedFiles}
          onToggleExpandedFile={env.onToggleDomainFile}
        />
      </Suspense>
    ),
    right: domainProjection ? {
      label: "规则审计",
      node: (
        <Suspense fallback={loading("正在加载规则审计…")}>
          <DomainAuditQueue
            client={env.client}
            view={domainProjection}
            filters={recipe.filters}
            selectedFile={env.auditFile}
            onSelectFile={env.onAuditFile}
            onSource={env.onSource}
            onNode={env.onNode}
            onApplied={env.onDomainRefresh}
          />
        </Suspense>
      ),
    } : undefined,
  };
}

function treemap(env: ViewModuleEnvironment): ViewSlots {
  const { recipe } = env;
  return {
    left: <TreemapControls recipe={recipe} filters={recipe.filters} onRecipe={env.onRecipe} onFilters={env.onFilters} />,
    canvas: (
      <TreemapView
        client={env.client}
        theme={env.theme}
        recipe={recipe}
        filters={recipe.filters}
        mode={recipe.treemapMode}
        onMode={(treemapMode) => env.onRecipe({ ...recipe, treemapMode })}
        onRecipe={env.onRecipe}
        audit={env.audit}
        impact={env.impact}
        onNode={env.onNode}
        onDrill={(node) => env.onRecipe({ ...recipe, view: "butterfly", exploreMode: "neighborhood", focus: node.id })}
      />
    ),
  };
}

function alignment(env: ViewModuleEnvironment): ViewSlots {
  const { recipe, alignmentProjection } = env;
  return {
    left: <AlignmentControls recipe={recipe} onRecipe={env.onRecipe} />,
    canvas: (
      <Suspense fallback={loading("正在计算物理-逻辑对齐…")}>
        <DomainAlignmentView
          client={env.client}
          filters={recipe.filters}
          recipe={recipe}
          onRecipe={env.onRecipe}
          onNode={env.onNode}
          onBusinessEmpty={env.onBusinessEmpty}
          onViewData={env.onAlignmentData}
          refreshToken={env.domainRefresh}
        />
      </Suspense>
    ),
    right: alignmentProjection ? {
      label: "错放明细",
      node: (
        <Suspense fallback={loading("正在加载错放明细…")}>
          <AlignmentMisplacedPanel
            view={alignmentProjection}
            selectedRibbon={recipe.alignmentSelected}
            onPick={(ribbon) => {
              const index = alignmentProjection.ribbons.indexOf(ribbon);
              const ribbonId = index >= 0 ? `r${index}` : null;
              const nextSelected = ribbonId !== null && recipe.alignmentSelected === ribbonId ? null : ribbonId;
              env.onRecipe({ ...recipe, alignmentSelected: nextSelected });
              env.onNode(inspectorFromAlignmentRibbon(
                {
                  left_id: ribbon.left_id,
                  right_id: ribbon.right_id,
                  file_count: ribbon.file_count,
                  loc: ribbon.loc,
                  is_misplaced: ribbon.is_misplaced,
                  misplaced_file_count: ribbon.misplaced_file_count ?? (ribbon.is_misplaced ? ribbon.file_count : 0),
                  ...(ribbon.facade_file_count !== undefined ? { facade_file_count: ribbon.facade_file_count } : {}),
                  ...(ribbon.shared_hotspot_file_count !== undefined ? { shared_hotspot_file_count: ribbon.shared_hotspot_file_count } : {}),
                  sample_files: ribbon.sample_files,
                },
                alignmentProjection.left_nodes.find((node) => node.id === ribbon.left_id),
                alignmentProjection.right_nodes.find((node) => node.id === ribbon.right_id),
              ));
            }}
          />
        </Suspense>
      ),
    } : undefined,
  };
}

function flow(env: ViewModuleEnvironment): ViewSlots {
  const currentEntry = env.flowProjection?.candidates.find((entry) => entry.id === env.recipe.focus) ?? null;
  return {
    left: (
      <FlowControls
        client={env.client}
        recipe={env.recipe}
        onRecipe={env.onRecipe}
        {...(env.flowProjection ? { candidates: env.flowProjection.candidates } : {})}
        currentEntry={currentEntry}
      />
    ),
    canvas: (
      <Suspense fallback={loading("正在加载执行流…")}>
        <FlowView
          client={env.client}
          recipe={env.recipe}
          onRecipe={env.onRecipe}
          onNode={env.onNode}
          onEdge={env.onEdge}
          onViewData={env.onFlowData}
        />
      </Suspense>
    ),
  };
}

export const VIEW_MODULES: Record<ViewKind, ViewModule> = {
  architecture,
  dsm,
  contracts,
  data_model: dataModel,
  events,
  butterfly,
  domain_governance: domainGovernance,
  treemap,
  alignment,
  flow,
};
