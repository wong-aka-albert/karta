import { ALL_RELATIONS, FLOW_LEVELS, defaultRecipe, isFlowSignal, normalizeRecipe, type FlowLevel, type ViewRecipe } from "./recipe";
import type { Relation } from "../api/types";
import { isViewKind } from "./navCategories";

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

function choiceValue<T extends string>(value: string | null, choices: readonly T[], fallback: T): T {
  return value !== null && choices.includes(value as T) ? value as T : fallback;
}

/** 3 组 8 视图的紧凑 URL；旧 `contracts/events/flow_mode` 与旧深链碎片参数不再写出。 */
export function serializeRecipe(recipe: ViewRecipe): string {
  const normalized = normalizeRecipe(recipe);
  const params = new URLSearchParams();
  params.set("v", normalized.view);
  if (normalized.focus) params.set("focus", normalized.focus);
  if (normalized.from) params.set("from", normalized.from);
  if (normalized.to) params.set("to", normalized.to);
  params.set("explore_mode", normalized.exploreMode);
  params.set("in", String(normalized.hopsIn));
  params.set("out", String(normalized.hopsOut));
  if (normalized.pathDepth > 0) params.set("depth", String(normalized.pathDepth));
  params.set("expanded", [...normalized.expanded].sort().join(","));
  if (normalized.archScope) params.set("arch_scope", normalized.archScope);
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
  params.set("flow_level", normalized.flowLevel);
  if (normalized.flowGroup) params.set("flow_group", normalized.flowGroup);
  if (normalized.flowTopic) params.set("flow_topic", normalized.flowTopic);
  params.set("flow_group_by", normalized.flowGroupBy);
  if (normalized.flowSignal) params.set("flow_signal", normalized.flowSignal);
  params.set("flow_depth", String(normalized.flowDepth));
  params.set("max_nodes", String(normalized.flowNodes));
  params.set("flow_hide_tests", normalized.flowHideTests ? "1" : "0");
  params.set("include_callers", normalized.flowIncludeCallers ? "1" : "0");
  params.set("show_pure", normalized.flowShowPure ? "1" : "0");
  params.set("data_display", normalized.dataDisplay);
  if (normalized.dataFocusTable) params.set("data_focus_table", normalized.dataFocusTable);
  if (normalized.dataSearch) params.set("data_query", normalized.dataSearch);
  if (normalized.dataScope) params.set("data_scope", normalized.dataScope);
  params.set("shared_writes_only", normalized.dataSharedWritesOnly ? "1" : "0");
  if (normalized.dataImplicitOnly) params.set("data_implicit", "1");
  params.set("data_limit", String(normalized.dataLimit));
  params.set("data_hide_tests", normalized.dataHideTests ? "1" : "0");
  params.set("treemap_mode", normalized.treemapMode);
  params.set("domain_show_rules", normalized.domainShowRules ? "1" : "0");
  params.set("domain_show_dock", normalized.domainShowDock ? "1" : "0");
  params.set("domain_violations_only", normalized.domainViolationsOnly ? "1" : "0");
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
  const legacyView = requestedView === "contracts" || requestedView === "events";
  const view = legacyView ? "flow" : isViewKind(requestedView) ? requestedView : defaults.view;
  const relations = params.has("relations")
    ? (params.get("relations") ?? "").split(",").filter((value): value is Relation => ALL_RELATIONS.includes(value as Relation))
    : defaults.filters.relations;
  return normalizeRecipe({
    ...defaults,
    view,
    focus: params.get("focus") || null,
    from: params.get("from") || null,
    to: params.get("to") || null,
    expanded: (params.get("expanded") ?? "").split(",").filter(Boolean),
    archScope: params.get("arch_scope") || null,
    archInlineSamples: boolValue(params.get("inline_samples"), defaults.archInlineSamples),
    dsmGranularity: choiceValue(
      params.get("dsm_granularity"),
      ["group", "package", "directory", "file"] as const,
      defaults.dsmGranularity,
    ),
    dsmSequencing: choiceValue(
      params.get("dsm_sequencing"),
      ["component_partition", "aeap_banding", "alap_banding"] as const,
      defaults.dsmSequencing,
    ),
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
    exploreMode: params.get("explore_mode") === "path" ? "path" : defaults.exploreMode,
    hopsIn: numberValue(params.get("in"), defaults.hopsIn),
    hopsOut: numberValue(params.get("out"), defaults.hopsOut),
    pathDepth: numberValue(params.get("depth"), defaults.pathDepth),
    flowLevel: legacyView
      ? "overview"
      : choiceValue(params.get("flow_level"), FLOW_LEVELS, defaults.flowLevel as FlowLevel),
    flowGroup: params.get("flow_group") || null,
    flowTopic: params.get("flow_topic") || null,
    flowGroupBy: choiceValue(
      params.get("flow_group_by"),
      ["domain", "route_file", "path", "table"] as const,
      defaults.flowGroupBy,
    ),
    flowSignal: isFlowSignal(params.get("flow_signal")) ? params.get("flow_signal") as ViewRecipe["flowSignal"] : null,
    flowDepth: numberValue(params.get("flow_depth"), defaults.flowDepth),
    flowNodes: numberValue(params.get("max_nodes"), defaults.flowNodes),
    flowHideTests: boolValue(params.get("flow_hide_tests"), defaults.flowHideTests),
    flowIncludeCallers: boolValue(params.get("include_callers"), defaults.flowIncludeCallers),
    flowShowPure: boolValue(params.get("show_pure"), defaults.flowShowPure),
    dataDisplay: choiceValue(params.get("data_display"), ["overview", "table"] as const, defaults.dataDisplay),
    dataFocusTable: params.get("data_focus_table") || null,
    dataSearch: params.get("data_query") ?? defaults.dataSearch,
    dataScope: params.get("data_scope") || null,
    dataSharedWritesOnly: boolValue(params.get("shared_writes_only"), defaults.dataSharedWritesOnly),
    dataImplicitOnly: boolValue(params.get("data_implicit"), defaults.dataImplicitOnly),
    dataLimit: numberValue(params.get("data_limit"), defaults.dataLimit),
    dataHideTests: boolValue(params.get("data_hide_tests"), defaults.dataHideTests),
    treemapMode: params.get("treemap_mode") === "logical" ? "logical" : defaults.treemapMode,
    domainShowRules: boolValue(params.get("domain_show_rules"), defaults.domainShowRules),
    domainShowDock: boolValue(params.get("domain_show_dock"), defaults.domainShowDock),
    domainViolationsOnly: boolValue(params.get("domain_violations_only"), defaults.domainViolationsOnly),
    alignmentWeight: params.get("alignment_weight") === "loc" ? "loc" : "file_count",
    alignmentOnlyMisplaced: boolValue(params.get("alignment_only_misplaced"), defaults.alignmentOnlyMisplaced),
    alignmentSelected: params.get("alignment_selected") || null,
    treemapArea: choiceValue(params.get("treemap_area"), TREEMAP_METRICS, defaults.treemapArea),
    treemapTint: choiceValue(params.get("treemap_tint"), TREEMAP_TINTS, defaults.treemapTint),
    treemapColorMetric: choiceValue(params.get("treemap_color_metric"), TREEMAP_METRICS, defaults.treemapColorMetric),
    pathCallsOnly: boolValue(params.get("path_calls_only"), defaults.pathCallsOnly),
  });
}
