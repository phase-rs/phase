import { hexToRgb } from "../../components/animation/particleEffects.ts";
import { battlefieldSummary, permanentSurface } from "../../components/animation/cardVfx/cardAnchors.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getCardColors } from "../wubrgColors.ts";
import type { Choreography } from "../presenters/types.ts";
import type { StepEffect } from "../types.ts";
import { visiblePreEventSnapshot } from "./snapshots.ts";

/** Between a death's presentation and its shatter, its face may still load. */
const DEATH_IMAGE_READY_MAX_MS = 250;

// Each pile needs at most one explosion and death image per step. If its representative
// also dies, its own effect already owns that image, in either event order.
// A summary button has no representative id. Its DOM identity distinguishes
// the zones even when several of them lose cards in the same step.
const deathSurfaces = new WeakMap<readonly StepEffect[], Set<number | HTMLElement>>();

function claimPileDeath(representative: number | HTMLElement, step: readonly StepEffect[]) {
  let occupied = deathSurfaces.get(step);
  if (!occupied) {
    occupied = new Set();
    for (const { event } of step) {
      if (event.type === "CreatureDestroyed" || event.type === "PermanentSacrificed") {
        occupied.add(event.data.object_id);
      }
    }
    deathSurfaces.set(step, occupied);
  }
  if (occupied.has(representative)) return false;
  occupied.add(representative);
  return true;
}

export const presentDestruction: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "CreatureDestroyed" && event.type !== "PermanentSacrificed") return;
  const { classic, owningStepMs, pace, vfxQuality } = context;

  const { object_id } = event.data;
  const card = permanentSurface(object_id);
  const summary = card ? null : battlefieldSummary(object_id);
  const surface = card ? Number(card.dataset.permanentCard) : summary;
  if (surface !== null && surface !== object_id && !claimPileDeath(surface, context.stepEffects)) return;
  // A newly focused card or a collapsed member may have no pre-action box.
  const rect = classic.snapshotRect(object_id) ?? classic.registryRect(object_id)
    ?? card?.getBoundingClientRect();
  const imageSnapshot = visiblePreEventSnapshot(object_id);
  const pos = summary ? classic.center(summary.getBoundingClientRect())
    : rect ? classic.center(rect) : classic.objectPosition(object_id);
  if (pos && vfxQuality !== "minimal") {
    const colors = imageSnapshot
      ? useGameStore.getState().gameState?.objects[object_id]?.color ?? []
      : [];
    const explosionColor = colors.length > 0 ? hexToRgb(getCardColors(colors)[0]) : undefined;
    classic.particles.explosion(pos.x, pos.y, explosionColor);
  }

  if (rect) {
    const position = { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
    if (
      vfxQuality !== "minimal" &&
      event.type === "CreatureDestroyed" &&
      imageSnapshot
    ) {
      const generation = useAnimationStore.getState().activeGeneration;
      classic.queuePendingDeath({
        generation,
        snapshot: imageSnapshot,
        position,
        readinessDeadlineMs: Math.min(
          DEATH_IMAGE_READY_MAX_MS,
          owningStepMs * 0.75,
        ),
        timeScale: Math.min(1, pace),
      });
    } else {
      classic.spawnDeathClone(position, imageSnapshot?.cardName ?? null);
    }
  }
};
