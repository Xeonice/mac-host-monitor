import { useState } from 'react';

export type SortDir = 'asc' | 'desc';

export interface SortRule<K extends string> {
  key: K;
  dir: SortDir;
}

export interface SortColumnDef<K extends string, T> {
  key: K;
  label: string;
  defaultDir: SortDir;
  compare: (a: T, b: T) => number;
}

export interface SortRulesController<K extends string> {
  rules: SortRule<K>[];
  toggleColumn: (key: K, multi: boolean) => void;
  addRule: (key: K) => void;
  flipRule: (key: K) => void;
  removeRule: (key: K) => void;
  clearRules: () => void;
}

export function sortByRules<K extends string, T>(
  items: readonly T[],
  rules: readonly SortRule<K>[],
  cols: ReadonlyArray<SortColumnDef<K, T>>,
  tieBreak: (a: T, b: T) => number,
): T[] {
  const list = [...items];
  if (rules.length === 0) return list;
  const cmpMap = new Map(cols.map((c) => [c.key, c.compare]));
  list.sort((a, b) => {
    for (const rule of rules) {
      const compare = cmpMap.get(rule.key);
      const cmp = compare ? compare(a, b) : 0;
      if (cmp !== 0) return cmp * (rule.dir === 'asc' ? 1 : -1);
    }
    return tieBreak(a, b);
  });
  return list;
}

export function useSortRules<K extends string, T>(
  cols: ReadonlyArray<SortColumnDef<K, T>>,
  initial: SortRule<K>[],
): SortRulesController<K> {
  const [rules, setRules] = useState<SortRule<K>[]>(initial);

  const toggleColumn = (key: K, multi: boolean) => {
    const defaultDir = cols.find((c) => c.key === key)?.defaultDir || 'desc';
    setRules((cur) => {
      const idx = cur.findIndex((r) => r.key === key);
      if (idx >= 0) {
        if (cur[idx].dir === defaultDir) {
          const next = [...cur];
          next[idx] = { key, dir: defaultDir === 'desc' ? 'asc' : 'desc' };
          return next;
        }
        return cur.filter((_, i) => i !== idx);
      }
      if (multi) return [...cur, { key, dir: defaultDir }];
      return [{ key, dir: defaultDir }];
    });
  };

  const addRule = (key: K) => {
    const defaultDir = cols.find((c) => c.key === key)?.defaultDir || 'desc';
    setRules((cur) => (cur.some((r) => r.key === key) ? cur : [...cur, { key, dir: defaultDir }]));
  };

  const flipRule = (key: K) => {
    setRules((cur) => cur.map((r) => (r.key === key ? { ...r, dir: r.dir === 'desc' ? 'asc' : 'desc' } : r)));
  };

  const removeRule = (key: K) => {
    setRules((cur) => cur.filter((r) => r.key !== key));
  };

  const clearRules = () => setRules([]);

  return { rules, toggleColumn, addRule, flipRule, removeRule, clearRules };
}
