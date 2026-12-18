import { describe, expect, it } from "vitest";
import type {
  AlignmentRibbon,
  DomainAlignmentNode,
  DomainAuditItem,
  DomainFile,
  DomainGovernanceDomain,
  DomainGovernanceMetrics,
} from "../api/types";
import { defaultRecipe } from "../state/recipe";
import {
  AUDIT_PRIORITY_LABELS,
  DOCK_LABELS,
  DOMAIN_DOCK_HINT,
  DOMAIN_LEAK_HINT,
  DOMAIN_ROLE_LABELS,
  PROVENANCE_BADGES,
  UNASSIGNED_ID,
  assignmentTargets,
  auditPriority,
  auditReasonLabels,
  confidenceHint,
  confidencePercent,
  confidenceTone,
  commonModulePrefix,
  confirmAssignment,
  displayableDomains,
  domainKindHint,
  entropyHint,
  entropyPercent,
  focusedDomain,
  inspectorFromAlignmentNode,
  inspectorFromAlignmentRibbon,
  inspectorFromDock,
  inspectorFromDomain,
  inspectorFromDomainFile,
  isDockId,
  metricRows,
  pendingCount,
  roleDistribution,
  secondaryLabels,
  secondaryRoleHint,
  signalBars,
  sortAuditQueue,
  stageAssignment,
} from "./domainGovernanceShared";

function file(overrides: Partial<DomainFile> = {}): DomainFile {
  return {
    file: "src/order/service.rs",
    domain_id: "order",
    domain_label: "订单",
    boundary_role: "internal",
    confidence: 0.82,
    entropy: 0.31,
    churn_score: 0.2,
    revision_count: 12,
    loc: 240,
    margin: 0.5,
    provenance_tier: "anchor_direct",
    conflict: false,
    signals: [],
    secondary_roles: [],
    encapsulation_leak: false,
    leak_evidence: [],
    mixed_direct_db_access: false,
    ...overrides,
  };
}

function audit(overrides: Partial<DomainAuditItem> = {}): DomainAuditItem {
  return {
    ...file(),
    ...overrides,
  };
}

const METRICS: DomainGovernanceMetrics = {
  v_measure: 0.842,
  homogeneity: 0.81,
  completeness: 0.87,
  mean_dos: 1.42,
  mean_dof: 0.28,
  directory_purity: 0.77,
};

