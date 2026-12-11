import { useEffect, useState } from "react";

import type { LimitedSetPool } from "./core/limitedPool";
import { loadLimitedPools } from "./persistence/limitedPools";

/** Edition data for the campaign screens: `pools` is null while loading, `failed` if it never arrives. */
export function useLimitedPools(): { pools: Record<string, LimitedSetPool> | null; failed: boolean } {
  const [pools, setPools] = useState<Record<string, LimitedSetPool> | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let cancelled = false;
    loadLimitedPools().then(
      (loaded) => {
        if (!cancelled) setPools(loaded);
      },
      () => {
        if (!cancelled) setFailed(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);
  return { pools, failed };
}
