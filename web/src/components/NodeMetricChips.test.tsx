import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { NodeMetricChips } from "./NodeMetricChips";
import { formatExactCount } from "../shared/ui";

describe("NodeMetricChips 共享度量", () => {
  it("文件/代码行用极简线稿图标 + 紧凑数字，tabular 等宽", () => {
    const html = renderToStaticMarkup(
      <NodeMetricChips className="card-metrics" files={172} loc={40_600} />,
    );
    expect(html).toContain("node-metric-chips tabular card-metrics");
    expect((html.match(/<svg/g) ?? []).length).toBe(2);
    // 文件数保持精确整数；LOC 压缩为 40.6k；"·" 分隔两项。
    expect(html).toContain(">172</span>");
    expect(html).toContain(">40.6k</span>");
    expect(html).toContain("·");
  });

  it("悬停 title 给出带千分位的精确数值", () => {
    const html = renderToStaticMarkup(
      <NodeMetricChips files={25} loc={27_509} />,
    );
    expect(html).toContain('title="25 个文件"');
    expect(html).toContain('title="27,509 行代码"');
    expect(html).toContain(">27.5k</span>");
  });

  it("调用方可覆盖提示、追加徽章与右对齐附尾指标", () => {
    const html = renderToStaticMarkup(
      <NodeMetricChips
        files={3}
        loc={1_230}
        filesTitle="3 个文件（含子目录）"
        locTitle="1,230 行代码（精确）"
        trailing={<span className="metric-instability">I 0.42</span>}
      >
        <span className="domain-leak">泄露 1</span>
      </NodeMetricChips>,
    );
    expect(html).toContain('title="3 个文件（含子目录）"');
    expect(html).toContain('title="1,230 行代码（精确）"');
    expect(html).toContain("泄露 1");
    expect(html).toContain("I 0.42");
    expect(html).toContain(">1.2k</span>");
  });

  it("只传 children 时复用同一度量容器（DomainView 类型卡片）", () => {
    const html = renderToStaticMarkup(
      <NodeMetricChips className="card-metrics domain-type-metrics" trailing={<span>↓2 ↑3</span>}>
        <span className="metric-item">字段 4</span>
      </NodeMetricChips>,
    );
    expect(html).toContain("字段 4");
    expect(html).toContain("↓2 ↑3");
    expect(html).not.toContain("<svg");
  });

  it("千分位格式化稳定且不接受非有限数", () => {
    expect(formatExactCount(0)).toBe("0");
    expect(formatExactCount(999)).toBe("999");
    expect(formatExactCount(1_000)).toBe("1,000");
    expect(formatExactCount(27_509)).toBe("27,509");
    expect(formatExactCount(Number.NaN)).toBe("0");
  });
});
