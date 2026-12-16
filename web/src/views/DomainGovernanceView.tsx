/**
 * 形态 1：四角色业务域边界图（默认主视图）。
 *
 * 本文件包含:
 * - [`DomainGovernanceView`] —域全景 ⇄ 聚焦域两层画布、四态规则叠加开关、指标栏;
 * - [`DomainFrame`]/[`DomainFileCard`] —域容器（角色分布条）与文件卡片;
 * - [`DomainCard`]/[`DockCard`] —全景域卡片与共享底座停靠卡。
 *
 * 硬约束:
 * - 事实全部来自 `GET /api/view/domains`（WASM 模式走 Worker `domains` 投影）：
 *   角色、置信度、来源层级、泄露标记都由 core 给出，前端不改判;
 * - ELK 只在 Worker 里跑（`layout/domainPartitionLayout.ts` 给纯输入）：
 *   域内四列分区，Dock 由 `placeDock` 叠在业务域下方;
 * - 文件级连线只在后端提供 `file_edges` 时才画；缺省时明确提示，不按目录猜边;
 * - 审计改派不在这里做：右侧「域审计队列」（`DomainAuditQueue`）负责预览与写回。
 */

import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  Background,
  Handle,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import type {
  DataClient,
  DomainDockGroup,
  DomainFile,
  DomainGovernanceDomain,
  DomainGovernanceView as DomainGovernanceProjection,
  PathEdge,
  ReflexionState,
  ViewFilters,
  ViewKind,
} from "../api/types";
import { CanvasLegend } from "../components/CanvasLegend";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextPath,
  ViewShell,
} from "../components/ViewShell";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../components/ElkOrthogonalEdge";
import { shortPath, type InspectorNode } from "../components/ui";
import { useData } from "../hooks/useData";
import { layoutSignature, useInteractiveGraph } from "../hooks/useInteractiveGraph";
import {
  DOMAIN_CONTAINER_ID,
  DOMAIN_OVERVIEW_LAYOUT_OPTIONS,
  DOMAIN_PARTITION_LAYOUT_OPTIONS,
  dockNodeId,
  dockVisibleFiles,
  domainNodeId,
  domainPartitionGraph,
  domainsOverviewGraph,
  droppedOverviewEdges,
  fileNodeId,
  partitionLinks,
  placeDock,
  type PlacedDockCard,
} from "../layout/domainPartitionLayout";
import { useElkLayout } from "../layout/useElkLayout";
import type { LayoutEdgeRoute } from "../layout/types";
import type { ViewRecipe } from "../state/recipe";
import { LayoutFitController } from "./dataModelFit";
import { analyzeDomainCycles } from "./domainCycles";
import { SPACE_PAN_CLASS, useSpacePan } from "./canvasViewport";
import {
  DOMAIN_ROLE_LABELS,
  DOMAIN_ROLE_ORDER,
  PROVENANCE_BADGES,
  confidencePercent,
  confidenceTone,
  commonModulePrefix,
  focusedDomain,
  inspectorFromDock,
  inspectorFromDomain,
  inspectorFromDomainFile,
  metricRows,
  roleDistribution,
} from "./domainGovernanceShared";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  /** 「查看域内类型模型」：切到原 `domain` 视图并带上目录作用域。 */
  onView(view: ViewKind): void;
  /** 选中一个文件：右侧审计队列据此定位条目（不改聚焦域）。 */
  onSelectFile?(file: string): void;
  onBusinessEmpty(empty: boolean): void;
  /** 把投影上报给 App：右侧审计队列与它共用同一份数据，不重复请求。 */
  onViewData?(view: DomainGovernanceProjection | null): void;
  /** 审计写回成功后由 App 递增，触发重新拉取投影。 */
  refreshToken?: number;
  filters: ViewFilters;
}

type DomainFileCardData = {
  file: DomainFile;
  onSelect(): void;
} & Record<string, unknown>;
type DomainFrameData = { domain: DomainGovernanceDomain } & Record<string, unknown>;
type DomainCardData = {
  domain: DomainGovernanceDomain;
  direction: "DOWN" | "RIGHT";
  onFocus(): void;
  /** 四态叠加开启时，该域上的越界/缺失边数（来自 core 的 `edges`）。 */
  divergent: number;
  absent: number;
  /** 域间循环编号（1 起）；不在任何环内为 null。由 core 的域间边做 SCC，不猜边。 */
  cycleIndex: number | null;
  cycleLabels: string[];
} & Record<string, unknown>;
type DockCardData = {
  group: DomainDockGroup;
  files: DomainFile[];
  direction: "DOWN" | "RIGHT";
} & Record<string, unknown>;

