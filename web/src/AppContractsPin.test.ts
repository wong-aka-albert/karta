import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  contractHoverScopeKey,
  planContractPinAction,
  type ContractPinAction,
} from "./App";

describe("App L2 锁定状态与右栏 token 决策", () => {
  it("scope key 只在 view/display/group/endpoint 变化时改变，搜索与信号筛选不改 scope", () => {
    const base = {
      view: "contracts" as const,
      contractDisplay: "group" as const,
      contractGroup: "group-a",
      contractEndpoint: null,
    };
    const key = contractHoverScopeKey(base);
    expect(contractHoverScopeKey({ ...base })).toBe(key);
    expect(contractHoverScopeKey({ ...base, contractDisplay: "endpoint", contractEndpoint: "ep-1" })).not.toBe(key);
    expect(contractHoverScopeKey({ ...base, contractGroup: "group-b" })).not.toBe(key);
    expect(contractHoverScopeKey({ ...base, view: "data_model" })).not.toBe(key);
    expect(contractHoverScopeKey({ ...base, contractEndpoint: "ep-stale" })).not.toBe(key);
  });

  it("pin endpoint 只增 audit（切 Tab 1 接口档案）；pin downstream 不增 token；clear 增 audit 并清残留 hover；scope reset 不增", () => {
    expect(planContractPinAction({ type: "pin", id: "ep-1", kind: "endpoint" })).toEqual({
      pinnedNodeId: "ep-1",
      bumpAudit: true,
      bumpEvidence: false,
      clearHover: false,
    });
    expect(planContractPinAction({ type: "pin", id: "svc-1", kind: "downstream" })).toEqual({
      pinnedNodeId: "svc-1",
      bumpAudit: false,
      bumpEvidence: false,
      clearHover: false,
    });
    expect(planContractPinAction({ type: "clear" })).toEqual({
      pinnedNodeId: null,
      bumpAudit: true,
      bumpEvidence: false,
      clearHover: true,
    });
    expect(planContractPinAction({ type: "scope-reset" })).toEqual({
      pinnedNodeId: null,
      bumpAudit: false,
      bumpEvidence: false,
      clearHover: true,
    });

    let state = { pinnedNodeId: null as string | null, audit: 0, evidence: 0, hover: null as string | null };
    const apply = (action: ContractPinAction) => {
      const plan = planContractPinAction(action);
      state = {
        pinnedNodeId: plan.pinnedNodeId !== undefined ? plan.pinnedNodeId : state.pinnedNodeId,
        hover: plan.clearHover ? null : state.hover,
        audit: state.audit + (plan.bumpAudit ? 1 : 0),
        evidence: state.evidence + (plan.bumpEvidence ? 1 : 0),
      };
    };

    apply({ type: "pin", id: "svc-1", kind: "downstream" });
    state.evidence += 1; // 随后的 env.onNode 增 evidence token
    expect(state).toEqual({ pinnedNodeId: "svc-1", hover: null, audit: 0, evidence: 1 });

    apply({ type: "clear" });
    expect(state).toEqual({ pinnedNodeId: null, hover: null, audit: 1, evidence: 1 });

    apply({ type: "pin", id: "ep-1", kind: "endpoint" });
    state.hover = "ep-1"; // 右栏行 click 后列表 unmount，残留 hover 必须在 clear 时一并清掉
    expect(state).toEqual({ pinnedNodeId: "ep-1", hover: "ep-1", audit: 2, evidence: 1 });

    apply({ type: "clear" });
    expect(state).toEqual({ pinnedNodeId: null, hover: null, audit: 3, evidence: 1 });

    apply({ type: "pin", id: "ep-1", kind: "endpoint" });
    apply({ type: "scope-reset" }); // 进 L3 / 切组由 scope effect 清 pin，不额外抢 audit
    expect(state).toEqual({ pinnedNodeId: null, hover: null, audit: 4, evidence: 1 });
  });

  it("App 将 pinned 与四个回调交给唯一 registry env，静默 inspect 复用 chooseNode 且不碰 token", () => {
    const source = readFileSync(fileURLToPath(new URL("./App.tsx", import.meta.url)), "utf8");
    for (const token of [
      "contractPinnedNodeId,",
      "onContractPinNode,",
      "onClearContractPinnedNode,",
      "onContractInspectNode,",
    ]) expect(source).toContain(token);
    const start = source.indexOf("const onContractInspectNode = useCallback");
    const end = source.indexOf("const chooseEdge", start);
    expect(start).toBeGreaterThan(-1);
    expect(end).toBeGreaterThan(start);
    const body = source.slice(start, end);
    expect(body).toContain("chooseNode(node)");
    expect(body).not.toContain("setInspectorEvidenceFocus");
    expect(body).not.toContain("setInspectorAuditFocus");
  });
});
