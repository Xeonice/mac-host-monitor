import React from 'react';

export interface IconProps {
  size?: number;
  strokeWidth?: number;
  className?: string;
  style?: React.CSSProperties;
  'aria-hidden'?: React.AriaAttributes['aria-hidden'];
}

interface BaseIconProps extends IconProps {
  viewBox?: string;
  strokeLinejoin?: 'round';
  filled?: boolean;
  children: React.ReactNode;
}

const BaseIcon: React.FC<BaseIconProps> = ({
  size = 15,
  strokeWidth = 1.8,
  viewBox = '0 0 24 24',
  strokeLinejoin,
  filled = false,
  className,
  style,
  children,
  ...rest
}) => (
  <svg
    width={size}
    height={size}
    viewBox={viewBox}
    fill={filled ? 'currentColor' : 'none'}
    stroke={filled ? undefined : 'currentColor'}
    strokeWidth={filled ? undefined : strokeWidth}
    strokeLinecap={filled ? undefined : 'round'}
    strokeLinejoin={filled ? undefined : strokeLinejoin}
    className={className}
    style={style}
    {...rest}
  >
    {children}
  </svg>
);

export const SunIcon: React.FC<IconProps> = ({ size = 14, strokeWidth = 1.9, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <circle cx="12" cy="12" r="4" />
    <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41" />
  </BaseIcon>
);

export const MoonIcon: React.FC<IconProps> = ({ size = 14, strokeWidth = 1.9, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
  </BaseIcon>
);

export const PerfIcon: React.FC<IconProps> = ({ size = 15, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <path d="M3 12h4l3-7 4 14 3-7h4" />
  </BaseIcon>
);

export const ServicesIcon: React.FC<IconProps> = ({ size = 15, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <circle cx="12" cy="12" r="9" />
    <path d="m9 12 2 2 4-4" />
  </BaseIcon>
);

export const ContainersIcon: React.FC<IconProps> = ({ size = 15, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <rect x="3" y="4" width="18" height="7" rx="2" />
    <rect x="3" y="13" width="18" height="7" rx="2" />
  </BaseIcon>
);

export const LogsIcon: React.FC<IconProps> = ({ size = 15, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <path d="M4 6h16M4 12h12M4 18h8" />
  </BaseIcon>
);

export const AlertsIcon: React.FC<IconProps> = ({ size = 15, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} {...rest}>
    <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
    <path d="M13.73 21a2 2 0 0 1-3.46 0" />
  </BaseIcon>
);

export const SearchIcon: React.FC<IconProps> = ({ size = 13, strokeWidth = 2, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} strokeLinejoin="round" {...rest}>
    <circle cx="11" cy="11" r="7" />
    <path d="m20 20-3.5-3.5" />
  </BaseIcon>
);

export const ChevronsUpDownIcon: React.FC<IconProps> = ({ size = 11, strokeWidth = 1.6, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} viewBox="0 0 12 12" strokeLinejoin="round" {...rest}>
    <path d="M3.5 4.5 6 2l2.5 2.5" />
    <path d="M3.5 7.5 6 10l2.5-2.5" />
  </BaseIcon>
);

export const ChevronDownIcon: React.FC<IconProps> = ({ size = 10, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} viewBox="0 0 12 12" {...rest}>
    <path d="M3 4.5 6 7.5l3-3" />
  </BaseIcon>
);

export const ChevronRightIcon: React.FC<IconProps> = ({ size = 11, strokeWidth = 1.8, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} viewBox="0 0 12 12" {...rest}>
    <path d="M4.5 2.5 8 6l-3.5 3.5" />
  </BaseIcon>
);

export const MoreDotsIcon: React.FC<IconProps & { dotRadius?: number }> = ({
  size = 15,
  dotRadius = 1.8,
  ...rest
}) => (
  <BaseIcon size={size} filled {...rest}>
    <circle cx="5" cy="12" r={dotRadius} />
    <circle cx="12" cy="12" r={dotRadius} />
    <circle cx="19" cy="12" r={dotRadius} />
  </BaseIcon>
);

export const GlobeIcon: React.FC<IconProps> = ({ size = 14, strokeWidth = 1.85, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} strokeLinejoin="round" {...rest}>
    <circle cx="12" cy="12" r="9" />
    <path d="M3.6 9h16.8M3.6 15h16.8M12 3a14 14 0 0 0 0 18M12 3a14 14 0 0 1 0 18" />
  </BaseIcon>
);

export const BrandHostIcon: React.FC<IconProps> = ({ size = 14, strokeWidth = 1.9, ...rest }) => (
  <BaseIcon size={size} strokeWidth={strokeWidth} strokeLinejoin="round" {...rest}>
    <rect x="2" y="7" width="20" height="10" rx="3" />
    <circle cx="17.5" cy="12" r="1" fill="currentColor" stroke="none" />
  </BaseIcon>
);
