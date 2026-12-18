import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { DomainFile, DomainGovernanceView } from "../../api/types";
import { DOMAIN_DOCK_HINT, DOMAIN_LEAK_HINT } from "../../shared/domainGovernanceShared";
import { DomainOutline } from "./DomainOutline";

const noop = () => {};

function file(overrides: Partial<DomainFile> = {}): DomainFile {
  return {
    file: "src/order/service.rs",
    domain_id: "order",
    domain_label: "订单",
    boundary_role: "internal",
    confidence: 0.88,
    entropy: 0.2,
    churn_score: 0.2,
    revision_count: 4,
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

const VIEW: DomainGovernanceView = {
  domains: [
    {
      id: "order",
      label: "订单",
      kind: "closed",
      file_count: 2,
      loc: 340,
      files: [
        file({ file: "src/order/controller.rs", boundary_role: "entrypoint", confidence: 0.92, loc: 100 }),
        file({ file: "src/order/service.rs", boundary_role: "internal", confidence: 0.55, encapsulation_leak: true, loc: 240 }),
      ],
      smells: [],
    },
    {
      id: "billing",
      label: "计费",
      kind: "closed",
      file_count: 1,
      loc: 180,
      files: [file({ file: "src/billing/service.rs", domain_id: "billing", domain_label: "计费", loc: 180 })],
      smells: [],
    },
  ],
  dock: [
    {
      id: "shared_kernel",
      label: "SharedKernel",
      files: [file({ file: "src/shared/money.rs", domain_id: "shared_kernel", domain_label: "SharedKernel", boundary_role: "exported_api", loc: 90 })],
    },
  ],
  edges: [],
  audit_queue: [],
  metrics: {
    v_measure: 1,
    homogeneity: 1,
    completeness: 1,
    mean_dos: 1,
    mean_dof: 0,
    directory_purity: 1,
  },
  warnings: [],
  truncated: false,
};

describe("左栏业务域大纲（domain-view-unification §9）", () => {
  it("L1 列出全部业务域、文件数、泄露/低置信告警与共享 Dock 分组", () => {
    const html = renderToStaticMarkup(
      <DomainOutline
        view={VIEW}
        focus={null}
        onSelectDomain={noop}
        onFocusDomain={noop}
        onSelectFile={noop}
      />,
    );
    expect(html).toContain('aria-label="业务域大纲"');
    expect(html).toContain("业务域");
    expect(html).toContain("订单");
    expect(html).toContain("计费");
    // 告警优先级：泄露 > 低置信。
    expect(html).toContain("泄露 1");
    expect(html).toContain("共享 Dock");
    expect(html).toContain("SharedKernel");
    expect(html).toContain(DOMAIN_DOCK_HINT);
    // 每个域右侧都有独立下钻按钮（与卡片标题职责分离）。
    expect((html.match(/aria-label="展开\/聚焦该域的四角色文件边界：/g) ?? []).length).toBe(2);
    // L1 不展开文件列表。
    expect(html).not.toContain("src/order/service.rs");
    expect(html).not.toContain("src/order/controller.rs");
  });

  it("L2 态就地按四角色展开当前域文件，并标出泄露与源码证据入口", () => {
    const html = renderToStaticMarkup(
      <DomainOutline
        view={VIEW}
        focus="order"
        onSelectDomain={noop}
        onFocusDomain={noop}
        onSelectFile={noop}
      />,
    );
    expect(html).toContain("Entrypoint");
    expect(html).toContain("Internal");
    expect(html).not.toContain('role-exported_api');
    expect(html).toContain("src/order/controller.rs");
    expect(html).toContain("src/order/service.rs");
    expect(html).toContain(DOMAIN_LEAK_HINT);
    expect(html).toContain("五信号证据");
    // 只展开聚焦域，不把其它域或共享 Dock 的文件平铺出来。
    expect(html).not.toContain("billing/service.rs");
    expect(html).not.toContain("shared/money.rs");
  });

  it("未加载完成或没有业务域时给出明确空态", () => {
    const loading = renderToStaticMarkup(
      <DomainOutline view={null} focus={null} onSelectDomain={noop} onFocusDomain={noop} onSelectFile={noop} />,
    );
    expect(loading).toContain("业务域投影加载后显示域大纲");
    const empty = renderToStaticMarkup(
      <DomainOutline
        view={{ ...VIEW, domains: [], dock: [] }}
        focus={null}
        onSelectDomain={noop}
        onFocusDomain={noop}
        onSelectFile={noop}
      />,
    );
    expect(empty).toContain("当前规则下没有可展示的业务域");
  });

  it("文件行 +/− 与画布展开集合双向联动，并改用公共 SidebarTreeOutline 样式", () => {
    const html = renderToStaticMarkup(
      <DomainOutline
        view={VIEW}
        focus="order"
        expandedFiles={["src/order/controller.rs"]}
        onToggleFile={noop}
        onSelectDomain={noop}
        onFocusDomain={noop}
        onSelectFile={noop}
      />,
    );
    expect(html).toContain("outline-tree sidebar-tree-outline");
    expect(html).not.toContain("domain-outline");
    // 已展开文件显示 −，未展开文件显示 +；aria-label 明确指向画布联动。
    expect(html).toContain('aria-label="收起 src/order/controller.rs 的类型与关键入口符号"');
    expect(html).toContain('aria-label="展开 src/order/service.rs 的类型与关键入口符号"');
    expect(html).toContain(">−</button>");
    expect(html).toContain(">+</button>");
    // L1 未聚焦域默认折叠，不把所有文件铺开；共享 Dock 仍是底部独立折叠分组。
    const l1 = renderToStaticMarkup(
      <DomainOutline
        view={VIEW}
        focus={null}
        expandedFiles={[]}
        onToggleFile={noop}
        onSelectDomain={noop}
        onFocusDomain={noop}
        onSelectFile={noop}
      />,
    );
    expect(l1).toContain("共享 Dock");
    expect(l1).toContain("outline-bottom-groups");
    expect(l1).not.toContain("src/order/controller.rs");
  });
});
