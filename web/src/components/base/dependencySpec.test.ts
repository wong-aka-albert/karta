import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");

describe("§5 依赖边悬停提示与右栏证据明细：静态守门", () => {
  it("架构边把真实聚合事实传入 Tooltip；边组件延迟 120ms、fixed 定位且不接管指针", () => {
    const archView = read("../../views/arch/ArchView.tsx");
    expect(archView).toContain("tooltip: buildDependencyTooltip(edge)");
    const edge = read("./ElkOrthogonalEdge.tsx");
    expect(edge).toContain("const TOOLTIP_DELAY_MS = 120");
    expect(edge).toContain("createPortal(");
    expect(edge).toContain("<DependencyEdgeTooltip");
    expect(edge).toContain("elk-edge-hover-target");
    expect(edge).toContain("onMouseEnter={tooltipEnter}");
    expect(edge).toContain("onMouseLeave={tooltipLeave}");
    expect(edge).not.toContain("getBezierPath({\n    sourceX: props.sourceX");
  });

  it("Tooltip CSS 符合规范：fixed、z-index 50、280px 宽、pointer-events none、两列构成", () => {
    const css = read("../../styles/panels.css");
    expect(css).toMatch(/\.dependency-tooltip\s*\{[^}]*position:\s*fixed[^}]*z-index:\s*50[^}]*border-radius:\s*8px[^}]*pointer-events:\s*none/s);
    expect(css).toMatch(/\.dependency-tooltip-relations\s*\{[^}]*display:\s*grid[^}]*grid-template-columns:\s*1fr 1fr/s);
  });

  it("右栏对象头与证据树按 §5.5 重排：关系胶囊、卡片、固定 58px 列宽、仅突出启发式/测试", () => {
    const inspector = read("../panels/SourceEvidencePanel.tsx");
    expect(inspector).toContain('role="group" aria-label="按关系类型筛选引用"');
    expect(inspector).toContain("relationFilter === item.relation");
    expect(inspector).toContain('className="evidence-pair-head"');
    expect(inspector).toContain("evidence-pair-count");
    // 高亮精确到原始边：同文件同行的其他独立引用不能跟着一起亮。
    expect(inspector).toContain("site.edge_id === activeEdgeId");
    expect(inspector).toContain("setSelectedEvidence({ view: evidenceView, edgeId })");
    expect(inspector).not.toContain("site.line === activeLine");
    expect(inspector).not.toContain("filePairs} 文件对");
    expect(inspector).not.toContain(">证据</span>");
    const css = read("../../styles/panels.css");
    expect(css).toMatch(/\.evidence-row\s*\{[^}]*display:\s*grid[^}]*grid-template-columns:\s*58px minmax\(0,\s*1fr\) auto/s);
    expect(css).toMatch(/\.evidence-pair\s*\{[^}]*border:\s*1px solid var\(--border-subtle\)[^}]*border-radius:\s*6px[^}]*overflow:\s*hidden/s);
    expect(css).toMatch(/\.evidence-flag\.confidence-inferred\s*\{[^}]*color:\s*var\(--mfas-break\)[^}]*font-weight:\s*600/s);
    expect(css).toMatch(/\.evidence-flag\[class\*="scope-"\]\s*\{[^}]*color:\s*var\(--sem-risk\)[^}]*font-weight:\s*600/s);
  });

  it("App 把聚合边元数据传入证据视图，右栏可复用精确的推断/测试计数", () => {
    const app = read("../../App.tsx");
    expect(app).toContain("chooseEvidence(title, view, edge)");
    expect(read("./dependencyInsight.ts")).toContain("if (edge) {");
  });
});
