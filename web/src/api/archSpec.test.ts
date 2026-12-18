import { describe, expect, it } from "vitest";
import type { ArchPatchPlan } from "./archSpec";
import {
  createArchPatchPlan,
  parseArchSpec,
  patchArchSpec,
  stringifyArchSpec,
  unifiedDiff,
} from "./archSpec";

const V2 = `# 顶部中文注释：必须原样保留
version = 2
mode = "allowlist"

[discovery]
struct_weight = 0.55
lexical_weight = 0.25
cochange_weight = 0.20
cochange_half_life_days = 180
sarf_beta = 1.0
ppr_alpha = 0.25
leiden_gamma = 0.05

# Order 域的注释
[domains.order]
label = "订单"
kind = "closed"
locked = true
include_globs = ["src/order/**"]
exclude_globs = ["**/tests/**"]
pinned_files = [
  # 精确 pin 的说明也要保留
  "src/order/legacy.rs",
]
exported_api_globs = ["src/order/api/**"]
anchors = { tables = ["orders"], route_prefixes = ["/api/orders"], topics = ["order.created"] }
allowed_dependencies = [
  "core",
  { target = "billing::api", relations = ["calls", "references"] },
]

[domains.order.anchors]
# 后写表形式覆盖同名字段，和 TOML 数据模型一致
topics = ["order.paid"]

[domains.billing]
label = "账务"
include_globs = ["src/billing/**"]
allowed_dependencies = ["core"]

[domains.core]
label = "共享内核"
kind = "open"
include_globs = ["src/core/**"]

[[forbid]]
from = "core"
to = "order"
relations = ["imports"]
reason = "共享内核不得反向依赖业务"
`;

describe("archSpec v2 离线解析", () => {
  it("解析 discovery、domains、anchors、allowed_dependencies 与 forbid", () => {
    const spec = parseArchSpec(V2);
    expect(spec.version).toBe(2);
    expect(spec.mode).toBe("allowlist");
    expect(spec.discovery.leiden_gamma).toBe(0.05);
    expect(spec.domains.map((domain) => domain.id)).toEqual(["order", "billing", "core"]);
    const order = spec.domains[0]!;
    expect(order.label).toBe("订单");
    expect(order.locked).toBe(true);
    expect(order.include_globs).toEqual(["src/order/**"]);
    expect(order.pinned_files).toEqual(["src/order/legacy.rs"]);
    expect(order.anchors).toEqual({
      tables: ["orders"],
      route_prefixes: ["/api/orders"],
      topics: ["order.paid"],
    });
    expect(order.allowed_dependencies).toEqual([
      { target: "core", relations: [] },
      { target: "billing::api", relations: ["calls", "references"] },
    ]);
    expect(spec.forbid).toEqual([{
      from: "core",
      to: "order",
      relations: ["imports"],
      reason: "共享内核不得反向依赖业务",
    }]);
  });

  it("序列化后仍是合法 v2，且保持域声明顺序", () => {
    const spec = parseArchSpec(V2);
    const roundTrip = parseArchSpec(stringifyArchSpec(spec));
    expect(roundTrip).toEqual(spec);
  });

  it("解析、校验并序列化可选 parent 层级", () => {
    const grouped = `version = 2
mode = "allowlist"

[domains.core]
label = "核心"
kind = "closed"

[domains.model]
label = "模型"
parent = "core"
kind = "closed"
include_globs = ["model/**"]

[domains.view]
label = "视图"
parent = "core"
kind = "closed"
include_globs = ["view/**"]
allowed_dependencies = ["model"]
`;
    const spec = parseArchSpec(grouped);
    expect(spec.domains.map((domain) => [domain.id, domain.parent])).toEqual([
      ["core", undefined],
      ["model", "core"],
      ["view", "core"],
    ]);
    const roundTrip = parseArchSpec(stringifyArchSpec(spec));
    expect(roundTrip).toEqual(spec);
    expect(stringifyArchSpec(spec)).toContain('parent = "core"');
    expect(() => parseArchSpec(`version = 2\n[domains.a]\nparent = "ghost"\ninclude_globs = ["a/**"]`))
      .toThrow(/parent 指向未知域 ghost/);
    expect(() => parseArchSpec(`version = 2\n[domains.a]\nparent = "a"\ninclude_globs = ["a/**"]`))
      .toThrow(/parent 不能指向自身/);
    expect(() => parseArchSpec(`version = 2
[domains.a]
parent = "b"
include_globs = ["a/**"]
[domains.b]
parent = "a"
include_globs = ["b/**"]`)).toThrow(/parent 链存在环/);
  });

  it("明确拒绝 v1、未知表、坏 mode 和未闭合数组", () => {
    expect(() => parseArchSpec('version = 1\n[[modules]]\nid = "core"')).toThrow(/v1 \[\[modules\]\]/);
    expect(() => parseArchSpec('version = 1')).toThrow(/仅支持 version = 2/);
    expect(() => parseArchSpec('version = 2\n[[allow]]')).toThrow(/v1 \[\[allow\]\]/);
    expect(() => parseArchSpec("version = 2\n[rules]")).toThrow(/未知表/);
    expect(() => parseArchSpec('version = 2\nmode = "loose"')).toThrow(/mode 只支持/);
    expect(() => parseArchSpec('version = "two"')).toThrow(/期望整数/);
    expect(() => parseArchSpec('version = 2\n[domains.a]\npinned_files = ["a",')).toThrow(/没有闭合/);
  });
});

