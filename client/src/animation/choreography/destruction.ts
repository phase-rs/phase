import { hexToRgb } from "../../components/animation/particleEffects.ts";
import { swingHome } from "../../components/animation/CardSlamAnimation.tsx";
import { battlefieldSummary, permanentSurface } from "../../components/animation/cardVfx/cardAnchors.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { visibleRect } from "../../utils/visibleRect.ts";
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
  // A card standing alone keeps its pre-action box, when it has one. A pile or
  // summary stands where it is now: the viewer may have regrouped it since, so
  // the box of any member, its representative's too, can be an empty slot. A pile
  // that is mid-swing dies at its home. On a summary the image keeps the card's own size.
  // A pile or summary that its scrollport hides entirely gets no cue.
  const liveRect = () => card && (swingHome(card) ?? card.getBoundingClientRect());
  const pileBox = card?.dataset.groupedIds ? liveRect() : null;
  const summaryBox = summary?.getBoundingClientRect() ?? null;
  if (card && pileBox) {
    const visible = visibleRect(card, pileBox);
    if (visible.width <= 0 || visible.height <= 0) return;
  }
  if (summary && summaryBox) {
    const visible = visibleRect(summary, summaryBox);
    if (visible.width <= 0 || visible.height <= 0) return;
  }
  const captured = classic.snapshotRect(object_id) ?? classic.registryRect(object_id);
  const summaryCentre = summaryBox && classic.center(summaryBox);
  const rect = summaryCentre
    ? captured && new DOMRect(
      summaryCentre.x - captured.width / 2, summaryCentre.y - captured.height / 2, captured.width, captured.height,
    )
    : card?.dataset.groupedIds ? pileBox : captured ?? liveRect();
  const imageSnapshot = visiblePreEventSnapshot(object_id);
  const pos = summaryCentre ?? (rect ? classic.center(rect) : classic.objectPosition(object_id));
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
