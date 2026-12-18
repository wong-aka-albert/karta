import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { AuditOverlay } from "../../api/types";
import { GraphHealthPanel, coverageGapCount, healthTone } from "./GraphHealth";

const noop = () => {};

const stale = { changed: 2, removed: 1, sample: ["crates/a.rs", "web/src/App.tsx"] };

const audit: AuditOverlay = {
  coverage: {
    python: { extracted: 0, files: 4 },
    rust: { extracted: 120, files: 130 },
    typescript: { extracted: 168, files: 168 },
  },
  unresolved: [
    { name: "missing_fn", file: "crates/a.rs", line: 12, relation: "calls", src: "crates/a.rs::caller" },
  ],
  isolated_symbols: [
    { id: "crates/a.rs::orphan", label: "orphan", kind: "function", file: "crates/a.rs", line: 30 },
  ],
  warnings: [],
  source_available: true,
  audit: {
    checked: 40,
    located: 30,
    explained: 36,
    issues: [{ src: "a", dst: "b", file: "crates/a.rs", line: 9, reason: "位置缺失" }],
    unreadable: [],
  },
};

describe("左栏图健康面板", () => {
  it("过期提示默认压成 1 行：⚠ N 文件已变动 + 复制命令 + 详情 ▾；样本与说明收进详情", () => {
    const html = renderToStaticMarkup(
      <GraphHealthPanel data={null} loading={false} error={null} stale={stale} onDismissStale={noop} />,
    );
    expect(html).toContain('class="health-stale-bar"');
    expect(html).toContain('class="health-stale-icon" aria-hidden="true">⚠');
    expect(html).toContain(">3 文件已变动</strong>");
    expect(html).toContain(">复制命令</button>");
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain(">详情 ▾</button>");
    // 默认不渲染文件样本、命令行、说明与忽略动作。
    expect(html).not.toContain('class="stale-details"');
    expect(html).not.toContain("stale-sample");
    expect(html).not.toContain("crates/a.rs");
    expect(html).not.toContain("karta index .");
    expect(html).not.toContain("忽略本次提醒");
    expect(html).not.toContain("只读提醒");
    expect(html).not.toContain("overlay-summary-bar");
  });

  it("展开详情才显示差异统计、文件样本、karta index . 命令、只读说明与忽略本次提醒", () => {
    const html = renderToStaticMarkup(
      <GraphHealthPanel
        data={null}
        loading={false}
        error={null}
        stale={stale}
        onDismissStale={noop}
        defaultStaleExpanded
      />,
    );
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain(">详情 ▴</button>");
    expect(html).toContain('class="stale-details"');
    expect(html).toContain("修改 2 个文件 · 删除 1 个文件");
    expect(html).toContain("crates/a.rs");
    expect(html).toContain("web/src/App.tsx");
    expect(html).toContain("karta index .");
    expect(html).toContain("工作台只读，不会自行写盘");
    expect(html).toContain("忽略本次提醒");
    // 只读：没有写盘/重建按钮，只复制命令。
    expect(html).not.toContain("重建索引</button>");
    expect(html).not.toContain("overlay-summary-bar");
  });

  it("解析体检：紧凑三项指标 + 单列语言覆盖行（不再用两列窄卡片）", () => {
    const html = renderToStaticMarkup(
      <GraphHealthPanel data={audit} loading={false} error={null} stale={null} onDismissStale={noop} onSource={noop} />,
    );
    expect(html).toContain("核对边");
    expect(html).toContain("75.0%");
    expect(html).toContain("90.0%");
    expect(html).toContain('class="coverage-list"');
    expect(html).toContain('class="coverage-row uncovered"');
    expect(html).toContain('<span class="coverage-lang">python</span>');
    expect(html).toContain('<span class="coverage-lang">typescript</span>');
    expect(html).toContain(">0/4</span>");
    expect(html).toContain(">120/130</span>");
    expect(html).toContain(">168/168</span>");
    expect(html).toContain("1 个缺口");
    expect(html).not.toContain("coverage-grid");
    expect(html).not.toContain("coverage-card");
    // 0 提取语言排前并标黄。
    expect(html.indexOf("python")).toBeLessThan(html.indexOf("rust"));
  });

  it("诊断 Tab 为单行三等分 Segmented Control，显示紧凑数字（边 / 未解 / 孤立）", () => {
    const html = renderToStaticMarkup(
      <GraphHealthPanel data={audit} loading={false} error={null} stale={null} onDismissStale={noop} onSource={noop} />,
    );
    expect(html).toContain('class="health-tabs"');
    expect(html).toContain('aria-label="图健康问题分类"');
    expect(html).toMatch(/title="边问题 1"[^>]*>边 <b class="tabular">1<\/b><\/button>/);
    expect(html).toMatch(/title="未解析引用 1"[^>]*>未解 <b class="tabular">1<\/b><\/button>/);
    expect(html).toMatch(/title="孤立符号 1"[^>]*>孤立 <b class="tabular">1<\/b><\/button>/);
    expect(html).not.toContain(">边问题 <b");
    expect(html).not.toContain(">未解析 <b");
    expect(html).not.toContain(">孤立符号 <b");
    // 默认停在未解析分类。
    expect(html).toMatch(/role="tab"[^>]*aria-selected="true"[^>]*title="未解析引用 1"/);
  });

  it("诊断条目统一为两行：加粗短路径:行 + 单行灰字原因，不重复渲染完整源符号路径", () => {
    const html = renderToStaticMarkup(
      <GraphHealthPanel data={audit} loading={false} error={null} stale={null} onDismissStale={noop} onSource={noop} />,
    );
    expect(html).toContain('class="diagnostic-list health-diagnostic-list"');
    expect(html).toContain('<strong class="diagnostic-path tabular" title="crates/a.rs:12">a.rs:12</strong>');
    expect(html).toContain('<span class="diagnostic-reason">missing_fn · calls</span>');
    expect(html).not.toContain("<small>");
    expect(html).not.toContain("crates/a.rs::caller");
    // 只渲染当前分类：未解析默认页不出现孤立符号或边问题原因。
    expect(html).toContain("missing_fn");
    expect(html).not.toContain("orphan");
    expect(html).not.toContain("位置缺失");
  });

  it("覆盖缺口与健康色调判据稳定", () => {
    expect(coverageGapCount(audit)).toBe(1);
    expect(coverageGapCount(null)).toBe(0);
    expect(healthTone(null, null, false, null)).toBe("healthy");
    expect(healthTone({ changed: 1, removed: 0, sample: [] }, null, false, null)).toBe("risk");
    expect(healthTone(null, audit, false, null)).toBe("risk");
    expect(healthTone(null, { ...audit, audit: { ...audit.audit, issues: [] } }, false, null)).toBe("warn");
    expect(healthTone(null, null, false, "boom")).toBe("risk");
  });
});
