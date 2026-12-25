import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import { formatMemMb } from '../../shared/lib/format';
import type { ContainerRow, HostProcessRow } from '../../shared/types';
import { SearchIcon } from '../../shared/ui/icons';
import { SegmentedControl } from '../../shared/ui/SegmentedControl';
import { SortBar, SortHeadCell } from './SortControls';
import { sortByRules, useSortRules, type SortColumnDef } from './useSortRules';

interface ContainersViewProps {
  host: string;
  onJumpLogs: (service: string) => void;
}

type ContainerSortKey = 'name' | 'category' | 'status' | 'cpu' | 'memory';
type ProcessSortKey = 'pid' | 'name' | 'cpu' | 'rssMb';

interface ParsedContainer {
  row: ContainerRow;
  meta: { display: string; category: string; logSvc: string };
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

export const ContainersView: React.FC<ContainersViewProps> = ({ host, onJumpLogs }) => {
  const { t } = useI18n();
  const cv = t.containers;

  const containerCols = useMemo<Array<SortColumnDef<ContainerSortKey, ParsedContainer>>>(
    () => [
      { key: 'name', label: cv.colContainer, defaultDir: 'asc', compare: (a, b) => a.meta.display.localeCompare(b.meta.display) },
      { key: 'category', label: cv.colCategory, defaultDir: 'asc', compare: (a, b) => a.meta.category.localeCompare(b.meta.category) },
      { key: 'status', label: cv.colStatus, defaultDir: 'asc', compare: (a, b) => a.row.status.localeCompare(b.row.status) },
      { key: 'cpu', label: cv.colCpu, defaultDir: 'desc', compare: (a, b) => a.row.cpu - b.row.cpu },
      { key: 'memory', label: cv.colMemory, defaultDir: 'desc', compare: (a, b) => a.row.memory - b.row.memory },
    ],
    [cv],
  );

  const processCols = useMemo<Array<SortColumnDef<ProcessSortKey, HostProcessRow>>>(
    () => [
      { key: 'pid', label: cv.colPid, defaultDir: 'asc', compare: (a, b) => a.pid - b.pid },
      { key: 'name', label: cv.colProcName, defaultDir: 'asc', compare: (a, b) => a.name.localeCompare(b.name) },
      { key: 'cpu', label: cv.colCpu, defaultDir: 'desc', compare: (a, b) => a.cpu - b.cpu },
      { key: 'rssMb', label: cv.colMemory, defaultDir: 'desc', compare: (a, b) => a.rssMb - b.rssMb },
    ],
    [cv],
  );

  const [tab, setTab] = useState<'containers' | 'processes'>('containers');
  const [search, setSearch] = useState('');
  const [containers, setContainers] = useState<ContainerRow[]>([]);
  const [processes, setProcesses] = useState<HostProcessRow[]>([]);
  const [loading, setLoading] = useState(true);

  const containerSort = useSortRules(containerCols, [{ key: 'cpu', dir: 'desc' }]);
  const processSort = useSortRules(processCols, [{ key: 'cpu', dir: 'desc' }]);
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
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [host]);

  const q = search.trim().toLowerCase();

  const sortedContainers = useMemo(() => {
    const filtered = containers
      .map((c) => ({ row: c, meta: parseK8sContainerName(c.name) }))
      .filter(
        ({ row, meta }) =>
          !q ||
          meta.display.toLowerCase().includes(q) ||
          meta.category.toLowerCase().includes(q) ||
          row.name.toLowerCase().includes(q) ||
          row.image.toLowerCase().includes(q),
      );
    return sortByRules(filtered, containerSort.rules, containerCols, (a, b) =>
      a.meta.display.localeCompare(b.meta.display),
    );
  }, [containers, q, containerSort.rules, containerCols]);

  const sortedProcesses = useMemo(() => {
    const filtered = processes.filter(
      (p) => !q || p.name.toLowerCase().includes(q) || p.args.toLowerCase().includes(q) || String(p.pid).includes(q),
    );
    return sortByRules(filtered, processSort.rules, processCols, (a, b) => a.pid - b.pid);
  }, [processes, q, processSort.rules, processCols]);

  const isContainers = tab === 'containers';

  return (
    <div className="pane-page">
      <div className="toolbar">
        <div>
          <div className="page-title">{cv.title}</div>
          <div className="page-sub tnum">{cv.sub(containers.length, processes.length)}</div>
        </div>
        <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
          <SegmentedControl
            value={tab}
            options={[
              { value: 'containers', label: cv.tabContainers(containers.length) },
              { value: 'processes', label: cv.tabProcesses(processes.length) },
            ]}
            onChange={setTab}
          />
          <div className="search-wrap" style={{ width: 184 }}>
            <SearchIcon className="search-ico" size={13} strokeWidth={2} aria-hidden="true" />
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
        {isContainers ? (
          <SortBar cols={containerCols} sort={containerSort} />
        ) : (
          <SortBar cols={processCols} sort={processSort} />
        )}

        <div className={`tbl-head ${isContainers ? 'tbl-grid-containers' : 'tbl-grid-processes'}`}>
          {isContainers ? (
            <>
              {containerCols.map((col) => (
                <SortHeadCell
                  key={col.key}
                  label={col.label}
                  colKey={col.key}
                  rules={containerSort.rules}
                  title={cv.sortBtnTitle}
                  onClick={containerSort.toggleColumn}
                />
              ))}
              <div className="tbl-hcell right">{cv.colLogs}</div>
            </>
          ) : (
            <>
              {processCols.map((col) => (
                <SortHeadCell
                  key={col.key}
                  label={col.label}
                  colKey={col.key}
                  rules={processSort.rules}
                  title={cv.sortBtnTitle}
                  onClick={processSort.toggleColumn}
                />
              ))}
              <div className="tbl-hcell">{cv.colCommand}</div>
            </>
          )}
        </div>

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
                    <div className="tbl-cell c-mem">{formatMemMb(c.memory)}</div>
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
                  {formatMemMb(p.rssMb)} ({p.memPct.toFixed(1)}%)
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
