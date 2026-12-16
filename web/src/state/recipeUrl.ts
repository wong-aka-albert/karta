import { ALL_RELATIONS, defaultRecipe, isFlowRenderMode, normalizeRecipe, type ViewRecipe } from "./recipe";
import type {
  ContractHealth,
  ContractProtocol,
  EventBroker,
  EventChannelHealth,
  Relation,
} from "../api/types";
import { isViewKind } from "./navCategories";

const CONTRACT_PROTOCOLS: readonly ContractProtocol[] = ["http", "rpc", "mcp"];
const CONTRACT_HEALTH: readonly ContractHealth[] = ["connected", "dangling_client", "orphan_server"];
const EVENT_BROKERS: readonly EventBroker[] = ["kafka", "amqp", "nats", "redis", "bus"];
const EVENT_HEALTH: readonly EventChannelHealth[] = ["connected", "unconsumed", "orphan_consumer"];
const TREEMAP_METRICS: readonly ViewRecipe["treemapArea"][] = [
  "loc",
  "symbol_count",
  "cross_coupling",
  "unresolved_count",
  "isolated_symbol_count",
  "revision_count",
];
const TREEMAP_TINTS: readonly ViewRecipe["treemapTint"][] = [
  "auto",
  "domain",
  "confidence",
  "entropy",
  "churn",
  "leak",
  "metric",
];

function listValue<T extends string>(raw: string | null, allowed: readonly T[]): T[] {
  if (raw === null) return [];
  return raw
    .split(",")
    .map((value) => value.trim())
    .filter((value): value is T => (allowed as readonly string[]).includes(value));
}

function boolValue(value: string | null, fallback: boolean): boolean {
  if (value === "1" || value === "true") return true;
  if (value === "0" || value === "false") return false;
  return fallback;
}

