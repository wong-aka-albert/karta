import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { DataClient } from "../../api/types";
import { LeftShell } from "./LeftShell";

const client = { audit: vi.fn() } as unknown as DataClient;
const noop = () => undefined;

function renderShell(activePanel: "explorer" | "impact" = "explorer") {
  return renderToStaticMarkup(
    <LeftShell
      client={client}
      activePanel={activePanel}
      explorer={<section data-testid="private-view-controls">当前视图自己的目录</section>}
      impactPanel={<div>震源清单</div>}
      impactCount={3}
      stale={null}
      onSelectPanel={noop}
      onDismissStale={noop}
      onClose={noop}
    />,
  );
}

describe("LeftShell", () => {
  it("只提供外壳与三个互斥面板，视图导航整体注入", () => {
    const html = renderShell();
    expect(html).toContain("private-view-controls");
    expect(html).toContain("当前视图自己的目录");
    expect(html).toContain('aria-label="左栏面板"');
    expect(html).toContain('aria-label="视图导航"');
    expect(html).toContain('aria-label="影响面"');
    expect(html).toContain('aria-label="图健康"');
    expect(html).not.toContain("当前筛选");
    expect(html).not.toContain("投影与分组");
    expect(html).not.toContain("降噪与高级");
  });

  it("影响面使用同一外壳并显示真实震源角标", () => {
    const html = renderShell("impact");
    expect(html).toContain("震源清单");
    expect(html).toContain('aria-label="3 个震源"');
    expect(html).not.toContain("private-view-controls");
  });
});
