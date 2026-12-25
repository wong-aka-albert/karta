import type { ElkNode } from "elkjs/lib/elk-api";
import type {
  ContractEndpointCard,
  ContractFlowEdge,
  ContractFlowNode,
  ContractFlowRole,
  ContractLocalFlow,
  ContractPort,
  ContractPortSource,
  ContractTypeRole,
  NodeKind,
  PathEdge,
} from "../../../api/types";
import { BUSINESS_LAYOUT_OPTIONS } from "../../../layout/businessGraph";
import { nodeKindLabel, shortPath } from "../../../shared/ui";
import { qualifiedContractFlowLabel } from "../contractsGroupGraph";
import { contractEffectModalityLabel, contractMethodToken, endpointBadges } from "./catalog";
import {
  buildContractDefinitionDisplay,
  contractFlowCallCount,
  contractFlowDtoSemantics,
  contractFlowNodeSummary,
  contractFlowOccurrences,
  contractTypeMentionsLabel,
  normalizeContractFlow,
  parseContractTypeSummary,
  type ContractDefinitionDisplayModel,
  type ContractDigestItem,
} from "./contractDefinition";

export {
  CONTRACT_DTO_ROLE_CODES,
  CONTRACT_DTO_ROLE_LABELS,
  contractDefinitionDtoSemantics,
  contractDtoRoleCode,
  contractDtoRoleLabel,
  contractFlowDtoSemantics,
} from "./contractDefinition";
export type { ContractDtoRoleOrigin, ContractDtoSemantics } from "./contractDefinition";

// ---------------------------------------------------------------------------
// 单接口局部流向（ELK 布局与边语义）
// ---------------------------------------------------------------------------



export const CONTRACT_FLOW_LAYOUT_OPTIONS: Record<string, string> = {
  ...BUSINESS_LAYOUT_OPTIONS,
  // 逻辑分区（调用方 → 入参 DTO → 主卡 → 右区）+ 模型顺序固定同层先后；
  // 分区图禁用孤立分量网格，避免未连线卡片被甩到独立网格区域。
  "elk.partitioning.activate": "true",
  "elk.separateConnectedComponents": "false",
  "elk.layered.considerModelOrder.strategy": "PREFER_NODES",
  "elk.layered.considerModelOrder.components": "MODEL_ORDER",
  // 同层内严格按 children 的稳定优先序（上区 DTO 根/嵌套在前、下区独立处理方在后）排列，
  // 避免默认交叉最小化在真实混合调用链上把 handler 提到 upper DTO 上方。
  "elk.layered.crossingMinimization.forceNodeModelOrder": "true",
  "elk.spacing.nodeNode": "32",
  // 84 是规范下限：仍留足列间距，同时避免 5 节点真实接口被无谓压到 60% 以下。
  "elk.layered.spacing.nodeNodeBetweenLayers": "84",
  "elk.padding": "[top=24,left=24,bottom=24,right=24]",
};

export type ContractFlowDirection = "RIGHT" | "DOWN";

export function contractFlowLayoutOptions(direction: ContractFlowDirection): Record<string, string> {
  return {
    ...CONTRACT_FLOW_LAYOUT_OPTIONS,
    "elk.direction": direction,
    // RIGHT 方向：partition + PREFER_NODES/MODEL_ORDER + forceNodeModelOrder 保持右 1 上区 DTO
    // 位于独立 handler 之上（同列底≤顶、零重叠）；保持默认 NETWORK_SIMPLEX。
    // DOWN 方向：轴向翻转后 NETWORK_SIMPLEX 会把 handler 放进右 1 第一层，使嵌套更深的 DTO 行
    // 落到 handler 下方；改用 ELK 的 LONGEST_PATH 分层策略（不加任何节点 layerConstraint，不抛配置异常），
    // 将 handler 推到右 1 最后子层，右 1 upper DTO 全部在 handler 之前，右 2 继续在其下。
    ...(direction === "DOWN" ? { "elk.layered.layering.strategy": "LONGEST_PATH" } : {}),
  };
}

// 仅用于卡片宽度从基础宽平滑增长到最大宽；与字段/类型是否保留无关。
const DIGEST_WIDTH_SATURATION_CHARS = 240;
const DTO_BASE_WIDTH = 284;
const DTO_MAX_WIDTH = 340;
const DTO_BASE_HEIGHT = 92;
const TABLE_BASE_WIDTH = 256;
const TABLE_MAX_WIDTH = 320;
const TABLE_BASE_HEIGHT = 88;
const ENDPOINT_BASE_WIDTH = 380;
const ENDPOINT_MAX_WIDTH = 460;
const ENDPOINT_MIN_HEIGHT = 156;

// 尺寸估算与卡片 CSS 共用同一组行高/内边距口径（contractsView.css L3 段落）。
const FLOW_TEXT_CHAR_PX = 7.6;
const FLOW_PATH_CHAR_PX = 7.9;
const FLOW_DOC_CHAR_PX = 7.2;
const FLOW_ROW_HEIGHT = 18;
const FLOW_ROLE_HEIGHT = 20;
const FLOW_SUB_HEIGHT = 15;
const FLOW_MONO_CHAR_PX = 7.4;
const FLOW_PORT_TYPE_CHAR_PX = 7.2;
const FLOW_PORT_LINE_HEIGHT = 16;
const STANDARD_INNER_X = 24; // padding 10*2 + border 3+1
const STANDARD_CHROME_Y = 18; // padding 8*2 + border 1+1
const STANDARD_GAP = 2;
const DIGEST_EMPTY_HEIGHT = 18;
const DIGEST_NOTE_HEIGHT = 18;
const CARD_SAFETY_Y = 6;

// 主卡 endpoint（必须与 CSS `.role-endpoint` 的 padding / border / gap 对齐）
const ENDPOINT_INNER_X = 32; // padding 14*2 + border 3+1
const ENDPOINT_CHROME_Y = 26; // padding 12*2 + border 1+1
const ENDPOINT_GAP = 4;
const ENDPOINT_HEAD_GAP = 2;
const ENDPOINT_TOP_LINE = 18;
const ENDPOINT_TOP_MIN = 20;
const ENDPOINT_TOP_GAP_X = 5;
const ENDPOINT_TOP_GAP_Y = 3;
const ENDPOINT_PATH_LINE = 18;
const HANDLER_BLOCK_BORDER = 1;
const HANDLER_BLOCK_PAD_TOP = 8;
const HANDLER_BLOCK_GAP = 6;
const IO_HEADING_HEIGHT = 16;
const IO_GROUP_GAP = 3;
const IO_NONE_HEIGHT = 18;
const IO_PORTS_GAP = 4;
const IO_PORT_TRACK = 10;
const IO_PORT_PAD_X = 16;
const IO_PORT_BORDER_X = 3;
const IO_PORT_PAD_Y = 8;
const IO_PORT_BORDER_Y = 2;
const IO_PORT_MIN = 26;
const IO_PORT_GAP_X = 5;
const IO_PORT_GAP_Y = 2;
// 中文 extractor 徽标（路径/查询/JSON/文件/请求头…）按全角 2 单位估算，10px 字号约 6px/单位；
// `textUnits` 把 CJK 记为 2 单位，因此等价于中文约 12px/字（保守），ASCII 约 6px/字符。
const IO_PORT_BADGE_CHAR = 6;
const IO_PORT_BADGE_PAD = 12;
const IO_PORT_ARROW = 12;
const IO_PORT_TYPE_MIN = 72;
const IO_OUTPUTS_GAP = 3;
const OUTPUT_LABEL_W = 40;
const OUTPUT_LABEL_GAP = 6;
const OUTPUT_PORT_PAD_X = 14;
const OUTPUT_PORT_BORDER_X = 2;
const OUTPUT_PORT_PAD_Y = 6;
const OUTPUT_PORT_BORDER_Y = 2;
const OUTPUT_TYPE_MIN = 60;