function numberValue(value: string | null, fallback: number): number {
  if (value === null) return fallback;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

/** `flow_mode` 只认四种合法形态；旧 `timeline`/`topology` 与脏值一律回落到默认值。 */
function normalizeFlowMode(value: string | null, fallback: ViewRecipe["flowMode"]): ViewRecipe["flowMode"] {
  if (!isFlowRenderMode(value)) return fallback;
  return value;
}

export function serializeRecipe(recipe: ViewRecipe): string {
  const normalized = normalizeRecipe(recipe);
  const params = new URLSearchParams();
  params.set("v", normalized.view);
  if (normalized.focus) params.set("focus", normalized.focus);
  if (normalized.from) params.set("from", normalized.from);
  if (normalized.to) params.set("to", normalized.to);
  params.set("in", String(normalized.hopsIn));
  params.set("out", String(normalized.hopsOut));
  params.set("depth", String(normalized.pathDepth));
  params.set("expanded", [...normalized.expanded].sort().join(","));
  if (normalized.archScope) params.set("arch_scope", normalized.archScope);
  // 分层架构只绑定物理工程结构，不再序列化包含树参数。
  params.set("inline_samples", normalized.archInlineSamples ? "1" : "0");
  params.set("dsm_granularity", normalized.dsmGranularity);
  params.set("dsm_sequencing", normalized.dsmSequencing);
  params.set("dsm_indirect", normalized.dsmIndirect ? "1" : "0");
  if (normalized.dsmScope) params.set("dsm_scope", normalized.dsmScope);
  params.set("dsm_limit", String(normalized.dsmLimit));
  params.set("hide_tests", normalized.filters.hide_tests ? "1" : "0");
  params.set("extracted", normalized.filters.extracted_only ? "1" : "0");
  params.set("relations", [...new Set(normalized.filters.relations)].sort().join(","));
  params.set("reduce", normalized.reduce ? "1" : "0");
  params.set("expand_cross", normalized.expandCross ? "1" : "0");
  params.set("type", normalized.typeOnly ? "1" : "0");
  params.set("audit", normalized.audit ? "1" : "0");
  params.set("impact", normalized.impact ? "1" : "0");
  params.set("flow_depth", String(normalized.flowDepth));
  params.set("max_nodes", String(normalized.flowNodes));
  params.set("flow_hide_tests", normalized.flowHideTests ? "1" : "0");
  params.set("include_callers", normalized.flowIncludeCallers ? "1" : "0");
  params.set("show_pure", normalized.flowShowPure ? "1" : "0");
  params.set("flow_mode", normalized.flowMode);
  if (normalized.domainScope) params.set("domain_scope", normalized.domainScope);
  params.set("domain_limit", String(normalized.domainLimit));
  params.set("domain_hide_tests", normalized.domainHideTests ? "1" : "0");
  params.set("hide_isolated", normalized.hideIsolated ? "1" : "0");
  params.set("hide_scaffolding", normalized.hideScaffolding ? "1" : "0");
  params.set("signature_refs", normalized.includeSignatureRefs ? "1" : "0");
  params.set("protocols", normalized.contractProtocols.join(","));
  params.set("health", normalized.contractHealth.join(","));
  if (normalized.contractScope) params.set("contract_scope", normalized.contractScope);
  if (normalized.contractPathPrefix) params.set("contract_path_prefix", normalized.contractPathPrefix);
  params.set("contract_limit", String(normalized.contractLimit));
  params.set("contract_hide_tests", normalized.contractHideTests ? "1" : "0");
  params.set("data_mode", normalized.dataMode);
  if (normalized.dataFocusTable) params.set("data_focus_table", normalized.dataFocusTable);
  if (normalized.dataScope) params.set("data_scope", normalized.dataScope);
  params.set("shared_writes_only", normalized.dataSharedWritesOnly ? "1" : "0");
  params.set("erd_hops", String(normalized.dataErdHops));
  params.set("data_limit", String(normalized.dataLimit));
  params.set("data_hide_tests", normalized.dataHideTests ? "1" : "0");
  params.set("treemap_mode", normalized.treemapMode);
  params.set("reflexion_mode", normalized.reflexionMode);
  params.set("cluster_resolution", String(normalized.clusterResolution));
  params.set("cluster_hide_isolated", normalized.clusterHideIsolated ? "1" : "0");
  params.set("cluster_min_size", String(normalized.clusterMinSize));
  params.set("reflexion_violations", normalized.reflexionViolationsOnly ? "1" : "0");
  if (normalized.reflexionScope) params.set("reflexion_scope", normalized.reflexionScope);
  params.set("event_brokers", normalized.eventsBrokers.join(","));
  params.set("event_health", normalized.eventsHealth.join(","));
  if (normalized.eventsScope) params.set("event_scope", normalized.eventsScope);
  if (normalized.eventsTopicPrefix) params.set("event_topic_prefix", normalized.eventsTopicPrefix);
  params.set("event_limit", String(normalized.eventsLimit));
  params.set("event_hide_tests", normalized.eventsHideTests ? "1" : "0");
  params.set("domain_show_rules", normalized.domainShowRules ? "1" : "0");
  params.set("domain_show_dock", normalized.domainShowDock ? "1" : "0");
  params.set("alignment_weight", normalized.alignmentWeight);
  params.set("alignment_only_misplaced", normalized.alignmentOnlyMisplaced ? "1" : "0");
  if (normalized.alignmentSelected) params.set("alignment_selected", normalized.alignmentSelected);
  params.set("treemap_area", normalized.treemapArea);
  params.set("treemap_tint", normalized.treemapTint);
  params.set("treemap_color_metric", normalized.treemapColorMetric);
  params.set("path_calls_only", normalized.pathCallsOnly ? "1" : "0");
  return params.toString();
}

export function parseRecipe(hash: string): ViewRecipe {
  const defaults = defaultRecipe();
  const raw = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!raw) return defaults;
  const params = new URLSearchParams(raw);
  const requestedView = params.get("v");
  const relations = params.has("relations")
    ? (params.get("relations") ?? "").split(",").filter((value): value is Relation => ALL_RELATIONS.includes(value as Relation))
    : defaults.filters.relations;
  return normalizeRecipe({
    view: isViewKind(requestedView) ? requestedView : defaults.view,
    focus: params.get("focus") || null,
    from: params.get("from") || null,
    to: params.get("to") || null,
    expanded: (params.get("expanded") ?? "").split(",").filter(Boolean),
    archScope: params.get("arch_scope") || null,
    archInlineSamples: boolValue(params.get("inline_samples"), defaults.archInlineSamples),
    dsmGranularity:
      params.get("dsm_granularity") === "package"
        ? "package"
        : params.get("dsm_granularity") === "directory"
          ? "directory"
          : params.get("dsm_granularity") === "file"
            ? "file"
            : "group",
    dsmSequencing:
      params.get("dsm_sequencing") === "aeap_banding"
        ? "aeap_banding"
        : params.get("dsm_sequencing") === "alap_banding"
          ? "alap_banding"
          : "component_partition",
    dsmIndirect: boolValue(params.get("dsm_indirect"), defaults.dsmIndirect),
    dsmScope: params.get("dsm_scope") || null,
    dsmLimit: numberValue(params.get("dsm_limit"), defaults.dsmLimit),
    filters: {
      hide_tests: boolValue(params.get("hide_tests"), defaults.filters.hide_tests),
      extracted_only: boolValue(params.get("extracted"), defaults.filters.extracted_only),
      relations,
    },
    reduce: boolValue(params.get("reduce"), defaults.reduce),
    expandCross: boolValue(params.get("expand_cross"), defaults.expandCross),
    typeOnly: boolValue(params.get("type"), defaults.typeOnly),
    audit: boolValue(params.get("audit"), defaults.audit),
    impact: boolValue(params.get("impact"), defaults.impact),
    hopsIn: numberValue(params.get("in"), defaults.hopsIn),
    hopsOut: numberValue(params.get("out"), defaults.hopsOut),
    pathDepth: numberValue(params.get("depth"), defaults.pathDepth),
    flowDepth: numberValue(params.get("flow_depth"), defaults.flowDepth),
    flowNodes: numberValue(params.get("max_nodes"), defaults.flowNodes),
    flowHideTests: boolValue(params.get("flow_hide_tests"), defaults.flowHideTests),
    flowIncludeCallers: boolValue(params.get("include_callers"), defaults.flowIncludeCallers),
    flowShowPure: boolValue(params.get("show_pure"), defaults.flowShowPure),
    // 旧 `timeline`/`topology` 不再是合法取值：一律回落到默认 `swimlane`。
    flowMode: normalizeFlowMode(params.get("flow_mode"), defaults.flowMode),
    domainScope: params.get("domain_scope") || null,
    domainLimit: numberValue(params.get("domain_limit"), defaults.domainLimit),
    domainHideTests: boolValue(params.get("domain_hide_tests"), defaults.domainHideTests),
    hideIsolated: boolValue(params.get("hide_isolated"), defaults.hideIsolated),
    hideScaffolding: boolValue(params.get("hide_scaffolding"), defaults.hideScaffolding),
    includeSignatureRefs: boolValue(params.get("signature_refs"), defaults.includeSignatureRefs),
    contractProtocols: params.has("protocols")
      ? listValue(params.get("protocols"), CONTRACT_PROTOCOLS)
      : [...defaults.contractProtocols],
    contractHealth: params.has("health")
      ? listValue(params.get("health"), CONTRACT_HEALTH)
      : [...defaults.contractHealth],
    contractScope: params.get("contract_scope") || null,
    contractPathPrefix: params.get("contract_path_prefix") || null,
    contractLimit: numberValue(params.get("contract_limit"), defaults.contractLimit),
    contractHideTests: boolValue(params.get("contract_hide_tests"), defaults.contractHideTests),
    dataMode: params.get("data_mode") === "erd" ? "erd" : defaults.dataMode,
    dataFocusTable: params.get("data_focus_table") || null,
    dataScope: params.get("data_scope") || null,
    dataSharedWritesOnly: boolValue(params.get("shared_writes_only"), defaults.dataSharedWritesOnly),
    dataErdHops: numberValue(params.get("erd_hops"), defaults.dataErdHops),
    dataLimit: numberValue(params.get("data_limit"), defaults.dataLimit),
    dataHideTests: boolValue(params.get("data_hide_tests"), defaults.dataHideTests),
    treemapMode: params.get("treemap_mode") === "logical" ? "logical" : defaults.treemapMode,
    reflexionMode: params.get("reflexion_mode") === "reflect" ? "reflect" : defaults.reflexionMode,
    clusterResolution: numberValue(params.get("cluster_resolution"), defaults.clusterResolution),
    clusterHideIsolated: boolValue(params.get("cluster_hide_isolated"), defaults.clusterHideIsolated),
    clusterMinSize: numberValue(params.get("cluster_min_size"), defaults.clusterMinSize),
    reflexionViolationsOnly: boolValue(params.get("reflexion_violations"), defaults.reflexionViolationsOnly),
    reflexionScope: params.get("reflexion_scope") || null,
    eventsBrokers: params.has("event_brokers")
      ? listValue(params.get("event_brokers"), EVENT_BROKERS)
      : [...defaults.eventsBrokers],
    eventsHealth: params.has("event_health")
      ? listValue(params.get("event_health"), EVENT_HEALTH)
      : [...defaults.eventsHealth],
    eventsScope: params.get("event_scope") || null,
    eventsTopicPrefix: params.get("event_topic_prefix") || null,
    eventsLimit: numberValue(params.get("event_limit"), defaults.eventsLimit),
    eventsHideTests: boolValue(params.get("event_hide_tests"), defaults.eventsHideTests),
    domainShowRules: boolValue(params.get("domain_show_rules"), defaults.domainShowRules),
    domainShowDock: boolValue(params.get("domain_show_dock"), defaults.domainShowDock),
    alignmentWeight: params.get("alignment_weight") === "loc" ? "loc" : "file_count",
    alignmentOnlyMisplaced: boolValue(params.get("alignment_only_misplaced"), defaults.alignmentOnlyMisplaced),
    alignmentSelected: params.get("alignment_selected") || null,
    treemapArea: listValue(params.get("treemap_area"), TREEMAP_METRICS)[0] ?? defaults.treemapArea,
    treemapTint: listValue(params.get("treemap_tint"), TREEMAP_TINTS)[0] ?? defaults.treemapTint,
    treemapColorMetric: listValue(params.get("treemap_color_metric"), TREEMAP_METRICS)[0]
      ?? defaults.treemapColorMetric,
    pathCallsOnly: boolValue(params.get("path_calls_only"), defaults.pathCallsOnly),
  });
}
