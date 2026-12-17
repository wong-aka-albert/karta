import { useState } from "react";
import type { AuditOverlay, AuditSymbol } from "../api/types";
import { IconButton } from "./Button";
import { kindIcon, shortPath, type InspectorNode } from "../shared/ui";

interface Props {
  data: AuditOverlay | null;
  loading: boolean;
  error: string | null;
  onClose(): void;
  onNode(node: InspectorNode): void;
  onSource(file: string, line: number): void;
}

type AuditTab = "issues" | "unresolved" | "isolated";

export function AuditPanel({ data, loading, error, onClose, onNode, onSource }: Props) {
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [tab, setTab] = useState<AuditTab>("unresolved");

  const chooseSymbol = (symbol: AuditSymbol) => onNode({
    id: symbol.id,
    label: symbol.label,
    kind: symbol.kind,
    file: symbol.file,
    line: symbol.line,
    end_line: symbol.line,
  });

  const openTab = (next: AuditTab) => {
    if (drawerOpen && tab === next) {
      setDrawerOpen(false);
    } else {
      setTab(next);
      setDrawerOpen(true);
    }
  };

  const coverages = data
    ? Object.entries(data.coverage).sort(([leftName, left], [rightName, right]) => (
      Number(left.extracted > 0) - Number(right.extracted > 0) || leftName.localeCompare(rightName)
    ))
    : [];

  return (
    <div className="overlay-bar-wrap">
      <div className="overlay-summary-bar audit-bar">
        <strong className="overlay-tag audit">Audit Lens</strong>
        {loading && <span className="tabular"><i className="spinner" /> 核对中…</span>}
        {error && <span className="source-error">{error}</span>}
        {data && (
          <>
            <button
              className={`summary-pill ${drawerOpen && tab === "issues" ? "active" : ""}`}
              onClick={() => openTab("issues")}
            >边问题 <b className="tabular">{data.audit.issues.length}</b></button>
            <button
              className={`summary-pill ${drawerOpen && tab === "unresolved" ? "active" : ""}`}
              onClick={() => openTab("unresolved")}
            >未解析 <b className="tabular">{data.unresolved.length}</b></button>
            <button
              className={`summary-pill ${drawerOpen && tab === "isolated" ? "active" : ""}`}
              onClick={() => openTab("isolated")}
            >孤立符号 <b className="tabular">{data.isolated_symbols.length}</b></button>
            <span className="coverage-inline tabular" title="各语言静态解析覆盖度">
              覆盖率：{coverages.slice(0, 4).map(([lang, cov]) => (
                <em key={lang} className={cov.extracted === 0 ? "uncovered" : ""}>
                  {lang} {cov.files ? Math.round(cov.extracted / cov.files * 100) : 100}%
                </em>
              ))}
            </span>
          </>
        )}
        <button className="bar-expand" onClick={() => setDrawerOpen((v) => !v)}>{drawerOpen ? "收起明细" : "展开明细"}</button>
        <IconButton className="bar-close" label="关闭 Audit Lens" onClick={onClose} />
      </div>
      {drawerOpen && data && (
        <section className="diagnostic-panel audit-panel">
          <div className="diagnostic-content">
            <div className="coverage-grid">
              {coverages.map(([language, coverage]) => (
                <div className={coverage.extracted === 0 ? "coverage-card uncovered" : "coverage-card"} key={language}>
                  <strong>{language}</strong><span className="tabular">{coverage.extracted}/{coverage.files}</span>
                  <div><i style={{ width: `${coverage.files ? coverage.extracted / coverage.files * 100 : 0}%` }} /></div>
                </div>
              ))}
            </div>
            <div className="audit-metrics tabular">
              <span>核对边 <strong>{data.audit.checked}</strong></span>
              <span>位置精度 <strong>{data.audit.checked ? (data.audit.located / data.audit.checked * 100).toFixed(1) : "—"}%</strong></span>
              <span>身份解释 <strong>{data.audit.checked ? (data.audit.explained / data.audit.checked * 100).toFixed(1) : "—"}%</strong></span>
            </div>
            {!data.source_available && <div className="wasm-note">当前产物不含可读源码根；精度项留空，图内诊断仍完整。</div>}
            {tab === "issues" && (
              <div className="diagnostic-list">
                {data.audit.issues.slice(0, 100).map((issue, index) => (
                  <button key={`${issue.src}-${issue.dst}-${index}`} onClick={() => onSource(issue.file, issue.line)}>
                    <strong className="tabular">{shortPath(issue.file)}:{issue.line}</strong><span>{issue.reason}</span><small>{issue.src} → {issue.dst}</small>
                  </button>
                ))}
                {data.audit.issues.length === 0 && <span className="diagnostic-empty">没有发现位置/身份审计问题。</span>}
              </div>
            )}
            {tab === "unresolved" && (
              <div className="diagnostic-list">
                {data.unresolved.slice(0, 100).map((ref, index) => (
                  <button key={`${ref.src}-${ref.line}-${index}`} onClick={() => onSource(ref.file, ref.line)}>
                    <strong>{ref.name}</strong><span className="tabular">{shortPath(ref.file)}:{ref.line} · {ref.relation}</span>
                  </button>
                ))}
                {data.unresolved.length === 0 && <span className="diagnostic-empty">没有未解析引用。</span>}
              </div>
            )}
            {tab === "isolated" && (
              <div className="diagnostic-list">
                {data.isolated_symbols.slice(0, 100).map((symbol) => (
                  <button key={symbol.id} onClick={() => chooseSymbol(symbol)}>
                    <strong>{kindIcon(symbol.kind)} {symbol.label}</strong><span className="tabular">{shortPath(symbol.file)}:{symbol.line}</span>
                  </button>
                ))}
                {data.isolated_symbols.length === 0 && <span className="diagnostic-empty">没有孤立符号。</span>}
              </div>
            )}
          </div>
        </section>
      )}
    </div>
  );
}