import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import {
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { flushSync } from "react-dom";

// The Director owns the one step clock that advances animationStore's active
// step; the overlay only reports when it has presented a step.
import { director } from "../../animation/director.ts";
import { isDrawEffect } from "../../animation/cardDrawFlights.ts";
import { cancelPresentationTails, drawCancelled, trackFlight, trackLandedVeil } from "../../animation/presentationTail.ts";
import { clearCardLandings } from "../../animation/cardLanding.ts";
import { startArrivalArtWarmup } from "../../animation/arrivalArt.ts";
import { useEffectiveOffline } from "../../stores/connectivityStore.ts";
import { clearReleaseOrigins } from "../../animation/releaseOrigin.ts";
import { boardFlightTimingAtLaunch, stackSlideWaitMs } from "../../animation/boardMotion.ts";
import { holdFlightVeil } from "../../animation/presenters/flightVeilHold.ts";
import { usePreventionCues } from "../../animation/preventionCues.ts";
import { cancelTargetsIllegalHolds, clearTargetsIllegalCues, cutTargetsIllegalAnnouncements, targetsIllegalHoldFor, type TargetsIllegalHold } from "../../animation/targetsIllegalCues.ts";
import { presentEffect } from "../../animation/choreography/index.ts";
import { createClassicPresenter, nextDeathCloneId } from "../../animation/presenters/classic.ts";
import { createCardVfxPresenter } from "../../animation/presenters/cardVfx.ts";
import { cancelLaterReturnedQuietRemoval, cancelReturnedQuietRemoval, releaseQuietRemovalVeil, veilQuietRemoval } from "../../animation/presenters/quietRemovalVeil.ts";
import { skipsDrawMotion, subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import type {
  ActiveCastArc,
  CastArc,
  ActiveFloat,
  ActiveHandDraw,
  ActiveMeldForge,
  ActiveMillReveal,
  ActiveReveal,
  ActiveRippleReveal,
  ActiveShatter,
  ChoreographyContext,
  DeathClone,
  HandDrawRequest,
  PendingDeath,
  QuietRemoval,
  QuietRemovalRequest,
} from "../../animation/presenters/types.ts";
import { stepLandings } from "../../animation/stepLandings.ts";
import type { StepEffect } from "../../animation/types.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { getPerspectivePlayerId, getPlayerId } from "../../hooks/usePlayerId.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { clearLibraryRiffles, finishLibraryRiffle, useLibraryRiffleStore } from "../../stores/libraryRiffleStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { isLibraryCardRevealedToViewer } from "../../viewmodel/gameStateView.ts";
import { cancelCardSlams } from "./CardSlamAnimation.tsx";
import { CardRevealBurst } from "./CardRevealBurst.tsx";
import { BoardFlightStill, CastArcAnimation } from "./CastArcAnimation.tsx";
import { PendingCastHoldCard } from "./PendingCastHoldCard.tsx";
import { CommanderCastBurstLayer } from "./CommanderCastAffordance.tsx";
import { DamageVignette } from "./DamageVignette.tsx";
import { DeathShatter } from "./DeathShatter.tsx";
import { FloatingNumber } from "./FloatingNumber.tsx";
import { HandDrawAnimation } from "./HandDrawAnimation.tsx";
import { MeldForgeAnimation } from "./MeldForgeAnimation.tsx";
import { MillRevealAnimation } from "./MillRevealAnimation.tsx";
import { QuietRemovalAnimation } from "./QuietRemovalAnimation.tsx";
import { RegenerationRingLayer } from "./RegenerationRingLayer.tsx";
import { RippleRevealAnimation } from "./RippleRevealAnimation.tsx";
import { ParticleCanvas } from "./ParticleCanvas.tsx";
import type { ParticleCanvasHandle } from "./ParticleCanvas.tsx";
import { ResolvedAnimationImage } from "./ResolvedAnimationImage.tsx";
import { CardVfxLayer, type CardVfxLayerHandle, cardVfxSupported } from "./cardVfx/CardVfxLayer.tsx";

type DeathReadinessOutcome =
  | { type: "ready"; image: HTMLImageElement }
  | { type: "fallback" };

interface AnimationOverlayProps {
  containerRef: RefObject<HTMLDivElement | null>;
}

const NO_STEP_EFFECTS: readonly StepEffect[] = [];

function PendingDeathImage({
  pending,
  onSettled,
}: {
  pending: PendingDeath;
  onSettled: (id: number, generation: number, outcome: DeathReadinessOutcome) => void;
}) {
  const settledRef = useRef(false);
  const settle = useCallback((outcome: DeathReadinessOutcome) => {
    if (settledRef.current) return;
    settledRef.current = true;
    onSettled(pending.id, pending.generation, outcome);
  }, [onSettled, pending.generation, pending.id]);

  useEffect(() => {
    const deadline = setTimeout(
      () => settle({ type: "fallback" }),
      pending.readinessDeadlineMs,
    );
    return () => clearTimeout(deadline);
  }, [pending.readinessDeadlineMs, settle]);

  return (
    <div hidden aria-hidden="true">
      <ResolvedAnimationImage
        snapshot={pending.snapshot}
        size="art_crop"
        alt=""
        fallback={null}
        crossOrigin="anonymous"
        onReady={(image) => settle({ type: "ready", image })}
        onExhausted={() => settle({ type: "fallback" })}
      />
    </div>
  );
}

export function AnimationOverlay({ containerRef }: AnimationOverlayProps) {
  const activeStep = useAnimationStore((s) => s.activeStep);
  const activeGeneration = useAnimationStore((s) => s.activeGeneration);
  const getPosition = useAnimationStore((s) => s.getPosition);
  const particleRef = useRef<ParticleCanvasHandle>(null);
  const cardVfxRef = useRef<CardVfxLayerHandle>(null);
  const stepTimeoutsRef = useRef<ReturnType<typeof setTimeout>[]>([]);
  const presentationLifetimeRef = useRef<AbortController | null>(null);
  const [activeFloats, setActiveFloats] = useState<ActiveFloat[]>([]);
  const [activeDeathClones, setActiveDeathClones] = useState<DeathClone[]>([]);
  const [activeVignette, setActiveVignette] = useState<{
    damageAmount: number;
  } | null>(null);
  const [activeReveals, setActiveReveals] = useState<ActiveReveal[]>([]);
  const [activeShatters, setActiveShatters] = useState<ActiveShatter[]>([]);
  const [pendingDeaths, setPendingDeaths] = useState<PendingDeath[]>([]);
  const pendingDeathsRef = useRef<PendingDeath[]>([]);
  const [activeCastArcs, setActiveCastArcs] = useState<ActiveCastArc[]>([]);
  const flyingCastIds = useMemo(() => new Set(activeCastArcs.map((arc) => arc.board.objectId)), [activeCastArcs]);
  const boardCancels = useRef(new Set<() => void>());
  const commitLaunchRef = useRef({ key: "", at: 0 });
  const [activeHandDraws, setActiveHandDraws] = useState<ActiveHandDraw[]>([]);
  const nextDrawId = useRef(0);
  const drawsByObject = useRef(new Map<number, () => void>());
  const [activeQuietRemovals, setActiveQuietRemovals] = useState<QuietRemoval[]>([]);
  const nextQuietRemovalId = useRef(0);
  const [activeMillReveals, setActiveMillReveals] = useState<ActiveMillReveal[]>([]);
  const [activeRippleReveals, setActiveRippleReveals] = useState<ActiveRippleReveal[]>([]);
  const [activeMeldForges, setActiveMeldForges] = useState<ActiveMeldForge[]>([]);

  const vfxQuality = usePreferencesStore((s) => s.vfxQuality);
  // One clock, one pace: the Director's speed × stack pressure while its run
  // plays, else the speed preference. The overlay schedules no step timer.
  const speedMultiplier = usePresentationPace();
  const liveReducedMotion = useSyncExternalStore(subscribeDrawMotion, skipsDrawMotion, () => false);
  const reduceMotion = useReducedMotion();
  const instant = usePreferencesStore((s) => s.animationSpeedMultiplier <= 0);
  const motionEnabled = !reduceMotion && !liveReducedMotion && !instant;
  const artCropDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay === "art_crop");
  const offline = useEffectiveOffline();
  useEffect(() => {
    if (motionEnabled && artCropDisplay && vfxQuality !== "minimal" && !offline) return startArrivalArtWarmup();
  }, [motionEnabled, artCropDisplay, vfxQuality, offline]);
  const cardAnimationStyle = usePreferencesStore((s) => s.cardAnimationStyle);
  // Style Classic, tier minimal, reduced motion and no WebGL 2 mount no layer,
  // so every effect takes the Classic path and no three.js is loaded.
  const cardVfxMounted =
    cardAnimationStyle === "webgl" &&
    vfxQuality !== "minimal" &&
    motionEnabled &&
    cardVfxSupported();

  const scheduleStepTimeout = useCallback((callback: () => void, delay: number) => {
    const timeout = setTimeout(() => {
      stepTimeoutsRef.current = stepTimeoutsRef.current.filter((id) => id !== timeout);
      callback();
    }, delay);
    stepTimeoutsRef.current.push(timeout);
  }, []);

  const addPendingDeath = useCallback((pending: PendingDeath) => {
    if (useAnimationStore.getState().activeGeneration !== pending.generation) return;
    pendingDeathsRef.current = [...pendingDeathsRef.current, pending];
    setPendingDeaths(pendingDeathsRef.current);
  }, []);

  const settlePendingDeath = useCallback((
    id: number,
    generation: number,
    outcome: DeathReadinessOutcome,
  ) => {
    if (useAnimationStore.getState().activeGeneration !== generation) return;
    const pending = pendingDeathsRef.current.find(
      (record) => record.id === id && record.generation === generation,
    );
    if (!pending) return;

    const remaining = pendingDeathsRef.current.filter((record) => record !== pending);
    if (useAnimationStore.getState().activeGeneration !== generation) return;
    pendingDeathsRef.current = remaining;
    setPendingDeaths(remaining);

    if (useAnimationStore.getState().activeGeneration !== generation) return;
    if (outcome.type === "ready") {
      setActiveShatters((previous) => [
        ...previous,
        {
          id: nextDeathCloneId(),
          position: pending.position,
          image: outcome.image,
          timeScale: pending.timeScale,
        },
      ]);
    } else {
      setActiveDeathClones((previous) => [
        ...previous,
        {
          id: pending.id,
          position: pending.position,
          cardName: pending.snapshot.cardName,
        },
      ]);
    }
  }, []);

  useEffect(() => {
    if (useAnimationStore.getState().activeGeneration !== activeGeneration) return;
    const current = pendingDeathsRef.current.filter(
      (pending) => pending.generation === activeGeneration,
    );
    if (current.length === pendingDeathsRef.current.length) return;
    pendingDeathsRef.current = current;
    setPendingDeaths(current);
  }, [activeGeneration]);

  const spawnHandDraw = useCallback((draw: HandDrawRequest) => {
    if (drawCancelled(draw)) return;
    const id = ++nextDrawId.current;
    const release = useAnimationStore.getState().holdDrawVeil(draw.objectId);
    const complete = () => {
      if (drawsByObject.current.get(draw.objectId) !== complete) return;
      drawsByObject.current.delete(draw.objectId);
      draw.signal?.removeEventListener("abort", complete);
      release();
      finish();
      setActiveHandDraws((previous) => previous.filter((flight) => flight.id !== id));
    };
    const finish = trackFlight(draw.snapshotSeq, complete, true);
    drawsByObject.current.get(draw.objectId)?.();
    drawsByObject.current.set(draw.objectId, complete);
    draw.signal?.addEventListener("abort", complete, { once: true });
    setActiveHandDraws((previous) => [...previous, { ...draw, id, release, complete }]);
  }, []);

  const spawnBoardArc = useCallback((arc: CastArc) => {
    const { board } = arc;
    if (!motionEnabled || board.snapshotSeq <= 0 || document.hidden || board.signal?.aborted
      || skipsDrawMotion() || usePreferencesStore.getState().animationSpeedMultiplier <= 0) {
      board.onSettled?.();
      return;
    }
    const initial = useGameStore.getState();
    const lifetime = new AbortController();
    let launchedTiming = board.timing;
    let release: (() => void) | undefined;
    let cancelHoldWait: (() => void) | undefined;
    let waitingHold: TargetsIllegalHold | undefined;
    const subscriptions: Array<() => void> = [];
    let settled = false;
    const complete = () => {
      if (settled) return;
      settled = true;
      cancelHoldWait?.();
      cancelHoldWait = undefined;
      waitingHold = undefined;
      lifetime.abort();
      boardCancels.current.delete(complete);
      for (const unsubscribe of subscriptions) unsubscribe();
      board.signal?.removeEventListener("abort", complete);
      release?.();
      board.onSettled?.();
      finish();
      if (release) setActiveCastArcs((previous) => previous.filter((item) => item.id !== arc.id));
    };
    // Only a cancelled cast returning to the viewer's own hand yields to a
    // press on the card or a change of hand surface (fan/drawer).
    const returnsToOwnHand = board.flight?.returnsCancelledCast === true
      && board.flight.route.to === "Hand"
      && board.flight.route.ownerId === getPerspectivePlayerId()
      && !useMultiplayerStore.getState().isSpectator;
    const finish = trackFlight(board.snapshotSeq, complete, returnsToOwnHand);
    let fellBack = false;
    let launchedBoard: CastArc["board"] | undefined;
    const boardAtLaunch = (): CastArc["board"] => {
      if (launchedBoard) return launchedBoard;
      const placement = board.launchPlacement?.();
      launchedBoard = placement
        ? { ...board, layer: placement.layer, opponentRow: placement.opponentRow === true }
        : board;
      return launchedBoard;
    };
    const classic = () => {
      if (settled || fellBack) return;
      fellBack = true;
      setActiveCastArcs((previous) => [
        ...previous.filter((item) => item.id !== arc.id),
        { ...arc, board: { ...boardAtLaunch(), timing: launchedTiming }, complete, renderer: "classic" },
      ]);
    };
    const onCommit = (game: typeof initial) => {
      if (game.gameSessionGeneration !== initial.gameSessionGeneration || game.rewindCount !== initial.rewindCount
        || game.pendingUndoId !== initial.pendingUndoId) {
        complete();
      } else if (release) {
        // Travelling: later commits only end it once the card has moved on.
        if (!board.stillThere(game.gameState)) {
          const hold = waitingHold;
          complete();
          hold?.cancel();
        }
      } else if (game.lastCommittedSeq > board.snapshotSeq) {
        complete();
      } else if (game.lastCommittedSeq === board.snapshotSeq) {
        if (!board.accepts(game.gameState, game.presentedEvents)) {
          complete();
        } else {
          const commitKey = `${game.gameSessionGeneration}:${game.rewindCount}:${game.lastCommittedSeq}:${game.engineCommitEpoch}`;
          if (commitLaunchRef.current.key !== commitKey) {
            commitLaunchRef.current = { key: commitKey, at: performance.now() };
          }
          launchedTiming = boardFlightTimingAtLaunch(board.timing, commitLaunchRef.current.at);
          // The hand can finish its cancelled-cast return early; all other
          // surfaces remain hidden until the flight releases its veil.
          release = holdFlightVeil(board.objectId, returnsToOwnHand
            ? { kind: "cancelled-cast-return", complete }
            : "all");
          const launch = () => {
            const currentBoard = boardAtLaunch();
            const layer = cardVfxRef.current;
            if (!layer || !board.flight || (currentBoard.layer ?? "board") !== "board" || currentBoard.opponentRow) {
              classic();
              return;
            }
            setActiveCastArcs((previous) => [...previous, {
              ...arc, board: { ...currentBoard, timing: launchedTiming }, complete, renderer: "webgl",
            }]);
            layer.present({
              ...board.flight,
              board: {
                from: currentBoard.from, aim: currentBoard.aim, artAim: currentBoard.artAim, mode: arc.mode, timing: launchedTiming,
                signal: lifetime.signal, complete,
                onFirstFrame: () => {
                  flushSync(() => {
                    setActiveCastArcs((previous) => previous.map((item) => (
                      item.id === arc.id ? { ...item, painted: true } : item
                    )));
                  });
                },
              },
            }, classic);
          };
          const hold = targetsIllegalHoldFor(board.objectId);
          if (!hold) {
            launch();
            return;
          }
          waitingHold = hold;
          cancelHoldWait = hold.whenEnded((how) => {
            cancelHoldWait = undefined;
            waitingHold = undefined;
            if (how === "left") launch();
            else complete();
          });
        }
      }
    };
    boardCancels.current.add(complete);
    board.signal?.addEventListener("abort", complete, { once: true });
    subscriptions.push(useGameStore.subscribe(onCommit));
    onCommit(initial);
  }, [motionEnabled]);

  const spawnQuietRemoval = useCallback((request: QuietRemovalRequest) => {
    if (request.signal?.aborted || skipsDrawMotion() || !(request.timeScale > 0)
      || usePreferencesStore.getState().animationSpeedMultiplier <= 0) {
      request.onLanded();
      return;
    }
    const id = ++nextQuietRemovalId.current;
    let release: (() => void) | undefined;
    let cancelWait: (() => void) | undefined;
    let finishLandedVeil: (() => void) | undefined;
    let cancelReturnWait: (() => void) | undefined;
    let cancelLaterReturnWait: (() => void) | undefined;
    let retired = false;
    let landed = false;
    const retire = () => {
      if (retired) return;
      retired = true;
      request.signal?.removeEventListener("abort", cancel);
      release?.();
      finishLandedVeil?.();
      cancelReturnWait?.();
      cancelReturnWait = undefined;
      cancelLaterReturnWait?.();
      cancelLaterReturnWait = undefined;
    };
    const cancel = () => {
      cancelWait?.();
      retire();
      complete();
    };
    const finishTail = trackFlight(request.snapshotSeq, cancel);
    const complete = () => {
      if (landed) return;
      landed = true;
      setActiveQuietRemovals((previous) => previous.filter((box) => box.id !== id));
      if (retired || !release) retire();
      else {
        finishLandedVeil = trackLandedVeil(request.snapshotSeq, cancel);
        cancelWait = releaseQuietRemovalVeil(request.objectId, request.look, request.snapshotSeq, retire, request);
      }
      finishTail();
      request.onLanded();
    };
    const start = () => {
      if (retired || release) return;
      if (skipsDrawMotion() || usePreferencesStore.getState().animationSpeedMultiplier <= 0) {
        cancel();
        return;
      }
      release = veilQuietRemoval(request.objectId, request.departingSurface);
    };
    request.signal?.addEventListener("abort", cancel, { once: true });
    cancelReturnWait = cancelReturnedQuietRemoval(request.snapshotSeq, cancel, request);
    // A later board update can return the object to the zone it left while
    // the box is still playing. Release the hold and drop the box now.
    cancelLaterReturnWait = cancelLaterReturnedQuietRemoval(request.objectId, request.snapshotSeq, cancel, request);
    if (retired) {
      cancelReturnWait?.();
      cancelLaterReturnWait?.();
      cancelLaterReturnWait = undefined;
      return;
    }
    setActiveQuietRemovals((previous) => [...previous, { ...request, id, start, complete }]);
  }, []);

  const classicPresenter = useMemo(
    () =>
      createClassicPresenter({
        containerRef,
        particleRef,
        pace: speedMultiplier,
        vfxQuality,
        reduceMotion,
        getPosition,
        setFloats: setActiveFloats,
        setDeathClones: setActiveDeathClones,
        setReveals: setActiveReveals,
        spawnBoardArc,
        spawnHandDraw,
        spawnQuietRemoval,
        setMillReveals: setActiveMillReveals,
        setRippleReveals: setActiveRippleReveals,
        setMeldForges: setActiveMeldForges,
        setVignette: setActiveVignette,
        addPendingDeath,
        scheduleStepTimeout,
      }),
    [
      containerRef,
      speedMultiplier,
      vfxQuality,
      reduceMotion,
      getPosition,
      addPendingDeath,
      spawnBoardArc,
      spawnHandDraw,
      spawnQuietRemoval,
      scheduleStepTimeout,
    ],
  );

  const cardVfxPresenter = useMemo(
    () => createCardVfxPresenter(() => cardVfxRef.current),
    [],
  );

  const context = useMemo<ChoreographyContext>(
    () => ({
      stepEffects: activeStep?.effects ?? NO_STEP_EFFECTS,
      owningStepMs: (activeStep?.duration ?? 0) * speedMultiplier,
      snapshotSeq: activeStep?.snapshotSeq ?? 0,
      pace: speedMultiplier,
      vfxQuality,
      reduceMotion: reduceMotion || liveReducedMotion,
      classic: classicPresenter,
      cardVfx: cardVfxPresenter,
    }),
    [
      activeStep,
      speedMultiplier,
      vfxQuality,
      reduceMotion,
      liveReducedMotion,
      classicPresenter,
      cardVfxPresenter,
    ],
  );

  const latestPresentation = useRef({ context, classicPresenter });
  useLayoutEffect(() => {
    latestPresentation.current = { context, classicPresenter };
  }, [context, classicPresenter]);

  useLayoutEffect(() => {
    if (motionEnabled) return;
    // A hold must not come back to life if motion is turned on again.
    cancelTargetsIllegalHolds();
    cancelPresentationTails();
  }, [motionEnabled]);

  useLayoutEffect(() => {
    if (!motionEnabled) clearLibraryRiffles();
    return usePreferencesStore.subscribe((next, previous) => {
      if (next.pacingMultipliers.effects <= 0 && previous.pacingMultipliers.effects > 0) clearLibraryRiffles();
    });
  }, [motionEnabled]);

  // Explicit invalidation is independent of natural step promotion/drain. It
  // also ends every live swing, so none outlives a skipped, abandoned or
  // replaced presentation. A run that plays out leaves its swings to finish:
  // at fast combat pacing a beat ends before the card is home.
  useLayoutEffect(() => {
    const boardFlights = boardCancels.current;
    const cancel = () => {
      for (const finish of boardFlights) finish();
      const step = useAnimationStore.getState().activeStep;
      if (step) stepLandings(step.effects).cancel();
      presentationLifetimeRef.current?.abort();
      presentationLifetimeRef.current = null;
      clearTargetsIllegalCues();
      clearLibraryRiffles();
      usePreventionCues.getState().clear();
      cancelCardSlams();
      clearCardLandings();
      clearReleaseOrigins();
    };
    const unsubscribeAnimation = useAnimationStore.subscribe((next, previous) => {
      if (next.presentationCancellationGeneration !== previous.presentationCancellationGeneration
          || next.abandonedSnapshotSeq !== previous.abandonedSnapshotSeq) cancel();
    });
    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if ((next.pendingUndoId !== null && next.pendingUndoId !== previous.pendingUndoId)
          || next.rewindCount !== previous.rewindCount) cutTargetsIllegalAnnouncements();
      if (next.pendingUndoId !== previous.pendingUndoId
          || next.rewindCount !== previous.rewindCount
          || next.gameSessionGeneration !== previous.gameSessionGeneration) cancel();
      if (next.lastCommittedSeq <= previous.lastCommittedSeq) return;
      for (const [seat, riffle] of useLibraryRiffleStore.getState().bySeat) {
        const library = next.gameState?.players[seat]?.library;
        if (!library || library.length < 2 || isLibraryCardRevealedToViewer(next.gameState, library[0], getPlayerId())) {
          finishLibraryRiffle(seat, riffle.id);
        }
      }
    });
    return () => {
      unsubscribeAnimation();
      unsubscribeGame();
      cancel();
    };
  }, []);

  useEffect(() => director.attachPresenter(), []);

  // A batch made only of all-targets-illegal reports has no timed step, so it
  // is presented synchronously before its snapshot commits instead of waiting
  // for a step render and clock. The cue starts against the still-committed
  // board; StackDisplay's remembered previous commit keeps the held card when
  // the snapshot lands in the same turn.
  useEffect(() => director.attachImmediatePresenter((steps, snapshotSeq, pace) => {
    if (!presentationLifetimeRef.current || presentationLifetimeRef.current.signal.aborted) {
      presentationLifetimeRef.current = new AbortController();
    }
    const lifetime = presentationLifetimeRef.current;
    const base = latestPresentation.current.context;
    for (const step of steps) {
      const context: ChoreographyContext = {
        ...base,
        stepEffects: step.effects,
        owningStepMs: step.duration * pace,
        snapshotSeq,
        pace,
        presentationLifetime: lifetime.signal,
      };
      for (const effect of step.effects) presentEffect(effect, context);
    }
  }), []);

  // Present the active step's effects, then start the Director's clock for it.
  // The cleanup only drops this step's own sub-step timers (impacts, flashes)
  // so they cannot outlive it.
  useEffect(() => {
    if (!activeStep) return;
    const { context, classicPresenter } = latestPresentation.current;
    presentationLifetimeRef.current ??= new AbortController();
    const landings = stepLandings(activeStep.effects);
    const cancelLandings = () => landings.cancel();
    presentationLifetimeRef.current.signal.addEventListener("abort", cancelLandings, { once: true });

    let offered = 0;
    let flew = 0;
    // Only a skipped quiet removal, or a board flight whose wait is the shown
    // stack slide rather than a fixed step, changes the non-draw wait; every
    // other non-draw effect keeps main's duration regardless of what
    // presentEffect returned. A board flight waits for the stack slide the
    // Stack presenter reported showing (or, with no presenter mounted, for
    // the board flight the presenter actually showed). The per-category maxima
    // let the Director settle the step when either the quiet wave or the draw
    // ends first.
    const reportedBoardWaitMs = stackSlideWaitMs(activeStep);
    let waitMs = 0;
    let drawWaitMs = 0;
    let nonDrawWaitMs = 0;
    let plainMs = 0;
    let quietMs = 0;
    let quietShown = false;
    let skippedRemoval = false;
    let quietCues = 0;
    let endedQuietCues = 0;
    let quietWaitEnded = false;
    let presenting = true;
    const endQuietWaitIfDone = () => {
      if (presenting || quietWaitEnded || quietCues === 0 || endedQuietCues < quietCues) return;
      quietWaitEnded = true;
      director.quietCuesEnded(activeStep);
    };
    const capturedContext = {
      ...context,
      presentationLifetime: presentationLifetimeRef.current.signal,
      trackQuiet: (_effect: StepEffect) => {
        quietCues += 1;
        let ended = false;
        return () => {
          if (ended) return;
          ended = true;
          endedQuietCues += 1;
          endQuietWaitIfDone();
        };
      },
    };

    // Board flights subscribe to the commit before an all-targets-illegal hold
    // does, so a late commit takes the flight's own veil before the hold's
    // release can uncover the card. The report cue itself paints from the same
    // step render either way.
    const presentOrder = activeStep.effects.some((effect) => effect.event.type === "StackResolved")
      ? [
          ...activeStep.effects.filter((effect) => effect.event.type !== "StackResolved"),
          ...activeStep.effects.filter((effect) => effect.event.type === "StackResolved"),
        ]
      : activeStep.effects;
    for (const effect of presentOrder) {
      const shown = presentEffect(effect, capturedContext);
      if (isDrawEffect(effect)) {
        offered++;
        if (shown) {
          flew++;
          waitMs = Math.max(waitMs, effect.duration);
          drawWaitMs = Math.max(drawWaitMs, effect.duration);
        }
      } else if (effect.boardFlightPacing !== undefined) {
        // The wait is the stack slide the presenter showed, not a fixed step.
        skippedRemoval = true;
        const wait = reportedBoardWaitMs ?? (shown ? effect.duration : 0);
        waitMs = Math.max(waitMs, wait);
        nonDrawWaitMs = Math.max(nonDrawWaitMs, wait);
        plainMs = Math.max(plainMs, wait);
      } else if (effect.quietRemoval == null) {
        waitMs = Math.max(waitMs, effect.duration);
        nonDrawWaitMs = Math.max(nonDrawWaitMs, effect.duration);
        plainMs = Math.max(plainMs, effect.duration);
      } else if (shown) {
        waitMs = Math.max(waitMs, effect.duration);
        nonDrawWaitMs = Math.max(nonDrawWaitMs, effect.duration);
        quietMs = Math.max(quietMs, effect.duration);
        quietShown = true;
      } else skippedRemoval = true;
    }
    director.presented(activeStep, {
      ...(offered === 0 ? {} : { drawsFlew: flew > 0, drawWaitMs: waitMs }),
      // Main's step length stands unless a quiet removal was skipped or a board flight's wait is the shown stack slide.
      ...(skippedRemoval ? { nonDrawWaitMs } : {}),
      // Let the Director recompute the wait as the quiet wave and/or draw end.
      ...(quietShown ? { cues: { plainMs, quietMs, drawMs: drawWaitMs } } : {}),
    });
    presenting = false;
    endQuietWaitIfDone();

    return () => {
      presentationLifetimeRef.current?.signal.removeEventListener("abort", cancelLandings);
      landings.cancel();
      for (const stepTimeout of stepTimeoutsRef.current) clearTimeout(stepTimeout);
      stepTimeoutsRef.current = [];
      classicPresenter.clearVignette();
    };
  }, [activeStep]);

  const handleFloatComplete = useCallback((id: number) => {
    setActiveFloats((prev) => prev.filter((f) => f.id !== id));
  }, []);

  const handleDeathCloneComplete = useCallback((id: number) => {
    setActiveDeathClones((prev) => prev.filter((c) => c.id !== id));
  }, []);

  const handleRevealComplete = useCallback((id: number) => {
    setActiveReveals((prev) => prev.filter((r) => r.id !== id));
  }, []);

  const handleShatterComplete = useCallback((id: number) => {
    setActiveShatters((prev) => prev.filter((s) => s.id !== id));
  }, []);

  const handleMillRevealComplete = useCallback((id: number) => {
    setActiveMillReveals((prev) => prev.filter((m) => m.id !== id));
  }, []);

  const handleRippleRevealComplete = useCallback((id: number) => {
    setActiveRippleReveals((prev) => prev.filter((m) => m.id !== id));
  }, []);

  const handleMeldForgeComplete = useCallback((id: number) => {
    setActiveMeldForges((prev) => prev.filter((m) => m.id !== id));
  }, []);

  return (
    <>
      <PendingCastHoldCard motionEnabled={motionEnabled} flyingIds={flyingCastIds} />
      <CommanderCastBurstLayer />
      {/* Death clones overlay (z-45) */}
      <div
        style={{
          position: "fixed",
          inset: 0,
          pointerEvents: "none",
          zIndex: 45,
        }}
      >
        <AnimatePresence>
          {activeDeathClones.map((clone) => (
            <motion.div
              key={`death-${clone.id}`}
              initial={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.8 }}
              animate={{ opacity: 1, scale: 1 }}
              transition={{ duration: 0.4 * speedMultiplier }}
              onAnimationComplete={() => {
                // Remove after exit animation duration
                setTimeout(
                  () => handleDeathCloneComplete(clone.id),
                  400 * speedMultiplier,
                );
              }}
              style={{
                position: "absolute",
                left: clone.position.x,
                top: clone.position.y,
                width: clone.position.width,
                height: clone.position.height,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                fontSize: "0.75rem",
                color: "white",
                backgroundColor: "rgba(0,0,0,0.6)",
                borderRadius: "0.375rem",
                border: "1px solid rgba(239,68,68,0.4)",
              }}
            >
              {clone.cardName}
            </motion.div>
          ))}
        </AnimatePresence>
      </div>

      {/* Hidden, bounded image readiness for creature shatter effects. */}
      {pendingDeaths.map((pending) => (
        <PendingDeathImage
          key={`pending-death-${pending.id}`}
          pending={pending}
          onSettled={settlePendingDeath}
        />
      ))}

      {/* Death shatter effects (z-46) */}
      {activeShatters.map((shatter) => (
        <DeathShatter
          key={`shatter-${shatter.id}`}
          position={shatter.position}
          image={shatter.image}
          timeScale={shatter.timeScale}
          onComplete={() => handleShatterComplete(shatter.id)}
        />
      ))}

      {/* Cast arc animations (z-45) */}
      {activeCastArcs.filter((arc) => arc.renderer === "classic").map((arc) => (
        <CastArcAnimation
          key={`arc-${arc.id}`}
          snapshot={arc.snapshot}
          mode={arc.mode}
          board={arc.board}
          timeScale={arc.timeScale}
          onComplete={arc.complete}
        />
      ))}
      {/* A card standing at its start pose until the WebGL flight paints. */}
      {activeCastArcs.filter((arc) => arc.renderer === "webgl" && !arc.painted).map((arc) => (
        <BoardFlightStill key={`still-${arc.id}`} board={arc.board} snapshot={arc.snapshot} mode={arc.mode} />
      ))}

      {activeHandDraws.map((draw) => <HandDrawAnimation key={draw.id} draw={draw} />)}
      {activeQuietRemovals.map((box) => <QuietRemovalAnimation key={box.id} box={box} />)}

      {/* Card flights (z-45), the New style's shared WebGL overlay */}
      {cardVfxMounted && <CardVfxLayer ref={cardVfxRef} tier={vfxQuality} />}

      {/* Mill reveal animations (z-45) */}
      {activeMillReveals.map((mill) => (
        <MillRevealAnimation
          key={`mill-${mill.id}`}
          cards={mill.cards}
          timing={mill.timing}
          timeScale={mill.timeScale}
          from={mill.from}
          to={mill.to}
          onComplete={() => handleMillRevealComplete(mill.id)}
        />
      ))}

      {/* Ripple reveal animations (z-46) */}
      {activeRippleReveals.map((ripple) => (
        <RippleRevealAnimation
          key={`ripple-${ripple.id}`}
          cards={ripple.cards}
          from={ripple.from}
          frame={ripple.frame}
          timeScale={ripple.timeScale}
          onComplete={() => handleRippleRevealComplete(ripple.id)}
        />
      ))}

      {/* Meld forge-and-flip animations (z-50, beneath the particle sparks) */}
      {activeMeldForges.map((forge) => (
        <MeldForgeAnimation
          key={`meld-${forge.id}`}
          center={forge.center}
          cardSize={forge.cardSize}
          source={forge.source}
          partner={forge.partner}
          result={forge.result}
          durationMs={forge.durationMs}
          survivorId={forge.survivorId}
          partnerId={forge.partnerId}
          snapshotSeq={forge.snapshotSeq}
          signal={forge.signal}
          survivorIncarnation={forge.survivorIncarnation}
          tileFace={forge.tileFace}
          tileRequest={forge.tileRequest}
          tileSize={forge.tileSize}
          cues={forge.cues}
          onComplete={() => handleMeldForgeComplete(forge.id)}
        />
      ))}

      {/* Damage vignette (z-45) */}
      <DamageVignette
        active={activeVignette != null}
        damageAmount={activeVignette?.damageAmount ?? 0}
        speedMultiplier={speedMultiplier}
      />

      {/* Regeneration rings and chips (z-56, above the hit flash) */}
      <RegenerationRingLayer reduceMotion={reduceMotion || liveReducedMotion} />

      {/* Card reveals */}
      <AnimatePresence>
        {activeReveals.map((reveal) => (
          <CardRevealBurst
            key={`reveal-${reveal.id}`}
            position={reveal.position}
            colors={reveal.colors}
            speedMultiplier={speedMultiplier}
            onComplete={() => handleRevealComplete(reveal.id)}
          />
        ))}
      </AnimatePresence>

      {/* Particles (z-55) */}
      <ParticleCanvas ref={particleRef} />

      {/* Floating numbers (z-60) */}
      <AnimatePresence>
        {activeFloats.map((f) => (
          <FloatingNumber
            key={f.id}
            value={f.value}
            position={f.position}
            color={f.color}
            onComplete={() => handleFloatComplete(f.id)}
            speedMultiplier={speedMultiplier}
          />
        ))}
      </AnimatePresence>
    </>
  );
}
