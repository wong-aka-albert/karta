/**
 * 视图 10:业务域聚类与逻辑反射。
 *
 * 本文件包含:
 * - [`ReflexionView`] —双模式画布（聚类卡片 / 逻辑模块四态卡片）与草案导出;
 * - [`ClusterCard`]/[`ModuleCard`]/[`UnmappedCard`] —三类节点卡片;
 * - [`DraftDialog`] —`karta.arch.toml` 草案预览（复制/下载，不写磁盘）。
 *
 * 硬约束:
 * - 事实全部来自 core 投影：聚类走 `GET /api/view/cluster`，四态走
 *   `GET /api/view/reflexion`（Bridge 读工作区根的 `karta.arch.toml`）；
 *   前端不补边、不改名、不伪造规则命中;
 * - ELK 只在 Worker 里跑，布局输入由 `layout/reflexionLayout.ts` 纯函数给出;
 * - 零配置仓库直接进聚类模式；`configured: false` 是正常状态，给可操作空态而不是报错;
 * - 参数（分辨率/最小域/隐藏孤立/只返回违规/作用域）全部在左栏 `LeftSidebar`，
 *   工具栏只留模式切换、摘要与一次性动作。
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
import { clusterParams, reflexionParams } from "../../state/params";
import type {
  ArchDraft,
  ClusterNode,
  DataClient,
  PathEdge,
  ReflexionModule,
  ReflexionResponse,
} from "../../api/types";
import { Button } from "../../components/base/Button";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { CLUSTER_LEGEND_ITEMS, REFLEX_LEGEND_ITEMS } from "../../components/base/legendItems";
import { shortPath, type InspectorNode } from "../../shared/ui";
import { useInteractiveGraph, layoutSignature } from "../../hooks/useInteractiveGraph";
import { useData } from "../../hooks/useData";
import { LayoutFitController } from "../../components/base/dataModelFit";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewShell,
} from "../../components/shell/ViewShell";
import {
  CLUSTER_FILE_ROWS,
  REFLEXION_LAYOUT_OPTIONS,
  UNMAPPED_FILE_ROWS,
  clusterLayoutGraph,
  clusterLinks,
  reflexionLayoutGraph,
  reflexionLinks,
  unmappedNodeSize,
  type ReflexionLink,
} from "../../layout/reflexionLayout";
import { useElkLayout } from "../../layout/useElkLayout";
import { parseArchSpec } from "../../api/archSpec";
import type { ViewRecipe } from "../../state/recipe";
import {
  UNMAPPED_NODE_ID,
  clusterBudgetError,
  clusterSummaryLine,
  clusterEdgeTitle,
  cohesionPercent,
  divergentClass,
  inspectorFromCluster,
  inspectorFromClusterFile,
  inspectorFromReflexionModule,
  inspectorFromUnmapped,
  heterogeneousLabel,
  misplacedLabel,
  moduleNodeId,
  reflexionEdgeTitle,
  reflexionModuleVerdict,
} from "../../shared/reflexionShared";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";

type ClusterCardNode = Node<
  {
    cluster: ClusterNode;
    onFile(file: string): void;
    /** 点「⚠ N 可能放错」时把明细摊开在右侧检视器。 */
    onInspect(): void;
  } & Record<string, unknown>,
  "clusterCard"
>;
type ModuleCardNode = Node<
  { module: ReflexionModule; divergent: number; convergent: number } & Record<string, unknown>,
  "moduleCard"
>;
type UnmappedCardNode = Node<
  { count: number; files: string[]; onFile(file: string): void } & Record<string, unknown>,
  "unmappedCard"
>;
type GraphNode = Node<Record<string, unknown>>;
type ReflexionFlowEdge = Edge<RoutedEdgeData>;

