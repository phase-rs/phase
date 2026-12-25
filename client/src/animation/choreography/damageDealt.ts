import { audioManager } from "../../audio/AudioManager.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import {
  applyCombatKnockback,
  applyCombatSlam,
  travellingCard,
  applyCardKnockback,
  applyCardSlam,
} from "../../components/animation/CardSlamAnimation.tsx";
import { playerHudSurface, playerStruckRect } from "../../components/animation/cardVfx/cardAnchors.ts";
import { CARD_SLAM_FLIGHT_MS } from "../types.ts";
import type { Choreography } from "../presenters/types.ts";
import { showsDamageNumber } from "../lifePop.ts";
import { paintedPreEventSnapshot } from "./snapshots.ts";
import { FIXED_SLAM } from "../combatStrike.ts";
import { touchPoint } from "../swingPath.ts";
import { showPreventionShield } from "./preventionShield.ts";
import { burstForPreventedLead } from "./replyBurst.ts";

/** Radius of a burst's bright core and ring while the number it changes is new. */
const BURST_REACH_PX = 56;

/** Under the New style a card on the stack never leaves its place to deal damage: a hit the
 *  card effects don't draw flies no card. A player who picked Classic keeps its swing. */
const staysPut = (card: HTMLElement): boolean =>
  usePreferencesStore.getState().cardAnimationStyle !== "classic" && card.closest("[data-stack-entry]") !== null;

/** Combat copies use the measured, already advanced card in either renderer.
 * Non-combat damage keeps its existing cause-specific presentation below. */
