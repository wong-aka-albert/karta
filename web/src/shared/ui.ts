import type { AbsentRule, Confidence, ContributingView, EdgeScope, PathEdge, Provenance, Relation, ArchEdge } from "../api/types";

/** 检视器里一条可点明细（目前用于业务域卡片的错位文件）。 */
export interface InspectorDetailItem {
  /** 主文案：一般是文件路径。 */
  label: string;
  /** 右侧灰字补充：物理分组、域内/组内权重等。 */
  note?: string;
  /** 有位置证据时点击直接跳到该行源码。 */
  file?: string;
  line?: number;
}

/** 检视器里的一段明细列表。 */
export interface InspectorDetailSection {
  title: string;
  /** 一句话解释这段明细是怎么来的。 */
  hint?: string;
  items: InspectorDetailItem[];
}

/** 一条副作用的检视器投影（语义色由 `tone` 决定，不在视图里二次判断 kind）。 */
export interface InspectorFlowEffect {
  label: string;
  tone: "read" | "write" | "tx" | "risk" | "muted";
  status: "pending" | "committed" | "rolled_back";
  /** 回滚后仍提交的一致性预警；无风险为 null。 */
  risk: string | null;
}

/**
 * 业务流程节点附加事实（Phase 3）。
 *
 * 只承载「节点自带的语义」：泳道、分支谓词、早退状态码、多态消歧等级、纯工具折叠与副作用；
 * 渲染成什么样由检视器决定，避免把判定逻辑复制到组件里。
 */
export interface InspectorFlowFacts {
  lane: string;
  predicate: string | null;
  httpStatus: number | null;
  dispatchProvenance: string | null;
  foldedPure: boolean;
  backEdge: boolean;
  effects: InspectorFlowEffect[];
}

export interface InspectorNode {
  id: string;
  label: string;
  kind: string;
  file: string | null;
  line: number;
  end_line: number;
  signature?: string;
  parent_scope?: string;
  in_degree?: number;
  out_degree?: number;
  /** 架构聚合卡片移入检视器的规模事实（文件数、符号数、精确 LOC）。 */
  file_count?: number;
  symbol_count?: number;
  loc?: number;
  /** 结构化明细：卡片上的徽标（如「⚠ 2 错位」）必须能在这里落到实处。 */
  details?: InspectorDetailSection[];
  /** 业务流程节点事实（仅 `flow` 视图填充）。 */
  flow?: InspectorFlowFacts;
}

export type InspectorValue =
  | { type: "node"; node: InspectorNode }
  | { type: "edge"; title: string; links: PathEdge[] }
  /** v1 证据树：Package → FilePair → file:line（DSM 单元格 / 架构聚合边共用）。 */
  | { type: "evidence"; title: string; view: ContributingView; /** 聚合边元数据（若有），仅用于精确的定性提示计数。 */ edge?: ArchEdge }
  /**
   * 缺失规则（规则允许但代码里没有的依赖）：没有调用点证据，检视器只展示规则原文
   * （from → to、relations、reason）与清理提示，不伪造源码行。
   */
  | { type: "rule"; title: string; rule: AbsentRule };

export interface SourceRequest {
  file: string;
  line: number;
}

/** 列表紧凑展示：去掉 `file:` 前缀与目录，只留短文件名；完整路径留给 title。 */
export function fileName(path: string): string {
  const clean = path.replace(/^file:/, "").replace(/\\/g, "/");
  const parts = clean.split("/").filter((part) => part !== "");
  return parts[parts.length - 1] ?? clean;
}

export function shortPath(path: string, maxLen = 28): string {
  if (path.length <= maxLen) return path;
  const parts = path.split("/").filter(Boolean);
  if (parts.length <= 2) {
    const keep = Math.max(4, Math.floor((maxLen - 1) / 2));
    return `${path.slice(0, keep)}…${path.slice(-keep)}`;
  }
  const anchor = (parts[0] === "crates" || parts[0] === "plugins") && parts.length >= 3
    ? parts[1]!
    : parts[0]!;
  const tail = parts.at(-1)!;
  const candidate = `${anchor}/…/${tail}`;
  if (candidate.length <= maxLen) return candidate;
  const budget = Math.max(4, maxLen - tail.length - 3);
  return `${anchor.slice(0, budget)}…/${tail}`;
}

export type SemanticCategory = "struct" | "trait" | "fn" | "mod" | "external";

export function semanticCategory(kind: string): SemanticCategory {
  switch (kind) {
    case "struct":
    case "enum":
    case "type_alias":
    case "class":
    case "record":
    case "type":
      return "struct";
    case "trait":
    case "interface":
      return "trait";
    case "function":
    case "method":
    case "macro":
      return "fn";
    case "module":
    case "group":
    case "directory":
    case "file":
    case "impl":
      return "mod";
    default:
      return "external";
  }
}

