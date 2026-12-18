import { describe, expect, it } from "vitest";
import { LatestRequest } from "./race";

describe("LatestRequest", () => {
  it("Worker 竞态中丢弃旧结果与乱序旧请求", () => {
    const latest = new LatestRequest();
    const first = latest.begin();
    const second = latest.begin();
    latest.start(second);
    expect(latest.isLatest(first)).toBe(false);
    expect(latest.isLatest(second)).toBe(true);
    latest.start(first);
    expect(latest.isLatest(second)).toBe(true);
    latest.invalidate();
    expect(latest.isLatest(second)).toBe(false);
  });
});
