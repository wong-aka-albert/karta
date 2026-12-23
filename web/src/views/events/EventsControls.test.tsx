import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { richEventsFixture } from "./eventsFixture";
import { EventsControls, eventParseOptionsDirty } from "./EventsControls";

type HostProps = Record<string, unknown> & { children?: ReactNode };

function hostElements(node: ReactNode): Array<ReactElement<HostProps>> {
  if (Array.isArray(node)) return node.flatMap(hostElements);
  if (!isValidElement(node)) return [];
  const element = node as ReactElement<HostProps>;
  const self = typeof element.type === "string" ? [element] : [];
  return [...self, ...hostElements(element.props.children)];
}

function textOf(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (!isValidElement(node)) return "";
  return textOf((node as ReactElement<HostProps>).props.children);
}

function renderControls(
  recipeOverrides: Partial<ViewRecipe> = {},
  callbacks: { onRecipe?: (r: ViewRecipe) => void; onFilters?: (f: ViewRecipe["filters"]) => void } = {},
  view = richEventsFixture,
) {
  const recipe: ViewRecipe = {
    ...defaultRecipe(),
    view: "events",
    ...recipeOverrides,
  };
  const element = EventsControls({
    view,
    recipe,
    onRecipe: callbacks.onRecipe ?? (() => {}),
    ...(callbacks.onFilters ? { onFilters: callbacks.onFilters } : {}),
  });
  return { element, html: renderToStaticMarkup(element) };
}

