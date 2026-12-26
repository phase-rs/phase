import type { GameEvent, GameObject, GameState, StackEntry } from "../../adapter/types.ts";
import { battlefieldSummary, type CardPose, drawerPermanentSurface, permanentSurface, shownCardPose } from "../../components/animation/cardVfx/cardAnchors.ts";
import { type AnimationImageSnapshot, visibleAnimationImageSnapshot } from "../../components/animation/ResolvedAnimationImage.tsx";
import { faceDownMarkerRef } from "../../components/card/faceDownMarker.ts";
import { holdAutomaticPass } from "../../game/automaticPassHold.ts";
import { stackEntryPicture, stackEntrySourceName } from "../../components/stack/stackEntryPicture.ts";
import { objectBack } from "../../services/sleeves.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { stackPressureFromLength } from "../../utils/stackPressure.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import type { BoardArcRequest, ChoreographyContext } from "../presenters/types.ts";
import { stackCardPose, stackEntryPicturePending, stackEntryShownPicture } from "../stackAnchor.ts";
import type { StepEffect } from "../types.ts";

/** How long a new stack entry may take to show before the copy gives up on it. */
const ENTRY_MOUNT_MS = 1_500;
/** How long a landed copy may stay over its entry while the entry is not ready
 *  to take its place: the stack panel is still sliding in, or the entry's own
 *  picture is loading (the board's crop and the stack's card are different files). */
const LANDING_HOLD_MS = 400;

type AbilityActivated = Extract<GameEvent, { type: "AbilityActivated" }>;

/** CR 602.2a: the permanent whose activation put `stack_entry` on the stack, as
 *  the board shows it before the costs are paid. Null for a source in any other
 *  zone, whose own move already tells the story, and for an ability that has
 *  already left the stack. */
function activatedPermanent({ data }: AbilityActivated, pre: GameState | null, post: GameState | null) {
  const entry = post?.stack.find(({ id }) => id === data.stack_entry);
  if (entry?.kind.type !== "ActivatedAbility" || entry.source_id !== data.source_id) return null;
  const source = pre?.objects[data.source_id];
  if (source?.zone !== "Battlefield") return null;
  const incarnation = entry.kind.data.ability.announced_source_incarnation
    ?? post?.objects[data.source_id]?.incarnation ?? 0;
  return (source.incarnation ?? 0) === incarnation ? { source, entry } : null;
}

/** The picture the board shows for `source`. A face-down one shows its public marker, or its
 *  back where there is none, even to the player who may look at it (CR 708.5). */
function boardFace(source: GameObject): AnimationImageSnapshot | null {
  if (!source.face_down) return visibleAnimationImageSnapshot(source);
  const tokenImageRef = faceDownMarkerRef(true, source.face_down_cause);
  return tokenImageRef && { objectId: source.id, cardName: "", faceIndex: 0, isToken: true, tokenImageRef, faceDownMarker: true };
}

/** The picture the new stack row shows. It is the source as it is once the costs are paid, which
 *  for a permanent that was a copy and has left is the card it really is (CR 400.7). */
function stackFace(post: GameState, entry: StackEntry): AnimationImageSnapshot {
  const source = post.objects[entry.source_id];
  const details = post.derived?.stack_entry_details?.[String(entry.id)];
  const { isToken, ...picture } = stackEntryPicture(source, details, stackEntrySourceName(entry, source, details));
  return { objectId: entry.source_id, isToken, ...picture };
}

function activationCopyDeparture(
  effect: StepEffect, context: ChoreographyContext, pre: GameState | null, post: GameState | null,
) {
  const { event } = effect;
  const pace = context.pace * (effect.activationCopyPacing ?? 0);
  if (event.type !== "AbilityActivated" || !(pace > 0) || context.snapshotSeq <= 0
    || context.reduceMotion || context.vfxQuality === "minimal" || skipsDrawMotion()) return;
  if (!post || stackPressureFromLength(Math.max(pre?.stack.length ?? 0, post.stack.length)) === "Instant") return;
  const activated = activatedPermanent(event, pre, post);
  if (!activated) return;
  const { source } = activated;
  // An open battlefield drawer covers the stack as well: a copy from it would land out of sight.
  if (drawerPermanentSurface(source.id)) return;
  const from = shownCardPose(permanentSurface(source.id) ?? battlefieldSummary(source.id));
  if (!from) return;
  return { ...activated, from, pace, event };
}

export function hasActivationCopy(
  effect: StepEffect, context: ChoreographyContext, pre: GameState | null, post: GameState | null,
): boolean {
  return activationCopyDeparture(effect, context, pre, post) !== undefined;
}

/** An activated permanent stays where it is and sends a copy of its picture to
 *  the ability's new place on the stack. */
export function presentActivationCopy(effect: StepEffect, context: ChoreographyContext): void {
  const pre = useGameStore.getState().gameState;
  const post = useAnimationStore.getState().animationNewState;
  if (!post) return;
  const departure = activationCopyDeparture(effect, context, pre, post);
  if (!departure) return;
  const { source, entry, from, pace, event } = departure;
  const entryId = entry.id;
  const face = boardFace(source);
  const back = objectBack(pre, source.id);
  const stillThere: BoardArcRequest["stillThere"] = (game) => game !== null
    && stackPressureFromLength(game.stack.length) !== "Instant" && game.stack.some(({ id }) => id === entryId);
  let mountBy: number | undefined;
  let holdBy: number | undefined;
  // How many frames in a row the place the copy aims at has held still. One is not
  // enough: a slide that has not painted its first step looks like a finished one.
  let aimed: CardPose | null = null;
  let stillFrames = 0;
  const releasePass = holdAutomaticPass();
  context.classic.spawnCastArc(face, "activation-copy", pace, {
    objectId: entryId, snapshotSeq: context.snapshotSeq, signal: context.presentationLifetime,
    from,
    aim: () => {
      const next = stackCardPose(entryId, { live: true });
      stillFrames = next && aimed && Math.hypot(next.x - aimed.x, next.y - aimed.y) <= 0.5 ? stillFrames + 1 : 0;
      aimed = next;
      return next;
    },
    waitForAim: () => performance.now() < (mountBy ??= performance.now() + ENTRY_MOUNT_MS),
    // One deadline, from the first time the landing is asked about, ends the hold and any fade with it.
    holdLanding: () => {
      holdBy ??= performance.now() + LANDING_HOLD_MS;
      return ((!!aimed && stillFrames < 2) || stackEntryPicturePending(entryId)) && performance.now() < holdBy;
    },
    landingOver: () => holdBy !== undefined && performance.now() >= holdBy,
    startBack: back, endBack: back, endFace: face && !source.face_down ? stackFace(post, entry) : face,
    // The board shows a token's full picture in both displays.
    imageSize: usePreferencesStore.getState().battlefieldCardDisplay === "art_crop" && !face?.isToken ? "art_crop" : "normal",
    // A face-up copy leaves as the board shows the permanent and lands as the stack entry shows it.
    // A face-down source's copy keeps the back or marker the board shows, not the entry's card.
    arrivalPicture: face && !source.face_down ? () => stackEntryShownPicture(entryId) : undefined,
    arrivalImageSize: "normal",
    accepts: (game, presentedEvents) => game === post && !!presentedEvents?.has(event) && stillThere(game),
    stillThere,
    onSettled: releasePass,
  });
}