describe("域边界卡片口径", () => {
  it("角色与底座文案覆盖全部取值，且来源徽章给出短词+完整解释", () => {
    expect(Object.values(DOMAIN_ROLE_LABELS)).toEqual([
      "Entrypoint",
      "ExportedApi",
      "Internal",
      "DataAccess",
    ]);
    expect(Object.values(DOCK_LABELS)).toEqual(["SharedKernel", "SharedContract", "Infra", "Unassigned"]);
    expect(isDockId("shared_kernel")).toBe(true);
    expect(isDockId("infra")).toBe(true);
    expect(isDockId("order")).toBe(false);
    const tiers = ["explicit_rule", "anchor_direct", "multi_signal_consensus", "single_signal_propagated", "unsupervised_cluster"] as const;
    expect(tiers.map((tier) => PROVENANCE_BADGES[tier].short)).toEqual([
      "explicit",
      "anchor",
      "multi",
      "cochange",
      "leiden",
    ]);
    for (const tier of tiers) expect(PROVENANCE_BADGES[tier].label.length).toBeGreaterThan(4);
  });

  it("置信度百分比、色阶与熵的展示口径固定", () => {
    expect(confidencePercent(0.695)).toBe("70%");
    expect(confidencePercent(1)).toBe("100%");
    expect(confidencePercent(Number.NaN)).toBe("—");
    expect(confidenceTone(0.9)).toBe("high");
    expect(confidenceTone(0.7)).toBe("medium");
    expect(confidenceTone(0.69)).toBe("low");
    expect(entropyPercent(0.316)).toBe("32%");
    expect(entropyPercent(2)).toBe("100%");
  });

  it("角色分布按固定顺序给出计数与占比", () => {
    const files = [
      file({ file: "a", boundary_role: "entrypoint" }),
      file({ file: "b", boundary_role: "internal" }),
      file({ file: "c", boundary_role: "internal" }),
      file({ file: "d", boundary_role: "data_access" }),
    ];
    const distribution = roleDistribution(files);
    expect(distribution.map((segment) => segment.role)).toEqual([
      "entrypoint",
      "exported_api",
      "internal",
      "data_access",
    ]);
    expect(distribution.map((segment) => segment.count)).toEqual([1, 0, 2, 1]);
    expect(distribution.map((segment) => segment.ratio)).toEqual([0.25, 0, 0.5, 0.25]);
    expect(roleDistribution([]).every((segment) => segment.ratio === 0)).toBe(true);
  });

  it("五信号固定顺序、缺项补 0，并把最大贡献标成 dominant", () => {
    const bars = signalBars(file({
      signals: [
        { kind: "lexical", contribution: 0.3, evidence: ["orders", "line_hash:ab12"] },
        { kind: "anchor", contribution: 0.5, evidence: ["/api/orders"] },
      ],
    }));
    expect(bars.map((bar) => bar.kind)).toEqual(["struct", "anchor", "lexical", "cochange", "p0"]);
    expect(bars.map((bar) => bar.value)).toEqual([0, 0.5, 0.3, 0, 0]);
    expect(bars.filter((bar) => bar.dominant).map((bar) => bar.kind)).toEqual(["anchor"]);
    expect(bars[1]!.evidence).toEqual(["/api/orders"]);
    // 全 0 时没有 dominant（不能把“缺数据”说成“主要证据”）。
    expect(signalBars(file()).some((bar) => bar.dominant)).toBe(false);
    // 越界贡献被钳制到 0..1。
    expect(signalBars(file({ signals: [{ kind: "p0", contribution: 3, evidence: [] }] }))[4]!.value).toBe(1);
  });

  it("文件卡片次标签包含次角色与封装泄露", () => {
    expect(secondaryLabels(file())).toEqual([]);
    expect(secondaryLabels(file({ secondary_roles: ["entrypoint", "data_access"] }))).toEqual([
      "次角色 entrypoint/data_access",
    ]);
    expect(secondaryLabels(file({ encapsulation_leak: true }))).toEqual(["EncapsulationLeak"]);
  });
});

describe("审计队列排序与理由", () => {
  it("优先级 conflict > 泄露 > 低置信 > 未归属，并可复现", () => {
    const queue = [
      audit({ file: "z/low.rs", confidence: 0.4 }),
      audit({ file: "a/unassigned.rs", domain_id: UNASSIGNED_ID }),
      audit({ file: "m/leak.rs", encapsulation_leak: true }),
      audit({ file: "b/conflict.rs", conflict: true }),
      audit({ file: "c/also-conflict.rs", conflict: true, confidence: 0.5 }),
    ];
    const sorted = sortAuditQueue(queue);
    // 同优先级内按置信度升序（越不确信越该先看），再按路径。
    expect(sorted.map((item) => item.file)).toEqual([
      "c/also-conflict.rs",
      "b/conflict.rs",
      "m/leak.rs",
      "z/low.rs",
      "a/unassigned.rs",
    ]);
    expect(sortAuditQueue(queue)).toEqual(sorted);
    expect(AUDIT_PRIORITY_LABELS[auditPriority(queue[0]!)]).toBe("低置信");
    expect(auditPriority(audit({ conflict: true, encapsulation_leak: true }))).toBe(0);
    // 非队列文件（高置信、无冲突）排在最后，不会插到真正的问题文件前面。
    expect(auditPriority(audit({ confidence: 0.95 }))).toBe(4);
  });

  it("理由角标优先用后端 reasons，缺失时按本地可复算事实补", () => {
    expect(auditReasonLabels(audit({ reasons: ["人工标记"] }))).toEqual(["人工标记"]);
    expect(auditReasonLabels(audit({ conflict: true, secondary_domain: "billing" }))).toEqual([
      "归属冲突（billing）",
    ]);
    expect(auditReasonLabels(audit({
      encapsulation_leak: true,
      mixed_direct_db_access: true,
      confidence: 0.42,
      domain_id: UNASSIGNED_ID,
    }))).toEqual(["封装泄露", "直连数据库", "低置信 42%", "未归属"]);
  });
});

