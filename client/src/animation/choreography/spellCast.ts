import {
  battlefieldSummary, boardFlightEndpoint, drawerPermanentSurface, handLandingLayer, handReturnAwaitingDrawer, onScreen, opponentHandRow, permanentSurface,
  sourceElement, viewportCardPose, type CardPose,
} from "../../components/animation/cardVfx/cardAnchors.ts";
import { boardFlightMode } from "../../components/animation/cardVfx/cardFlightSpecs.ts";
import { arrivalArtAim } from "../arrivalArt.ts";
import { findTurnTile } from "../cardTurn.ts";
import { presentZoneChanged } from "./zoneChanged.ts";
import { flashCardArrival, playCardLanding, rememberCardLanding } from "../cardLanding.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import { holdFlightVeil } from "../presenters/flightVeilHold.ts";
import { takeRelease } from "../releaseOrigin.ts";
import { drawnPendingCastHold, pendingCastHoldPose, stackCardPose, stackEntryHidden } from "../stackAnchor.ts";
import { type GameStore, useGameStore } from "../../stores/gameStore.ts";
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
  // Taken first, so a release origin is consumed even when no flight is shown; a cancelled cast has none.
  const released = effect.event.type === "SpellCastCancelled" ? null : takeRelease(objectId);
  const pileArrival = effect.pileArrival;
  const release = pileArrival ? null : released;
  const mode = boardFlightMode(route);
  if (!mode || !(spec.pace > 0)) return false;
  // No travel where motion is reduced or quality is minimal; an arriving permanent still gets a cue.
  const still = context.reduceMotion || skipsDrawMotion() || context.vfxQuality === "minimal";
  if (still && (mode !== "resolve-permanent" || effect.event.type !== "ZoneChanged")) return false;
  const state = useGameStore.getState();
  const event = effect.event;
  if (event.type !== "SpellCast" && event.type !== "StackPushed" && event.type !== "ZoneChanged"
    && event.type !== "SpellCastCancelled") return false;
  // CR 733.1: a cancelled cast leaves from the copy held in the stack slot (the
  // pending cast hold), else from the stack entry/tab pose, when the stack is shown.
  const cancelling = event.type === "SpellCastCancelled";
  const post = useAnimationStore.getState().animationNewState;
  const pending = event.type === "StackPushed";
  const incarnation = event.type === "ZoneChanged" ? event.data.record?.entered_incarnation
    : event.type === "SpellCast" ? event.data.cast_incarnation : undefined;
  const holdElement = route.to === "Stack" || cancelling
    ? document.querySelector<HTMLElement>(`[data-pending-cast-hold="${objectId}"]`) : null;
  const held = viewportCardPose(holdElement);
  // A held copy or stack entry hidden behind the incoming cast flight is not a
  // painted source copy: the return does not start from a surface the viewer
  // never saw. With no measured held copy, the stack entry supplies the pose.
  const cancellingSourceHidden = cancelling && (
    (holdElement !== null && drawnPendingCastHold(objectId) === null)
    || (held === null && stackEntryHidden(objectId))
  );
  const source = cancelling || pileArrival ? null : sourceElement(route, objectId);
  const measured = cancelling ? null : viewportCardPose(source);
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
  const point = !cancelling && !pileArrival && !measured && !held && !release && route.from !== "Stack"
    ? context.classic.snapshotRect(objectId) : undefined;
  const from = cancelling
    ? held ?? stackCardPose(objectId)
    : pileArrival?.from ?? held ?? release?.pose ?? (route.from === "Stack" ? stackCardPose(objectId) : measured)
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
    if (cancelling) return pendingCastObjectId(game) !== objectId && game?.objects[objectId]?.zone === route.to;
    const object = game?.objects[objectId];
    return object?.zone === route.to && (incarnation == null || (object.incarnation ?? 0) === incarnation);
  };
  const accepts: BoardArcRequest["accepts"] = (game, presentedEvents) =>
    game === post && !!presentedEvents?.has(event) && stillThere(game);
  const waitForAim = route.to === "Hand"
    ? () => placementAtLaunch().layer === "drawer" && handReturnAwaitingDrawer(route.ownerId, objectId)
    : undefined;
  const launch = (aim: () => CardPose | null, artAim?: BoardArcRequest["artAim"]): boolean => {
    if (!from || context.presentationLifetime?.aborted) {
      releaseVeil?.();
      return false;
    }
    let spawning = true;
    let declined = false;
    context.classic.spawnCastArc(startFace, mode, spec.pace, {
      objectId, ownerId: route.ownerId, snapshotSeq, signal: context.presentationLifetime, from, aim, startBack, endBack, endFace,
      flight: spec,
      artAim,
      timing: pileArrival ? { leaveAtMs: performance.now() + spec.delayMs } : context.boardTiming,
      launchPlacement: placementAtLaunch,
      ...(waitForAim && { waitForAim }),
      accepts,
      stillThere,
      onSettled: () => {
        // A host that refuses the flight (hidden tab, motion off, speed 0,
        // aborted snapshot) settles it synchronously inside spawnCastArc.
        if (spawning) declined = true;
        releaseVeil?.();
      },
    });
    spawning = false;
    return !declined;
  };
  if (mode === "resolve-permanent" && effect.event.type === "ZoneChanged") {
    // A still arrival paints only the committed card's ring. An advanced reply
    // may not carry this event in presentedEvents, so the post-event snapshot
    // and stamped incarnation authorize the ring; it never travels or shows a face.
    const acceptedAtCommit: BoardArcRequest["accepts"] = (game, presentedEvents) =>
      still ? game === post && stillThere(game) : accepts(game, presentedEvents);
    // New flies onto a joined pile's or folded row's own card tile; a summary
    // button or a drawer surface keeps Classic's burst.
    const newTravel = context.cardVfx.available && !still;
    // A claimed surface and an unclaimed representative must agree on where
    // Classic keeps its burst: a drawer copy, summary tile or folded/grouped row.
    const usesClassicFallback = (surface: HTMLElement): boolean => {
      const drawer = surface.closest('[data-battlefield-drawer], [role="dialog"]') !== null
        || drawerPermanentSurface(objectId) !== null;
      const folded = surface.closest('[data-pile-layout]:not([data-pile-layout="scroll"])') !== null;
      return newTravel
        ? drawer || surface.dataset.permanentCard === undefined
        : drawer || folded || surface.dataset.groupedIds?.trim().includes(" ") === true;
    };
    // The entrant's live inline surface after the commit: its own
    // incarnation-matched tile, else the inline pile card covering it. A
    // detached or regrouped old node never keeps the aim.
    const inlineArrivalSurface = (): HTMLElement | null => {
      const inline = incarnation == null ? null : findTurnTile({ id: objectId, incarnation });
      return inline && inline.offsetWidth > 0
        && inline.closest('[data-battlefield-drawer], [role="dialog"]') === null ? inline : null;
    };
    // A visible fallback surface: the inline card first, else the summary or
    // drawer stand-in that paints above the board's canvas layer.
    const visibleArrivalSurface = (): HTMLElement | null =>
      inlineArrivalSurface() ?? drawerPermanentSurface(objectId) ?? battlefieldSummary(objectId);
    // A live shared flight may aim only at an inline board destination under
    // the same admission policy as launch; a drawer copy or summary chrome is
    // never a canvas-flight destination.
    const liveArrivalSurface = (): HTMLElement | null => {
      const inline = inlineArrivalSurface();
      return inline && !usesClassicFallback(inline) ? inline : null;
    };
    let liveFallbackCued = false;
    const cueVisibleFallback = (): void => {
      if (liveFallbackCued) return;
      const surface = visibleArrivalSurface();
      if (!surface) return;
      liveFallbackCued = true;
      flashCardArrival(surface, spec.pace, snapshotSeq, context.presentationLifetime);
    };
    const arrive = (surface: HTMLElement, commit = useGameStore.getState()): boolean => {
      const pose = viewportCardPose(surface);
      const { gameState, presentedEvents } = commit;
      if (!pose || context.presentationLifetime?.aborted || !acceptedAtCommit(gameState, presentedEvents)) {
        releaseVeil?.();
        return false;
      }
      if (still) {
        // A still cue never travels, spawns particles or queues a reveal; it
        // paints only if the entrant is still at the authorised arrival.
        if (!stillThere(useGameStore.getState().gameState)) {
          releaseVeil?.();
          return false;
        }
        flashCardArrival(surface, spec.pace, snapshotSeq, context.presentationLifetime);
        return true;
      }
      if (spec.arrivalOnly || !from) {
        playCardLanding(surface, objectId, spec.pace, snapshotSeq, context.presentationLifetime);
        return true;
      }
      let alone = true;
      for (const other of presentedEvents ?? []) {
        if (((other.type === "ZoneChanged" && other.data.to === "Battlefield") || other.type === "TokenCreated")
          && other.data.object_id !== objectId) {
          alone = false;
          break;
        }
      }
      const sameFace = !startFace || (startFace.faceIndex === 0 && !startFace.faceDownMarker
        && startFace.cardName === endFace?.cardName && startFace.oracleId === endFace?.oracleId);
      // A joined pile or a sibling's tile is not this card's own slot: it does not borrow its art.
      const sharedSurface = pileArrival && (surface.dataset.permanentCard !== String(objectId)
        || surface.hasAttribute("data-grouped-ids"));
      const artAim = !sharedSurface && alone && endFace?.faceIndex === 0 && !endFace.faceDownMarker && sameFace
        ? arrivalArtAim(surface, gameState?.objects[objectId], pileArrival ? false : context.presentationLifetime) : undefined;
      // A shared launch resolves its destination every frame, so expansion or
      // regrouping cannot leave it aiming at a detached representative.
      return launch(
        sharedSurface
          ? () => {
              if (!stillThere(useGameStore.getState().gameState)) return null;
              const live = liveArrivalSurface();
              if (live) return viewportCardPose(live);
              cueVisibleFallback();
              return null;
            }
          : () => viewportCardPose(surface),
        artAim,
      );
    };
    const refused = pileArrival ? (commit = useGameStore.getState()) => {
      if (still) {
        const surface = visibleArrivalSurface();
        if (surface) arrive(surface, commit);
        return;
      }
      if (!context.presentationLifetime?.aborted && acceptedAtCommit(commit.gameState, commit.presentedEvents)
        && stillThere(useGameStore.getState().gameState)) presentZoneChanged(effect, context);
    } : undefined;
    // A grouped or folded card may never mount its own node: New still flies it
    // to the tile standing in for it, where Classic keeps its burst. If the
    // representative cannot take the flight (a later commit superseded the
    // captured one), fall through to the captured commit's validated Classic cue.
    const unclaimed = refused ? (commit: GameStore) => {
      const surface = permanentSurface(objectId);
      const represented = surface !== null
        && (surface.hasAttribute("data-grouped-ids")
          || surface.closest('[data-pile-layout]:not([data-pile-layout="scroll"])') !== null);
      if (!still && newTravel && surface && represented && viewportCardPose(surface)
        && !usesClassicFallback(surface) && arrive(surface)) return;
      refused(commit);
    } : undefined;
    const registered = rememberCardLanding(objectId, incarnation, state.gameSessionGeneration, snapshotSeq, (surface) => {
      if (still) {
        if (!arrive(surface)) {
          const live = visibleArrivalSurface();
          if (live && live !== surface) arrive(live);
        }
        return;
      }
      if (refused && usesClassicFallback(surface)) {
        refused();
        return;
      }
      arrive(surface);
    }, releaseVeil, unclaimed);
    if (!registered) releaseVeil?.();
    // The arrival flight starts only when the commit hands the surface over (or
    // drops at the 160 ms landing timeout): no flight is shown yet, so the
    // step must not reserve a fallback wait for it here.
    return false;
  }
  // A cancelled cast's return to the Command zone never flies: a compact
  // Command dock can close its popover after admission, and the live aim would
  // then fall back to the seat HUD. Skip it like main.
  if (!from || (cancelling && (!stackSurfaceShown() || cancellingSourceHidden || route.to === "Command"))) {
    releaseVeil?.();
    return false;
  }
  const started = route.to === "Stack"
    // A pending announcement aims at whichever copy is drawn: the held copy
    // when one exists, else the stack entry/tab (pendingCastHoldPose falls
    // back to stackCardPose when the stack UI cannot fit the held copy).
    ? launch(() => pending ? pendingCastHoldPose(objectId) : stackCardPose(objectId))
    : launch(() => boardFlightEndpoint(route, objectId, route.to === "Hand" ? placementAtLaunch().layer : undefined));
  return started && !still && stackSurfaceShown();
};
