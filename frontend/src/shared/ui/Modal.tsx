import React from 'react';
import { useEscapeKey } from './useEscapeKey';

export function createBackdropCloseHandler(onClose: () => void) {
  return (e: React.MouseEvent<HTMLDivElement>) => {
    if (e.target === e.currentTarget) onClose();
  };
}

interface ModalProps {
  title: string;
  subtitle?: string;
  closeLabel: string;
  wide?: boolean;
  onClose: () => void;
  children: React.ReactNode;
}

export const Modal: React.FC<ModalProps> = ({
  title,
  subtitle,
  closeLabel,
  wide = false,
  onClose,
  children,
}) => {
  useEscapeKey(onClose);

  return (
    <div className="modal-backdrop" onMouseDown={createBackdropCloseHandler(onClose)}>
      <div className={`modal-sheet${wide ? ' wide' : ''}`} role="dialog" aria-modal="true" aria-label={title}>
        <div className="modal-head">
          <div>
            <div className="modal-title">{title}</div>
            {subtitle && <div className="modal-sub">{subtitle}</div>}
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label={closeLabel}>
            ×
          </button>
        </div>
        {children}
      </div>
    </div>
  );
};