describe("人工改派决策构造", () => {
  it("同一文件重复改派只保留最后一次，locked 默认 true", () => {
    let staged = stageAssignment([], "src/a.rs", "order");
    expect(staged).toEqual([{ file: "src/a.rs", target: "order", locked: true }]);
    staged = stageAssignment(staged, "src/a.rs", "billing", false);
    expect(staged).toEqual([{ file: "src/a.rs", target: "billing", locked: false }]);
    staged = stageAssignment(staged, "src/b.rs", "shared_kernel");
    expect(pendingCount(staged)).toBe(2);
  });

  it("确认当前归属锁定到现有域；未归属文件不产生假决策", () => {
    expect(confirmAssignment([], { file: "src/a.rs", domain_id: "order" })).toEqual([
      { file: "src/a.rs", target: "order", locked: true },
    ]);
    expect(confirmAssignment([], { file: "src/orphan.rs", domain_id: UNASSIGNED_ID })).toEqual([]);
  });

  it("目标下拉 = 业务域 + 三个共享底座（不含 unassigned）", () => {
    const targets = assignmentTargets([{ id: "order", label: "订单" }, { id: "billing", label: "账务" }]);
    expect(targets.map((target) => target.id)).toEqual(["order", "billing", "shared_kernel", "shared_contract", "infra"]);
  });
});

