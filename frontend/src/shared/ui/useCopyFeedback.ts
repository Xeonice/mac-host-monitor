import { useCallback, useEffect, useRef, useState } from 'react';
import { copyToClipboard } from '../lib/clipboard';

export function useCopyFeedback<K extends string = string>(resetMs = 1800) {
  const [copiedKey, setCopiedKey] = useState<K | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    };
  }, []);

  const copy = useCallback(
    async (text: string, key: K): Promise<boolean> => {
      const ok = await copyToClipboard(text);
      if (ok) {
        if (timerRef.current) clearTimeout(timerRef.current);
        setCopiedKey(key);
        timerRef.current = setTimeout(() => {
          setCopiedKey((cur) => (cur === key ? null : cur));
          timerRef.current = null;
        }, resetMs);
      }
      return ok;
    },
    [resetMs],
  );

  return { copiedKey, copy };
}