export type VisibilityKind = "pub" | "crate" | "private";

export function visibilityOf(signature?: string): VisibilityKind {
  if (!signature) return "private";
  const trimmed = signature.trimStart();
  if (/^pub\s*\((?:crate|super|in\b)/.test(trimmed)) return "crate";
  if (/^pub\b/.test(trimmed) || /^export\b/.test(trimmed) || /^public\b/.test(trimmed)) {
    return "pub";
  }
  return "private";
}

export type CodeTokenKind = "plain" | "keyword" | "string" | "comment" | "type" | "number";

export interface CodeToken {
  text: string;
  token: CodeTokenKind;
}

const KEYWORDS = new Set([
  "pub", "fn", "struct", "enum", "trait", "impl", "type", "const", "static", "let", "mut",
  "ref", "use", "mod", "crate", "super", "self", "Self", "if", "else", "match", "for", "while",
  "loop", "in", "return", "break", "continue", "async", "await", "where", "as", "dyn", "unsafe",
  "export", "import", "from", "function", "class", "interface", "extends", "implements", "def",
  "return", "true", "false", "None", "Some", "Ok", "Err", "null", "undefined",
]);

const TOKEN_RE = /(\/\/.*$|#.*$|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\b\d+(?:_\d+)*(?:\.\d+)?\b|\b[A-Za-z_][A-Za-z0-9_]*\b)/gm;

export function highlightCodeLine(line: string): CodeToken[] {
  if (!line) return [{ text: " ", token: "plain" }];
  const tokens: CodeToken[] = [];
  let cursor = 0;
  TOKEN_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = TOKEN_RE.exec(line)) !== null) {
    if (match.index > cursor) {
      tokens.push({ text: line.slice(cursor, match.index), token: "plain" });
    }
    const value = match[0];
    let token: CodeTokenKind = "plain";
    if (value.startsWith("//") || value.startsWith("#")) {
      token = "comment";
    } else if (value.startsWith("\"") || value.startsWith("'")) {
      token = "string";
    } else if (/^\d/.test(value)) {
      token = "number";
    } else if (KEYWORDS.has(value)) {
      token = "keyword";
    } else if (/^[A-Z][A-Za-z0-9_]*$/.test(value)) {
      token = "type";
    }
    tokens.push({ text: value, token });
    cursor = match.index + value.length;
  }
  if (cursor < line.length) {
    tokens.push({ text: line.slice(cursor), token: "plain" });
  }
  return tokens;
}

export interface EndpointPresentation {
  name: string;
  file: string | null;
}

/** 把内部节点 ID 还原成可读端点，保留完整文件路径用于消歧。 */
export function endpointPresentation(id: string): EndpointPresentation {
  // 跨端规范中间节点：展示可读的协议口径，而不是内部 ID 前缀。
  if (id.startsWith("endpoint:")) {
    const rest = id.slice("endpoint:".length);
    const schemeEnd = rest.indexOf(":");
    if (schemeEnd < 0) return { name: rest, file: null };
    const scheme = rest.slice(0, schemeEnd);
    const tail = rest.slice(schemeEnd + 1);
    if (scheme === "http") {
      const methodEnd = tail.indexOf(":");
      if (methodEnd > 0) {
        return { name: `${tail.slice(0, methodEnd)} ${tail.slice(methodEnd + 1)}`, file: null };
      }
    }
    return { name: tail, file: null };
  }
  if (id.startsWith("table:")) {
    return { name: id.slice("table:".length), file: null };
  }
  // 异步事件通道：`event:<broker>:<topic>` 去掉内部前缀后按 `broker:topic` 展示。
  if (id.startsWith("event:")) {
    const tail = id.slice("event:".length);
    const sep = tail.indexOf(":");
    if (sep > 0) {
      return { name: `${tail.slice(0, sep)}:${tail.slice(sep + 1)}`, file: null };
    }
    return { name: tail, file: null };
  }
  if (/^(file|dir|group):/.test(id)) {
    return { name: id.replace(/^(file|dir|group):/, ""), file: null };
  }
  const separator = id.indexOf("::");
  if (separator < 0) return { name: id, file: null };
  return {
    file: id.slice(0, separator),
    name: id.slice(separator + 2),
  };
}