type FileCardNode = Node<DomainFileCardData, "domainFile">;
type FrameNode = Node<DomainFrameData, "domainFrame">;
type CardNode = Node<DomainCardData, "domainCard">;
type DockNode = Node<DockCardData, "dockCard">;
type GraphNode = FrameNode | FileCardNode | CardNode | DockNode;
type FlowEdge = Edge<RoutedEdgeData>;

/** 角色色条：四段固定顺序，宽度按真实占比。 */
function RoleBar({ files, dense = false }: { files: readonly Pick<DomainFile, "boundary_role">[]; dense?: boolean }) {
  const distribution = roleDistribution(files);
  return (
    <div className={`domain-role-bar${dense ? " dense" : ""}`} aria-hidden="true">
      {distribution.map((segment) => (
        <span
          key={segment.role}
          className={`domain-role-seg role-${segment.role}`}
          style={{ width: `${(segment.ratio * 100).toFixed(2)}%` }}
          title={`${DOMAIN_ROLE_LABELS[segment.role]} ${segment.count}（${(segment.ratio * 100).toFixed(0)}%）`}
        />
      ))}
    </div>
  );
}

function DomainFileCard({ data, selected }: NodeProps<FileCardNode>) {
  const file = data.file;
  const badge = PROVENANCE_BADGES[file.provenance_tier];
  const tone = confidenceTone(file.confidence);
  const leak = file.encapsulation_leak;
  return (
    <div
      className={`domain-file-card role-${file.boundary_role}${selected ? " selected" : ""}${leak ? " leak" : ""}`}
      title={`${file.file}\n角色 ${DOMAIN_ROLE_LABELS[file.boundary_role]} · 置信度 ${confidencePercent(file.confidence)}\n来源 ${badge.label}`}
    >
      <Handle type="target" position={Position.Left} />
      <div className="domain-file-head">
        <span className={`domain-role-badge role-${file.boundary_role}`}>
          {DOMAIN_ROLE_LABELS[file.boundary_role]}
        </span>
        <span className={`domain-provenance ${badge.short}`} title={badge.label}>{badge.short}</span>
        {file.conflict && <span className="domain-conflict" title={`归属冲突：也可能是 ${file.secondary_domain ?? "另一个域"}`}>⚠ 冲突</span>}
      </div>
      <button
        type="button"
        className="domain-file-path nodrag"
        title={`${file.file}（点击在右侧检视器展开五信号与泄露证据）`}
        onClick={(event) => {
          event.stopPropagation();
          data.onSelect();
        }}
      >{shortPath(file.file, 34)}</button>
      <div className={`domain-confidence ${tone}`} title={`置信度 ${confidencePercent(file.confidence)}`}>
        <span style={{ width: `${Math.round(Math.max(0, Math.min(1, file.confidence)) * 100)}%` }} />
      </div>
      <div className="domain-file-foot">
        <span className="tabular">{confidencePercent(file.confidence)}</span>
        <span className="tabular" title="归属熵（越高越不专属本域）">熵 {Math.round(file.entropy * 100)}%</span>
        {file.secondary_roles.length > 0 && (
          <span title={`次角色：${file.secondary_roles.join(" / ")}`}>胖 {file.secondary_roles.length}</span>
        )}
        {leak && <span className="domain-leak">泄露</span>}
      </div>
    </div>
  );
}

