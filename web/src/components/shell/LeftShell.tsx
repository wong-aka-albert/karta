import { useRef, type ReactNode } from "react";
import type { AuditOverlay, DataClient } from "../../api/types";
import { useData } from "../../hooks/useData";
import { IconButton } from "../base/Button";
import { GraphHealthPanel, healthTone } from "../panels/GraphHealth";

export type SidebarPanel = "explorer" | "impact" | "health";

interface Props {
  client: DataClient;
  activePanel: SidebarPanel;
  explorer: ReactNode;
  impactPanel: ReactNode;
  impactCount: number;
  stale: { changed: number; removed: number; sample: string[] } | null;
  onSelectPanel(panel: SidebarPanel): void;
  onDismissStale(): void;
  onHealthNode?: Parameters<typeof GraphHealthPanel>[0]["onNode"];
  onHealthSource?: Parameters<typeof GraphHealthPanel>[0]["onSource"];
  onClose(): void;
}

function ActivityIcon({ panel }: { panel: SidebarPanel }) {
  if (panel === "explorer") {
    return (
      <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
        <path d="M3.5 3.5h5l1.6 1.8h6.4v11.2h-13z" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" />
        <path d="M6.2 8.5h7.6M6.2 11.2h5.4" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
      </svg>
    );
  }
  if (panel === "impact") {
    return (
      <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
        <circle cx="12" cy="10" r="6" stroke="currentColor" strokeWidth="1.4" />
        <circle cx="12" cy="10" r="2.2" fill="currentColor" />
        <path d="M12 2v3.2M12 14.8V18M4 10h3.8M16.2 10H20" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
      </svg>
    );
  }
  return (
    <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
      <path d="M2 10.2h3.8l1.9-4.8 3.4 9 2-4.2H18" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** 纯左栏外壳：Activity Bar、标题与滚动容器；视图导航由调用方作为一个整体注入。 */
export function LeftShell(props: Props) {
  const healthActive = props.activePanel === "health";
  const healthCacheRef = useRef<AuditOverlay | null>(null);
  const healthAudit = useData(
    () => {
      if (!healthActive) return Promise.resolve(healthCacheRef.current);
      return props.client.audit().then((data) => {
        healthCacheRef.current = data;
        return data;
      });
    },
    [props.client, healthActive],
  );
  const healthData = healthAudit.data;
  const healthLoading = healthActive && healthAudit.loading;
  const healthError = healthActive ? healthAudit.error : null;
  const tone = healthTone(props.stale, healthData, healthLoading, healthError);
  const title = props.activePanel === "impact" ? "影响面" : props.activePanel === "health" ? "图健康" : "视图导航";
  const badge = props.impactCount > 0 ? (props.impactCount > 99 ? "99+" : String(props.impactCount)) : null;

  return (
    <aside className={`left-sidebar panel sidebar-panel-${props.activePanel}`}>
      <nav className="activity-bar" aria-label="左栏面板">
        {(["explorer", "impact", "health"] as const).map((panel) => (
          <button
            key={panel}
            type="button"
            className={`activity-item${props.activePanel === panel ? " active" : ""}`}
            data-panel={panel}
            aria-label={panel === "explorer" ? "视图导航" : panel === "impact" ? "影响面" : "图健康"}
            aria-pressed={props.activePanel === panel}
            title={panel === "explorer" ? "当前视图的目录、模式与筛选" : panel === "impact" ? "影响面：震源、差异基线与波及深度" : "图健康：索引新鲜度、解析体检与语言覆盖"}
            onClick={() => props.onSelectPanel(panel)}
          >
            <ActivityIcon panel={panel} />
            {panel === "impact" && badge !== null && <span className="activity-badge tabular" aria-label={`${props.impactCount} 个震源`}>{badge}</span>}
            {panel === "health" && tone !== "healthy" && <span className={`activity-dot tone-${tone}`} data-tone={tone} aria-hidden="true" />}
          </button>
        ))}
      </nav>
      <div className="sidebar-panel-content">
        <div className="panel-heading">
          <strong className="sidebar-title">{title}</strong>
          <div className="heading-actions">
            <IconButton className="panel-close" label="收起左侧导览栏" title="收起左侧导览栏 (快捷键 [)" onClick={props.onClose} />
          </div>
        </div>
        <div className={`sidebar-scroll sidebar-panel-body sidebar-${props.activePanel}-body`}>
          {props.activePanel === "explorer" ? props.explorer : props.activePanel === "impact" ? props.impactPanel : (
            <GraphHealthPanel
              data={healthData}
              loading={healthLoading}
              error={healthError}
              stale={props.stale}
              onDismissStale={props.onDismissStale}
              {...(props.onHealthNode ? { onNode: props.onHealthNode } : {})}
              {...(props.onHealthSource ? { onSource: props.onHealthSource } : {})}
            />
          )}
        </div>
      </div>
    </aside>
  );
}