function ClusterCard({ data, selected }: NodeProps<ClusterCardNode>) {
  const cluster = data.cluster;
  const misplaced = misplacedLabel(cluster);
  const heterogeneous = heterogeneousLabel(cluster);
  return (
    <div className={`reflexion-card cluster-card ${selected ? "selected" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker">
        <span>DOMAIN</span>
        <span className="tabular">{cluster.file_count} 文件 · {cluster.symbol_count} 符号</span>
      </div>
      <div className="symbol-title"><strong title={cluster.label}>{cluster.label}</strong></div>
      <div className="reflexion-metrics tabular">
        <span title="内部权重 / (内部 + 跨域) 权重">内聚 {cohesionPercent(cluster)}</span>
        <span title="跨域依赖边数">耦合 {cluster.coupling}</span>
        {misplaced && (
          <button
            type="button"
            className="misplaced-badge nodrag"
            title={`看看这 ${cluster.misplaced_count} 个文件为什么可疑`}
            onClick={(event) => {
              event.stopPropagation();
              data.onInspect();
            }}
          >{misplaced}</button>
        )}
        {!misplaced && heterogeneous && (
          <span className="heterogeneous-badge" title="占优物理分组不足 60%，横跨多个 crate；不做错位诊断">
            {heterogeneous}
          </span>
        )}
      </div>
      <div className="cohesion-bar" title={`内聚 ${cohesionPercent(cluster)}`}>
        <span style={{ width: cohesionPercent(cluster) }} />
      </div>
      <div className="card-path" title={`${cluster.dominant_group} · ${Math.round(cluster.dominant_ratio * 100)}%`}>
        {shortPath(cluster.dominant_group, 34)} · {Math.round(cluster.dominant_ratio * 100)}%
      </div>
      <ul className="reflexion-files">
        {cluster.files.slice(0, CLUSTER_FILE_ROWS).map((file) => (
          <li key={file.file}>
            <button
              type="button"
              className="nodrag"
              title={`${file.file} · 域内权重 ${file.weight}`}
              onClick={(event) => {
                event.stopPropagation();
                data.onFile(file.file);
              }}
            >{shortPath(file.file, 30)}</button>
          </li>
        ))}
      </ul>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

function ModuleCard({ data, selected }: NodeProps<ModuleCardNode>) {
  const module = data.module;
  return (
    <div className={`reflexion-card module-card ${data.divergent > 0 ? "has-violation" : ""} ${selected ? "selected" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker">
        <span>MODULE</span>
        <span className="tabular">{module.file_count} 文件 · {module.symbol_count} 符号</span>
      </div>
      <div className="symbol-title"><strong title={module.label}>{module.label}</strong></div>
      <div className="reflexion-metrics tabular">
        <span className="convergent" title="已声明/放行的跨模块依赖">一致 {data.convergent}</span>
        <span className={divergentClass(data.divergent)} title="命中 forbid 或 allowlist 未声明">违规 {data.divergent}</span>
      </div>
      <div className="card-path" title={module.id}>{module.id}</div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

function UnmappedCard({ data }: NodeProps<UnmappedCardNode>) {
  return (
    <div className="reflexion-card unmapped-card">
      <div className="card-kicker"><span>UNMAPPED</span><span className="tabular">{data.count} 文件</span></div>
      <strong>未归档文件</strong>
      <div className="card-path">不在任何 [[modules]] 的 include 范围内</div>
      <ul className="reflexion-files">
        {data.files.slice(0, UNMAPPED_FILE_ROWS).map((file) => (
          <li key={file}>
            <button
              type="button"
              className="nodrag"
              title={file}
              onClick={(event) => {
                event.stopPropagation();
                data.onFile(file);
              }}
            >{shortPath(file, 30)}</button>
          </li>
        ))}
      </ul>
    </div>
  );
}

const nodeTypes = {
  clusterCard: ClusterCard,
  moduleCard: ModuleCard,
  unmappedCard: UnmappedCard,
};
const edgeTypes = { elk: ElkOrthogonalEdge };

const LINK_STYLE: Record<ReflexionLink["kind"], { stroke: string; strokeWidth: number; strokeDasharray?: string }> = {
  cluster: { stroke: "var(--sem-fn)", strokeWidth: 1.5 },
  convergent: { stroke: "var(--sem-trait)", strokeWidth: 1.6 },
  divergent: { stroke: "var(--sem-risk)", strokeWidth: 2.4 },
  absent: { stroke: "var(--sem-external)", strokeWidth: 1.2, strokeDasharray: "6 5" },
};

const LINK_LABEL: Partial<Record<ReflexionLink["kind"], string>> = {
  divergent: "违规",
  absent: "缺失",
};

/** 边标题与证据；`absent` 规则没有证据，只给结论。 */
function describeLink(link: ReflexionLink): { title: string; links: PathEdge[] } {
  if (link.kind === "absent") {
    return { title: "缺失规则（代码里没有这条边）", links: [] };
  }
  if (link.kind === "cluster") {
    return { title: clusterEdgeTitle(link.edge), links: link.edge.sample_callsites };
  }
  return { title: reflexionEdgeTitle(link.edge), links: link.edge.sample_callsites };
}

function DraftDialog({ draft, onClose }: { draft: ArchDraft; onClose(): void }) {
  const [copied, setCopied] = useState(false);
  const download = () => {
    const blob = new Blob([draft.content], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = "karta.arch.toml";
    anchor.click();
    URL.revokeObjectURL(url);
  };
  return (
    <>
      <div className="draft-scrim" aria-hidden="true" onClick={onClose} />
      <div className="draft-dialog" role="dialog" aria-modal="true" aria-label="karta.arch.toml 草案">
        <div className="draft-dialog-head">
          <strong>karta.arch.toml 草案</strong>
          <span className="tabular">{draft.modules} 个模块</span>
          <button type="button" onClick={onClose} aria-label="关闭">×</button>
        </div>
        <pre className="draft-dialog-body">{draft.content}</pre>
        <div className="draft-dialog-actions">
          <button
            type="button"
            className="summary-pill"
            onClick={() => {
              const text = draft.content;
              if (navigator.clipboard) {
                void navigator.clipboard.writeText(text).then(() => setCopied(true)).catch(() => setCopied(false));
              }
            }}
          >{copied ? "已复制" : "复制"}</button>
          <button type="button" className="summary-pill" onClick={download}>下载</button>
          <span className="muted">也可以运行 `karta arch init` 原子写入工作区根。</span>
        </div>
      </div>
    </>
  );
}

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
  onBusinessEmpty(empty: boolean): void;
}

export function ReflexionView({ client, recipe, onNode, onEdge, onBusinessEmpty }: Props) {
  const spacePan = useSpacePan();
  const mode = recipe.reflexionMode;
  const clusterQueryParams = useMemo(() => clusterParams(recipe), [recipe]);
  const reflectQueryParams = useMemo(() => reflexionParams(recipe), [recipe]);
  // 稳定序列化做请求身份：Audit/Blast 等无关 recipe 字段变化不重发查询。
  const clusterKey = JSON.stringify(clusterQueryParams);
  const reflectKey = JSON.stringify(reflectQueryParams);
  const clusterQuery = useData(
    () => (mode === "cluster" ? client.cluster(clusterQueryParams) : Promise.resolve(null)),
    [client, mode, clusterKey],
  );
  // 离线模式可以粘贴规则文件:解析成 ArchSpec JSON 后交给 WASM 引擎算四态。
  const [specDraft, setSpecDraft] = useState("");
  const [specError, setSpecError] = useState<string | null>(null);
  const [pastedSpec, setPastedSpec] = useState<string | null>(null);
  const reflexionQuery = useData(
    () => (mode === "reflect"
      ? client.reflexion(reflectQueryParams, pastedSpec ?? undefined)
      : Promise.resolve(null)),
    [client, mode, reflectKey, pastedSpec],
  );
  const cluster = clusterQuery.data;
  const reflexion: ReflexionResponse | null = reflexionQuery.data;
  const projection = reflexion?.view ?? null;

  const [draft, setDraft] = useState<ArchDraft | null>(null);
  const [draftBusy, setDraftBusy] = useState(false);
  const [draftError, setDraftError] = useState<string | null>(null);

  // 左栏据此在「没有可聚类数据 / 没有规则文件」时收起无效参数。
  const empty = mode === "cluster"
    ? cluster !== null && cluster.clusters.length === 0
    : reflexion !== null && (!reflexion.configured || (projection?.modules.length ?? 0) === 0);
  useEffect(() => {
    onBusinessEmpty(empty);
  }, [empty, onBusinessEmpty]);

  const budgetError = cluster ? clusterBudgetError(cluster) : null;
  const clusterGraph = useMemo(
    () => (mode === "cluster" && cluster && !budgetError && cluster.clusters.length > 0
      ? clusterLayoutGraph(cluster)
      : null),
    [budgetError, cluster, mode],
  );
  const ruleGraph = useMemo(
    () => (mode === "reflect" && projection && projection.modules.length > 0
      ? reflexionLayoutGraph(projection)
      : null),
    [mode, projection],
  );
  const clusterLayout = useElkLayout(clusterGraph, REFLEXION_LAYOUT_OPTIONS);
  const ruleLayout = useElkLayout(ruleGraph, REFLEXION_LAYOUT_OPTIONS);
  const layout = mode === "cluster" ? clusterLayout : ruleLayout;

  const links = useMemo<ReflexionLink[]>(() => {
    if (mode === "cluster") return cluster ? clusterLinks(cluster) : [];
    return projection ? reflexionLinks(projection) : [];
  }, [cluster, mode, projection]);

  const baseNodes = useMemo<GraphNode[]>(() => {
    const result: GraphNode[] = [];
    if (mode === "cluster" && cluster && !budgetError) {
      for (const clusterNode of cluster.clusters) {
        const position = clusterLayout.positions[clusterNode.id];
        if (!position) continue;
        result.push({
          id: clusterNode.id,
          type: "clusterCard",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          data: {
            cluster: clusterNode,
            onFile: (file: string) => onNode(inspectorFromClusterFile(file)),
            onInspect: () => onNode(inspectorFromCluster(clusterNode)),
          },
        });
      }
      return result;
    }
    if (mode === "reflect" && projection) {
      for (const module of projection.modules) {
        const id = moduleNodeId(module.id);
        const position = ruleLayout.positions[id];
        if (!position) continue;
        const verdict = reflexionModuleVerdict(module.id, projection);
        result.push({
          id,
          type: "moduleCard",
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          data: { module, ...verdict },
        });
      }
      const unmappedPosition = ruleLayout.positions[UNMAPPED_NODE_ID];
      if (unmappedPosition && projection.unmapped_files.length > 0) {
        result.push({
          id: UNMAPPED_NODE_ID,
          type: "unmappedCard",
          position: { x: unmappedPosition.x, y: unmappedPosition.y },
          width: unmappedNodeSize(projection.unmapped_files.length).width,
          height: unmappedNodeSize(projection.unmapped_files.length).height,
          data: {
            count: projection.summary.unmapped_files,
            files: projection.unmapped_files.map((file) => file.file),
            onFile: (file: string) => onNode(inspectorFromUnmapped({
              file,
              group: file.split("/")[0] ?? "",
              link_count: 0,
            })),
          },
        });
      }
    }
    return result;
  }, [budgetError, cluster, clusterLayout.positions, mode, onNode, projection, ruleLayout.positions]);

  const baseEdges = useMemo<ReflexionFlowEdge[]>(() => {
    return links.map((link) => {
      const route = layout.edges[link.id];
      const label = LINK_LABEL[link.kind];
      return {
        id: link.id,
        type: "elk",
        source: link.source,
        target: link.target,
        ...(label ? { label } : {}),
        data: { ...(route ? { route } : {}), labelClass: `reflexion-edge-${link.kind}` },
        style: LINK_STYLE[link.kind],
      };
    });
  }, [layout.edges, links]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges);

  const resetLayout = () => {
    interaction.resetLayout();
    setFitRequest((previous) => previous + 1);
  };

  const loadDraft = () => {
    if (mode !== "cluster") return;
    setDraftBusy(true);
    setDraftError(null);
    void client.archDraft(clusterQueryParams).then((value) => {
      setDraft(value);
      setDraftBusy(false);
    }).catch((error: unknown) => {
      setDraftError(error instanceof Error ? error.message : String(error));
      setDraftBusy(false);
    });
  };

  const error = mode === "cluster" ? clusterQuery.error : reflexionQuery.error;
  const loading = mode === "cluster" ? clusterQuery.loading : reflexionQuery.loading;
  // 首次进入(以及切换聚类/反射模式)必须等测量完成再适配一次视口:
  // 否则按半布局边界结算,右侧那一列卡片会被裁在画布外。
  const [fitRequest, setFitRequest] = useState(0);
  const fitIdentity = useMemo(
    () => (baseNodes.length > 0 ? `${mode}::${layoutSignature(baseNodes)}` : null),
    [baseNodes, mode],
  );

  const flow = (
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
        const payload = node.data as { cluster?: ClusterNode; module?: ReflexionModule };
        if (payload.cluster) onNode(inspectorFromCluster(payload.cluster));
        else if (payload.module) onNode(inspectorFromReflexionModule(payload.module));
      }}
      onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
      onNodeMouseLeave={() => interaction.hoverNode(null)}
      onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
      onEdgeMouseLeave={() => interaction.hoverEdge(null)}
      onEdgeClick={(_, edge) => {
        interaction.selectEdge(edge.id);
        const link = links.find((candidate) => candidate.id === edge.id);
        if (!link) return;
        const described = describeLink(link);
        onEdge(described.title, described.links);
      }}
    >
      <Background gap={24} size={1} color="var(--grid-dot)" />
      <CanvasLegend
        title={mode === "cluster" ? "聚类图例" : "反射图例"}
        items={mode === "cluster" ? CLUSTER_LEGEND_ITEMS : REFLEX_LEGEND_ITEMS}
      />
      <LayoutFitController
        identity={fitIdentity}
        nodeCount={baseNodes.length}
        request={fitRequest}
      />
      <FlowCanvasControlIsland
        onReset={resetLayout}
        canReset={interaction.canReset}
        fitPadding={0.08}
      />
    </ReactFlow>
  );

  let stage: ReactNode;
  if (error) {
    stage = <div className="view-message error">架构视图查询失败：{error}</div>;
  } else if (loading) {
    stage = <div className="view-message"><span className="spinner" />正在投影业务域…</div>;
  } else if (mode === "cluster") {
    if (budgetError) stage = <div className="view-message error">{budgetError}</div>;
    else if (!cluster || cluster.clusters.length === 0) {
      stage = (
        <div className="view-message">
          当前过滤口径下没有可聚类的业务域：要么仓库没有跨文件依赖，要么最小域文件数把结果全过滤了。
          可调低「最小域文件数」或关闭「隐藏孤立文件」。
        </div>
      );
    } else if (clusterLayout.loading) {
      stage = <div className="view-message"><span className="spinner" />正在布局业务域…</div>;
    } else if (clusterLayout.error) {
      stage = <div className="view-message error">ELK 布局失败：{clusterLayout.error}</div>;
    } else {
      stage = flow;
    }
  } else if (!reflexion) {
    stage = <div className="view-message"><span className="spinner" />正在读取 karta.arch.toml…</div>;
  } else if (!reflexion.configured) {
    stage = (
      <div className="view-message reflexion-empty">
        <strong>逻辑反射需要工作区根的 karta.arch.toml</strong>
        <span>{reflexion.hints[0] ?? "先运行 `karta arch init` 生成草案。"}</span>
        {client.mode === "wasm" ? (
          <div className="reflexion-spec-input">
            <textarea
              value={specDraft}
              spellCheck={false}
              placeholder={[
                "# 粘贴 karta.arch.toml",
                "version = 1",
                "mode = \"allowlist\"",
                "",
                "[[modules]]",
                "id = \"core\"",
                "include = [\"crates/core/**\"]",
              ].join("\n")}
              onChange={(event) => {
                setSpecDraft(event.target.value);
                setSpecError(null);
              }}
            />
            <Button
              variant="primary"
              disabled={specDraft.trim() === ""}
              onClick={() => {
                try {
                  setPastedSpec(JSON.stringify(parseArchSpec(specDraft)));
                  setSpecError(null);
                } catch (error) {
                  setSpecError(error instanceof Error ? error.message : String(error));
                }
              }}
            >用这份规则反射</Button>
            {specError && <span className="error">{specError}</span>}
            <span className="muted">
              也可以让宿主先跑 `karta arch spec --out archspec.json`，再用 `?archspec=archspec.json` 打开。
            </span>
          </div>
        ) : (
          <span className="muted">没有配置文件时用「业务域聚类」模式即可开箱使用。</span>
        )}
      </div>
    );
  } else if (!projection || projection.modules.length === 0) {
    stage = <div className="view-message">规则文件里没有可展示的模块。</div>;
  } else if (ruleLayout.loading) {
    stage = <div className="view-message"><span className="spinner" />正在布局逻辑模块…</div>;
  } else if (ruleLayout.error) {
    stage = <div className="view-message error">ELK 布局失败：{ruleLayout.error}</div>;
  } else {
    stage = flow;
  }

  const active = { nodes: interaction.nodes.length, edges: links.length };
  const summaryPill = mode === "cluster" && cluster ? (
    <MetricsPopover
      title="业务域聚类摘要"
      summary={`${cluster.summary.cluster_count} 域 · ${cluster.summary.file_count} 文件`}
      metrics={[
        { label: "核心口径", value: clusterSummaryLine(cluster.summary), hint: "core 确定性聚类" },
        { label: "模块度", value: cluster.summary.modularity.toFixed(3), hint: "Modularity" },
        { label: "分辨率 γ", value: cluster.summary.resolution.toFixed(2), hint: "γ 越大越倾向细粒度子域" },
        { label: "迭代次数", value: cluster.summary.iterations, hint: "聚类收敛轮数" },
        { label: "聚类边数", value: cluster.summary.edge_count, hint: "跨域依赖边" },
        { label: "孤立文件", value: cluster.summary.isolated_count, hint: "没有任何依赖连边", tone: cluster.summary.isolated_count > 0 ? "warn" : "default" },
        { label: "未展示", value: `${cluster.summary.omitted_cluster_count} 域 / ${cluster.summary.omitted_file_count} 文件`, hint: "小于最小域文件数或超出上限", tone: cluster.summary.omitted_cluster_count > 0 || cluster.summary.omitted_file_count > 0 ? "warn" : "default" },
        { label: "活跃节点 / 边", value: `${active.nodes} / ${active.edges}`, hint: "画布上真实渲染规模" },
      ]}
    >
      {cluster.hints.length > 0 && <div className="metrics-note">{cluster.hints.join(" · ")}</div>}
    </MetricsPopover>
  ) : mode === "reflect" && projection ? (
    <MetricsPopover
      title="逻辑反射摘要"
      summary={`✓ ${projection.summary.convergent_count} · ⚠ ${projection.summary.divergent_count} · ○ ${projection.summary.absent_count}`}
      metrics={[
        { label: "模块 / 文件", value: `${projection.summary.module_count} / ${projection.summary.file_count}`, hint: "规则文件声明的模块与文件" },
        { label: "已归档 / 未归档文件", value: `${projection.summary.mapped_files} / ${projection.summary.unmapped_files}`, hint: "不在 [[modules]] include 范围即未归档", tone: projection.summary.unmapped_files > 0 ? "warn" : "default" },
        { label: "✓ 一致 convergent", value: projection.summary.convergent_count, tone: "good", hint: "规则允许的依赖" },
        { label: "⚠ 违规 divergent", value: projection.summary.divergent_count, tone: projection.summary.divergent_count > 0 ? "risk" : "good", hint: "命中 forbid 或 allowlist 未声明" },
        { label: "forbid 命中", value: projection.summary.forbidden_count, hint: "显式 forbid 规则" },
        { label: "○ 缺失 absent", value: projection.summary.absent_count, hint: "规则要求但代码里没有的依赖" },
        { label: "allow / forbid 规则", value: `${projection.summary.allow_rules} / ${projection.summary.forbid_rules}`, hint: "karta.arch.toml 声明" },
        { label: "活跃节点 / 边", value: `${active.nodes} / ${active.edges}`, hint: "画布上真实渲染规模" },
        { label: "边截断", value: projection.truncated ? "已截断" : "未截断", tone: projection.truncated ? "warn" : "default", hint: "跨模块边按 src/dst 稳定排序" },
      ]}
    >
      {projection.truncated && (
        <div className="metrics-note">
          跨模块边按 src/dst 稳定排序后截断：显示 {projection.edges.length} 条边（过滤后、截断前口径见上方计数）。
        </div>
      )}
      {projection.summary.unmapped_files > 0 && (
        <div className="metrics-note">⚠ {projection.summary.unmapped_files} 个文件未归档到任何模块。</div>
      )}
      {projection.warnings.slice(0, 3).map((warning) => (
        <div className="metrics-note" key={warning}>{warning}</div>
      ))}
    </MetricsPopover>
  ) : undefined;
  const primaryAction = (
    <button
      type="button"
      className="view-action"
      title="用 core 的确定性聚类生成一份可提交的 karta.arch.toml 草案（只读，不写磁盘）"
      disabled={mode !== "cluster" || draftBusy}
      onClick={loadDraft}
    >{draftBusy ? "生成中…" : "生成 arch 草案"}</button>
  );
  const hasNotes = Boolean(
    draftError
    || (projection && (
      projection.warnings.length > 0
      || projection.summary.unmapped_files > 0
      || projection.truncated
    )),
  );
  const banner = hasNotes ? (
    <div className="view-banner warning" role="status">
      {draftError && <strong>草案生成失败：{draftError}</strong>}
      {projection?.truncated && (
        <span>跨模块边按 src/dst 稳定排序后截断：显示 {projection.edges.length} 条边。</span>
      )}
      {projection && projection.summary.unmapped_files > 0 && (
        <span>⚠ {projection.summary.unmapped_files} 个文件未归档到任何模块。</span>
      )}
      {projection?.warnings.slice(0, 3).map((warning) => (
        <span key={warning}>{warning}</span>
      ))}
    </div>
  ) : undefined;

  return (
    <ViewShell
      className="reflexion-view"
      ariaLabel="业务域聚类与逻辑反射"
      {...(summaryPill ? { summaryPill } : {})}
      primaryAction={primaryAction}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas reflexion-canvas">{stage}</div>
      {draft && <DraftDialog draft={draft} onClose={() => setDraft(null)} />}
    </ViewShell>
  );
}
