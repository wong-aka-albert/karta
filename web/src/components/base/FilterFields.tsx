/**
 * 左栏共用表单控件：统一走「固定标签列 + 100% 宽输入」的对齐栅格。
 *
 * 本文件包含:
 * - [`FilterField`] —唯一的字段骨架（label / span.filter-label / span.field-control），
 *   `TextFilter`、`NumberFilter`、`SelectFilter`、`RangeFilter` 全部复用它，DOM 结构完全一致；
 * - [`TextFilter`] —文本过滤（失焦/回车提交，可选内联 × 清空）；
 * - [`NumberFilter`] —整数预算输入（提交时夹到 min..=max，非法值回滚）；
 * - [`SelectFilter`] —投影/筛选用下拉框（与文本/数字保持同一标签列宽）；
 * - [`RangeFilter`] —低维数值滑杆（同一栅格，右侧显示当前值）。
 *
 * 约束：筛选与投影参数只出现在左栏；画布头只保留摘要与最多一个主动作。
 */

import { useEffect, useState, type ReactNode } from "react";

interface FilterFieldProps {
  label: string;
  htmlFor?: string;
  title?: string | undefined;
  children: ReactNode;
}

/** 所有控件共用的字段骨架；不要在视图里另写一份 label + input 的外壳。 */
export function FilterField({ label, htmlFor, title, children }: FilterFieldProps) {
  return (
    <label className="contract-field filter-field" htmlFor={htmlFor} title={title}>
      <span className="filter-label">{label}</span>
      <span className="field-control">{children}</span>
    </label>
  );
}

interface TextFilterProps {
  label: string;
  value: string | null;
  placeholder: string;
  /** 有值时在输入框内显示 `×`（焦点表等单值参数的清除入口）。 */
  clearable?: boolean;
  onCommit(value: string | null): void;
}

export function TextFilter({ label, value, placeholder, clearable, onCommit }: TextFilterProps) {
  const [draft, setDraft] = useState(value ?? "");
  useEffect(() => setDraft(value ?? ""), [value]);
  const commit = () => {
    const next = draft.trim();
    if (next === (value ?? "").trim()) return;
    onCommit(next === "" ? null : next);
  };
  return (
    <FilterField label={label}>
      <span className="field-input">
        <input
          className="filter-input"
          value={draft}
          placeholder={placeholder}
          onChange={(event) => setDraft(event.target.value)}
          onBlur={commit}
          onKeyDown={(event) => {
            if (event.key !== "Enter") return;
            event.preventDefault();
            commit();
          }}
        />
        {clearable && draft !== "" && (
          <button
            type="button"
            className="field-clear"
            title={`清除${label}`}
            aria-label={`清除${label}`}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => {
              setDraft("");
              onCommit(null);
            }}
          >×</button>
        )}
      </span>
    </FilterField>
  );
}

interface NumberFilterProps {
  label: string;
  value: number;
  min: number;
  max: number;
  onCommit(value: number): void;
}

export function NumberFilter({ label, value, min, max, onCommit }: NumberFilterProps) {
  const [draft, setDraft] = useState(String(value));
  useEffect(() => setDraft(String(value)), [value]);
  const commit = () => {
    const parsed = Number(draft);
    if (!Number.isFinite(parsed)) {
      setDraft(String(value));
      return;
    }
    const clamped = Math.max(min, Math.min(max, Math.round(parsed)));
    setDraft(String(clamped));
    if (clamped !== value) onCommit(clamped);
  };
  return (
    <FilterField label={label}>
      <span className="field-input">
        <input
          className="filter-input"
          type="number"
          min={min}
          max={max}
          value={draft}
          onChange={(event) => setDraft(event.target.value)}
          onBlur={commit}
          onKeyDown={(event) => {
            if (event.key !== "Enter") return;
            event.preventDefault();
            commit();
          }}
        />
      </span>
    </FilterField>
  );
}

export interface SelectOption {
  value: string;
  label: string;
  title?: string | undefined;
}

interface SelectFilterProps {
  label: string;
  value: string;
  title?: string | undefined;
  options: readonly SelectOption[];
  onChange(value: string): void;
}

export function SelectFilter({ label, value, title, options, onChange }: SelectFilterProps) {
  return (
    <FilterField label={label} title={title}>
      <select
        className="filter-input filter-select"
        value={value}
        title={title}
        onChange={(event) => onChange(event.target.value)}
      >
        {options.map((option) => (
          <option key={option.value} value={option.value} title={option.title}>{option.label}</option>
        ))}
      </select>
    </FilterField>
  );
}

interface RangeFilterProps {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  /** 当前值用统一口径展示；缺省显示原值。 */
  display?: ReactNode;
  onChange(value: number): void;
}

export function RangeFilter({ label, value, min, max, step, display, onChange }: RangeFilterProps) {
  return (
    <FilterField label={label}>
      <span className="field-range">
        <input
          className="filter-input"
          type="range"
          min={min}
          max={max}
          step={step ?? 1}
          value={value}
          onChange={(event) => onChange(Number(event.target.value))}
        />
        <output className="tabular">{display ?? value}</output>
      </span>
    </FilterField>
  );
}
