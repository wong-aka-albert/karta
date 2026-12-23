import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient, ImpactOverlay } from "../../api/types";
import { ImpactPanel, impactFileDepth, impactFileName } from "./ImpactPanel";

const noop = () => {};
const client = { search: async () => ({ hits: [] }) } as unknown as DataClient;

const overlay: ImpactOverlay = {
  targets: ["table:orders"],
  nodes: [
    { id: "table:orders", label: "orders", kind: "table", file: "src/orders.rs", line: 12, depth: 0 },
    { id: "fn:cancel", label: "cancel", kind: "function", file: "src/cancel.rs", line: 40, depth: 1 },
  ],
  files: [
    { file: "src/orders.rs", sites: 1 },
    { file: "src/cancel.rs", sites: 9 },
  ],
  truncated: false,
};

describe("左栏影响面板：首屏层级与紧凑清单", () => {
  it("首屏从上到下固定：Diff 基线 → 波及深度 → 汇总计数 → 受影响文件紧凑单行列表", () => {
    const html = renderToStaticMarkup(
      <ImpactPanel
        client={client}
        data={overlay}
        loading={false}
        error={null}
        targets={["table:orders"]}
        depth={2}
        onDepth={noop}
        onUseDiff={noop}
        onAddTarget={noop}
        onRemoveTarget={noop}
        onNode={noop}
        onSource={noop}
      />,
    );
    const baselineAt = html.indexOf('class="impact-baseline-block"');
    const depthAt = html.indexOf('class="impact-depth-row"');
    const summaryAt = html.indexOf('class="impact-summary-row');
    const filesAt = html.indexOf('class="impact-file-list"');
    const nodesAt = html.indexOf('class="section-title">波及节点');
    expect(baselineAt).toBeGreaterThan(-1);
    expect(baselineAt).toBeLessThan(depthAt);
    expect(depthAt).toBeLessThan(summaryAt);
    expect(summaryAt).toBeLessThan(filesAt);
    expect(filesAt).toBeLessThan(nodesAt);
    // 两个操作震源的按钮放在同一动作行里：取震源（主）在左，清空震源（次）在右。
    const actionsAt = html.indexOf('class="impact-source-actions"');
    expect(actionsAt).toBeGreaterThan(baselineAt);
    expect(actionsAt).toBeLessThan(depthAt);
    expect(html).toContain('class="ui-button ui-button-primary is-sm impact-diff-run"');
    expect(html).toContain('class="ui-button ui-button-secondary is-sm impact-selected-clear"');
    expect(actionsAt).toBeLessThan(html.indexOf("按 diff 取震源"));
    expect(html.indexOf("按 diff 取震源")).toBeLessThan(html.indexOf("清空震源"));
    // 清空不再散落在下方已选震源行。
    expect(html.indexOf("已选 1 个震源")).toBeGreaterThan(html.indexOf("清空震源"));

    // 无节点匹配的文件也保持同样的右对齐口径：`— · 处数`。
    const unmatched = renderToStaticMarkup(
      <ImpactPanel
        client={client}
        data={{ ...overlay, files: [{ file: "src/unknown.ts", sites: 4 }], nodes: [] }}
        loading={false}
        error={null}
        targets={[]}
        depth={2}
        onDepth={noop}
        onUseDiff={noop}
        onNode={noop}
        onSource={noop}
      />,
    );
    expect(unmatched).toContain("— · 4");

    expect(html).toContain("未暂存");
    expect(html).toContain("相对 HEAD");
    expect(html).toContain(">commit 区间<");
    expect(html).toContain('title="commit 区间 base..head：两个提交区间内的改动"');
    expect(html).toMatch(/aria-pressed="true"[^>]*title="git diff：工作区相对暂存区的未暂存改动"[^>]*>未暂存/);
    expect(html).toContain("按 diff 取震源");
    expect(html).toContain("d1");
    expect(html).toContain("d2");
    expect(html).toContain('class="selected"');
    expect(html).toContain("2 节点 · 2 文件");
    // 受影响文件为紧凑单行：短文件名在左，右对齐深度 · 处数；完整路径放 title。
    expect(html).toContain('<button type="button" class="impact-file-row" title="src/orders.rs">');
    expect(html).toContain('<strong class="impact-file-name">orders.rs</strong>');
    expect(html).toContain("d0 · 1");
    expect(html).toContain('<button type="button" class="impact-file-row" title="src/cancel.rs">');
    expect(html).toContain('<strong class="impact-file-name">cancel.rs</strong>');
    expect(html).toContain("d1 · 9");
    expect(html).not.toContain(">file:src/");
    expect(html).not.toContain(">src/cancel.rs<");
  });

  it("删除内层重复标题/关闭按钮；震源列表默认折叠成 1 行，不渲染胶囊墙", () => {
    const html = renderToStaticMarkup(
      <ImpactPanel
        client={client}
        data={overlay}
        loading={false}
        error={null}
        targets={["table:orders", "file:web/src/components/UserProfileLongFile.tsx"]}
        depth={2}
        onDepth={noop}
        onUseDiff={noop}
        onAddTarget={noop}
        onRemoveTarget={noop}
        onClearTargets={noop}
        onNode={noop}
        onSource={noop}
      />,
    );
    expect(html).not.toContain("impact-panel-head");
    expect(html).not.toContain("关闭影响面");
    expect(html).not.toContain("impact-close");
    expect(html).not.toContain("impact-panel-targets");
    expect(html).not.toContain('class="impact-target-chip');
    expect(html).not.toContain('class="impact-target-form"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('<span aria-hidden="true">▸</span> 已选 2 个震源');
    expect(html).toContain('class="ui-button ui-button-secondary is-sm impact-selected-clear"');
    expect(html).toContain(">清空震源</button>");
  });

  it("展开后才出现可编辑震源列表：去掉 file: 前缀、完整路径放 title、可移除", () => {
    const html = renderToStaticMarkup(
      <ImpactPanel
        client={client}
        data={overlay}
        loading={false}
        error={null}
        targets={["table:orders", "file:web/src/components/UserProfileLongFile.tsx"]}
        depth={2}
        onDepth={noop}
        onUseDiff={noop}
        onAddTarget={noop}
        onRemoveTarget={noop}
        onClearTargets={noop}
        defaultTargetsOpen
        onNode={noop}
        onSource={noop}
      />,
    );
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('aria-label="搜索震源"');
    expect(html).toContain('placeholder="搜索符号或文件"');
    expect(html).not.toContain('placeholder="符号 / 表 / 文件 ID"');
    expect(html).toContain('class="impact-target-list"');
    expect(html).toContain('<code>web/src/components/UserProfileLongFile.tsx</code>');
    expect(html).not.toContain("<code>file:web/");
    expect(html).toContain('title="file:web/src/components/UserProfileLongFile.tsx"');
    expect(html).toContain('aria-label="移除震源 table:orders"');
    expect(html).toContain("已选 2 个震源");
    expect(html).not.toContain("aria-label=\"关闭影响面\"");
  });

  it("没有震源时给出摘要与列表空态；diff 忙碌/失败/提示均有独立反馈", () => {
    const html = renderToStaticMarkup(
      <ImpactPanel
        client={client}
        data={null}
        loading={false}
        error="boom"
        targets={[]}
        depth={1}
        onDepth={noop}
        onUseDiff={noop}
        diffLoading
        diffError="bad range"
        diffNote="该基线没有改动文件"
        onNode={noop}
        onSource={noop}
      />,
    );
    expect(html).toContain("尚无波及结果");
    expect(html).toContain("已选 0 个震源");
    expect(html).toContain("清空震源");
    expect(html).toContain("读取 diff…");
    // 波及加载态不挤在深度分段控件里：改为极细进度条 + 无障碍状态，不出现文字堆叠。
    const loadingHtml = renderToStaticMarkup(
      <ImpactPanel
        client={client}
        data={overlay}
        loading
        error={null}
        targets={["table:orders"]}
        depth={2}
        onDepth={noop}
        onUseDiff={noop}
        onNode={noop}
        onSource={noop}
      />,
    );
    expect(loadingHtml).toContain('class="impact-loading-track"');
    expect(loadingHtml).toContain('role="progressbar" aria-label="正在计算波及…"');
    expect(loadingHtml).not.toContain("impact-depth-loading");
    expect(loadingHtml).not.toContain("计算中</span>");
    expect(html).toContain("git diff 失败：bad range");
    expect(html).toContain("该基线没有改动文件");
    expect(html).toContain("影响面查询失败：boom");
    expect(html).toContain("先选择震源。");
  });

  it("受影响文件名/深度纯函数：去掉 file: 前缀、取最小深度", () => {
    expect(impactFileName("file:web/src/components/App.tsx")).toBe("App.tsx");
    expect(impactFileName("src\\orders.rs")).toBe("orders.rs");
    expect(impactFileName("src/orders.rs")).toBe("orders.rs");
    expect(impactFileDepth(overlay, "src/cancel.rs")).toBe(1);
    expect(impactFileDepth(overlay, "file:src/orders.rs")).toBe(0);
    expect(impactFileDepth(overlay, "src/missing.rs")).toBeNull();
  });
});
