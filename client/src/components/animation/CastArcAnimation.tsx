import { useEffect, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import {
  boardFlightFrame, boardFlightMs, boardFlightWashAmount, BOARD_LAND_PRESS_MS,
  type BoardFlightFrame, type BoardFlightMode,
} from "../../animation/boardMotion.ts";
import { sameCardPicture } from "../../animation/growEligibility.ts";
import { GROW_READY_MAX_MS } from "../../animation/growMotion.ts";
import type { BoardArcRequest } from "../../animation/presenters/types.ts";
import { landingSpecFor } from "../../animation/landingSpec.ts";
import type { BackPresentation } from "../../services/sleeves.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { GAME_Z } from "../../constants/ui.ts";
import type { BoardFlightLayer } from "../../animation/boardMotion.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import type { CardPose } from "./cardVfx/cardAnchors.ts";
import { createGrowTile, type GrowPaintResult, type GrowTile } from "./cardVfx/growTile.ts";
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
  const { stripRef, clipRef, paint: paintOpponentRow, turn } = useOpponentRowFlight(board.opponentRow === true, rowOwnerId);
  // The grow tile outlives an effect re-run; StrictMode's remount starts fresh.
  useEffect(() => () => {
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
    const mayGrow = usePreferencesStore.getState().battlefieldCardDisplay === "art_crop";
    let dueAt: number | null = null;
    let holdFrom: number | null = null;
    let heldForGrow = false;
    let lastDestination: CardPose | null = null;
    // Settled at the first paint the grow picture could take: a picture that
    // resolves later must not leave that picture behind beside the card.
    let differ: boolean | undefined;
    let raf: number;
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
    const resting = () => boardFlightFrame(mode, origin, origin, 0, duration, pressMs, landing);
    const paint = (pose: BoardFlightFrame, now: number, grown: boolean) => {
      const { t, x, y, w, h, angleDeg, scaleX, scaleY, alpha } = pose;
      node.style.width = `${w}px`;
      node.style.height = `${h}px`;
      node.style.transform = `translate(${x - w / 2}px, ${y - h / 2}px) rotate(${angleDeg}deg) scale(${scaleX}, ${scaleY})`;
      node.style.visibility = grown ? "hidden" : "visible";
      node.style.opacity = String(alpha);
      paintOpponentRow(opponentRowStripProgress(t));
      const wash = board.timing?.wash;
      if (wash) {
        const amount = boardFlightWashAmount(now, wash);
        const hue = wash.look === "water" ? amount * 160 : 0;
        node.style.filter = `grayscale(${amount * 0.8}) brightness(${1 + amount * 0.25}) sepia(${amount * 0.2}) hue-rotate(${hue}deg)`;
      }
      if (arrivalRef.current) arrivalRef.current.style.visibility = t >= 0.5 ? "inherit" : "hidden";
      if (departureRef.current) departureRef.current.style.visibility = t < 0.5 ? "inherit" : "hidden";
    };
    /** Paints the grow tile for one frame; `null` leaves the DOM card showing. */
    const paintGrow = (pose: BoardFlightFrame, destination: CardPose): GrowPaintResult | null => {
      const grow = growTileFor();
      if (!grow) return null;
      const state = grow.poll();
      if (state === "today") {
        dropGrow();
        return null;
      }
      if (state === "wait") return null;
      // A different departing picture still shows until the flip at the middle.
      if (pose.t < 0.5 && (differ ??= facesDiffer())) return null;
      const result = grow.paint({
        x: pose.x, y: pose.y, angleDeg: pose.angleDeg, scaleX: pose.scaleX, scaleY: pose.scaleY,
        flip: 0, t: pose.t, progress: pose.progress, from: origin, toWidth: destination.w,
      });
      if (result === "stale") {
        dropGrow();
        return "stale";
      }
      return result;
    };
    const tick = (now: number) => {
      if (board.signal?.aborted || !(duration > 0)) {
        onComplete();
        return;
      }
      const aimed = board.aim();
      const waiting = !aimed && board.waitForAim?.() === true;
      const destination = aimed ?? (waiting ? lastDestination : null);
      if (!destination) {
        if (waiting) {
          // Hold at the origin only before the first destination is painted.
          began = undefined;
          dueAt = null;
          holdFrom = null;
          heldForGrow = false;
          paint(resting(), now, false);
          raf = requestAnimationFrame(tick);
          return;
        }
        onComplete();
        return;
      }
      if (began === undefined) {
        dueAt ??= Math.max(now, board.timing?.leaveAtMs ?? now);
        const due = dueAt;
        if (now < due) {
          // Still resting at the origin before its leave time.
          paint(resting(), now, false);
          raf = requestAnimationFrame(tick);
          return;
        }
        if (mode === "resolve-permanent" && !startsMidFlight) {
          const tile = growTileFor();
          // Hold at the origin while a visible face or the grow tile loads.
          if (mayGrow && (board.endFace !== null || snapshot !== null)
            && growRef.current !== null && (tile === null || tile.poll() === "wait")) {
            // From this look, not the planned leave: a long commit frame must not use the wait up.
            holdFrom ??= now;
            heldForGrow = true;
            if (now < holdFrom + GROW_READY_MAX_MS) {
              paint(resting(), now, false);
              raf = requestAnimationFrame(tick);
              return;
            }
            dropGrow();
          }
        }
        began = heldForGrow ? now : due;
        if (mode === "resolve-permanent" && !startsMidFlight) {
          const tile = growTileFor();
          // Decided at take-off: a tile not ready by now flies as a card.
          if (!tile || tile.poll() !== "grow") dropGrow();
        }
      }
      const elapsed = Math.max(0, now - began);
      const pose = boardFlightFrame(mode, origin, destination, elapsed, duration, pressMs, landing);
      const grown = mode === "resolve-permanent" ? paintGrow(pose, destination) : null;
      if (grown === "stale") {
        onComplete();
        return;
      }
      paint(pose, now, grown === "drawn");
      lastDestination = destination;
      if (elapsed >= duration + pressMs) {
        growRef.current?.finish();
        onComplete();
      } else {
        raf = requestAnimationFrame(tick);
      }
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [board, mode, onComplete, paintOpponentRow, snapshot, timeScale]);

  const zIndex = boardFlightZIndex(board.layer);
  return createPortal(
    <div ref={stripRef} style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex }}>
    <div ref={clipRef} style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex }}>
    <div ref={nodeRef} data-board-card-flight={mode} aria-hidden="true" style={{
      position: "fixed", left: 0, top: 0, pointerEvents: "none", zIndex,
      visibility: "hidden", borderRadius: 8, overflow: "hidden",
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
      borderRadius: 8, overflow: "hidden",
      transform: `translate(${pose.x - pose.w / 2}px, ${pose.y - pose.h / 2}px) rotate(${pose.angleDeg}deg)`,
    }}>
      <CastCardImage snapshot={snapshot} sleeve={board.startBack} />
    </div>, document.body,
  );
}