describe("archSpec 局部保真补丁与 Unified Diff", () => {
  it("只改目标域的值，顶部/其它域/键序/空行/中文注释逐字保留", () => {
    const current = parseArchSpec(V2);
    const plan = createArchPatchPlan(current, [
      { file: "src/order/legacy.rs", target: "billing" },
      { file: "src/new/handler.rs", target: "shared_kernel" },
    ]);
    const result = patchArchSpec(V2, plan);
    expect(result.next_toml).toContain("# 顶部中文注释：必须原样保留");
    expect(result.next_toml).toContain("# Order 域的注释");
    expect(result.next_toml).toContain("# 精确 pin 的说明也要保留");
    expect(result.next_toml).toContain('reason = "共享内核不得反向依赖业务"');
    expect(result.next_toml.indexOf("[domains.order]")).toBeLessThan(result.next_toml.indexOf("[domains.billing]"));
    expect(result.spec.domains.find((domain) => domain.id === "order")?.pinned_files).toEqual([]);
    expect(result.spec.domains.find((domain) => domain.id === "billing")?.pinned_files).toContain("src/order/legacy.rs");
    const dock = result.spec.domains.find((domain) => domain.id === "shared_kernel");
    expect(dock?.kind).toBe("open");
    expect(dock?.locked).toBe(true);
    expect(dock?.pinned_files).toEqual(["src/new/handler.rs"]);
    expect(result.diff).toContain("--- a/karta.arch.toml");
    expect(result.diff).toContain("+++ b/karta.arch.toml");
    expect(result.diff).toMatch(/@@ -\d+,\d+ \+\d+,\d+ @@/);
    expect(result.diff).toContain('-  "src/order/legacy.rs",');
    expect(result.diff).toContain('+pinned_files = ["src/order/legacy.rs"]');
  });

  it("重复应用同一份输入确定，未改动文本返回空 diff", () => {
    const plan = createArchPatchPlan(parseArchSpec(V2), [{ file: "src/a.rs", target: "core" }]);
    const first = patchArchSpec(V2, plan);
    expect(patchArchSpec(V2, plan)).toEqual(first);
    expect(unifiedDiff(V2, V2)).toBe("");
  });
});

describe("archSpec 补丁模式：全量替换 vs 人工增量", () => {
  const HISTORY = `version = 2
mode = "allowlist"

# order 声明在前且持有历史 pin
[domains.order]
include_globs = ["src/order/**"]
pinned_files = ["src/order/keep.rs", "src/order/legacy.rs"]

[domains.billing]
pinned_files = ["src/billing/old.rs"]
`;

  const pinsOf = (result: ReturnType<typeof patchArchSpec>, id: string): string[] =>
    result.spec.domains.find((domain) => domain.id === id)?.pinned_files ?? [];

  it("增量补丁保留历史 pin、合并目标域 pin 并从其它域摘除被改派文件", () => {
    const plan: ArchPatchPlan = {
      mode: "incremental",
      domains: [{ id: "billing", pinned_files: ["src/order/legacy.rs"], locked: true }],
    };
    const result = patchArchSpec(HISTORY, plan);
    expect(pinsOf(result, "order")).toEqual(["src/order/keep.rs"]);
    expect(pinsOf(result, "billing")).toEqual(["src/billing/old.rs", "src/order/legacy.rs"]);
    expect(result.spec.domains.find((domain) => domain.id === "billing")?.locked).toBe(true);
    // 增量只碰 pin：历史 glob 与无关域文本逐字节保留。
    expect(result.next_toml).toContain('include_globs = ["src/order/**"]');
    expect(result.next_toml).toContain("[domains.billing]\npinned_files");
  });

  it("增量补丁对目标域 pin 去重并按文本稳定排序", () => {
    const result = patchArchSpec(HISTORY, {
      mode: "incremental",
      domains: [
        {
          id: "billing",
          pinned_files: ["src/order/legacy.rs", "src/billing/old.rs", "src/order/legacy.rs"],
        },
      ],
    });
    expect(pinsOf(result, "billing")).toEqual(["src/billing/old.rs", "src/order/legacy.rs"]);
  });

  it("缺省 mode 的旧补丁仍整体覆盖 pinned_files", () => {
    const result = patchArchSpec(HISTORY, {
      domains: [{ id: "order", pinned_files: ["src/order/fresh.rs"] }],
    });
    expect(pinsOf(result, "order")).toEqual(["src/order/fresh.rs"]);
    expect(pinsOf(result, "billing")).toEqual(["src/billing/old.rs"]);
  });

  it("增量补丁交换两个文件的归属时不会留下双向旧 pin", () => {
    const result = patchArchSpec(HISTORY, {
      mode: "incremental",
      domains: [
        { id: "billing", pinned_files: ["src/order/legacy.rs"] },
        { id: "order", pinned_files: ["src/billing/old.rs"] },
      ],
    });
    expect(pinsOf(result, "order")).toEqual(["src/billing/old.rs", "src/order/keep.rs"]);
    expect(pinsOf(result, "billing")).toEqual(["src/order/legacy.rs"]);
  });

  it("createArchPatchPlan 的显式补丁与增量补丁落到同一份配置", () => {
    const spec = parseArchSpec(HISTORY);
    const explicit = createArchPatchPlan(spec, [
      { file: "src/order/legacy.rs", target: "billing" },
    ]);
    expect(explicit.mode).toBeUndefined();
    const incremental: ArchPatchPlan = {
      mode: "incremental",
      domains: [{ id: "billing", pinned_files: ["src/order/legacy.rs"] }],
    };
    const left = patchArchSpec(HISTORY, explicit);
    const right = patchArchSpec(HISTORY, incremental);
    for (const id of ["order", "billing"]) {
      expect(pinsOf(right, id)).toEqual(pinsOf(left, id));
    }
  });
});