const presentCombatDamage: Choreography = (effect, context) => {
  if (effect.event.type !== "DamageDealt") return;
  const { source_id, target, amount } = effect.event.data;
  const { classic, landings, presentationLifetime: signal, pace, stepEffects } = context;
  const band = effect.strikeBand ?? FIXED_SLAM;
  // A fully prevented hit swings like any other, but at contact only its shield shows.
  const hurts = amount > 0;
  const shield = () => showPreventionShield(context, target, effect);
  const pos = classic.damageTargetPosition(target, true);
  // The returning half of an exchange follows its lead's landing and does not swing (the lead's blow is the exchange).
  const lead = landings.pairLead(effect, () => false);
  const paired = lead !== undefined;
  const still = context.reduceMotion === true || !(pace > 0);
  const cue = () => {
    shield();
    if (!hurts) return;
    audioManager.playSfx("DamageDealt");
    const at = classic.damageTargetPosition(target, true);
    if (at && showsDamageNumber(stepEffects, target)) classic.spawnFloat(at, -amount, "#ef4444");
  };
  const targetNode = "Object" in target
    ? classic.cardElement(target.Object, true)
    : playerHudSurface(target.Player);
  const objectRecoil = "Object" in target && context.cardVfx.available;
  const candidate = paired || still || context.vfxQuality === "minimal" ? null : classic.cardElement(source_id, true);
  const rect = candidate?.getBoundingClientRect();
  const source = rect && rect.width > 0 && rect.height > 0 && candidate?.isConnected ? candidate : null;
  const sourceAt = rect && source ? classic.center(rect) : classic.objectPosition(source_id);
  let knockBack = () => {
    if (signal?.aborted || !targetNode?.isConnected || still || paired
        || context.vfxQuality === "minimal" || targetNode?.hasAttribute("data-slamming")
        || ("Object" in target && travellingCard(target.Object))) return;
    // Object recoil belongs to the New presenter; Classic keeps its impact burst.
    if ("Object" in target && !objectRecoil) return;
    const at = classic.damageTargetPosition(target, true);
    if (!at) return;
    applyCombatKnockback(targetNode, at.x - (sourceAt?.x ?? at.x), at.y - (sourceAt?.y ?? at.y), band, pace, signal);
  };
  // Every presentation reports through the step's once-only landing, so changes waiting on this hit are released.
  const land = landings.registerHit(effect, () => {
    if (signal?.aborted || (targetNode && !targetNode.isConnected)) return;
    if (landings.followsShake(lead)) { cue(); return; }
    shield();
    if (!hurts) return;
    burstForPreventedLead(effect, lead, context);
    knockBack();
    const at = classic.damageTargetPosition(target, true);
    if (!at) { audioManager.playSfx("DamageDealt"); return; }
    classic.landDamageHit(at, amount, "Player" in target, showsDamageNumber(stepEffects, target), landings.exchangeAmount(effect));
  });
  if (lead) { landings.whenHit(lead, land); return; }
  // Minimal quality retains the immediate numeric-only combat presentation.
  if (context.vfxQuality === "minimal" && !still) {
    landings.registerHit(effect, () => {
      shield();
      if (!hurts) return;
      audioManager.playSfx("DamageDealt");
      if (pos && showsDamageNumber(stepEffects, target)) classic.spawnFloat(pos, -amount, "#ef4444");
    })();
    return;
  }
  // A target with nothing on screen has nothing to fly to: it lands at once, with its sound. Reduced motion keeps the contact
  // beat, as a still cue, for the changes that wait on it.
  if (!pos) {
    if (!still) { land(); return; }
    const delay = Math.max(0, band.flightMs * pace);
    if (delay > 0) classic.scheduleStepTimeout(land, delay);
    else land();
    return;
  }
  // A card stops against a player's life total, so the number shows as it changes; so does the burst, on the card's leading edge.
  const life = "Player" in target ? playerStruckRect(target.Player) : null;
  const hitAt = life && source && sourceAt ? touchPoint(sourceAt, life, BURST_REACH_PX, BURST_REACH_PX) : pos;
  let blow = () => {
    if (!hurts) return;
    if ("Player" in target) classic.particles.playerDamage(hitAt.x, hitAt.y, amount);
    else classic.particles.slamImpact(pos.x, pos.y, amount);
  };
  if (!source) {
    // A card that is on the page but has no measurable box has nothing to copy; it swings in place, on the frame clock,
    // and lands even if it leaves the page or the swing is called off before contact.
    if (candidate?.isConnected && !signal?.aborted) {
      const blowAt = () => { blow(); land(); };
      if (applyCardSlam(candidate, pos.x, pos.y, pace, blowAt, performance.now(), band, land, life)) return;
    }
    // No card to swing (its seat may be out of focus): the hit lands at once on the target that shows, with no flight from
    // a card that is not on the board. Only reduced motion keeps the contact beat, as a still cue.
    if (!still) { blow(); land(); return; }
    const delay = Math.max(0, band.flightMs * pace);
    if (delay > 0) classic.scheduleStepTimeout(land, delay);
    else land();
    return;
  }
  const slam = { amount, pace, startMs: performance.now(), impactDelayMs: band.flightMs * pace };
  // A single card swings in place (or is lifted out of a scroll box by applyCardSlam); only a counted pile's button or a
  // collapsed group's shared representative swings through a copy, so the representative stays visible for the rest.
  const sharedPile = source.hasAttribute("data-creature-pile-launcher") || (source.dataset.groupedIds ?? "").trim().includes(" ");
  const swing = sharedPile
    ? applyCombatSlam(source, source_id, pos.x, pos.y, pace, band, () => { blow(); land(); }, signal, life) !== null
    : applyCardSlam(source, pos.x, pos.y, pace, () => { blow(); land(); }, slam.startMs, band, land, life);
  if (!swing) {
    // No swing could start: the hit lands on the same clock without one.
    classic.scheduleStepTimeout(land, Math.max(0, band.flightMs * pace));
    return;
  }
  if (!hurts) return;

  blow = context.cardVfx.presentBlow(
    { kind: "blow", sourceId: source_id, target, impactPosition: hitAt, ...slam },
    blow,
  );
  if ("Object" in target && targetNode && context.cardVfx.available) {
    knockBack = context.cardVfx.presentBlow(
      {
        kind: "knockback",
        objectId: target.Object,
        face: paintedPreEventSnapshot(target.Object),
        sourceId: source_id,
        owningStepMs: context.owningStepMs,
        ...slam,
      },
      knockBack,
    );
  }
};

