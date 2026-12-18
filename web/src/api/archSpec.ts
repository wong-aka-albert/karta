/**
 * `karta.arch.toml` v2 的零依赖解析、局部补丁与 Unified Diff。
 *
 * 这里只处理浏览器离线工作台需要的最小 TOML 语法：根 `version`/`mode`、
 * `[discovery]`、`[domains.<id>]`（含 `anchors`）与 `[[forbid]]`。解析结果与
 * core 的 serde `snake_case` JSON 逐字段一致；v1 的 `[[modules]]`/`[[allow]]`
 * 不做兼容回退。
 *
 * 补丁器故意不“解析后重新序列化整份文件”：它只替换被修改域的值区间， untouched
 * 文本（中文注释、空行、键序、其它域）逐字节保留。被修改数组内部的注释也会尽量
 * 搬到新数组中。最终文本会再次经过 [`parseArchSpec`]，避免把离线坏配置交给用户。
 *
 * `ArchPatchPlan.mode` 区分两种落盘语义：`replace`（缺省，出现即覆盖）与 `incremental`
 * （`pinned_files` 与历史 pin 合并、被改派文件从其它域摘除），见 [`patchArchSpec`]。
 */

export type ArchMode = "allowlist" | "denylist";
export type ArchDomainKind = "closed" | "open";

export interface DiscoveryConfigJson {
  struct_weight: number;
  lexical_weight: number;
  cochange_weight: number;
  cochange_half_life_days: number;
  sarf_beta: number;
  ppr_alpha: number;
  leiden_gamma: number;
}

export interface DomainAnchorsJson {
  tables: string[];
  route_prefixes: string[];
  topics: string[];
}

export interface AllowedDependencyJson {
  target: string;
  relations: string[];
}

export interface ArchDomainJson {
  id: string;
  label: string;
  /** 可选父域 ID；缺省/空表示顶层域，ID 与表名保持稳定。 */
  parent?: string;
  kind: ArchDomainKind;
  locked: boolean;
  include_globs: string[];
  exclude_globs: string[];
  pinned_files: string[];
  exported_api_globs: string[];
  anchors: DomainAnchorsJson;
  allowed_dependencies: AllowedDependencyJson[];
}

export interface ArchRuleJson {
  from: string;
  to: string;
  relations: string[];
  reason?: string | null;
}

export interface ArchSpecJson {
  version: 2;
  mode: ArchMode;
  discovery: DiscoveryConfigJson;
  domains: ArchDomainJson[];
  forbid: ArchRuleJson[];
}

/** MDL Worker 与 HTTP preview/PUT 共用的纯数据补丁。缺省字段表示不改。 */
export interface ArchDomainPatch {
  id: string;
  label?: string;
  kind?: ArchDomainKind;
  locked?: boolean;
  include_globs?: string[];
  exclude_globs?: string[];
  pinned_files?: string[];
  exported_api_globs?: string[];
}

/**
 * 补丁的写回语义。
 *
 * - `replace`（缺省，兼容旧客户端）：给出的数组字段整体覆盖现有规则；
 * - `incremental`：`pinned_files` 与目标域历史 pin 合并去重并排序，同一批被改派文件
 *   同时从其它域的 `pinned_files` 中摘除。与 Rust `karta_core::ArchPatchMode` 逐条对齐。
 */
export type ArchPatchMode = "replace" | "incremental";

export interface ArchPatchPlan {
  /** 缺省按 `replace` 处理；`createArchPatchPlan` 产出的显式补丁就是这种口径。 */
  mode?: ArchPatchMode;
  domains: ArchDomainPatch[];
}

/** 人工决定的目标域；SharedKernel/Infra 也用稳定 snake_case id 表示。 */
export interface DomainAssignment {
  file: string;
  target: string;
  /** 人工决策默认锁定为 P0；显式 false 仅用于非锁定改派预览。 */
  locked?: boolean;
}

export interface ArchSpecPatchResult {
  next_toml: string;
  diff: string;
  spec: ArchSpecJson;
}

export function defaultDiscovery(): DiscoveryConfigJson {
  return {
    struct_weight: 0.55,
    lexical_weight: 0.25,
    cochange_weight: 0.20,
    cochange_half_life_days: 180,
    sarf_beta: 1,
    ppr_alpha: 0.25,
    leiden_gamma: 0.05,
  };
}

function emptyAnchors(): DomainAnchorsJson {
  return { tables: [], route_prefixes: [], topics: [] };
}

