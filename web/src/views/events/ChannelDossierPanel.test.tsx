import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { EventsView } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { richEventsFixture } from "./eventsFixture";
import { ChannelDossierPanel } from "./ChannelDossierPanel";

const CREATED = "event:kafka:order.created";
const SHIPPED = "event:kafka:order.shipped";
const REFUNDED = "event:nats:payment.refunded";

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

function renderPanel(recipeOverrides: Partial<ViewRecipe> = {}, view: EventsView | null = richEventsFixture) {
  const recipe: ViewRecipe = {
    ...defaultRecipe(),
    view: "events",
    eventChannel: CREATED,
    ...recipeOverrides,
  };
  const props = {
    view,
    recipe,
    onRecipe: vi.fn(),
    onNode: vi.fn(),
    onSource: vi.fn(),
  };
  const element = ChannelDossierPanel(props);
  const html = renderToStaticMarkup(element);
  return { element, html, props };
}

describe("ChannelDossierPanel 通道档案", () => {
  it("展示 Broker、完整 Topic 与全部真实发布方/消费方 file:line", () => {
    const { html } = renderPanel();
    expect(html).toContain("Kafka");
    expect(html).toContain("order.created");
    expect(html).toContain("emit_order");
    expect(html).toContain("retry_emit");
    expect(html).toContain("src/orders/publish.rs:10");
    expect(html).toContain("src/orders/retry.rs:24");
    expect(html).toContain("handle_order");
    expect(html).toContain("audit_order");
    expect(html).toContain("src/orders/consume.rs:15");
    expect(html).toContain("src/audit/listener.rs:31");
    // 不属于本通道的参与方不出现，无边孤立参与方也不出现
    expect(html).not.toContain("on_refund");
    expect(html).not.toContain("ghost_publish");
  });

  it("点击参与方节点 / 位置分别走 onNode / onSource（真实 file:line 与 ID）", () => {
    const { element, props } = renderPanel();
    const buttons = hostElements(element).filter((node) => node.type === "button");

    const nameBtn = buttons.find((b) => textOf(b) === "handle_order")!;
    (nameBtn.props.onClick as () => void)();
    expect(props.onNode).toHaveBeenCalledWith(expect.objectContaining({
      id: "src/orders/consume.rs::handle_order",
      label: "handle_order",
      file: "src/orders/consume.rs",
      line: 15,
    }));

    const locBtn = buttons.find((b) => textOf(b) === "src/orders/consume.rs:15")!;
    (locBtn.props.onClick as () => void)();
    expect(props.onSource).toHaveBeenCalledWith("src/orders/consume.rs", 15);

    // 点击 Topic 标题走通道真实 ID 的 onNode
    const topicBtn = buttons.find((b) => textOf(b) === "order.created")!;
    (topicBtn.props.onClick as () => void)();
    expect(props.onNode).toHaveBeenCalledWith(expect.objectContaining({
      id: CREATED,
      kind: "event_channel",
    }));

    // 未提供 onSource 时位置点击回退到节点证据检视
    const fallbackOnNode = vi.fn();
    const fallbackTree = ChannelDossierPanel({
      view: richEventsFixture,
      recipe: { ...defaultRecipe(), view: "events", eventChannel: CREATED },
      onRecipe: () => {},
      onNode: fallbackOnNode,
    });
    const fallbackLoc = hostElements(fallbackTree).find(
      (b) => b.type === "button" && textOf(b) === "src/orders/consume.rs:15",
    )!;
    (fallbackLoc.props.onClick as () => void)();
    expect(fallbackOnNode).toHaveBeenCalledWith(expect.objectContaining({ id: "src/orders/consume.rs::handle_order" }));
  });

  it("真实 consumer 提供展开执行流并写真实 consumer.id；发布方不提供", () => {
    const { element, props } = renderPanel();
    const buttons = hostElements(element).filter(
      (node) => node.type === "button" && textOf(node) === "展开执行流 →",
    );
    expect(buttons).toHaveLength(2);
    (buttons[0]!.props.onClick as () => void)();
    expect(props.onRecipe).toHaveBeenCalledWith(expect.objectContaining({
      view: "flow",
      focus: "src/orders/consume.rs::handle_order",
    }));

    const { element: shippedTree, props: shippedProps } = renderPanel({ eventChannel: SHIPPED });
    expect(hostElements(shippedTree).filter((n) => textOf(n) === "展开执行流 →")).toHaveLength(0);
    expect(shippedProps.onRecipe).not.toHaveBeenCalled();
  });

  it("空节不占位：无消费方不渲染消费方节，无发布方不渲染发布方节，空投影零小节", () => {
    const unconsumed = renderPanel({ eventChannel: SHIPPED });
    expect(unconsumed.html).toContain('aria-label="发布方"');
    expect(unconsumed.html).not.toContain('aria-label="消费方"');

    const orphan = renderPanel({ eventChannel: REFUNDED });
    expect(orphan.html).not.toContain('aria-label="发布方"');
    expect(orphan.html).toContain('aria-label="消费方"');
    expect(orphan.html).toContain("payment.refunded");

    const emptyView: EventsView = { ...richEventsFixture, channels: [], parties: [], edges: [] };
    const empty = renderPanel({ eventChannel: null }, emptyView);
    expect(empty.html).toContain("channel-dossier-empty");
    expect(hostElements(empty.element).filter((node) => node.type === "section")).toHaveLength(0);

    const nullView = renderPanel({}, null);
    expect(hostElements(nullView.element).filter((node) => node.type === "section")).toHaveLength(0);
  });
});