describe("EventsControls 自治左栏", () => {
  it("唯一模糊搜索框 + 单行通道目录，绝不含主题前缀、作用域或 limit 输入", () => {
    const { element, html } = renderControls({ eventsSearch: "order" });
    const textInputs = hostElements(element).filter(
      (node) => node.type === "input" && node.props.type === "text",
    );
    expect(textInputs).toHaveLength(1);
    expect(textInputs[0]!.props.placeholder).toContain("Topic");
    expect(html).not.toContain('type="number"');
    expect(html).not.toContain("主题前缀");
    expect(html).not.toContain("作用域");
    expect(html).not.toContain("通道上限");
    expect(html).not.toContain('type="search"');

    // 搜索命中目录只剩两个 order 通道，且行配置 nowrap 单行省略
    const rows = hostElements(element).filter(
      (node) => node.type === "button" && String(node.props.className ?? "").includes("events-channel-row"),
    );
    expect(rows.map((row) => textOf(row))).toHaveLength(2);
    expect(textOf(rows[0])).toContain("order.created");
    expect(textOf(rows[1])).toContain("order.shipped");
    expect(html).not.toContain("payment.refunded");
    for (const row of rows) {
      expect((row.props.style as Record<string, unknown>).whiteSpace).toBe("nowrap");
    }
  });

  it("搜索输入与单 × 清除写 eventsSearch；目录点击写 eventChannel", () => {
    const recipes: ViewRecipe[] = [];
    const onRecipe = (next: ViewRecipe): void => { recipes.push(next); };
    const base = { ...defaultRecipe(), view: "events" as const, eventChannel: "event:keep" };
    const element = EventsControls({ view: richEventsFixture, recipe: base, onRecipe });

    const input = hostElements(element).find((node) => node.type === "input" && node.props.type === "text")!;
    (input.props.onChange as (e: { target: { value: string } }) => void)({ target: { value: "refund" } });
    expect(recipes[0]).toEqual({ ...base, eventsSearch: "refund" });

    const { element: withSearch, html: searchHtml } = renderControls({ eventsSearch: "order" }, { onRecipe });
    expect(searchHtml).toContain('aria-label="清除事件搜索"');
    const clearBtn = hostElements(withSearch).find(
      (node) => node.type === "button" && node.props["aria-label"] === "清除事件搜索",
    )!;
    (clearBtn.props.onClick as () => void)();
    expect(recipes.at(-1)!.eventsSearch).toBe("");

    const { element: clickedTree, html: emptyClearHtml } = renderControls({ eventsSearch: "" }, { onRecipe });
    expect(emptyClearHtml).not.toContain('aria-label="清除事件搜索"');
    const row = hostElements(clickedTree).find(
      (node) => node.type === "button"
        && String(node.props.className ?? "").includes("events-channel-row")
        && textOf(node).includes("payment.refunded"),
    )!;
    (row.props.onClick as () => void)();
    expect(recipes.at(-1)).toEqual({ ...base, eventsSearch: "", eventChannel: "event:nats:payment.refunded" });
  });

  it("只显示真实命中的 Broker 与未消费/孤立订阅芯片，点击切换对应 recipe 字段", () => {
    const { html } = renderControls();
    expect(html).toContain('data-broker="kafka"');
    expect(html).toContain('data-broker="nats"');
    expect(html).not.toContain('data-broker="amqp"');
    expect(html).not.toContain('data-broker="redis"');
    expect(html).not.toContain('data-broker="bus"');
    expect(html).toContain('data-health="unconsumed"');
    expect(html).toContain('data-health="orphan_consumer"');
    expect(html).toContain("未消费");
    expect(html).toContain("孤立订阅");
    expect(html).not.toContain('data-health="connected"');

    const recipes: ViewRecipe[] = [];
    const onRecipe = (next: ViewRecipe): void => { recipes.push(next); };
    const { element } = renderControls({}, { onRecipe });
    const kafkaChip = hostElements(element).find(
      (node) => node.props["data-broker"] === "kafka",
    )!;
    (kafkaChip.props.onClick as () => void)();
    expect(recipes.at(-1)!.eventsBrokers).toEqual(["kafka"]);

    const unconsumedChip = hostElements(element).find(
      (node) => node.props["data-health"] === "unconsumed",
    )!;
    (unconsumedChip.props.onClick as () => void)();
    expect(recipes.at(-1)!.eventsHealth).toEqual(["unconsumed"]);

    // 只有已联通通道的视图不出现未消费/孤立订阅芯片；激活态芯片即使被筛到 0 也保留可取消
    const onlyConnected = {
      ...richEventsFixture,
      channels: [richEventsFixture.channels[0]!],
    };
    expect(renderControls({}, {}, onlyConnected).html).not.toContain('data-health="unconsumed"');
    const activeZero = renderControls({ eventsHealth: ["unconsumed"] }, {}, onlyConnected);
    expect(activeZero.html).toContain('data-health="unconsumed"');
    expect(eventParseOptionsDirty({ eventsHideTests: true }, defaultRecipe().filters)).toBe(false);
  });

  it("底部默认折叠解析选项只放排除测试与只看精确连线；搜索词不触发已调整", () => {
    const { element, html } = renderControls({ eventsSearch: "order" });
    const details = hostElements(element).find((node) => node.type === "details")!;
    expect(details.props.open).toBeUndefined();
    const checkboxes = hostElements(element).filter(
      (node) => node.type === "input" && node.props.type === "checkbox",
    );
    expect(checkboxes).toHaveLength(2);
    expect(html).toContain("排除测试");
    expect(html).toContain("只看精确连线");
    expect(html).not.toContain("已调整");
    expect(html).not.toContain("恢复默认");

    const onFilters = vi.fn();
    const onRecipe = vi.fn();
    const { element: dirtyTree, html: dirtyHtml } = renderControls(
      { eventsSearch: "order", eventsHideTests: false },
      { onFilters, onRecipe },
    );
    expect(dirtyHtml).toContain("解析选项 · 已调整");
    const cleanCheckboxes = hostElements(dirtyTree).filter(
      (node) => node.type === "input" && node.props.type === "checkbox",
    );
    // 只看精确连线走 filters.extracted_only
    (cleanCheckboxes[1]!.props.onChange as (e: { target: { checked: boolean } }) => void)({
      target: { checked: true },
    });
    expect(onFilters).toHaveBeenCalledWith({ ...defaultRecipe().filters, extracted_only: true });
    expect(onRecipe).not.toHaveBeenCalled();

    // 恢复默认原子重置两个开关且不碰搜索词
    (hostElements(dirtyTree).find((node) => node.type === "button" && textOf(node) === "恢复默认")!
      .props.onClick as () => void)();
    const lastRecipe = onRecipe.mock.calls.at(-1)?.[0] as ViewRecipe;
    expect(lastRecipe.eventsHideTests).toBe(true);
    expect(lastRecipe.filters.extracted_only).toBe(false);
    expect(lastRecipe.eventsSearch).toBe("order");
  });
});
