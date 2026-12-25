import { useCallback, useEffect, useRef, useState } from 'react';

export const BASE_TOAST_DURATION_MS = 2600;
export const BASE_TOAST_CHARS = 20;
export const EXTRA_MS_PER_CHAR = 100;
export const MAX_TOAST_DURATION_MS = 12_000;

export function computeToastDurationMs(msg: string): number {
  const extraChars = Math.max(0, msg.length - BASE_TOAST_CHARS);
  return Math.min(MAX_TOAST_DURATION_MS, BASE_TOAST_DURATION_MS + extraChars * EXTRA_MS_PER_CHAR);
}

export function useToast() {
  const [toast, setToast] = useState('');
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const dismissToast = useCallback(() => {
    clearTimer();
    setToast('');
  }, [clearTimer]);

  const showToast = useCallback(
    (msg: string) => {
      clearTimer();
      setToast(msg);
      if (!msg) return;
      timerRef.current = setTimeout(() => {
        timerRef.current = null;
        setToast('');
      }, computeToastDurationMs(msg));
    },
    [clearTimer],
  );

  useEffect(() => clearTimer, [clearTimer]);

  return { toast, showToast, dismissToast };
}