// DTO / Schema 表（必须与 CSS `.role-dto` / `.role-table` / schema 表对齐）
const DIGEST_INNER_X = 28; // padding 12*2 + border 3+1
const DIGEST_CHROME_Y = 22; // padding 10*2 + border 1+1
const DIGEST_GAP = 5;
const DIGEST_HEAD_GAP = 3;
const DIGEST_BADGE_HEIGHT = 18;
const DIGEST_BADGE_GAP = 4;
const DIGEST_BADGE_ROW_GAP = 3;
const DIGEST_BADGES_MIN = 20;
const SCHEMA_HEAD_HEIGHT = 22;
const SCHEMA_ROW_LINE = 16;
const SCHEMA_ROW_PAD_Y = 7; // padding 3*2 + border-top 1
const SCHEMA_ROW_MIN = 24;
const SCHEMA_TABLE_BORDER = 2;
const SCHEMA_PAD_X = 16;
const SCHEMA_COL_GAP = 8;
const SCHEMA_NAME_FRACTION = 0.42;
const ENUM_PILL_LINE = 16;
const ENUM_PILL_PAD_X = 14; // padding 6*2 + border 2
const ENUM_PILL_PAD_Y = 6; // padding 2*2 + border 2
const ENUM_PILL_MIN = 22;
const ENUM_PILL_GAP = 4;

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** 全角/CJK 字符占 2 个单位，ASCII 占 1 个；用于保守折行估算，不依赖 DOM 测量。 */
const WIDE_CHAR_RE = /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6]/u;

function charUnits(ch: string): number {
  return WIDE_CHAR_RE.test(ch) ? 2 : 1;
}

function textUnits(text: string): number {
  let units = 0;
  for (const ch of text) units += charUnits(ch);
  return units;
}

function wrappedLinesAt(text: string, maxPx: number, charPx: number): number {
  if (!text) return 0;
  const capacity = Math.max(1, Math.floor(maxPx / charPx) - 1);
  let lines = 0;
  for (const part of text.split(/\r?\n/)) {
    lines += Math.max(1, Math.ceil(textUnits(part) / capacity));
  }
  return Math.max(1, lines);
}

function wrappedLines(text: string, maxPx: number): number {
  return wrappedLinesAt(text, maxPx, FLOW_TEXT_CHAR_PX);
}

/** 横向 flex-wrap 徽标行数估算（宽度已含 padding）。 */
function flexWrapRowCount(widths: readonly number[], maxWidth: number, gap: number): number {
  let rows = 1;
  let used = 0;
  for (const width of widths) {
    const itemWidth = Math.min(Math.max(1, width), maxWidth);
    if (used > 0 && used + gap + itemWidth > maxWidth) {
      rows += 1;
      used = itemWidth;
    } else {
      used = used === 0 ? itemWidth : used + gap + itemWidth;
    }
  }
  return rows;
}

// ---------------------------------------------------------------------------
// L3 卡片内容模型：UI 渲染与尺寸估算共用同一份纯函数输出
// ---------------------------------------------------------------------------

export type ContractPortTransport = "json" | "html";

interface ContractPortSourceDisplay {
  label: string;
  transport: ContractPortTransport | null;
  transportCode: string | null;
  transportLabel: string | null;
}

/**
 * `ContractPortSource` 仅用于既有中文徽标 / transport 展示映射，不参与语义推断。
 * 后端已确定 source；前端不拆签名、不按类型名或参数名猜测。
 */
const CONTRACT_PORT_SOURCE_DISPLAY: Record<ContractPortSource, ContractPortSourceDisplay> = {
  path: { label: "路径", transport: null, transportCode: null, transportLabel: null },
  query: { label: "查询", transport: null, transportCode: null, transportLabel: null },
  json: { label: "JSON", transport: "json", transportCode: "JSON", transportLabel: "JSON 响应" },
  form: { label: "表单", transport: null, transportCode: null, transportLabel: null },
  multipart: { label: "文件", transport: null, transportCode: null, transportLabel: null },
  header: { label: "请求头", transport: null, transportCode: null, transportLabel: null },
  param: { label: "参数", transport: null, transportCode: null, transportLabel: null },
  response: { label: "响应", transport: null, transportCode: null, transportLabel: null },
  html: { label: "HTML", transport: "html", transportCode: "HTML", transportLabel: "HTML 页面" },
  error: { label: "错误", transport: null, transportCode: null, transportLabel: null },
};

/** 主卡展示端口：字段直接来自后端 `ContractPort`，只补展示用 label 与 source 映射。 */
export interface ContractPortView {
  bindingName: string | null;
  source: ContractPortSource;
  /** 既有中文徽标短标（路径/查询/JSON/表单/文件/请求头/参数…）；仅 source 的展示映射。 */
  sourceLabel: string;
  typeText: string;
  rawType: string;
  dtoId: string | null;
  /** 仅辅助展示：按 dto_id 从真实 flow / referenced_types 取得的 label；链接身份只用 dtoId。 */
  dtoLabel: string | null;
  /** 既有输出 transport 展示映射（JSON 响应 / HTML 页面）；普通响应为 null。 */
  transport: ContractPortTransport | null;
  transportCode: string | null;
  transportLabel: string | null;
}

export interface ContractEndpointDefinitionBlock {
  handlerName: string;
  /** false 表示后端未结构化（或完全没有 handler_ports），UI 必须展示 raw 原文。 */
  structured: boolean;
  raw: string;
  /** 入参端口（逐项、按后端真实顺序；后端已排除框架注入）。 */
  inputs: ContractPortView[];
  /** 成功返回端口（后端 outputs；空表示无返回）。 */
  outputs: ContractPortView[];
  /** 错误端口（后端 errors；空表示无错误）。 */
  errors: ContractPortView[];
  /** 仅 structured 且确实无入参时为 true（诚实「无入参」）。 */
  hasNoInputs: boolean;
}

export interface ContractEndpointDefinitionView {
  /** 主卡直接展示的完整 path（不截断藏进 title）。 */
  path: string;
  doc: string | null;
  blocks: ContractEndpointDefinitionBlock[];
  /** 无任何真实 handler 签名时的诚实提示；有签名时为 null。 */
  emptyText: string | null;
}

/** dto_id → 真实 flow DTO / referenced_types 的展示 label；绝不用于链接或 binding 判定。 */
function collectEndpointDtoLabels(endpoint?: ContractEndpointCard): Map<string, string> {
  const labels = new Map<string, string>();
  for (const node of endpoint?.flow?.nodes ?? []) {
    if (!node || node.role !== "dto" || typeof node.id !== "string" || node.id.length === 0) continue;
    const label = typeof node.label === "string" ? node.label.trim() : "";
    if (label.length > 0 && !labels.has(node.id)) labels.set(node.id, label);
  }
  for (const ref of endpoint?.referenced_types ?? []) {
    if (!ref || typeof ref.id !== "string" || ref.id.length === 0) continue;
    const label = typeof ref.label === "string" ? ref.label.trim() : "";
    if (label.length > 0 && !labels.has(ref.id)) labels.set(ref.id, label);
  }
  return labels;
}

function contractPortView(
  port: ContractPort,
  dtoLabels: ReadonlyMap<string, string>,
): ContractPortView | null {
  if (!port || typeof port !== "object") return null;
  const source = port.source;
  const display = CONTRACT_PORT_SOURCE_DISPLAY[source] ?? {
    label: "其他",
    transport: null,
    transportCode: null,
    transportLabel: null,
  };
  const typeText = typeof port.type_text === "string" ? port.type_text : "";
  const rawType = typeof port.raw_type === "string" && port.raw_type.length > 0 ? port.raw_type : typeText;
  const bindingName = typeof port.binding === "string" && port.binding.length > 0 ? port.binding : null;
  const dtoId = typeof port.dto_id === "string" && port.dto_id.trim().length > 0 ? port.dto_id : null;
  return {
    bindingName,
    source,
    sourceLabel: display.label,
    typeText,
    rawType,
    dtoId,
    dtoLabel: dtoId !== null ? dtoLabels.get(dtoId) ?? null : null,
    transport: display.transport,
    transportCode: display.transportCode,
    transportLabel: display.transportLabel,
  };
}

