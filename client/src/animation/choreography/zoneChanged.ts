import type { MillCard } from "../../components/animation/MillRevealAnimation.tsx";
import { hexToRgb } from "../../components/animation/particleEffects.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import { getCardColors } from "../wubrgColors.ts";
import type { Choreography, ClassicPresenter } from "../presenters/types.ts";
import type { QuietRemovalLook } from "../quietRemoval.ts";
import type { AnimationEvent } from "../types.ts";
import { visiblePostEventSnapshot, visiblePreEventSnapshot } from "./snapshots.ts";
import { quietRemovalSurfaces } from "../presenters/quietRemovalVeil.ts";

type ZoneChangedEvent = Extract<AnimationEvent, { type: "ZoneChanged" }>;

/** Where a quiet departure paints, from the live surfaces before commit. Null
 * when the board never showed the card in its source zone or no visible
 * surface can anchor the cue. The presenter and the step's wait share this so
 * a departure that is not shown adds no time. */
export function quietRemovalPlacement(
  event: ZoneChangedEvent,
  look: QuietRemovalLook,
  classic: Pick<ClassicPresenter, "quietRemovalPosition">,
) {
  const { object_id, from: fromZone } = event.data;
  if (fromZone === null) return null;
  const pre = useGameStore.getState().gameState?.objects[object_id];
  const post = useAnimationStore.getState().animationNewState?.objects[object_id];
  const ownerId = post?.owner ?? pre?.owner;
  const placed = ownerId === undefined ? null
    : classic.quietRemovalPosition(object_id, fromZone, look, ownerId, event.data.record?.library_pile_seat);
  // A later hop of one batch starts from a zone the board never showed the card in.
  if (!placed || (pre && pre.zone !== fromZone)) return null;
  const { layer, ...position } = placed;
  return { pre, position, layer };
}

export const presentZoneChanged: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "ZoneChanged") return;
  const { classic, elapsedMs, owningStepMs, pace, stepEffects, vfxQuality } = context;

  const { object_id, from: fromZone, to: toZone } = event.data;
  if (toZone === "Battlefield") {
    const pos = classic.objectPosition(object_id);
    if (pos) {
      const gameState = useGameStore.getState().gameState;
      const colors = gameState?.objects[object_id]?.color ?? [];
      classic.spawnReveal(pos, getCardColors(colors));

      if (vfxQuality !== "minimal") {
        const summonColor = colors.length > 0 ? hexToRgb(getCardColors(colors)[0]) : undefined;
        classic.particles.summonBurst(pos.x, pos.y, summonColor);

        if (fromZone === "Stack") {
          const snapshot = visiblePreEventSnapshot(object_id);
          const stackPos = classic.stackPosition(object_id);
          classic.spawnCastArc(stackPos, pos, snapshot, "resolve-permanent", Math.min(1, pace));
        }
      }
    }
  } else if (fromZone === "Stack" && toZone === "Graveyard") {
    if (vfxQuality !== "minimal") {
      const snapshot = visiblePreEventSnapshot(object_id);
      const stackPos = classic.stackPosition(object_id);
      classic.spawnCastArc(stackPos, stackPos, snapshot, "resolve-spell", Math.min(1, pace));
    }
  } else if (fromZone === "Library" && toZone === "Graveyard") {
    // CR 701.17a: each milled card goes from its owner's library to
    // their graveyard. Every event presents its own card, in its place in
    // the step's batch, so a card whose flight presents it is never shown
    // twice and one that falls back is never dropped. The batch's gap
    // compresses so even a table-wide mill's last card leaves inside the
    // step's first half.
    if (vfxQuality !== "minimal") {
      const object = useAnimationStore.getState().animationNewState?.objects[object_id];
      const snapshot = visiblePostEventSnapshot(object_id);
      const card: MillCard = {
        objectId: object_id,
        snapshot,
        colors: snapshot ? getCardColors(object?.color ?? []) : [],
      };
      const millBatch = stepEffects.filter(
        ({ event: other }) =>
          other.type === "ZoneChanged" &&
          other.data.from === "Library" &&
          other.data.to === "Graveyard",
      );
      const ownerId = object?.owner ?? 0;
      const pileState = useGameStore.getState().gameState;
      const libSeat = resolvePileSeat(pileState, "library", ownerId);
      const gySeat = resolvePileSeat(pileState, "graveyard", ownerId);
      const libRect = classic.pileRect("library", libSeat);
      const gyRect = classic.pileRect("graveyard", gySeat);
      const hudFallback = classic.playerHudPosition(ownerId);
      classic.spawnMillReveal(
        [card],
        {
          index: Math.max(millBatch.indexOf(effect), 0),
          size: millBatch.length,
          stepMs: owningStepMs,
          elapsedMs,
        },
        libRect ? classic.center(libRect) : hudFallback,
        gyRect ? classic.center(gyRect) : hudFallback,
        Math.min(1, pace),
      );
    }
  } else if (context.quietRemoval && fromZone !== null) {
    const { look, staggerMs, pace: timeScale } = context.quietRemoval;
    const placement = quietRemovalPlacement(event, look, classic);
    if (!placement) {
      context.onQuietRemovalLanded?.();
      return;
    }
    const { pre, position, layer } = placement;
    const post = useAnimationStore.getState().animationNewState?.objects[object_id];
    classic.spawnQuietRemoval({
      objectId: object_id,
      look,
      position,
      ...(layer && { layer }),
      cardName: pre ? visiblePreEventSnapshot(object_id)?.cardName ?? null : null,
      timeScale,
      delayMs: Math.max(0, staggerMs * timeScale - (elapsedMs ?? 0)),
      snapshotSeq: context.snapshotSeq,
      ...quietRemovalSurfaces(fromZone, pre, post),
      signal: context.presentationLifetime,
      onLanded: context.onQuietRemovalLanded ?? context.landings.registerRemoval(effect),
    });
  }
};
