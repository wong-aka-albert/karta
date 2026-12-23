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

  it("契约、数据模型与异步事件平级切换及跨视图焦点均可后退/前进", () => {
    const contracts = { ...defaultRecipe(), view: "contracts" as const, contractEndpoint: "endpoint:1" };
    const data = {
      ...contracts,
      view: "data_model" as const,
      dataMode: "erd" as const,
      dataFocusTable: "table:orders",
    };
    const events = {
      ...data,
      view: "events" as const,
      eventChannel: "event:kafka:orders",
    };
    const history = new NavHistory<ViewRecipe>(
      contracts,
      (left, right) => serializeRecipe(left) === serializeRecipe(right),
    );
    history.push(data);
    history.push(events);
    expect(history.back()).toEqual(data);
    expect(history.back()).toEqual(contracts);
    expect(history.forward()).toEqual(data);
    expect(history.forward()).toEqual(events);

    // 纯前端目录搜索变化也如实进入序列化配方，选中/搜索可独立前进后退。
    const searched = { ...events, eventsSearch: "created" };
    history.push(searched);
    expect(history.back().eventsSearch).toBe("");
    expect(history.forward().eventsSearch).toBe("created");
  });
});