function mapContractPorts(ports: unknown, dtoLabels: ReadonlyMap<string, string>): ContractPortView[] {
  if (!Array.isArray(ports)) return [];
  return ports.flatMap((port) => {
    const view = contractPortView(port as ContractPort, dtoLabels);
    return view ? [view] : [];
  });
}

/**
 * 接口契约主卡定义：唯一事实源是后端 `endpoint.handler_ports`。
 *
 * - structured 条目按 `inputs / outputs / errors` 原样渲染端口，binding 与 type_text 直接显示；
 * - `dto_id` 非空决定 `has-dto-link` 下划线，`data-linked-dto` 仅用真实 flow label 辅助展示；
 * - 无 `handler_ports`（旧合成夹具缺省或空数组）时只把 `handler_signatures` / 节点签名原文展示为 raw，
 *   绝不在前端拆解签名、枚举 extractor 黑名单或猜端口。
 */
export function contractEndpointDefinition(
  node: ContractFlowNode,
  endpoint?: ContractEndpointCard,
): ContractEndpointDefinitionView {
  const rawPath = typeof endpoint?.path === "string" ? endpoint.path.trim() : "";
  const path = rawPath.length > 0 ? rawPath : (endpoint?.label?.trim() || node.label).trim();
  const docText = typeof endpoint?.doc === "string" ? endpoint.doc.trim() : "";
  const doc = docText.length > 0 ? docText : null;
  const dtoLabels = collectEndpointDtoLabels(endpoint);
  const handlerPorts = Array.isArray(endpoint?.handler_ports) ? endpoint.handler_ports : [];
  const blocks: ContractEndpointDefinitionBlock[] = [];
  for (const handler of handlerPorts) {
    if (!handler || typeof handler !== "object") continue;
    const handlerName = typeof handler.handler_name === "string" ? handler.handler_name : "";
    const raw = typeof handler.signature === "string" ? handler.signature.trim() : "";
    if (handler.structured !== true) {
      if (raw.length > 0) {
        blocks.push({
          handlerName,
          structured: false,
          raw,
          inputs: [],
          outputs: [],
          errors: [],
          hasNoInputs: false,
        });
      }
      continue;
    }
    const inputs = mapContractPorts(handler.inputs, dtoLabels);
    const outputs = mapContractPorts(handler.outputs, dtoLabels);
    const errors = mapContractPorts(handler.errors, dtoLabels);
    blocks.push({
      handlerName,
      structured: true,
      raw,
      inputs,
      outputs,
      errors,
      hasNoInputs: inputs.length === 0,
    });
  }
  if (blocks.length === 0) {
    const rawSignatures: string[] = [];
    if (endpoint) {
      for (const signature of endpoint.handler_signatures ?? []) {
        if (typeof signature === "string" && signature.trim().length > 0) rawSignatures.push(signature.trim());
      }
    } else if (typeof node.signature === "string" && node.signature.trim().length > 0) {
      rawSignatures.push(node.signature.trim());
    }
    for (const signature of rawSignatures) {
      blocks.push({
        handlerName: "",
        structured: false,
        raw: signature,
        inputs: [],
        outputs: [],
        errors: [],
        hasNoInputs: false,
      });
    }
  }
  return { path, doc, blocks, emptyText: blocks.length === 0 ? "暂无处理函数签名" : null };
}

export interface ContractFlowDigestView {
  /** 后端返回的完整字段 / 枚举变体 / 表列（不按数量或字数再做裁减）。 */
  items: ContractDigestItem[];
  /** 仅兼容旧索引里残留的人造截断标记；新后端完整数据不会产生。 */
  notes: string[];
  /** 完全没有摘要时的诚实提示；有摘要时为 null。 */
  emptyText: string | null;
}

/** DTO / 表卡摘要视图：与尺寸估算共用，空摘要不造字段。 */
export function contractFlowDigestView(node: ContractFlowNode): ContractFlowDigestView {
  const summary = contractFlowNodeSummary(node);
  const digest = parseContractTypeSummary(node.kind, summary);
  const items = digest.items;
  const table = node.role === "table";
  const notes: string[] = [];
  // 后端不再裁字段/类型；此提示只用于读旧索引时诚实说明历史数据残缺，不限制新数据。
  if (digest.truncated) notes.push(table ? "旧索引的列摘要不完整" : "旧索引的字段摘要不完整");
  return {
    items,
    notes,
    emptyText: items.length === 0 ? (table ? "暂无列摘要" : "未提供字段摘要") : null,
  };
}

/** 单条字段/变体/列的展示原文：enum 变体带 payload 括号，其余为 `名: 类型`。 */
export function contractFlowDigestItemText(kind: NodeKind, item: ContractDigestItem): string {
  const detail = item.detail ?? "";
  if (!detail) return item.name;
  return kind === "enum" ? `${item.name}${detail}` : `${item.name}: ${detail}`;
}

/** 摘要头部计数文案：仅在真实解析出条目时给出；截断/上限时诚实标「已列」。 */
export function contractFlowDigestCountText(
  node: ContractFlowNode,
  view?: ContractFlowDigestView,
): string | null {
  const resolved = view ?? contractFlowDigestView(node);
  if (resolved.items.length === 0) return null;
  const unit = node.role === "table" ? "列" : node.kind === "enum" ? "变体" : "字段";
  const prefix = resolved.notes.length > 0 ? "已列 " : "";
  return `${prefix}${resolved.items.length} ${unit}`;
}

/**
 * 真实 `has_field` 子节点的 label 列表（用于字段类型文本的轻量强调）。
 * 只认真实边与真实子节点，找不到就返回空数组，不按名字猜。
 */
export function contractDigestLinkedChildLabels(
  node: ContractFlowNode,
  flow?: Pick<ContractLocalFlow, "nodes" | "edges"> | null,
): string[] {
  if (!flow) return [];
  const labels: string[] = [];
  const nodes = Array.isArray(flow.nodes) ? flow.nodes : [];
  const edges = Array.isArray(flow.edges) ? flow.edges : [];
  const byId = new Map<string, ContractFlowNode>();
  for (const candidate of nodes) {
    if (candidate && typeof candidate.id === "string") byId.set(candidate.id, candidate);
  }
  for (const edge of edges) {
    if (!edge || edge.src !== node.id || edge.relation !== "has_field") continue;
    const target = byId.get(edge.dst);
    if (!target || (target.role !== "dto" && target.role !== "table")) continue;
    const label = typeof target.label === "string" ? target.label.trim() : "";
    if (label && !labels.includes(label)) labels.push(label);
  }
  return labels;
}

// ---------------------------------------------------------------------------
// Caller 真实调用位置（生产 calls_endpoint；测试可指向 handler 的 Calls）
// ---------------------------------------------------------------------------

export interface ContractFlowCallerCallSite {
  edge: ContractFlowEdge;
  file: string | null;
  line: number;
}

function firstRealCallOccurrence(edge: ContractFlowEdge): { file: string | null; line: number } | null {
  for (const occurrence of contractFlowOccurrences(edge)) {
    if (!Number.isFinite(occurrence.line) || occurrence.line <= 0) continue;
    const occurrenceFile = typeof occurrence.file === "string" ? occurrence.file.trim() : "";
    const edgeFile = typeof edge.file === "string" ? edge.file.trim() : "";
    return { file: occurrenceFile || edgeFile || null, line: Math.trunc(occurrence.line) };
  }
  return null;
}

