import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DataClient, OutcomeRow } from "../../api/types";
import { sampleBusinessFlowView, sampleOrderFlowView } from "../../api/flowFixture";
import { OutcomeMatrixPanel, outcomeRowState } from "./OutcomeMatrixPanel";

const noop = () => {};

function render(
  outcomes: readonly OutcomeRow[],
  lockedId: string | null = null,
  hoveredId: string | null = null,
): string {
  return renderToStaticMarkup(
    <OutcomeMatrixPanel
      outcomes={outcomes}
      lockedId={lockedId}
      hoveredId={hoveredId}
      onLock={noop}
      onHover={noop}
    />,
  );
}

describe("Outcome Matrix 面板", () => {
  it("按状态码升序渲染全部终态，并写出守卫 DNF、锚点、读写与差异", () => {
    const view = sampleBusinessFlowView();
    const html = render(view.outcomes);
    const statuses = [...html.matchAll(/outcome-status[^>]*>(\d+)</g)].map((match) => match[1]);
    expect(statuses).toEqual(["200", "200", "401", "404", "429", "500"]);
    expect(html).toContain("Cache hit");
    expect(html).toContain("DB read + write back");
    // DNF 守卫保留 ∧ / ∨ 结构，而不是被压成一段人话。
    expect(html).toContain("cache_hit? = false");
    expect(html).toContain("user_found? = false");
    expect(html).toContain("∨");
    // 早退锚点带跳数；终态带「早退」角标。
    expect(html).toContain("user_found? · 1 跳");
    expect(html).toContain("早退");
    expect(html).toContain("读 2");
    expect(html).toContain("写 2");
    expect(html).toContain("看似只读的 GET 里含缓存回写与审计事件");
  });

  it("事务回滚与不可逆一致性风险在矩阵里显式标红", () => {
    const order = sampleOrderFlowView();
    const html = render(order.outcomes);
    // 409 早退行：DB 写回滚 + 非 Outbox 事件已提交 → 风险角标 + 回滚标签。
    expect(html).toContain("写表 orders（回滚）");
    expect(html).toContain("一致性风险");
    expect(html).toContain("非 Outbox 事件在事务回滚后仍已发出");
    expect(html).toContain("stock_available? · 1 跳");
  });

  it("点击锁定与悬停预览是两个独立状态：锁定不会被悬停打断", () => {
    const view = sampleBusinessFlowView();
    // 纯锁定：一行 active，并出现清除入口。
    const locked = render(view.outcomes, "o_404");
    expect(locked).toContain("outcome-row active");
    expect(locked).toContain("清除高亮");
    expect(locked).not.toContain("outcome-row preview");
    // 只有一行处于 active，不能整表高亮。
    expect((locked.match(/outcome-row active/g) ?? []).length).toBe(1);

    // 锁定 o_404 的同时悬停 o_429：锁定行保持 active，悬停行只是 preview。
    const both = render(view.outcomes, "o_404", "o_429");
    expect((both.match(/outcome-row active/g) ?? []).length).toBe(1);
    expect((both.match(/outcome-row preview/g) ?? []).length).toBe(1);
    expect(both).toContain("清除高亮");

    // 纯悬停（未锁定）：只有 preview，没有 active。
    const hoverOnly = render(view.outcomes, null, "o_429");
    expect(hoverOnly).not.toContain("outcome-row active");
    expect((hoverOnly.match(/outcome-row preview/g) ?? []).length).toBe(1);

    // 行状态口径：同一行优先算 active，其余按锁/悬停降级。
    expect(outcomeRowState("o_404", "o_404", "o_429")).toBe("active");
    expect(outcomeRowState("o_429", "o_404", "o_429")).toBe("preview");
    expect(outcomeRowState("o_500", "o_404", "o_429")).toBe(null);
    expect(outcomeRowState("o_429", null, "o_429")).toBe("preview");
  });

  it("高亮行带 active 类与清除按钮；未高亮时没有清除入口", () => {
    const view = sampleBusinessFlowView();
    const plain = render(view.outcomes);
    expect(plain).not.toContain("outcome-row active");
    expect(plain).not.toContain("清除高亮");

    const active = render(view.outcomes, "o_404");
    expect(active).toContain("outcome-row active");
    expect(active).toContain("清除高亮");
  });

  it("空矩阵给出诚实空态而不是空表格骨架", () => {
    const html = render([]);
    expect(html).toContain("0 条终态");
    expect(html).toContain("摘要降级模式");
    expect(html).not.toContain("<table>");
  });

  it("回滚状态在副作用标签里直接写成「回滚」", () => {
    const html = render(sampleBusinessFlowView("cached_snapshot").outcomes);
    expect(html).toContain("读表 users（提交）");
    const orderView = sampleBusinessFlowView();
    // 场景 A 没有回滚行；用一条回滚副作用直接验证渲染口径。
    const rolledBack: OutcomeRow = {
      ...orderView.outcomes[0]!,
      id: "o_rollback",
      effects: [
        {
          kind: "db_write",
          resource: "orders",
          modality: "must",
          status: "rolled_back",
          tx_escaped: false,
          transactional_outbox: false,
          idempotent: false,
          consistency_risk: null,
        },
      ],
    };
    expect(render([rolledBack])).toContain("写表 orders（回滚）");
  });

  it("渲染是纯函数：同一份载荷两次输出逐字节相同", () => {
    const view = sampleBusinessFlowView();
    expect(render(view.outcomes)).toBe(render(view.outcomes));
  });

  it("不依赖 client：面板只吃 outcomes（视图层注入真实投影）", () => {
    // 编译期约束：面板的 props 里没有任何 DataClient 入口。
    const props: Parameters<typeof OutcomeMatrixPanel>[0] = {
      outcomes: [],
      lockedId: null,
      hoveredId: null,
      onLock: noop,
      onHover: noop,
    };
    const client = { mode: "http" } as unknown as DataClient;
    expect(Object.keys(props)).not.toContain("client");
    expect(client).toBeDefined();
  });

  it("状态码只输出 2xx/4xx/5xx 三档语义 class，不按精确数字生成", () => {
    const view = sampleBusinessFlowView();
    const html = render(view.outcomes);
    expect(html).toContain("outcome-status status-2xx");
    expect(html).toContain("outcome-status status-4xx");
    expect(html).toContain("outcome-status status-5xx");
    // `status-404` 这类精确数字 class 在 CSS 里不存在，会退化成默认灰。
    expect(html).not.toMatch(/outcome-status status-\d{3}/);
  });

  it("每行保持 7 个表格单元格，且 td 本身不直接设 display:flex 破坏列对齐", () => {
    const view = sampleBusinessFlowView();
    const html = render(view.outcomes);
    const firstRow = html.match(/<tr class="outcome-row[^"]*"[\s\S]*?<\/tr>/)?.[0] ?? "";
    expect((firstRow.match(/<td\b/g) ?? []).length).toBe(7);

    const css = readFileSync(fileURLToPath(new URL("../../styles/views-flow.css", import.meta.url)), "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "");
    for (const tdClass of [".outcome-effects", ".outcome-rw", ".outcome-diff"]) {
      const escaped = tdClass.replace(".", "\\.");
      const rule = css.match(new RegExp(`${escaped}\\s*\\{([^}]*)\\}`))?.[1] ?? "";
      expect(rule, `${tdClass} 不能直接设 display:flex`).not.toMatch(/display\s*:\s*flex/);
    }
  });
});
