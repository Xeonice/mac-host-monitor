import React from 'react';
import { useI18n } from '../shared/i18n';
import { NAV_ITEMS, type ServiceBadgeState, type TabKey } from './navigation';

interface MobileTabBarProps {
  tab: TabKey;
  serviceBadge: ServiceBadgeState;
  onSelectTab: (tab: TabKey) => void;
}

export const MobileTabBar: React.FC<MobileTabBarProps> = ({ tab, serviceBadge, onSelectTab }) => {
  const { t } = useI18n();

  return (
    <nav className="m-tabbar" aria-label={t.sidebar.views}>
      {NAV_ITEMS.map((item) => {
        const Icon = item.icon;
        return (
          <button
            key={item.key}
            type="button"
            className={`m-tab ${tab === item.key ? 'active' : ''}`}
            onClick={() => onSelectTab(item.key)}
          >
            {item.hasServiceBadge && serviceBadge.total > 0 && (
              <span className={`m-tab-dot ${serviceBadge.badgeCls || 'up'}`} />
            )}
            <Icon size={20} strokeWidth={1.9} />
            <span>{item.getShortLabel(t)}</span>
          </button>
        );
      })}
    </nav>
  );
};
