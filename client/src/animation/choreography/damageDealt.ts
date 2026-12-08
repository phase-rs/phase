import { audioManager } from "../../audio/AudioManager.ts";
import {
  applyCardKnockback,
  applyCardSlam,
} from "../../components/animation/CardSlamAnimation.tsx";
import { damageCauseState } from "../../components/animation/cardVfx/cardVfxSpecs.ts";
import {
  CARD_SLAM_FLIGHT_MS,
  impactDelayMsForAnimationEvent,
  lifeChangeImpactDelayMs,
  type StepEffect,
} from "../types.ts";
import { FIXED_SLAM } from "../combatStrike.ts";
import type { Choreography } from "../presenters/types.ts";
import { captureDamageLifeImpact } from "./lifeChanged.ts";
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

  // A player's hit keeps the total and LifeTotal's flash on the same contact
  // clock even without travel (reduced motion, Minimal VFX, or a missing/busy
  // source card). Skipping a slam must not show its number early. A contact
  // that falls after the step ends (a short combat pacing on a non-combat hit,
  // which has no strike floor) lands at once: a step timeout past the step's
  // end is cancelled with it, and the hit's sound and number would be lost.
  const scheduleHit = (land: () => void) => {
    const delayMs =
      ("Player" in target
        ? lifeChangeImpactDelayMs(effect, stepEffects, target.Player, damageCauseState())
        : impactDelayMsForAnimationEvent(event, damageCauseState(), effect.strikeBand)) * pace;
    if (delayMs > 0 && delayMs < owningStepMs) {
      classic.scheduleStepTimeout(land, delayMs);
    } else {
      land();
    }
  };

  // Creature-on-creature: slam the actual card element (Arena-style)
  if ("Object" in target && vfxQuality !== "minimal") {
    if (still) {
      scheduleHit(() => classic.landDamageHit(pos, amount, "Player" in target));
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
    const landLife = captureDamageLifeImpact(effect, context);
    if (still) {
      scheduleHit(() => {
        landLife?.();
        classic.landDamageHit(pos, amount, "Player" in target);
      });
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
            landLife?.();
            landBlow();
            classic.landDamageHit(pos, amount, "Player" in target);
          },
          slamStartMs,
          effect.strikeBand,
        )
      : false;
    if (slammed && landLife) {
      // A swing can end without contact: its card or lifted copy leaves the
      // page, or the tab was hidden past the swing. The total still lands when
      // the swing would have ended, inside its step, not at the snapshot.
      const band = effect.strikeBand ?? FIXED_SLAM;
      const swingEndMs = (band.flightMs + band.returnMs) * pace;
      if (swingEndMs < owningStepMs) classic.scheduleStepTimeout(landLife, swingEndMs);
    }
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
      const showHit = () => {
        landLife?.();
        audioManager.playSfx("DamageDealt");
        classic.spawnFloat(pos, -amount, "#ef4444");
      };
      // Only a hit whose step carries that player's life change shares a
      // contact clock with it. An unpaired non-combat hit (its loss played in
      // the step before) shows at once, as without this change.
      const sharesLifeCue = "Player" in target && stepEffects.some(({ event: other }) =>
        other.type === "LifeChanged" && other.data.player_id === target.Player);
      if (sharesLifeCue) scheduleHit(showHit);
      else showHit();
    }
  }
};