export function relationPresentation(relation: PathEdge["relation"]): {
  action: string;
  sourceRole: string;
  targetRole: string;
} {
  switch (relation) {
    case "calls": return { action: "调用", sourceRole: "调用方", targetRole: "被调用方" };
    case "imports": return { action: "导入", sourceRole: "导入方", targetRole: "被导入模块" };
    case "references": return { action: "引用", sourceRole: "引用方", targetRole: "被引用符号" };
    case "has_field": return { action: "字段组合", sourceRole: "拥有方", targetRole: "字段类型" };
    case "implements": return { action: "实现", sourceRole: "实现方", targetRole: "被实现接口" };
    case "inherits": return { action: "继承", sourceRole: "继承方", targetRole: "被继承类型" };
    case "contains": return { action: "包含", sourceRole: "容器", targetRole: "包含项" };
    case "defines": return { action: "定义", sourceRole: "定义方", targetRole: "定义项" };
    case "uses": return { action: "使用", sourceRole: "使用方", targetRole: "被使用符号" };
    case "manifest_dep": return { action: "清单依赖", sourceRole: "依赖方包", targetRole: "被依赖包" };
    case "calls_endpoint": return { action: "跨端调用", sourceRole: "调用方", targetRole: "接口端点" };
    case "handled_by": return { action: "路由绑定", sourceRole: "接口端点", targetRole: "处理方" };
    case "reads_table": return { action: "读取", sourceRole: "读取方", targetRole: "数据表" };
    case "writes_table": return { action: "写入", sourceRole: "写入方", targetRole: "数据表" };
    case "foreign_key": return { action: "外键引用", sourceRole: "子表", targetRole: "父表" };
    case "publishes_event": return { action: "发布事件", sourceRole: "生产者", targetRole: "事件通道" };
    case "subscribes_event": return { action: "订阅事件", sourceRole: "事件通道", targetRole: "消费者" };
  }
}

/**
 * 关系枚举的一行短标签：用于按钮、图例与引用列表标题，保证界面不裸露
 * `calls_endpoint` 这类后端枚举。
 */
export function relationShortLabel(relation: Relation): string {
  switch (relation) {
    case "calls": return "调用";
    case "imports": return "导入";
    case "references": return "引用";
    case "has_field": return "字段组合";
    case "implements": return "接口实现";
    case "inherits": return "类型继承";
    case "uses": return "类型使用";
    case "manifest_dep": return "清单依赖";
    case "contains": return "包含";
    case "defines": return "定义";
    case "calls_endpoint": return "接口调用";
    case "handled_by": return "路由处理";
    case "reads_table": return "读表";
    case "writes_table": return "写表";
    case "foreign_key": return "表外键";
    case "publishes_event": return "发事件";
    case "subscribes_event": return "收事件";
  }
}

/** 关系类型的基础概念解释（§5.2）：悬停类型胶囊 / 构成行时直接说人话，不堆术语。 */
export const RELATION_HINTS: Record<Relation, string> = {
  calls: "A 的函数或方法里调用了 B 的函数或方法",
  imports: "A 在文件里用 import / use / require 引入了 B",
  references: "A 的代码里提到了 B 的类型、常量或符号（不一定直接调用）",
  has_field: "A 的结构体/类里包含一个来自 B 的字段（A 拥有一个 B）",
  implements: "A 的结构体/类实现了 B 定义的接口 / trait",
  inherits: "A 的类/接口继承了 B 的类/接口",
  uses: "A 的函数参数或返回值里用到了 B 的类型",
  manifest_dep: "A 的配置文件（如 Cargo.toml、package.json）声明依赖了 B",
  contains: "A 包含 B",
  defines: "A 定义了 B",
  calls_endpoint: "A 的客户端/前端发请求调用了 B 的后端接口",
  handled_by: "这个后端接口由 B 的处理函数负责响应",
  reads_table: "A 的代码读取了数据库表 B",
  writes_table: "A 的代码修改了数据库表 B",
  foreign_key: "数据表 A 的字段外键关联指向父表 B",
  publishes_event: "A 发出 B 通道的异步事件",
  subscribes_event: "A 消费 B 通道的异步事件",
};

export function relationHint(relation: Relation): string {
  return RELATION_HINTS[relation];
}

/** 置信度不裸露 `EXTRACTED`/`INFERRED`。 */
export function confidenceLabel(confidence: Confidence): string {
  return confidence === "EXTRACTED" ? "源码直连" : "跨文件解析";
}

/** 预算截断原因的中文口径；未知原因统一归到「预算上限」。 */
export function truncateReasonLabel(reason: string | null): string {
  switch (reason) {
    case "max_steps": return "步数上限";
    case "max_nodes": return "节点上限";
    case "max_depth": return "深度上限";
    case "max_visited": return "遍历上限";
    case "limit": return "数量上限";
    default: return "预算上限";
  }
}

