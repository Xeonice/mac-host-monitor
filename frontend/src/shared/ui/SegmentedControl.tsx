import React from 'react';

export interface SegmentedOption<T extends string> {
  value: T;
  label: React.ReactNode;
}

interface SegmentedControlProps<T extends string> {
  value: T;
  options: ReadonlyArray<SegmentedOption<T>>;
  onChange: (value: T) => void;
  className?: string;
  style?: React.CSSProperties;
  buttonStyle?: React.CSSProperties;
  role?: React.AriaRole;
  ariaLabel?: string;
}

export function SegmentedControl<T extends string>({
  value,
  options,
  onChange,
  className,
  style,
  buttonStyle,
  role,
  ariaLabel,
}: SegmentedControlProps<T>) {
  const cls = className ? `seg sm ${className}` : 'seg sm';
  return (
    <div className={cls} style={style} role={role} aria-label={ariaLabel}>
      {options.map((opt) => (
        <button
          key={opt.value}
          type="button"
          className={value === opt.value ? 'active' : ''}
          style={buttonStyle}
          onClick={() => onChange(opt.value)}
        >
          {opt.label}
        </button>
      ))}
    </div>
  );
}
