import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const src = (path: string) => fileURLToPath(new URL(`./${path}`, import.meta.url));
const read = (path: string) => readFileSync(src(path), "utf8");
const stripComments = (source: string) => source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");

const VIEW_FILES = [
  "arch/ArchView.tsx",
  "dsm/DsmView.tsx",
  "data-model/DataModelView.tsx",
  "explore/ButterflyView.tsx",
  "domains/DomainGovernanceView.tsx",
  "domains/TreemapView.tsx",
  "domains/DomainAlignmentView.tsx",
  "flow/FlowView.tsx",
] as const;

/** 取每个视图 summaryPill 的定义/传参片段，用于守卫画布头右槽只承载公共指标胶囊。 */
function summaryPillRegions(source: string): string[] {
  const regions: string[] = [];
  for (const match of source.matchAll(/(?:const\s+summaryPill\s*=\s*|summaryPill=\{)/g)) {
    const start = (match.index ?? 0) + match[0].length;
    if (match[0].includes("const")) {
      let depth = 0;
      let end = source.length;
      for (let index = start; index < source.length; index += 1) {
        const ch = source[index];
        if (ch === "(") depth += 1;
        else if (ch === ")") depth -= 1;
        else if (ch === ";" && depth <= 1) { end = index; break; }
      }
      regions.push(source.slice(start, end));
      continue;
    }
    let depth = 1;
    let end = start;
    for (; end < source.length; end += 1) {
      if (source[end] === "{") depth += 1;
      else if (source[end] === "}") {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    regions.push(source.slice(start, end));
  }
  // 也解析 `{ summaryPill: summaryPopover }` 这类通过局部变量传入的别名定义。
  const names = new Set<string>();
  for (const match of source.matchAll(/summaryPill\s*[:=]\s*\{?\s*([A-Za-z_$][\w$]*)/g)) names.add(match[1]!);
  for (const name of names) {
    if (name === "summaryPill") continue;
    const declaration = new RegExp(`const\\s+${name}\\s*=\\s*`).exec(source);
    if (!declaration) continue;
    const start = declaration.index + declaration[0].length;
    const end = source.indexOf(";\n", start);
    regions.push(source.slice(start, end === -1 ? source.length : end));
  }
  return regions;
}

function productionSources(directory: string, prefix = ""): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const relative = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) files.push(...productionSources(`${directory}/${entry.name}`, relative));
    else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) files.push(relative);
  }
  return files;
}

