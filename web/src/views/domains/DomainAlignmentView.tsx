/**
 * 形态 3：物理-逻辑 Alluvial（Sankey）对齐映射图。
 *
 * 本文件包含:
 * - [`DomainAlignmentView`] —指标栏、权重切换、错放筛选、作用域面包屑与 SVG 画布;
 * - [`AlluvialCanvas`] —节点列 + 流带（纯 SVG，不引入 d3-sankey）;
 * - [`AlignmentMisplacedPanel`] —供右侧检视器「错放明细」标签复用的错放流带与样本列表;
 * - [`alignmentDrillScope`] / [`alignmentScopeTrail`] —物理目录下钻目标与面包屑纯函数。
 *
 * 交互:
 * - 单击节点/流带：选中并高亮关联流带，同时在右侧检视器查看该对象；
 * - 双击左侧可下钻物理目录（或点击画布头「下钻 … ↘」按钮）：进入下一级 `scope`；
 * - 面包屑单击返回上级；作用域切换期间画布保留旧图并显示加载遮罩，避免“点了没反应”。
 *
 * 口径:
 * - 事实全部来自 `GET /api/view/alignment?scope=…`（WASM 走 Worker `alignment` 投影）：
 *   全局左列是物理 Package/TopDir，点击可下钻目录后左列变为当前 scope 下一级
 *   Directory/File；右列逻辑域 + 底座、流带 `is_misplaced` 与指标都由 core 按当前 scope 判定;
 * - 排序与端口几何在 `layout/alluvialLayout.ts`（5 轮重心法），本文件不重算交叉;
 * - 流带只用三种语义色：真错放红、共享内核热点中性灰、其余正常蓝。同包纯门面
 *   绑定所属物理包；共享热点单独计为“共享 N 文件”，两者都不进入错放率分子。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import type {
  AlignmentRibbon,
  DataClient,
  DomainAlignmentNode,
  DomainAlignmentView as DomainAlignmentProjection,
  ViewFilters,
} from "../../api/types";
import { shortPath, type InspectorNode } from "../../shared/ui";
import { MetricsPopover, ViewContextPath, ViewShell, type ContextPathItem } from "../../components/shell/ViewShell";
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
  /** 把当前作用域投影上报给右侧检视器「错放明细」标签，避免再发一次请求。 */
  onViewData?(view: DomainAlignmentProjection | null): void;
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

/**
 * 左侧可下钻的物理目录 → 下一级 `scope`；文件/逻辑域/根伪分组 `(root)` 不可下钻。
 *
 * 全局节点 ID 沿用 `package:<path>` / `top_dir:<path>`，作用域节点为 `dir:<path>`。
 */
export function alignmentDrillScope(
  node: Pick<DomainAlignmentNode, "id" | "kind">,
): string | null {
  if (node.kind === "directory" && node.id.startsWith("dir:")) {
    const path = node.id.slice("dir:".length);
    return path.length > 0 ? path : null;
  }
  if (node.kind === "package" || node.kind === "top_dir") {
    const prefix = node.kind === "package" ? "package:" : "top_dir:";
    if (!node.id.startsWith(prefix)) return null;
    const path = node.id.slice(prefix.length);
    return path.length > 0 && path !== "(root)" ? path : null;
  }
  return null;
}

export interface AlignmentScopeStep {
  label: string;
  scope: string | null;
}

/** 作用域切换中的加载标题：一句短话，不重复解释内部计算过程。 */
export function alignmentLoadingTitle(
  scope: string | null | undefined,
  loadedScope: string | null | undefined,
): string {
  const target = scope ?? null;
  const loaded = loadedScope ?? null;
  if (target === loaded) return "正在刷新对齐…";
  return target === null ? "正在返回全局…" : `正在下钻到 ${target}…`;
}

/** 面包屑路径：全局 → `web` → `src`，每段都带可回退的目标 scope（最后一段是当前层）。 */
export function alignmentScopeTrail(scope: string | null | undefined): AlignmentScopeStep[] {
  const trail: AlignmentScopeStep[] = [{ label: "全局", scope: null }];
  let accumulated = "";
  for (const segment of (scope ?? "").split("/").filter(Boolean)) {
    accumulated = accumulated ? `${accumulated}/${segment}` : segment;
    trail.push({ label: segment, scope: accumulated });
  }
  return trail;
}

export type AlignmentRibbonTone = "misplaced" | "shared_hotspot" | "normal";

