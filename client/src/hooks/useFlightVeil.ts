import { useIsPresent } from "framer-motion";
import { useState } from "react";

import type { ObjectId, Zone } from "../adapter/types.ts";
import { flightVeilAt, flightVeilCovers, useAnimationStore } from "../stores/animationStore.ts";

/** Whether a card surface must not paint because a card flight is presenting
 *  its object (see `animationStore.flightVeilScopes`), or because the surface
 *  began its exit while one was and has not re-entered since. A hold scoped
 *  to a zone hides only surfaces in that zone; a global hold (`"all"`) hides
 *  every surface. A hand (`"hand"`) also hides a card a draw is bringing in
 *  (`drawVeils`). A
 *  surface that mounts with this true skips its entrance: framer reads
 *  `initial` only at mount, so gating `initial` on this value suppresses the
 *  entrance for a veiled mount only. */
export function useFlightVeil(objectId: ObjectId, surface?: "hand" | Zone, leaving = false): boolean {
  const veiled = useAnimationStore((s) => flightVeilCovers(s, objectId, surface === "hand" ? "Hand" : surface)
    || (surface === "hand" && s.drawVeils.has(objectId)));
  return useVeiledExit(veiled, leaving) || veiled;
}

function useVeiledExit(veiled: boolean, leaving = false): boolean {
  const isPresent = useIsPresent();
  // A surface leaving while veiled stays hidden for its whole exit animation,
  // even if the flight lands first; otherwise it would flash back into view.
  // A row leaving with a departing panel reports that exit through `leaving`:
  // its own presence never sees it. framer reuses the instance when a
  // same-key child returns mid-exit, so the latch releases once the surface is
  // present again. One commit can both lift the veil and remove the surface, so
  // what it last showed while present counts too.
  const exiting = !isPresent || leaving;
  const [lastVeiled, setLastVeiled] = useState(veiled);
  const stillVeiled = veiled || (exiting && lastVeiled);
  if (stillVeiled !== lastVeiled) setLastVeiled(stillVeiled);
  return exiting && stillVeiled;
}

/** A cancel return conceals paint, not the real card's hit box. Unlike a
 * regular veil, its own hand card can finish the flight before taking a press. */
export function useHandFlightVeil(objectId: ObjectId) {
  const veil = useAnimationStore((s) =>
    s.drawVeils.has(objectId) || flightVeilAt(s, objectId, "Hand"));
  const exiting = useVeiledExit(Boolean(veil));
  const invisible = exiting || veil === true;
  const interrupt = !invisible && typeof veil === "object" ? veil.complete : undefined;
  return { hidden: invisible || interrupt !== undefined, invisible, interrupt };
}
