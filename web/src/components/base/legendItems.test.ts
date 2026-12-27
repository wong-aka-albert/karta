import { describe, expect, it } from "vitest";
import type { LegendItem } from "./CanvasLegend";
import {
  ARCH_LEGEND_ITEMS,
  DOMAIN_LEGEND_ITEMS,
  FLOW_LEGEND_ITEMS,
  LOCAL_TOPOLOGY_LEGEND_ITEMS,
} from "./legendItems";
import * as legendItems from "./legendItems";

/** 与 `CanvasLegend` 中 swatch 实际渲染的符号保持一致。 */
function swatchSymbol(item: LegendItem): string {
  switch (item.swatch) {
    case "cycle": return "↺";
    case "diamond": return "◆";
    case "hollow": return "△";
    case "text": return item.symbol ?? "·";
    default: return "";
  }
}

const groups = [
  ["架构", ARCH_LEGEND_ITEMS],
  ["执行流", FLOW_LEGEND_ITEMS],
  ["领域模型", DOMAIN_LEGEND_ITEMS],
  ["局部拓扑", LOCAL_TOPOLOGY_LEGEND_ITEMS],
] as const;

describe("画布图例文案", () => {
  it("label 不再重复 swatch 已经渲染的符号", () => {
    for (const [name, items] of groups) {
      for (const item of items) {
        const symbol = swatchSymbol(item);
        if (!symbol) continue;
        expect(`${name}:${item.label}`).not.toContain(`${symbol} ${symbol}`);
        expect(`${name}:${item.label.startsWith(symbol)}`).toBe(`${name}:false`);
      }
    }
  });

  it("同一组图例没有重复条目", () => {
    for (const [name, items] of groups) {
      const labels = items.map((item) => item.label);
      expect(new Set(labels).size, name).toBe(labels.length);
    }
  });

  it("只导出在用画布的 11 组图例：旧聚类与反射图例组已随视图一起移除", () => {
    const exported = Object.keys(legendItems).filter((name) => name.endsWith("_LEGEND_ITEMS")).sort();
    expect(exported).toEqual([
      "ARCH_LEGEND_ITEMS",
      "BUTTERFLY_LEGEND_ITEMS",
      "CONTRACTS_LEGEND_ITEMS",
      "DATA_MODEL_LEGEND_ITEMS",
      "DOMAIN_LEGEND_ITEMS",
      "DSM_LEGEND_ITEMS",
      "EVENTS_LEGEND_ITEMS",
      "FLOW_LEGEND_ITEMS",
      "LOCAL_TOPOLOGY_LEGEND_ITEMS",
      "PATH_LEGEND_ITEMS",
      "TREEMAP_LEGEND_ITEMS",
    ]);
    // 删除旧图例后模块里不再残留指向已下线条目的导出。
    expect(Object.keys(legendItems).filter((name) => /^(cluster|reflex)/i.test(name))).toEqual([]);
  });

  it("符号关系图例方位跟随分层方向", () => {
    const horizontal = legendItems.butterflyLegendItems("RIGHT");
    const vertical = legendItems.butterflyLegendItems("DOWN");
    expect(horizontal.at(-1)?.label).toContain("左 = 调用方");
    expect(horizontal.at(-1)?.label).toContain("右 = 被调方");
    expect(vertical.at(-1)?.label).toContain("上 = 调用方");
    expect(vertical.at(-1)?.label).toContain("下 = 被调方");
    expect(vertical.slice(0, -1)).toEqual(horizontal.slice(0, -1));
  });

  it("循环依赖用红色实线色条，不是 ↺ 符号", () => {
    const cycle = ARCH_LEGEND_ITEMS.find((item) => item.label.includes("循环依赖"));
    expect(cycle).toEqual({ swatch: "solid", color: "var(--sem-risk)", label: "红色 = 循环依赖" });
    // 执行流里的 ↺ 是「回到上层」的调用语义，保留 cycle 符号。
    expect(FLOW_LEGEND_ITEMS.some((item) => item.swatch === "cycle")).toBe(true);
  });
});