/** 流带语义色只由后端分类计数决定：真错放红 > 共享热点中性灰 > 正常蓝；门面不单独变色。 */
export function alignmentRibbonTone(
  ribbon: Pick<AlluvialRibbonBox, "is_misplaced" | "shared_hotspot_file_count">,
): AlignmentRibbonTone {
  if (ribbon.is_misplaced) return "misplaced";
  return ribbon.shared_hotspot_file_count > 0 ? "shared_hotspot" : "normal";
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
  const sharedHotspots = ribbon.shared_hotspot_file_count;
  const tone = alignmentRibbonTone(ribbon);
  const neutralShared = tone === "shared_hotspot";
  const stroke = tone === "misplaced"
    ? "var(--sem-risk)"
    : neutralShared
      ? "var(--sem-external)"
      : "var(--accent)";
  const details = [
    `${leftLabel} → ${rightLabel}`,
    `${ribbon.file_count} 文件 · ${ribbon.loc} LOC`,
    ...(ribbon.is_misplaced ? [`错放 ${ribbon.misplaced_file_count}/${ribbon.file_count} 文件（包内内聚弱，外部依赖集中在当前域）`] : []),
    ...(sharedHotspots > 0 ? [`共享内核热点 ${sharedHotspots}/${ribbon.file_count} 文件（不计入错放率）`] : []),
    ...(ribbon.facade_file_count > 0 ? [`同包纯门面 ${ribbon.facade_file_count}/${ribbon.file_count} 文件（绑定所属物理包）`] : []),
  ].join("\n");
  return (
    <path
      d={ribbon.path}
      className={`alluvial-ribbon${tone === "misplaced" ? " misplaced" : ""}${tone === "shared_hotspot" ? " shared-hotspot" : ""}${highlighted ? " highlighted" : ""}${dimmed ? " dimmed" : ""}`}
      fill={stroke}
      fillOpacity={tone === "misplaced" ? 0.28 : neutralShared ? 0.2 : 0.16}
      stroke={stroke}
      strokeOpacity={highlighted ? 0.95 : 0.45}
      strokeWidth={highlighted ? 1.4 : 0.6}
      onClick={onPick}
    >
      <title>{details}</title>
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
  onDrill,
  resetToken,
}: {
  boxes: readonly AlluvialNodeBox[];
  side: "left" | "right";
  weight: AlluvialWeight;
  activeId: string | null;
  onPick(id: string): void;
  onNode(node: AlluvialNodeBox): void;
  onDrill?(scope: string): void;
  resetToken: number;
}) {
  // 可下钻节点单击后延迟 350ms 打开检视器：既立刻高亮选中，又给双击留出不触发布局重排的窗口。
  const pendingInspect = useRef<number | null>(null);
  useEffect(() => () => {
    if (pendingInspect.current !== null) {
      window.clearTimeout(pendingInspect.current);
      pendingInspect.current = null;
    }
  }, [boxes, resetToken]);
  return (
    <g className={`alluvial-column ${side}`}>
      {boxes.map((box) => {
        const empty = box.weight <= 0;
        const drillScope = side === "left" ? alignmentDrillScope(box) : null;
        const compactMetric = weight === "loc" ? String(box.loc) : String(box.file_count);
        const compactChars = Math.max(
          6,
          Math.floor(Math.max(36, box.width - 24 - compactMetric.length * 6.5) / 6.3),
        );
        const fullChars = Math.max(8, Math.floor(Math.max(48, box.width - 16) / 6.5));
        return (
          <g
            key={box.id}
            className={`alluvial-node${activeId === box.id ? " active" : ""}${empty ? " empty" : ""}${drillScope ? " drillable" : ""}`}
          >
            <rect
              x={box.x}
              y={box.y}
              width={box.width}
              height={Math.max(2, box.height)}
              rx={5}
              fill={empty ? "var(--bg-hover)" : "var(--bg-card)"}
              stroke={activeId === box.id ? "var(--accent)" : "var(--border-subtle)"}
              onClick={(event) => {
                // 单击只负责选中/高亮 + 检视器详情；双击才下钻，避免“想看一眼却把画布翻页”。
                if (event.detail > 1) return;
                onPick(box.id);
                if (!drillScope) {
                  onNode(box);
                  return;
                }
                if (pendingInspect.current !== null) window.clearTimeout(pendingInspect.current);
                pendingInspect.current = window.setTimeout(() => {
                  pendingInspect.current = null;
                  onNode(box);
                }, 350);
              }}
              onDoubleClick={(event) => {
                if (!drillScope || !onDrill) return;
                event.preventDefault();
                event.stopPropagation();
                if (pendingInspect.current !== null) {
                  window.clearTimeout(pendingInspect.current);
                  pendingInspect.current = null;
                }
                onDrill(drillScope);
              }}
            >
              <title>{`${box.label}\n${box.file_count} 文件 · ${box.loc} LOC${drillScope ? "\n双击下钻" : ""}`}</title>
            </rect>
            {box.height >= 38 && (
              <>
                <text
                  x={box.x + 8}
                  y={box.y + 15}
                  className="alluvial-node-label"
                >{`${shortPath(box.label, Math.max(4, fullChars - 2))}${drillScope ? " ↘" : ""}`}</text>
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
                >{`${shortPath(box.label, Math.max(4, compactChars - 2))}${drillScope ? " ↘" : ""}`}</text>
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
  activeNode,
  onActiveNode,
  onSelectRibbon,
  onNode,
  onDrill,
  onlyMisplaced,
  resetToken,
}: {
  view: DomainAlignmentProjection;
  layout: AlluvialLayout;
  weight: AlluvialWeight;
  selectedRibbon: string | null;
  activeNode: string | null;
  onActiveNode(id: string | null): void;
  onSelectRibbon(ribbon: AlluvialRibbonBox | null): void;
  onNode(node: InspectorNode): void;
  onDrill(scope: string): void;
  onlyMisplaced: boolean;
  resetToken: number;
}) {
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
              onActiveNode(null);
              onSelectRibbon(selected?.id === ribbon.id ? null : ribbon);
              onNode(inspectorFromAlignmentRibbon(
                {
                  left_id: ribbon.leftId,
                  right_id: ribbon.rightId,
                  file_count: ribbon.file_count,
                  loc: ribbon.loc,
                  is_misplaced: ribbon.is_misplaced,
                  misplaced_file_count: ribbon.misplaced_file_count,
                  facade_file_count: ribbon.facade_file_count,
                  shared_hotspot_file_count: ribbon.shared_hotspot_file_count,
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
        onPick={(id) => {
          onSelectRibbon(null);
          onActiveNode(activeNode === id ? null : id);
        }}
        onNode={(box) => onNode(inspectorFromAlignmentNode({
          id: box.id,
          label: box.label,
          kind: box.kind,
          file_count: box.file_count,
          loc: box.loc,
        }, {
          side: "left",
          leftNodes: view.left_nodes,
          rightNodes: view.right_nodes,
          ribbons: view.ribbons,
        }))}
        onDrill={onDrill}
        resetToken={resetToken}
      />
      <NodeColumn
        boxes={layout.right}
        side="right"
        weight={weight}
        activeId={selected?.rightId ?? activeNode}
        onPick={(id) => {
          onSelectRibbon(null);
          onActiveNode(activeNode === id ? null : id);
        }}
        onNode={(box) => onNode(inspectorFromAlignmentNode({
          id: box.id,
          label: box.label,
          kind: box.kind,
          file_count: box.file_count,
          loc: box.loc,
        }, {
          side: "right",
          leftNodes: view.left_nodes,
          rightNodes: view.right_nodes,
          ribbons: view.ribbons,
        }))}
        resetToken={resetToken}
      />
    </svg>
  );
}

/**
 * 右侧检视器「错放明细」标签的内容：与主画布共享同一份投影，不再占画布宽度。
 *
 * 列表条目单击选中对应流带并更新检视器证据；样本文件优先展示后端给出的错放样本。
 */
export function AlignmentMisplacedPanel({
  view,
  selectedRibbon,
  onPick,
}: {
  view: DomainAlignmentProjection;
  selectedRibbon?: string | null;
  onPick(ribbon: AlignmentRibbon): void;
}) {
  const misplaced = view.ribbons
    .filter((ribbon) => ribbon.is_misplaced)
    .map((ribbon) => ({
      ribbon,
      misplacedCount: ribbon.misplaced_file_count ?? ribbon.file_count,
      leftLabel: labelOf(view.left_nodes, ribbon.left_id),
      rightLabel: labelOf(view.right_nodes, ribbon.right_id),
    }));
  const totalMisplaced = misplaced.reduce((sum, item) => sum + item.misplacedCount, 0);
  const totalShared = view.shared_hotspot_file_count
    ?? view.ribbons.reduce((sum, ribbon) => sum + (ribbon.shared_hotspot_file_count ?? 0), 0);
  return (
    <section className="alluvial-misplaced" aria-label="错放明细">
      <header>
        <strong>错放文件</strong>
        <span className="tabular muted">
          {totalMisplaced} 文件 · {misplaced.length} 条流带
        </span>
      </header>
      {misplaced.length === 0 ? (
        <p className="muted">
          {totalShared > 0
            ? `没有真错放文件；共享 ${totalShared} 文件为共享内核热点，仅作中性展示，不计入错放率。`
            : "没有错放文件：物理目录与逻辑域完全一致。"}
        </p>
      ) : (
        <ul>
          {misplaced.map(({ ribbon, misplacedCount, leftLabel, rightLabel }) => {
            const ribbonIndex = view.ribbons.indexOf(ribbon);
            const ribbonId = ribbonIndex >= 0 ? `r${ribbonIndex}` : `${ribbon.left_id}→${ribbon.right_id}`;
            const selected = selectedRibbon === ribbonId;
            return (
              <li key={ribbonId}>
                <button
                  type="button"
                  className={selected ? "active" : ""}
                  aria-pressed={selected}
                  onClick={() => onPick(ribbon)}
                  title={`${leftLabel} → ${rightLabel}（错放 ${misplacedCount}/${ribbon.file_count} 文件；单击选中并高亮对应流带）`}
                >
                  <span className="alluvial-misplaced-route">
                    <strong>{leftLabel}</strong> → <strong>{rightLabel}</strong>
                  </span>
                  <span className="tabular">{misplacedCount}/{ribbon.file_count} 文件</span>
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
  onViewData,
  refreshToken = 0,
}: Props) {
  const [scope, setScope] = useState<string | null>(null);
  // 选中流带/权重等只改 recipe 的展示字段，normalizeRecipe 会重建 filters 对象；
  // 用内容键做依赖，避免每次选择都重复请求同一份对齐投影。
  const filtersKey = JSON.stringify(filters);
  const query = useData(
    () => client.alignment({ ...filters, scope }),
    [client, filtersKey, scope, refreshToken],
  );
  const view = query.data;
  const [activeNode, setActiveNode] = useState<string | null>(null);
  const [drillEpoch, setDrillEpoch] = useState(0);
  /** 瞬时请求（命中缓存约 20ms）不闪遮罩；超过 120ms 仍未回来才显示一行进度。 */
  const [loadingVisible, setLoadingVisible] = useState(false);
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
  const navigateScope = (next: string | null) => {
    if (next === scope) return;
    setScope(next);
    setActiveNode(null);
    // 取消单击后尚未触发的检视器延时，避免切换作用域后弹出旧节点详情。
    setDrillEpoch((value) => value + 1);
    // 旧流带 ID 属于上一级作用域，切换目录时一并清掉，避免跨 scope 误高亮。
    chooseRibbon(null);
  };
  const [bounds, setBounds] = useState<Size>({ width: 900, height: 560 });
  const [canvasEl, setCanvasEl] = useState<HTMLDivElement | null>(null);

  useEffect(() => {
    onBusinessEmpty(view !== null && view.left_nodes.length === 0 && view.right_nodes.length === 0);
  }, [onBusinessEmpty, view]);

  useEffect(() => {
    if (!query.loading || !view) {
      setLoadingVisible(false);
      return;
    }
    const timer = window.setTimeout(() => setLoadingVisible(true), 120);
    return () => window.clearTimeout(timer);
  }, [query.loading, view]);

  // 右侧检视器「错放明细」复用同一份当前作用域投影，不另发一次对齐请求。
  useEffect(() => {
    onViewData?.(view);
  }, [onViewData, view]);
  useEffect(() => () => {
    onViewData?.(null);
  }, [onViewData]);

  useEffect(() => {
    if (!activeNode || !view) return;
    const exists = view.left_nodes.some((node) => node.id === activeNode)
      || view.right_nodes.some((node) => node.id === activeNode);
    if (!exists) setActiveNode(null);
  }, [activeNode, view]);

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
  const sharedHotspotFiles = view
    ? (view.shared_hotspot_file_count ?? view.ribbons.reduce((sum, ribbon) => sum + (ribbon.shared_hotspot_file_count ?? 0), 0))
    : 0;
  const facadeFiles = view
    ? (view.facade_file_count ?? view.ribbons.reduce((sum, ribbon) => sum + (ribbon.facade_file_count ?? 0), 0))
    : 0;
  const trail = alignmentScopeTrail(scope);
  const contextItems: ContextPathItem[] = trail.map((step, index) => ({
    label: step.label,
    title: step.scope ? `作用域 ${step.scope}（点击返回）` : "全仓全局顶层口径",
    current: index === trail.length - 1,
    ...(index < trail.length - 1 ? { onClick: () => navigateScope(step.scope) } : {}),
  }));
  const summaryPill = view ? (
    <MetricsPopover
      title="物理-逻辑对齐质量"
      summary={`物理 ${view.left_nodes.length} → 逻辑 ${view.right_nodes.length} · 共享 ${sharedHotspotFiles} 文件 · 错放 ${misplacedPercent}%`}
      metrics={[
        { label: "物理目录节点", value: view.left_nodes.length, hint: "左列物理 Package / TopDir（下钻后为 Directory / File）" },
        { label: "逻辑域节点", value: view.right_nodes.length, hint: "当前作用域内关联的逻辑域 + 共享底座" },
        { label: "流带数", value: view.ribbons.length, hint: "物理 → 逻辑文件流" },
        { label: "共享内核热点", value: `${sharedHotspotFiles} 文件`, hint: "非门面、外部入边来自至少三个不同业务域并归属 shared_kernel；中性展示，不计入错放率", tone: "muted" },
        { label: "同包纯门面", value: `${facadeFiles} 文件`, hint: "标准入口、几乎无独立定义且只重导出同包实现；绑定所属物理包，不计入错放率", tone: "muted" },
        { label: "真错放占比", value: `${misplacedPercent}%`, hint: "仅非门面、同包内聚不足一半且跨包业务依赖 ≥70% 集中在异域的文件才计入；共享热点与纯门面不进入分子", tone: layout && layout.misplacedRatio > 0 ? "warn" : "good" },
        ...metrics.map((row) => ({ label: row.label, value: row.value, hint: row.hint })),
      ]}
    />
  ) : undefined;
  const banner = view && view.ribbons.length === 0 && !empty ? (
    <div className="view-banner warning" role="status">
      左右两列之间没有任何文件流：物理与逻辑完全无关，或投影被截断。
    </div>
  ) : undefined;
  const activeLeftNode = activeNode && view
    ? view.left_nodes.find((node) => node.id === activeNode)
    : undefined;
  const activeDrillScope = activeLeftNode ? alignmentDrillScope(activeLeftNode) : null;
  const primaryAction = activeLeftNode && activeDrillScope ? (
    <button
      type="button"
      className="view-action alluvial-drill-action"
      title={`下钻到 ${activeDrillScope}（也可双击左侧目录）`}
      onClick={() => navigateScope(activeDrillScope)}
    >下钻 {shortPath(activeLeftNode.label, 26)} ↘</button>
  ) : undefined;
  const loadedScope = view ? (view.scope ?? null) : null;
  const loadingTitle = alignmentLoadingTitle(scope, loadedScope);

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
        <strong>{scope ? "当前作用域下没有可对齐的数据" : "没有可对齐的数据"}</strong>
        <span className="muted">
          {scope
            ? `作用域 ${scope} 内没有命中任何已归属文件。`
            : "当前规则与过滤口径下没有任何文件归属到域或底座。"}
        </span>
      </div>
    );
  } else if (layout && view) {
    stage = (
      <div className={`alluvial-stage${query.loading ? " is-loading" : ""}`} aria-busy={query.loading}>
        <div className="alluvial-canvas" ref={setCanvasEl}>
          <AlluvialCanvas
            view={view}
            layout={layout}
            weight={weight}
            selectedRibbon={selectedRibbon}
            activeNode={activeNode}
            onActiveNode={setActiveNode}
            onSelectRibbon={(ribbon) => chooseRibbon(ribbon ? ribbon.id : null)}
            onNode={onNode}
            onDrill={navigateScope}
            onlyMisplaced={onlyMisplaced}
            resetToken={drillEpoch}
          />
        </div>
        {loadingVisible && (
          <div className="alluvial-loading" role="status" aria-live="polite">
            <div className="alluvial-loading-card">
              <span className="spinner" aria-hidden="true" />
              <strong>{loadingTitle}</strong>
            </div>
          </div>
        )}
      </div>
    );
  } else {
    stage = <div className="view-message"><span className="spinner" />正在计算对齐布局…</div>;
  }

  return (
    <ViewShell
      className="domain-alignment-view"
      ariaLabel="物理-逻辑对齐"
      contextPath={<ViewContextPath items={contextItems} />}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="contracts-canvas domain-alignment-canvas" aria-busy={query.loading}>{stage}</div>
    </ViewShell>
  );
}