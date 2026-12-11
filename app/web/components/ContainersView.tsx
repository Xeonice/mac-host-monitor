import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { useI18n } from '../i18n';
import type { ContainerRow, HostProcessRow } from '../types';

interface ContainersViewProps {
  host: string;
  onJumpLogs: (service: string) => void;
}

type SortDir = 'asc' | 'desc';
type ContainerSortKey = 'name' | 'category' | 'status' | 'cpu' | 'memory';
type ProcessSortKey = 'pid' | 'name' | 'cpu' | 'rssMb';

interface SortRule<K extends string> {
  key: K;
  dir: SortDir;
}

function parseK8sContainerName(name: string): { display: string; category: string; logSvc: string } {
  const m = name.match(/^k8s_([^_]+)_([^_]+)_([^_]+)_/);
  if (m) {
    return {
      display: `${m[2]} (${m[1]})`,
      category: `K8s · ${m[3]}`,
      logSvc: `${m[3]}/${m[1]}`,
    };
  }
  return { display: name.replace(/^\//, ''), category: 'Docker', logSvc: name.replace(/^\//, '') };
}

function fmtMemMb(mb: number): string {
  if (mb >= 1024) return `${(mb / 1024).toFixed(2)} GB`;
  return `${Math.round(mb)} MB`;
}

function SortHeadCell<K extends string>({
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
            <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
              <path d="M3.5 4.5 6 2l2.5 2.5" />
              <path d="M3.5 7.5 6 10l2.5-2.5" />
            </svg>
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
  cols: Array<{ key: K; label: string; defaultDir: SortDir }>;
  activeKeys: K[];
  addLabel: string;
  ascLabel: string;
  descLabel: string;
  onAdd: (key: K) => void;
}) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const available = cols.filter((c) => !activeKeys.includes(c.key));

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false);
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

export const ContainersView: React.FC<ContainersViewProps> = ({ host, onJumpLogs }) => {
  const { t } = useI18n();
  const cv = t.containers;

  const containerCols = useMemo<Array<{ key: ContainerSortKey; label: string; defaultDir: SortDir }>>(
    () => [
      { key: 'name', label: cv.colContainer, defaultDir: 'asc' },
      { key: 'category', label: cv.colCategory, defaultDir: 'asc' },
      { key: 'status', label: cv.colStatus, defaultDir: 'asc' },
      { key: 'cpu', label: cv.colCpu, defaultDir: 'desc' },
      { key: 'memory', label: cv.colMemory, defaultDir: 'desc' },
    ],
    [cv],
  );

  const processCols = useMemo<Array<{ key: ProcessSortKey; label: string; defaultDir: SortDir }>>(
    () => [
      { key: 'pid', label: cv.colPid, defaultDir: 'asc' },
      { key: 'name', label: cv.colProcName, defaultDir: 'asc' },
      { key: 'cpu', label: cv.colCpu, defaultDir: 'desc' },
      { key: 'rssMb', label: cv.colMemory, defaultDir: 'desc' },
    ],
    [cv],
  );

  const [tab, setTab] = useState<'containers' | 'processes'>('containers');
  const [search, setSearch] = useState('');
  const [containers, setContainers] = useState<ContainerRow[]>([]);
  const [processes, setProcesses] = useState<HostProcessRow[]>([]);
  const [loading, setLoading] = useState(true);

  const [cSorts, setCSorts] = useState<SortRule<ContainerSortKey>[]>([{ key: 'cpu', dir: 'desc' }]);
  const [pSorts, setPSorts] = useState<SortRule<ProcessSortKey>[]>([{ key: 'cpu', dir: 'desc' }]);
  const bodyRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    bodyRef.current?.scrollTo({ top: 0 });
  }, [tab]);

  const load = async () => {
    try {
      const res = await api.getContainers(host);
      setContainers(res.containers);
      setProcesses(res.processes);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    setLoading(true);
    void load();
    const timer = setInterval(() => void load(), 10_000);
    return () => clearInterval(timer);
  }, [host]);

  function applySortClick<K extends string>(
    setter: React.Dispatch<React.SetStateAction<SortRule<K>[]>>,
    cols: Array<{ key: K; defaultDir: SortDir }>,
    key: K,
    multi: boolean,
  ) {
    const defaultDir = cols.find((c) => c.key === key)?.defaultDir || 'desc';
    setter((cur) => {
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
  }

  function addSortRule<K extends string>(
    setter: React.Dispatch<React.SetStateAction<SortRule<K>[]>>,
    cols: Array<{ key: K; defaultDir: SortDir }>,
    key: K,
  ) {
    const defaultDir = cols.find((c) => c.key === key)?.defaultDir || 'desc';
    setter((cur) => (cur.some((r) => r.key === key) ? cur : [...cur, { key, dir: defaultDir }]));
  }

  function flipSortRule<K extends string>(
    setter: React.Dispatch<React.SetStateAction<SortRule<K>[]>>,
    key: K,
  ) {
    setter((cur) => cur.map((r) => (r.key === key ? { ...r, dir: r.dir === 'desc' ? 'asc' : 'desc' } : r)));
  }

  function removeSortRule<K extends string>(
    setter: React.Dispatch<React.SetStateAction<SortRule<K>[]>>,
    key: K,
  ) {
    setter((cur) => cur.filter((r) => r.key !== key));
  }

  const q = search.trim().toLowerCase();

  const sortedContainers = useMemo(() => {
    const list = containers
      .map((c) => ({ row: c, meta: parseK8sContainerName(c.name) }))
      .filter(
        ({ row, meta }) =>
          !q ||
          meta.display.toLowerCase().includes(q) ||
          meta.category.toLowerCase().includes(q) ||
          row.name.toLowerCase().includes(q) ||
          row.image.toLowerCase().includes(q),
      );
    if (cSorts.length === 0) return list;
    list.sort((a, b) => {
      for (const rule of cSorts) {
        let cmp = 0;
        switch (rule.key) {
          case 'cpu':
            cmp = a.row.cpu - b.row.cpu;
            break;
          case 'memory':
            cmp = a.row.memory - b.row.memory;
            break;
          case 'name':
            cmp = a.meta.display.localeCompare(b.meta.display);
            break;
          case 'category':
            cmp = a.meta.category.localeCompare(b.meta.category);
            break;
          case 'status':
            cmp = a.row.status.localeCompare(b.row.status);
            break;
        }
        if (cmp !== 0) return cmp * (rule.dir === 'asc' ? 1 : -1);
      }
      return a.meta.display.localeCompare(b.meta.display);
    });
    return list;
  }, [containers, q, cSorts]);

  const sortedProcesses = useMemo(() => {
    const list = processes.filter(
      (p) => !q || p.name.toLowerCase().includes(q) || p.args.toLowerCase().includes(q) || String(p.pid).includes(q),
    );
    if (pSorts.length === 0) return list;
    list.sort((a, b) => {
      for (const rule of pSorts) {
        let cmp = 0;
        switch (rule.key) {
          case 'cpu':
            cmp = a.cpu - b.cpu;
            break;
          case 'rssMb':
            cmp = a.rssMb - b.rssMb;
            break;
          case 'pid':
            cmp = a.pid - b.pid;
            break;
          case 'name':
            cmp = a.name.localeCompare(b.name);
            break;
        }
        if (cmp !== 0) return cmp * (rule.dir === 'asc' ? 1 : -1);
      }
      return a.pid - b.pid;
    });
    return list;
  }, [processes, q, pSorts]);

  const isContainers = tab === 'containers';
  const activeCount = isContainers ? cSorts.length : pSorts.length;

  return (
    <div className="pane-page">
      <div className="toolbar">
        <div>
          <div className="page-title">{cv.title}</div>
          <div className="page-sub tnum">{cv.sub(containers.length, processes.length)}</div>
        </div>
        <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
          <div className="seg sm">
            <button className={isContainers ? 'active' : ''} onClick={() => setTab('containers')}>
              {cv.tabContainers(containers.length)}
            </button>
            <button className={!isContainers ? 'active' : ''} onClick={() => setTab('processes')}>
              {cv.tabProcesses(processes.length)}
            </button>
          </div>
          <div className="search-wrap" style={{ width: 184 }}>
            <svg
              className="search-ico"
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <circle cx="11" cy="11" r="7" />
              <path d="m20 20-3.5-3.5" />
            </svg>
            <input
              className="inp search-inp"
              placeholder={cv.searchPlaceholder}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </div>
        </div>
      </div>

      <div className="card table-card">
        <div className="sort-bar">
          <div className="sort-bar-left">
            <span className="sort-bar-lbl">{cv.sortLabel}</span>
            {activeCount === 0 && <span className="sort-empty">{cv.unsorted}</span>}
            {isContainers
              ? cSorts.map((r, i) => {
                  const lbl = containerCols.find((c) => c.key === r.key)?.label || r.key;
                  return (
                    <span key={r.key} className="sort-pill">
                      <button
                        type="button"
                        className="sort-pill-main"
                        title={cv.sortFlipTitle}
                        onClick={() => flipSortRule(setCSorts, r.key)}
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
                        onClick={() => removeSortRule(setCSorts, r.key)}
                      >
                        ×
                      </button>
                    </span>
                  );
                })
              : pSorts.map((r, i) => {
                  const lbl = processCols.find((c) => c.key === r.key)?.label || r.key;
                  return (
                    <span key={r.key} className="sort-pill">
                      <button
                        type="button"
                        className="sort-pill-main"
                        title={cv.sortFlipTitle}
                        onClick={() => flipSortRule(setPSorts, r.key)}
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
                        onClick={() => removeSortRule(setPSorts, r.key)}
                      >
                        ×
                      </button>
                    </span>
                  );
                })}

            {isContainers ? (
              <AddSortMenu
                cols={containerCols}
                activeKeys={cSorts.map((r) => r.key)}
                addLabel={cv.addSort}
                ascLabel={cv.asc}
                descLabel={cv.desc}
                onAdd={(k) => addSortRule(setCSorts, containerCols, k)}
              />
            ) : (
              <AddSortMenu
                cols={processCols}
                activeKeys={pSorts.map((r) => r.key)}
                addLabel={cv.addSort}
                ascLabel={cv.asc}
                descLabel={cv.desc}
                onAdd={(k) => addSortRule(setPSorts, processCols, k)}
              />
            )}

            {activeCount > 0 && (
              <button
                type="button"
                className="btn link"
                style={{ fontSize: 11.5 }}
                onClick={() => (isContainers ? setCSorts([]) : setPSorts([]))}
              >
                {cv.clearSort}
              </button>
            )}
          </div>
          <span className="sort-bar-hint">{cv.sortHint}</span>
        </div>

        {isContainers ? (
          <div className="tbl-head tbl-grid-containers">
            <SortHeadCell label={cv.colContainer} colKey="name" rules={cSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setCSorts, containerCols, k, m)} />
            <SortHeadCell label={cv.colCategory} colKey="category" rules={cSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setCSorts, containerCols, k, m)} />
            <SortHeadCell label={cv.colStatus} colKey="status" rules={cSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setCSorts, containerCols, k, m)} />
            <SortHeadCell label={cv.colCpu} colKey="cpu" rules={cSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setCSorts, containerCols, k, m)} />
            <SortHeadCell label={cv.colMemory} colKey="memory" rules={cSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setCSorts, containerCols, k, m)} />
            <div className="tbl-hcell right">{cv.colLogs}</div>
          </div>
        ) : (
          <div className="tbl-head tbl-grid-processes">
            <SortHeadCell label={cv.colPid} colKey="pid" rules={pSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setPSorts, processCols, k, m)} />
            <SortHeadCell label={cv.colProcName} colKey="name" rules={pSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setPSorts, processCols, k, m)} />
            <SortHeadCell label={cv.colCpu} colKey="cpu" rules={pSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setPSorts, processCols, k, m)} />
            <SortHeadCell label={cv.colMemory} colKey="rssMb" rules={pSorts} title={cv.sortBtnTitle} onClick={(k, m) => applySortClick(setPSorts, processCols, k, m)} />
            <div className="tbl-hcell">{cv.colCommand}</div>
          </div>
        )}

        <div ref={bodyRef} className="tbl-body tnum">
          {loading ? (
            <div style={{ padding: 28, textAlign: 'center', color: 'var(--w-text-3)' }}>{cv.loading}</div>
          ) : isContainers ? (
            sortedContainers.length > 0 ? (
              sortedContainers.map(({ row: c, meta: info }) => {
                const isUp = c.status.toLowerCase().startsWith('up');
                return (
                  <div className="tbl-row tbl-grid-containers" key={c.id}>
                    <div className="tbl-cell ellip c-name" title={info.display}>
                      <strong>{info.display}</strong>
                    </div>
                    <div className="tbl-cell c-cat">
                      <span className="pill-tag">{info.category}</span>
                    </div>
                    <div className="tbl-cell c-status">
                      <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, whiteSpace: 'nowrap' }}>
                        <span className={`sdot ${isUp ? 'up' : 'down'}`} />
                        <span style={{ color: 'var(--w-text-2)' }}>{c.status}</span>
                      </span>
                    </div>
                    <div className="tbl-cell c-cpu">{c.cpu.toFixed(2)}%</div>
                    <div className="tbl-cell c-mem">{fmtMemMb(c.memory)}</div>
                    <div className="tbl-cell right c-log">
                      <button className="btn link flush-r" onClick={() => onJumpLogs(info.logSvc)}>
                        {cv.view}
                      </button>
                    </div>
                  </div>
                );
              })
            ) : (
              <div style={{ textAlign: 'center', color: 'var(--w-text-3)', padding: 24 }}>{cv.emptyContainers}</div>
            )
          ) : sortedProcesses.length > 0 ? (
            sortedProcesses.map((p) => (
              <div className="tbl-row tbl-grid-processes" key={p.pid}>
                <div className="tbl-cell mono p-pid" style={{ color: 'var(--w-text-3)' }}>
                  {p.pid}
                </div>
                <div className="tbl-cell ellip p-name" title={p.name}>
                  <strong>{p.name}</strong>
                </div>
                <div className="tbl-cell p-cpu">{p.cpu.toFixed(1)}%</div>
                <div className="tbl-cell p-mem">
                  {fmtMemMb(p.rssMb)} ({p.memPct.toFixed(1)}%)
                </div>
                <div className="tbl-cell mono ellip p-cmd" style={{ color: 'var(--w-text-2)', fontSize: 11 }} title={p.args}>
                  {p.args}
                </div>
              </div>
            ))
          ) : (
            <div style={{ textAlign: 'center', color: 'var(--w-text-3)', padding: 24 }}>{cv.emptyProcesses}</div>
          )}
        </div>
      </div>
    </div>
  );
};
