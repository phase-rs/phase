import type { GameObject, Zone } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { holdFlightVeil, releaseFlightVeilOnCommit } from "./flightVeilHold.ts";
import type { QuietRemovalLook } from "../quietRemoval.ts";

function departureSurface(from: Zone | undefined, id: number, incarnation?: number): string | undefined {
  switch (from) {
    case "Battlefield": return `[data-permanent-card="${id}"]`
      + (incarnation === undefined ? "" : `[data-object-incarnation="${incarnation}"]`);
    case "Graveyard": return `[data-zone-fan-card="Graveyard"][data-object-id="${id}"]`;
    case "Hand": return `[data-hand-card][data-object-id="${id}"], [data-opponent-hand-card="${id}"]`;
    case "Stack": return `[data-stack-entry="${id}"]`;
    default: return undefined;
  }
}

export interface QuietRemovalVeilOptions {
  signal?: AbortSignal;
  /** The zone surface this departure leaves; its veil never hides another zone. */
  departingSurface?: Zone;
  departingZone?: Zone;
  departingIncarnation?: number;
  waitForGraveyardSurface?: boolean;
  /** The object is back in the zone it left when this departure starts. */
  returnedToZone?: boolean;
}

export function quietRemovalSurfaces(from: Zone, before: GameObject | undefined, after: GameObject | undefined) {
  return {
    departingSurface: from,
    // If the batch returned the object, unveil it on commit rather than
    // waiting for an old exit (which may coexist with the new permanent).
    departingZone: after?.zone === from ? undefined : from,
    departingIncarnation: from === "Battlefield" && before?.zone === from ? before.incarnation ?? 0 : undefined,
    waitForGraveyardSurface: after?.zone === "Graveyard",
    returnedToZone: after?.zone === from,
  };
}

/** Cancel a departure whose object is back in the zone it left as soon as its
 *  snapshot commits. The returned function cancels the wait. */
export function cancelReturnedQuietRemoval(
  snapshotSeq: number,
  cancel: () => void,
  { returnedToZone, signal }: Pick<QuietRemovalVeilOptions, "returnedToZone" | "signal">,
): () => void {
  if (!returnedToZone || snapshotSeq <= 0) return () => {};
  return releaseFlightVeilOnCommit(snapshotSeq, cancel, { signal });
}

/** Cancel a departure when a LATER commit returns the object to the zone it
 *  left (with a different incarnation, for a battlefield departure). The
 *  returned function stops watching. */
export function cancelLaterReturnedQuietRemoval(
  objectId: number,
  snapshotSeq: number,
  cancel: () => void,
  { departingSurface, departingIncarnation }: Pick<QuietRemovalVeilOptions, "departingSurface" | "departingIncarnation">,
): () => void {
  let stop: () => void = () => {};
  let stopped = false;
  const check = () => {
    if (stopped) return;
    const state = useGameStore.getState();
    if (state.lastCommittedSeq <= snapshotSeq) return;
    const object = state.gameState?.objects[objectId];
    if (object === undefined || object.zone !== departingSurface) return;
    if (departingIncarnation !== undefined && (object.incarnation ?? 0) === departingIncarnation) return;
    stopped = true;
    stop();
    cancel();
  };
  stop = useGameStore.subscribe(check);
  // A commit that landed while the caller waited (e.g. for a face image) is
  // already in the store: check it once rather than wait for the next write.
  check();
  return () => {
    if (stopped) return;
    stopped = true;
    stop();
  };
}

/** A quiet removal starts veiling when its own presentation starts, not when
 * its step starts. The presenter may cancel the hold before or after landing. */
export function veilQuietRemoval(objectId: number, surface?: Zone): () => void {
  return holdFlightVeil(objectId, surface);
}

export function releaseQuietRemovalVeil(
  objectId: number,
  look: QuietRemovalLook,
  snapshotSeq: number,
  release: () => void,
  options: QuietRemovalVeilOptions = {},
): () => void {
  const grouped = `[data-grouped-ids~="${objectId}"]`;
  const waitForPile = look === "graveyard" && options.waitForGraveyardSurface;
  const departingZone = options.departingZone;
  return releaseFlightVeilOnCommit(snapshotSeq, release, {
    signal: options.signal,
    // The old card must start its exit while still veiled. A graveyard can
    // be empty until commit; its pile's group includes even buried cards.
    removedSelector: departureSurface(departingZone, objectId, options.departingIncarnation),
    mountedSelector: waitForPile
      ? `[data-graveyard-pile]${grouped}, [data-zone-fan-card="Graveyard"][data-object-id="${objectId}"]`
      : undefined,
    shouldRelease: (state) => {
      const object = state?.objects[objectId];
      if (object === undefined) return false;
      // A later commit can reanimate the card before the pile ever mounts.
      if (waitForPile) return object.zone !== "Graveyard";
      // A later commit can return the object to the zone the old node shows.
      return departingZone !== undefined && object.zone === departingZone;
    },
  });
}
