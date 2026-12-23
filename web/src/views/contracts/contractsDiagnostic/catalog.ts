import type {
  ContractEndpointCard,
  ContractGroupBy,
  ContractGroupCard,
  ContractProtocol,
  ContractSignalFilter,
  ContractsView,
  EffectModality,
} from "../../../api/types";
import { contractProtocolLabel } from "../../../shared/contractsShared";

// ---------------------------------------------------------------------------
// 基础口径
// ---------------------------------------------------------------------------

/** 契约诊断徽标的视觉语义；`danger` 仅属于悬空调用，其余都是事实提示。 */
export type ContractBadgeTone = "danger" | "warn" | "info" | "good" | "neutral" | "muted";

export interface ContractBadge {
  key: string;
  label: string;
  title: string;
  tone: ContractBadgeTone;
}

export interface ContractSignalChipDef {
  signal: ContractSignalFilter;
  label: string;
  title: string;
}

/** 治理异常快捷筛选芯片；工具栏只渲染真实命中 > 0 的治理信号（或已激活项）。 */
export const CONTRACT_SIGNAL_CHIPS: readonly ContractSignalChipDef[] = [
  {
    signal: "dangling",
    label: "悬空",
    title: "有仓内调用方但缺少处理方实现",
  },
  {
    signal: "read_write",
    label: "GET 写",
    title: "HTTP GET / HEAD 下游存在写副作用",
  },
  {
    signal: "overlap",
    label: "重合",
    title: "与同仓其他端点共享业务表、核心调用或专属 DTO",
  },
  {
    signal: "cross_domain",
    label: "越界",
    title: "路由 / 处理方所属业务域与写入表归属业务域不一致",
  },
  {
    signal: "deprecated",
    label: "已废弃",
    title: "源码或接口定义带有显式废弃标记",
  },
];

export interface ContractGroupByOption {
  value: ContractGroupBy;
  label: string;
  title: string;
}

export const CONTRACT_GROUP_BY_OPTIONS: readonly ContractGroupByOption[] = [
  { value: "domain", label: "业务域", title: "按归属业务域聚合；无域端点回退到路由文件" },
  { value: "route_file", label: "路由文件", title: "按路由注册或处理方所在文件聚合" },
  { value: "path", label: "路径前缀", title: "按自适应拆分的 URL 路径前缀聚合" },
  { value: "table", label: "关联表", title: "按关联读写表反查端点" },
];

export const UNRESOLVED_SIGNATURE = "unresolved_endpoint";

export type ContractHealthTone = "good" | "danger" | "neutral";

/** 健康态色调：只有 dangling_client 是 danger；孤立服务端 / 无仓内调用是中性事实。 */
export function contractHealthTone(health: ContractEndpointCard["health"]): ContractHealthTone {
  switch (health) {
    case "connected":
      return "good";
    case "dangling_client":
      return "danger";
    case "orphan_server":
      return "neutral";
  }
}

export function contractHealthText(health: ContractEndpointCard["health"]): string {
  switch (health) {
    case "connected":
      return "已连通";
    case "dangling_client":
      return "悬空调用";
    case "orphan_server":
      return "无仓内调用";
  }
}

/** 端点是否带红色告警语义：仅悬空调用成立。 */
export function endpointIsDanger(
  endpoint: Pick<ContractEndpointCard, "health" | "signals">,
): boolean {
  return endpoint.health === "dangling_client" || endpoint.signals.dangling_client;
}

/** 分组是否带红色告警语义：只看悬空计数，orphan_server_count 绝不参与。 */
export function contractGroupHasDanger(
  group: Pick<ContractGroupCard, "signal_counts" | "summary">,
): boolean {
  return group.signal_counts.dangling > 0 || group.summary.dangling_client_count > 0;
}

export function contractEffectModalityLabel(modality: EffectModality): string {
  switch (modality) {
    case "must":
      return "Must";
    case "may":
      return "May";
  }
}

export function contractMethodToken(
  protocol: ContractProtocol,
  method?: string,
): { label: string; className: string } {
  if (protocol === "http" && method) {
    const upper = method.toUpperCase();
    const label = upper === "DELETE" ? "DEL" : upper;
    const kind = upper === "GET" || upper === "HEAD"
      ? "get"
      : upper === "POST"
        ? "post"
        : upper === "PUT" || upper === "PATCH"
          ? "put"
          : upper === "DELETE"
            ? "delete"
            : "other";
    return { label, className: `method-${kind}` };
  }
  return {
    label: contractProtocolLabel(protocol),
    className: `proto-${protocol}`,
  };
}

export function cleanSignature(raw: string | null | undefined): string | null {
  const trimmed = raw?.trim();
  if (!trimmed || trimmed === UNRESOLVED_SIGNATURE) return null;
  return trimmed;
}

