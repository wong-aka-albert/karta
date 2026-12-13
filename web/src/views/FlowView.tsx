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
import { flowParams } from "../api/params";
import type { BusinessFlowView, DataClient, EntryCandidate, PathEdge } from "../api/types";
import { CanvasLegend } from "../components/CanvasLegend";
import { FLOW_LEGEND_ITEMS } from "../components/legendItems";
import { OutcomeMatrixPanel } from "../components/OutcomeMatrixPanel";
import type { InspectorNode } from "../components/ui";
import { shortPath } from "../components/ui";
import { useData } from "../hooks/useData";
import type { FlowRenderMode, ViewRecipe } from "../state/recipe";
import { FlowDecisionTree } from "./FlowDecisionTree";
import { FlowSequence } from "./FlowSequence";
import { FlowSideEffectSlice } from "./FlowSideEffectSlice";
import { FlowSwimlane, type FlowHighlight } from "./FlowSwimlane";
import { FlowToolbar } from "./FlowToolbar";
import {
  ENTRY_KIND_ORDER,
  decisionTreeCount,
  entryKindIcon,
  entryKindLabel,
  flowBanners,
  inspectorFromFlowNode,
  outcomeHighlightEdges,
  outcomeHighlightNodes,
} from "./flowShared";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

const ENTRY_PAGE_SIZE = 8;

/**
 * 图例只出现在**画布形态**上。
 *
 * 时序是带粘性表头的 SVG 列表、决策树与副作用切片是纯文档列：右上角的浮动角标会压住
 * 它们的右侧列（状态码 / 副作用标签）。横泳道是唯一的真画布，且底部已有泳道图例，
 * 这里用 CSS 把角标压到状态条下方（`.flow-content .canvas-legend`），互不重叠。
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
  return (
    <div className="hub-picker entry-picker flow-entry-picker">
      <div className="hub-intro">
        <span className="eyebrow">BUSINESS FLOW · REQUEST LIFECYCLE</span>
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
    </div>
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
  if (query.error) return <div className="view-message error">业务流程查询失败：{query.error}</div>;
  if (!view || query.loading) {
    return <div className="view-message"><span className="spinner" />正在构建请求管道与 ICFG…</div>;
  }
  if (!view.entry) {
    return <div className="view-message error">入口不可解析：请重新选择，或用搜索指定具体函数/端点。</div>;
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
  return (
    <div className="business-flow-view">
      <FlowToolbar
        entry={entry}
        analysisMode={view.analysis_mode}
        nodeCount={view.icfg_nodes.length}
        edgeCount={view.icfg_edges.length}
        outcomeCount={view.outcomes.length}
        truncated={view.truncated}
        truncateReason={view.truncate_reason}
        recipe={recipe}
        onRecipe={onRecipe}
      />
      <FlowBanners view={view} />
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
      <div className="flow-footprint tabular">
        <span>{view.pipeline.stages.reduce((sum, stage) => sum + stage.steps.length, 0)} 管道步骤</span>
        <span>{view.pipeline.exceptions.length} 异常映射</span>
        <span>{view.pipeline.frontend_clients.length} 前端拦截器</span>
        <span>{decisionTreeCount(view.decision_tree)} 决策节点</span>
        <span>{view.sequence_events.length} 时序事件</span>
      </div>
    </div>
  );
}
