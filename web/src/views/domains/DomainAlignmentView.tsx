/**
 * 形态 3：物理-逻辑 Alluvial（Sankey）对齐映射图。
 *
 * 本文件包含:
 * - [`DomainAlignmentView`] —指标栏、权重切换、错放筛选与 SVG 画布;
 * - [`AlluvialCanvas`] —节点列 + 流带（纯 SVG，不引入 d3-sankey）;
 * - [`MisplacedPanel`] —勾选「只看错放」后列出的样本文件。
 *
 * 口径:
 * - 事实全部来自 `GET /api/view/alignment`（WASM 走 Worker `alignment` 投影）：
 *   左列物理 Package/TopDir、右列逻辑域 + 底座、流带 `is_misplaced` 都由 core 判定;
 * - 排序与端口几何在 `layout/alluvialLayout.ts`（5 轮重心法），本文件不重算交叉;
 * - 流带颜色只区分「错放 / 正常」：颜色数量越多，读者越难把带宽和域对上。
 */

import { useEffect, useMemo, useState } from "react";
import type {
  DataClient,
  DomainAlignmentNode,
  DomainAlignmentView as DomainAlignmentProjection,
  ViewFilters,
} from "../../api/types";
import { shortPath, type InspectorNode } from "../../shared/ui";
import { MetricsPopover, ViewShell } from "../../components/shell/ViewShell";
import { normalizeRecipe, type ViewRecipe } from "../../state/recipe";
import { useData } from "../../hooks/useData";
import {
  layoutAlluvial,
  type AlluvialLayout,
  type AlluvialNodeBox,
  type AlluvialRibbonBox,
  type AlluvialWeight,
} from "../../layout/alluvialLayout";
import {
  inspectorFromAlignmentNode,
  inspectorFromAlignmentRibbon,
  metricRows,
} from "../../shared/domainGovernanceShared";

