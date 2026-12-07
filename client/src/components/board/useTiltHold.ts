import { useEffect, useState } from "react";

/** Longer than the permanent tap spring takes to settle. */
const TILT_SETTLE_MS = 900;

/**
 * How many cards need room for a tilt: the number tapped now, or the larger number just before it dropped. A row reserves room
 * for a tilt only while it has one, but an untapped card is still turning back for a few hundred milliseconds: dropping the room
 * at once would let that card cross its neighbours mid-spring. A rise takes effect at once (the card starts flat).
 */
export function useTiltHold(tapped: number): number {
  const [held, setHeld] = useState(tapped);
  if (tapped > held) setHeld(tapped);
  useEffect(() => {
    if (tapped >= held) return;
    const timeout = setTimeout(() => setHeld(tapped), TILT_SETTLE_MS);
    return () => clearTimeout(timeout);
  }, [tapped, held]);
  return Math.max(tapped, held);
}
