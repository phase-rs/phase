import { audioManager } from "../../audio/AudioManager.ts";
import {
  DAMAGE_FLURRY_SOURCE_SAMPLE_LIMIT,
  GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS,
} from "../types.ts";
import type { Choreography, Point } from "../presenters/types.ts";
import { lifePopShows } from "../lifePop.ts";
import { showPreventionShield } from "./preventionShield.ts";

export const presentGroupedDamageFlurry: Choreography = (effect, context) => {
  const { event } = effect;
  if (event.type !== "GroupedDamageFlurry") return;
  const { classic, cardVfx, landings, pace, stepEffects, vfxQuality } = context;

  const { player_id, source_ids, total_damage, hit_count } = event.data;
  const to = classic.damageTargetPosition({ Player: player_id }, false) ?? classic.playerHudPosition(player_id);
  const still = context.reduceMotion === true;
  const impactDelay = GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS * pace;
  // The card layer draws its own burst; Classic's is drawn as the hit lands.
  let drawnByLayer = false;

  const hurts = total_damage > 0;
  const land = landings.registerHit(effect, () => {
    showPreventionShield(context, { Player: player_id }, effect);
    if (!hurts) return;
    audioManager.playSfx("DamageDealt");
    if (!lifePopShows(stepEffects, player_id)) classic.spawnFloat(to, -total_damage, "#ef4444");

    if (vfxQuality !== "minimal") {
      if (!still && !drawnByLayer) classic.particles.playerDamage(to.x, to.y, total_damage);
      classic.showVignette(total_damage);
      classic.scheduleStepTimeout(() => classic.clearVignette(), 500 * pace);
    }

    if (!still && vfxQuality === "full") {
      const intensity = total_damage >= 20 ? "heavy" : total_damage >= 10 ? "medium" : "light";
      classic.screenShake(intensity);
    }
  });
  const landOnTimer = () => classic.scheduleStepTimeout(land, impactDelay);

  if (still || vfxQuality === "minimal") {
    landOnTimer();
    return;
  }
  const fromPoints = source_ids
    .slice(0, DAMAGE_FLURRY_SOURCE_SAMPLE_LIMIT)
    .map((sourceId) => classic.objectPosition(sourceId))
    .filter((position): position is Point => position != null);
  const origins = fromPoints.length > 0 ? fromPoints : [to];
  classic.particles.damageFlurry(origins, to, hit_count, total_damage, impactDelay);
  if (!hurts) {
    landOnTimer();
    return;
  }
  // Whichever draws the impact reports it: the layer on its own frame, else
  // the timer the Classic cue runs on.
  drawnByLayer = true;
  cardVfx.present(
    {
      kind: "blow",
      sourceId: null,
      target: { Player: player_id },
      amount: total_damage,
      pace,
      startMs: performance.now(),
      impactDelayMs: impactDelay,
      awaited: () => landings.isPending(effect),
    },
    () => {
      drawnByLayer = false;
      landOnTimer();
    },
    land,
  );
};
