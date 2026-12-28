import {
  arrivalSummarySurface, boardFlightEndpoint, drawerPermanentSurface, handLandingLayer, handReturnAwaitingDrawer, onScreen, opponentHandRow,
  showsThroughScrollport, sourceElement, viewportCardPose, type CardPose,
} from "../../components/animation/cardVfx/cardAnchors.ts";
import { boardFlightMode } from "../../components/animation/cardVfx/cardFlightSpecs.ts";
import { arrivalArtAim } from "../arrivalArt.ts";
import { findTurnTile } from "../cardTurn.ts";
import { presentZoneChanged } from "./zoneChanged.ts";
import { flashCardArrival, playCardLanding, rememberCardLanding } from "../cardLanding.ts";
import { skipsDrawMotion } from "../cardFlightTiming.ts";
import { holdFlightVeil } from "../presenters/flightVeilHold.ts";
import { takeRelease } from "../releaseOrigin.ts";
import { getPerspectivePlayerId, getPlayerId } from "../../hooks/usePlayerId.ts";
import { drawnPendingCastHold, pendingCastHoldPose, stackCardPose, stackEntryHidden } from "../stackAnchor.ts";
import { type GameStore, useGameStore } from "../../stores/gameStore.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { pendingCastObjectId } from "../../viewmodel/pendingCast.ts";
import type { BoardArcRequest, BoardLaunchPlacement, Choreography } from "../presenters/types.ts";