// ---------------------------------------------------------------------------
// 徽标（克制减法：仅高区分度信号）
// ---------------------------------------------------------------------------

/**
 * 端点信号的客观徽标列表。
 *
 * 仅保留真正需要关注或有区分度的治理信号；
 * 常态中性事实（无仓内调用 / 无测试引用 / 无下游副作用）不上列表。
 */
export function endpointBadges(endpoint: ContractEndpointCard): ContractBadge[] {
  const badges: ContractBadge[] = [];
  const signals = endpoint.signals;
  if (signals.dangling_client || endpoint.health === "dangling_client") {
    badges.push({
      key: "dangling_client",
      label: "悬空",
      title: "有仓内调用方但缺少处理方实现",
      tone: "danger",
    });
  }
  if (signals.read_method_has_write_effect !== null) {
    const modality = contractEffectModalityLabel(signals.read_method_has_write_effect);
    badges.push({
      key: "read_write",
      label: `${endpoint.method ?? "GET"} 写`,
      title: `${endpoint.method ?? "GET / HEAD"} 下游存在写副作用（${modality}）`,
      tone: "warn",
    });
  }
  if (signals.similar_endpoints.length > 0) {
    badges.push({
      key: "overlap",
      label: `重合 ${signals.similar_endpoints.length}`,
      title: `与 ${signals.similar_endpoints.length} 个端点共享业务表、核心调用或 DTO`,
      tone: "info",
    });
  }
  if (signals.cross_domain_drift.length > 0) {
    badges.push({
      key: "cross_domain",
      label: "越界",
      title: `写入其他业务域的数据表（${signals.cross_domain_drift.length} 处）`,
      tone: "warn",
    });
  }
  if (endpoint.deprecated) {
    badges.push({
      key: "deprecated",
      label: "已废弃",
      title: "源码或接口定义带有显式废弃标记",
      tone: "muted",
    });
  }
  return badges;
}

/** 分组标题行的信号微标；无仓内调用不产生噪声微标。 */
export function groupBadges(group: ContractGroupCard): ContractBadge[] {
  const badges: ContractBadge[] = [];
  const counts = group.signal_counts;
  if (counts.dangling > 0) {
    badges.push({
      key: "group-dangling",
      label: `悬空 ${counts.dangling}`,
      title: `${counts.dangling} 个悬空调用端点`,
      tone: "danger",
    });
  }
  if (counts.read_write > 0) {
    badges.push({
      key: "group-read-write",
      label: `GET写 ${counts.read_write}`,
      title: `${counts.read_write} 个读接口含写副作用`,
      tone: "warn",
    });
  }
  if (counts.overlap > 0) {
    badges.push({
      key: "group-overlap",
      label: `重合 ${counts.overlap}`,
      title: `${counts.overlap} 个端点存在下游重合`,
      tone: "info",
    });
  }
  if (counts.cross_domain > 0) {
    badges.push({
      key: "group-cross-domain",
      label: `越界 ${counts.cross_domain}`,
      title: `${counts.cross_domain} 个端点跨业务域写表`,
      tone: "warn",
    });
  }
  if (counts.deprecated > 0) {
    badges.push({
      key: "group-deprecated",
      label: `废弃 ${counts.deprecated}`,
      title: `${counts.deprecated} 个已废弃端点`,
      tone: "muted",
    });
  }
  return badges;
}

// ---------------------------------------------------------------------------
// 搜索 / 分组 / 选择
// ---------------------------------------------------------------------------

/** 路径 / 关键字即时搜索：大小写不敏感，空白分隔的多个词全部命中才算匹配。 */
export function endpointMatchesSearch(endpoint: ContractEndpointCard, query: string): boolean {
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return true;
  const haystack = [
    endpoint.method ?? "",
    endpoint.path,
    endpoint.label,
    cleanSignature(endpoint.signature) ?? "",
    endpoint.doc ?? "",
    endpoint.domain_id ?? "",
    endpoint.file,
    ...endpoint.handler_signatures,
    ...endpoint.referenced_types.map((type) => type.label),
    ...endpoint.effects.reads_tables.map((effect) => effect.resource),
    ...endpoint.effects.writes_tables.map((effect) => effect.resource),
    ...endpoint.effects.emits_events.map((effect) => effect.resource),
    ...endpoint.effects.external_calls.map((effect) => effect.resource),
    ...endpoint.flow.nodes.map((node) => node.label),
  ].join("\n").toLowerCase();
  return terms.every((term) => haystack.includes(term));
}

export function visibleContractEndpoints(
  endpoints: readonly ContractEndpointCard[],
  search: string,
): ContractEndpointCard[] {
  return endpoints.filter((endpoint) => endpointMatchesSearch(endpoint, search));
}

