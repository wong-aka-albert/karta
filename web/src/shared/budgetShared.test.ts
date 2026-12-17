import { describe, expect, it } from "vitest";
import { budgetGate, budgetStatusOf, warnMessage } from "./budgetShared";

describe("预算档位判定", () => {
  it("软护栏边界：=== soft 放行，soft + 1 给 warn", () => {
    expect(budgetStatusOf(400, 400, 1_200)).toBe("allow");
    expect(budgetStatusOf(401, 400, 1_200)).toBe("warn");
  });

  it("硬护栏边界：=== hard 仍是 warn，hard + 1 才 block", () => {
    expect(budgetStatusOf(1_200, 400, 1_200)).toBe("warn");
    expect(budgetStatusOf(1_201, 400, 1_200)).toBe("block");
  });
});

describe("视图渲染闸门", () => {
  it("无评估/allow 直接渲染，warn 未确认给确认条，block 没有强制出口", () => {
    expect(budgetGate(null, false)).toBe("render");
    expect(budgetGate({ status: "allow", message: null }, true)).toBe("render");
    expect(budgetGate({ status: "warn", message: "原因" }, false)).toBe("confirm");
    expect(budgetGate({ status: "warn", message: "原因" }, true)).toBe("render");
    // 硬护栏不给「仍然渲染」：[confirmed] 为真也照样拦。
    expect(budgetGate({ status: "block", message: "原因" }, true)).toBe("block");
  });
});

describe("warn 文案", () => {
  it("多个超软护栏维度合并成一句，收窄建议只出现一次", () => {
    const single = warnMessage(["活跃节点 556（建议上限 400）"], "可仍以当前规模渲染。");
    expect(single).toBe("节点较多：活跃节点 556（建议上限 400）；可仍以当前规模渲染。");

    const both = warnMessage(
      ["活跃节点 556（建议上限 400）", "表关系边 3800（建议上限 2000）"],
      "可仍以当前规模渲染。",
    );
    expect(both).toContain("活跃节点 556");
    expect(both).toContain("表关系边 3800");
    expect(both.match(/可仍以当前规模渲染/g)).toHaveLength(1);
  });
});