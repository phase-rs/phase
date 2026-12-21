import {
  boardFlightEndpoint, handLandingLayer, handReturnAwaitingDrawer, onScreen, opponentHandRow, sourceElement,
  viewportCardPose, type CardPose,
} from "../../components/animation/cardVfx/cardAnchors.ts";
import { boardFlightMode } from "../../components/animation/cardVfx/cardFlightSpecs.ts";
import { flashCardArrival, playCardLanding, rememberCardLanding } from "../cardLanding.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import { holdFlightVeil } from "../presenters/flightVeilHold.ts";
import { takeRelease } from "../releaseOrigin.ts";
import { pendingCastHoldPose, stackCardPose } from "../stackAnchor.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { pendingCastObjectId } from "../../viewmodel/pendingCast.ts";
import type { BoardArcRequest, BoardLaunchPlacement, Choreography } from "../presenters/types.ts";

/** Whether the stack surface a cast, stack exit or landing travels to/from is
 *  on screen and expanded. A collapsed tab or a hidden panel shows no stack slide. */
function stackSurfaceShown(): boolean {
  if (document.querySelector('[data-testid="stack-collapsed-tab"]')) return false;
  const panel = document.querySelector<HTMLElement>('[data-testid="stack-panel"]');
  if (panel && onScreen(panel)) return true;
  return Array.from(document.querySelectorAll<HTMLElement>("[data-stack-entry]")).some(onScreen);
}

/** Capture a source once; the commit owner passes the same poses to either renderer.
 *  Answers whether a flight or arrival cue was actually presented. */
export const presentBoardFlight = (
  effect: Parameters<Choreography>[0],
  context: Parameters<Choreography>[1],
): boolean => {
  const spec = context.boardFlight;
  if (!spec) return false;
  const { route, objectId, snapshotSeq, startFace, endFace, startBack, endBack } = spec;
  const release = takeRelease(objectId);
  const mode = boardFlightMode(route);
  if (!mode || !(spec.pace > 0)) return false;
  // No travel where motion is reduced or quality is minimal; an arriving permanent still gets a cue.
  const still = context.reduceMotion || skipsDrawMotion() || context.vfxQuality === "minimal";
  if (still && (mode !== "resolve-permanent" || effect.event.type !== "ZoneChanged")) return false;
  const state = useGameStore.getState();
  const event = effect.event;
  if (event.type !== "SpellCast" && event.type !== "StackPushed" && event.type !== "ZoneChanged") return false;
  const post = useAnimationStore.getState().animationNewState;
  const pending = event.type === "StackPushed";
  const incarnation = event.type === "ZoneChanged" ? event.data.record?.entered_incarnation
    : event.type === "SpellCast" ? event.data.cast_incarnation : undefined;
  const held = route.to === "Stack"
    ? viewportCardPose(document.querySelector<HTMLElement>(`[data-pending-cast-hold="${objectId}"]`)) : null;
  const source = sourceElement(route, objectId);
  const measured = viewportCardPose(source);
  // A cast that starts in the drawer keeps its layer: the source card is gone
  // by the commit that launches the flight. A return instead resolves its
  // landing layer at launch, from where it will land.
  const castFromDrawer = release?.layer === "drawer"
    || source?.closest("[data-drawer-card], [data-draw-drawer-hand]") != null;
  let placement: BoardLaunchPlacement | undefined;
  const placementAtLaunch = () => {
    if (placement) return placement;
    const layer = route.to === "Hand"
      ? handLandingLayer(route.ownerId, "return")
      : castFromDrawer ? "drawer" : "board";
    const opponentRow = route.to === "Hand" && layer === "board" && opponentHandRow(route.ownerId);
    placement = { layer, ...(opponentRow && { opponentRow: true }) };
    return placement;
  };
  const point = !measured && !held && !release && route.from !== "Stack" ? context.classic.snapshotRect(objectId) : undefined;
  const from = held ?? release?.pose ?? (route.from === "Stack" ? stackCardPose(objectId) : measured)
    ?? (point ? { x: point.left + point.width / 2, y: point.top + point.height / 2, w: point.width, h: point.height, angleDeg: 0 } : null);
  // The flight owns the release pose from here until it settles: veil the
  // object at once, before its zone commit starts the hand card's exit fade,
  // and keep it veiled until the flight lands.
  // No travel (reduced motion, minimal quality, arrival-only) keeps no hold.
  let releaseVeil: (() => void) | undefined;
  if (release && from && !still && !spec.arrivalOnly) {
    const dropVeil = holdFlightVeil(objectId);
    let dropped = false;
    releaseVeil = () => {
      if (dropped) return;
      dropped = true;
      dropVeil();
    };
  }
  const stillThere: BoardArcRequest["stillThere"] = (game) => {
    if (pending) return pendingCastObjectId(game) === objectId;
    const object = game?.objects[objectId];
    return object?.zone === route.to && (incarnation == null || (object.incarnation ?? 0) === incarnation);
  };
  const accepts: BoardArcRequest["accepts"] = (game, presentedEvents) =>
    game === post && !!presentedEvents?.has(event) && stillThere(game);
  const waitForAim = route.to === "Hand"
    ? () => placementAtLaunch().layer === "drawer" && handReturnAwaitingDrawer(route.ownerId, objectId)
    : undefined;
  const launch = (aim: () => CardPose | null) => {
    if (!from || context.presentationLifetime?.aborted) {
      releaseVeil?.();
      return;
    }
    context.classic.spawnCastArc(startFace, mode, spec.pace, {
      objectId, ownerId: route.ownerId, snapshotSeq, signal: context.presentationLifetime, from, aim, startBack, endBack, endFace,
      flight: spec,
      timing: context.boardTiming,
      launchPlacement: placementAtLaunch,
      ...(waitForAim && { waitForAim }),
      accepts,
      stillThere,
      onSettled: releaseVeil,
    });
  };
  if (mode === "resolve-permanent" && effect.event.type === "ZoneChanged") {
    const registered = rememberCardLanding(objectId, effect.event.data.record?.entered_incarnation, state.gameSessionGeneration, snapshotSeq, (surface) => {
      const pose = viewportCardPose(surface);
      const { gameState, presentedEvents } = useGameStore.getState();
      if (!pose || context.presentationLifetime?.aborted || !accepts(gameState, presentedEvents)) {
        releaseVeil?.();
        return;
      }
      if (still) flashCardArrival(surface, spec.pace, snapshotSeq, context.presentationLifetime);
      else if (spec.arrivalOnly || !from) playCardLanding(surface, spec.pace, snapshotSeq, context.presentationLifetime);
      else launch(() => viewportCardPose(surface));
    }, releaseVeil);
    if (!registered) releaseVeil?.();
    return registered && !still && stackSurfaceShown();
  }
  if (!from) {
    releaseVeil?.();
    return false;
  }
  if (route.to === "Stack") {
    // A pending announcement aims at whichever copy is drawn: the held copy
    // when one exists, else the stack entry/tab (pendingCastHoldPose falls
    // back to stackCardPose when the stack UI cannot fit the held copy).
    launch(() => pending ? pendingCastHoldPose(objectId) : stackCardPose(objectId));
  } else {
    launch(() => boardFlightEndpoint(route, objectId, route.to === "Hand" ? placementAtLaunch().layer : undefined));
  }
  return !still && stackSurfaceShown();
};