/** 无选中（或选中的端点不在当前可见列表）时，落到当前可见第一条。 */
export function resolveSelectedEndpoint(
  visible: readonly ContractEndpointCard[],
  requestedId: string | null,
): ContractEndpointCard | null {
  if (visible.length === 0) return null;
  if (requestedId !== null) {
    const requested = visible.find((endpoint) => endpoint.id === requestedId);
    if (requested) return requested;
  }
  return visible[0] ?? null;
}

/** 端点摘要：doc 优先，其次清洗后的签名或 handler 名；无则返回空串。 */
export function contractEndpointSummary(endpoint: ContractEndpointCard): string {
  const doc = endpoint.doc?.trim();
  if (doc) return doc;
  const signature = cleanSignature(endpoint.signature);
  if (signature) return signature;
  const handler = endpoint.handler_signatures[0]?.trim();
  if (handler) return handler;
  return "";
}

export interface CatalogSection {
  group: ContractGroupCard;
  endpoints: ContractEndpointCard[];
}

export function buildCatalogSections(
  groups: readonly ContractGroupCard[],
  visibleEndpoints: readonly ContractEndpointCard[],
): { sections: CatalogSection[]; ungrouped: ContractEndpointCard[] } {
  const anyTagged = visibleEndpoints.some((ep) => (ep.group_ids?.length ?? 0) > 0);
  const assigned = new Set<string>();
  const sections: CatalogSection[] = [];

  for (const group of groups) {
    let members: ContractEndpointCard[];
    if (anyTagged) {
      members = visibleEndpoints.filter((ep) => ep.group_ids?.includes(group.id));
    } else {
      const isPathGroup = group.id.startsWith("contract-group:http:")
        || group.id.startsWith("contract-group:rpc:")
        || group.id.startsWith("contract-group:mcp:");
      members = visibleEndpoints.filter((ep) => {
        if (group.domain_id !== null && ep.domain_id === group.domain_id) return true;
        if (group.route_files.length > 0 && group.route_files.includes(ep.file)) return true;
        if (isPathGroup && group.prefix && ep.path.startsWith(group.prefix)) return true;
        return false;
      });
    }
    for (const member of members) assigned.add(member.id);
    if (members.length > 0) {
      sections.push({ group, endpoints: members });
    }
  }

  const ungrouped = visibleEndpoints.filter((ep) => !assigned.has(ep.id));
  return { sections, ungrouped };
}

/** 裁掉多个路径分组共享的前缀目录（例如 `crates/halo-app/src/routes/`），保留可读相对段。 */
export function commonRoutePrefix(labels: readonly string[]): string {
  const paths = labels.filter((label) => label.includes("/"));
  if (paths.length === 0) return "";
  if (paths.length === 1) {
    const separator = paths[0]!.lastIndexOf("/");
    return separator >= 0 ? paths[0]!.slice(0, separator + 1) : "";
  }
  const split = paths.map((label) => label.split("/"));
  const first = split[0]!;
  let commonLen = 0;
  for (let i = 0; i < first.length - 1; i++) {
    const seg = first[i]!;
    if (split.every((parts) => i < parts.length - 1 && parts[i] === seg)) {
      commonLen = i + 1;
    } else {
      break;
    }
  }
  return commonLen > 0 ? `${first.slice(0, commonLen).join("/")}/` : "";
}

/** 上下文路径里的分组段：裁掉与左栏目录树相同的公共目录前缀；完整名称保留在 title。 */
export function contractGroupContextLabel(label: string, sharedPrefix: string): string {
  const normalized = label.split("\\").join("/");
  if (!sharedPrefix) return normalized;
  const normalizedPrefix = sharedPrefix.split("\\").join("/");
  if (normalized.startsWith(normalizedPrefix) && normalized.length > normalizedPrefix.length) {
    return normalized.slice(normalizedPrefix.length);
  }
  return normalized;
}

/** 去掉 `crates/.../file.rs::` 前缀，只保留干净符号名供右栏 chips 展示。 */
export function shortSymbolLabel(raw: string): string {
  const trimmed = raw.trim();
  const sep = trimmed.indexOf("::");
  if (sep !== -1) {
    const prefix = trimmed.slice(0, sep);
    if (prefix.includes("/") || prefix.includes(".")) {
      return trimmed.slice(sep + 2);
    }
  }
  const slash = trimmed.lastIndexOf("/");
  if (slash !== -1 && trimmed.includes(".")) {
    return trimmed.slice(slash + 1);
  }
  return trimmed;
}

/** 计算同组多个绝对路径共享的 URL 前缀（至少 2 段才缩写）。 */
export function commonUrlPrefix(paths: readonly string[]): string {
  const abs = paths.filter((path) => path.startsWith("/"));
  if (abs.length < 2) return "";
  const segLists = abs.map((path) => path.split("/").filter(Boolean));
  const first = segLists[0]!;
  let commonLen = 0;
  for (let i = 0; i < first.length; i++) {
    const seg = first[i]!;
    if (segLists.every((segs) => i < segs.length && segs[i] === seg)) {
      commonLen = i + 1;
    } else {
      break;
    }
  }
  return commonLen >= 2 ? `/${first.slice(0, commonLen).join("/")}` : "";
}

