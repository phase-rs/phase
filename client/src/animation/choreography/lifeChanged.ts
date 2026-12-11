import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import {
  isLossOfHit,
  isPlayerDamageAnimationEvent,
} from "../types.ts";
import type { Choreography } from "../presenters/types.ts";
import { lifePopShows } from "../lifePop.ts";

export const presentLifeChanged: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "LifeChanged") return;
  const { classic, cardVfx, landings, pace, stepEffects, vfxQuality } = context;
  const { player_id, amount, new_total } = event.data;

  const impactEpoch = useGameStore.getState().engineCommitEpoch;
  const members = useGameStore.getState().gameState?.derived?.shared_life
    ?.find((side) => side.members.includes(player_id))?.members ?? [player_id];

  // A hit shows its own number for the life it takes (CR 120.3a), so only the
  // loss the engine names as that hit's goes unnumbered. Any other change that
  // shares the step is its own. CR 119.9: gaining 0 life is no gain, so a zero
  // change beside damage shows nothing.
  const shownByHit = stepEffects.some((e) => isLossOfHit(event, e.event));
  const hasDamageDealt = stepEffects.some(
    (e) => isPlayerDamageAnimationEvent(e.event, player_id),
  );
  const showLifeChange = () => {
    const { x, y } = classic.playerHudPosition(player_id);
    if (!shownByHit && !(amount === 0 && hasDamageDealt) && !lifePopShows(stepEffects, player_id)) {
      classic.spawnFloat({ x, y }, amount, amount > 0 ? "#22c55e" : "#ef4444");
    }

    const heal = () => {
      if (amount > 0 && vfxQuality !== "minimal") classic.particles.healEffect(x, y, amount);
    };
    // Under the New style the layer shows the change, unless a hit in
    // this step already shows the loss it causes.
    if (cardVfx.available && !shownByHit) {
      cardVfx.present({ kind: "life", playerId: player_id, amount, pace }, heal);
    } else {
      heal();
    }
  };

  // Tick every readout from the engine's supplied total on the report itself,
  // never by accumulating the change amount or waiting for the queue to drain.
  landings.presentLife(effect, () => {
    // A later commit has its own total; this change's number still shows.
    if (new_total !== undefined && useGameStore.getState().engineCommitEpoch === impactEpoch) {
      useAnimationStore.getState().recordDisplayedLife(
        members, new_total, impactEpoch, effect.sourceEventOrder ?? 0, context.snapshotSeq,
      );
    }
    showLifeChange();
  }, members);
};
