import { useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import {
  boardFlightFrame, boardFlightMs, boardFlightWashAmount, BOARD_LAND_PRESS_MS,
  type BoardFlightFrame, type BoardFlightMode,
} from "../../animation/boardMotion.ts";
import { sameCardPicture } from "../../animation/growEligibility.ts";
import { reportGrowFallback, type GrowBlocker, type GrowFallbackReason, type GrowReadiness } from "../../animation/growDeparture.ts";
import { growWaitEndMs } from "../../animation/growMotion.ts";
import type { BoardArcRequest } from "../../animation/presenters/types.ts";
import { landingSpecFor } from "../../animation/landingSpec.ts";
import type { BackPresentation } from "../../services/sleeves.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { GAME_Z } from "../../constants/ui.ts";
import type { BoardFlightLayer } from "../../animation/boardMotion.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import type { CardPose } from "./cardVfx/cardAnchors.ts";
import { createGrowTile, type GrowTile } from "./cardVfx/growTile.ts";
import { scheduleFlightFrame } from "./flightFrame.ts";
import { setFlightStyle } from "./flightStyle.ts";
import { opponentRowStripProgress, useOpponentRowFlight } from "./opponentRowFlight.ts";

import {
  ResolvedAnimationImage,
  type AnimationImageSnapshot,
} from "./ResolvedAnimationImage.tsx";

interface CastArcAnimationProps {
  snapshot: AnimationImageSnapshot | null;
  mode: BoardFlightMode;
  board: BoardArcRequest;
  /** Compresses the flight with its step when presentation runs faster than 1. */
  timeScale?: number;
  onComplete: () => void;
}

function CardTileFallback({ cardName }: { cardName: string | null }) {
  return (
    <div
      style={{
        width: "100%",
        height: "100%",
        backgroundColor: "rgba(0,0,0,0.7)",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        color: "white",
        fontSize: "0.6rem",
        textAlign: "center",
        padding: 4,
      }}
    >
      {cardName}
    </div>
  );
}

const fill = { width: "100%", height: "100%", objectFit: "cover" } as const;
const BOARD_FLIGHT_RADIUS = 8;

function boardFlightZIndex(layer: BoardFlightLayer | undefined): number {
  if (layer === "drawer") return GAME_Z.mobileHandDrawer + 1;
  if (layer === "review") return GAME_Z.modal + 1;
  return 46;
}

export function CastCardImage({ snapshot, sleeve }: { snapshot: AnimationImageSnapshot | null; sleeve?: BackPresentation }) {
  if (!snapshot) return <CardBackFallback sleeve={sleeve} style={fill} />;
  return (
    <ResolvedAnimationImage
      snapshot={snapshot}
      size="normal"
      alt={snapshot.cardName}
      fallback={<CardTileFallback cardName={snapshot.cardName} />}
      style={fill}
    />
  );
}

export function CastArcAnimation({
  snapshot,
  mode,
  timeScale = 1,
  board,
  onComplete,
}: CastArcAnimationProps) {
  const nodeRef = useRef<HTMLDivElement>(null);
  const arrivalRef = useRef<HTMLDivElement>(null);
  const departureRef = useRef<HTMLDivElement>(null);
  const growRef = useRef<GrowTile | null | undefined>(undefined);
  const rowOwnerId = board.opponentRow === true ? board.ownerId ?? board.flight?.route.ownerId : undefined;
  const { stripRef, clipRef, preparePaint: prepareOpponentRow, turn } = useOpponentRowFlight(board.opponentRow === true, rowOwnerId);
  // The grow tile outlives an effect re-run; StrictMode's remount starts fresh.
  useLayoutEffect(() => () => {
    growRef.current?.dispose();
    growRef.current = undefined;
  }, []);
  useLayoutEffect(() => {
    const node = nodeRef.current;
    if (!node) return;
    const origin = board.from;
    const duration = boardFlightMs(mode) * timeScale;
    const pressMs = mode === "resolve-permanent" ? BOARD_LAND_PRESS_MS * timeScale : 0;
    const landing = mode === "resolve-permanent" ? landingSpecFor(board.objectId) : null;
    const startsMidFlight = board.timing?.startedAtMs !== undefined;
    let began = board.timing?.startedAtMs;
    const mayGrow = mode === "resolve-permanent"
      && usePreferencesStore.getState().battlefieldCardDisplay === "art_crop"
      && (board.endFace !== null || snapshot !== null);
    let dueAt: number | null = null;
    let growWaitUntil = board.timing?.growWaitUntilMs;
    let heldForGrow = false;
    let lastDestination: CardPose | null = null;
    // Settled at the first paint the grow picture could take: a picture that
    // resolves later must not leave that picture behind beside the card.
    let differ: boolean | undefined;
    let cancelFrame: () => void;
    /** The grow tile, built once its face has loaded. `null` stays
     *  "no grow" for this flight. */
    const growTileFor = (): GrowTile | null => {
      const current = growRef.current;
      if (current !== undefined) return current;
      // The arriving face's picture, else the departure one without a separate end face.
      const img = (board.endFace ? arrivalRef.current : departureRef.current)
        ?.querySelector<HTMLImageElement>("img") ?? null;
      if (!img || !img.complete || img.naturalWidth === 0) return null;
      const created = createGrowTile(board.objectId, img, boardFlightZIndex(board.layer) - 1);
      if (!startsMidFlight) created?.stage?.({
        x: origin.x, y: origin.y, angleDeg: origin.angleDeg, scaleX: 1, scaleY: 1,
        flip: 0, t: 0, progress: 0, from: origin, toWidth: origin.w,
      }, BOARD_FLIGHT_RADIUS);
      growRef.current = created;
      return created;
    };
    const dropGrow = () => {
      growRef.current?.dispose();
      growRef.current = null;
    };
    /** Whether the departing face is a different picture from the one the grow
     *  tile shows: the departure stays until the middle, then the picture takes over.
     *  Read only once, at take-off. */
    const facesDiffer = () => {
      const departure = departureRef.current?.querySelector<HTMLImageElement>("img") ?? null;
      // Without a separate end face, the departure picture is the one growing.
      const arrival = board.endFace
        ? arrivalRef.current?.querySelector<HTMLImageElement>("img") ?? null
        : departure;
      // A missing image is a card back; both missing means they match.
      if (!departure || !arrival) return departure !== arrival;
      return departure.src !== arrival.src && !sameCardPicture(departure.src, arrival.src);
    };
    const growMember = board.growMember;
    const growReason = (): GrowFallbackReason => growRef.current?.reason?.()
      ?? (!mayGrow ? "disabled" : growRef.current === undefined ? "face-loading" : "ineligible");
    const stopGrowWatch = growMember?.watch(() => {
      if (!mayGrow) return "today";
      const tile = growTileFor();
      return tile?.poll() ?? (growRef.current === null ? "today" : "wait");
    }, () => ({ objectId: board.objectId, reason: growReason() }));
    board.signal?.addEventListener("abort", dropGrow, { once: true });
    const resting = () => boardFlightFrame(mode, origin, origin, 0, duration, pressMs, landing);
    const prepareCard = (pose: BoardFlightFrame, now: number) => {
      const { t, x, y, w, h, angleDeg, scaleX, scaleY, alpha } = pose;
      const paintOpponentRow = prepareOpponentRow(opponentRowStripProgress(t));
      return (grown: boolean) => {
        setFlightStyle(node, "width", `${w}px`);
        setFlightStyle(node, "height", `${h}px`);
        setFlightStyle(node, "transform", `translate(${x - w / 2}px, ${y - h / 2}px) rotate(${angleDeg}deg) scale(${scaleX}, ${scaleY})`);
        setFlightStyle(node, "visibility", "visible");
        setFlightStyle(node, "opacity", String(grown ? 0 : alpha));
        paintOpponentRow();
        const wash = board.timing?.wash;
        if (wash) {
          const amount = boardFlightWashAmount(now, wash);
          const hue = wash.look === "water" ? amount * 160 : 0;
          setFlightStyle(node, "filter", `grayscale(${amount * 0.8}) brightness(${1 + amount * 0.25}) sepia(${amount * 0.2}) hue-rotate(${hue}deg)`);
        }
        if (arrivalRef.current) setFlightStyle(arrivalRef.current, "visibility", t >= 0.5 ? "inherit" : "hidden");
        if (departureRef.current) setFlightStyle(departureRef.current, "visibility", t < 0.5 ? "inherit" : "hidden");
      };
    };
    const complete = () => {
      dropGrow();
      onComplete();
    };
    const whileActive = (write: () => void) => () => {
      if (board.signal?.aborted) complete();
      else write();
    };
    const prepareGrow = () => {
      if (mayGrow && growMember?.choice() !== "today") growTileFor()?.poll("prepare");
    };
    const prepareRest = (now: number) => {
      const paint = prepareCard(resting(), now);
      return whileActive(() => {
        paint(false);
        cancelFrame = scheduleFlightFrame(tick);
      });
    };
    function tick(now: number): () => void {
      if (board.signal?.aborted || !(duration > 0)) return complete;
      const aimed = board.aim();
      const waiting = !aimed && board.waitForAim?.() === true;
      const destination = aimed ?? (waiting ? lastDestination : null);
      if (!destination) {
        if (waiting) {
          // Hold at the origin only before the first destination is painted.
          began = undefined;
          if (!heldForGrow) dueAt = null;
          prepareGrow();
          return prepareRest(now);
        }
        return complete;
      }
      let discardGrow = growMember?.choice() === "today";
      let departureState: GrowReadiness | undefined;
      let blocker: GrowBlocker | undefined;
      if (began === undefined) {
        dueAt ??= Math.max(now, board.timing?.leaveAtMs ?? now);
        const due = dueAt;
        if (now < due) {
          // Still resting at the origin before its leave time.
          prepareGrow();
          return prepareRest(now);
        }
        let group;
        if (mode === "resolve-permanent" && !startsMidFlight) {
          group = growMember?.decide(now);
          if (group === "wait") {
            heldForGrow = true;
            prepareGrow();
            return prepareRest(now);
          }
          if (group === undefined) {
            const tile = mayGrow ? growTileFor() : null;
            departureState = tile?.poll() ?? (mayGrow && growRef.current !== null ? "wait" : "today");
            if (departureState === "wait") {
              heldForGrow = true;
              if (growWaitUntil === undefined) {
                growWaitUntil = growWaitEndMs(due, now);
                if (board.timing) board.timing.growWaitUntilMs = growWaitUntil;
              }
              if (now < growWaitUntil) return prepareRest(now);
            }
            discardGrow = departureState !== "grow";
          }
          if (group === "today") discardGrow = true;
          if (discardGrow) blocker = growMember?.blocker() ?? {
            objectId: board.objectId, reason: growReason(), ...(departureState === "wait" && { timedOut: true }),
          };
        }
        began = group !== undefined || heldForGrow ? now : due;
      }
      const elapsed = Math.max(0, now - began);
      const pose = boardFlightFrame(mode, origin, destination, elapsed, duration, pressMs, landing);
      const grow = mayGrow && !discardGrow ? growTileFor() : null;
      const growState = grow && growMember?.choice() === "grow" && !startsMidFlight
        ? "grow" : departureState ?? grow?.poll();
      if (growState === "today") discardGrow = true;
      // A different departing picture still shows until the flip at the middle.
      const paintGrow = growState === "grow" && !(pose.t < 0.5 && (differ ??= facesDiffer()))
        ? grow?.preparePaint({
          x: pose.x, y: pose.y, angleDeg: pose.angleDeg, scaleX: pose.scaleX, scaleY: pose.scaleY,
          flip: 0, t: pose.t, progress: pose.progress, from: origin, toWidth: destination.w,
        })
        : undefined;
      const paint = prepareCard(pose, now);
      return whileActive(() => {
        if (blocker) reportGrowFallback(board.objectId, blocker);
        if (discardGrow) dropGrow();
        if (!paintGrow) grow?.hide?.();
        const grown = paintGrow?.();
        if (grown === "stale") {
          reportGrowFallback(board.objectId, { objectId: board.objectId, reason: growReason() });
          dropGrow();
          onComplete();
          return;
        }
        paint(grown === "drawn");
        lastDestination = destination;
        if (elapsed >= duration + pressMs) {
          growRef.current?.finish();
          onComplete();
        } else {
          cancelFrame = scheduleFlightFrame(tick);
        }
      });
    }
    cancelFrame = scheduleFlightFrame(tick);
    return () => {
      cancelFrame();
      stopGrowWatch?.();
      board.signal?.removeEventListener("abort", dropGrow);
    };
  }, [board, mode, onComplete, prepareOpponentRow, snapshot, timeScale]);

  const zIndex = boardFlightZIndex(board.layer);
  return createPortal(
    <div ref={stripRef} style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex }}>
    <div ref={clipRef} style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex }}>
    <div ref={nodeRef} data-board-card-flight={mode} aria-hidden="true" style={{
      position: "fixed", left: 0, top: 0, pointerEvents: "none", zIndex,
      visibility: "hidden", borderRadius: BOARD_FLIGHT_RADIUS, overflow: "hidden",
    }}>
      <div style={fill}>
      {/* The stack face leaves upright; only the face that arrives turns as the resting cards do. */}
      <div ref={arrivalRef} style={{ position: "absolute", inset: 0, visibility: "hidden", transform: turn }}>
        <CastCardImage snapshot={board.endFace} sleeve={board.endBack} />
      </div>
      <div ref={departureRef} style={{ position: "absolute", inset: 0 }}>
        <CastCardImage snapshot={snapshot} sleeve={board.startBack} />
      </div>
      </div>
    </div>
    </div>
    </div>, document.body,
  );
}

/** The DOM stand-in shown at the start pose while WebGL loads or waits to paint. */
export function BoardFlightStill({
  board, snapshot, mode,
}: {
  board: BoardArcRequest;
  snapshot: AnimationImageSnapshot | null;
  mode: BoardFlightMode;
}) {
  const pose = board.from;
  return createPortal(
    <div data-board-card-flight={mode} data-board-card-still={mode} aria-hidden="true" style={{
      position: "fixed", left: 0, top: 0, width: pose.w, height: pose.h,
      pointerEvents: "none", zIndex: boardFlightZIndex(board.layer),
      borderRadius: BOARD_FLIGHT_RADIUS, overflow: "hidden",
      transform: `translate(${pose.x - pose.w / 2}px, ${pose.y - pose.h / 2}px) rotate(${pose.angleDeg}deg)`,
    }}>
      <CastCardImage snapshot={snapshot} sleeve={board.startBack} />
    </div>, document.body,
  );
}
