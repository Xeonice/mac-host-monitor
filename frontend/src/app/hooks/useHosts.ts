import { useEffect, useState } from 'react';
import { api } from '../../shared/api';
import type { HostSummary, NodesStreamPayload } from '../../shared/types';
import { pickSelectedHost } from '../hostDisplay';

export interface PairedNotice {
  nodeId?: string;
  nodeName?: string;
  ts: number;
}

export function useHosts() {
  const [hosts, setHosts] = useState<HostSummary[]>([]);
  const [selectedHost, setSelectedHost] = useState('');
  const [latestPairedNotice, setLatestPairedNotice] = useState<PairedNotice | null>(null);

  const refreshHosts = () => {
    void api.getHosts().then((r) => {
      setHosts(r.hosts);
      if (r.hosts.length > 0) {
        setSelectedHost((cur) => pickSelectedHost(r.hosts, cur));
      }
    });
  };

  useEffect(() => {
    refreshHosts();
  }, []);

  const handleNodesEvent = (parsed: NodesStreamPayload) => {
    if (Array.isArray(parsed.hosts) && parsed.hosts.length > 0) {
      const nextHosts = parsed.hosts;
      setHosts(nextHosts);
      setSelectedHost((cur) => pickSelectedHost(nextHosts, cur));
    }
    if (parsed.event === 'paired') {
      setLatestPairedNotice({
        nodeId: parsed.nodeId,
        nodeName: parsed.nodeName,
        ts: Date.now(),
      });
    }
  };

  return {
    hosts,
    selectedHost,
    setSelectedHost,
    latestPairedNotice,
    refreshHosts,
    handleNodesEvent,
  };
}
