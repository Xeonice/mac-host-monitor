import React from 'react';
import { useI18n } from '../../shared/i18n';
import { isHostOnline } from '../../shared/lib/host';
import { isVersionOlder, normalizeVersionTag } from '../../shared/lib/version';
import type { HostSummary } from '../../shared/types';
import { MoreDotsIcon } from '../../shared/ui/icons';
import type { NodeUpdateTrack } from './useNodeUpdates';

interface NodeListPanelProps {
  macNodes: HostSummary[];
  beszelNodes: HostSummary[];
  hubVersion?: string;
  targetTag: string;
  nodeUpdates: Record<string, NodeUpdateTrack>;
  menuNodeId: string | null;
  confirmUnpairId: string | null;
  onOpenHubUpdate?: () => void;
  onSelectHostAndClose: (name: string) => void;
  onTriggerNodeUpdate: (node: HostSummary) => void;
  onToggleMenu: (nodeId: string) => void;
  onSetConfirmUnpairId: (nodeId: string | null) => void;
  onRotateToken: (node: HostSummary) => void;
  onUnpairNode: (node: HostSummary) => void;
}

export const NodeListPanel: React.FC<NodeListPanelProps> = ({
  macNodes,
  beszelNodes,
  hubVersion,
  targetTag,
  nodeUpdates,
  menuNodeId,
  confirmUnpairId,
  onOpenHubUpdate,
  onSelectHostAndClose,
  onTriggerNodeUpdate,
  onToggleMenu,
  onSetConfirmUnpairId,
  onRotateToken,
  onUnpairNode,
}) => {
  const { t } = useI18n();
  const wz = t.wizard;
  const normTargetTag = normalizeVersionTag(targetTag);

  return (
    <div className="nm-body">
      <div className="nm-group">
        {macNodes.map((h, rowIdx) => {
          const isHub = h.isLocal || h.role === 'hub';
          const isUp = isHostOnline(h);
          const updTrack = nodeUpdates[h.id];
          const isUpdating = Boolean(updTrack?.active);
          const updError = updTrack?.error || null;
          const verTag = normalizeVersionTag(h.agentVersion || (isHub ? hubVersion : '') || '');
          const isVersionOutdated = Boolean(normTargetTag && verTag && isVersionOlder(verTag, normTargetTag));
          const hubCanUpdate = isHub && isVersionOutdated;
          const canUpdate = !isHub && (isUpdating || Boolean(updError) || (isUp && isVersionOutdated));
          const updLabel = isUpdating
            ? updTrack?.restarting
              ? wz.restartingBtn
              : updTrack && updTrack.progress > 5
                ? wz.updatingPctBtn(updTrack.progress)
                : wz.updatingBtn
            : updError
              ? wz.retryUpdateBtn
              : normTargetTag
                ? wz.updateToBtn(normTargetTag)
                : wz.updateBtn;
          const ipHint = h.tailscaleIp || (h.lanIp && h.lanIp !== '127.0.0.1' ? h.lanIp : '');
          const chipTxt = h.chip || 'Apple Silicon';
          const ramTxt = h.memoryGb ? `${h.memoryGb} GB` : 'macOS';
          const metaLine = [chipTxt, ramTxt, ipHint].filter(Boolean).join(' · ');
          const menuOpen = menuNodeId === h.id;
          const confirmingUnpair = confirmUnpairId === h.id;

          return (
            <div className={`nm-node-row ${menuOpen ? 'menu-open' : ''}`} key={h.id}>
              <button
                type="button"
                className="nm-node-info"
                onClick={() => onSelectHostAndClose(h.name)}
              >
                <span className={`nm-dot ${isUp ? 'up' : 'off'}`} />
                <div className="nm-node-txt">
                  <div className="nm-node-title-row">
                    <span className="nm-node-name">{h.name}</span>
                    {isHub && <span className="nm-role-pill hub">{wz.hubBadge}</span>}
                    {verTag && (
                      <span
                        className={`nm-ver-inline mono tnum${
                          isVersionOutdated ? ' old' : isUp ? ' latest' : ''
                        }`}
                      >
                        {verTag}
                      </span>
                    )}
                    {!isUp && <span className="nm-role-pill off">{wz.offlineBadge}</span>}
                  </div>
                  <div className="nm-node-sub">{metaLine}</div>
                  {updError && <div className="nm-node-err">{updError}</div>}
                </div>
              </button>

              <div className="nm-node-actions">
                {isHub ? (
                  hubCanUpdate && onOpenHubUpdate ? (
                    <button type="button" className="nm-upd-pill" onClick={onOpenHubUpdate}>
                      {normTargetTag ? wz.updateToBtn(normTargetTag) : wz.updateBtn}
                    </button>
                  ) : (
                    <span className="nm-hub-tag">{wz.upToDateTag}</span>
                  )
                ) : (
                  <>
                    {canUpdate && (
                      <button
                        type="button"
                        className="nm-upd-pill"
                        disabled={isUpdating}
                        onClick={() => onTriggerNodeUpdate(h)}
                      >
                        {updLabel}
                      </button>
                    )}
                    <div className="nm-more-wrap" onMouseDown={(e) => e.stopPropagation()}>
                      <button
                        type="button"
                        className={`nm-more-btn ${menuOpen ? 'active' : ''}`}
                        aria-label={h.name}
                        onClick={() => onToggleMenu(h.id)}
                      >
                        <MoreDotsIcon size={14} dotRadius={2} aria-hidden="true" />
                      </button>

                      {menuOpen && (
                        <div
                          className={`nm-pop nm-row-pop${
                            rowIdx >= 2 && rowIdx === macNodes.length - 1 ? ' upward' : ''
                          }`}
                          role="menu"
                        >
                          {confirmingUnpair ? (
                            <div className="nm-unpair-confirm">
                              <div className="nm-unpair-title">{wz.confirmUnpairTitle(h.name)}</div>
                              <div className="nm-unpair-btns">
                                <button
                                  type="button"
                                  className="nm-unpair-btn cancel"
                                  onClick={() => onSetConfirmUnpairId(null)}
                                >
                                  {wz.cancel}
                                </button>
                                <button
                                  type="button"
                                  className="nm-unpair-btn danger"
                                  onClick={() => onUnpairNode(h)}
                                >
                                  {wz.confirmUnpairBtn}
                                </button>
                              </div>
                            </div>
                          ) : (
                            <>
                              <button
                                type="button"
                                className="nm-pop-item"
                                onClick={() => onSelectHostAndClose(h.name)}
                              >
                                <span>{wz.viewDashboard}</span>
                              </button>
                              <button
                                type="button"
                                className="nm-pop-item"
                                onClick={() => onRotateToken(h)}
                              >
                                <span>{wz.rotateToken}</span>
                              </button>
                              <div className="nm-pop-sep" />
                              <button
                                type="button"
                                className="nm-pop-item danger"
                                onClick={() => onSetConfirmUnpairId(h.id)}
                              >
                                <span>{wz.unpairNode}</span>
                              </button>
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  </>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {macNodes.length <= 1 && <div className="nm-empty-hint">{wz.emptyNodesHint}</div>}

      {beszelNodes.length > 0 && (
        <>
          <div className="nm-group-cap">{wz.beszelGroupTitle}</div>
          <div className="nm-group">
            {beszelNodes.map((h) => (
              <div className="nm-node-row" key={h.id}>
                <button
                  type="button"
                  className="nm-node-info"
                  onClick={() => onSelectHostAndClose(h.name)}
                >
                  <span className={`nm-dot ${isHostOnline(h) ? 'up' : 'off'}`} />
                  <div className="nm-node-txt">
                    <div className="nm-node-title-row">
                      <span className="nm-node-name">{h.name}</span>
                    </div>
                    <div className="nm-node-sub mono">{`${h.host}:${h.port}`}</div>
                  </div>
                </button>
              </div>
            ))}
          </div>
        </>
      )}
    </div>
  );
};
