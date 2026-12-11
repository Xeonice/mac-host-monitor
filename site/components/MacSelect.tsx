'use client';

import React, { useEffect, useRef, useState } from 'react';

export interface MacSelectOption {
  value: string;
  label: string;
  meta?: string;
}

interface MacSelectProps {
  ariaLabel: string;
  value: string;
  options: MacSelectOption[];
  onChange: (value: string) => void;
  fullWidth?: boolean;
}

export const MacSelect: React.FC<MacSelectProps> = ({
  ariaLabel,
  value,
  options,
  onChange,
  fullWidth = false,
}) => {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const current = options.find((o) => o.value === value) || options[0];

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  return (
    <div ref={wrapRef} className={`mac-sel ${fullWidth ? 'full' : ''}`}>
      <button
        type="button"
        aria-label={ariaLabel}
        aria-expanded={open}
        className={`mac-sel-btn ${fullWidth ? 'full' : ''}`}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{current?.label}</span>
        <svg
          width="11"
          height="11"
          viewBox="0 0 12 12"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M3 4.5 6 7.5l3-3" />
        </svg>
      </button>

      {open && (
        <div className={`mac-sel-menu ${fullWidth ? 'full' : ''}`} role="listbox">
          {options.map((opt) => (
            <button
              key={opt.value}
              type="button"
              role="option"
              aria-selected={opt.value === value}
              className={`mac-sel-opt ${opt.value === value ? 'selected' : ''}`}
              onClick={() => {
                onChange(opt.value);
                setOpen(false);
              }}
            >
              <span>{opt.label}</span>
              {opt.meta && <span className="mac-sel-meta mono">{opt.meta}</span>}
            </button>
          ))}
        </div>
      )}
    </div>
  );
};