/** 在同组共享长 URL 前缀时缩写行内路径，突出每条端点的差异尾段。 */
export function compactEndpointPath(path: string, groupPrefix: string): string {
  if (!groupPrefix || !groupPrefix.startsWith("/")) return path;
  const segments = groupPrefix.split("/").filter(Boolean);
  if (segments.length < 2) return path;
  if (path === groupPrefix) {
    return `/${segments[segments.length - 1]}`;
  }
  if (path.startsWith(`${groupPrefix}/`)) {
    return `…${path.slice(groupPrefix.length)}`;
  }
  return path;
}

function countSignalHits(
  view: Pick<ContractsView, "groups">,
  signal: ContractSignalFilter,
): number {
  switch (signal) {
    case "dangling":
      return view.groups.reduce((sum, g) => sum + g.signal_counts.dangling, 0);
    case "read_write":
      return view.groups.reduce((sum, g) => sum + g.signal_counts.read_write, 0);
    case "overlap":
      return view.groups.reduce((sum, g) => sum + g.signal_counts.overlap, 0);
    case "cross_domain":
      return view.groups.reduce((sum, g) => sum + g.signal_counts.cross_domain, 0);
    case "deprecated":
      return view.groups.reduce((sum, g) => sum + g.signal_counts.deprecated, 0);
    case "unused":
      return 0;
  }
}

export type ContractSignalInventory = Readonly<Partial<Record<ContractSignalFilter, number>>>;

/** 记录未启用信号筛选时的真实命中数；它只决定工具栏选项，不参与目录或图切片。 */
export function readContractSignalInventory(
  view: Pick<ContractsView, "groups">,
): ContractSignalInventory {
  return Object.fromEntries(
    CONTRACT_SIGNAL_CHIPS.map((chip) => [chip.signal, countSignalHits(view, chip.signal)]),
  );
}

/**
 * 筛选工具栏保持稳定：已启用某项时，其它原本有命中的选项仍按基线显示并可切换。
 * 没有基线（例如直接打开带筛选的 URL）时退回当前投影，不编造未知命中数。
 */
export function stableContractSignalOptions(
  view: Pick<ContractsView, "groups">,
  activeSignal: ContractSignalFilter | null,
  inventory: ContractSignalInventory,
): Array<{ chip: ContractSignalChipDef; count: number }> {
  return CONTRACT_SIGNAL_CHIPS
    .map((chip) => ({
      chip,
      count: inventory[chip.signal] ?? countSignalHits(view, chip.signal),
    }))
    .filter(({ chip, count }) => count > 0 || activeSignal === chip.signal);
}

// ---------------------------------------------------------------------------
// 上下文路径与 recipe 写回
// ---------------------------------------------------------------------------

/**
 * 当前分组在上下文路径里的段（不含固定根项「契约全景」）。
 *
 * 统一按 `/` 切分并丢掉空段，因此不会出现 `//` 或额外的箭头符号；
 * 分组不在当前投影里时从稳定 ID 推出可读回退，绝不编造分组名。
 */
export function contractContextSegments(
  group: ContractGroupCard | null,
  groupId: string | null,
): string[] {
  let raw: string;
  if (group) {
    raw = group.label;
  } else if (groupId) {
    const rest = groupId.startsWith("contract-group:")
      ? groupId.slice("contract-group:".length)
      : groupId;
    const parts = rest.split(":");
    const first = parts[0];
    raw = first === "domain" || first === "route" || first === "table"
      || first === "http" || first === "rpc" || first === "mcp"
      ? parts.slice(1).join(":")
      : rest;
  } else {
    raw = "";
  }
  return raw.split("/").map((segment) => segment.trim()).filter(Boolean);
}

export type ContractEvidenceKind = "dangling" | "read_write" | "overlap" | "cross_domain" | "deprecated";

/** 命中的判断依据；没有命中时为空（整节隐藏）。 */
export function endpointEvidenceKinds(endpoint: ContractEndpointCard): ContractEvidenceKind[] {
  const kinds: ContractEvidenceKind[] = [];
  if (endpoint.signals.dangling_client || endpoint.health === "dangling_client") {
    kinds.push("dangling");
  }
  if (endpoint.signals.read_method_has_write_effect !== null) kinds.push("read_write");
  if (endpoint.signals.similar_endpoints.length > 0) kinds.push("overlap");
  if (endpoint.signals.cross_domain_drift.length > 0) kinds.push("cross_domain");
  if (endpoint.deprecated) kinds.push("deprecated");
  return kinds;
}