describe("检视器与聚焦映射", () => {
  it("文件节点带五信号与泄露证据明细", () => {
    const node = inspectorFromDomainFile(file({
      signals: [{ kind: "anchor", contribution: 0.6, evidence: ["orders"] }],
      encapsulation_leak: true,
      leak_evidence: [{ file: "src/order/service.rs", line: 42, label: "billing::Invoice" }],
      secondary_roles: ["data_access"],
    }));
    expect(node.kind).toBe("file");
    expect(node.file).toBe("src/order/service.rs");
    expect(node.line).toBe(1);
    expect(node.end_line).toBe(240);
    const titles = node.details?.map((section) => section.title) ?? [];
    expect(titles).toEqual(["五信号贡献", "封装泄露证据", "次角色"]);
    expect(node.details?.[1]?.items[0]).toEqual({
      label: "src/order/service.rs:42",
      note: "billing::Invoice",
    });
  });

  it("域节点带四角色分布明细", () => {
    const domain: DomainGovernanceDomain = {
      id: "order",
      label: "订单",
      kind: "closed",
      file_count: 2,
      loc: 300,
      files: [file({ file: "a", boundary_role: "entrypoint" }), file({ file: "b", boundary_role: "internal" })],
      smells: [],
    };
    const node = inspectorFromDomain(domain);
    expect(node.id).toBe("domain:order");
    expect(node.details?.[0]?.items.map((item) => item.label)).toEqual([
      "Entrypoint 1",
      "ExportedApi 0",
      "Internal 1",
      "DataAccess 0",
    ]);
    // 选中域名称只检视不跳转：右栏同时给出可治理的边界摘要。
    expect(node.details?.[1]?.title).toBe("边界与归属");
    expect(node.details?.[1]?.hint).toContain("闭合域");
    expect(node.details?.[1]?.items.map((item) => `${item.label}:${item.note}`)).toEqual([
      "文件数:2 个文件",
      "代码行:300 行代码",
      "域类型:闭合域",
      "封装泄露:0 个文件",
      "归属冲突 / 低置信:0 / 0 个文件",
    ]);
  });

  it("对齐流带节点把错放文件样本摊开，并逐行带真实路径可点", () => {
    const left: DomainAlignmentNode = { id: "crates/a", label: "crates/a", kind: "package", file_count: 3, loc: 30 };
    const node = inspectorFromAlignmentRibbon({
      left_id: "crates/a",
      right_id: "order",
      file_count: 2,
      loc: 40,
      is_misplaced: true,
      misplaced_file_count: 1,
      sample_files: ["crates/a/x.rs", "crates/a/y.rs"],
    }, left, undefined);
    expect(node.label).toBe("crates/a → order");
    expect(node.kind).toBe("ribbon");
    expect(node.in_degree).toBeUndefined();
    expect(node.out_degree).toBeUndefined();
    expect(node.file_count).toBe(2);
    expect(node.loc).toBe(40);
    expect(node.details?.[0]?.title).toBe("错放文件");
    expect(node.details?.[0]?.hint).toBeUndefined();
    expect(node.details?.[0]?.items.map((item) => item.label)).toEqual(["crates/a/x.rs", "crates/a/y.rs"]);
    expect(node.details?.[0]?.items[0]).toMatchObject({
      label: "crates/a/x.rs",
      note: "错放样本 · 1/2",
      file: "crates/a/x.rs",
      line: 1,
    });
    expect(node.details?.[0]?.items[1]?.note).toBe("正常样本 · 1/2");
  });

  it("展示层过滤零文件且有子域的纯分组容器，保留有文件的父域与普通叶域", () => {
    const base = {
      kind: "closed" as const,
      loc: 0,
      files: [],
      smells: [],
    };
    const container: DomainGovernanceDomain = { ...base, id: "core", label: "核心图引擎", file_count: 0 };
    const child: DomainGovernanceDomain = {
      ...base,
      id: "model",
      label: "领域模型",
      parent: "core",
      file_count: 2,
    };
    const leafZero: DomainGovernanceDomain = { ...base, id: "empty_leaf", label: "空叶域", file_count: 0 };
    const shell: DomainGovernanceDomain = {
      ...base,
      id: "web",
      label: "装配壳",
      file_count: 5,
      loc: 100,
    };
    const shellChild: DomainGovernanceDomain = {
      ...base,
      id: "web_api",
      label: "API",
      parent: "web",
      file_count: 0,
    };
    const visible = displayableDomains([container, child, leafZero, shell, shellChild]);
    expect(visible.map((domain) => domain.id)).toEqual(["model", "empty_leaf", "web", "web_api"]);
  });

  it("focus 里的域 id 可以带 `domain:` 前缀，未知 id 返回 null", () => {
    const domains: DomainGovernanceDomain[] = [{
      id: "order",
      label: "订单",
      kind: "closed",
      file_count: 0,
      loc: 0,
      files: [],
      smells: [],
    }];
    const recipe = { ...defaultRecipe(), focus: "domain:order" };
    expect(focusedDomain(recipe, domains)?.id).toBe("order");
    expect(focusedDomain({ ...recipe, focus: "ghost" }, domains)).toBeNull();
    expect(focusedDomain({ ...recipe, focus: null }, domains)).toBeNull();
  });

  it("指标栏数值口径固定，缺省不伪造", () => {
    const rows = metricRows(METRICS);
    expect(rows.map((row) => row.key)).toEqual([
      "v_measure",
      "homogeneity",
      "completeness",
      "mean_dos",
      "mean_dof",
      "directory_purity",
    ]);
    expect(rows[0]).toMatchObject({ label: "V-measure", value: "84.2%" });
    expect(rows[3]).toMatchObject({ label: "Mean DoS", value: "1.42" });
    expect(metricRows({ ...METRICS, v_measure: 2 })[0]!.value).toBe("100.0%");
  });
});

