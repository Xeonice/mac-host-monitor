import React, { createContext, useContext, useEffect, useMemo, useState } from 'react';
import { translateDynamic } from './dynamic';
import { enMessages } from './en';
import { jaMessages } from './ja';
import { isLocale, LOCALE_OPTIONS, type AppMessages, type Locale } from './messages';
import { zhMessages } from './zh';

export { isLocale, LOCALE_OPTIONS, translateDynamic, type AppMessages, type Locale };

const MESSAGES: Record<Locale, AppMessages> = {
  zh: zhMessages,
  en: enMessages,
  ja: jaMessages,
};

interface I18nCtxValue {
  locale: Locale;
  setLocale: (loc: Locale) => void;
  t: AppMessages;
  td: (text: string) => string;
}

const I18nContext = createContext<I18nCtxValue>({
  locale: 'zh',
  setLocale: () => {},
  t: MESSAGES.zh,
  td: (s) => s,
});

function detectInitialLocale(): Locale {
  try {
    const params = new URLSearchParams(window.location.search);
    const qLang = (params.get('lang') || '').toLowerCase();
    if (isLocale(qLang)) return qLang;
    const saved = localStorage.getItem('monitor-locale');
    if (isLocale(saved)) return saved;
    const nav = (navigator.language || '').toLowerCase();
    if (nav.startsWith('ja')) return 'ja';
    if (nav.startsWith('zh')) return 'zh';
    return 'en';
  } catch {
    return 'zh';
  }
}

export const I18nProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [locale, setLocaleState] = useState<Locale>(detectInitialLocale);

  useEffect(() => {
    document.documentElement.lang = MESSAGES[locale].langTag;
    document.title = MESSAGES[locale].pageTitle;
    try {
      localStorage.setItem('monitor-locale', locale);
    } catch {
      // ignore
    }
  }, [locale]);

  const value = useMemo<I18nCtxValue>(
    () => ({
      locale,
      setLocale: setLocaleState,
      t: MESSAGES[locale],
      td: (s: string) => translateDynamic(s, locale),
    }),
    [locale],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
};

export function useI18n() {
  return useContext(I18nContext);
}