function emptyDomain(id: string): ArchDomainJson {
  return {
    id,
    label: id,
    kind: "closed",
    locked: false,
    include_globs: [],
    exclude_globs: [],
    pinned_files: [],
    exported_api_globs: [],
    anchors: emptyAnchors(),
    allowed_dependencies: [],
  };
}

type Table =
  | { kind: "root" }
  | { kind: "discovery" }
  | { kind: "domain"; domain: ArchDomainJson }
  | { kind: "anchors"; domain: ArchDomainJson }
  | { kind: "forbid"; rule: ArchRuleJson };

/** 解析 v2 配置；语法、版本或表结构错误均带 1 基行号。 */
export function parseArchSpec(text: string): ArchSpecJson {
  const spec: ArchSpecJson = {
    version: 2,
    mode: "allowlist",
    discovery: defaultDiscovery(),
    domains: [],
    forbid: [],
  };
  let declaredVersion: number | null = null;
  let table: Table = { kind: "root" };
  const lines = text.split(/\r?\n/);
  for (let index = 0; index < lines.length; index += 1) {
    const startLine = index + 1;
    const line = stripComment(lines[index]!).trim();
    if (line === "") continue;
    if (line.startsWith("[[") || line.startsWith("[")) {
      table = parseTable(line, spec, startLine);
      continue;
    }
    const eq = indexOfUnquoted(line, "=");
    if (eq < 0) throw new Error(`第 ${startLine} 行：期望 key = value，拿到 ${line}`);
    const key = line.slice(0, eq).trim();
    let raw = line.slice(eq + 1).trim();
    while (needsMore(raw) && index + 1 < lines.length) {
      index += 1;
      raw += `\n${stripComment(lines[index]!).trim()}`;
    }
    if (needsMore(raw)) throw new Error(`第 ${startLine} 行：数组或内联表没有闭合`);
    if (table.kind === "root" && key === "version") {
      declaredVersion = parseIntValue(raw, startLine);
      continue;
    }
    applyValue(spec, table, key, raw, startLine);
  }
  if (declaredVersion !== 2) {
    const actual = declaredVersion === null ? "缺失" : String(declaredVersion);
    throw new Error(`karta.arch.toml 仅支持 version = 2（当前 ${actual}）；请先迁移 [[modules]]/[[allow]] v1 配置`);
  }
  validateSpec(spec);
  return spec;
}

function parseTable(line: string, spec: ArchSpecJson, lineNumber: number): Table {
  if (line.startsWith("[[")) {
    if (!line.endsWith("]]")) throw new Error(`第 ${lineNumber} 行：表头必须是 [[name]] 形式`);
    const name = line.slice(2, -2).trim();
    if (name === "modules" || name === "allow") {
      throw new Error(`第 ${lineNumber} 行：v1 [[${name}]] 已移除，请迁移到 [domains.<id>] 与 allowed_dependencies`);
    }
    if (name !== "forbid") throw new Error(`第 ${lineNumber} 行：未知表 [[${name}]]，v2 只支持 [[forbid]]`);
    const rule: ArchRuleJson = { from: "", to: "", relations: [] };
    spec.forbid.push(rule);
    return { kind: "forbid", rule };
  }
  if (!line.endsWith("]")) throw new Error(`第 ${lineNumber} 行：单表头必须以 ] 结束`);
  const name = line.slice(1, -1).trim();
  if (name === "discovery") return { kind: "discovery" };
  if (name === "modules") throw new Error(`第 ${lineNumber} 行：v1 [modules] 不受支持`);
  if (name.startsWith("domains.")) {
    const rest = name.slice("domains.".length).trim();
    const isAnchors = rest.endsWith(".anchors");
    const rawId = (isAnchors ? rest.slice(0, -".anchors".length) : rest).trim();
    const id = parseTableId(rawId, lineNumber);
    let domain = spec.domains.find((candidate) => candidate.id === id);
    if (!domain) {
      domain = emptyDomain(id);
      spec.domains.push(domain);
    } else if (!isAnchors) {
      throw new Error(`第 ${lineNumber} 行：域 ${id} 重复声明`);
    }
    return isAnchors ? { kind: "anchors", domain } : { kind: "domain", domain };
  }
  throw new Error(`第 ${lineNumber} 行：未知表 [${name}]，只支持 [discovery]/[domains.<id>]/[[forbid]]`);
}

function parseTableId(raw: string, line: number): string {
  if (raw === "") throw new Error(`第 ${line} 行：[domains.<id>] 缺少 id`);
  const id = raw.startsWith("\"") ? parseString(raw, line) : raw;
  if (!/^[A-Za-z0-9_-]+$/.test(id)) {
    throw new Error(`第 ${line} 行：域 id 只能包含字母、数字、下划线与连字符，拿到 ${id}`);
  }
  return id;
}