/**
 * caller 指向当前接口的真实调用边：优先 `calls_endpoint → endpoint`，其次 `Calls → endpoint/handler`。
 *
 * 聚合边取稳定排序后的首个真实触发行（occurrences[0] / 主位置），不返回无源码行号的伪位置；
 * 找不到真实调用边时返回 null，由调用方诚实提示，绝不回退成 caller 的函数定义行。
 */
export function contractFlowCallerCallSite(
  endpoint: Pick<ContractEndpointCard, "id" | "flow">,
  caller: ContractFlowNode,
): ContractFlowCallerCallSite | null {
  if (!caller || caller.role !== "caller") return null;
  const edges = Array.isArray(endpoint.flow?.edges) ? endpoint.flow.edges : [];
  const nodes = Array.isArray(endpoint.flow?.nodes) ? endpoint.flow.nodes : [];
  const handlerIds = new Set(nodes.filter((node) => node && node.role === "handler").map((node) => node.id));
  const outEdges = edges.filter((edge) => edge && edge.src === caller.id);
  const direct = outEdges.filter((edge) => edge.relation === "calls_endpoint" && edge.dst === endpoint.id);
  const handlerCalls = outEdges.filter((edge) => (
    edge.relation === "calls" && (edge.dst === endpoint.id || handlerIds.has(edge.dst))
  ));
  for (const edge of [...direct, ...handlerCalls]) {
    const occurrence = firstRealCallOccurrence(edge);
    if (occurrence) return { edge, file: occurrence.file, line: occurrence.line };
  }
  return null;
}

/**
 * L3 卡片副行位置文案。
 *
 * - caller：只显示真实调用边位置；无真实调用边时显示「无真实调用位置」，绝不冒充定义行；
 * - 其余角色：显示真实定义 file:line；空文件显示「无源码位置」。
 */
export function contractFlowNodeLocationText(
  endpoint: Pick<ContractEndpointCard, "id" | "flow">,
  node: ContractFlowNode,
): string {
  if (node.role === "caller") {
    const site = contractFlowCallerCallSite(endpoint, node);
    if (!site) return "无真实调用位置";
    if (!site.file) return "无源码位置";
    return `${shortPath(site.file, 26)}:${site.line}`;
  }
  const file = typeof node.file === "string" ? node.file.trim() : "";
  return file ? `${shortPath(file, 26)}:${node.line}` : "无源码位置";
}

function fallbackLocationForSize(node: ContractFlowNode): string {
  if (node.role === "caller") return "无真实调用位置";
  const file = typeof node.file === "string" ? node.file.trim() : "";
  return file ? `${shortPath(file, 26)}:${node.line}` : "无源码位置";
}

// ---------------------------------------------------------------------------
// 节点卡片尺寸（与 CSS 行高/内边距一一对应）
// ---------------------------------------------------------------------------

function compactNodeSize(
  node: ContractFlowNode,
  endpoint: ContractEndpointCard | undefined,
  width: number,
): { width: number; height: number } {
  const innerWidth = Math.max(40, width - STANDARD_INNER_X);
  const title = qualifiedContractFlowLabel(node);
  const location = endpoint ? contractFlowNodeLocationText(endpoint, node) : fallbackLocationForSize(node);
  const children = [
    FLOW_ROLE_HEIGHT,
    wrappedLines(title, innerWidth) * FLOW_ROW_HEIGHT,
    wrappedLines(location, innerWidth) * FLOW_SUB_HEIGHT,
  ];
  const height = STANDARD_CHROME_Y
    + children.reduce((sum, value) => sum + value, 0)
    + STANDARD_GAP * (children.length - 1)
    + CARD_SAFETY_Y;
  return { width, height };
}

function endpointTopRowsHeight(endpoint: ContractEndpointCard | undefined, contentWidth: number): number {
  const widths: number[] = [];
  const token = endpoint ? contractMethodToken(endpoint.protocol, endpoint.method) : null;
  if (token) widths.push(textUnits(token.label) * 6.4 + 12);
  // 眉标精简为唯一中文「接口契约」，不再为英文副标预留宽度。
  widths.push(textUnits("接口契约") * 6.2 + 12);
  if (endpoint) {
    const badges = endpointBadges(endpoint).filter((badge) => (
      badge.tone === "danger" || badge.tone === "warn" || badge.tone === "muted"
    ));
    for (const badge of badges) widths.push(textUnits(badge.label) * 6.4 + 12);
  }
  const rows = flexWrapRowCount(widths, contentWidth, ENDPOINT_TOP_GAP_X);
  return Math.max(ENDPOINT_TOP_MIN, rows * ENDPOINT_TOP_LINE + Math.max(0, rows - 1) * ENDPOINT_TOP_GAP_Y);
}

function portRowHeight(port: ContractPortView, contentWidth: number): number {
  const innerWidth = Math.max(80, contentWidth - IO_PORT_TRACK - IO_PORT_PAD_X - IO_PORT_BORDER_X);
  const badgeWidth = textUnits(port.sourceLabel) * IO_PORT_BADGE_CHAR + IO_PORT_BADGE_PAD;
  const bindingText = port.bindingName && port.bindingName.length > 0 ? port.bindingName : "—";
  const bindingRawWidth = textUnits(bindingText) * FLOW_MONO_CHAR_PX;
  const bindingMax = Math.max(24, innerWidth * 0.45);
  const bindingWidth = Math.min(bindingRawWidth, bindingMax);
  const bindingLines = Math.max(1, Math.ceil(bindingRawWidth / bindingMax));
  const prefixWidth = badgeWidth + IO_PORT_GAP_X + bindingWidth + IO_PORT_GAP_X + IO_PORT_ARROW + IO_PORT_GAP_X;
  if (innerWidth - prefixWidth >= IO_PORT_TYPE_MIN) {
    const typeLines = wrappedLinesAt(port.typeText || "—", innerWidth - prefixWidth, FLOW_PORT_TYPE_CHAR_PX);
    const contentLines = Math.max(bindingLines, typeLines);
    return Math.max(IO_PORT_MIN, contentLines * FLOW_PORT_LINE_HEIGHT + IO_PORT_PAD_Y + IO_PORT_BORDER_Y);
  }
  const typeLines = wrappedLinesAt(port.typeText || "—", innerWidth, FLOW_PORT_TYPE_CHAR_PX);
  const contentHeight = (bindingLines + typeLines) * FLOW_PORT_LINE_HEIGHT + IO_PORT_GAP_Y;
  return Math.max(IO_PORT_MIN, contentHeight + IO_PORT_PAD_Y + IO_PORT_BORDER_Y);
}

function inputSectionHeight(ports: readonly ContractPortView[], contentWidth: number): number {
  if (ports.length === 0) return IO_HEADING_HEIGHT + IO_GROUP_GAP + IO_NONE_HEIGHT;
  const heights = ports.map((port) => portRowHeight(port, contentWidth));
  const total = heights.reduce((sum, value) => sum + value, 0);
  return IO_HEADING_HEIGHT + IO_GROUP_GAP + total + IO_PORTS_GAP * Math.max(0, heights.length - 1);
}

