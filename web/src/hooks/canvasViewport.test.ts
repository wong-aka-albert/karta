import { describe, expect, it } from "vitest";
import { isSpacePanShortcut, SPACE_PAN_CLASS } from "./canvasViewport";

function key(code: string, target: EventTarget | null = null): Pick<KeyboardEvent, "code" | "target"> {
  return { code, target };
}

describe("空格平移", () => {
  it("只认 Space，不抢输入框/按钮里的空格", () => {
    expect(isSpacePanShortcut(key("Space"))).toBe(true);
    expect(isSpacePanShortcut(key("Enter"))).toBe(false);

    const editable = { closest: () => ({}) } as unknown as EventTarget;
    expect(isSpacePanShortcut(key("Space", editable))).toBe(false);

    const plainNode = { closest: () => null } as unknown as EventTarget;
    expect(isSpacePanShortcut(key("Space", plainNode))).toBe(true);
  });

  it("画布类名稳定（CSS 光标规则依赖它）", () => {
    expect(SPACE_PAN_CLASS).toBe("space-pan");
  });
});