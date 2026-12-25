import { useEffect, useState } from 'react';

export function useTheme() {
  const [dark, setDark] = useState<boolean>(() => {
    const initTheme = new URLSearchParams(window.location.search).get('theme');
    if (initTheme === 'dark') return true;
    if (initTheme === 'light') return false;
    return localStorage.getItem('monitor-theme') === 'dark';
  });

  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    localStorage.setItem('monitor-theme', dark ? 'dark' : 'light');
  }, [dark]);

  const toggleDark = () => setDark((d) => !d);

  return { dark, setDark, toggleDark };
}
