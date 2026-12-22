import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";

import type { ArcObstacle, RectLike } from "../components/targeting/arcPath.ts";
import { useArrowBounds } from "./useArrowBounds.ts";
import { usePermanentCardObstacles } from "./usePermanentCardObstacles.ts";

/** Card obstacles and board bounds that every combat arrow overlay routes
 *  around. */
export interface ArrowMeasurements {
  obstacles: readonly ArcObstacle[];
  bounds: RectLike | undefined;
}

interface SharedArrowMeasurements extends ArrowMeasurements {
  /** Marks one overlay as needing the measurements; returns its release. */
  claim: () => () => void;
}

const SharedArrowMeasurementsContext = createContext<SharedArrowMeasurements | null>(null);

/**
 * Measures the board's cards once for every combat arrow overlay beneath it.
 * Each overlay used to run its own per-frame measuring loop over every card,
 * so with attack and block arrows both up the board was measured twice a
 * frame. The loop runs only while some overlay below has arrows to draw.
 */
export function SharedArrowMeasurementsProvider({ children }: { children: ReactNode }) {
  const [claims, setClaims] = useState(0);
  const enabled = claims > 0;
  const obstacles = usePermanentCardObstacles(enabled);
  const bounds = useArrowBounds(enabled);
  const claim = useCallback(() => {
    setClaims((count) => count + 1);
    return () => setClaims((count) => count - 1);
  }, []);
  const value = useMemo(() => ({ obstacles, bounds, claim }), [obstacles, bounds, claim]);
  return (
    <SharedArrowMeasurementsContext.Provider value={value}>
      {children}
    </SharedArrowMeasurementsContext.Provider>
  );
}

/**
 * The card obstacles and board bounds for an arrow overlay. Under a
 * {@link SharedArrowMeasurementsProvider} the overlay shares the provider's
 * one measurement; on its own (as in a unit test) it measures for itself.
 */
export function useArrowMeasurements(enabled: boolean): ArrowMeasurements {
  const shared = useContext(SharedArrowMeasurementsContext);
  const ownObstacles = usePermanentCardObstacles(enabled && shared === null);
  const ownBounds = useArrowBounds(enabled && shared === null);
  const claim = shared?.claim;
  useEffect(() => {
    if (!enabled || !claim) return undefined;
    return claim();
  }, [enabled, claim]);
  if (shared === null) return { obstacles: ownObstacles, bounds: ownBounds };
  return enabled
    ? { obstacles: shared.obstacles, bounds: shared.bounds }
    : { obstacles: ownObstacles, bounds: ownBounds };
}