function DomainFrame({ data, width, height }: NodeProps<FrameNode>) {
  const presentRoles = DOMAIN_ROLE_ORDER.filter((role) => (
    data.domain.files.some((file) => file.boundary_role === role)
  ));
  const visibleRoles = presentRoles.length > 0 ? presentRoles : DOMAIN_ROLE_ORDER;
  return (
    <div className="domain-frame" style={{ width, height }}>
      <div className="domain-frame-head">
        <span className="domain-frame-kicker">DOMAIN</span>
        <strong title={data.domain.label}>{data.domain.label}</strong>
        <span className="tabular muted">{data.domain.file_count} 文件 · {data.domain.loc} LOC</span>
      </div>
      <RoleBar files={data.domain.files} />
      <div className="domain-frame-columns" aria-hidden="true">
        {visibleRoles.map((role) => (
          <span key={role} className={`role-${role}`}>{DOMAIN_ROLE_LABELS[role]}</span>
        ))}
      </div>
    </div>
  );
}

function DomainCard({ data, selected }: NodeProps<CardNode>) {
  const domain = data.domain;
  const targetPos = data.direction === "DOWN" ? Position.Top : Position.Left;
  const sourcePos = data.direction === "DOWN" ? Position.Bottom : Position.Right;
  return (
    <div className={`domain-card${selected ? " selected" : ""}`}>
      <Handle type="target" position={targetPos} />
      <div className="card-kicker">
        <span>DOMAIN</span>
        <span className="tabular">{domain.kind === "open" ? "开放底座" : "闭合域"}</span>
      </div>
      <button
        type="button"
        className="domain-card-title nodrag"
        title={`聚焦 ${domain.label} 的四角色边界`}
        onClick={(event) => {
          event.stopPropagation();
          data.onFocus();
        }}
      >{domain.label}</button>
      <RoleBar files={domain.files} dense />
      <div className="domain-card-metrics tabular">
        <span>{domain.file_count} 文件</span>
        <span>{domain.loc} LOC</span>
        {domain.files.filter((file) => file.encapsulation_leak).length > 0 && (
          <span className="domain-leak">
            泄露 {domain.files.filter((file) => file.encapsulation_leak).length}
          </span>
        )}
        {data.divergent > 0 && (
          <span className="domain-divergent" title="该域的越界依赖（规则不允许的实现引用）">
            ⚠ {data.divergent}
          </span>
        )}
        {data.absent > 0 && (
          <span className="domain-absent" title="规则允许但代码里还没有的依赖">
            ○ {data.absent}
          </span>
        )}
        {data.cycleIndex !== null && (
          <span
            className="domain-cycle"
            title={`域间循环 #${data.cycleIndex}：${data.cycleLabels.join(" → ")}`}
          >↺ 环 #{data.cycleIndex}</span>
        )}
      </div>
      {domain.smells.length > 0 && (
        <div className="domain-card-smells" title={domain.smells.join(" / ")}>{domain.smells[0]}</div>
      )}
      <Handle type="source" position={sourcePos} />
    </div>
  );
}

function DockCard({ data }: NodeProps<DockNode>) {
  const group = data.group;
  const targetPos = data.direction === "DOWN" ? Position.Top : Position.Left;
  return (
    <div className={`dock-card dock-${group.id}`}>
      <Handle type="target" position={targetPos} />
      <div className="card-kicker">
        <span>DOCK</span>
        <span className="tabular">{group.files.length} 文件</span>
      </div>
      <strong className="dock-title">{group.label}</strong>
      <ul className="dock-files">
        {data.files.map((file) => (
          <li key={file.file}>
            <span className={`domain-role-dot role-${file.boundary_role}`} title={DOMAIN_ROLE_LABELS[file.boundary_role]} />
            <code title={file.file}>{shortPath(file.file, 26)}</code>
          </li>
        ))}
        {group.files.length > data.files.length && (
          <li className="muted">… 另有 {group.files.length - data.files.length} 个</li>
        )}
      </ul>
    </div>
  );
}

