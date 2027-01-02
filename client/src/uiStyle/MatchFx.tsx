import { useEffect, useRef } from "react";

import { stepLandings } from "../animation/stepLandings";
import type { AnimationStep } from "../animation/types";
import { playerStruckRect } from "../components/animation/cardVfx/cardAnchors";
import { getPlayerId } from "../hooks/usePlayerId";
import { useAnimationStore } from "../stores/animationStore";
import { useGameStore } from "../stores/gameStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { hitsLanded, planAttackFx, planFx, wholeBoard, type FxAnchor, type PlannedFx } from "./matchFxPlan";
import { spawnFx } from "./spawnFx";

/** Most events of one step that may draw: a board-wide sweep stays readable and cheap. */
const MAX_PER_STEP = { full: 16, reduced: 5, minimal: 0 } as const;

/** Hits further apart than this are separate blows, not one combo. Longer when the match plays slower. */
const COMBO_GAP_MS = 2500;

const LIFE_MS: Record<PlannedFx["kind"], number> = {
  cast: 1100, attack: 700, hit: 620, strike: 1150, combo: 1100, hurt: 900, ko: 620, heal: 700,
};
/** A blow on a player, in full and as drawn when effects are reduced or many land at once. */
const STRIKE = { flash: 1, core: 1, ring: 3, slash: 3, ray: 12, bit: 16 };
const PLAIN_STRIKE = { flash: 1, core: 1, ring: 1, slash: 1, ray: 6, bit: 0 };
const MAX_FULL_STRIKES = 4;

const PIECES: Record<Exclude<PlannedFx["kind"], "strike">, number> = {
  cast: 8, attack: 8, hit: 8, combo: 0, hurt: 4, ko: 8, heal: 6,
};

type Box = Pick<DOMRect, "left" | "top" | "width" | "height">;

const centre = (box: Box) => ({ x: box.left + box.width / 2, y: box.top + box.height / 2 });

function anchorBox(anchor: NonNullable<FxAnchor>): Box | null {
  if ("player" in anchor) {
    // Their life total, where the app lands the blow. The middle of the viewer's bar is the step buttons.
    return playerStruckRect(anchor.player)
      ?? document.querySelector(`[data-player-hud="${anchor.player}"]`)?.getBoundingClientRect() ?? null;
  }
  // A card that has already left is where the presentation last saw it.
  return document.querySelector(`[data-object-id="${anchor.object}"]`)?.getBoundingClientRect()
    ?? useAnimationStore.getState().getPosition(anchor.object) ?? null;
}

/** Which way a blow travels, in degrees: from its source, else from the middle of the board. */
function blowAngle(from: number | undefined, at: { x: number; y: number }): number {
  const box = from === undefined ? null : anchorBox({ object: from });
  const start = box ? centre(box) : { x: window.innerWidth / 2, y: window.innerHeight / 2 };
  return (Math.atan2(at.y - start.y, at.x - start.x) * 180) / Math.PI;
}

/** A blow's weight only picks how much is drawn for it. */
const weightOf = (damage: number) => (damage >= 6 ? "heavy" : damage >= 3 ? "solid" : "light");

/** The cast card's public name; a face-down spell has none to show. */
function castName(objectId: number): string | undefined {
  const state = useAnimationStore.getState().animationNewState ?? useGameStore.getState().gameState;
  const object = state?.objects[objectId];
  return object && !object.face_down ? object.name : undefined;
}

/**
 * Style effects drawn over the match, beside the presentation the animation
 * Director already runs. It only listens: to the step being shown, to that step's
 * own landings, and to the attacks an update declares. It never delays, reorders
 * or completes one, and what it drew goes when the presentation is cancelled.
 */
