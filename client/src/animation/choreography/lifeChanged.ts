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
  const { player_id, new_total } = event.data;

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
  // CR 702.15e: lifelink gains of one seat that one impact releases are separate
  // engine events, each published below with its own total, but they are shown
  // as one number: the last of them to land announces the sum, the rest stay
  // quiet, so the seat's +N matches the life it gained at that impact.
  const gainRun = landings.gainRun(effect, members);
  const announces = gainRun[gainRun.length - 1] === effect;
  const shownAmount = gainRun.reduce(
    (sum, { event: change }) => sum + (change.type === "LifeChanged" ? change.data.amount : 0),
    0,
  );
  const showLifeChange = () => {
    if (!announces) return;
    const { x, y } = classic.playerHudPosition(player_id);
    if (!shownByHit && !(shownAmount === 0 && hasDamageDealt) && !lifePopShows(stepEffects, player_id)) {
      classic.spawnFloat({ x, y }, shownAmount, shownAmount > 0 ? "#22c55e" : "#ef4444");
    }

    const heal = () => {
      if (shownAmount > 0 && vfxQuality !== "minimal") classic.particles.healEffect(x, y, shownAmount);
    };
    // Under the New style the layer shows the change, unless a hit in
    // this step already shows the loss it causes.
    if (cardVfx.available && !shownByHit) {
      cardVfx.present({ kind: "life", playerId: player_id, amount: shownAmount, pace }, heal);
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