function outputPortHeight(typeText: string, badgeLabel: string | null, contentWidth: number): number {
  const portOuter = Math.max(80, contentWidth - OUTPUT_LABEL_W - OUTPUT_LABEL_GAP);
  const innerWidth = Math.max(40, portOuter - OUTPUT_PORT_PAD_X - OUTPUT_PORT_BORDER_X);
  const badgeWidth = badgeLabel ? textUnits(badgeLabel) * IO_PORT_BADGE_CHAR + IO_PORT_BADGE_PAD : 0;
  const prefixWidth = badgeWidth > 0 ? badgeWidth + IO_PORT_GAP_X : 0;
  if (innerWidth - prefixWidth >= OUTPUT_TYPE_MIN) {
    const lines = wrappedLinesAt(typeText || "—", innerWidth - prefixWidth, FLOW_PORT_TYPE_CHAR_PX);
    return Math.max(24, lines * FLOW_PORT_LINE_HEIGHT + OUTPUT_PORT_PAD_Y + OUTPUT_PORT_BORDER_Y);
  }
  const fullLines = wrappedLinesAt(typeText || "—", innerWidth, FLOW_PORT_TYPE_CHAR_PX);
  const extraLines = badgeWidth > 0 ? 1 : 0;
  return Math.max(24, (fullLines + extraLines) * FLOW_PORT_LINE_HEIGHT + IO_PORT_GAP_Y
    + OUTPUT_PORT_PAD_Y + OUTPUT_PORT_BORDER_Y);
}

function outputsSectionHeight(
  outputs: readonly ContractPortView[],
  errors: readonly ContractPortView[],
  contentWidth: number,
): number {
  const returnHeights = outputs.length > 0
    ? outputs.map((port) => outputPortHeight(port.typeText, port.transportCode, contentWidth))
    : [24];
  let height = returnHeights.reduce((sum, value) => sum + value, 0)
    + IO_OUTPUTS_GAP * Math.max(0, returnHeights.length - 1);
  if (errors.length > 0) {
    const errorHeights = errors.map((port) => outputPortHeight(port.typeText, null, contentWidth));
    height += IO_OUTPUTS_GAP
      + errorHeights.reduce((sum, value) => sum + value, 0)
      + IO_OUTPUTS_GAP * Math.max(0, errorHeights.length - 1);
  }
  return height;
}

function rawBlockHeight(raw: string, contentWidth: number): number {
  const codeInner = Math.max(60, contentWidth - 2 - 16);
  const codeLines = wrappedLinesAt(raw, codeInner, 6.7);
  const codeHeight = codeLines * 17 + 12 + 2;
  // raw fallback 仍只呈现签名原文：简洁「签名」标题 16px + 与代码块间 4px，不再印处理函数名。
  return HANDLER_BLOCK_BORDER + HANDLER_BLOCK_PAD_TOP + IO_HEADING_HEIGHT + 4 + codeHeight;
}

function endpointNodeSize(
  node: ContractFlowNode,
  endpoint?: ContractEndpointCard,
): { width: number; height: number } {
  const method = endpoint?.method?.trim() ?? "";
  const path = endpoint?.path?.trim() ?? "";
  const widthTitle = endpoint
    ? (method && path ? `${method} ${path}` : (path || endpoint.label || node.label))
    : node.label;
  const width = clamp(
    ENDPOINT_BASE_WIDTH + Math.max(0, textUnits(widthTitle) - 26) * 5,
    ENDPOINT_BASE_WIDTH,
    ENDPOINT_MAX_WIDTH,
  );
  const contentWidth = Math.max(120, width - ENDPOINT_INNER_X);
  const definition = contractEndpointDefinition(node, endpoint);

  const topHeight = endpointTopRowsHeight(endpoint, contentWidth);
  const pathLines = wrappedLinesAt(definition.path, contentWidth, FLOW_PATH_CHAR_PX);
  const docLines = definition.doc ? wrappedLinesAt(definition.doc, contentWidth, FLOW_DOC_CHAR_PX) : 0;
  const headerHeight = topHeight + ENDPOINT_HEAD_GAP + pathLines * ENDPOINT_PATH_LINE
    + (definition.doc ? ENDPOINT_HEAD_GAP + docLines * FLOW_ROW_HEIGHT : 0);

  const children: number[] = [headerHeight];
  if (definition.blocks.length === 0) {
    // 空签名只显示诚实空态；主卡不再承载不可点击的 handler 头部或位置小字。
    children.push(wrappedLinesAt(definition.emptyText ?? "暂无处理函数签名", contentWidth, FLOW_DOC_CHAR_PX) * FLOW_ROW_HEIGHT);
  }
  for (const block of definition.blocks) {
    if (!block.structured) {
      children.push(rawBlockHeight(block.raw, contentWidth));
      continue;
    }
    // 路由契约主卡只展示后端结构化端口（后端已排除框架注入），不印 handlerName。
    const blockChildren: number[] = [
      inputSectionHeight(block.inputs, contentWidth),
      outputsSectionHeight(block.outputs, block.errors, contentWidth),
    ];
    const blockHeight = HANDLER_BLOCK_BORDER + HANDLER_BLOCK_PAD_TOP
      + blockChildren.reduce((sum, value) => sum + value, 0)
      + HANDLER_BLOCK_GAP * Math.max(0, blockChildren.length - 1);
    children.push(blockHeight);
  }
  const height = ENDPOINT_CHROME_Y
    + children.reduce((sum, value) => sum + value, 0)
    + ENDPOINT_GAP * Math.max(0, children.length - 1)
    + CARD_SAFETY_Y;
  return { width, height: Math.max(ENDPOINT_MIN_HEIGHT, height) };
}

function schemaTableHeight(items: readonly ContractDigestItem[], contentWidth: number): number {
  const columns = Math.max(60, contentWidth - SCHEMA_TABLE_BORDER - SCHEMA_PAD_X - SCHEMA_COL_GAP);
  const nameWidth = Math.max(28, Math.floor(columns * SCHEMA_NAME_FRACTION));
  const typeWidth = Math.max(24, columns - nameWidth);
  let height = SCHEMA_TABLE_BORDER + SCHEMA_HEAD_HEIGHT;
  for (const item of items) {
    const nameLines = wrappedLinesAt(item.name || "—", nameWidth, FLOW_MONO_CHAR_PX);
    const typeLines = wrappedLinesAt(item.detail ?? "—", typeWidth, FLOW_PORT_TYPE_CHAR_PX);
    const lines = Math.max(1, nameLines, typeLines);
    height += Math.max(SCHEMA_ROW_MIN, lines * SCHEMA_ROW_LINE + SCHEMA_ROW_PAD_Y);
  }
  return height;
}

function enumListHeight(items: readonly ContractDigestItem[], contentWidth: number): number {
  const innerWidth = Math.max(40, contentWidth - ENUM_PILL_PAD_X);
  let total = 0;
  let rowWidth = 0;
  let rowHeight = 0;
  for (const item of items) {
    const text = item.detail ? `${item.name} ${item.detail}` : item.name;
    const rawWidth = textUnits(text) * 7.3;
    const outerWidth = Math.min(contentWidth, rawWidth + ENUM_PILL_PAD_X);
    const lines = rawWidth > innerWidth ? wrappedLinesAt(text, innerWidth, 7.3) : 1;
    const itemHeight = Math.max(ENUM_PILL_MIN, lines * ENUM_PILL_LINE + ENUM_PILL_PAD_Y);
    if (rowWidth > 0 && rowWidth + ENUM_PILL_GAP + outerWidth > contentWidth + 0.01) {
      total += rowHeight + ENUM_PILL_GAP;
      rowWidth = 0;
      rowHeight = 0;
    }
    rowWidth = rowWidth === 0 ? outerWidth : rowWidth + ENUM_PILL_GAP + outerWidth;
    rowHeight = Math.max(rowHeight, itemHeight);
  }
  if (rowHeight > 0) total += rowHeight;
  return total;
}

