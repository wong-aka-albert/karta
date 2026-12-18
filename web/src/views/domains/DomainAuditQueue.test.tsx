/**
 * 审计队列证据展示测试（`renderToStaticMarkup`，不跑 effect）。
 *
 * 覆盖:
 * - 五信号证据只截真正的哈希（40/64 位 hex、`commit:`/`sha:` 前缀摘要），
 *   路由、调用路径与词元保持完整，交给 CSS 省略；
 * - 被省略的全文仍可从 `title` / `aria-label` 读到，不牺牲可解释性；
 * - 选中条目后详情区（含五信号条与泄露证据）确实渲染。
 */

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type {
  DataClient,
  DomainAuditItem,
  DomainGovernanceView as DomainGovernanceProjection,
  DomainSignalBreakdown,
} from "../../api/types";
import { defaultRecipe } from "../../state/recipe";
import { DomainAuditQueue } from "./DomainAuditQueue";

const noop = () => {};

const SHA1 = "9f2a1b3c4d5e6f708192a3b4c5d6e7f801234567";
const SHA256 = "3c9a1f0b7d2e4f68a5b3c1d9e7f52406a8b9c0d1e2f3a4b5c6d7e8f90a1b2c3d";
const VISIBLE_SHA1 = `${SHA1.slice(0, 8)}…`;
const VISIBLE_SHA256 = `${SHA256.slice(0, 8)}…`;

const ROUTE_EVIDENCE = "calls src/api/routes/orders.go:42 → src/orders/service.go";
const LEXICAL_EVIDENCE = "route:/api/v1/orders/{id}";

function signal(
  kind: DomainSignalBreakdown["kind"],
  contribution: number,
  evidence: string[],
): DomainSignalBreakdown {
  return { kind, contribution, evidence };
}

function item(overrides: Partial<DomainAuditItem> = {}): DomainAuditItem {
  return {
    file: "src/orders/service.go",
    domain_id: "orders",
    domain_label: "订单",
    boundary_role: "internal",
    confidence: 0.61,
    entropy: 0.55,
    churn_score: 0.2,
    revision_count: 7,
    loc: 180,
    margin: 0.05,
    provenance_tier: "single_signal_propagated",
    conflict: false,
    signals: [
      signal("struct", 0.5, [ROUTE_EVIDENCE]),
      signal("anchor", 0.2, [`Table:orders · ${SHA256}`]),
      signal("lexical", 0.2, [LEXICAL_EVIDENCE]),
      signal("cochange", 0.1, [`3 次共变 · commit:${SHA1} · coupling 0.500`]),
      signal("p0", 0, []),
    ],
    secondary_roles: [],
    encapsulation_leak: true,
    leak_evidence: [{ file: "src/orders/internal/store.go", line: 37, label: "calls", target: "src/billing/service.go" }],
    mixed_direct_db_access: false,
    ...overrides,
  };
}

const PROJECTION: DomainGovernanceProjection = {
  domains: [
    {
      id: "orders",
      label: "订单",
      kind: "closed",
      file_count: 1,
      loc: 180,
      files: [],
      smells: [],
    },
  ],
  dock: [],
  edges: [],
  audit_queue: [item()],
  metrics: {
    v_measure: 0.8,
    homogeneity: 0.8,
    completeness: 0.8,
    mean_dos: 1.0,
    mean_dof: 0.2,
    directory_purity: 0.7,
  },
  warnings: [],
  truncated: false,
};

function client(): DataClient {
  return {} as unknown as DataClient;
}

function render(selectedFile: string | null): string {
  return renderToStaticMarkup(
    <DomainAuditQueue
      client={client()}
      view={PROJECTION}
      filters={defaultRecipe().filters}
      selectedFile={selectedFile}
      onSelectFile={noop}
      onSource={noop}
      onNode={noop}
      onApplied={noop}
    />,
  );
}

/** 取出所有证据 span 的可见文本（不含 `title` / `aria-label`）。 */
function visibleEvidence(html: string): string[] {
  return [...html.matchAll(/<span[^>]*class="audit-signal-evidence"[^>]*>([^<]*)<\/span>/g)]
    .map((match) => match[1] ?? "");
}

describe("审计队列五信号证据截断口径", () => {
  it("路由与调用路径保持完整，只有真哈希被截成 8 位并标省略号", () => {
    const html = render("src/orders/service.go");
    const visible = visibleEvidence(html);
    // 逐条精确比对：旧实现会把每条证据都截成 8 个字符，这里会立刻失败。
    expect(visible).toEqual([
      ROUTE_EVIDENCE,
      `Table:orders · ${VISIBLE_SHA256}`,
      LEXICAL_EVIDENCE,
      `3 次共变 · commit:${VISIBLE_SHA1} · coupling 0.500`,
    ]);
    const text = visible.join(" · ");
    // 裸 SHA-1 / 带 sha256 前缀的 64 位摘要只显示前 8 位。
    expect(text).not.toContain(SHA1);
    expect(text).not.toContain(SHA256);
  });

  it("被省略的全文仍在 title 与 aria-label 里可读", () => {
    const html = render("src/orders/service.go");
    // 两条 evidence 的完整拼接（含完整哈希）应出现在提示文本中。
    expect(html).toContain(`commit:${SHA1}`);
    expect(html).toContain(SHA256);
    expect(html).toContain(`aria-label="3 次共变 · commit:${SHA1} · coupling 0.500"`);
    expect(html).toContain(`title="${ROUTE_EVIDENCE}"`);
  });

  it("未选中时不渲染详情，选中后渲染泄露证据 file:line", () => {
    expect(render(null)).not.toContain("封装泄露证据");
    const html = render("src/orders/service.go");
    expect(html).toContain("封装泄露证据");
    expect(html).toContain("src/orders/internal/store.go:37");
  });

  it("人工改派目标域下拉不展示零文件且有子域的纯分组容器", () => {
    const view: DomainGovernanceProjection = {
      ...PROJECTION,
      domains: [
        {
          id: "core",
          label: "核心图引擎",
          kind: "closed",
          file_count: 0,
          loc: 0,
          files: [],
          smells: [],
        },
        { ...PROJECTION.domains[0]!, parent: "core" },
      ],
    };
    const html = renderToStaticMarkup(
      <DomainAuditQueue
        client={client()}
        view={view}
        filters={defaultRecipe().filters}
        selectedFile="src/orders/service.go"
        onSelectFile={noop}
        onSource={noop}
        onNode={noop}
        onApplied={noop}
      />,
    );
    expect(html).toContain('<option value="orders">订单</option>');
    expect(html).not.toContain('<option value="core">');
    expect(html).not.toContain("核心图引擎");
  });
});