type BoardArcAdmission = Pick<BoardArcRequest, "snapshotSeq" | "accepts" | "stillThere">;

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
  // CR 734.1: a cancelled cast leaves from the copy held in the stack slot (the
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
  const arrived = post?.objects[objectId];
  const newTravel = context.cardVfx.available && !still;
  const movingPileArrival = !still && pileArrival !== undefined;
  const viewer = movingPileArrival ? getPlayerId() : undefined;
  const perspective = movingPileArrival ? getPerspectivePlayerId() : undefined;
  // One validity guard for moving pile flights: a later
  // same-incarnation commit that withdraws the face or visibility cancels it.
  const sameArrival: BoardArcRequest["stillThere"] = (game) => {
    const object = game?.objects[objectId];
    return !!arrived && !!object && stillThere(game) && getPlayerId() === viewer && getPerspectivePlayerId() === perspective
      && object.controller === arrived.controller && object.display_visible_to_viewer === arrived.display_visible_to_viewer
      && object.face_down === arrived.face_down && object.flipped === arrived.flipped && object.transformed === arrived.transformed
      && object.name === arrived.name && object.printed_ref?.oracle_id === arrived.printed_ref?.oracle_id
      && object.printed_ref?.face_name === arrived.printed_ref?.face_name;
  };
  const arrivalGuard: BoardArcRequest["stillThere"] = movingPileArrival ? sameArrival : stillThere;
  const accepts: BoardArcRequest["accepts"] = (game, presentedEvents) =>
    game === post && !!presentedEvents?.has(event) && arrivalGuard(game);
  const waitForAim = route.to === "Hand"
    ? () => placementAtLaunch().layer === "drawer" && handReturnAwaitingDrawer(route.ownerId, objectId)
    : undefined;
  const launch = (aim: () => CardPose | null, artAim?: BoardArcRequest["artAim"], admission?: BoardArcAdmission): boolean => {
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
      stillThere: arrivalGuard,
      ...admission,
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
    // A still arrival paints only the committed card's ring. Only an explicitly
    // advanced still pile arrival may omit its presented receipt; every other
    // landing requires the original event (and stamped incarnation) to authorize
    // the ring; it never travels or shows a face.
    const advancedArrival = pileArrival?.delivery === "advanced";
    const acceptedAtCommit: BoardArcRequest["accepts"] = (game, presentedEvents) =>
      still && advancedArrival ? game === post && arrivalGuard(game) : accepts(game, presentedEvents);
    // New flies onto a joined pile's or folded row's own card tile; a summary
    // button or a drawer surface keeps Classic's burst.
    const drawerSelector = '[data-battlefield-drawer], [role="dialog"]';
    const isFoldedSurface = (surface: HTMLElement) =>
      surface.closest('[data-pile-layout]:not([data-pile-layout="scroll"])') !== null;
    const id = String(objectId);
    const hasOwnArtSurface = (surface: HTMLElement) =>
      surface.dataset.permanentCard === id && !surface.hasAttribute("data-grouped-ids");
    const usesClassicFallback = (surface: HTMLElement): boolean => {
      if (surface.closest(drawerSelector)) return true;
      return newTravel
        ? surface.dataset.permanentCard === undefined
        : isFoldedSurface(surface) || surface.dataset.groupedIds?.trim().includes(" ") === true;
    };
    // The entrant's live inline surface after the commit: its own
    // incarnation-matched tile, else the inline pile card covering it. A
    // detached or regrouped old node never keeps the aim.
    const inlineArrivalSurface = (): HTMLElement | null => {
      const inline = incarnation == null ? null : findTurnTile({ id: objectId, incarnation });
      return inline && inline.offsetWidth > 0 && !inline.closest(drawerSelector) ? inline : null;
    };
    // The drawer portal covers its inline copy without unmounting it. A drawer
    // copy wholly clipped by its scrollport is not an eligible cue surface and
    // must not fall back to the inline copy behind the portal.
    const visibleArrivalSurface = (): HTMLElement | null => {
      const drawer = drawerPermanentSurface(objectId);
      if (drawer) return showsThroughScrollport(drawer) ? drawer : null;
      return inlineArrivalSurface() ?? arrivalSummarySurface(objectId);
    };
    const arrive = (surface: HTMLElement, commit = useGameStore.getState(), admission?: BoardArcAdmission): boolean => {
      const pose = surface.closest(drawerSelector) && !showsThroughScrollport(surface) ? null : viewportCardPose(surface);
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
      // A New pile arrival whose visible destination drawer is already open
      // keeps the approved short effect: one ring on that drawer copy, never
      // a flight or an obscured board burst. Authorization and occurrence are
      // the commit's and the live arrival guard's, never inferred from the DOM.
      if (pileArrival && newTravel && surface.closest(drawerSelector)) {
        if (!(admission?.stillThere ?? arrivalGuard)(useGameStore.getState().gameState)) {
          releaseVeil?.();
          return false;
        }
        releaseVeil?.();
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
      // A joined pile or a sibling's tile does not lend the entrant its art.
      const sharedSurface = pileArrival && !hasOwnArtSurface(surface);
      const artAim = !sharedSurface && alone && endFace?.faceIndex === 0 && !endFace.faceDownMarker && sameFace
        ? arrivalArtAim(surface, gameState?.objects[objectId],
          pileArrival ? { kind: "resident-only" } : { kind: "warm", signal: context.presentationLifetime }) : undefined;
      if (!pileArrival || (!newTravel && !sharedSurface && !isFoldedSurface(surface))) {
        return launch(() => viewportCardPose(surface), artAim);
      }
      // Any New pile destination can be replaced by a summary, a drawer copy,
      // or another inline tile, including an initially ungrouped card.
      let artStillAimed = artAim !== undefined;
      let cued = false;
      return launch(() => {
        if (context.presentationLifetime?.aborted || !(admission?.stillThere ?? arrivalGuard)(useGameStore.getState().gameState)) {
          artStillAimed = false;
          return null;
        }
        const live = visibleArrivalSurface();
        const fallback = live !== null && usesClassicFallback(live);
        const pose = fallback ? null : viewportCardPose(live);
        // The close is tied to the original art tile. Do not restart it after
        // re-aiming, even if the original tile is still attached.
        artStillAimed &&= pose !== null && live === surface && hasOwnArtSurface(surface);
        if (fallback && !cued && showsThroughScrollport(live)) {
          cued = true;
          flashCardArrival(live, spec.pace, snapshotSeq, context.presentationLifetime);
        }
        // No board pose: the renderer settles and the overlay drops its veil.
        return pose;
      }, artAim && ((front) => artStillAimed ? artAim(front) : null), admission);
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
    // A covered card may never mount its own node. The original commit receipt
    // still authorizes its event; a newer committed board can only admit and aim
    // the flight if it still shows that occurrence to the same viewer.
    const unclaimed = refused ? (commit: GameStore) => {
      if (newTravel) {
        const current = useGameStore.getState();
        let admission: BoardArcAdmission | undefined;
        if (current.lastCommittedSeq > snapshotSeq) {
          if (current.gameSessionGeneration !== state.gameSessionGeneration || current.rewindCount !== state.rewindCount
            || current.pendingUndoId !== null || !sameArrival(current.gameState)) return;
          admission = {
            snapshotSeq: current.lastCommittedSeq,
            accepts: (game, events) => game === current.gameState && events === current.presentedEvents && sameArrival(game),
            stillThere: sameArrival,
          };
        }
        const surface = visibleArrivalSurface();
        if (surface && newTravel && surface.closest(drawerSelector)) {
          arrive(surface, commit, admission);
          return;
        }
        if (surface && !usesClassicFallback(surface)
          && (admission || surface.hasAttribute("data-grouped-ids") || isFoldedSurface(surface))
          && arrive(surface, commit, admission)) return;
        const drawer = drawerPermanentSurface(objectId);
        if (drawer && !showsThroughScrollport(drawer)) return;
      }
      refused(commit);
    } : undefined;
    const registered = rememberCardLanding(objectId, incarnation, state.gameSessionGeneration, snapshotSeq, (surface) => {
      const destination = pileArrival ? drawerPermanentSurface(objectId) ?? surface : surface;
      if (still) {
        if (!arrive(destination)) {
          const live = visibleArrivalSurface();
          if (live && live !== destination) arrive(live);
        }
        return;
      }
      if (refused && newTravel && destination.closest(drawerSelector)) {
        arrive(destination);
        return;
      }
      if (refused && usesClassicFallback(destination)) {
        // A New pile flight does not fall back to a concealed inline/Classic
        // burst when the drawer's own copy is clipped out of its scrollport.
        if (!newTravel || showsThroughScrollport(destination)) refused();
        return;
      }
      arrive(destination);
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
