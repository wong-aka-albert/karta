import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient } from "../../api/types";
import { defaultRecipe } from "../../state/recipe";
import { ExportMenu, ExportMenuItems } from "./ExportMenu";

const client = { mode: "http" } as unknown as DataClient;

describe("导出下拉：纯导出选项", () => {
  it("ExportMenu 默认只渲染「导出 ▾」触发按钮，不占文档流也不渲染菜单内容", () => {
    const html = renderToStaticMarkup(<ExportMenu client={client} recipe={defaultRecipe()} />);
    expect(html).toContain('class="topbar-export-toggle"');
    expect(html).toContain("导出 ▾");
    expect(html).toContain('aria-expanded="false"');
    expect(html).toBe('<div class="export-menu topbar-export"><button type="button" class="topbar-export-toggle" aria-haspopup="menu" aria-expanded="false" title="导出当前视图为图表">导出 ▾</button></div>');
  });

  it("菜单内容只有 Mermaid/D2/LikeC4 的复制/下载、分割线与占满行的 Markdown 围栏，无冗余小字", () => {
    const html = renderToStaticMarkup(<ExportMenuItems client={client} recipe={defaultRecipe()} />);
    for (const format of ["Mermaid", "D2", "LikeC4"]) expect(html).toContain(`>${format}<`);
    expect((html.match(/>复制<\/button>/g) ?? []).length).toBe(3);
    expect((html.match(/>下载<\/button>/g) ?? []).length).toBe(3);
    expect((html.match(/role="separator"/g) ?? []).length).toBe(1);
    expect(html).toContain(">复制 Markdown 围栏</button>");
    expect(html).not.toContain("export-hint");
    expect(html).not.toContain("围栏可直接被");
    expect(html).not.toContain("改动影响");
    expect(html).not.toContain("切换暗色");
    expect(html).not.toContain("导入视图");
  });
});
