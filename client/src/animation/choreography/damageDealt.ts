import { audioManager } from "../../audio/AudioManager.ts";
import {
  applyCardKnockback,
  applyCardSlam,
} from "../../components/animation/CardSlamAnimation.tsx";
import {
  CARD_SLAM_FLIGHT_MS,
} from "../types.ts";
import type { Choreography } from "../presenters/types.ts";
import { showsDamageNumber } from "../lifePop.ts";
import { visiblePreEventSnapshot } from "./snapshots.ts";

export const presentDamageDealt: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "DamageDealt") return;
  const { classic, cardVfx, landings, owningStepMs, pace, reduceMotion, stepEffects, vfxQuality } = context;

  const { source_id, target, amount } = event.data;
  const pos = classic.damageTargetPosition(target, event.data.is_combat);
  // Reduced motion keeps the hit's non-motion feedback — its sound, number and
  // (for a player) vignette — and drops the swing, knockback, impact particles
  // and screen shake, as the forge does.
  const still = reduceMotion === true;
  // A hit on a player whose life readout pops the amount draws no second number.
  const showNumber = () => showsDamageNumber(stepEffects, target);

  // A still cue owns its actual timer; dependent totals do not predict it.
  const landStillHit = () => {
    const land = landings.registerHit(effect, () => {
      if (pos) classic.landDamageHit(pos, amount, "Player" in target, showNumber(), landings.exchangeAmount(effect));
      else audioManager.playSfx("DamageDealt");
    });
    const keepsContactBeat = "Player" in target || stepEffects.some((e) => e.event.type === "LifeChanged");
    const delayMs = (effect.strikeBand?.flightMs ?? (keepsContactBeat ? CARD_SLAM_FLIGHT_MS : 0)) * pace;
    if (delayMs > 0) classic.scheduleStepTimeout(land, delayMs);
    else land();
  };

  // An unanchored hit still owns its contact time and dependent life changes.
  if (still || !pos) {
    landStillHit();
    return;
  }
  // Creature-on-creature: slam the actual card element (Arena-style)
  if ("Object" in target && vfxQuality !== "minimal") {
    // A non-rendered member of a collapsed swarm resolves to its group
    // representative. In combat a card that is not visible resolves to null.
    const sourceEl = classic.cardElement(source_id, event.data.is_combat);
    const sourceAt = sourceEl && classic.center(sourceEl.getBoundingClientRect());
    // Under the New style the struck card rocks back from the blow.
    const struckEl = cardVfx.available ? classic.cardElement(target.Object, event.data.is_combat) : null;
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
    const land = landings.registerHit(effect, () => {
      landBlow();
      knockBack();
      classic.landDamageHit(pos, amount, false, true, landings.exchangeAmount(effect));
    });
    // One start for the slam and its blow, so both land on one frame.
    const slamStartMs = performance.now();
    const slammed = sourceEl
      ? applyCardSlam(
          sourceEl,
          pos.x,
          pos.y,
          pace,
          land,
          slamStartMs,
          effect.strikeBand,
          land,
        )
      : false;
    if (slammed) {
      const impactDelayMs = (effect.strikeBand?.flightMs ?? CARD_SLAM_FLIGHT_MS) * pace;
      const slam = { amount, pace, startMs: slamStartMs, impactDelayMs };
      landBlow = cardVfx.presentBlow(
        { kind: "blow", sourceId: source_id, target, impactPosition: pos, ...slam },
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

    if (!sourceEl && event.data.is_combat) {
      // The attacking seat may be out of focus. Land on the visible defender
      // without inventing a flight from a card that is not on the board.
      land();
    } else if (!slammed) {
      // No source card for a noncombat hit, or a representative already mid-slam.
      landings.registerHit(effect, () => {
        audioManager.playSfx("DamageDealt");
        classic.spawnFloat(pos, -amount, "#ef4444");
      })();
    }
    return;
  }

  // Creature-to-player: card slam at the player HUD
  {
    // Resolve via the group representative for a collapsed swarm member.
    const sourceEl = vfxQuality !== "minimal" ? classic.cardElement(source_id, event.data.is_combat) : null;
    let landBlow = () => classic.particles.playerDamage(pos.x, pos.y, amount);
    const land = landings.registerHit(effect, () => {
      landBlow();
      classic.landDamageHit(pos, amount, "Player" in target, showNumber());
    });
    const slamStartMs = performance.now();
    const slammed = sourceEl
      ? applyCardSlam(
          sourceEl,
          pos.x,
          pos.y,
          pace,
          land,
          slamStartMs,
          effect.strikeBand,
          land,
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

    if (!sourceEl && event.data.is_combat && vfxQuality !== "minimal") {
      // The attacker is out of view; its hit on the player still shows.
      land();
    } else if (!slammed) {
      landings.registerHit(effect, () => {
        audioManager.playSfx("DamageDealt");
        if (showNumber()) classic.spawnFloat(pos, -amount, "#ef4444");
      })();
    }
  }
};
