import { describe, expect, it } from "vitest";
import type { DsmCell, DsmItem } from "../../api/types";
import { dsmParams } from "../../state/params";
import { defaultRecipe } from "../../state/recipe";
import { dsmCellEndpoints, mirrorDsmCells } from "./dsmCanvas";
import {
  DSM_LIMITS,
  autoCellForCount,
  canDrillItem,
  commonDirectory,
  drillRecipe,
  dsmLimitLabel,
  cycleLabel,
  scopeTrail,
  withDsmGranularity,
  withDsmIndirect,
  withDsmLimit,
  withDsmScope,
  withDsmSequencing,
} from "../../shared/dsmDrill";

describe("DSM 工具栏：全量默认值与四档粒度", () => {
  it("默认就是「全部（不截断）」，请求里如实发出 limit=0", () => {
    const recipe = defaultRecipe();
    expect(recipe.dsmLimit).toBe(0);
    expect(DSM_LIMITS[0]).toBe(0);
    expect(dsmLimitLabel(0)).toBe("全部（不截断）");
    expect(dsmLimitLabel(2_000)).toBe("2000");
    expect(dsmParams(recipe).limit).toBe(0);
  });

  it("下拉切到 500 再切回 0，配方与请求参数同步", () => {
    const capped = withDsmLimit(defaultRecipe(), "500");
    expect(capped.dsmLimit).toBe(500);
    expect(dsmParams(capped).limit).toBe(500);
    const restored = withDsmLimit(capped, "0");
    expect(restored.dsmLimit).toBe(0);
    expect(dsmParams(restored).limit).toBe(0);
    // 非法输入回落到「全部」，不会把 0 误判成空值。
    expect(withDsmLimit(capped, "").dsmLimit).toBe(0);
    expect(withDsmLimit(capped, "-5").dsmLimit).toBe(0);
  });

  it("粒度切到目录，面包屑「全部」把作用域清空", () => {
    const scoped = withDsmScope(withDsmGranularity(defaultRecipe(), "directory"), "src/api");
    expect(scoped.dsmGranularity).toBe("directory");
    expect(scoped.dsmScope).toBe("src/api");
    expect(dsmParams(scoped)).toMatchObject({ granularity: "directory", scope: "src/api" });

    const back = withDsmScope(scoped, null);
    expect(back.dsmScope).toBeNull();
    expect(dsmParams(back).scope).toBeNull();
    expect(withDsmGranularity(scoped, "module").dsmGranularity).toBe("group");
  });

  it("作用域面包屑按层级给出可点路径", () => {
    expect(scopeTrail(null)).toEqual([{ label: "全局", path: null }]);
    expect(scopeTrail("src/api")).toEqual([
      { label: "全局", path: null },
      { label: "src", path: "src" },
      { label: "api", path: "src/api" },
    ]);
  });
});

describe("DSM 行头下钻", () => {
  const item = (overrides: Partial<DsmItem> = {}): DsmItem => ({
    id: "group:src",
    label: "src",
    path: "src",
    kind: "group",
    file_count: 40,
    symbol_count: 120,
    loc: 3_000,
    scc_id: null,
    topo_layer: 0,
    is_cycle: false,
    ...overrides,
  });

  it("只有还有文件的聚合项才可下钻", () => {
    expect(canDrillItem(item(), null)).toBe(true);
    expect(canDrillItem(item({ kind: "directory", path: "src/api", file_count: 3 }), "src")).toBe(true);
    expect(canDrillItem(item({ kind: "file", file_count: 1 }), null)).toBe(false);
    expect(canDrillItem(item({ file_count: 0 }), null)).toBe(false);
    expect(canDrillItem(item({ path: "(root)" }), null)).toBe(false);
    // 已经在同一个作用域里，再钻一次矩阵不会变化。
    expect(canDrillItem(item(), "src")).toBe(false);
    expect(canDrillItem(undefined, null)).toBe(false);
  });

  it("下钻配方：分组先看目录聚合，目录直接摊成文件级，并重置为全部不截断", () => {
    const recipe = { ...defaultRecipe(), view: "dsm" as const, dsmLimit: 500, dsmScope: null };
    expect(drillRecipe(recipe, item())).toMatchObject({
      view: "dsm",
      dsmScope: "src",
      dsmGranularity: "directory",
      dsmLimit: 0,
    });
    expect(drillRecipe(recipe, item({ kind: "directory", path: "src/api" }))).toMatchObject({
      dsmScope: "src/api",
      dsmGranularity: "file",
    });
  });

  it("大矩阵首屏自适应格子边长", () => {
    expect(autoCellForCount(5_000)).toBe(3);
    expect(autoCellForCount(2_001)).toBe(3);
    expect(autoCellForCount(2_000)).toBe(6);
    expect(autoCellForCount(900)).toBe(6);
    expect(autoCellForCount(800)).toBe(12);
    expect(autoCellForCount(401)).toBe(12);
  });
});

