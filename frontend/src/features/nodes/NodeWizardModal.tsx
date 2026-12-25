import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useAsyncResource } from '../../shared/hooks/useAsyncResource';
import { useI18n } from '../../shared/i18n';
import { isMacHost } from '../../shared/lib/host';
import type {
  HostSummary,
  NodesOverviewPayload,
  PairingTokenPayload,
} from '../../shared/types';
import { AsyncState, StaleNotice } from '../../shared/ui/AsyncState';
import { createBackdropCloseHandler } from '../../shared/ui/Modal';
import { useEscapeKey } from '../../shared/ui/useEscapeKey';
import { NodeListPanel } from './NodeListPanel';
import { PairingPanel, type EndpointOption } from './PairingPanel';
import { useNodeUpdates } from './useNodeUpdates';

interface NodeWizardModalProps {
  hosts: HostSummary[];
  latestVersion?: string | null;
  pairedNotice?: { nodeId?: string; nodeName?: string; ts: number } | null;
  onHostsChanged: () => void;
  onOpenHubUpdate?: () => void;
  onSelectHost?: (name: string) => void;
  onClose: () => void;
  onToast: (msg: string) => void;
}

export const NodeWizardModal: React.FC<NodeWizardModalProps> = ({
  hosts: propHosts,
  latestVersion,
  pairedNotice,
  onHostsChanged,
  onOpenHubUpdate,
  onSelectHost,
  onClose,
  onToast,
}) => {
  const { t } = useI18n();
  const wz = t.wizard;

  const [tab, setTab] = useState<'pair' | 'nodes'>('pair');
  const {
    data: nodesPayload,
    loading: nodesLoading,
    error: nodesError,
    lastLoadedAt: nodesLastLoadedAt,
    reload: loadNodes,
  } = useAsyncResource<NodesOverviewPayload>(() => api.getNodes(), []);

  const [token, setToken] = useState<PairingTokenPayload | null>(null);
  const [tokenError, setTokenError] = useState('');
  const [issuing, setIssuing] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const openedAtRef = useRef<number>(Date.now());
  const autoIssuedRef = useRef(false);

  const [cmdMode, setCmdMode] = useState<'fresh' | 'join'>('fresh');
  const [cmdExpanded, setCmdExpanded] = useState(false);
  const [selectedHubUrl, setSelectedHubUrl] = useState<string>('');
  const [epOpen, setEpOpen] = useState(false);

  const [menuNodeId, setMenuNodeId] = useState<string | null>(null);
  const [confirmUnpairId, setConfirmUnpairId] = useState<string | null>(null);

  const issueToken = async (hubUrlOverride?: string, prevTokenId?: string | null) => {
    setIssuing(true);
    setTokenError('');
    try {
      const issued = await api.createPairingToken(hubUrlOverride || selectedHubUrl || undefined);
      setToken(issued);
      setTokenError('');
      setNowMs(Date.now());
      // Revoke old code only after the replacement code is successfully issued
      if (prevTokenId) {
        void api.revokePairingToken(prevTokenId).catch(() => {});
      }
    } catch (err) {
      const msg = errorText(err);
      setTokenError(msg);
      onToast(msg || wz.toastRegenFailed);
    } finally {
      setIssuing(false);
    }
  };

  // Auto-issue the initial pairing token once the first nodes payload arrives
  useEffect(() => {
    if (!nodesPayload || autoIssuedRef.current) return;
    autoIssuedRef.current = true;
    const defaultUrl = nodesPayload.gateway?.recommendedUrl || '';
    setSelectedHubUrl((cur) => cur || defaultUrl);
    void issueToken(defaultUrl || undefined, null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [nodesPayload]);

  const closePopovers = () => {
    setEpOpen(false);
    setMenuNodeId(null);
    setConfirmUnpairId(null);
  };

  useEscapeKey(() => {
    if (epOpen || menuNodeId) {
      closePopovers();
    } else {
      onClose();
    }
  });

  useEffect(() => {
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    const onDocDown = () => closePopovers();
    document.addEventListener('mousedown', onDocDown);
    return () => {
      clearInterval(timer);
      document.removeEventListener('mousedown', onDocDown);
    };
  }, []);

  useEffect(() => {
    if (pairedNotice && pairedNotice.ts >= openedAtRef.current) {
      void loadNodes();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pairedNotice]);

  const effectiveHosts = nodesPayload?.hosts?.length ? nodesPayload.hosts : propHosts;

  const endpointOptions = useMemo<EndpointOption[]>(() => {
    const gw = nodesPayload?.gateway;
    const opts: EndpointOption[] = [];
    const rec = gw?.recommendedUrl || selectedHubUrl || '';
    if (rec) {
      opts.push({
        id: 'mesh',
        url: rec,
        title: wz.epMeshTitle,
        sub: wz.epMeshSub,
      });
    }
    if (
      gw &&
      gw.tailscaleIp &&
      gw.lanIp &&
      gw.lanIp !== '127.0.0.1' &&
      gw.tailscaleIp !== gw.lanIp
    ) {
      const lanUrl = `http://${gw.lanIp}:${gw.port}`;
      if (lanUrl !== rec) {
        opts.push({
          id: 'lan',
          url: lanUrl,
          title: `LAN (${gw.lanIp}:${gw.port})`,
          sub: wz.epMeshSub,
        });
      }
    }
    const origin = window.location.origin;
    const isLocalOrigin =
      window.location.hostname === '127.0.0.1' || window.location.hostname === 'localhost';
    if (!isLocalOrigin && origin !== rec) {
      opts.push({
        id: 'https',
        url: origin,
        title: wz.epHttpsTitle,
        sub: wz.epHttpsSub,
      });
    }
    return opts;
  }, [nodesPayload?.gateway, selectedHubUrl, wz.epHttpsSub, wz.epHttpsTitle, wz.epMeshSub, wz.epMeshTitle]);

  const activeHubUrl = selectedHubUrl || token?.hubUrl || endpointOptions[0]?.url || '';
  const sessionPaired = Boolean(pairedNotice && pairedNotice.ts >= openedAtRef.current);

  const macNodes = useMemo(
    () => effectiveHosts.filter((h) => isMacHost(h)),
    [effectiveHosts],
  );
  const beszelNodes = useMemo(
    () => effectiveHosts.filter((h) => !isMacHost(h)),
    [effectiveHosts],
  );

  const targetTag = latestVersion || nodesPayload?.hubVersion || '';
  const { nodeUpdates, triggerNodeUpdate } = useNodeUpdates({
    targetTag,
    loadNodes,
    onHostsChanged,
    onToast,
  });

  const openNodesTab = () => {
    setTab('nodes');
    void loadNodes();
  };

  const selectHostAndClose = (name: string) => {
    setMenuNodeId(null);
    onSelectHost?.(name);
    onClose();
  };

  const handleRotateToken = async (node: HostSummary) => {
    setMenuNodeId(null);
    setConfirmUnpairId(null);
    try {
      const res = await api.rotateNodeToken(node.id);
      const vectorErrors = res.vectorErrors ?? [];
      if (vectorErrors.length > 0) {
        const shownFiles = vectorErrors.slice(0, 3).map((err) => err.file);
        onToast(wz.toastRotatedVectorErrors(res.nodeName, shownFiles, vectorErrors.length));
      } else {
        onToast(wz.toastRotated(res.nodeName, res.pushedLive));
      }
      await loadNodes();
    } catch (e) {
      onToast(errorText(e));
    }
  };

  const handleUnpairNode = async (node: HostSummary) => {
    setMenuNodeId(null);
    setConfirmUnpairId(null);
    try {
      await api.unpairNode(node.id);
      onToast(wz.toastUnpaired(node.name));
      await loadNodes();
      onHostsChanged();
    } catch (e) {
      onToast(errorText(e));
    }
  };

  const showInitialPairState = tab === 'pair' && !nodesPayload && (nodesLoading || Boolean(nodesError));

  return (
    <div className="modal-backdrop upd-backdrop" onMouseDown={createBackdropCloseHandler(onClose)}>
      <div className="nm-sheet" role="dialog" aria-modal="true" aria-label={wz.title}>
        <div className="upd-sheet-handle" aria-hidden="true" />

        <div className="nm-head">
          <button
            type="button"
            className="upd-close nm-close"
            onClick={onClose}
            aria-label={t.serviceModal.close}
          >
            <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
              <path d="M2 2l8 8M10 2l-8 8" />
            </svg>
          </button>

          <div className="nm-seg" role="tablist" aria-label={wz.title}>
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'pair'}
              className={`nm-seg-btn ${tab === 'pair' ? 'active' : ''}`}
              onClick={() => setTab('pair')}
            >
              {wz.tabPair}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'nodes'}
              className={`nm-seg-btn ${tab === 'nodes' ? 'active' : ''}`}
              onClick={openNodesTab}
            >
              {wz.tabNodes(effectiveHosts.length)}
            </button>
          </div>
        </div>

        {showInitialPairState ? (
          <div className="nm-body">
            <AsyncState
              loading={nodesLoading}
              error={nodesError}
              loadingText={wz.loadingGateway}
              onRetry={() => void loadNodes()}
            />
          </div>
        ) : tab === 'pair' ? (
          <PairingPanel
            token={token}
            tokenError={tokenError}
            issuing={issuing}
            nowMs={nowMs}
            cmdMode={cmdMode}
            cmdExpanded={cmdExpanded}
            activeHubUrl={activeHubUrl}
            endpointOptions={endpointOptions}
            epOpen={epOpen}
            sessionPaired={sessionPaired}
            pairedNodeName={pairedNotice?.nodeName}
            onRegenCode={() => void issueToken(activeHubUrl, token?.id || null)}
            onChangeCmdMode={setCmdMode}
            onToggleCmdExpanded={() => setCmdExpanded((v) => !v)}
            onToggleEpOpen={() => setEpOpen((v) => !v)}
            onSelectHubUrl={(url) => {
              setSelectedHubUrl(url);
              setEpOpen(false);
            }}
            onViewNodes={openNodesTab}
            onToast={onToast}
          />
        ) : !nodesPayload && effectiveHosts.length === 0 && (nodesLoading || nodesError) ? (
          <div className="nm-body">
            <AsyncState
              loading={nodesLoading}
              error={nodesError}
              loadingText={t.common.loadingHosts}
              onRetry={() => void loadNodes()}
            />
          </div>
        ) : (
          <>
            {nodesError && nodesPayload && (
              <div style={{ padding: '0 20px' }}>
                <StaleNotice
                  compact
                  error={nodesError}
                  lastLoadedAt={nodesLastLoadedAt}
                  onRetry={() => void loadNodes()}
                />
              </div>
            )}
            <NodeListPanel
              macNodes={macNodes}
              beszelNodes={beszelNodes}
              hubVersion={nodesPayload?.hubVersion}
              targetTag={targetTag}
              nodeUpdates={nodeUpdates}
              menuNodeId={menuNodeId}
              confirmUnpairId={confirmUnpairId}
              onOpenHubUpdate={onOpenHubUpdate}
              onSelectHostAndClose={selectHostAndClose}
              onTriggerNodeUpdate={(node) => void triggerNodeUpdate(node)}
              onToggleMenu={(nodeId) => {
                setConfirmUnpairId(null);
                setMenuNodeId((cur) => (cur === nodeId ? null : nodeId));
              }}
              onSetConfirmUnpairId={setConfirmUnpairId}
              onRotateToken={(node) => void handleRotateToken(node)}
              onUnpairNode={(node) => void handleUnpairNode(node)}
            />
          </>
        )}
      </div>
    </div>
  );
};
