/**
 * 视图：业务流程与状态（`#v=flow`）——Phase 3 的统一业务流工作台。
 *
 * 本文件包含:
 * - [`FlowView`] —入口选择页（按 HTTP/RPC/MCP/Event/Handler/主程序/公开 API 置顶分组）
 *   与四种互补形态的同源渲染：横泳道 + Outcome Matrix（默认）/ 纵向时序 /
 *   折叠决策树 / 精简副作用切片;
 * - [`FlowEntryPicker`] —入口候选分组卡片（`BusinessFlowView.candidates` 的唯一消费点）;
 * - [`FlowBanners`] —降级/截断/源码过期横幅（降级绝不静默，ADR-3）。
 *
 * 硬约束:
 * - 四种形态读**同一份** `BusinessFlowView`，没有任何旧的 `lanes`/`steps` 平行通道；
 * - 分析口径由 `analysis_mode` 显式展示：`degraded_summary_only` 一定带横幅与升级提示；
 * - 布局仍在 Worker 里，本文件只组装参数、分派形态与转发证据（`file:line`）。
 */

import { useMemo, useState } from "react";
import { flowParams } from "../../state/params";
import type { BusinessFlowView, DataClient, EntryCandidate, PathEdge } from "../../api/types";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { FLOW_LEGEND_ITEMS } from "../../components/base/legendItems";
import { OutcomeMatrixPanel } from "./OutcomeMatrixPanel";
import {
  MetricsPopover,
  ViewContextPath,
  ViewShell,
} from "../../components/shell/ViewShell";
import type { InspectorNode } from "../../shared/ui";
import { shortPath, truncateReasonLabel } from "../../shared/ui";
import { useData } from "../../hooks/useData";
import type { FlowRenderMode, ViewRecipe } from "../../state/recipe";
import { FlowDecisionTree } from "./FlowDecisionTree";
import { FlowSequence } from "./FlowSequence";
import { FlowSideEffectSlice } from "./FlowSideEffectSlice";
import { FlowSwimlane, visibleFlowSlice, type FlowHighlight } from "./FlowSwimlane";
import { FlowToPathAction } from "../../components/base/viewActions";
import {
  ENTRY_KIND_ORDER,
  analysisModeLabel,
  decisionTreeCount,
  entryKindIcon,
  entryKindLabel,
  flowBanners,
  inspectorFromFlowNode,
  outcomeHighlightEdges,
  outcomeHighlightNodes,
} from "../../shared/flowShared";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

const ENTRY_PAGE_SIZE = 8;

/**
 * 图例只出现在横泳道真画布形态上；CanvasLegend 统一落在右上角，不再占用顶栏。
 */
export function flowLegendPlacement(mode: FlowRenderMode): "top-right" | null {
  return mode === "swimlane" ? "top-right" : null;
}

