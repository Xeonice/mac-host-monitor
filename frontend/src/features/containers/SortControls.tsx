import React, { useRef, useState } from 'react';
import { useI18n } from '../../shared/i18n';
import { ChevronsUpDownIcon } from '../../shared/ui/icons';
import { useDismiss } from '../../shared/ui/useDismiss';
import type { SortDir, SortRule, SortRulesController } from './useSortRules';

export interface SortColumnMeta<K extends string> {
  key: K;
  label: string;
  defaultDir: SortDir;
}

export function SortHeadCell<K extends string>({
  label,
  colKey,
  rules,
  title,
  onClick,
}: {
  label: string;
  colKey: K;
  rules: SortRule<K>[];
  title: string;
  onClick: (k: K, multi: boolean) => void;
}) {
  const idx = rules.findIndex((r) => r.key === colKey);
  const rule = idx >= 0 ? rules[idx] : null;
  const showPriority = rules.length > 1 && idx >= 0;

  return (
    <div className={`tbl-hcell sortable ${rule ? 'active' : ''}`}>
      <button
        type="button"
        className="th-sort-btn"
        title={title}
        onClick={(e) => onClick(colKey, e.shiftKey || e.metaKey || e.ctrlKey)}
      >
        <span>{label}</span>
        {showPriority && <span className="sort-badge tnum">{idx + 1}</span>}
        <span className="th-sort-ico" aria-hidden="true">
          {rule ? (
            <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
              {rule.dir === 'desc' ? <path d="M2.5 4.2 6 7.8l3.5-3.6" /> : <path d="M2.5 7.8 6 4.2l3.5 3.6" />}
            </svg>
          ) : (
            <ChevronsUpDownIcon size={10} strokeWidth={1.5} />
          )}
        </span>
      </button>
    </div>
  );
}

function AddSortMenu<K extends string>({
  cols,
  activeKeys,
  addLabel,
  ascLabel,
  descLabel,
  onAdd,
}: {
  cols: ReadonlyArray<SortColumnMeta<K>>;
  activeKeys: K[];
  addLabel: string;
  ascLabel: string;
  descLabel: string;
  onAdd: (key: K) => void;
}) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const available = cols.filter((c) => !activeKeys.includes(c.key));

  useDismiss(wrapRef, () => setOpen(false), open);

  if (available.length === 0) return null;

  return (
    <div ref={wrapRef} className="sort-add-wrap">
      <button type="button" className={`sort-add-btn ${open ? 'open' : ''}`} onClick={() => setOpen((v) => !v)}>
        <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
          <path d="M6 2.2v7.6M2.2 6h7.6" />
        </svg>
        {addLabel}
      </button>
      {open && (
        <div className="mac-sel-menu" style={{ minWidth: 148 }}>
          {available.map((col) => (
            <button
              key={col.key}
              type="button"
              className="mac-sel-opt"
              onClick={() => {
                onAdd(col.key);
                setOpen(false);
              }}
            >
              <span className="mac-sel-opt-lbl">{col.label}</span>
              <span className="mac-sel-opt-meta">{col.defaultDir === 'desc' ? descLabel : ascLabel}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export function SortBar<K extends string>({
  cols,
  sort,
}: {
  cols: ReadonlyArray<SortColumnMeta<K>>;
  sort: SortRulesController<K>;
}) {
  const { t } = useI18n();
  const cv = t.containers;
  const activeCount = sort.rules.length;

  return (
    <div className="sort-bar">
      <div className="sort-bar-left">
        <span className="sort-bar-lbl">{cv.sortLabel}</span>
        {activeCount === 0 && <span className="sort-empty">{cv.unsorted}</span>}
        {sort.rules.map((r, i) => {
          const lbl = cols.find((c) => c.key === r.key)?.label || r.key;
          return (
            <span key={r.key} className="sort-pill">
              <button
                type="button"
                className="sort-pill-main"
                title={cv.sortFlipTitle}
                onClick={() => sort.flipRule(r.key)}
              >
                {activeCount > 1 && <span className="sort-badge tnum">{i + 1}</span>}
                <span>{lbl}</span>
                <span className="sort-dir">{r.dir === 'desc' ? '↓' : '↑'}</span>
              </button>
              <button
                type="button"
                className="sort-pill-x"
                aria-label={cv.sortRemoveTitle(lbl)}
                title={cv.sortRemoveTitle(lbl)}
                onClick={() => sort.removeRule(r.key)}
              >
                ×
              </button>
            </span>
          );
        })}

        <AddSortMenu
          cols={cols}
          activeKeys={sort.rules.map((r) => r.key)}
          addLabel={cv.addSort}
          ascLabel={cv.asc}
          descLabel={cv.desc}
          onAdd={sort.addRule}
        />

        {activeCount > 0 && (
          <button
            type="button"
            className="btn link"
            style={{ fontSize: 11.5 }}
            onClick={sort.clearRules}
          >
            {cv.clearSort}
          </button>
        )}
      </div>
      <span className="sort-bar-hint">{cv.sortHint}</span>
    </div>
  );
}
