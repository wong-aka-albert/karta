/**
 * 数据模型 v2 前端切片与配方写入辅助。
 *
 * 搜索/风险芯片同时作用于左栏目录与 L1 全景，不强制跳层；进入 L3 由点击表目录或卡片决定。
 * 所有表格、列、关系均来自 core 投影，本模块只做确定性子集筛选和计数重算。
 */

import type { ViewFilters } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  DATA_DEFAULTS,
  inspectorFromDataParty,
  inspectorFromTable,
} from "../../shared/dataModelShared";

export {
  dataSliceFilters,
  findDataTable,
  isExplicitRelation,
  isSameDataTable,
  mergedTableParties,
  relatedDataSlice,
  sliceDataModelView,
  tableColumns,
  tableRelationEdges,
  visibleDataTables,
} from "../../shared/dataModelShared";
export type { DataModelSliceFilters, MergedTableParty, TableRelationEdge } from "../../shared/dataModelShared";

export function recipeWithDataSearch(recipe: ViewRecipe, search: string): ViewRecipe {
  return { ...recipe, dataSearch: search };
}

/** 风险互斥：开启多域共写时关闭隐式表。 */
export function recipeWithDataSharedWrites(recipe: ViewRecipe, enabled: boolean): ViewRecipe {
  return {
    ...recipe,
    dataSharedWritesOnly: enabled,
    ...(enabled ? { dataImplicitOnly: false } : {}),
  };
}

/** 风险互斥：开启隐式表时关闭多域共写。 */
export function recipeWithDataImplicitOnly(recipe: ViewRecipe, enabled: boolean): ViewRecipe {
  return {
    ...recipe,
    dataImplicitOnly: enabled,
    ...(enabled ? { dataSharedWritesOnly: false } : {}),
  };
}

/** 点击任意表直接进 L3。 */
export function recipeWithDataFocusTable(recipe: ViewRecipe, tableId: string | null): ViewRecipe {
  return {
    ...recipe,
    dataDisplay: tableId ? "table" : "overview",
    dataFocusTable: tableId,
  };
}

export function recipeWithDataDisplay(recipe: ViewRecipe, display: ViewRecipe["dataDisplay"]): ViewRecipe {
  return {
    ...recipe,
    dataDisplay: display,
    ...(display === "overview" ? { dataFocusTable: null } : {}),
  };
}

/** 返回数据全景：清空焦点，保留搜索/风险芯片与 L1 画布形态。 */
export function backToDataOverview(recipe: ViewRecipe): ViewRecipe {
  return { ...recipe, dataDisplay: "overview", dataFocusTable: null };
}

/** 清空目录搜索与风险芯片（不改变画布形态、解析开关）。 */
export function resetDataModelFilters(recipe: ViewRecipe): ViewRecipe {
  return {
    ...recipe,
    dataSearch: "",
    dataImplicitOnly: false,
    dataSharedWritesOnly: false,
    dataScope: null,
  };
}

/** 解析选项 dirty 只看两个解析开关；搜索/风险芯片/焦点/画布形态都不算抽屉改动。 */
export function dataParseOptionsDirty(
  recipe: Pick<ViewRecipe, "dataHideTests"> & Partial<Pick<ViewRecipe, "dataSearch" | "dataImplicitOnly">>,
  filters: Pick<ViewFilters, "extracted_only">,
): boolean {
  return recipe.dataHideTests !== DATA_DEFAULTS.dataHideTests || filters.extracted_only;
}

export function resetDataParseOptions(
  recipe: ViewRecipe,
  filters: ViewFilters,
): { recipe: ViewRecipe; filters: ViewFilters } {
  return {
    recipe: { ...recipe, dataHideTests: DATA_DEFAULTS.dataHideTests },
    filters: { ...filters, extracted_only: false },
  };
}

export { inspectorFromDataParty, inspectorFromTable };
