/**
 * 契约视图的初始视口口径：目标端点 → 参与方并集包围盒 → 可读的 center/zoom。
 *
 * 本文件包含:
 * - [`ContractFocusRect`]/[`ContractFocusTarget`]/[`ContractViewport`] —焦点与视口的数据形状;
 * - [`contractFocusEndpoint`] —确定性目标端点选择（首个已联通 HTTP → 首个已联通 → 首个端点）;
 * - [`contractAbsoluteRect`] —把 ELK 的父相对坐标沿 `parent` 链累加成 React Flow 画布绝对矩形;
 * - [`contractFocusTarget`] —目标端点与其直接调用方/处理方的并集包围盒，附带布局/筛选身份键;
 * - [`contractFocusViewport`] —包围盒 + 画布尺寸 → `setCenter` 用的中心与 zoom（带可读下限/上限）。
 *
 * 口径:
 * - 坐标一律按画布绝对坐标计算：ELK 只给父相对坐标，复合容器内的端点/参与方必须累加父原点，
 *   否则 `setCenter` 会把视口落到容器左上角;
 * - 不硬编码任何本仓端点：选择与包围盒只由 data + ELK 布局确定，同一份 data/布局永远给出同一结果;
 * - 身份键 [`ContractFocusTarget.key`] 只在布局或筛选真正改变时变化，
 *   悬停、选中、Audit/Blast 叠加、Inspector 开合与节点拖拽都不会让视口跳回初始位置。
 */

import type { ContractEndpointCard, ContractsView } from "../../api/types";
import type { ContractEdgeLink } from "../../layout/contractsGraph";
import type { LayoutPosition } from "../../layout/types";

/** 画布绝对坐标下的矩形（端点/参与方卡片在 ELK 布局中的位置与尺寸）。 */
export interface ContractFocusRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 一次初始定位的目标：身份键 + 目标端点 + 需要同屏的并集包围盒。 */
export interface ContractFocusTarget {
  /** 布局/筛选身份；值不变时不得重设用户视口。 */
  key: string;
  /** 目标端点节点 ID（中间总线里的端点卡，非参与方）。 */
  endpointId: string;
  /** 目标端点 + 直接调用方/处理方的并集包围盒。 */
  rect: ContractFocusRect;
  /** 目标端点自身的矩形：并集装不下时用它做锚点，保证主卡居中可读。 */
  endpointRect: ContractFocusRect;
}

/** `ReactFlow.setCenter` 需要的中心点与缩放。 */
export interface ContractViewport {
  x: number;
  y: number;
  zoom: number;
}

/** React Flow 画布尺寸（store 的 `width`/`height`）。 */
export interface ContractsCanvasSize {
  width: number;
  height: number;
}

/** 初始 zoom 上限：0.85 时 12px 的端点路径文本仍清晰可读，也远好于全量 fitView。 */
export const CONTRACT_FOCUS_MAX_ZOOM = 0.85;
/** 初始 zoom 下限：再小卡片正文就不可读，此时宁可让用户自己平移/缩放。 */
export const CONTRACT_FOCUS_MIN_ZOOM = 0.62;
/** 包围盒到画布边缘的留白（屏幕像素），左右参与方不会被裁到边上。 */
export const CONTRACT_FOCUS_MARGIN = 12;
/** parent 链防御上限：坏数据造成环时放弃定位，绝不死循环。 */
const MAX_PARENT_DEPTH = 32;

/**
 * 确定性目标端点：优先首个「已联通 HTTP」端点，其次首个任何协议的已联通端点，
 * 再次数据里的首个端点（没有 Connected 时聚焦首个 endpoint）。
 */
export function contractFocusEndpoint(
  endpoints: readonly ContractEndpointCard[],
): ContractEndpointCard | null {
  return endpoints.find(
    (endpoint) => endpoint.protocol === "http" && endpoint.health === "connected",
  )
    ?? endpoints.find((endpoint) => endpoint.health === "connected")
    ?? endpoints[0]
    ?? null;
}

/**
 * ELK 父相对坐标 → 画布绝对坐标。
 *
 * 复合容器里的端点挂在「契约端点总线」下、参与方挂在左右模块容器下，
 * 因此必须累加所有祖先原点；节点缺失或 parent 链断裂/成环时返回 `null`（宁可不定也不定错）。
 */