function digestNodeSize(
  node: ContractFlowNode,
  table: boolean,
  endpoint?: ContractEndpointCard,
): { width: number; height: number } {
  const summary = contractFlowNodeSummary(node);
  const chars = Math.min(textUnits(summary ?? ""), DIGEST_WIDTH_SATURATION_CHARS);
  const baseWidth = table ? TABLE_BASE_WIDTH : DTO_BASE_WIDTH;
  const maxWidth = table ? TABLE_MAX_WIDTH : DTO_MAX_WIDTH;
  const width = Math.round(baseWidth + (maxWidth - baseWidth) * (chars / DIGEST_WIDTH_SATURATION_CHARS));
  const contentWidth = Math.max(96, width - DIGEST_INNER_X);
  const view = contractFlowDigestView(node);

  const badgeWidths: number[] = [];
  if (table) {
    // 表卡仅保留简洁中文「数据表」角色徽标，不再为 DATA TABLE 英文代码预留宽度。
    badgeWidths.push(textUnits("数据表") * 6.2 + 12);
  } else {
    const semantics = contractFlowDtoSemantics(node, endpoint);
    // DTO 角色只显示简洁中文（入参结构/返回结构/错误类型/引用类型），不再并排英文代码。
    badgeWidths.push(
      textUnits(semantics.roleLabel) * 6.2 + 12,
      textUnits(nodeKindLabel(node.kind)) * 6.2 + 12,
    );
    if (semantics.isNested) badgeWidths.push(textUnits("嵌套") * 6.2 + 12);
  }
  const countText = contractFlowDigestCountText(node, view);
  if (countText) badgeWidths.push(textUnits(countText) * 6.2 + 2);
  const badgeRows = flexWrapRowCount(badgeWidths, contentWidth, DIGEST_BADGE_GAP);
  const badgesHeight = Math.max(
    DIGEST_BADGES_MIN,
    badgeRows * DIGEST_BADGE_HEIGHT + Math.max(0, badgeRows - 1) * DIGEST_BADGE_ROW_GAP,
  );
  const titleLines = wrappedLinesAt(qualifiedContractFlowLabel(node), contentWidth, FLOW_MONO_CHAR_PX);
  const headerHeight = badgesHeight + DIGEST_HEAD_GAP + titleLines * FLOW_ROW_HEIGHT;

  let bodyHeight: number;
  if (view.items.length === 0) {
    bodyHeight = DIGEST_EMPTY_HEIGHT;
  } else if (!table && node.kind === "enum") {
    bodyHeight = enumListHeight(view.items, contentWidth);
  } else {
    bodyHeight = schemaTableHeight(view.items, contentWidth);
  }
  let height = DIGEST_CHROME_Y + headerHeight + DIGEST_GAP + bodyHeight;
  for (const note of view.notes) {
    height += DIGEST_GAP + wrappedLinesAt(note, contentWidth, FLOW_DOC_CHAR_PX) * DIGEST_NOTE_HEIGHT;
  }
  height += CARD_SAFETY_Y;
  return { width, height: Math.max(height, table ? TABLE_BASE_HEIGHT : DTO_BASE_HEIGHT) };
}

/**
 * 节点卡片尺寸：ELK 布局与 ReactFlow 节点宽高共用同一纯函数。
 *
 * - 主卡 endpoint：按 method/path/徽标 + 每个 handler 的端口列表（PATH/QUERY/JSON/PARAM/INJECT）、
 *   返回/错误输出区、raw 签名折行估算，与端口面板 DOM 的 CSS 行高/间距一一对应；
 * - DTO / 表卡：按角色徽标 + 类型名 + schema 表（表头/逐行折行）/ 枚举胶囊折行估算；
 * - caller / handler / service / event / external / resource：紧凑卡但标题与真实位置折行计入高度。
 */
export function contractFlowNodeSize(
  node: ContractFlowNode,
  endpoint?: ContractEndpointCard,
): { width: number; height: number } {
  switch (node.role) {
    case "caller":
      return compactNodeSize(node, endpoint, 184);
    case "endpoint":
      return endpointNodeSize(node, endpoint);
    case "handler":
      return compactNodeSize(node, endpoint, 216);
    case "dto":
      return digestNodeSize(node, false, endpoint);
    case "service":
      return compactNodeSize(node, endpoint, 184);
    case "table":
      return digestNodeSize(node, true, endpoint);
    case "event":
    case "external":
    case "resource":
      return compactNodeSize(node, endpoint, 176);
    default:
      return compactNodeSize(node, endpoint, 176);
  }
}

export function contractFlowEdgeId(edge: ContractFlowEdge, index: number): string {
  return `contract-flow:${index}:${edge.src}->${edge.dst}:${edge.relation}`;
}

type ContractFlowDisplayZone = "caller" | "request" | "main" | "right1" | "right2";

interface ContractFlowDisplayPlacement {
  node: ContractFlowNode;
  zone: ContractFlowDisplayZone;
  /** right1 内 upper=返回/错误/引用 DTO，lower=独立处理方；right2 全部为 lower。 */
  band: "upper" | "lower" | null;
  nested: boolean;
  lowerPriority: number;
  originalIndex: number;
}

const CONTRACT_FLOW_ZONE_ORDER: readonly ContractFlowDisplayZone[] = ["caller", "request", "main", "right1", "right2"];

/** 右 2 稳定次序：核心服务先，其次读写表、异步事件、外调接口、资源。 */
function contractFlowLowerPriority(role: ContractFlowRole): number {
  switch (role) {
    case "service":
      return 1;
    case "table":
      return 2;
    case "event":
      return 3;
    case "external":
      return 4;
    case "resource":
      return 5;
    default:
      return 6;
  }
}

/**
 * 展示模型 → 四段逻辑分区与稳定子序（纯函数，供 ELK children 顺序与 partition 值使用）。
 *
 * 左入参 → 中主卡 → 右 1（上区非 request DTO / 下区独立处理方）→ 右 2（下游承诺）：
 * - caller 最左；request DTO（含沿 HasField 继承的嵌套子）在主卡左；
 * - main = 接口契约主卡；
 * - right1 upper = 返回/错误/引用 DTO 及嵌套；right1 lower = 所有独立 handler（单/多处理方统一保留）；
 * - right2 lower = service / table / event / external / resource 等真实由 handler 连出的下游。
 */
function contractFlowDisplayPlacements(display: ContractDefinitionDisplayModel): ContractFlowDisplayPlacement[] {
  const mainId = display.endpointNode?.id ?? null;
  return display.nodes.map((node, originalIndex) => {
    const base = { node, originalIndex, band: null as ContractFlowDisplayPlacement["band"], nested: false, lowerPriority: 0 };
    if (mainId !== null && node.id === mainId) return { ...base, zone: "main" as const };
    if (node.role === "endpoint") return { ...base, zone: "main" as const };
    if (node.role === "caller") return { ...base, zone: "caller" as const };
    if (node.role === "dto") {
      const semantics = display.dtoSemantics.get(node.id);
      const role = semantics?.role ?? "reference";
      const nested = semantics?.isNested ?? false;
      if (role === "request") return { ...base, zone: "request" as const, nested };
      return { ...base, zone: "right1" as const, band: "upper" as const, nested };
    }
    if (node.role === "handler") return { ...base, zone: "right1" as const, band: "lower" as const };
    return {
      ...base,
      zone: "right2" as const,
      band: "lower" as const,
      lowerPriority: contractFlowLowerPriority(node.role),
    };
  });
}

function compareContractFlowPlacement(left: ContractFlowDisplayPlacement, right: ContractFlowDisplayPlacement): number {
  const zoneOrder = CONTRACT_FLOW_ZONE_ORDER.indexOf(left.zone) - CONTRACT_FLOW_ZONE_ORDER.indexOf(right.zone);
  if (zoneOrder !== 0) return zoneOrder;
  if (left.zone === "request") {
    // 根优先，其次嵌套子；同级保持原始顺序。
    const nestedOrder = Number(left.nested) - Number(right.nested);
    if (nestedOrder !== 0) return nestedOrder;
  } else if (left.zone === "right1") {
    // 上区 DTO 根优先、再嵌套；下区独立处理方在上区之后，各自保持原始顺序。
    const bandOrder = Number(left.band === "lower") - Number(right.band === "lower");
    if (bandOrder !== 0) return bandOrder;
    if (left.band === "upper") {
      const nestedOrder = Number(left.nested) - Number(right.nested);
      if (nestedOrder !== 0) return nestedOrder;
    }
  } else if (left.zone === "right2") {
    const priorityOrder = left.lowerPriority - right.lowerPriority;
    if (priorityOrder !== 0) return priorityOrder;
  }
  return left.originalIndex - right.originalIndex;
}

