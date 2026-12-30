import { describe, expect, it } from "vitest";
import { NavHistory } from "./navHistory";
import { defaultRecipe, type ViewRecipe } from "./recipe";
import { serializeRecipe } from "./recipeUrl";

describe("NavHistory", () => {
  it("支持后退、前进与分叉截断", () => {
    const history = new NavHistory("A");
    history.push("B");
    history.push("C");
    expect(history.back()).toBe("B");
    expect(history.forward()).toBe("C");
    expect(history.back()).toBe("B");
    history.push("D");
    expect(history.value).toBe("D");
    expect(history.canForward).toBe(false);
    expect(history.forward()).toBe("D");
    expect(history.back()).toBe("B");
    expect(history.back()).toBe("A");
    expect(history.back()).toBe("A");
  });

  it("通用配方栈可逐级后退，重复配方不会制造假历史", () => {
    const hub = { ...defaultRecipe(), view: "butterfly" as const };
    const focusA = { ...hub, focus: "file:a.rs::a" };
    const focusB = { ...hub, focus: "file:b.rs::b" };
    const equals = (left: typeof hub, right: typeof hub) => (
      serializeRecipe(left) === serializeRecipe(right)
    );
    const history = new NavHistory(hub, equals);

    history.push(focusA);
    history.push({ ...focusA });
    history.push(focusB);
    expect(history.back().focus).toBe(focusA.focus);
    expect(history.back().focus).toBeNull();
    expect(history.canBack).toBe(false);

    const direct = new NavHistory<typeof hub>(focusA, equals);
    expect(direct.canBack).toBe(false);
    direct.push(hub);
    expect(direct.value.focus).toBeNull();
    expect(direct.back().focus).toBe(focusA.focus);
  });

  it("统一 Flow 的四层定位、数据模型与跨视图焦点均可后退/前进；旧搜索碎片不污染历史", () => {
    const overview = { ...defaultRecipe(), view: "flow" as const, flowLevel: "overview" as const };
    const group = { ...overview, flowLevel: "group" as const, flowGroup: "route:orders" };
    const entry = { ...overview, flowLevel: "entry" as const, focus: "handler:orders.create", flowGroup: "route:orders" };
    const data = { ...overview, view: "data_model" as const, dataDisplay: "table" as const, dataFocusTable: "table:orders" };
    const history = new NavHistory<ViewRecipe>(
      overview,
      (left, right) => serializeRecipe(left) === serializeRecipe(right),
    );
    history.push(group);
    history.push(entry);
    history.push(data);
    expect(history.back()).toEqual(entry);
    expect(history.back()).toEqual(group);
    expect(history.back()).toEqual(overview);
    expect(history.forward()).toEqual(group);
    expect(history.forward()).toEqual(entry);
    expect(history.forward()).toEqual(data);

    const events = { ...overview, flowLevel: "events" as const, flowTopic: "event:kafka:orders" };
    history.push(events);
    expect(history.back()).toEqual(data);
    expect(history.forward()).toEqual(events);

    // 旧的纯前端搜索字段已不序列化，不能制造假历史分叉。
    const searched = { ...events, eventsSearch: "created" };
    history.push(searched);
    expect(history.value).toEqual(events);
    expect(history.back()).toEqual(data);
    expect(history.forward()).toEqual(events);
  });
});