describe("DSM → 架构图的定位", () => {
  it("取两条耦合路径的最深共同目录作为作用域", () => {
    expect(commonDirectory(["src/api/routes.rs", "src/db/repo.rs"])).toBe("src");
    expect(commonDirectory(["src/api/routes.rs", "src/api/auth.rs"])).toBe("src/api");
    expect(commonDirectory(["crates/a", "crates/b"])).toBe("crates");
    // 同一条路径就是它自己所在的目录。
    expect(commonDirectory(["src/api/routes.rs", "src/api/routes.rs"])).toBe("src/api");
  });

  it("没有共同目录时回到全仓顶层分组", () => {
    expect(commonDirectory(["main.rs", "lib.rs"])).toBeNull();
    expect(commonDirectory(["src/a.rs", "web/b.ts"])).toBeNull();
    expect(commonDirectory([])).toBeNull();
  });
});
describe("「下一循环」的计数口径", () => {
  it("还没跳过时只说总数，跳过之后显示当前是第几个", () => {
    expect(cycleLabel(null, 3)).toBe("(共 3 个)");
    expect(cycleLabel(0, 3)).toBe("(1/3)");
    expect(cycleLabel(2, 3)).toBe("(3/3)");
    expect(cycleLabel(0, 0)).toBe("");
  });
});

describe("DSM 工具栏：排序（Lattix / AEAP / ALAP）与 Direct / Indirect", () => {
  it("默认是 Lattix 分区 + Direct，直接进入请求参数", () => {
    const recipe = defaultRecipe();
    expect(recipe.dsmSequencing).toBe("component_partition");
    expect(recipe.dsmIndirect).toBe(false);
    expect(dsmParams(recipe)).toMatchObject({ sequencing: "component_partition", indirect: false });
  });

  it("切换排序后写进配方与请求，非法值回落 Lattix", () => {
    const aeap = withDsmSequencing(defaultRecipe(), "aeap_banding");
    expect(aeap.dsmSequencing).toBe("aeap_banding");
    expect(dsmParams(aeap).sequencing).toBe("aeap_banding");
    const alap = withDsmSequencing(aeap, "alap_banding");
    expect(alap.dsmSequencing).toBe("alap_banding");
    expect(withDsmSequencing(alap, "bogus" as never).dsmSequencing).toBe("component_partition");
  });

  it("Indirect 开关往返，并保留其它 DSM 口径", () => {
    const recipe = withDsmIndirect(withDsmGranularity(defaultRecipe(), "file"), true);
    expect(recipe.dsmIndirect).toBe(true);
    expect(recipe.dsmGranularity).toBe("file");
    expect(dsmParams(recipe)).toMatchObject({ granularity: "file", indirect: true });
    expect(withDsmIndirect(recipe, false).dsmIndirect).toBe(false);
  });

  it("粒度新增 package（清单包），非法值仍回落分组", () => {
    expect(withDsmGranularity(defaultRecipe(), "package").dsmGranularity).toBe("package");
    expect(dsmParams(withDsmGranularity(defaultRecipe(), "package")).granularity).toBe("package");
    expect(withDsmGranularity(defaultRecipe(), "module").dsmGranularity).toBe("group");
  });
});

describe("DSM 交互方向：蓝色镜像格的证据端点是 A→B", () => {
  const item = (path: string, index: number): DsmItem => ({
    id: `file:${path}`,
    label: path,
    path,
    kind: "file",
    file_count: 1,
    symbol_count: 1,
    loc: 1,
    scc_id: null,
    topo_layer: index,
    is_cycle: false,
  });
  /** 核心给的单向直接格：web/src/api.ts → crates/core/src/store.rs。 */
  const directCell: DsmCell = {
    row: 0,
    column: 1,
    count: 2,
    is_cycle: false,
    in_upper_triangle: true,
    sample_callsites: [],
    uses_direction: "row_uses_col",
    mfas_recommended: false,
    unique_file_pairs: 2,
    max_provenance: "static_normalized",
    evidence_ids: [41, 42],
  };

  it("绿格与蓝色镜像格都解析成 contributing(api, store)，并复用同一批证据 ID", () => {
    const items = [item("web/src/api.ts", 0), item("crates/core/src/store.rs", 1)];
    const cells = mirrorDsmCells([directCell], items.length);
    const mirror = cells.find((cell) => cell.row === 1 && cell.column === 0)!;
    expect(mirror.uses_direction).toBe("col_uses_row");

    const green = dsmCellEndpoints({ row: 0, col: 1 }, directCell);
    const blue = dsmCellEndpoints({ row: 1, col: 0 }, mirror);
    expect(blue).toEqual(green);
    // 端点 → 项 ID：使用方在前、被使用方在后，正是 `client.contributing(id, id)` 的入参顺序。
    expect([items[blue.src]!.id, items[blue.dst]!.id]).toEqual([items[0]!.id, items[1]!.id]);
    expect([items[blue.src]!.path, items[blue.dst]!.path]).toEqual([
      "web/src/api.ts",
      "crates/core/src/store.rs",
    ]);
    // 镜像格的证据直接复用原格，不会为空也不会翻成另一批。
    expect(mirror.evidence_ids).toEqual(directCell.evidence_ids);
    expect(mirror.count).toBe(directCell.count);
  });
});