describe("卡片徽章白话提示（domain-view-unification §5）", () => {
  it("开放底座/闭合域解释依赖允许原则，泄露与 DOCK 用统一口径", () => {
    expect(domainKindHint("open")).toContain("可被其它业务域直接依赖");
    expect(domainKindHint("closed")).toContain("只允许依赖它的 ExportedApi 门面");
    expect(domainKindHint("closed")).toContain("绕过门面直连 Internal 实现即封装泄露");
    expect(DOMAIN_LEAK_HINT).toBe("外部域直接引用了该域的 Internal 实现文件，绕过了 ExportedApi 门面");
    expect(DOMAIN_DOCK_HINT).toBe("高扇入公共底座（SharedKernel / SharedContract / Infra），允许被业务域直接依赖");
  });

  it("置信度条/熵/胖 N 给出白话含义与阈值", () => {
    const high = confidenceHint(0.9);
    expect(high).toContain("归属置信度 90%");
    expect(high).toContain("五路信号");
    expect(high).toContain("≥85% 高置信");
    expect(high).toContain("<70% 低置信");
    expect(confidenceHint(0.65)).toContain("归属置信度 65%");
    const entropy = entropyHint(0.72);
    expect(entropy).toContain("归属熵 72%");
    expect(entropy).toContain("只属于一个域");
    expect(entropy).toContain("≥70%");
    expect(secondaryRoleHint([])).toContain("只承担一个边界主角色");
    expect(secondaryRoleHint(["exported_api", "data_access"])).toContain("胖 2");
    expect(secondaryRoleHint(["exported_api", "data_access"])).toContain("exported_api / data_access");
  });
});