describe("工作台重建后的布局契约", () => {
  it("八个活动主视图都使用唯一 ViewShell", () => {
    for (const file of VIEW_FILES) {
      const source = stripComments(read(`views/${file}`));
      expect(source, file).toContain("<ViewShell");
      expect(source, file).toContain("components/shell/ViewShell");
    }
  });

  it("App 只按 ViewKind 消费 { left, canvas, right }，不含旧三合一入口或私有视图分支", () => {
    const app = read("App.tsx");
    expect(app).toContain("VIEW_MODULES[recipe.view]");
    expect(app).toContain("explorer={slots.left}");
    expect(app).toContain("{slots.canvas}");
    expect(app).toContain("detail={slots.right}");
    for (const retired of ["LeftSidebar", "RightInspector", "BoundaryView", "boundaryMode", '"boundaries"']) {
      expect(app).not.toContain(retired);
    }
    expect(app).toContain("<LeftShell");
    expect(app).toContain("<RightShell");
  });

  it("LeftShell 与 RightShell 不读取 Recipe，也不按视图拼私有表单", () => {
    for (const file of ["components/shell/LeftShell.tsx", "components/shell/RightShell.tsx"]) {
      const source = stripComments(read(file));
      expect(source).not.toContain("ViewRecipe");
      expect(source).not.toMatch(/switch\s*\(/);
      expect(source).not.toContain("boundaryMode");
    }
    const evidence = read("components/panels/SourceEvidencePanel.tsx");
    for (const old of ["auditPanel", "auditLabel", "defaultMainTab", "auditFocusToken"]) {
      expect(evidence).not.toContain(old);
    }
  });

  it("registry 只注册 8 个活动视图，统一 Flow 右栏随层提供四类档案", () => {
    const registry = read("views/registry/index.tsx");
    for (const key of [
      "architecture", "dsm", "data_model", "butterfly",
      "domain_governance", "treemap", "alignment", "flow",
    ]) expect(registry).toMatch(new RegExp(`\\b${key}[,:]`));
    expect(registry).toContain("as Record<ActiveViewKind, ViewModule>");
    const right = read("views/flow/FlowRightPanel.tsx");
    for (const label of ["全景摘要", "分组档案", "通道档案", "流程档案"]) {
      expect(right).toContain(label);
    }
    expect(registry).toContain("<FlowRightPanel");
    expect(registry).toContain("flowRightLabel(env.recipe)");
    const flow = stripComments(read("views/flow/FlowView.tsx"));
    expect(flow).toContain("<ViewContextPath");
    expect(flow).not.toContain("ViewContextChip");
    expect(flow).not.toContain("flowMode");
    expect(registry).not.toContain("BoundaryView");
  });

  it("所有视图不再手写第二套工具栏、ReactFlow Controls 或旧跨边界调度", () => {
    const files = productionSources(src("views"));
    for (const file of files) {
      const source = stripComments(read(`views/${file}`));
      for (const token of [
        "business-toolbar", "dsm-toolbar", "treemap-toolbar", "arch-breadcrumb",
        "domain-alignment-toolbar", "domain-toolbar", "treemap-crumb-bar", "BoundaryView",
      ]) expect(source, `${file}: ${token}`).not.toContain(token);
      expect(source, file).not.toMatch(/<Controls\b/);
      expect(source, file).not.toMatch(/<button[^>]*className="[^"]*(?:panel-close|bar-close)/);
    }
  });

  it("自治控件使用规格文案，不暴露机器参数和研发黑话", () => {
    const files = [
      ...productionSources(src("views/controls")).map((file) => `views/controls/${file}`),
      "views/data-model/DataModelControls.tsx",
    ];
    for (const file of files) {
      const source = stripComments(read(file));
      for (const forbidden of [
        "Direct / Indirect", "Type / Trait", "仅 calls", "ICFG", "四态叠加", "共享 Dock",
        "样本策略", "端点上限", "表上限", "通道上限", 'label="作用域"', 'label="焦点表"', 'label="主题前缀"',
      ]) expect(source, `${file}: ${forbidden}`).not.toContain(forbidden);
    }
    expect(read("views/controls/DsmControls.tsx")).toContain("包含间接依赖");
    expect(read("views/controls/ButterflyControls.tsx")).toContain("仅类型与继承关系");
    expect(read("views/controls/FlowControls.tsx")).toContain("调用展开深度");
    expect(read("views/controls/DomainControls.tsx")).toContain("显示公共基础层");
  });

  it("顶栏固定四组工具，空资产只有真实零才标灰", () => {
    const topbar = stripComments(read("components/shell/TopBar.tsx"));
    for (const token of ["<ExportMenu", "theme-toggle", 'className="command-button"', "panel-toggles", "assetCounts"]) {
      expect(topbar).toContain(token);
    }
    for (const old of ["GraphHealthPanel", "more-toggle", "onGitDiffImpact", "onCopyRecipe", "onImportRecipe"]) {
      expect(topbar).not.toContain(old);
    }
    const menu = read("components/shell/CategoryMenu.tsx");
    expect(menu).toContain("assetCounts[view] === 0");
    expect(menu).toContain('empty ? " (0)"');
    expect(menu).not.toContain("disabled={empty}");
  });

  it("GraphStage 保留公共清理、reset、fit 与控制器插槽", () => {
    const source = stripComments(read("components/shell/GraphStage.tsx"));
    const pane = source.slice(source.indexOf("onPaneClick={() =>"));
    expect(pane.indexOf("interaction.clearSelection()")).toBeLessThan(pane.indexOf("onPaneClick?.()"));
    expect(source).toContain("onReset: onReset ?? interaction.resetLayout");
    expect(source).toContain("hideReset ? {} :");
    expect(source).toContain("panOnDrag={[PRIMARY_MOUSE_BUTTON, MIDDLE_MOUSE_BUTTON]}");
    expect(source).toContain("zoomOnScroll");
    expect(source.match(/fitPadding={fitPadding}/g)).toHaveLength(2);
    expect(source).toContain("{ minZoom: fitMinZoom }");
    expect(source).toContain("{children}");
    expect(source).toContain("onNodeDoubleClick");
    expect(source).toContain("onNodeDoubleClick(node)");
    expect(source).toContain("GraphDirectionContext");
    expect(source).toContain("export function DirectedHandles(");
  });

  it("三栏标题均为 40px，右栏长内容不横向溢出", () => {
    const css = read("styles/workbench-layout.css");
    expect(css).toMatch(/\.view-header-row\s*\{[^}]*height:\s*40px/s);
    expect(css).toMatch(/\.left-sidebar \.panel-heading\s*\{[^}]*height:\s*40px/s);
    expect(css).toMatch(/\.right-inspector > \.panel-heading\s*\{[^}]*height:\s*40px/s);
    expect(css).toContain(".right-shell");
    expect(css).toMatch(/\.right-shell[^}]*min-width:\s*0[^}]*overflow-x:\s*hidden/s);
    const businessCss = read("styles/views-business.css");
    expect(businessCss).toContain(".contract-dossier {");
    expect(businessCss).not.toContain(".contracts-dossier {");
    for (const file of ["components/shell/ViewShell.tsx", "components/shell/LeftShell.tsx", "components/shell/RightShell.tsx"]) {
      expect(read(file)).toContain("<IconButton");
    }
  });

  it("新布局样式最后导入", () => {
    const imports = Array.from(read("styles.css").matchAll(/@import\s+"([^"]+)"/g)).map((match) => match[1]);
    expect(imports.at(-1)).toBe("./styles/workbench-layout.css");
  });

  it("画布头左槽统一 ViewContextPath：禁止筛选芯片、手写路径和箭头面包屑", () => {
    const headerSources = [...VIEW_FILES, "explore/PathQueryPane.tsx"] as const;
    for (const file of headerSources) {
      const source = stripComments(read(`views/${file}`));
      expect(source, `${file} 的画布头左槽必须使用公共 ViewContextPath`).toContain("<ViewContextPath");
      expect(source, `${file} 不得用 ViewContextChip 替代上下文路径`).not.toContain("ViewContextChip");
      expect(source, `${file} 不得残留手写 .path-context`).not.toContain("path-context");
      expect(source, `${file} 的面包屑文案不得使用 ←`).not.toMatch(/label:\s*["'`]←/);
    }

    const butterfly = stripComments(read("views/explore/ButterflyView.tsx"));
    expect(butterfly).not.toMatch(/summary=\{`[^`]*←/);

    const dataModel = stripComments(read("views/data-model/DataModelView.tsx"));
    expect(dataModel.match(/<ViewShell\b/g)?.length ?? 0).toBeGreaterThan(0);
    expect(dataModel.match(/contextPath=\{contextPath\}/g)?.length ?? 0)
      .toBe(dataModel.match(/<ViewShell\b/g)?.length ?? 0);
  });

  it("画布头右槽只允许公共 MetricsPopover：禁止任何视图往 summaryPill 塞 segmented-control 或多按钮工具条", () => {
    for (const file of VIEW_FILES) {
      const source = stripComments(read(`views/${file}`));
      if (!source.includes("summaryPill")) continue;
      expect(source, `${file} 使用 summaryPill 时必须消费公共 MetricsPopover`).toContain("MetricsPopover");
      const regions = summaryPillRegions(source);
      expect(regions.length, `${file} 应能定位 summaryPill 片段`).toBeGreaterThan(0);
      for (const region of regions) {
        expect(region, `${file} 的 summaryPill 不得塞入分段开关`).not.toContain("segmented-control");
        expect(region, `${file} 的 summaryPill 不得塞入工具条容器`).not.toMatch(/className="[^"]*(?:toolbar|head-tools|header-tools|tools)[^"]*"/);
        expect(region, `${file} 的 summaryPill 不得塞入多按钮工具条`).not.toMatch(/<button/);
        expect(region, `${file} 的 summaryPill 不得用裸 span/div 替代公共 MetricsPopover`).not.toMatch(/<(?:span|div)/);
      }
    }
    const dataModel = stripComments(read("views/data-model/DataModelView.tsx"));
    for (const forbidden of [
      "data-v2-head-tools", "data-overview-modes", "data-coop-toggle", "data-hops-toggle",
      'summary-pill data-v2-metrics', '<span className="summary-pill',
    ]) expect(dataModel, `DataModelView 画布头不应残留 ${forbidden}`).not.toContain(forbidden);
  });

  it("DataModelView 使用公共 <MetricsPopover>，L1 唯一纯表骨架图、L3 固定 1 跳且无旧资产网格/叠加/跳数废案", () => {
    const source = stripComments(read("views/data-model/DataModelView.tsx"));
    expect(source).toContain("MetricsPopover");
    expect(source).toContain("<MetricsPopover");
    expect(source).toContain("summaryPopover");
    expect(source).toContain("relatedDataSlice(relationsSource, focus.id, 1)");
    expect(source).toContain("overviewRelationsLayoutGraph(filteredView, direction, recipe.filters.extracted_only)");
    for (const retired of [
      "L1AssetGrid",
      "dataOverviewMode",
      "dataShowCoop",
      "dataHops",
      "data-overview-mode",
      "data-v2-head-tools",
      "segmented-control",
      "data-overview-modes",
      "data-coop-toggle",
      "data-hops-toggle",
      "已选表",
    ]) {
      expect(source, `DataModelView 不应保留旧废案 ${retired}`).not.toContain(retired);
    }
  });
});
