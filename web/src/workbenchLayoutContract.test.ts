import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const viewsDir = fileURLToPath(new URL("./views", import.meta.url));
const stylesEntry = fileURLToPath(new URL("./styles.css", import.meta.url));

/** 10 个用户可见视图文件（按二级业务域归位）：全部必须直接使用共享 ViewShell。 */
const VIEW_FILES = [
  "arch/ArchView.tsx",
  "dsm/DsmView.tsx",
  "contracts/ContractsView.tsx",
  "data-model/DataModelView.tsx",
  "contracts/EventsView.tsx",
  "explore/ButterflyView.tsx",
  "domains/DomainGovernanceView.tsx",
  "domains/TreemapView.tsx",
  "domains/DomainAlignmentView.tsx",
  "flow/FlowView.tsx",
];

/** 递归列出 `views/<feature>/` 下的生产 TS/TSX 文件，返回相对 `views/` 的 POSIX 路径。 */
function viewSourceFiles(directory: string, prefix = ""): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const relative = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      files.push(...viewSourceFiles(`${directory}/${entry.name}`, relative));
    } else if (/\.(tsx?|ts)$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) {
      files.push(relative);
    }
  }
  return files;
}

/** 去掉注释，避免把「已移除的旧外壳」说明文字误判为真实样式/JSX。 */
function stripComments(source: string): string {
  return source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
}