/** 千分位精确值：只用于 tooltip 与右栏明细，不改变卡片上的紧凑显示。 */
export function formatExactCount(value: number): string {
  if (!Number.isFinite(value)) return "0";
  const rounded = Math.round(value);
  return String(rounded).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** 紧凑数量：用于卡片单行指标（如 40600 → 40.6k），不改变精确值所在的 title / 右栏。 */
export function formatCompactCount(value: number): string {
  const absolute = Math.abs(value);
  if (absolute < 1_000) return String(value);
  const units: Array<[number, string]> = [[1_000_000_000, "b"], [1_000_000, "m"], [1_000, "k"]];
  for (const [factor, suffix] of units) {
    if (absolute >= factor) {
      const scaled = value / factor;
      const digits = Math.abs(scaled) >= 100 ? 0 : 1;
      return `${scaled.toFixed(digits).replace(/\.0$/, "")}${suffix}`;
    }
  }
  return String(value);
}

export function kindIcon(kind: string): string {
  switch (kind) {
    case "struct":
    case "enum":
      return "◇";
    case "trait":
      return "◈";
    case "method":
      return "ƒ·m";
    case "function":
      return "ƒ";
    case "file":
      return "▤";
    case "directory":
    case "package":
    case "top_dir":
    case "module":
    case "group":
      return "▦";
    case "ribbon":
      return "⇢";
    case "api_endpoint":
      return "⇄";
    case "db_table":
      return "▥";
    default:
      return "•";
  }
}

/** 节点类型的中文名；未知机器枚举统一显示「未知类型」，不回显原始枚举串。 */
export function nodeKindLabel(kind: string): string {
  switch (kind) {
    case "function": return "函数";
    case "method": return "方法";
    case "struct": return "结构体";
    case "enum": return "枚举";
    case "trait": return "Trait";
    case "interface": return "接口";
    case "class": return "类";
    case "impl": return "实现块";
    case "type_alias": return "类型别名";
    case "const": return "常量";
    case "static": return "静态变量";
    case "module": return "模块";
    case "file": return "文件";
    case "group": return "分组";
    case "directory": return "目录";
    case "package": return "物理 Package";
    case "top_dir": return "顶层目录";
    case "domain": return "业务域";
    case "ribbon": return "对齐流带";
    case "shared_kernel": return "共享内核";
    case "shared_contract": return "共享契约";
    case "infra": return "基础设施";
    case "unassigned": return "未归属";
    case "api_endpoint": return "接口端点";
    case "db_table": return "数据表";
    case "event_channel": return "事件通道";
    case "macro": return "宏";
    default: return "未知类型";
  }
}

export type SourceViewMode = "evidence" | "snippet" | "full";

/** 初始/默认全文窗口上限：约 200 行；上下手动展开统一每次 80 行。 */
export const SOURCE_FULL_WINDOW = 200;
export const SOURCE_EXPAND_CHUNK = 80;

/** 根据节点类型与定位行号计算右侧代码框的初始拉取窗口。 */
export function initialSourceWindow(params: {
  kind: string | null;
  line: number;
  endLine: number;
  evidenceMode: boolean;
  expandedFull: boolean;
}): { start: number; end: number; mode: SourceViewMode } {
  const { kind, line, evidenceMode, expandedFull } = params;
  if (evidenceMode && !expandedFull) {
    const start = Math.max(1, line - SOURCE_EXPAND_CHUNK);
    return {
      mode: "evidence",
      start,
      end: start + SOURCE_FULL_WINDOW - 1,
    };
  }
  if (!evidenceMode && !expandedFull && kind !== "file" && line > 0) {
    const start = Math.max(1, line - 3);
    return {
      mode: "snippet",
      start,
      end: start + SOURCE_FULL_WINDOW - 1,
    };
  }
  // 目标行上方预留最多一个 80 行步长，保证目标行落在 200 行窗口内，且行首处 start 不小于 1。
  const start = Math.max(1, line - SOURCE_EXPAND_CHUNK);
  return {
    mode: "full",
    start,
    end: start + SOURCE_FULL_WINDOW - 1,
  };
}

/** 来源精度的短标签与提示（证据树/边标签共用）。 */
export const PROVENANCE_LABELS: Record<Provenance, string> = {
  exact_compiler: "编译精确",
  contract_anchored: "契约锚定",
  static_normalized: "静态规范化",
  heuristic_ast: "启发式",
  speculative: "推测",
};

export const PROVENANCE_HINTS: Record<Provenance, string> = {
  exact_compiler: "编译数据库或包清单给出的精确事实",
  contract_anchored: "OpenAPI / Proto 等跨端契约锚定",
  static_normalized: "经静态导入、导出或规范化规则解析",
  heuristic_ast: "单文件 AST + 保守名称解析",
  speculative: "低置信推测，仅供审计",
};

export function provenanceLabel(provenance: Provenance): string {
  return PROVENANCE_LABELS[provenance];
}

/** `EdgeScope` 的短标签（证据行右侧）。 */
export const EDGE_SCOPE_LABELS: Record<EdgeScope, string> = {
  production: "生产",
  test: "测试",
  type_only: "仅类型",
  build_dev: "构建/开发",
  generated: "生成",
};

export function edgeScopeLabel(scope: EdgeScope): string {
  return EDGE_SCOPE_LABELS[scope];
}