/**
 * L3 四段分区与稳定排序的 ELK children（与外层 graph 构建共用，纯函数便于测试）。
 * 不新增空列：按实际存在的 zone 紧凑赋 partition rank（caller 始终最左）。
 * 仅使用 partition + MODEL_ORDER 稳定排序，不加 layerConstraint：独立 handler 与下游右 2
 * 均有真实出边/跨分区关系，由 ELK 分层计算，避免 LAST 约束在真实调用链上抛配置异常。
 */
function contractFlowLayoutChildren(
  display: ContractDefinitionDisplayModel,
  endpoint?: ContractEndpointCard,
): NonNullable<ElkNode["children"]> {
  const placements = contractFlowDisplayPlacements(display);
  const presentZones = CONTRACT_FLOW_ZONE_ORDER.filter((zone) => placements.some((item) => item.zone === zone));
  const rankByZone = new Map<ContractFlowDisplayZone, number>(presentZones.map((zone, index) => [zone, index] as const));
  return placements
    .slice()
    .sort(compareContractFlowPlacement)
    .map((placement) => {
      const size = contractFlowNodeSize(placement.node, endpoint);
      return {
        id: placement.node.id,
        width: size.width,
        height: size.height,
        layoutOptions: {
          "elk.partitioning.partition": String(rankByZone.get(placement.zone) ?? 0),
        },
      };
    });
}

/**
 * 单接口局部流向的 ELK 输入（L3 左入参 → 中契约主卡 → 右1 → 右2 分区定义图）。
 *
 * 输入为原始 flow（内部规范化并得到与 `model.display` 完全一致的展示模型）：
 * - 节点集合 = 全部真实展示节点（包括每个独立 handler 节点；单/多/零处理方统一保留；不造节点）；
 * - 边集合 = 展示边（仅入参 DTO 边翻转为 DTO → 主卡；handled_by / calls / effects 等保持真实 src/dst，
 *   按语义键聚合，无平行重复边）；
 * - 每个 child 仅携带 `elk.partitioning.partition`（紧凑 rank：caller → request → main → right1 → right2），
 *   children 顺序按稳定优先序输出，配合 ELK considerModelOrder PREFER_NODES/MODEL_ORDER 固定右 1 上/下
 *   与右 2 下游次序；不使用 layerConstraint；
 * - 不从字符串、命名规则或其它端点推断任何额外节点 / 连线。
 */
export function contractFlowLayoutGraph(
  flow: ContractLocalFlow,
  endpoint?: ContractEndpointCard,
): ElkNode | null {
  const normalized = normalizeContractFlow(flow);
  const display = buildContractDefinitionDisplay(normalized, endpoint?.id);
  if (display.nodes.length === 0) return null;
  const nodeIds = new Set(display.nodes.map((node) => node.id));
  return {
    id: "contract-local-flow",
    children: contractFlowLayoutChildren(display, endpoint),
    edges: display.edges.flatMap((edge, index) => {
      if (!nodeIds.has(edge.src) || !nodeIds.has(edge.dst)) return [];
      return [{
        id: contractFlowEdgeId(edge, index),
        sources: [edge.src],
        targets: [edge.dst],
      }];
    }),
  };
}

export function contractFlowRoleLabel(role: ContractFlowRole): string {
  switch (role) {
    case "caller":
      return "调用方";
    case "endpoint":
      return "契约端点";
    case "handler":
      return "处理方";
    case "dto":
      return "数据契约";
    case "service":
      return "核心服务";
    case "table":
      return "数据表";
    case "event":
      return "发布事件";
    case "external":
      return "外调接口";
    case "resource":
      return "资源";
  }
}

/** 节点角色显示名：测试引用 Caller 与生产 Caller 区分，其余沿用角色标签。 */
export function contractFlowNodeRoleLabel(node: ContractFlowNode): string {
  if (node.role === "caller") return node.is_test ? "测试调用方" : "生产调用方";
  return contractFlowRoleLabel(node.role);
}

const FLOW_EFFECT_LABELS: Record<string, string> = {
  db_read: "读库",
  db_write: "写库",
  tx_begin: "开启事务",
  tx_commit: "提交事务",
  tx_rollback: "回滚事务",
  tx_savepoint: "保存点",
  cache_read: "读缓存",
  cache_write: "写缓存",
  cache_invalidate: "失效缓存",
  event_emit: "发事件",
  external_read: "外调读",
  external_write: "外调写",
  state_mut: "改状态",
};

const FLOW_RELATION_LABELS: Partial<Record<ContractFlowEdge["relation"], string>> = {
  calls_endpoint: "调用",
  handled_by: "处理",
  calls: "调用",
  reads_table: "读表",
  writes_table: "写表",
  publishes_event: "发布",
  subscribes_event: "订阅",
  uses: "使用",
  references: "引用",
  has_field: "字段",
};

const CONTRACT_ROLE_LABELS: Record<ContractTypeRole, string> = {
  request: "入参",
  response: "返回",
  error: "错误",
  reference: "引用",
};

function isAggregatedCallRelation(relation: ContractFlowEdge["relation"]): boolean {
  return relation === "calls" || relation === "calls_endpoint" || relation === "handled_by";
}

export function contractFlowEdgeLabel(edge: ContractFlowEdge): string {
  const role = edge.contract_role ? CONTRACT_ROLE_LABELS[edge.contract_role] : null;
  let primary: string;
  if (role) {
    primary = role;
  } else if (edge.relation === "has_field") {
    primary = "字段";
  } else {
    const effect = edge.effect ? (FLOW_EFFECT_LABELS[edge.effect] ?? edge.effect) : null;
    primary = effect ?? FLOW_RELATION_LABELS[edge.relation] ?? edge.relation;
  }
  let label = primary;
  if (isAggregatedCallRelation(edge.relation) && !role) {
    const count = contractFlowCallCount(edge);
    if (count > 1) label = `${primary} ×${count}`;
  }
  const modality = edge.modality ? contractEffectModalityLabel(edge.modality) : null;
  return [label, ...(modality ? [modality] : [])].join(" · ");
}

export function contractFlowEdgeTitle(edge: ContractFlowEdge): string {
  return `${contractFlowEdgeLabel(edge)} · ${edge.src} → ${edge.dst}`;
}

// ---------------------------------------------------------------------------
// L3 语义化边标签：入参绑定名 / 返回 DTO / 错误 DTO / HasField 真实字段名
// ---------------------------------------------------------------------------

export type ContractDefinitionEdgeKind =
  | ContractTypeRole
  | "has_field"
  | "calls"
  | "effect"
  | "other";

export interface ContractDefinitionEdgePresentation {
  /** 画布边胶囊实际展示文本（含 modality；聚合 calls 保留 ×N）。 */
  label: string;
  kind: ContractDefinitionEdgeKind;
  contractRole: ContractTypeRole | null;
  dtoLabel: string | null;
  bindingName: string | null;
  fieldName: string | null;
}

function appendEdgeModality(primary: string, edge: ContractFlowEdge): string {
  const modality = edge.modality ? contractEffectModalityLabel(edge.modality) : null;
  return modality ? `${primary} · ${modality}` : primary;
}

function edgeNodePool(
  endpoint: Pick<ContractEndpointCard, "flow"> | null | undefined,
  nodes: readonly ContractFlowNode[] | undefined,
): ContractFlowNode[] {
  if (Array.isArray(nodes) && nodes.length > 0) return nodes.filter(Boolean);
  const flowNodes = endpoint?.flow?.nodes;
  return Array.isArray(flowNodes) ? flowNodes.filter(Boolean) : [];
}