describe("工作台布局契约：静态守门", () => {
  it("10 个视图全部直接渲染唯一 ViewShell", () => {
    for (const file of VIEW_FILES) {
      const source = stripComments(readFileSync(`${viewsDir}/${file}`, "utf8"));
      expect(source, `${file} 必须使用共享 ViewShell`).toContain("<ViewShell");
      expect(source, `${file} 必须从 components/shell/ViewShell 导入`).toContain("ViewShell");
    }
  });

  it("web/src/views/** 不再手写旧工具栏 / 面包屑外壳，也不再直接用 ReactFlow <Controls>", () => {
    const forbidden = [
      "business-toolbar",
      "dsm-toolbar",
      "treemap-toolbar",
      "arch-breadcrumb",
      "domain-alignment-toolbar",
      "domain-toolbar",
      "treemap-crumb-bar",
    ];
    const files = viewSourceFiles(viewsDir);
    expect(files.length).toBeGreaterThanOrEqual(10);
    for (const name of files) {
      const source = stripComments(readFileSync(`${viewsDir}/${name}`, "utf8"));
      for (const token of forbidden) {
        expect(source, `${name} 不得再出现旧外壳 ${token}`).not.toContain(token);
      }
      // <Controls> 来自 @xyflow/react，只允许通过 ViewShell 的 FlowCanvasControlIsland 适配。
      expect(source, `${name} 不得直接渲染 @xyflow/react 的 Controls`).not.toMatch(/<Controls\b/);
      expect(source, `${name} 不得导入 Controls`).not.toMatch(/\bControls\s*,/s);
    }
  });

  it("画布上方不再堆叠全局 Audit / Blast 横幅；影响面与图健康分别落在左栏面板 2 / 3", () => {
    const app = stripComments(readFileSync(fileURLToPath(new URL("./App.tsx", import.meta.url)), "utf8"));
    expect(app).not.toContain("diagnostic-bars");
    expect(app).not.toContain("<AuditPanel");
    expect(app).not.toContain("<BlastPanel");
    expect(app).toContain("<ImpactPanel");
    expect(app).toContain("impactPanel={(");
    expect(app).toContain("activePanel={activeLeftPanel}");
    expect(app).toContain("onSelectPanel={selectLeftPanel}");
    // 右栏不再接收影响面槽位。
    expect(app).not.toMatch(/<RightInspector[\s\S]*?impactPanel=/);
  });

  it("顶栏固定 4 组固件：不再挂图健康/更多菜单/旧回调入口", () => {
    const topbar = stripComments(readFileSync(fileURLToPath(new URL("./components/shell/TopBar.tsx", import.meta.url)), "utf8"));
    const render = topbar.slice(topbar.indexOf("export function TopBar"));
    for (const old of ["GraphHealthPanel", "graph-health", "more-toggle", "more-menu", "onGitDiffImpact", "onCopyRecipe", "onImportRecipe"]) {
      expect(render).not.toContain(old);
    }
    expect(render).toContain("<ExportMenu");
    expect(render).toContain("theme-toggle");
    expect(render).toContain('className="command-button"');
    expect(render).toContain("panel-toggles");
  });

  it("UI 返工验收：影响面/图健康无内嵌滚动条，诊断 Tab 单行三等分，角标与文件对计数不挤压", () => {
    const css = readFileSync(fileURLToPath(new URL("./styles/workbench-layout.css", import.meta.url)), "utf8");
    expect(css).toMatch(/\.graph-health-content \.diagnostic-list\s*\{[^}]*max-height:\s*none[^}]*overflow:\s*visible/s);
    expect(css).toMatch(/\.impact-panel \.diagnostic-list\s*\{[^}]*max-height:\s*none[^}]*overflow:\s*visible/s);
    expect(css).toMatch(/\.health-tabs\s*\{[^}]*grid-template-columns:\s*repeat\(3,\s*minmax\(0,\s*1fr\)\)[^}]*flex-wrap:\s*nowrap/s);
    expect(css).toMatch(/\.health-tabs button\s*\{[^}]*white-space:\s*nowrap/s);
    expect(css).toMatch(/\.activity-badge\s*\{[^}]*height:\s*14px[^}]*font-size:\s*9px/s);
    expect(css).toMatch(/\.activity-badge\s*\{[^}]*top:\s*-8px[^}]*right:\s*-5px/s);
    expect(css).not.toContain(".activity-item.has-badge > svg");
    expect(css).toMatch(/\.impact-loading-track\s*\{[^}]*height:\s*2px/s);
    expect(css).toMatch(/\.coverage-row\s*\{[^}]*display:\s*flex/s);
    const panels = readFileSync(fileURLToPath(new URL("./styles/panels.css", import.meta.url)), "utf8");
    expect(panels).toMatch(/\.evidence-package-head \.tabular\s*\{[^}]*white-space:\s*nowrap[^}]*flex-shrink:\s*0/s);
    // 卡片展开后容器头可拖拽，但收起/展开按钮必须是明确的 pointer 点击光标。
    const graph = readFileSync(fileURLToPath(new URL("./styles/graph.css", import.meta.url)), "utf8");
    expect(graph).toMatch(/\.arch-card\.is-container \.container-header\s*\{[^}]*cursor:\s*grab/s);
    expect(graph).toMatch(/\.arch-card\.is-container \.expand-button\s*\{[^}]*cursor:\s*pointer/s);
    // 顶部标题带无缝：拖拽条覆盖在接缝上而不占网格轨道，右栏首行与画布头同高。
    const shell = readFileSync(fileURLToPath(new URL("./styles/shell.css", import.meta.url)), "utf8");
    expect(shell).toMatch(/\.workbench-grid\s*\{[^}]*position:\s*relative/s);
    expect(shell).toMatch(/\.pane-resizer\s*\{[^}]*position:\s*absolute[^}]*width:\s*6px/s);
    expect(css).toMatch(/\.left-sidebar \.panel-heading\s*\{[^}]*height:\s*40px/s);
    expect(css).toMatch(/\.right-inspector > \.panel-heading\s*\{[^}]*height:\s*40px/s);
    // 画布头的 40px 已含底部分隔线，底边不再比左右标题行低 1px。
    expect(css).toMatch(/\.view-header-row\s*\{[^}]*height:\s*40px[^}]*border-bottom:\s*1px solid var\(--border-subtle\)/s);
    expect(css).toMatch(/\.view-header\s*\{[^}]*background:\s*var\(--bg-shell\);\s*\}/s);
    expect(css).not.toMatch(/\.view-header\s*\{[^}]*border-bottom:/s);
    const app = readFileSync(fileURLToPath(new URL("./App.tsx", import.meta.url)), "utf8");
    expect(app).toContain('className="pane-resizer pane-resizer-left"');
    expect(app).toContain('className="pane-resizer pane-resizer-right"');
    expect(app).not.toContain("RESIZER_TRACK");
    // 全局细滚动条 + 轻量选中/焦点：不再用亮蓝描边、底色高亮或底线堆叠。
    const tokens = readFileSync(fileURLToPath(new URL("./styles/tokens.css", import.meta.url)), "utf8");
    expect(tokens).toMatch(/--scroll-thumb:\s*rgba/s);
    expect(tokens).toMatch(/--scroll-thumb-hover:\s*rgba/s);
    expect(tokens).toMatch(/\*::-webkit-scrollbar\s*\{[^}]*width:\s*10px[^}]*height:\s*10px/s);
    expect(tokens).toMatch(/\*::-webkit-scrollbar-thumb\s*\{[^}]*background-clip:\s*padding-box/s);
    expect(tokens).toMatch(/scrollbar-width:\s*thin/s);
    expect(tokens).toMatch(/input:focus-visible, select:focus-visible, textarea:focus-visible\s*\{[^}]*outline:\s*none[^}]*border-color:\s*var\(--accent\)/s);
    expect(css).toMatch(/\.impact-baseline button\.active\s*\{[^}]*background:\s*var\(--bg-card\)[^}]*color:\s*var\(--text-primary\)/s);
    expect(css).toMatch(/\.impact-panel \.blast-depth-group button\.selected\s*\{[^}]*color:\s*var\(--text-primary\)[^}]*background:\s*var\(--bg-card\)/s);
    expect(css).not.toMatch(/\.impact-baseline button\.active\s*\{[^}]*(?:inset 0 -2px|var\(--accent\)|var\(--card-shadow\))/s);
    expect(css).toMatch(/\.impact-baseline button\.active\s*\{[^}]*box-shadow:\s*none/s);
    expect(css).not.toMatch(/\.impact-panel \.blast-depth-group button\.selected\s*\{[^}]*(?:inset 0 -2px|var\(--accent\)|box-shadow)/s);
    expect(css).toMatch(/\.health-tabs button\.active\s*\{[^}]*background:\s*var\(--bg-card\)[^}]*color:\s*var\(--text-primary\)/s);
    expect(css).not.toMatch(/\.health-tabs button\.active\s*\{[^}]*(?:inset 0 -2px|var\(--accent\)|box-shadow)/s);
    // 影响面开启状态在共享画布头明示，并提供显式退出；「清空震源」只清震源不等同于退出。
    expect(css).toMatch(/\.impact-status-chip\s*\{[^}]*display:\s*inline-flex[^}]*height:\s*24px/s);
    const tokensCss = readFileSync(fileURLToPath(new URL("./styles/tokens.css", import.meta.url)), "utf8");
    expect(tokensCss).toMatch(/\.ui-icon-button\s*\{[^}]*width:\s*22px[^}]*height:\s*22px[^}]*display:\s*inline-flex[^}]*align-items:\s*center[^}]*justify-content:\s*center/s);
    expect(tokensCss).toMatch(/\.ui-icon-button:hover\s*\{[^}]*background:\s*var\(--bg-hover\)/s);
    expect(tokensCss).toMatch(/\.ui-icon-button\.is-circle\s*\{[^}]*border-radius:\s*50%/s);
    expect(tokensCss).toMatch(/\.ui-icon-button\.is-sm\s*\{[^}]*width:\s*16px[^}]*height:\s*16px/s);
    expect(tokensCss).toMatch(/\.ui-icon-button\.is-sm svg\s*\{[^}]*width:\s*8px[^}]*height:\s*8px/s);
    // 所有关闭 / 退出按钮共用同一个 IconButton 模板，不再各写一套尺寸与 hover。
    expect(tokensCss).not.toMatch(/\.impact-status-exit\s*\{/);
    expect(readFileSync(fileURLToPath(new URL("./styles/panels.css", import.meta.url)), "utf8")).not.toMatch(/\.(?:panel-close|bar-close)\s*\{/);
    expect(css).not.toMatch(/\.(?:metrics-panel-close|impact-status-exit)\s*\{/);
    expect(css).not.toContain("impact-status-banner");
    for (const file of [
      "components/shell/ViewShell.tsx",
      "components/shell/LeftSidebar.tsx",
      "components/shell/RightInspector.tsx",
      "views/dsm/DsmLocalGraph.tsx",
    ]) {
      const source = readFileSync(fileURLToPath(new URL(`./${file}`, import.meta.url)), "utf8");
      expect(source).toContain("<IconButton");
      expect(source).not.toMatch(/<button[^>]*className="[^"]*(?:panel-close|bar-close|metrics-panel-close)/);
    }
    expect(app).toContain("<ImpactStatusProvider");
    expect(app).toContain("onExit: closeImpact");
    const blast = readFileSync(fileURLToPath(new URL("./components/panels/BlastPanel.tsx", import.meta.url)), "utf8");
    expect(blast).toContain(">清空震源</Button>");
    expect(blast).not.toContain(">清空</button>");
    // 取/清震源是同一动作行的两个 Button 模板实例，不再各自写样式。
    expect(blast).toContain('className="impact-source-actions"');
    expect(blast).toContain('variant="primary"');
    expect(blast).toContain('variant="secondary"');
    expect(css).toMatch(/\.impact-source-actions\s*\{[^}]*display:\s*grid[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto/s);
    expect(css).not.toMatch(/\.(?:impact-diff-run|impact-selected-clear)\s*\{/);
    // 影响面状态点跟随影响面的风险语义色，不用普通 accent 蓝。
    expect(css).toMatch(/\.impact-status-dot\s*\{[^}]*background:\s*var\(--sem-risk\)/s);
    expect(tokensCss).toMatch(/\.ui-button\s*\{[^}]*display:\s*inline-flex[^}]*align-items:\s*center[^}]*justify-content:\s*center/s);
    expect(tokensCss).toMatch(/\.ui-button\.is-sm\s*\{[^}]*height:\s*26px[^}]*font-size:\s*10\.5px/s);
    expect(readFileSync(fileURLToPath(new URL("./styles/views-core.css", import.meta.url)), "utf8")).not.toMatch(/\.primary-button\s*\{/);
    for (const file of [
      "views/domains/DomainAuditQueue.tsx",
      "components/shell/LeftSidebar.tsx",
      "views/data-model/DataModelView.tsx",
      "views/domains/DomainGovernanceView.tsx",
      "views/domains/ArchDraftDialog.tsx",
      "views/dsm/DsmLocalGraph.tsx",
    ]) {
      expect(readFileSync(fileURLToPath(new URL(`./${file}`, import.meta.url)), "utf8")).not.toContain('className="primary-button"');
    }
    const viewShell = readFileSync(fileURLToPath(new URL("./components/shell/ViewShell.tsx", import.meta.url)), "utf8");
    expect(viewShell).toContain("影响面高亮 · ");
    expect(viewShell).toContain('label="退出影响面高亮"');
    expect(viewShell).not.toContain(">退出影响面</button>");
    expect(viewShell).not.toContain("impact-status-banner");
  });

  it("邻域使用层级面包屑，不再把返回按钮接到全局历史栈", () => {
    const source = stripComments(readFileSync(`${viewsDir}/explore/ButterflyView.tsx`, "utf8"));
    const app = stripComments(readFileSync(fileURLToPath(new URL("./App.tsx", import.meta.url)), "utf8"));
    expect(source).toContain('label: "枢纽候选"');
    expect(source).toContain('label: "枢纽候选", current: true');
    expect(source).toContain('focus: null');
    expect(source).not.toMatch(/\bcanBack\b|\bonBack\b/);
    expect(source).not.toContain("返回上一个焦点或视图");
    expect(app).not.toContain("returnFromButterfly");
    expect(app).not.toContain("canBack={");
  });

  it("邻域只消费后端侧别与类型口径，Pin 仅属于焦点且有明确类型空态", () => {
    const source = stripComments(readFileSync(`${viewsDir}/explore/ButterflyView.tsx`, "utf8"));
    expect(source).not.toContain("typeKinds");
    expect(source).not.toContain("data.nodes.find");
    expect(source).toContain("butterflyEdgeEndpoints(edge)");
    expect(source).toContain('node.side === "focus" ?');
    expect(source).toContain("disabled={data.pinned}");
    expect(source).toContain("当前焦点不是 Type / Trait 镜头可展示的类型符号");
  });

  it("符号关系的邻域与路径都使用 GraphStage，Fit 只跟随原始布局", () => {
    const neighborhood = stripComments(readFileSync(`${viewsDir}/explore/ButterflyView.tsx`, "utf8"));
    const path = stripComments(readFileSync(`${viewsDir}/explore/PathQueryPane.tsx`, "utf8"));
    for (const [name, source] of [["邻域", neighborhood], ["路径", path]] as const) {
      expect(source, `${name} 必须使用公共舞台`).toContain("<GraphStage");
      expect(source, `${name} 不得再手写 ReactFlow`).not.toMatch(/<ReactFlow\b/);
      expect(source, `${name} 不得再维护私有空格平移`).not.toContain("useSpacePan");
      expect(source).toContain("fitIdentity={fitIdentity}");
      expect(source).toContain("layoutSignature(baseNodes)");
      expect(source).toContain('padding: 0.12');
      expect(source, `${name} 必须接入完整方向控制`).toContain("direction={direction}");
      expect(source).toContain("onToggleDirection={");
      expect(source).toContain('"elk.direction": direction');
      expect(source).toContain('data.direction === "DOWN" ? Position.Top : Position.Left');
      expect(source).toContain('data.direction === "DOWN" ? Position.Bottom : Position.Right');
      expect(source).toContain("miniMap={baseNodes.length > 6}");
    }
    const neighborhoodIdentity = neighborhood.slice(
      neighborhood.indexOf("const fitIdentity"),
      neighborhood.indexOf("if (!recipe.focus)"),
    );
    expect(neighborhoodIdentity).not.toContain("pinned");
    const pathIdentity = path.slice(path.indexOf("const fitIdentity"), path.indexOf("const inspectNode"));
    expect(pathIdentity).not.toContain("selectedPath");
    expect(path).not.toContain("showZoom={false}");
  });

  it("新布局样式最后导入，保证覆盖旧的单视图定位规则", () => {
    const entry = readFileSync(stylesEntry, "utf8");
    const imports = Array.from(entry.matchAll(/@import\s+"([^"]+)"/g)).map((match) => match[1]);
    expect(imports.at(-1)).toBe("./styles/workbench-layout.css");
  });
});