export function FlowEntryPicker({
  view,
  loading,
  error,
  recipe,
  onRecipe,
}: {
  view: BusinessFlowView | null;
  loading: boolean;
  error: string | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}) {
  const entrySummary = view ? (
    <MetricsPopover
      title="业务流程入口候选"
      summary={`${view.candidates.length} 入口候选`}
      metrics={[
        { label: "候选总数", value: view.candidates.length, hint: "按 HTTP/RPC/MCP → 事件 → Handler → 主程序 → 公开 API 置顶" },
        { label: "当前筛选", value: `${recipe.flowDepth} 跳 · ${recipe.flowNodes} 节点上限`, hint: "在左栏「当前筛选 / 高级参数」调整" },
        { label: "当前形态", value: recipe.flowMode, hint: "在左栏「投影与分组」切换四种形态" },
      ]}
    />
  ) : undefined;
  return (
    <ViewShell
      className="hub-picker entry-picker flow-entry-picker"
      ariaLabel="业务流程入口候选"
      {...(entrySummary ? { summaryPill: entrySummary } : {})}
    >
      <div className="hub-intro">
        <span className="eyebrow">从入口开始</span>
        <h2>从业务入口展开全生命周期</h2>
        <p>
          入口按 HTTP/RPC/MCP 端点 → 事件通道 → Handler → 主程序 → 公开 API 确定性置顶；
          也可以按 Ctrl+K 搜索任意函数作为起点。
        </p>
      </div>
      {loading && <div className="view-message"><span className="spinner" />正在发现业务入口…</div>}
      {error && <div className="view-message error">入口发现失败：{error}</div>}
      {view && ENTRY_KIND_ORDER.map((kind) => {
        const candidates = view.candidates
          .filter((entry) => entry.entry_kind === kind)
          .slice(0, ENTRY_PAGE_SIZE);
        if (candidates.length === 0) return null;
        return (
          <section className="entry-group" key={kind}>
            <h3>
              <span className="entry-kind-icon">{entryKindIcon(kind)}</span>
              {entryKindLabel(kind)}
              <span className="tabular">{view.candidates.filter((entry) => entry.entry_kind === kind).length}</span>
            </h3>
            <div className="hub-grid">
              {candidates.map((entry, index) => (
                <button
                  key={entry.id}
                  className="sem-fn"
                  title={entry.id}
                  onClick={() => onRecipe({ ...recipe, view: "flow", focus: entry.id })}
                >
                  <span className="hub-rank tabular">{String(index + 1).padStart(2, "0")}</span>
                  <span className="kind-icon">{entryKindIcon(kind)}</span>
                  <strong>{entry.label}</strong>
                  <small title={`${entry.file}:${entry.line}`}>{shortPath(entry.file, 34)}:{entry.line}</small>
                  <span className="degree-pill tabular">↑{entry.out_degree} · {entry.reachable_groups} 组</span>
                </button>
              ))}
            </div>
          </section>
        );
      })}
      {view && view.candidates.length === 0 && (
        <div className="empty-state">没有发现业务入口；请用搜索指定任意函数，或先用 CLI 生成带 `flow_index` 的索引。</div>
      )}
    </ViewShell>
  );
}

export function FlowBanners({ view }: { view: BusinessFlowView }) {
  const banners = flowBanners(view);
  if (banners.length === 0) return null;
  return (
    <div className="flow-banners">
      {banners.map((banner) => (
        <div key={`${banner.tone}:${banner.title}`} className={`flow-banner tone-${banner.tone}`}>
          <strong>{banner.title}</strong>
          <span>{banner.detail}</span>
        </div>
      ))}
    </div>
  );
}

/**
 * 画布应当高亮哪一行：**悬停预览优先于点击锁定**，两者都必须仍在当前载荷里。
 *
 * 抽成纯函数是为了让「锁定不会被悬停打断、悬停移开后又回到锁定行」这条语义
 * 可以被单测直接钉住（组件里的鼠标事件在 node 环境跑不了）。
 */
export function activeOutcomeId(
  outcomes: readonly { id: string }[],
  lockedId: string | null,
  hoveredId: string | null,
): string | null {
  const known = (candidate: string | null): string | null => (
    candidate !== null && outcomes.some((outcome) => outcome.id === candidate) ? candidate : null
  );
  return known(hoveredId) ?? known(lockedId);
}

