/**
 * 「导出 ▾」的纯参数映射:ViewRecipe → core `ExportView` + 视图参数。
 *
 * 本文件包含:
 * - [`EXPORT_FORMATS`]/[`EXPORT_FORMAT_LABELS`] —菜单顺序与文案;
 * - [`exportParams`] —只带上当前视图真正会用到的参数(避免把无关筛选喂给导出器);
 * - [`markdownFence`] —生成可直接粘进设计文档的 `karta:start … end` 围栏。
 *
 * 约束:core `ExportView::as_str` 保持 11 个投影；接口契约、数据模型与异步事件是平级一等视图，直接同名导出;
 * 前端不参与布局/排序,导出内容全部来自 Bridge 返回的 DSL 文本。
 */

import type { ExportFormat, ExportParams, ExportViewKind, ViewKind } from "../api/types";
import type { ViewRecipe } from "./recipe";

export const EXPORT_FORMATS: readonly ExportFormat[] = ["mermaid", "d2", "likec4"];

export const EXPORT_FORMAT_LABELS: Record<ExportFormat, string> = {
  mermaid: "Mermaid",
  d2: "D2",
  likec4: "LikeC4",
};

/** 文件后缀:`.mmd` 是 Mermaid 的通用扩展名。 */
export const EXPORT_EXTENSIONS: Record<ExportFormat, string> = {
  mermaid: "mmd",
  d2: "d2",
  likec4: "c4",
};

/**
 * 子形态 → core `ExportView`。
 *
 * 除 Phase 2 新增的两个文件级域形态外一律同名透传；这两个形态 core 还没有专用导出器，
 * 按语义映射到同一工作台里最近的导出视图（域治理 → 模块四态反射、Alluvial → Treemap），
 * 而不是谎称导出内容就是当前像素。
 */
export function coreExportView(view: ViewKind): ExportViewKind {
  switch (view) {
    case "domain_governance":
      return "reflexion";
    case "alignment":
      return "treemap";
    default:
      return view;
  }
}

/** 平级视图与 core 同名；仅符号关系路径模式映射到 core `path`。 */
function viewOf(recipe: ViewRecipe): ExportViewKind {
  if (recipe.view === "butterfly" && recipe.exploreMode === "path") return "path";
  return coreExportView(recipe.view);
}

/** 视图参数:只取当前视图语义相关的字段。 */
export function exportParams(recipe: ViewRecipe, format: ExportFormat): ExportParams {
  const view = viewOf(recipe);
  const base: ExportParams = { view, format };
  switch (view) {
    case "flow":
      return { ...base, focus: recipe.focus, depth: recipe.flowDepth, reduce: recipe.reduce };
    case "butterfly":
      return { ...base, focus: recipe.focus, hops_in: recipe.hopsIn, hops_out: recipe.hopsOut };
    case "path":
      return { ...base, focus: recipe.from, to: recipe.to, depth: recipe.pathDepth };
    case "domain":
      // 旧版领域类型模型前端视图已下线；保留后端旧导出视图的纯透传兼容。
      return base;
    case "data_model":
      // 导出协议仍消费旧 mode 字样；v2 的 L1 全景对应全量表投影，L3 对应聚焦表。
      return { ...base, scope: recipe.dataScope, mode: recipe.dataDisplay === "table" ? "erd" : "ownership" };
    case "reflexion":
      // 业务域边界导出为模块四态规则视图；作用域沿用当前聚焦域。
      return { ...base, scope: recipe.focus };
    case "events":
      return { ...base, scope: recipe.eventsScope, topic_prefix: recipe.eventsTopicPrefix };
    case "architecture":
      return { ...base, reduce: recipe.reduce, expand: [...recipe.expanded] };
    case "contracts":
      // 契约导出不走后端作用域/分组裁剪；分组聚焦只是前端 L2 状态，也不映射成旧 scope。
      return base;
    case "dsm":
    case "treemap":
      return base;
  }
}

/** 生成 Markdown 同步围栏(与 `karta export --sync` 解析同一套属性)。 */
export function markdownFence(
  recipe: ViewRecipe,
  format: ExportFormat,
  content: string,
): string {
  const params = exportParams(recipe, format);
  const attrs: string[] = [`view=${params.view}`, `format=${format}`];
  if (params.reduce) attrs.push("reduce=1");
  if (params.expand && params.expand.length > 0) attrs.push(`expand=${params.expand.join(",")}`);
  if (params.focus) attrs.push(`focus=${params.focus}`);
  if (params.to) attrs.push(`to=${params.to}`);
  if (params.scope) attrs.push(`scope=${params.scope}`);
  if (params.mode && params.mode !== "ownership") attrs.push(`mode=${params.mode}`);
  if (params.topic_prefix) attrs.push(`topic_prefix=${params.topic_prefix}`);
  const fence = format === "likec4" ? "likec4" : format;
  const body = content
    .split("\n")
    .filter((line) => !line.startsWith("//"))
    .join("\n")
    .replace(/\s+$/, "");
  return [
    `<!-- karta:start ${attrs.join(" ")} -->`,
    `\`\`\`${fence}`,
    body,
    "```",
    "<!-- karta:end -->",
  ].join("\n");
}