describe("目录前缀与对齐节点", () => {
  it("域内文件公共目录：取路径段交集，没有公共目录时返回 null", () => {
    expect(commonModulePrefix([
      "crates/order/src/http.rs",
      "crates/order/src/service.rs",
      "crates/order/lib.rs",
    ])).toBe("crates/order");
    expect(commonModulePrefix(["crates/order/src/a.rs", "crates/billing/src/b.rs"])).toBe("crates");
    expect(commonModulePrefix(["src/a.rs", "lib/b.rs"])).toBeNull();
    // 单文件：目录就是作用域（不是文件名本身）。
    expect(commonModulePrefix(["src/order/service.rs"])).toBe("src/order");
    expect(commonModulePrefix([])).toBeNull();
    // 顶层文件没有目录可下钻。
    expect(commonModulePrefix(["main.rs"])).toBeNull();
    // Windows 分隔符按 POSIX 归一：反斜杠与斜杠混用时仍求同一目录前缀。
    const windowsPath = ["src", "order", "a.rs"].join("\\");
    expect(commonModulePrefix([windowsPath, "src/order/b.rs"])).toBe("src/order");
  });

  it("对齐节点带真实规模字段，不再把文件数/LOC 伪装成入度/出度", () => {
    const left: DomainAlignmentNode = {
      id: "package:crates/order",
      label: "crates/order",
      kind: "package",
      file_count: 12,
      loc: 900,
    };
    const mapped = inspectorFromAlignmentNode(left);
    expect(mapped).toMatchObject({
      id: "alignment:package:crates/order",
      kind: "package",
      file: null,
      file_count: 12,
      loc: 900,
    });
    expect(mapped.in_degree).toBeUndefined();
    expect(mapped.out_degree).toBeUndefined();

    const right: DomainAlignmentNode = {
      id: "domain:order",
      label: "订单",
      kind: "domain",
      file_count: 30,
      loc: 1200,
    };
    expect(inspectorFromAlignmentNode(right).kind).toBe("domain");

    const file: DomainAlignmentNode = {
      id: "file:web/src/views/domains/DomainGovernanceView.tsx",
      label: "DomainGovernanceView.tsx",
      kind: "file",
      file_count: 1,
      loc: 1410,
    };
    expect(inspectorFromAlignmentNode(file)).toMatchObject({
      kind: "file",
      file: "web/src/views/domains/DomainGovernanceView.tsx",
      line: 1,
      end_line: 1,
      file_count: 1,
      loc: 1410,
    });
  });

  it("对齐节点用同一投影还原对接关系与可点开的样本文件", () => {
    const left: DomainAlignmentNode = {
      id: "dir:web/src/views/domains",
      label: "domains",
      kind: "directory",
      file_count: 3,
      loc: 2000,
    };
    const file: DomainAlignmentNode = {
      id: "file:web/src/views/domains/DomainGovernanceView.tsx",
      label: "DomainGovernanceView.tsx",
      kind: "file",
      file_count: 1,
      loc: 1410,
    };
    const right: DomainAlignmentNode = {
      id: "domain:web_arch",
      label: "工作台·业务领域与治理",
      kind: "domain",
      file_count: 3,
      loc: 2000,
    };
    const ribbons: AlignmentRibbon[] = [
      {
        left_id: left.id,
        right_id: right.id,
        file_count: 3,
        loc: 2000,
        is_misplaced: true,
        misplaced_file_count: 1,
        sample_files: [
          "web/src/views/domains/DomainGovernanceView.tsx",
          "web/src/views/domains/TreemapView.tsx",
        ],
      },
      {
        left_id: file.id,
        right_id: right.id,
        file_count: 1,
        loc: 1410,
        is_misplaced: false,
        sample_files: ["web/src/views/domains/DomainGovernanceView.tsx"],
      },
    ];
    const base = {
      leftNodes: [left, file],
      rightNodes: [right],
      ribbons,
    } as const;

    const directory = inspectorFromAlignmentNode(left, { ...base, side: "left" });
    expect(directory.kind).toBe("directory");
    expect(directory.file).toBeNull();
    expect(directory.parent_scope).toBeUndefined();
    expect(directory.details?.find((section) => section.title === "对象信息")?.items).toEqual([
      { label: "物理目录", note: "web/src/views/domains" },
    ]);
    expect(directory.details?.find((section) => section.title === "对接的逻辑域")?.items[0]).toMatchObject({
      label: "工作台·业务领域与治理",
      note: "3 文件 · 2000 LOC · 错放 1/3",
    });
    const directorySamples = directory.details?.find((section) => section.title === "样本文件");
    expect(directorySamples?.items.map((item) => [item.label, item.note])).toEqual([
      ["web/src/views/domains/DomainGovernanceView.tsx", "错放 · 工作台·业务领域与治理"],
      ["web/src/views/domains/TreemapView.tsx", "正常 · 工作台·业务领域与治理"],
    ]);
    expect(directorySamples?.items.every((item) => item.file === item.label && item.line === 1)).toBe(true);

    const selectedFile = inspectorFromAlignmentNode(file, { ...base, side: "left" });
    expect(selectedFile.kind).toBe("file");
    expect(selectedFile.file).toBe("web/src/views/domains/DomainGovernanceView.tsx");
    expect(selectedFile.details?.find((section) => section.title === "归属与错放")?.items[0]).toMatchObject({
      label: "工作台·业务领域与治理",
      note: "一致 · 1410 LOC",
    });
    // 文件自己的样本不重复列：源码直接由源码预览区加载。
    expect(selectedFile.details?.some((section) => section.title === "样本文件")).toBe(false);

    const logicalDomain = inspectorFromAlignmentNode(right, { ...base, side: "right" });
    expect(logicalDomain.kind).toBe("domain");
    expect(logicalDomain.details?.find((section) => section.title === "来源物理目录")?.items.map((item) => item.label)).toEqual([
      "domains",
      "DomainGovernanceView.tsx",
    ]);
    expect(logicalDomain.details?.find((section) => section.title === "样本文件")?.items.map((item) => item.file)).toEqual([
      "web/src/views/domains/DomainGovernanceView.tsx",
      "web/src/views/domains/TreemapView.tsx",
    ]);
  });

  it("共享底座分组映射成 group 节点并铺开文件明细", () => {
    const node = inspectorFromDock({
      id: "shared_kernel",
      label: "SharedKernel",
      files: [
        file({ file: "src/core/money.rs", loc: 300, domain_id: "shared_kernel" }),
        file({ file: "src/core/ids.rs", loc: 80, domain_id: "shared_kernel", boundary_role: "exported_api" }),
      ],
    });
    expect(node.id).toBe("dock:shared_kernel");
    expect(node.kind).toBe("group");
    expect(node.in_degree).toBe(2);
    // 明细按 LOC 降序，note 里带角色。
    expect(node.details?.[0]?.items.map((item) => item.label)).toEqual([
      "src/core/money.rs",
      "src/core/ids.rs",
    ]);
    expect(node.details?.[0]?.items[1]?.note).toBe("80 LOC · ExportedApi");
  });
});