export function MatchFx() {
  const layerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const draw = (fx: PlannedFx, pace: number, plain: boolean) => {
      const layer = layerRef.current;
      const box = fx.anchor ? anchorBox(fx.anchor) : { left: 0, top: 0, width: 0, height: 0 };
      if (!layer || !box) return;
      const point = centre(box);
      const text = fx.kind === "cast" ? castName(fx.value) : fx.kind === "combo" ? `×${fx.value}` : undefined;
      if (fx.kind === "cast" && text === undefined) return;
      spawnFx(layer, fx.kind, {
        pieces: fx.kind !== "strike" ? PIECES[fx.kind] : plain ? PLAIN_STRIKE : STRIKE,
        weight: fx.kind === "strike" || fx.kind === "hurt" ? weightOf(fx.value) : undefined,
        text,
        vars: {
          "--x": `${point.x}px`,
          "--y": `${point.y}px`,
          "--fx-pace": pace,
          // Bigger hits draw bigger, up to a point.
          "--power": Math.min(1.8, 0.8 + fx.value * 0.1),
          ...(fx.kind === "strike"
            ? { "--dir": `${blowAngle(fx.from, point)}deg`, "--w": `${box.width}px`, "--h": `${box.height}px` }
            : {}),
        },
        lifeMs: LIFE_MS[fx.kind] * pace,
        replace: fx.kind === "cast" || fx.kind === "combo" || fx.kind === "hurt" || fx.kind === "attack",
      });
    };

    const settings = () => {
      const { vfxQuality, animationSpeedMultiplier } = usePreferencesStore.getState();
      return {
        pace: useAnimationStore.getState().pace ?? animationSpeedMultiplier,
        limit: MAX_PER_STEP[vfxQuality],
        full: vfxQuality === "full",
      };
    };

    let waiting: Array<() => void> = [];
    let combo = 0;
    let lastHitAt = 0;
    const stopWaiting = () => {
      for (const stop of waiting) stop();
      waiting = [];
    };
    const clear = () => {
      stopWaiting();
      combo = 0;
      layerRef.current?.replaceChildren();
    };

    const present = (step: AnimationStep) => {
      stopWaiting();
      const { pace, limit, full } = settings();
      if (pace <= 0 || limit === 0) return;
      const planned = step.effects.flatMap((effect) => {
        const fx = planFx(effect.event);
        return fx ? [{ effect, fx }] : [];
      });
      const drawn = new Set(planned.slice(-limit));
      const plain = !full || planned.filter(({ fx }) => fx.kind === "strike").length > MAX_FULL_STRIKES;
      // Attackers usually strike in a step each, and count as one combo.
      if (!step.effects.some(({ event }) => hitsLanded(event) > 0)) combo = 0;

      const landings = stepLandings(step.effects);
      let hurt = 0;
      for (const item of planned) {
        const { effect, fx } = item;
        const show = () => { if (drawn.has(item)) draw(fx, pace, plain); };
        if (fx.kind === "heal") {
          waiting.push(landings.whenLife(effect, show));
        } else if (fx.kind === "hit" || fx.kind === "strike") {
          waiting.push(landings.whenHit(effect, () => {
            show();
            const now = performance.now();
            if (now - lastHitAt > COMBO_GAP_MS * Math.max(1, pace)) combo = 0;
            lastHitAt = now;
            combo += hitsLanded(effect.event);
            if (combo > 1) draw(wholeBoard("combo", combo), pace, plain);
            // The screen flashes as hard as the heaviest blow so far, never their sum.
            if (fx.anchor && "player" in fx.anchor && fx.anchor.player === getPlayerId() && fx.value > hurt) {
              hurt = fx.value;
              draw(wholeBoard("hurt", hurt), pace, plain);
            }
          }));
        } else {
          show();
        }
      }
    };

    const unsubscribeSteps = useAnimationStore.subscribe((state, previous) => {
      if (state.presentationCancellationGeneration !== previous.presentationCancellationGeneration
        || state.abandonedSnapshotSeq !== previous.abandonedSnapshotSeq) clear();
      if (state.activeGeneration !== previous.activeGeneration && state.activeStep) present(state.activeStep);
    });
    const unsubscribeEvents = useGameStore.subscribe((state, previous) => {
      // What the presentation itself is cancelled by (AnimationOverlay).
      if (state.pendingUndoId !== previous.pendingUndoId
        || state.rewindCount !== previous.rewindCount
        || state.gameSessionGeneration !== previous.gameSessionGeneration) clear();
      if (state.events === previous.events) return;
      const attack = planAttackFx(state.events);
      const { pace, limit, full } = settings();
      if (attack && pace > 0 && limit > 0) draw(attack, pace, !full);
    });
    return () => {
      unsubscribeSteps();
      unsubscribeEvents();
      stopWaiting();
    };
  }, []);

  return <div ref={layerRef} className="fx-layer fx-layer--match" aria-hidden="true" />;
}
