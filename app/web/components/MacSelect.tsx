import React, { useEffect, useId, useRef, useState } from 'react';

export interface MacSelectOption {
  value: string;
  label: string;
  meta?: string;
  group?: string;
  dotColor?: string;
}

interface MacSelectProps {
  value: string;
  options: MacSelectOption[];
  onChange: (value: string) => void;
  minWidth?: number;
  menuMinWidth?: number;
  ariaLabel?: string;
}

export const MacSelect: React.FC<MacSelectProps> = ({
  value,
  options,
  onChange,
  minWidth = 116,
  menuMinWidth,
  ariaLabel,
}) => {
  const [open, setOpen] = useState(false);
  const [focusIdx, setFocusIdx] = useState(-1);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const listboxId = useId();

  const selectedIdx = Math.max(
    0,
    options.findIndex((o) => o.value === value),
  );
  const selected = options[selectedIdx] || options[0];

  useEffect(() => {
    if (!open) return;
    setFocusIdx(selectedIdx);

    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false);
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open, selectedIdx]);

  // Ensure focused/selected item stays visible in scrollable menu
  useEffect(() => {
    if (!open || focusIdx < 0 || !listRef.current) return;
    const el = listRef.current.querySelector<HTMLElement>(`[data-opt-idx="${focusIdx}"]`);
    el?.scrollIntoView({ block: 'nearest' });
  }, [open, focusIdx]);

  const handleTriggerKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!open) {
        setOpen(true);
        setFocusIdx(selectedIdx);
        return;
      }
      const delta = e.key === 'ArrowDown' ? 1 : -1;
      setFocusIdx((cur) => (cur + delta + options.length) % options.length);
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      if (!open) {
        setOpen(true);
      } else if (focusIdx >= 0 && options[focusIdx]) {
        onChange(options[focusIdx].value);
        setOpen(false);
      }
    }
  };

  // Preserve visual grouping while maintaining flat index for keyboard nav
  const renderedItems: Array<
    | { kind: 'group'; title: string; isFirst: boolean }
    | { kind: 'option'; opt: MacSelectOption; idx: number }
  > = [];
  let lastGroup: string | undefined;
  options.forEach((opt, idx) => {
    if (opt.group && opt.group !== lastGroup) {
      renderedItems.push({ kind: 'group', title: opt.group, isFirst: idx === 0 });
      lastGroup = opt.group;
    } else if (!opt.group) {
      lastGroup = undefined;
    }
    renderedItems.push({ kind: 'option', opt, idx });
  });

  return (
    <div ref={rootRef} className={`mac-sel ${open ? 'open' : ''}`} style={{ minWidth }}>
      <button
        type="button"
        className="mac-sel-btn"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listboxId}
        aria-label={ariaLabel}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={handleTriggerKeyDown}
      >
        <span className="mac-sel-val">
          {selected?.dotColor && (
            <span className="mac-sel-dot" style={{ background: selected.dotColor }} />
          )}
          <span className="mac-sel-label">{selected?.label || '请选择'}</span>
        </span>
        <span className="mac-sel-chev" aria-hidden="true">
          <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M3.5 4.5 6 2l2.5 2.5" />
            <path d="M3.5 7.5 6 10l2.5-2.5" />
          </svg>
        </span>
      </button>

      {open && (
        <div
          ref={listRef}
          id={listboxId}
          role="listbox"
          className="mac-sel-menu"
          style={menuMinWidth ? { minWidth: menuMinWidth } : undefined}
        >
          {renderedItems.map((item, i) => {
            if (item.kind === 'group') {
              return (
                <div key={`g-${item.title}-${i}`} className={`mac-sel-group ${item.isFirst ? 'first' : ''}`}>
                  {item.title}
                </div>
              );
            }
            const { opt, idx } = item;
            const isSelected = opt.value === value;
            const isFocused = idx === focusIdx;
            return (
              <button
                key={opt.value}
                type="button"
                role="option"
                aria-selected={isSelected}
                data-opt-idx={idx}
                className={`mac-sel-opt ${isSelected ? 'selected' : ''} ${isFocused ? 'focused' : ''}`}
                onMouseEnter={() => setFocusIdx(idx)}
                onClick={() => {
                  onChange(opt.value);
                  setOpen(false);
                }}
              >
                <span className="mac-sel-check" aria-hidden="true">
                  {isSelected && (
                    <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M2.5 6.4 5 8.8 9.6 3.4" />
                    </svg>
                  )}
                </span>
                {opt.dotColor && <span className="mac-sel-dot" style={{ background: opt.dotColor }} />}
                <span className="mac-sel-opt-lbl">{opt.label}</span>
                {opt.meta && <span className="mac-sel-opt-meta tnum">{opt.meta}</span>}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
};
