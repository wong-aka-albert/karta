import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient } from "../../api/types";
import { PathEndpointTreeDialog } from "./PathEndpointTreeDialog";

const client = {
  symbolTree: async () => ({ path: null, entries: [] }),
} as unknown as DataClient;
const noop = () => {};

describe("路径端点目录树", () => {
  it("目录树与符号搜索并存，并提供起点/终点切换", () => {
    const html = renderToStaticMarkup(
      <PathEndpointTreeDialog
        client={client}
        endpoint="from"
        from={null}
        to="src/lib.rs::run"
        onEndpointChange={noop}
        onSelect={noop}
        onClose={noop}
      />,
    );
    expect(html).toContain('role="dialog" aria-modal="true" aria-label="选择路径端点"');
    expect(html).not.toContain("目录树 + 符号搜索");
    expect(html).toContain('aria-label="正在设置的端点"');
    expect(html).toContain('aria-pressed="true"');
    expect(html).toContain("正在加载仓库目录");
    expect(html).toContain('aria-label="关闭端点选择器"');
    expect(html).not.toContain("Esc");
    expect(html).not.toContain("从目录树展开");
    expect(html).toContain('role="combobox"');
    expect(html).toContain('aria-label="搜索路径端点符号"');
    expect(html).toContain('aria-controls="path-tree-search-results"');
    expect(html).toContain('placeholder="搜索符号"');
  });

  it("终点页清楚标识当前目标并显示已选起点", () => {
    const html = renderToStaticMarkup(
      <PathEndpointTreeDialog
        client={client}
        endpoint="to"
        from="src/main.rs::main"
        to={null}
        onEndpointChange={noop}
        onSelect={noop}
        onClose={noop}
      />,
    );
    expect(html).toMatch(/class="active" aria-pressed="true"><span>B<\/span><strong>终点 B<\/strong>/);
    expect(html).not.toContain("正在选择");
    expect(html).toContain(">main</small>");
    expect(html).toContain(">未选择</small>");
  });
});
