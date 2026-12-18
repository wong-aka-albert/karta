/**
 * 左栏「业务域大纲」：`DomainGovernanceView` 主结构导航。
 *
 * 本文件只做纯 adapter：把 core 的业务域/文件投影转成公共 `<SidebarTreeOutline>` 树节点，
 * 不再保留第二套 `.domain-outline-*` DOM 与样式。
 *
 * - L1 域：▸/▾ 展开查看文件；单击名称在右栏检视；右侧 +/− 聚焦进入/退出 L2；
 * - L2 聚焦域：自动展开并按四角色分组列出文件；点击文件在右栏查看源码/五信号；
 *   文件行右侧 +/− 与画布文件卡片原地展开双向联动；
 * - 共享 Dock：作为底部独立折叠分组，列出高扇入公共底座文件。
 */

import { useState, type ReactNode } from "react";
import type { DomainDockGroup, DomainFile, DomainGovernanceDomain, DomainGovernanceView } from "../../api/types";
import {
  DOMAIN_DOCK_HINT,
  DOMAIN_LEAK_HINT,
  DOMAIN_ROLE_LABELS,
  DOMAIN_ROLE_ORDER,
  DOCK_LABELS,
  confidencePercent,
  displayableDomains,
} from "../../shared/domainGovernanceShared";
import { shortPath } from "../../shared/ui";
import { SidebarTreeOutline, type SidebarTreeGroup, type SidebarTreeItem } from "../../components/shell/SidebarTreeOutline";

export interface DomainOutlineProps {
  view: DomainGovernanceView | null;
  /** 当前聚焦域 id（`recipe.focus`，可带 `domain:` 前缀）。 */
  focus: string | null;
  onSelectDomain(domain: DomainGovernanceDomain): void;
  onFocusDomain(domain: DomainGovernanceDomain): void;
  onSelectFile(file: DomainFile): void;
  onSelectDockGroup?(group: DomainDockGroup): void;
  /** 当前聚焦域里已原地展开的文件路径（与 DomainGovernanceView 共用同一份状态）。 */
  expandedFiles?: readonly string[];
  /** 文件行右侧 +/−：与画布文件卡片双向联动。 */
  onToggleFile?(file: string): void;
}

function focusId(focus: string | null): string | null {
  if (!focus) return null;
  return focus.startsWith("domain:") ? focus.slice("domain:".length) : focus;
}

function domainAlert(domain: DomainGovernanceDomain): { text: string; title: string; tone: "risk" | "warn" } | null {
  const leaks = domain.files.filter((file) => file.encapsulation_leak).length;
  const conflicts = domain.files.filter((file) => file.conflict).length;
  const low = domain.files.filter((file) => file.confidence < 0.7).length;
  if (leaks > 0) {
    return { text: `泄露 ${leaks}`, title: DOMAIN_LEAK_HINT, tone: "risk" };
  }
  if (conflicts > 0) {
    return { text: `冲突 ${conflicts}`, title: `${conflicts} 个文件归属存在强信号冲突，建议在右栏审计队列确认`, tone: "risk" };
  }
  if (low > 0) {
    return {
      text: `低置信 ${low}`,
      title: `${low} 个文件归属置信度低于 70%（最低 ${confidencePercent(Math.min(...domain.files.map((file) => file.confidence)))}）`,
      tone: "warn",
    };
  }
  return null;
}

function fileTitle(file: DomainFile, roleLabel: string | null, expanded: boolean | null): string {
  const lines = [
    file.file,
    `${roleLabel ? `${roleLabel} · ` : ""}置信度 ${confidencePercent(file.confidence)}`,
  ];
  if (roleLabel) {
    if (file.encapsulation_leak) lines.push(DOMAIN_LEAK_HINT);
    lines.push("点击在右侧查看源码与五信号证据");
  } else {
    lines.push(DOMAIN_DOCK_HINT);
    lines.push("点击在右侧查看源码与五信号证据");
  }
  if (expanded !== null) {
    lines.push(expanded ? "点击右上角 − 收起文件内类型与关键入口符号" : "点击右上角 + 展开文件内类型与关键入口符号");
  }
  return lines.join("\n");
}

function fileItem(
  file: DomainFile,
  roleLabel: string | null,
  options: {
    expanded?: readonly string[];
    onSelect(file: DomainFile): void;
    onToggleFile?(file: string): void;
  },
): SidebarTreeItem {
  const canExpand = roleLabel !== null && options.onToggleFile !== undefined;
  const expanded = canExpand ? (options.expanded ?? []).includes(file.file) : null;
  return {
    id: `file:${file.file}`,
    label: shortPath(file.file, 28),
    count: file.loc,
    title: fileTitle(file, roleLabel, expanded),
    className: `outline-file-row${file.encapsulation_leak ? " leak" : ""}`,
    labelClassName: "outline-file-label",
    badge: file.encapsulation_leak
      ? { text: "泄露", tone: "risk", title: DOMAIN_LEAK_HINT }
      : null,
    onSelect: () => options.onSelect(file),
    ...(canExpand && options.onToggleFile ? {
      onToggleExpand: () => options.onToggleFile?.(file.file),
      expandIcon: expanded ? "−" : "+",
      expandPressed: expanded === true,
      expandTitle: expanded ? "收起文件内类型与关键入口符号（与画布卡片联动）" : "展开文件内类型与关键入口符号（与画布卡片联动）",
      expandAriaLabel: `${expanded ? "收起" : "展开"} ${file.file} 的类型与关键入口符号`,
      onToggleExpandClassName: "outline-file-toggle",
    } : {}),
  };
}

