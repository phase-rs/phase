import { useEffect, useState } from "react";

import {
  getCachedCardSupport,
  lookupCardSupport,
  subscribeCardSupport,
  subscribeCardSupportRecovery,
  type CardSupport,
} from "../services/cardSupport";

const RETRY_DELAYS_MS = [1_000, 2_000, 4_000] as const;

/**
 * The engine's support verdict for a card; null until it answers.
 * Recovers after a transient database load failure via bounded retries,
 * whenever the shared card database becomes ready, or whenever a subsequent
 * support lookup succeeds, while preserving unmount and stale-name guards.
 */
export function useCardSupport(cardName: string): CardSupport | null {
  const [answer, setAnswer] = useState<{ name: string; support: CardSupport } | null>(() => {
    const cached = getCachedCardSupport(cardName);
    return cached ? { name: cardName, support: cached } : null;
  });

  useEffect(() => {
    let cancelled = false;
    let settled = false;
    let retryIndex = 0;
    let retryTimer: ReturnType<typeof setTimeout> | null = null;
    let unsubscribeRecovery: (() => void) | null = null;

    const clearPendingRecovery = () => {
      if (retryTimer !== null) {
        clearTimeout(retryTimer);
        retryTimer = null;
      }
      if (unsubscribeRecovery !== null) {
        unsubscribeRecovery();
        unsubscribeRecovery = null;
      }
    };

    const accept = (support: CardSupport) => {
      if (cancelled) return;
      settled = true;
      clearPendingRecovery();
      setAnswer((prev) =>
        prev?.name === cardName && prev.support === support ? prev : { name: cardName, support },
      );
    };

    const cached = getCachedCardSupport(cardName);
    if (cached !== null) {
      accept(cached);
      return () => { cancelled = true; };
    }

    const unsubscribeSupport = subscribeCardSupport(cardName, accept);

    const request = () => {
      if (cancelled || settled) return;
      clearPendingRecovery();
      lookupCardSupport(cardName).then(
        accept,
        () => {
          if (cancelled || settled) return;
          unsubscribeRecovery = subscribeCardSupportRecovery(() => {
            if (!cancelled && !settled) request();
          });
          if (retryIndex < RETRY_DELAYS_MS.length) {
            const delay = RETRY_DELAYS_MS[retryIndex];
            retryIndex += 1;
            retryTimer = setTimeout(() => {
              retryTimer = null;
              request();
            }, delay);
          }
        },
      );
    };

    request();

    return () => {
      cancelled = true;
      clearPendingRecovery();
      unsubscribeSupport();
    };
  }, [cardName]);

  return answer?.name === cardName ? answer.support : null;
}