export function FlowView({ client, recipe, onRecipe, onNode, onEdge }: Props) {
  const params = useMemo(() => flowParams(recipe), [recipe]);
  const query = useData(() => client.flow(params), [client, params]);
  const view = query.data;
  /**
   * Outcome Matrix 的两种联动状态（互相独立）:
   * - `lockedOutcome`：点击锁定，切换入口/行消失前一直有效；
   * - `hoveredOutcome`：悬停预览，移开鼠标立刻失效。
   * 画布高亮优先级 `hovered ?? locked`：悬停只做临时对比，不会悄悄改掉锁定。
   */
  const [lockedOutcome, setLockedOutcome] = useState<string | null>(null);
  const [hoveredOutcome, setHoveredOutcome] = useState<string | null>(null);
  /** 当前联动状态属于哪个入口/口径；切换后立刻清空，避免把 A 入口的锁定带到 B 入口。 */
  const [outcomeScope, setOutcomeScope] = useState<string | null>(null);
  // 换入口/换口径后旧行 id 可能已不存在：按当前载荷派生「仍然有效」的选择，
  // 避免矩阵显示「已高亮」而画布其实什么都没高亮。
  const activeOutcome = activeOutcomeId(view?.outcomes ?? [], lockedOutcome, hoveredOutcome);
  const lockedId = activeOutcomeId(view?.outcomes ?? [], lockedOutcome, null);
  const hoveredId = activeOutcomeId(view?.outcomes ?? [], null, hoveredOutcome);
  const highlight = useMemo<FlowHighlight | null>(() => {
    if (view === null || activeOutcome === null) return null;
    const row = view.outcomes.find((outcome) => outcome.id === activeOutcome);
    if (!row) return null;
    const nodes = outcomeHighlightNodes(row, view.icfg_nodes);
    // 边高亮用端点身份（`src → dst`）而不是 `icfg_edges` 下标：画布隐藏纯工具节点后
    // 会重新编号边 id，旧下标会指到别的边上。
    return { nodes, edges: outcomeHighlightEdges(view.icfg_edges, nodes) };
  }, [view, activeOutcome]);

  if (!recipe.focus) {
    return (
      <FlowEntryPicker
        view={view}
        loading={query.loading}
        error={query.error}
        recipe={recipe}
        onRecipe={onRecipe}
      />
    );
  }
  const backToEntries = () => onRecipe({ ...recipe, view: "flow", focus: null });
  const focusContext = (label: string) => (
    <ViewContextPath
      items={[
        { label: "← 入口候选", title: "返回入口候选列表", onClick: backToEntries },
        { label, current: true, title: recipe.focus ?? label },
      ]}
    />
  );
  if (query.error) {
    return (
      <ViewShell
        className="business-flow-view"
        ariaLabel="业务流程与状态"
        contextPath={focusContext(recipe.focus ?? "入口")}
      >
        <div className="view-message error">业务流程查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!view || query.loading) {
    return (
      <ViewShell
        className="business-flow-view"
        ariaLabel="业务流程与状态"
        contextPath={focusContext(recipe.focus ?? "入口")}
      >
        <div className="view-message"><span className="spinner" />正在构建请求管道与 ICFG…</div>
      </ViewShell>
    );
  }
  if (!view.entry) {
    return (
      <ViewShell
        className="business-flow-view"
        ariaLabel="业务流程与状态"
        contextPath={focusContext(recipe.focus ?? "入口")}
      >
        <div className="view-message error">入口不可解析：请重新选择，或用搜索指定具体函数/端点。</div>
      </ViewShell>
    );
  }

  const entry: EntryCandidate = view.entry;
  const mode = recipe.flowMode;
  const legendPlacement = flowLegendPlacement(mode);
  // 换入口/换口径即重置矩阵联动（同一入口内的悬停/锁定不受影响）。
  const outcomeScopeKey = `${entry.id}\u0000${view.analysis_mode}`;
  if (outcomeScope !== outcomeScopeKey) {
    setOutcomeScope(outcomeScopeKey);
    setLockedOutcome(null);
    setHoveredOutcome(null);
  }
  const foldedPureCount = view.icfg_nodes.filter((node) => node.folded_pure).length;
  const visibleSlice = visibleFlowSlice(view.icfg_nodes, view.icfg_edges, recipe.flowShowPure);
  const pipelineSteps = view.pipeline.stages.reduce((sum, stage) => sum + stage.steps.length, 0);
  const summaryPill = (
    <MetricsPopover
      title="业务流程摘要"
      summary={`${view.icfg_nodes.length} 节点 · ${view.icfg_edges.length} 边 · ${view.outcomes.length} 终态`}
      metrics={[
        { label: "分析口径", value: analysisModeLabel(view.analysis_mode), hint: view.analysis_mode === "degraded_summary_only" ? "降级摘要模式：请查看顶部横幅" : "完整 ICFG/管道分析口径" },
        { label: "入口", value: `${entryKindLabel(entry.entry_kind)} · ${entry.label}`, hint: entry.id },
        { label: "入口文件位置", value: `${shortPath(entry.file, 42)}:${entry.line}`, hint: `${entry.file}:${entry.line}` },
        { label: "管道步骤", value: pipelineSteps, hint: `${view.pipeline.stages.length} 个阶段` },
        { label: "异常映射", value: view.pipeline.exceptions.length, hint: "显式异常 → 终态映射" },
        { label: "前端拦截器", value: view.pipeline.frontend_clients.length, hint: "串联的前端触发端（若包含）" },
        { label: "决策节点", value: decisionTreeCount(view.decision_tree), hint: "决策树形态的折叠决策节点" },
        { label: "时序事件", value: view.sequence_events.length, hint: "时序形态事件序列" },
        { label: "折叠纯工具节点", value: foldedPureCount, hint: recipe.flowShowPure ? `当前显示纯工具节点（可见 ${visibleSlice.nodes.length} 节点）` : `当前折叠隐藏 ${visibleSlice.hidden} 个纯工具节点`, tone: !recipe.flowShowPure && foldedPureCount > 0 ? "warn" : "default" },
        { label: "预算截断", value: view.truncated ? "已截断" : "未截断", tone: view.truncated ? "warn" : "default", hint: view.truncated ? `已按${truncateReasonLabel(view.truncate_reason)}截断` : "当前深度/节点预算内完整" },
        { label: "当前形态", value: recipe.flowMode, hint: "左栏「投影与分组」切换四形态" },
      ]}
    >
      {view.truncated && (
        <div className="metrics-note">
          已按{truncateReasonLabel(view.truncate_reason)}截断：当前裁剪后 {visibleSlice.nodes.length} 节点 / {visibleSlice.edges.length} 边；可在左栏降低深度或节点上限重试。
        </div>
      )}
    </MetricsPopover>
  );
  const banners = flowBanners(view);
  return (
    <ViewShell
      className="business-flow-view"
      ariaLabel="业务流程与状态"
      contextPath={focusContext(entry.label)}
      summaryPill={summaryPill}
      primaryAction={<FlowToPathAction recipe={recipe} onRecipe={onRecipe} />}
      {...(banners.length > 0 ? { banner: <FlowBanners view={view} /> } : {})}
    >
      <div className={`flow-content mode-${mode}`}>
        {legendPlacement !== null && (
          <CanvasLegend title="业务流图例" items={FLOW_LEGEND_ITEMS} placement={legendPlacement} />
        )}
        {mode === "swimlane" && (
          <>
            <FlowSwimlane
              view={view}
              showPure={recipe.flowShowPure}
              highlight={highlight}
              onNode={onNode}
              onEdge={onEdge}
            />
            <OutcomeMatrixPanel
              outcomes={view.outcomes}
              lockedId={lockedId}
              hoveredId={hoveredId}
              onLock={setLockedOutcome}
              onHover={setHoveredOutcome}
            />
          </>
        )}
        {mode === "sequence" && <FlowSequence events={view.sequence_events} onEdge={onEdge} />}
        {mode === "decision_tree" && (
          <FlowDecisionTree
            // 换入口必须重置折叠集合与光标：新树的节点 id 与旧树毫无关系。
            key={`${entry.id}:${view.analysis_mode}`}
            tree={view.decision_tree}
            onSelect={(node) => {
              const matched = view.icfg_nodes.find((candidate) => candidate.id === node.id);
              if (matched) {
                onNode(inspectorFromFlowNode(matched));
                return;
              }
              onNode({
                id: node.id,
                label: node.label,
                kind: node.kind,
                file: null,
                line: 1,
                end_line: 1,
                ...(node.guard ? { signature: node.guard } : {}),
              });
            }}
          />
        )}
        {mode === "side_effects" && (
          <FlowSideEffectSlice
            nodes={view.side_effect_slice.nodes}
            edges={view.side_effect_slice.edges}
            onNode={onNode}
          />
        )}
      </div>
    </ViewShell>
  );
}