export const presentDamageDealt: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "DamageDealt") return;
  const { classic, cardVfx, landings, owningStepMs, pace, reduceMotion, stepEffects, vfxQuality } = context;
  if (event.data.is_combat) { presentCombatDamage(effect, context); return; }

  const { source_id, target, amount } = event.data;
  const pos = classic.damageTargetPosition(target, false);
  // Reduced motion keeps the hit's non-motion feedback — its sound, number and
  // (for a player) vignette — and drops the swing, knockback, impact particles
  // and screen shake, as the forge does.
  const still = reduceMotion === true;
  // A fully prevented hit still travels; at contact its shield shows and nothing is hurt.
  const hurts = amount > 0;
  const shield = () => showPreventionShield(context, target, effect);
  /** The hit lands with nothing seen on its way, so a streak names the source. */
  const landUnseen = () => {
    showPreventionShield(context, target, effect, [source_id]);
    if (!hurts) return;
    audioManager.playSfx("DamageDealt");
    if (pos && ("Object" in target || showNumber())) classic.spawnFloat(pos, -amount, "#ef4444");
  };
  // A hit on a player whose life readout pops the amount draws no second number.
  const showNumber = () => showsDamageNumber(stepEffects, target);

  const afterFlight = (land: () => void) => {
    const delayMs = (effect.strikeBand?.flightMs ?? CARD_SLAM_FLIGHT_MS) * pace;
    if (delayMs > 0) classic.scheduleStepTimeout(land, delayMs);
    else land();
  };

  // A still cue owns its actual timer; dependent totals do not predict it.
  const landStillHit = () => {
    const land = landings.registerHit(effect, () => {
      shield();
      if (!hurts) return;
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
    // Resolve via the group representative when this attacker is a
    // non-rendered member of a collapsed swarm (findCardElement).
    const sourceEl = classic.cardElement(source_id);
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
    const land = landings.registerHit(effect, () => {
      shield();
      if (!hurts) return;
      landBlow();
      knockBack();
      classic.landDamageHit(pos, amount, false, true, landings.exchangeAmount(effect));
    });
    // One start for the slam and its blow, so both land on one frame.
    const slamStartMs = performance.now();
    const onStack = sourceEl !== null && staysPut(sourceEl);
    const slammed = sourceEl && !onStack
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
    // A card that stays still has its hit on the swing's beat, with the same blow and knockback.
    if (onStack) afterFlight(land);
    if ((slammed || onStack) && hurts) {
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
            face: paintedPreEventSnapshot(target.Object),
            sourceId: source_id,
            owningStepMs,
            ...slam,
          },
          knockBack,
        );
      }
    }

    if (!slammed && !onStack) {
      // No source card, or a representative already mid-slam.
      landings.registerHit(effect, landUnseen)();
    }
    return;
  }

  // Creature-to-player: card slam at the player HUD
  {
    // Resolve via the group representative for a collapsed swarm member.
    const sourceEl = vfxQuality !== "minimal" ? classic.cardElement(source_id) : null;
    const from = sourceEl && classic.center(sourceEl.getBoundingClientRect());
    // The card stops against the life total, as a combat swing does.
    const life = "Player" in target ? playerStruckRect(target.Player) : null;
    const onStack = sourceEl !== null && staysPut(sourceEl);
    // With no card flying to it, the burst is on the life total itself.
    const hitAt = life && from && !onStack ? touchPoint(from, life, BURST_REACH_PX, BURST_REACH_PX) : pos;
    let landBlow = () => classic.particles.playerDamage(hitAt.x, hitAt.y, amount);
    const land = landings.registerHit(effect, () => {
      shield();
      if (!hurts) return;
      landBlow();
      classic.landDamageHit(pos, amount, "Player" in target, showNumber());
    });
    const slamStartMs = performance.now();
    const slammed = sourceEl && !onStack
      ? applyCardSlam(
          sourceEl,
          pos.x,
          pos.y,
          pace,
          land,
          slamStartMs,
          effect.strikeBand,
          land,
          life,
        )
      : false;
    // A card that stays still has its hit on the swing's beat, with the same blow and knockback.
    if (onStack) afterFlight(land);
    if ((slammed || onStack) && hurts) {
      landBlow = cardVfx.presentBlow(
        {
          kind: "blow",
          sourceId: source_id,
          target,
          impactPosition: hitAt,
          amount,
          pace,
          startMs: slamStartMs,
          impactDelayMs: (effect.strikeBand?.flightMs ?? CARD_SLAM_FLIGHT_MS) * pace,
        },
        landBlow,
      );
    }

    if (!slammed && !onStack) {
      landings.registerHit(effect, landUnseen)();
    }
  }
};
