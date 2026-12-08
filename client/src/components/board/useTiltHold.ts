import { createContext, useEffect, useState } from "react";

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

/**
 * The same hold for a row, by object: every id tapped now plus every id that stopped being tapped moments ago. A count would not
 * do: when one card untaps and another taps inside the hold, both still occupy room.
 */
export function useHeldTapIds(tapped: readonly number[]): readonly number[] {
  const [held, setHeld] = useState(tapped);
  const heldSet = new Set(held);
  const arrived = tapped.filter((id) => !heldSet.has(id));
  if (arrived.length > 0) setHeld([...held, ...arrived]);
  const key = tapped.join(",");
  useEffect(() => {
    const current = key ? key.split(",").map(Number) : [];
    const currentSet = new Set(current);
    if (held.every((id) => currentSet.has(id))) return;
    const timeout = setTimeout(() => setHeld(current), TILT_SETTLE_MS);
    return () => clearTimeout(timeout);
  }, [key, held]);
  return arrived.length > 0 ? [...held, ...arrived] : held;
}

/** True while a row has room for every card's tilt: each card then keeps its tap room untapped, so a tap moves nothing. */
export const TapRoomContext = createContext(false);

/** Cards of this row take their new places at once: a slide to another line would cross the cards between. */
export const InstantMovesContext = createContext(false);
