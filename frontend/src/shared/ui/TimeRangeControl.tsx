import React from 'react';
import { useI18n } from '../i18n';
import { TIME_RANGES, type TimeRange } from '../types';
import { SegmentedControl } from './SegmentedControl';

interface TimeRangeControlProps {
  value: TimeRange;
  onChange: (range: TimeRange) => void;
  className?: string;
}

export const TimeRangeControl: React.FC<TimeRangeControlProps> = ({ value, onChange, className }) => {
  const { t } = useI18n();
  return (
    <SegmentedControl
      className={className}
      value={value}
      options={TIME_RANGES.map((k) => ({ value: k, label: t.perf.ranges[k] }))}
      onChange={onChange}
    />
  );
};