function applyValue(spec: ArchSpecJson, table: Table, key: string, raw: string, line: number): void {
  switch (table.kind) {
    case "root":
      if (key === "mode") {
        const mode = parseString(raw, line);
        if (mode !== "allowlist" && mode !== "denylist") {
          throw new Error(`第 ${line} 行：mode 只支持 allowlist/denylist，拿到 ${mode}`);
        }
        spec.mode = mode;
      }
      return;
    case "discovery":
      applyDiscovery(table, spec, key, raw, line);
      return;
    case "domain":
      applyDomain(table.domain, key, raw, line);
      return;
    case "anchors":
      applyAnchors(table.domain.anchors, key, raw, line);
      return;
    case "forbid":
      if (key === "from") table.rule.from = parseString(raw, line);
      else if (key === "to") table.rule.to = parseString(raw, line);
      else if (key === "relations") table.rule.relations = parseStringArray(raw, line);
      else if (key === "reason") table.rule.reason = parseString(raw, line);
      return;
  }
}

function applyDiscovery(
  _table: Extract<Table, { kind: "discovery" }>,
  spec: ArchSpecJson,
  key: string,
  raw: string,
  line: number,
): void {
  if (!(key in spec.discovery)) return;
  const typedKey = key as keyof DiscoveryConfigJson;
  spec.discovery[typedKey] = typedKey === "cochange_half_life_days"
    ? parseIntValue(raw, line)
    : parseNumber(raw, line);
}

function applyDomain(domain: ArchDomainJson, key: string, raw: string, line: number): void {
  switch (key) {
    case "label": domain.label = parseString(raw, line); return;
    case "parent": {
      const parent = parseString(raw, line).trim();
      if (parent !== "") domain.parent = parent;
      return;
    }
    case "kind": {
      const kind = parseString(raw, line);
      if (kind !== "closed" && kind !== "open") throw new Error(`第 ${line} 行：kind 只支持 closed/open`);
      domain.kind = kind;
      return;
    }
    case "locked": domain.locked = parseBoolean(raw, line); return;
    case "include_globs": domain.include_globs = parseStringArray(raw, line); return;
    case "exclude_globs": domain.exclude_globs = parseStringArray(raw, line); return;
    case "pinned_files": domain.pinned_files = parseStringArray(raw, line); return;
    case "exported_api_globs": domain.exported_api_globs = parseStringArray(raw, line); return;
    case "allowed_dependencies": domain.allowed_dependencies = parseAllowedDependencies(raw, line); return;
    case "anchors": applyInlineAnchors(domain.anchors, raw, line); return;
    default: return;
  }
}

function applyAnchors(anchors: DomainAnchorsJson, key: string, raw: string, line: number): void {
  if (key === "tables" || key === "route_prefixes" || key === "topics") {
    anchors[key] = parseStringArray(raw, line);
  }
}

function applyInlineAnchors(anchors: DomainAnchorsJson, raw: string, line: number): void {
  for (const entry of parseInlineTable(raw, line)) {
    applyAnchors(anchors, entry.key, entry.raw, line);
  }
}

function parseAllowedDependencies(raw: string, line: number): AllowedDependencyJson[] {
  return parseArrayItems(raw, line).map((item) => {
    const trimmed = item.trim();
    if (trimmed.startsWith("\"")) return { target: parseString(trimmed, line), relations: [] };
    const entries = parseInlineTable(trimmed, line);
    let target = "";
    let relations: string[] = [];
    for (const entry of entries) {
      if (entry.key === "target") target = parseString(entry.raw, line);
      else if (entry.key === "relations") relations = parseStringArray(entry.raw, line);
    }
    if (target === "") throw new Error(`第 ${line} 行：allowed_dependencies 内联表缺少 target`);
    return { target, relations };
  });
}

function validateSpec(spec: ArchSpecJson): void {
  const ids = new Set<string>();
  for (const domain of spec.domains) {
    if (ids.has(domain.id)) throw new Error(`域 ${domain.id} 重复声明`);
    ids.add(domain.id);
  }
  for (const domain of spec.domains) {
    const parent = domain.parent?.trim();
    if (parent) {
      if (parent === domain.id) throw new Error(`域 ${domain.id} 的 parent 不能指向自身`);
      if (!ids.has(parent)) throw new Error(`域 ${domain.id} 的 parent 指向未知域 ${parent}`);
    }
    for (const dependency of domain.allowed_dependencies) {
      const target = dependency.target.split("::", 1)[0]!;
      if (!ids.has(target)) throw new Error(`域 ${domain.id} 的 allowed_dependencies 指向未知域 ${target}`);
    }
  }
  const parentOf = new Map(spec.domains.map((domain) => [domain.id, domain.parent?.trim() || null]));
  for (const domain of spec.domains) {
    const seen = new Set<string>([domain.id]);
    let current = parentOf.get(domain.id) ?? null;
    while (current) {
      if (seen.has(current)) throw new Error(`域 ${domain.id} 的 parent 链存在环`);
      seen.add(current);
      current = parentOf.get(current) ?? null;
    }
  }
}

