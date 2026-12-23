import type { Dispatch, SetStateAction } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphDirection } from "../shared/graphDirection";
import { useGraphDirection } from "./useGraphDirection";

type Slot =
  | { kind: "state"; value: unknown; set: Dispatch<unknown> }
  | { kind: "callback"; deps: readonly unknown[]; value: (...args: never[]) => unknown };

const harness = vi.hoisted(() => ({
  slots: [] as Array<{
    kind: string;
    value?: unknown;
    deps?: readonly unknown[];
    set?: (action: unknown) => void;
  }>,
  cursor: 0,
}));

vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  return {
    ...actual,
    useState<T>(initial: T | (() => T)): [T, Dispatch<SetStateAction<T>>] {
      const index = harness.cursor++;
      let slot = harness.slots[index];
      if (!slot || slot.kind !== "state") {
        const value = typeof initial === "function" ? (initial as () => T)() : initial;
        const entry: { kind: "state"; value: T; set: (action: unknown) => void } = {
          kind: "state",
          value,
          set: (action: unknown) => {
            const current = entry.value;
            entry.value = typeof action === "function" ? (action as (prev: T) => T)(current) : action as T;
          },
        };
        harness.slots[index] = entry;
        slot = entry;
      }
      return [slot.value as T, slot.set as Dispatch<SetStateAction<T>>];
    },
    useCallback<T extends (...args: never[]) => unknown>(callback: T, deps: readonly unknown[]): T {
      const index = harness.cursor++;
      const previous = harness.slots[index] as Slot | undefined;
      if (previous?.kind === "callback"
        && previous.deps.length === deps.length
        && previous.deps.every((item, offset) => Object.is(item, deps[offset]))) {
        return previous.value as unknown as T;
      }
      harness.slots[index] = { kind: "callback", deps: [...deps], value: callback };
      return callback;
    },
  };
});

function renderDirectionHook(initial?: GraphDirection) {
  harness.cursor = 0;
  return initial === undefined ? useGraphDirection() : useGraphDirection(initial);
}

describe("useGraphDirection", () => {
  beforeEach(() => {
    harness.slots.length = 0;
    harness.cursor = 0;
  });

  it("默认 RIGHT，可指定初始方向，toggle 往返且回调引用稳定", () => {
    const first = renderDirectionHook();
    expect(first.direction).toBe("RIGHT");
    first.toggleDirection();
    const second = renderDirectionHook();
    expect(second.direction).toBe("DOWN");
    expect(second.toggleDirection).toBe(first.toggleDirection);
    expect(second.setDirection).toBe(first.setDirection);
    second.toggleDirection();
    expect(renderDirectionHook().direction).toBe("RIGHT");

    harness.slots.length = 0;
    expect(renderDirectionHook("DOWN").direction).toBe("DOWN");
  });

  it("setDirection 支持显式值与函数更新", () => {
    const first = renderDirectionHook("DOWN");
    first.setDirection("RIGHT");
    expect(renderDirectionHook().direction).toBe("RIGHT");
    first.setDirection((current) => current === "RIGHT" ? "DOWN" : "RIGHT");
    expect(renderDirectionHook().direction).toBe("DOWN");
  });
});