export function contractAbsoluteRect(
  positions: Readonly<Record<string, LayoutPosition>>,
  id: string,
): ContractFocusRect | null {
  const node = positions[id];
  if (!node) return null;
  let x = node.x;
  let y = node.y;
  let parentId = node.parent;
  const visited = new Set<string>([id]);
  let depth = 0;
  while (parentId !== undefined) {
    if (visited.has(parentId) || depth >= MAX_PARENT_DEPTH) return null;
    const parent = positions[parentId];
    if (!parent) return null;
    visited.add(parentId);
    x += parent.x;
    y += parent.y;
    parentId = parent.parent;
    depth += 1;
  }
  return { x, y, width: node.width, height: node.height };
}

function unionRect(rects: readonly ContractFocusRect[]): ContractFocusRect | null {
  if (rects.length === 0) return null;
  let left = Number.POSITIVE_INFINITY;
  let top = Number.POSITIVE_INFINITY;
  let right = Number.NEGATIVE_INFINITY;
  let bottom = Number.NEGATIVE_INFINITY;
  for (const rect of rects) {
    left = Math.min(left, rect.x);
    top = Math.min(top, rect.y);
    right = Math.max(right, rect.x + rect.width);
    bottom = Math.max(bottom, rect.y + rect.height);
  }
  return { x: left, y: top, width: right - left, height: bottom - top };
}

/**
 * 初始定位目标：目标端点 + 它的直接调用方（`calls_endpoint` 源）与处理方（`handled_by` 目标）。
 *
 * 只取真实边两端的参与方；布局未就位（端点没有坐标）时返回 `null`，避免用上一轮旧坐标定位。
 */
export function contractFocusTarget(
  view: Pick<ContractsView, "endpoints">,
  links: readonly ContractEdgeLink[],
  positions: Readonly<Record<string, LayoutPosition>>,
): ContractFocusTarget | null {
  const endpoint = contractFocusEndpoint(view.endpoints);
  if (!endpoint) return null;
  const endpointRect = contractAbsoluteRect(positions, endpoint.id);
  if (!endpointRect) return null;
  const rects: ContractFocusRect[] = [endpointRect];
  for (const link of links) {
    const participantId = link.edge.relation === "calls_endpoint" && link.edge.dst === endpoint.id
      ? link.source
      : link.edge.relation === "handled_by" && link.edge.src === endpoint.id
        ? link.target
        : null;
    if (participantId === null) continue;
    const rect = contractAbsoluteRect(positions, participantId);
    if (rect) rects.push(rect);
  }
  const rect = unionRect(rects) ?? endpointRect;
  return {
    key: [
      endpoint.id,
      Math.round(rect.x),
      Math.round(rect.y),
      Math.round(rect.width),
      Math.round(rect.height),
    ].join("|"),
    endpointId: endpoint.id,
    rect,
    endpointRect,
  };
}

/**
 * 包围盒 → 视口：zoom 在 [`CONTRACT_FOCUS_MIN_ZOOM`, `CONTRACT_FOCUS_MAX_ZOOM`] 之间。
 *
 * - 能装下就装下（留出 [`CONTRACT_FOCUS_MARGIN`] 像素），中心取并集包围盒中心;
 * - 装不下（窄画布/超大区段）时贴着可读下限，并改用 `anchor`（目标端点自身）居中，
 *   保证主卡始终可读；左右参与方交给用户平移或用 Controls 的 fit 看全图。
 */
export function contractFocusViewport(
  rect: ContractFocusRect,
  size: ContractsCanvasSize,
  options: {
    maxZoom?: number;
    minZoom?: number;
    margin?: number;
    anchor?: ContractFocusRect;
  } = {},
): ContractViewport {
  const maxZoom = Math.max(0.01, options.maxZoom ?? CONTRACT_FOCUS_MAX_ZOOM);
  const minZoom = Math.min(options.minZoom ?? CONTRACT_FOCUS_MIN_ZOOM, maxZoom);
  const margin = Math.max(0, options.margin ?? CONTRACT_FOCUS_MARGIN);
  const availableWidth = Math.max(1, size.width - margin * 2);
  const availableHeight = Math.max(1, size.height - margin * 2);
  const width = Math.max(1, rect.width);
  const height = Math.max(1, rect.height);
  const fit = Math.min(availableWidth / width, availableHeight / height);
  const center = options.anchor !== undefined && fit < minZoom ? options.anchor : rect;
  return {
    x: center.x + center.width / 2,
    y: center.y + center.height / 2,
    zoom: Math.min(maxZoom, Math.max(minZoom, fit)),
  };
}