export function DomainOutline({
  view,
  focus,
  onSelectDomain,
  onFocusDomain,
  onSelectFile,
  onSelectDockGroup,
  expandedFiles,
  onToggleFile,
}: DomainOutlineProps): ReactNode {
  const [openDomains, setOpenDomains] = useState<Record<string, boolean>>({});
  const [openDock, setOpenDock] = useState<Record<string, boolean>>({});
  const activeId = focusId(focus);
  if (!view) {
    return (
      <SidebarTreeOutline
        ariaLabel="业务域大纲"
        items={[]}
        empty="业务域投影加载后显示域大纲。"
      />
    );
  }
  const domains = displayableDomains(view.domains);
  if (domains.length === 0) {
    return (
      <SidebarTreeOutline
        ariaLabel="业务域大纲"
        items={[]}
        empty="当前规则下没有可展示的业务域。"
      />
    );
  }
  const items: SidebarTreeItem[] = domains.map((domain) => {
    const active = domain.id === activeId;
    const expanded = openDomains[domain.id] ?? active;
    const drillTitle = "展开/聚焦该域的四角色文件边界";
    const children: SidebarTreeItem[] = DOMAIN_ROLE_ORDER.flatMap((role) => {
      const files = domain.files.filter((file) => file.boundary_role === role);
      if (files.length === 0) return [];
      return [{
        id: `role:${domain.id}:${role}`,
        label: DOMAIN_ROLE_LABELS[role],
        count: files.length,
        selectable: false,
        foldable: false,
        expanded: true,
        className: `outline-role-item role-${role}`,
        labelClassName: "outline-role-label",
        leading: <span className="domain-role-dot" />,
        leadingClassName: `role-${role}`,
        children: files.map((file) => fileItem(file, DOMAIN_ROLE_LABELS[role], {
          ...(expandedFiles ? { expanded: expandedFiles } : {}),
          onSelect: onSelectFile,
          ...(onToggleFile ? { onToggleFile } : {}),
        })),
      }];
    });
    return {
      id: domain.id,
      label: domain.label,
      count: domain.file_count,
      title: `${domain.label} · ${domain.file_count} 个文件 · ${domain.loc} 行代码（点击在右侧查看域详情）`,
      selected: active,
      foldable: true,
      expanded,
      children,
      onSelect: () => onSelectDomain(domain),
      onToggleFold: () => setOpenDomains((previous) => ({ ...previous, [domain.id]: !expanded })),
      badge: domainAlert(domain),
      onToggleExpand: () => onFocusDomain(domain),
      expandIcon: active ? "−" : "+",
      expandPressed: active,
      expandTitle: drillTitle,
      expandAriaLabel: `${drillTitle}：${domain.label}`,
      onToggleExpandClassName: "outline-focus-domain",
    };
  });

  const dock = view.dock.filter((group) => group.files.length > 0);
  const groups: SidebarTreeGroup[] = dock.map((group) => {
    const open = openDock[group.id] === true;
    const groupLabel = DOCK_LABELS[group.id as keyof typeof DOCK_LABELS] ?? group.label;
    const files = [...group.files].sort((left, right) => right.loc - left.loc || left.file.localeCompare(right.file));
    return {
      id: group.id,
      label: groupLabel,
      count: group.files.length,
      title: DOMAIN_DOCK_HINT,
      open,
      onToggle: () => setOpenDock((previous) => ({ ...previous, [group.id]: !open })),
      ...(onSelectDockGroup ? {
        action: {
          title: `查看 ${groupLabel} 详情`,
          ariaLabel: `查看 ${groupLabel} 详情`,
          icon: "↗",
          onClick: () => onSelectDockGroup(group),
        },
      } : {}),
      items: files.map((file) => fileItem(file, null, { onSelect: onSelectFile })),
    };
  });

  return (
    <SidebarTreeOutline
      ariaLabel="业务域大纲"
      heading={{ label: "业务域", count: domains.length }}
      {...(dock.length > 0 ? {
        groupsHeading: { label: "共享 Dock", count: dock.reduce((sum, group) => sum + group.files.length, 0) },
      } : {})}
      items={items}
      groups={groups}
    />
  );
}
