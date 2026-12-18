import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { NumberFilter, RangeFilter, SelectFilter, TextFilter } from "./FilterFields";

const noop = () => {};

describe("左栏统一表单栅格", () => {
  it("TextFilter 与 NumberFilter 共用完全一致的字段骨架", () => {
    const text = renderToStaticMarkup(
      <TextFilter label="作用域" value="web" placeholder="如 web" onCommit={noop} />,
    );
    const number = renderToStaticMarkup(
      <NumberFilter label="端点上限" value={100} min={10} max={200} onCommit={noop} />,
    );
    expect(text).toBe(
      '<label class="contract-field filter-field"><span class="filter-label">作用域</span>'
      + '<span class="field-control"><span class="field-input">'
      + '<input class="filter-input" placeholder="如 web" value="web"/>'
      + '</span></span></label>',
    );
    expect(number).toBe(
      '<label class="contract-field filter-field"><span class="filter-label">端点上限</span>'
      + '<span class="field-control"><span class="field-input">'
      + '<input class="filter-input" type="number" min="10" max="200" value="100"/>'
      + '</span></span></label>',
    );
    const skeleton = (html: string) => html
      .replace(/<span class="filter-label">.*?<\/span>/, '<span class="filter-label">L</span>')
      .replace(/ placeholder="[^"]*"/g, "")
      .replace(/ type="number"/g, "")
      .replace(/ min="\d+"/g, "")
      .replace(/ max="\d+"/g, "")
      .replace(/ value="[^"]*"/g, "");
    expect(skeleton(text)).toBe(skeleton(number));
  });

  it("清空按钮只在可清空且有值时出现在输入框内", () => {
    const filled = renderToStaticMarkup(
      <TextFilter label="焦点表" value="table:orders" placeholder="table:orders" clearable onCommit={noop} />,
    );
    expect(filled).toContain('class="field-input"');
    expect(filled).toContain('class="field-clear"');
    expect(filled).toContain('aria-label="清除焦点表"');
    const empty = renderToStaticMarkup(
      <TextFilter label="焦点表" value="" placeholder="table:orders" clearable onCommit={noop} />,
    );
    expect(empty).not.toContain("field-clear");
  });

  it("SelectFilter 与 RangeFilter 复用同一 label/field-control 栅格", () => {
    const select = renderToStaticMarkup(
      <SelectFilter
        label="粒度"
        value="directory"
        options={[{ value: "directory", label: "目录" }, { value: "file", label: "文件" }]}
        onChange={noop}
      />,
    );
    expect(select).toContain('class="contract-field filter-field"');
    expect(select).toContain('<span class="filter-label">粒度</span>');
    expect(select).toContain('class="field-control"');
    expect(select).toContain('class="filter-input filter-select"');
    const range = renderToStaticMarkup(
      <RangeFilter label="分辨率" value={1.2} min={0.4} max={2.5} step={0.1} display="1.20" onChange={noop} />,
    );
    expect(range).toContain('class="field-range"');
    expect(range).toContain('<output class="tabular">1.20</output>');
  });
});