/** 去掉字符串外的 `#` 注释。 */
function stripComment(line: string): string {
  let quoted = false;
  for (let index = 0; index < line.length; index += 1) {
    const ch = line[index];
    if (ch === "\\") { index += 1; continue; }
    if (ch === "\"") quoted = !quoted;
    if (ch === "#" && !quoted) return line.slice(0, index);
  }
  return line;
}

function indexOfUnquoted(line: string, needle: string): number {
  let quoted = false;
  for (let index = 0; index < line.length; index += 1) {
    const ch = line[index];
    if (ch === "\\") { index += 1; continue; }
    if (ch === "\"") quoted = !quoted;
    if (ch === needle && !quoted) return index;
  }
  return -1;
}

function needsMore(raw: string): boolean {
  let square = 0;
  let curly = 0;
  let quoted = false;
  for (let index = 0; index < raw.length; index += 1) {
    const ch = raw[index];
    if (ch === "\\") { index += 1; continue; }
    if (ch === "\"") { quoted = !quoted; continue; }
    if (quoted) continue;
    if (ch === "[") square += 1;
    else if (ch === "]") square -= 1;
    else if (ch === "{") curly += 1;
    else if (ch === "}") curly -= 1;
  }
  return square > 0 || curly > 0 || quoted;
}

function parseString(raw: string, line: number): string {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("\"") || !trimmed.endsWith("\"") || trimmed.length < 2) {
    throw new Error(`第 ${line} 行：期望双引号字符串，拿到 ${trimmed}`);
  }
  const inner = trimmed.slice(1, -1);
  let out = "";
  for (let index = 0; index < inner.length; index += 1) {
    const ch = inner[index]!;
    if (ch !== "\\") { out += ch; continue; }
    index += 1;
    const escaped = inner[index];
    if (escaped === "n") out += "\n";
    else if (escaped === "r") out += "\r";
    else if (escaped === "t") out += "\t";
    else if (escaped === "b") out += "\b";
    else if (escaped === "f") out += "\f";
    else if (escaped === "\"") out += "\"";
    else if (escaped === "\\") out += "\\";
    else throw new Error(`第 ${line} 行：不支持的字符串转义 \\${escaped ?? ""}`);
  }
  return out;
}

function parseIntValue(raw: string, line: number): number {
  const value = Number(raw.trim());
  if (!Number.isInteger(value)) throw new Error(`第 ${line} 行：期望整数，拿到 ${raw}`);
  return value;
}

function parseNumber(raw: string, line: number): number {
  const value = Number(raw.trim());
  if (!Number.isFinite(value)) throw new Error(`第 ${line} 行：期望数值，拿到 ${raw}`);
  return value;
}

function parseBoolean(raw: string, line: number): boolean {
  if (raw.trim() === "true") return true;
  if (raw.trim() === "false") return false;
  throw new Error(`第 ${line} 行：期望 true/false，拿到 ${raw}`);
}

function parseStringArray(raw: string, line: number): string[] {
  return parseArrayItems(raw, line).map((item) => parseString(item, line));
}

function parseArrayItems(raw: string, line: number): string[] {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("[") || !trimmed.endsWith("]")) {
    throw new Error(`第 ${line} 行：期望数组，拿到 ${trimmed}`);
  }
  const inner = trimmed.slice(1, -1).trim();
  if (inner === "") return [];
  return splitTopLevel(inner, ",", line).map((item) => item.trim()).filter(Boolean);
}

function parseInlineTable(raw: string, line: number): { key: string; raw: string }[] {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{") || !trimmed.endsWith("}")) {
    throw new Error(`第 ${line} 行：期望内联表，拿到 ${trimmed}`);
  }
  const inner = trimmed.slice(1, -1).trim();
  if (inner === "") return [];
  return splitTopLevel(inner, ",", line).map((entry) => {
    const eq = indexOfUnquoted(entry, "=");
    if (eq < 0) throw new Error(`第 ${line} 行：内联表项期望 key = value，拿到 ${entry}`);
    return { key: entry.slice(0, eq).trim(), raw: entry.slice(eq + 1).trim() };
  });
}