function handlerInputPortsForEdge(
  endpoint: Pick<ContractEndpointCard, "handler_ports"> | null | undefined,
): ContractPort[] {
  const ports: ContractPort[] = [];
  for (const handler of endpoint?.handler_ports ?? []) {
    if (!handler || !Array.isArray(handler.inputs)) continue;
    for (const port of handler.inputs) {
      if (port && typeof port === "object") ports.push(port);
    }
  }
  return ports;
}

function hasFieldNameForEdge(
  edge: ContractFlowEdge,
  pool: readonly ContractFlowNode[],
): string | null {
  const parent = pool.find((node) => node.id === edge.src) ?? null;
  const child = pool.find((node) => node.id === edge.dst) ?? null;
  const childLabel = child && typeof child.label === "string" ? child.label.trim() : "";
  if (!parent || !childLabel) return null;
  const parsed = parseContractTypeSummary(parent.kind, contractFlowNodeSummary(parent));
  for (const item of parsed.items) {
    if (item.detail && contractTypeMentionsLabel(item.detail, childLabel)) return item.name;
  }
  return null;
}

/**
 * L3 画布边展示模型（纯函数，不改变真实边的 source/target/relation）：
 * - `contract_role` 边：request 只用 `endpoint.handler_ports.inputs` 中 `dto_id === 边 DTO node.id`
 *   精确相等的端口 binding 名 `入参 · payload/path`（不解析签名、不按类型/标签文本猜）；
 *   response/error/reference 带 DTO label `返回 · Post` / `错误 · AppError` / `引用 · LegacyPayload`；
 * - `has_field` 边：解析父 DTO/枚举摘要，在 detail 类型里按完整标识符命中子 label → `字段 · metadata`；
 *   摘要缺失/截断或无法匹配时保留中性 `字段`，不猜；
 * - 其它边沿用已知调用/效果标签（保留 ×N / modality）。
 */
export function contractDefinitionEdgePresentation(
  edge: ContractFlowEdge,
  endpoint?: Pick<ContractEndpointCard, "handler_ports" | "flow"> | null,
  nodes?: readonly ContractFlowNode[],
): ContractDefinitionEdgePresentation {
  const pool = edgeNodePool(endpoint, nodes);
  const srcNode = pool.find((node) => node.id === edge.src) ?? null;
  const dstNode = pool.find((node) => node.id === edge.dst) ?? null;
  const role = edge.contract_role ?? null;
  // 入参 DTO 在展示模型中方向翻转为 `dto → 主卡`：request 语义边的 DTO 端在 src；
  // 其余角色仍为 endpoint → DTO（DTO 端在 dst）。不能只看 dst，否则入参绑定名/标签全部丢失。
  const dtoNode = role === "request" && srcNode?.role === "dto" && dstNode?.role !== "dto"
    ? srcNode
    : dstNode;
  const dtoLabel = dtoNode && typeof dtoNode.label === "string" && dtoNode.label.trim().length > 0
    ? qualifiedContractFlowLabel(dtoNode).trim()
    : null;

  if (role) {
    let bindingName: string | null = null;
    let primary: string;
    if (role === "request") {
      const dtoId = dtoNode && typeof dtoNode.id === "string" && dtoNode.id.length > 0 ? dtoNode.id : null;
      if (dtoId !== null) {
        const matched = handlerInputPortsForEdge(endpoint).find((port) => (
          port.dto_id === dtoId
          && typeof port.binding === "string"
          && port.binding.length > 0
        ));
        bindingName = matched?.binding ?? null;
      }
      if (bindingName) primary = `入参 · ${bindingName}`;
      else if (dtoLabel) primary = `入参 · ${dtoLabel}`;
      else primary = "入参";
    } else if (role === "response") {
      primary = dtoLabel ? `返回 · ${dtoLabel}` : "返回";
    } else if (role === "error") {
      primary = dtoLabel ? `错误 · ${dtoLabel}` : "错误";
    } else {
      primary = dtoLabel ? `引用 · ${dtoLabel}` : "引用";
    }
    return {
      label: appendEdgeModality(primary, edge),
      kind: role,
      contractRole: role,
      dtoLabel,
      bindingName,
      fieldName: null,
    };
  }

  if (edge.relation === "has_field") {
    const fieldName = hasFieldNameForEdge(edge, pool);
    const primary = fieldName ? `字段 · ${fieldName}` : "字段";
    return {
      label: appendEdgeModality(primary, edge),
      kind: "has_field",
      contractRole: null,
      dtoLabel,
      bindingName: null,
      fieldName,
    };
  }

  let kind: ContractDefinitionEdgeKind = "other";
  if (edge.relation === "calls" || edge.relation === "calls_endpoint" || edge.relation === "handled_by") {
    kind = "calls";
  } else if (
    edge.relation === "reads_table"
    || edge.relation === "writes_table"
    || edge.relation === "publishes_event"
    || edge.relation === "subscribes_event"
  ) {
    kind = "effect";
  }
  return {
    label: contractFlowEdgeLabel(edge),
    kind,
    contractRole: null,
    dtoLabel,
    bindingName: null,
    fieldName: null,
  };
}

export interface ContractFlowEdgeStyle {
  stroke: string;
  strokeWidth: number;
  strokeDasharray?: string;
}

/**
 * 端点→DTO 语义边的语义 token。
 * 错误类型边使用中性暖色（--sem-fn），只有悬空端点的 calls_endpoint 边使用告警红。
 */
const CONTRACT_ROLE_STROKES: Record<ContractTypeRole, string> = {
  request: "var(--accent)",
  response: "var(--sem-trait)",
  error: "var(--sem-fn)",
  reference: "var(--sem-external)",
};

/**
 * 局部流向边的语义样式。
 *
 * 只有「悬空端点的 calls_endpoint 边」使用红色；写表等副作用用琥珀 / 青 / 紫区分，
 * 不把正常写入或 error 类型 DTO 引用渲染成告警红。has_field 使用中性虚线。
 */
export function contractFlowEdgeStyle(
  edge: ContractFlowEdge,
  dangling: boolean,
): ContractFlowEdgeStyle {
  const roleStroke = edge.contract_role ? CONTRACT_ROLE_STROKES[edge.contract_role] : undefined;
  const stroke = dangling && edge.relation === "calls_endpoint"
    ? "var(--sem-risk)"
    : (roleStroke ?? (() => {
      switch (edge.relation) {
        case "reads_table":
          return "var(--data-read)";
        case "writes_table":
          return "var(--sem-fn)";
        case "publishes_event":
          return "var(--sem-mod)";
        case "handled_by":
          return "var(--sem-trait)";
        case "calls_endpoint":
          return "var(--sem-external)";
        case "calls":
          return "var(--sem-fn)";
        case "has_field":
          return "var(--edge-default)";
        default:
          return "var(--edge-default)";
      }
    })());
  const strokeDasharray = edge.confidence === "INFERRED"
    ? "5 4"
    : edge.relation === "has_field"
      ? "3 3"
      : undefined;
  return {
    stroke,
    strokeWidth: edge.confidence === "EXTRACTED" ? 1.6 : 1.3,
    ...(strokeDasharray ? { strokeDasharray } : {}),
  };
}

/** 兼容旧单链接接口：返回主位置（合并边的全部行请用 `contractFlowEdgeLinks`）。 */
export function pathEdgeFromFlowEdge(edge: ContractFlowEdge): PathEdge {
  return {
    src: edge.src,
    dst: edge.dst,
    relation: edge.relation,
    confidence: edge.confidence,
    line: edge.line,
    ...(edge.file ? { file: edge.file } : {}),
  };
}