interface Props {
  client: DataClient;
  filters: ViewFilters;
  /** 投影口径（面积 / 只看错放 / 选中流带）由 App 注入同一份 ViewRecipe；省略时退化为旧默认。 */
  recipe?: ViewRecipe;
  onRecipe?(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onBusinessEmpty(empty: boolean): void;
  refreshToken?: number;
}

interface Size {
  width: number;
  height: number;
}

const PADDING = 10;
const GAP = 8;
const MIN_NODE_HEIGHT = 26;

function nodeById(nodes: readonly DomainAlignmentNode[], id: string): DomainAlignmentNode | undefined {
  return nodes.find((node) => node.id === id);
}

function labelOf(nodes: readonly DomainAlignmentNode[], id: string): string {
  return nodeById(nodes, id)?.label ?? id;
}

function Ribbon({
  ribbon,
  leftLabel,
  rightLabel,
  highlighted,
  dimmed,
  onPick,
}: {
  ribbon: AlluvialRibbonBox;
  leftLabel: string;
  rightLabel: string;
  highlighted: boolean;
  dimmed: boolean;
  onPick(): void;
}) {
  const stroke = ribbon.is_misplaced ? "var(--sem-risk)" : "var(--accent)";
  return (
    <path
      d={ribbon.path}
      className={`alluvial-ribbon${ribbon.is_misplaced ? " misplaced" : ""}${highlighted ? " highlighted" : ""}${dimmed ? " dimmed" : ""}`}
      fill={stroke}
      fillOpacity={ribbon.is_misplaced ? 0.28 : 0.16}
      stroke={stroke}
      strokeOpacity={highlighted ? 0.95 : 0.45}
      strokeWidth={highlighted ? 1.4 : 0.6}
      onClick={onPick}
    >
      <title>
        {`${leftLabel} → ${rightLabel}\n${ribbon.file_count} 文件 · ${ribbon.loc} LOC${ribbon.is_misplaced ? "\n错放（物理 ≠ 逻辑）" : ""}`}
      </title>
    </path>
  );
}

function NodeColumn({
  boxes,
  side,
  weight,
  activeId,
  onPick,
  onNode,
}: {
  boxes: readonly AlluvialNodeBox[];
  side: "left" | "right";
  weight: AlluvialWeight;
  activeId: string | null;
  onPick(id: string): void;
  onNode(node: AlluvialNodeBox): void;
}) {
  return (
    <g className={`alluvial-column ${side}`}>
      {boxes.map((box) => {
        const empty = box.weight <= 0;
        const compactMetric = weight === "loc" ? String(box.loc) : String(box.file_count);
        const compactChars = Math.max(
          6,
          Math.floor(Math.max(36, box.width - 24 - compactMetric.length * 6.5) / 6.3),
        );
        const fullChars = Math.max(8, Math.floor(Math.max(48, box.width - 16) / 6.5));
        return (
          <g key={box.id} className={`alluvial-node${activeId === box.id ? " active" : ""}${empty ? " empty" : ""}`}>
            <rect
              x={box.x}
              y={box.y}
              width={box.width}
              height={Math.max(2, box.height)}
              rx={5}
              fill={empty ? "var(--bg-hover)" : "var(--bg-card)"}
              stroke={activeId === box.id ? "var(--accent)" : "var(--border-subtle)"}
              onClick={() => {
                // 一次点击做两件事：高亮该节点（过滤另一侧流带）+ 在检视器里说明它是谁。
                onPick(box.id);
                onNode(box);
              }}
            >
              <title>{`${box.label}\n${box.file_count} 文件 · ${box.loc} LOC`}</title>
            </rect>
            {box.height >= 38 && (
              <>
                <text
                  x={box.x + 8}
                  y={box.y + 15}
                  className="alluvial-node-label"
                >{shortPath(box.label, fullChars)}</text>
                <text
                  x={box.x + 8}
                  y={box.y + 30}
                  className="alluvial-node-metric"
                >{`${box.file_count} 文件 · ${box.loc} LOC`}</text>
              </>
            )}
            {box.height >= 18 && box.height < 38 && (
              <>
                <text
                  x={box.x + 8}
                  y={box.y + box.height / 2}
                  dominantBaseline="central"
                  className="alluvial-node-label"
                >{shortPath(box.label, compactChars)}</text>
                <text
                  x={box.x + box.width - 8}
                  y={box.y + box.height / 2}
                  dominantBaseline="central"
                  textAnchor="end"
                  className="alluvial-node-metric tabular"
                >{compactMetric}</text>
              </>
            )}
          </g>
        );
      })}
    </g>
  );
}

function AlluvialCanvas({
  view,
  layout,
  weight,
  selectedRibbon,
  onSelectRibbon,
  onNode,
  onlyMisplaced,
}: {
  view: DomainAlignmentProjection;
  layout: AlluvialLayout;
  weight: AlluvialWeight;
  selectedRibbon: string | null;
  onSelectRibbon(ribbon: AlluvialRibbonBox | null): void;
  onNode(node: InspectorNode): void;
  onlyMisplaced: boolean;
}) {
  const [activeNode, setActiveNode] = useState<string | null>(null);
  const selected = layout.ribbons.find((ribbon) => ribbon.id === selectedRibbon) ?? null;
  const svgWidth = Math.max(1, layout.width);
  const svgHeight = Math.max(1, layout.height);
  return (
    <svg
      className="alluvial-svg"
      width={svgWidth}
      height={svgHeight}
      viewBox={`0 0 ${svgWidth} ${svgHeight}`}
      role="img"
      aria-label="物理目录到逻辑域的流带图"
    >
      {layout.ribbons.map((ribbon) => {
        const highlighted = selected !== null
          ? selected.id === ribbon.id
            || selected.leftId === ribbon.leftId
            || selected.rightId === ribbon.rightId
          : activeNode !== null && (ribbon.leftId === activeNode || ribbon.rightId === activeNode);
        const dimmed = onlyMisplaced && !ribbon.is_misplaced;
        return (
          <Ribbon
            key={ribbon.id}
            ribbon={ribbon}
            leftLabel={labelOf(view.left_nodes, ribbon.leftId)}
            rightLabel={labelOf(view.right_nodes, ribbon.rightId)}
            highlighted={highlighted}
            dimmed={dimmed}
            onPick={() => {
              onSelectRibbon(selected?.id === ribbon.id ? null : ribbon);
              onNode(inspectorFromAlignmentRibbon(
                {
                  left_id: ribbon.leftId,
                  right_id: ribbon.rightId,
                  file_count: ribbon.file_count,
                  loc: ribbon.loc,
                  is_misplaced: ribbon.is_misplaced,
                  sample_files: ribbon.sample_files,
                },
                nodeById(view.left_nodes, ribbon.leftId),
                nodeById(view.right_nodes, ribbon.rightId),
              ));
            }}
          />
        );
      })}
      <NodeColumn
        boxes={layout.left}
        side="left"
        weight={weight}
        activeId={selected?.leftId ?? activeNode}
        onPick={(id) => setActiveNode(activeNode === id ? null : id)}
        onNode={(box) => onNode(inspectorFromAlignmentNode({
          id: box.id,
          label: box.label,
          kind: box.kind,
          file_count: box.file_count,
          loc: box.loc,
        }))}
      />
      <NodeColumn
        boxes={layout.right}
        side="right"
        weight={weight}
        activeId={selected?.rightId ?? activeNode}
        onPick={(id) => setActiveNode(activeNode === id ? null : id)}
        onNode={(box) => onNode(inspectorFromAlignmentNode({
          id: box.id,
          label: box.label,
          kind: box.kind,
          file_count: box.file_count,
          loc: box.loc,
        }))}
      />
    </svg>
  );
}

function MisplacedPanel({
  view,
  layout,
  onPick,
}: {
  view: DomainAlignmentProjection;
  layout: AlluvialLayout;
  onPick(ribbon: AlluvialRibbonBox): void;
}) {
  const misplaced = layout.ribbons.filter((ribbon) => ribbon.is_misplaced);
  return (
    <section className="alluvial-misplaced" aria-label="错放文件">
      <header>
        <strong>错放文件</strong>
        <span className="tabular muted">
          {misplaced.reduce((sum, ribbon) => sum + ribbon.file_count, 0)} 文件 · {misplaced.length} 条流带
        </span>
      </header>
      {misplaced.length === 0 ? (
        <p className="muted">没有错放文件：物理目录与逻辑域完全一致。</p>
      ) : (
        <ul>
          {misplaced.map((ribbon) => {
            const leftLabel = labelOf(view.left_nodes, ribbon.leftId);
            const rightLabel = labelOf(view.right_nodes, ribbon.rightId);
            return (
              <li key={ribbon.id}>
                <button type="button" onClick={() => onPick(ribbon)} title={`${leftLabel} → ${rightLabel}（在右侧检视器展开样本文件）`}>
                  <span className="alluvial-misplaced-route">
                    <strong>{leftLabel}</strong> → <strong>{rightLabel}</strong>
                  </span>
                  <span className="tabular">{ribbon.file_count} 文件</span>
                </button>
                <ul className="alluvial-samples">
                  {ribbon.sample_files.slice(0, 3).map((file) => (
                    <li key={file}><code title={file}>{shortPath(file, 34)}</code></li>
                  ))}
                </ul>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

export function DomainAlignmentView({
  client,
  filters,
  recipe,
  onRecipe,
  onNode,
  onBusinessEmpty,
  refreshToken = 0,
}: Props) {
  const query = useData(() => client.alignment(filters), [client, filters, refreshToken]);
  const view = query.data;
  const weight: AlluvialWeight = recipe?.alignmentWeight ?? "file_count";
  const onlyMisplaced = recipe?.alignmentOnlyMisplaced ?? false;
  const [localSelected, setLocalSelected] = useState<string | null>(null);
  const selectedRibbon = recipe ? recipe.alignmentSelected : localSelected;
  const chooseRibbon = (next: string | null) => {
    if (recipe && onRecipe) {
      onRecipe(normalizeRecipe({ ...recipe, alignmentSelected: next }));
    } else {
      setLocalSelected(next);
    }
  };
  const [bounds, setBounds] = useState<Size>({ width: 900, height: 560 });
  const [canvasEl, setCanvasEl] = useState<HTMLDivElement | null>(null);

  useEffect(() => {
    onBusinessEmpty(view !== null && view.left_nodes.length === 0 && view.right_nodes.length === 0);
  }, [onBusinessEmpty, view]);

  useEffect(() => {
    if (!canvasEl) return;
    const resize = () => {
      setBounds({
        width: Math.max(320, canvasEl.clientWidth),
        height: Math.max(240, canvasEl.clientHeight),
      });
    };
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(canvasEl);
    return () => observer.disconnect();
  }, [canvasEl]);

  const nodeWidth = Math.min(220, Math.max(136, Math.floor(bounds.width * 0.27)));
  const layout = useMemo(() => (
    view
      ? layoutAlluvial(view, {
        width: bounds.width,
        height: bounds.height,
        weight,
        nodeWidth,
        padding: PADDING,
        gap: GAP,
        minNodeHeight: MIN_NODE_HEIGHT,
      })
      : null
  ), [bounds.height, bounds.width, nodeWidth, view, weight]);

  // 后端的对齐视图是扁平指标（不是 `metrics` 子对象）：这里只做形状转换，不改数值。
  const metrics = view
    ? metricRows({
      v_measure: view.v_measure,
      homogeneity: view.homogeneity,
      completeness: view.completeness,
      mean_dos: view.mean_dos,
      mean_dof: view.mean_dof,
      directory_purity: view.directory_purity,
    })
    : [];
  const empty = view !== null && view.left_nodes.length === 0 && view.right_nodes.length === 0;
  const misplacedPercent = layout ? (layout.misplacedRatio * 100).toFixed(0) : "0";
  const summaryPill = view ? (
    <MetricsPopover
      title="物理-逻辑对齐质量"
      summary={`物理 ${view.left_nodes.length} → 逻辑 ${view.right_nodes.length} · 错放 ${misplacedPercent}%`}
      metrics={[
        { label: "物理目录节点", value: view.left_nodes.length, hint: "左列物理 Package / TopDir" },
        { label: "逻辑域节点", value: view.right_nodes.length, hint: "右列逻辑域 + 共享底座" },
        { label: "流带数", value: view.ribbons.length, hint: "物理 → 逻辑文件流" },
        { label: "错放权重占比", value: `${misplacedPercent}%`, hint: "is_misplaced 流带按当前面积口径加权", tone: layout && layout.misplacedRatio > 0 ? "warn" : "good" },
        ...metrics.map((row) => ({ label: row.label, value: row.value, hint: row.hint })),
      ]}
    />
  ) : undefined;
  const banner = view && view.ribbons.length === 0 && !empty ? (
    <div className="view-banner warning" role="status">
      左右两列之间没有任何文件流：物理与逻辑完全无关，或投影被截断。
    </div>
  ) : undefined;

  let stage: React.ReactNode;
  if (query.error) {
    stage = (
      <div className="view-message error">
        对齐投影失败：{query.error}
        <span className="muted">该形态需要 Bridge `GET /api/view/alignment`（或 WASM Worker `alignment` 投影）。</span>
      </div>
    );
  } else if (query.loading && !view) {
    stage = <div className="view-message"><span className="spinner" />正在计算物理-逻辑对齐…</div>;
  } else if (empty) {
    stage = (
      <div className="view-message domain-governance-empty">
        <strong>没有可对齐的数据</strong>
        <span className="muted">当前规则与过滤口径下没有任何文件归属到域或底座。</span>
      </div>
    );
  } else if (layout && view) {
    stage = (
      <div className="alluvial-stage">
        <div className="alluvial-canvas" ref={setCanvasEl}>
          <AlluvialCanvas
            view={view}
            layout={layout}
            weight={weight}
            selectedRibbon={selectedRibbon}
            onSelectRibbon={(ribbon) => chooseRibbon(ribbon ? ribbon.id : null)}
            onNode={onNode}
            onlyMisplaced={onlyMisplaced}
          />
        </div>
        <MisplacedPanel
          view={view}
          layout={layout}
          onPick={(ribbon) => {
            chooseRibbon(ribbon.id);
            onNode(inspectorFromAlignmentRibbon(
              {
                left_id: ribbon.leftId,
                right_id: ribbon.rightId,
                file_count: ribbon.file_count,
                loc: ribbon.loc,
                is_misplaced: ribbon.is_misplaced,
                sample_files: ribbon.sample_files,
              },
              nodeById(view.left_nodes, ribbon.leftId),
              nodeById(view.right_nodes, ribbon.rightId),
            ));
          }}
        />
      </div>
    );
  } else {
    stage = <div className="view-message"><span className="spinner" />正在计算对齐布局…</div>;
  }

  return (
    <ViewShell
      className="domain-alignment-view"
      ariaLabel="物理-逻辑对齐"
      {...(summaryPill ? { summaryPill } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas domain-alignment-canvas">{stage}</div>
    </ViewShell>
  );
}