function splitTopLevel(raw: string, delimiter: string, line: number): string[] {
  const result: string[] = [];
  let start = 0;
  let square = 0;
  let curly = 0;
  let quoted = false;
  for (let index = 0; index < raw.length; index += 1) {
    const ch = raw[index]!;
    if (ch === "\\") { index += 1; continue; }
    if (ch === "\"") { quoted = !quoted; continue; }
    if (quoted) continue;
    if (ch === "[") square += 1;
    else if (ch === "]") square -= 1;
    else if (ch === "{") curly += 1;
    else if (ch === "}") curly -= 1;
    else if (ch === delimiter && square === 0 && curly === 0) {
      result.push(raw.slice(start, index));
      start = index + 1;
    }
    if (square < 0 || curly < 0) throw new Error(`第 ${line} 行：括号不匹配`);
  }
  if (quoted || square !== 0 || curly !== 0) throw new Error(`第 ${line} 行：字符串或括号没有闭合`);
  result.push(raw.slice(start));
  return result;
}

const PATCH_ARRAY_KEYS = [
  "include_globs",
  "exclude_globs",
  "pinned_files",
  "exported_api_globs",
] as const;

/**
 * 把一组人工决定变成最小补丁：目标域获得精确 pin，旧域移除同一 pin。
 * 不动 include/exclude glob，也不重排无关域；pinned_files 的 P0 优先级负责覆盖旧 glob。
 *
 * 产出的是**显式替换**补丁（不带 `mode`）：摘除与合并都在这里按原文算好，落盘时逐字段覆盖。
 * 只想描述“这批文件改派到哪”时可以用 `mode: "incremental"`，由 [`patchArchSpec`] 负责合并。
 */
