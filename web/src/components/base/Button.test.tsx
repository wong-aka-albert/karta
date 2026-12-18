import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Button, IconButton } from "./Button";

describe("Button：全站统一文字按钮模板", () => {
  it("primary / secondary 只切换语义 variant，尺寸变体共用同一模板", () => {
    const primary = renderToStaticMarkup(<Button variant="primary" size="sm" disabled>按 diff 取震源</Button>);
    expect(primary).toContain('type="button"');
    expect(primary).toContain('class="ui-button ui-button-primary is-sm"');
    expect(primary).toContain('disabled=""');
    expect(primary).toContain("按 diff 取震源");
    const secondary = renderToStaticMarkup(<Button>清空震源</Button>);
    expect(secondary).toContain('class="ui-button ui-button-secondary"');
    expect(secondary).not.toContain("is-sm");
    const submit = renderToStaticMarkup(<Button type="submit" variant="primary">追踪路径</Button>);
    expect(submit).toContain('type="submit"');
    expect(submit).toContain('class="ui-button ui-button-primary"');
  });
});

describe("IconButton：全站唯一图标按钮模板", () => {
  it("默认渲染相同的关闭图标、22px 模板 class 与无障碍名称", () => {
    const html = renderToStaticMarkup(<IconButton label="关闭面板" title="关闭面板 (Esc)" onClick={() => {}} />);
    expect(html).toContain('class="ui-icon-button"');
    expect(html).toContain('type="button"');
    expect(html).toContain('aria-label="关闭面板"');
    expect(html).toContain('title="关闭面板 (Esc)"');
    expect(html).toContain('<svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">');
    expect(html).toContain('d="M2 2l6 6M8 2L2 8"');
  });

  it("圆形胶囊里的退出按钮使用同一模板的圆形变体，不另写尺寸与 hover", () => {
    const html = renderToStaticMarkup(<IconButton className="impact-status-exit" shape="circle" size="sm" label="退出" />);
    expect(html).toContain('class="ui-icon-button is-circle is-sm impact-status-exit"');
    expect(html).toContain('aria-label="退出"');
  });

  it("允许附加语义 class，但样式模板仍只有 ui-icon-button 一套", () => {
    const html = renderToStaticMarkup(<IconButton className="panel-close" label="关闭" />);
    expect(html).toContain('class="ui-icon-button panel-close"');
    expect(html).toContain('aria-label="关闭"');
    expect(html).toContain('title="关闭"');
  });
});
