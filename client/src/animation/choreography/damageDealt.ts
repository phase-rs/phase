import { audioManager } from "../../audio/AudioManager.ts";
import {
  applyCardKnockback,
  applyCardSlam,
} from "../../components/animation/CardSlamAnimation.tsx";
import { CARD_SLAM_FLIGHT_MS, type StepEffect } from "../types.ts";
import type { Choreography } from "../presenters/types.ts";
import { visiblePreEventSnapshot } from "./snapshots.ts";

/** Hits whose card slam actually started, so a pair's return can follow it. */
const slammedHits = new WeakSet<StepEffect>();

export const presentDamageDealt: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "DamageDealt") return;
  const { classic, cardVfx, owningStepMs, pace, reduceMotion, stepEffects, vfxQuality } = context;

  const { source_id, target, amount } = event.data;
  const pos = classic.damageTargetPosition(target);
  // Reduced motion keeps the hit's non-motion feedback — its sound, number and
  // (for a player) vignette — and drops the swing, knockback, impact particles
  // and screen shake, as the forge does.
  const still = reduceMotion === true;

  // Creature-on-creature: slam the actual card element (Arena-style)
  if ("Object" in target && vfxQuality !== "minimal") {
    if (still) {
      classic.landDamageHit(pos, amount, false);
      return;
    }
    // For bidirectional pairs (combat or fight), only slam the first direction.
    // The second direction still gets its floating damage number below.
    const effectIndex = stepEffects.indexOf(effect);
    const pairedWith = stepEffects.slice(0, effectIndex).find((e) => {
      if (e.event.type !== "DamageDealt") return false;
      const other = e.event.data.target;
      if (!("Object" in other)) return false;
      return e.event.data.source_id === target.Object && other.Object === source_id;
    });

    const isPairedReturn = pairedWith !== undefined;

    // Resolve via the group representative when this attacker is a
    // non-rendered member of a collapsed swarm (findCardElement).
    const sourceEl = isPairedReturn ? null : classic.cardElement(source_id);
    const sourceAt = sourceEl && classic.center(sourceEl.getBoundingClientRect());
    // Under the New style the struck card rocks back from the blow.
    const struckEl = cardVfx.available ? classic.cardElement(target.Object) : null;
    let landBlow = () => classic.particles.slamImpact(pos.x, pos.y, amount);
    let knockBack = () => {
      if (struckEl && sourceAt) {
        applyCardKnockback(
          struckEl,
          pos.x - sourceAt.x,
          pos.y - sourceAt.y,
          amount,
          pace,
        );
      }
    };
    // One start for the slam and its blow, so both land on one frame.
    const slamStartMs = performance.now();
    const slammed = sourceEl
      ? applyCardSlam(
          sourceEl,
          pos.x,
          pos.y,
          pace,
          () => {
            // Impact effects: SFX, shockwave, floating number, screen shake
            landBlow();
            knockBack();
            classic.landDamageHit(pos, amount, false);
          },
          slamStartMs,
          effect.strikeBand,
        )
      : false;
    if (slammed) {
      slammedHits.add(effect);
      const impactDelayMs = (effect.strikeBand?.flightMs ?? CARD_SLAM_FLIGHT_MS) * pace;
      const slam = { amount, pace, startMs: slamStartMs, impactDelayMs };
      landBlow = cardVfx.presentBlow(
        { kind: "blow", sourceId: source_id, target, ...slam },
        landBlow,
      );
      if (struckEl) {
        knockBack = cardVfx.presentBlow(
          {
            kind: "knockback",
            objectId: target.Object,
            face: visiblePreEventSnapshot(target.Object),
            sourceId: source_id,
            owningStepMs,
            ...slam,
          },
          knockBack,
        );
      }
    }

    if (!slammed) {
      // Paired return, missing source element, or representative already
      // mid-slam: show the floating damage number (+ SFX) without a slam.
      const showHit = () => {
        audioManager.playSfx("DamageDealt");
        classic.spawnFloat(pos, -amount, "#ef4444");
      };
      // A combat pair is one exchange: its return lands when the slam does. With
      // no slam to wait for, both numbers show at once.
      if (pairedWith && effect.strikeBand && slammedHits.has(pairedWith)) {
        classic.scheduleStepTimeout(showHit, effect.strikeBand.flightMs * pace);
      } else {
        showHit();
      }
    }
    return;
  }

  // Creature-to-player: card slam at the player HUD
  {
    if (still) {
      classic.landDamageHit(pos, amount, "Player" in target);
      return;
    }
    // Resolve via the group representative for a collapsed swarm member.
    const sourceEl = vfxQuality !== "minimal" ? classic.cardElement(source_id) : null;
    let landBlow = () => classic.particles.playerDamage(pos.x, pos.y, amount);
    const slamStartMs = performance.now();
    const slammed = sourceEl
      ? applyCardSlam(
          sourceEl,
          pos.x,
          pos.y,
          pace,
          () => {
            landBlow();
            classic.landDamageHit(pos, amount, "Player" in target);
          },
          slamStartMs,
          effect.strikeBand,
        )
      : false;
    if (slammed) {
      landBlow = cardVfx.presentBlow(
        {
          kind: "blow",
          sourceId: source_id,
          target,
          amount,
          pace,
          startMs: slamStartMs,
          impactDelayMs: (effect.strikeBand?.flightMs ?? CARD_SLAM_FLIGHT_MS) * pace,
        },
        landBlow,
      );
    }

    if (!slammed) {
      audioManager.playSfx("DamageDealt");
      classic.spawnFloat(pos, -amount, "#ef4444");
    }
  }
};