export function createArchPatchPlan(spec: ArchSpecJson, assignments: readonly DomainAssignment[]): ArchPatchPlan {
  const byFile = new Map<string, DomainAssignment>();
  for (const assignment of assignments) {
    const file = assignment.file.replace(/\\/g, "/").replace(/^\.\//, "");
    const target = assignment.target.trim();
    if (!file || !target) throw new Error("人工改派必须同时提供 file 与 target");
    byFile.set(file, { ...assignment, file, target });
  }
  const patches = new Map<string, ArchDomainPatch>();
  const patchFor = (id: string): ArchDomainPatch => {
    const existing = patches.get(id);
    if (existing) return existing;
    const created: ArchDomainPatch = { id };
    patches.set(id, created);
    return created;
  };
  for (const domain of spec.domains) {
    const removed = [...byFile.keys()].filter((file) => domain.pinned_files.includes(file));
    if (removed.length > 0) {
      patchFor(domain.id).pinned_files = domain.pinned_files.filter((file) => !byFile.has(file));
    }
  }
  for (const assignment of byFile.values()) {
    const current = spec.domains.find((domain) => domain.id === assignment.target);
    const patch = patchFor(assignment.target);
    const basePins = patch.pinned_files ?? current?.pinned_files ?? [];
    if (!basePins.includes(assignment.file)) patch.pinned_files = [...basePins, assignment.file].sort();
    patch.locked = assignment.locked ?? true;
    if (!current) {
      patch.label = dockLabel(assignment.target);
      patch.kind = assignment.target === "shared_kernel" || assignment.target === "infra" ? "open" : "closed";
      patch.include_globs = [];
      patch.exclude_globs = [];
      patch.exported_api_globs = [];
    }
  }
  return { domains: [...patches.values()].sort((left, right) => left.id.localeCompare(right.id)) };
}

function dockLabel(id: string): string {
  if (id === "shared_kernel") return "SharedKernel";
  if (id === "shared_contract") return "SharedContract";
  if (id === "infra") return "Infra";
  if (id === "unassigned") return "Unassigned";
  return id;
}

/**
 * 应用局部补丁并返回完整 TOML、可校验 ArchSpec 与 Unified Diff。
 *
 * `mode: "incremental"` 的补丁会先展开成等价的替换补丁（合并目标域历史 pin、从其它域摘除
 * 被改派文件），再走文本保真路径；缺省 `replace` 与旧补丁完全一致。
 */
export function patchArchSpec(currentToml: string, plan: ArchPatchPlan): ArchSpecPatchResult {
  let next = currentToml.replace(/\r\n/g, "\n");
  // 先 parse 原文件，避免在坏配置上产生貌似成功的补丁。
  const current = parseArchSpec(next);
  const resolved = plan.mode === "incremental" ? resolveIncrementalPlan(current, plan) : plan;
  for (const patch of [...resolved.domains].sort((left, right) => left.id.localeCompare(right.id))) {
    next = patchDomain(next, patch);
  }
  const spec = parseArchSpec(next);
  return { next_toml: next, diff: unifiedDiff(currentToml, next), spec };
}

/** pin 的比较口径：统一 `\` → `/`，与 Rust `ArchDomain::pins` 一致。 */
function pinKey(file: string): string {
  return file.replace(/\\/g, "/");
}

/** 去重（按归一化路径保留首个拼写）后按文本稳定排序。 */
function uniqueSortedPins(files: readonly string[]): string[] {
  const seen = new Map<string, string>();
  for (const file of files) {
    const key = pinKey(file);
    if (!seen.has(key)) seen.set(key, file);
  }
  return [...seen.values()].sort((left, right) => (left < right ? -1 : left > right ? 1 : 0));
}

/**
 * 把增量补丁展开成等价的替换补丁。
 *
 * 语义与 Rust `preview_arch_patch` 的 incremental 分支逐一对应：目标域 = 历史 pin 减去被改派
 * 文件后并上本次新增 pin（去重 + 稳定排序）；其它域 = 历史 pin 减去被改派文件（保持原顺序，
 * 未受影响的域不写补丁，文本 diff 收敛到真正变化的域）。
 */
function resolveIncrementalPlan(spec: ArchSpecJson, plan: ArchPatchPlan): ArchPatchPlan {
  const moved = new Set<string>();
  for (const patch of plan.domains) {
    for (const file of patch.pinned_files ?? []) moved.add(pinKey(file));
  }
  if (moved.size === 0) return { domains: plan.domains };
  const patched = new Set(plan.domains.map((patch) => patch.id));
  const resolved: ArchDomainPatch[] = [];
  for (const patch of plan.domains) {
    const domain = spec.domains.find((candidate) => candidate.id === patch.id);
    const kept = (domain?.pinned_files ?? []).filter((file) => !moved.has(pinKey(file)));
    const removedAny = kept.length !== (domain?.pinned_files.length ?? 0);
    if (patch.pinned_files === undefined) {
      resolved.push(removedAny ? { ...patch, pinned_files: kept } : patch);
      continue;
    }
    resolved.push({ ...patch, pinned_files: uniqueSortedPins([...kept, ...patch.pinned_files]) });
  }
  for (const domain of spec.domains) {
    if (patched.has(domain.id)) continue;
    const kept = domain.pinned_files.filter((file) => !moved.has(pinKey(file)));
    if (kept.length === domain.pinned_files.length) continue;
    resolved.push({ id: domain.id, pinned_files: kept });
  }
  return { domains: resolved };
}

function patchDomain(text: string, patch: ArchDomainPatch): string {
  if (!/^[A-Za-z0-9_-]+$/.test(patch.id)) throw new Error(`非法域 id：${patch.id}`);
  const lines = text.split("\n");
  const header = `[domains.${patch.id}]`;
  const start = lines.findIndex((line) => stripComment(line).trim() === header);
  if (start < 0) return appendDomain(text, patch);
  let end = lines.length;
  for (let index = start + 1; index < lines.length; index += 1) {
    const trimmed = stripComment(lines[index]!).trim();
    if (trimmed.startsWith("[")) { end = index; break; }
  }
  let body = lines.slice(start + 1, end);
  const values: [string, string | boolean | string[]][] = [];
  if (patch.label !== undefined) values.push(["label", patch.label]);
  if (patch.kind !== undefined) values.push(["kind", patch.kind]);
  if (patch.locked !== undefined) values.push(["locked", patch.locked]);
  for (const key of PATCH_ARRAY_KEYS) {
    const value = patch[key];
    if (value !== undefined) values.push([key, value]);
  }
  for (const [key, value] of values) body = replaceDomainValue(body, key, value);
  return [...lines.slice(0, start + 1), ...body, ...lines.slice(end)].join("\n");
}

function replaceDomainValue(body: string[], key: string, value: string | boolean | string[]): string[] {
  const result = [...body];
  let start = -1;
  let eq = -1;
  for (let index = 0; index < result.length; index += 1) {
    const clean = stripComment(result[index]!);
    const candidateEq = indexOfUnquoted(clean, "=");
    if (candidateEq >= 0 && clean.slice(0, candidateEq).trim() === key) {
      start = index;
      eq = candidateEq;
      break;
    }
  }
  const serialized = serializeValue(value);
  if (start < 0) {
    // 新键放在当前域已有键之后、尾部空行之前，绝不移动旧键。
    let insertion = result.length;
    while (insertion > 0 && result[insertion - 1]!.trim() === "") insertion -= 1;
    result.splice(insertion, 0, `${key} = ${serialized}`);
    return result;
  }
  let end = start;
  let raw = result[start]!.slice(eq + 1);
  while (needsMore(stripComment(raw)) && end + 1 < result.length) {
    end += 1;
    raw += `\n${result[end]!}`;
  }
  const prefix = result[start]!.slice(0, eq + 1);
  const trailing = trailingComment(result[end]!);
  const rescued = rescuedComments(result.slice(start, end + 1));
  const replacement = formatReplacement(prefix, serialized, trailing, rescued, Array.isArray(value) && end > start);
  result.splice(start, end - start + 1, ...replacement);
  return result;
}

function trailingComment(line: string): string {
  let quoted = false;
  for (let index = 0; index < line.length; index += 1) {
    const ch = line[index]!;
    if (ch === "\\") { index += 1; continue; }
    if (ch === "\"") quoted = !quoted;
    if (ch === "#" && !quoted) return line.slice(index).trim();
  }
  return "";
}

function rescuedComments(lines: string[]): string[] {
  const comments: string[] = [];
  for (const [index, line] of lines.entries()) {
    const comment = trailingComment(line);
    // 首行 key 的行内注释由 trailing 保留；其它行内/整行注释搬到新数组开头。
    if (comment && (index > 0 || line.trim().startsWith("#"))) comments.push(comment);
  }
  return [...new Set(comments)];
}

function formatReplacement(
  prefix: string,
  serialized: string,
  trailing: string,
  rescued: string[],
  wasMultiline: boolean,
): string[] {
  const commentSuffix = trailing ? ` ${trailing}` : "";
  if (!wasMultiline && rescued.length === 0 && serialized.length <= 100) {
    return [`${prefix} ${serialized}${commentSuffix}`];
  }
  if (!serialized.startsWith("[")) return [`${prefix} ${serialized}${commentSuffix}`, ...rescued];
  const indent = prefix.match(/^\s*/)?.[0] ?? "";
  const items = parseArrayItems(serialized, 1);
  return [
    `${prefix} [`,
    ...rescued.map((comment) => `${indent}  ${comment}`),
    ...items.map((item) => `${indent}  ${item},`),
    `${indent}]${commentSuffix}`,
  ];
}

function appendDomain(text: string, patch: ArchDomainPatch): string {
  const rows = ["", `[domains.${patch.id}]`];
  const entries: [string, string | boolean | string[]][] = [
    ["label", patch.label ?? dockLabel(patch.id)],
    ["kind", patch.kind ?? "closed"],
    ["locked", patch.locked ?? true],
  ];
  for (const key of PATCH_ARRAY_KEYS) entries.push([key, patch[key] ?? []]);
  for (const [key, value] of entries) rows.push(`${key} = ${serializeValue(value)}`);
  rows.push("anchors = { tables = [], route_prefixes = [], topics = [] }");
  rows.push("allowed_dependencies = []");
  return `${text.replace(/\s*$/, "")}\n${rows.join("\n")}\n`;
}

function serializeValue(value: string | boolean | string[]): string {
  if (typeof value === "string") return JSON.stringify(value);
  if (typeof value === "boolean") return String(value);
  return `[${value.map((item) => JSON.stringify(item)).join(", ")}]`;
}

/** 生成离线无原始 TOML 时的诚实基线；有原文时应始终走 patchArchSpec 保真路径。 */
export function stringifyArchSpec(spec: ArchSpecJson): string {
  const rows = [
    "version = 2",
    `mode = ${JSON.stringify(spec.mode)}`,
    "",
    "[discovery]",
    ...Object.entries(spec.discovery).map(([key, value]) => `${key} = ${value}`),
  ];
  for (const domain of spec.domains) {
    rows.push("", `[domains.${domain.id}]`);
    rows.push(`label = ${JSON.stringify(domain.label)}`);
    if (domain.parent?.trim()) rows.push(`parent = ${JSON.stringify(domain.parent.trim())}`);
    rows.push(`kind = ${JSON.stringify(domain.kind)}`);
    rows.push(`locked = ${domain.locked}`);
    for (const key of PATCH_ARRAY_KEYS) rows.push(`${key} = ${serializeValue(domain[key])}`);
    rows.push(`anchors = { tables = ${serializeValue(domain.anchors.tables)}, route_prefixes = ${serializeValue(domain.anchors.route_prefixes)}, topics = ${serializeValue(domain.anchors.topics)} }`);
    const dependencies = domain.allowed_dependencies.map((dependency) => dependency.relations.length === 0
      ? JSON.stringify(dependency.target)
      : `{ target = ${JSON.stringify(dependency.target)}, relations = ${serializeValue(dependency.relations)} }`);
    rows.push(`allowed_dependencies = [${dependencies.join(", ")}]`);
  }
  for (const rule of spec.forbid) {
    rows.push("", "[[forbid]]", `from = ${JSON.stringify(rule.from)}`, `to = ${JSON.stringify(rule.to)}`);
    rows.push(`relations = ${serializeValue(rule.relations)}`);
    if (rule.reason) rows.push(`reason = ${JSON.stringify(rule.reason)}`);
  }
  return `${rows.join("\n")}\n`;
}

type DiffOperation = { kind: " " | "-" | "+"; text: string };

/** 无依赖 Myers 行差分 + 3 行上下文 Unified Diff。 */
export function unifiedDiff(before: string, after: string, path = "karta.arch.toml"): string {
  if (before === after) return "";
  const oldLines = before.replace(/\r\n/g, "\n").split("\n");
  const newLines = after.replace(/\r\n/g, "\n").split("\n");
  const operations = diffOperations(oldLines, newLines);
  const changed = operations.map((op, index) => op.kind === " " ? -1 : index).filter((index) => index >= 0);
  if (changed.length === 0) return "";
  const ranges: [number, number][] = [];
  let start = Math.max(0, changed[0]! - 3);
  let end = Math.min(operations.length, changed[0]! + 4);
  for (const index of changed.slice(1)) {
    const nextStart = Math.max(0, index - 3);
    const nextEnd = Math.min(operations.length, index + 4);
    if (nextStart <= end) end = Math.max(end, nextEnd);
    else {
      ranges.push([start, end]);
      start = nextStart;
      end = nextEnd;
    }
  }
  ranges.push([start, end]);
  const output = [`--- a/${path}`, `+++ b/${path}`];
  for (const [rangeStart, rangeEnd] of ranges) {
    const beforeRange = operations.slice(0, rangeStart);
    const oldStart = beforeRange.filter((op) => op.kind !== "+").length + 1;
    const newStart = beforeRange.filter((op) => op.kind !== "-").length + 1;
    const hunk = operations.slice(rangeStart, rangeEnd);
    const oldCount = hunk.filter((op) => op.kind !== "+").length;
    const newCount = hunk.filter((op) => op.kind !== "-").length;
    output.push(`@@ -${oldStart},${oldCount} +${newStart},${newCount} @@`);
    for (const op of hunk) output.push(`${op.kind}${op.text}`);
  }
  return `${output.join("\n")}\n`;
}

function diffOperations(oldLines: string[], newLines: string[]): DiffOperation[] {
  const n = oldLines.length;
  const m = newLines.length;
  const max = n + m;
  const offset = max + 1;
  let vector = new Array<number>(2 * max + 3).fill(0);
  const trace: number[][] = [];
  let found = -1;
  outer: for (let depth = 0; depth <= max; depth += 1) {
    for (let diagonal = -depth; diagonal <= depth; diagonal += 2) {
      const index = offset + diagonal;
      let x = diagonal === -depth || (diagonal !== depth && vector[index - 1]! < vector[index + 1]!)
        ? vector[index + 1]!
        : vector[index - 1]! + 1;
      let y = x - diagonal;
      while (x < n && y < m && oldLines[x] === newLines[y]) { x += 1; y += 1; }
      vector[index] = x;
      if (x >= n && y >= m) { found = depth; trace.push([...vector]); break outer; }
    }
    trace.push([...vector]);
  }
  if (found < 0) throw new Error("Unified Diff 无法收敛");
  const reversed: DiffOperation[] = [];
  let x = n;
  let y = m;
  for (let depth = found; depth > 0; depth -= 1) {
    vector = trace[depth - 1]!;
    const diagonal = x - y;
    const index = offset + diagonal;
    const previousDiagonal = diagonal === -depth || (diagonal !== depth && vector[index - 1]! < vector[index + 1]!)
      ? diagonal + 1
      : diagonal - 1;
    const previousX = vector[offset + previousDiagonal]!;
    const previousY = previousX - previousDiagonal;
    while (x > previousX && y > previousY) {
      reversed.push({ kind: " ", text: oldLines[x - 1]! });
      x -= 1;
      y -= 1;
    }
    if (x === previousX) reversed.push({ kind: "+", text: newLines[previousY]! });
    else reversed.push({ kind: "-", text: oldLines[previousX]! });
    x = previousX;
    y = previousY;
  }
  while (x > 0 && y > 0) {
    reversed.push({ kind: " ", text: oldLines[x - 1]! });
    x -= 1;
    y -= 1;
  }
  return reversed.reverse();
}
