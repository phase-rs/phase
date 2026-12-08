import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import {
  impactDelayMsForAnimationEvent,
  isPlayerDamageAnimationEvent,
  lifeChangeImpactEffect,
  type StepEffect,
} from "../types.ts";
import type { Choreography, ChoreographyContext } from "../presenters/types.ts";

// Record the engine's result, not a second client-side life total. Capture the
// pre-hit epoch and side so a late impact cannot overwrite a newer commit.
function captureLifeTotal(context: ChoreographyContext, playerId: number) {
  const { engineCommitEpoch, gameState } = useGameStore.getState();
  const members = gameState?.derived?.shared_life
    ?.find((side) => side.members.includes(playerId))?.members ?? [playerId];
  return (life: number, sourceEventOrder = 0) => {
    if (context.presentationLifetime?.aborted
        || useGameStore.getState().engineCommitEpoch !== engineCommitEpoch) return;
    useAnimationStore.getState().recordDisplayedLife(
      members, life, engineCommitEpoch, sourceEventOrder, context.snapshotSeq,
    );
  };
}

/** Bind the totals the player's damage presenter will publish at contact. */
export function captureDamageLifeImpact(damage: StepEffect, context: ChoreographyContext) {
  const { event } = damage;
  if (event.type !== "DamageDealt" || !("Player" in event.data.target)) return;
  const playerId = event.data.target.Player;
  const { stepEffects } = context;
  if (stepEffects.find((effect) => isPlayerDamageAnimationEvent(effect.event, playerId)) !== damage
      || !stepEffects.some(({ event }) => event.type === "LifeChanged"
        && event.data.player_id === playerId && event.data.new_total !== undefined)) return;
  const publish = captureLifeTotal(context, playerId);
  // Once only: a slam's contact and its fallback (a swing that ends without
  // contact) may both call it.
  let landed = false;
  return () => {
    if (landed) return;
    landed = true;
    for (const { event, sourceEventOrder } of stepEffects) {
      if (event.type === "LifeChanged" && event.data.player_id === playerId && event.data.new_total !== undefined) {
        publish(event.data.new_total, sourceEventOrder);
      }
    }
  };
}

export const presentLifeChanged: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "LifeChanged") return;
  const { classic, cardVfx, pace, stepEffects, vfxQuality } = context;
  const { player_id, amount, new_total } = event.data;

  const impact = lifeChangeImpactEffect(effect, stepEffects, player_id);
  // The damage presenter publishes player-hit totals with its floating number.
  // A flurry or a standalone change still uses its step clock.
  if (new_total !== undefined && impact?.event.type !== "DamageDealt") {
    const publish = captureLifeTotal(context, player_id);
    const delay = impact ? impactDelayMsForAnimationEvent(impact.event) * pace : 0;
    classic.scheduleStepTimeout(
      () => publish(new_total, effect.sourceEventOrder),
      delay,
    );
  }

  // Skip floating number when DamageDealt already covers this player
  // in the same step (avoids duplicate floating numbers)
  const hasDamageDealt = impact !== undefined && isPlayerDamageAnimationEvent(impact.event, player_id);
  const groupedDamageEvent = effect.displayOnly
    ? stepEffects.find((e) => e.event.type === "GroupedDamageFlurry")
    : undefined;
  const showLifeChange = () => {
    const { x, y } = classic.playerHudPosition(player_id);
    if (!hasDamageDealt) {
      classic.spawnFloat({ x, y }, amount, amount > 0 ? "#22c55e" : "#ef4444");
    }

    const heal = () => {
      if (amount > 0 && vfxQuality !== "minimal") classic.particles.healEffect(x, y, amount);
    };
    // Under the New style the layer shows the change, unless damage
    // this step already shows the loss it causes (CR 120.3a: damage
    // to a player makes them lose that much life). A gain is never
    // damage's, so it always shows.
    const lossShownByDamage = amount < 0 && (hasDamageDealt || groupedDamageEvent !== undefined);
    if (cardVfx.available && !lossShownByDamage) {
      cardVfx.present({ kind: "life", playerId: player_id, amount, pace }, heal);
    } else {
      heal();
    }
  };

  if (groupedDamageEvent) {
    classic.scheduleStepTimeout(
      showLifeChange,
      impactDelayMsForAnimationEvent(groupedDamageEvent.event) * pace,
    );
  } else {
    showLifeChange();
  }
};
