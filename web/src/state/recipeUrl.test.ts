import { describe, expect, it } from "vitest";
import { defaultRecipe, normalizeRecipe, type FlowLevel, type FlowSignal, type ViewRecipe } from "./recipe";
import { parseRecipe, serializeRecipe } from "./recipeUrl";
import { VIEW_CATEGORIES, isViewKind } from "./navCategories";

describe("统一 Flow URL 配方", () => {
  it("3 组 8 视图是唯一可路由集合", () => {
    expect(VIEW_CATEGORIES.map((category) => category.label)).toEqual(["结构与依赖", "业务与数据", "领域与治理"]);
    expect(VIEW_CATEGORIES.flatMap((category) => [...category.views])).toEqual([
      "architecture", "dsm", "butterfly",
      "flow", "data_model",
      "domain_governance", "treemap", "alignment",
    ]);
    for (const view of ["contracts", "events"]) {
      expect(isViewKind(view)).toBe(false);
      expect(parseRecipe(`v=${view}`).view).toBe("flow");
      expect(parseRecipe(`v=${view}`).flowLevel).toBe("overview");
    }
  });

  it("新 Flow 层级、焦点、分组、事件通道、信号、预算与开关完整往返", () => {
    for (const level of ["overview", "group", "events", "entry"] as FlowLevel[]) {
      for (const signal of [null, "dangling", "overlap", "read_write", "unconsumed", "orphan_consumer", "consistency_risk"] as Array<FlowSignal | null>) {
        const recipe: ViewRecipe = {
          ...defaultRecipe(),
          view: "flow",
          flowLevel: level,
          focus: level === "entry" ? "handler:orders.create" : null,
          flowGroup: level === "group" || level === "entry" ? "route:orders" : null,
          flowTopic: level === "events" ? "event:kafka:order.created" : null,
          flowGroupBy: "domain",
          flowSignal: signal,
          flowDepth: 5,
          flowHideTests: false,
          flowIncludeCallers: false,
          flowShowPure: true,
          filters: { ...defaultRecipe().filters, extracted_only: true },
        };
        const encoded = serializeRecipe(recipe);
        const decoded = parseRecipe(`#${encoded}`);
        const expected = normalizeRecipe({
          ...recipe,
          filters: { ...recipe.filters, relations: [...recipe.filters.relations].sort() },
        });
        expect(decoded).toEqual(expected);
        expect(serializeRecipe(decoded)).toBe(encoded);
        expect(encoded).toContain(`flow_level=${level}`);
        expect(encoded).toContain("flow_group_by=domain");
        expect(encoded).not.toContain("flow_mode");
        expect(encoded).not.toContain("position");
      }
    }
  });

  it("旧 flow_mode / contract_* / event_* 深链碎片被明确丢弃并安全回落", () => {
    const decoded = parseRecipe(
      "v=contracts&flow_mode=decision_tree&contract_group=g1&contract_endpoint=e1"
      + "&contract_display=endpoint&contract_hide_tests=0&contract_query=orders"
      + "&event_channel=event:kafka:orders&event_hide_tests=0&event_brokers=kafka&event_health=unconsumed",
    );
    expect(decoded.view).toBe("flow");
    expect(decoded.flowLevel).toBe("overview");
    expect(decoded.focus).toBeNull();
    expect(decoded.flowGroup).toBeNull();
    expect(decoded.flowTopic).toBeNull();
    expect(decoded.contractGroup).toBeNull();
    expect(decoded.contractDisplay).toBe("group");
    expect(decoded.contractHideTests).toBe(true);
    expect(decoded.eventChannel).toBeNull();
    expect(decoded.eventsHideTests).toBe(true);
    const encoded = serializeRecipe(decoded);
    for (const legacy of ["flow_mode", "contract_group", "contract_endpoint", "event_channel", "event_query", "contract_hide_tests", "event_hide_tests"]) {
      expect(encoded).not.toContain(legacy);
    }
  });

  it("非法 flow_level / flow_signal 回落默认，预算收敛在支持区间", () => {
    expect(parseRecipe("v=flow&flow_level=bogus").flowLevel).toBe("overview");
    expect(parseRecipe("v=flow&flow_signal=bogus").flowSignal).toBeNull();
    expect(parseRecipe("v=flow&flow_depth=0").flowDepth).toBe(1);
    expect(parseRecipe("v=flow&flow_depth=99").flowDepth).toBe(8);
    expect(parseRecipe("v=flow&max_nodes=1").flowNodes).toBe(10);
    expect(parseRecipe("v=flow&show_pure=maybe").flowShowPure).toBe(false);
    expect(parseRecipe("v=flow&include_callers=0").flowIncludeCallers).toBe(false);
    expect(parseRecipe("v=flow&focus=main").flowLevel).toBe("entry");
    expect(parseRecipe("").view).toBe("architecture");
  });

  it("其他活动视图与基础字段仍安全持久化，未知值回落", () => {
    const recipe: ViewRecipe = {
      ...defaultRecipe(),
      view: "butterfly",
      exploreMode: "path",
      focus: "src/lib.rs::run",
      from: "a",
      to: "b",
      expanded: ["z", "a", "a"],
      hopsIn: 3,
      hopsOut: 2,
      pathDepth: 2,
      filters: { hide_tests: false, extracted_only: true, relations: ["uses", "calls"] },
    };
    const encoded = serializeRecipe(recipe);
    const decoded = parseRecipe(`#${encoded}`);
    expect(decoded).toEqual(normalizeRecipe({
      ...recipe,
      expanded: ["a", "z"],
      filters: { ...recipe.filters, relations: ["calls", "uses"] },
    }));
    expect(serializeRecipe(decoded)).toBe(encoded);
    expect(parseRecipe("v=data_model").view).toBe("data_model");
    expect(parseRecipe("v=unknown&in=NaN&out=99&depth=99&relations=calls,invalid,calls")).toMatchObject({
      view: "architecture",
      hopsIn: 1,
      hopsOut: 3,
      pathDepth: 0,
      filters: { relations: ["calls"] },
    });
    const legacy = parseRecipe("v=domain&domain_id=order&domain_scope=src/order");
    expect(legacy.view).toBe("architecture");
    expect(serializeRecipe(legacy)).not.toContain("domain_id");
  });
});