const nodeTypes = {
  domainFrame: DomainFrame,
  domainFile: DomainFileCard,
  domainCard: DomainCard,
  dockCard: DockCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

/** 四态配色：`unmapped` 是「规则没覆盖到」而不是违规，保持中性灰。 */
const STATE_STYLE: Record<ReflexionState, { stroke: string; dash?: string }> = {
  convergent: { stroke: "var(--sem-trait)" },
  divergent: { stroke: "var(--sem-risk)" },
  absent: { stroke: "var(--sem-external)", dash: "6 4" },
  unmapped: { stroke: "var(--sem-external)", dash: "2 4" },
};

function stateLabel(state: ReflexionState): string {
  switch (state) {
    case "divergent": return "⚠ 越界";
    case "absent": return "○ 缺失";
    case "unmapped": return "？未覆盖";
    case "convergent": return "✓ 一致";
  }
}

export function DomainGovernanceView({
  client,
  recipe,
  onRecipe,
  onNode,
  onEdge,
  onView,
  onSelectFile,
  onBusinessEmpty,
  onViewData,
  refreshToken = 0,
  filters,
}: Props) {
  const query = useData(() => client.domains(filters), [client, filters, refreshToken]);
  const view = query.data;
  // 四态叠加 / 共享 Dock 是构图投影，统一由 LeftSidebar 改同一个 ViewRecipe。
  const showRules = recipe.domainShowRules;
  const showDock = recipe.domainShowDock;
  const [fitRequest, setFitRequest] = useState(0);

  useEffect(() => {
    onViewData?.(view ?? null);
  }, [onViewData, view]);

  useEffect(() => {
    onBusinessEmpty(view !== null && view.domains.length === 0);
  }, [onBusinessEmpty, view]);

  const focused = view ? focusedDomain(recipe, view.domains) : null;
  const dock = useMemo(
    () => (view && showDock ? view.dock.filter((group) => group.files.length > 0) : []),
    [showDock, view],
  );
  /** §1.6 域间依赖查环：只对 core 给出的可见业务域与域间边做 SCC，缺端点边不猜。 */
  const cycleAnalysis = useMemo(
    () => (view ? analyzeDomainCycles(view.domains, view.edges) : null),
    [view],
  );
  const domainLabels = useMemo(
    () => new Map((view?.domains ?? []).map((domain) => [domain.id, domain.label] as const)),
    [view],
  );
  const domainLabel = (id: string): string => domainLabels.get(id) ?? id;

  const partitionGraph = useMemo(() => (
    view && focused
      ? domainPartitionGraph({ domain: focused, links: view.file_edges, dock })
      : null
  ), [dock, focused, view]);
  const overviewGraph = useMemo(() => (
    view && !focused && view.domains.length > 0
      ? domainsOverviewGraph({ domains: view.domains, dock, edges: view.edges })
      : null
  ), [dock, focused, view]);

  const [direction, setDirection] = useState<"DOWN" | "RIGHT">("RIGHT");
  const overviewLayoutOptions = useMemo(() => ({
    ...DOMAIN_OVERVIEW_LAYOUT_OPTIONS,
    "elk.direction": direction,
  }), [direction]);
  const partitionLayout = useElkLayout(partitionGraph, DOMAIN_PARTITION_LAYOUT_OPTIONS);
  const overviewLayout = useElkLayout(overviewGraph, overviewLayoutOptions);
  const layout = focused ? partitionLayout : overviewLayout;

  const dockPlacement = useMemo(() => (
    focused && showDock && dock.length > 0
      ? placeDock(partitionLayout.positions, dock)
      : { y: 0, cards: [] as PlacedDockCard[], height: 0 }
  ), [dock, focused, partitionLayout.positions, showDock]);

  const focusDomain = (id: string) => {
    setFitRequest((previous) => previous + 1);
    onRecipe({ ...recipe, focus: id });
  };
  const clearFocus = () => {
    setFitRequest((previous) => previous + 1);
    onRecipe({ ...recipe, focus: null });
  };
  const openTypeModel = (domain: DomainGovernanceDomain) => {
    const scope = commonModulePrefix(domain.files.map((file) => file.file));
    onRecipe({ ...recipe, view: "domain", domainScope: scope });
    onView("domain");
  };

  const nodes = useMemo<GraphNode[]>(() => {
    if (!view) return [];
    if (focused) {
      const container = partitionLayout.positions[DOMAIN_CONTAINER_ID];
      const result: GraphNode[] = [];
      if (container) {
        result.push({
          id: DOMAIN_CONTAINER_ID,
          type: "domainFrame",
          position: { x: container.x, y: container.y },
          width: container.width,
          height: container.height,
          data: { domain: focused },
          selectable: false,
          draggable: false,
          style: { width: container.width, height: container.height },
        });
      }
      for (const file of focused.files) {
        const position = partitionLayout.positions[fileNodeId(file.file)];
        if (!position) continue;
        result.push({
          id: fileNodeId(file.file),
          type: "domainFile",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          parentId: DOMAIN_CONTAINER_ID,
          extent: "parent",
          data: {
            file,
            onSelect: () => {
              onNode(inspectorFromDomainFile(file));
              // 只选文件、不改聚焦域：把 focus 改成文件路径会让 `focusedDomain` 找不到域，
              // 画布会莫名跳回全景。
              onSelectFile?.(file.file);
            },
          },
        });
      }
      for (const card of dockPlacement.cards) {
        result.push({
          id: card.id,
          type: "dockCard",
          position: { x: card.x, y: card.y },
          width: card.width,
          height: card.height,
          data: { group: card.group, files: card.files, direction },
        });
      }
      return result;
    }
    const result: GraphNode[] = [];
    for (const domain of view.domains) {
      const position = overviewLayout.positions[domainNodeId(domain.id)];
      if (!position) continue;
      // 四态叠加开启时才把违规/缺失计数画到卡片上：关掉时卡片不该有“红色数字”的暗示。
      const touched = showRules
        ? view.edges.filter((edge) => edge.src === domain.id || edge.dst === domain.id)
        : [];
      const cycleIndex = cycleAnalysis?.nodeCycle[domain.id] ?? null;
      const cycle = cycleIndex === null ? null : cycleAnalysis?.cycles[cycleIndex - 1] ?? null;
      result.push({
        id: domainNodeId(domain.id),
        type: "domainCard",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: {
          domain,
          direction,
          onFocus: () => focusDomain(domain.id),
          divergent: touched.filter((edge) => edge.state === "divergent").length,
          absent: touched.filter((edge) => edge.state === "absent").length,
          cycleIndex,
          cycleLabels: cycle ? cycle.nodes.map((id) => domainLabels.get(id) ?? id) : [],
        },
      });
    }
    for (const group of dock) {
      const position = overviewLayout.positions[dockNodeId(group.id)];
      if (!position) continue;
      result.push({
        id: dockNodeId(group.id),
        type: "dockCard",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: { group, files: dockVisibleFiles(group), direction },
      });
    }
    return result;
  }, [cycleAnalysis, dock, dockPlacement.cards, domainLabels, focused, onNode, onSelectFile, overviewLayout.positions, partitionLayout.positions, showRules, view]);

  const edges = useMemo<FlowEdge[]>(() => {
    if (!view) return [];
    if (focused) {
      // 只有后端给出 file_edges 才画文件间连线；否则不猜。
      const routes: Record<string, LayoutEdgeRoute> = partitionLayout.edges;
      return partitionLinks(focused.files, view.file_edges).flatMap((link) => {
        const route = routes[link.id];
        if (!route) return [];
        return [{
          id: link.id,
          type: "elk" as const,
          source: fileNodeId(link.src),
          target: fileNodeId(link.dst),
          label: String(link.ref_count),
          data: { route, labelClass: "domain-edge-plain" },
          style: { stroke: "var(--border-hi)" },
        }];
      });
    }
    const routes = overviewLayout.edges;
    return view.edges.flatMap((edge, index) => {
      const id = `de${index}`;
      const route = routes[id];
      if (!route) return [];
      const state = edge.state;
      const style = STATE_STYLE[state];
      const cycleIndex = cycleAnalysis?.edgeCycle[index];
      const isCycle = cycleIndex !== undefined;
      const baseLabel = showRules ? `${stateLabel(state)} · ${edge.ref_count}` : String(edge.ref_count);
      return [{
        id,
        type: "elk",
        source: domainNodeId(edge.src),
        target: domainNodeId(edge.dst),
        label: isCycle ? `↺ ${baseLabel}` : baseLabel,
        data: {
          route,
          labelClass: isCycle ? "domain-edge-cycle" : showRules ? `domain-edge-${state}` : "domain-edge-plain",
        },
        style: isCycle
          ? { stroke: "var(--mfas-break)", strokeDasharray: "7 4" }
          : {
            stroke: showRules ? style.stroke : "var(--border-hi)",
            ...(showRules && style.dash ? { strokeDasharray: style.dash } : {}),
          },
      }];
    });
  }, [cycleAnalysis, focused, overviewLayout.edges, partitionLayout.edges, showRules, view]);

  const interaction = useInteractiveGraph(nodes, edges);
  const spacePan = useSpacePan();
  const fitIdentity = useMemo(
    () => (interaction.nodes.length > 0
      ? `${focused ? focused.id : "overview"}::${layoutSignature(interaction.nodes)}`
      : null),
    [focused, interaction.nodes],
  );

  const canvas = (
    <ReactFlow
      className={spacePan ? SPACE_PAN_CLASS : undefined}
      nodes={interaction.nodes}
      edges={interaction.edges}
      nodeTypes={nodeTypes}
      edgeTypes={edgeTypes}
      onNodesChange={interaction.onNodesChange}
      elevateNodesOnSelect={false}
      minZoom={0.08}
      maxZoom={1.8}
      nodesDraggable={!spacePan}
      nodesConnectable={false}
      onPaneClick={() => interaction.clearSelection()}
      onNodeClick={(_, node) => {
        interaction.selectNode(node.id);
        const data = node.data as Partial<DomainFileCardData & DomainCardData & DockCardData>;
        if (data.file) onNode(inspectorFromDomainFile(data.file));
        else if (data.domain) onNode(inspectorFromDomain(data.domain));
        else if (data.group) onNode(inspectorFromDock(data.group));
      }}
      onNodeMouseEnter={(_, node) => {
        interaction.hoverNode(node.id);
      }}
      onNodeMouseLeave={() => {
        interaction.hoverNode(null);
      }}
      onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
      onEdgeMouseLeave={() => interaction.hoverEdge(null)}
      onEdgeClick={(_, edge) => {
        if (!view || focused) return;
        const index = Number(edge.id.replace(/^de/, ""));
        const source = view.edges[index];
        if (!source) return;
        interaction.selectEdge(edge.id);
        const cycleIndex = cycleAnalysis?.edgeCycle[index];
        onEdge(
          `${source.src} → ${source.dst} · ${source.state} · ${source.ref_count} 条引用`
            + `${cycleIndex !== undefined ? ` · ↺ 域间循环 #${cycleIndex}` : ""}`,
          source.sample_callsites,
        );
      }}
    >
      <Background gap={24} size={1} color="var(--grid-dot)" />
      <CanvasLegend title="四角色边界图例" items={LEGEND} defaultOpen={false} />
      <LayoutFitController identity={fitIdentity} nodeCount={interaction.nodes.length} request={fitRequest} />
      <FlowCanvasControlIsland
        showFit={false}
        {...(!focused ? {
          direction,
          onToggleDirection: () => {
            setFitRequest((previous) => previous + 1);
            setDirection((previous) => (previous === "RIGHT" ? "DOWN" : "RIGHT"));
          },
        } : {})}
        onReset={() => setFitRequest((previous) => previous + 1)}
        resetLabel="适配视图"
      />
    </ReactFlow>
  );

  const metrics = view ? metricRows(view.metrics) : [];
  const dropped = view && !focused ? droppedOverviewEdges({ domains: view.domains, dock, edges: view.edges }) : 0;

  let stage: ReactNode;
  if (query.error) {
    stage = (
      <div className="view-message error">
        业务域投影失败：{query.error}
        <span className="muted">
          该形态需要 Bridge `GET /api/view/domains`（或 WASM Worker `domains` 投影）；旧版后端没有这个端点。
        </span>
      </div>
    );
  } else if (query.loading && !view) {
    stage = <div className="view-message"><span className="spinner" />正在投影文件级业务域…</div>;
  } else if (!view) {
    stage = <div className="view-message"><span className="spinner" />正在读取 karta.arch.toml…</div>;
  } else if (view.domains.length === 0) {
    stage = (
      <div className="view-message domain-governance-empty">
        <strong>当前规则下没有可展示的业务域</strong>
        <span className="muted">
          先运行 `karta arch init` 生成 v2 草案，或在 `karta.arch.toml` 里声明 `[domains.&lt;id&gt;]`。
        </span>
      </div>
    );
  } else if (layout.loading) {
    stage = <div className="view-message"><span className="spinner" />正在布局四角色分区…</div>;
  } else if (layout.error) {
    stage = <div className="view-message error">ELK 布局失败：{layout.error}</div>;
  } else {
    stage = canvas;
  }

  const contextPath = focused ? (
    <ViewContextPath
      items={[
        { label: "← 全部域", title: "回到全部业务域", onClick: clearFocus },
        { label: focused.label, current: true, title: focused.label },
      ]}
    />
  ) : undefined;
  const summaryPill = view ? (
    <MetricsPopover
      title="业务域归属质量"
      summary={`${view.domains.length} 域 · ${view.domains.reduce((sum, domain) => sum + domain.file_count, 0)} 文件`}
      metrics={[
        { label: "业务域数量", value: view.domains.length, hint: "当前规则下可展示的域" },
        { label: "文件归属总数", value: view.domains.reduce((sum, domain) => sum + domain.file_count, 0), hint: "按域容器内文件数汇总" },
        ...metrics.map((row) => ({ label: row.label, value: row.value, hint: row.hint })),
        {
          label: "域间循环（查环）",
          value: `${cycleAnalysis?.cycles.length ?? 0} 组`,
          tone: cycleAnalysis && cycleAnalysis.cycles.length > 0 ? "warn" as const : "default" as const,
          hint: "对业务域与域间依赖做强连通分量（SCC）：>1 个域互相可达或域自环即为循环",
        },
        ...(dropped > 0
          ? [{ label: "因端点缺席未绘制边", value: dropped, tone: "warn" as const, hint: "端点不在当前域集合里的边不绘制" }]
          : []),
      ]}
    >
      {cycleAnalysis && cycleAnalysis.cycles.length > 0 && (
        <div className="metrics-note">
          域间循环依赖（SCC 强连通分量）：
          {cycleAnalysis.cycles.map((cycle) => `#${cycle.index} ${cycle.nodes.map(domainLabel).join(" ↔ ")}`).join("；")}
        </div>
      )}
      {dropped > 0 && (
        <div className="metrics-note">有 {dropped} 条域间边因端点缺席未绘制；不猜测、不补边。</div>
      )}
    </MetricsPopover>
  ) : undefined;
  const primaryAction = focused ? (
    <button
      type="button"
      className="view-action"
      title="切到领域类型模型，作用域收敛到该域文件的公共目录"
      onClick={() => openTypeModel(focused)}
    >域内类型模型 →</button>
  ) : undefined;
  const banner = view && (view.warnings.length > 0 || view.truncated || (focused && !view.file_edges)) ? (
    <div className="view-banner warning" role="status">
      {view.truncated && <strong>投影已按预算截断</strong>}
      {focused && !view.file_edges && (
        <span title="后端尚未提供 file_edges">
          域内文件级连线待后端提供 <code>file_edges</code>，当前只按四列排版。
        </span>
      )}
      {view.warnings.slice(0, 3).map((warning) => <span key={warning}>{warning}</span>)}
    </div>
  ) : undefined;

  return (
    <ViewShell
      className="domain-governance-view"
      ariaLabel="四角色业务域边界"
      {...(contextPath ? { contextPath } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas domain-governance-canvas">{stage}</div>
    </ViewShell>
  );
}

const LEGEND = [
  { swatch: "text" as const, label: "四列分区：Entrypoint → ExportedApi → Internal → DataAccess" },
  { swatch: "text" as const, symbol: "▬", color: "var(--sem-fn)", label: "置信度条 = 归属确信度" },
  { swatch: "text" as const, symbol: "explicit", label: "来源徽章：explicit / anchor / multi / cochange / leiden" },
  { swatch: "solid" as const, color: "var(--sem-risk)", label: "红框 + 泄露 = EncapsulationLeak（跨域直连内部实现）" },
  { swatch: "solid" as const, color: "var(--sem-trait)", label: "青色边 = 一致（Convergent）" },
  { swatch: "solid" as const, color: "var(--sem-risk)", label: "红色边 = 违规越界（Divergent）" },
  { swatch: "dashed" as const, color: "var(--sem-external)", label: "灰虚线 = 规则允许但代码里没有（Absent）" },
  { swatch: "dashed" as const, color: "var(--mfas-break)", label: "琥珀虚线 + ↺ = 域间循环依赖（SCC 查环）" },
  { swatch: "text" as const, symbol: "▭", label: "底部 Dock = SharedKernel / SharedContract / Infra 停靠区" },
];
