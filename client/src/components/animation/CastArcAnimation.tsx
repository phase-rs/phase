import { type Ref, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import {
  boardFlightFrame, boardFlightMs, boardFlightWashAmount, boardPressMs,
  type BoardFlightFrame, type BoardFlightMode,
} from "../../animation/boardMotion.ts";
import { canPrepareGrow, sameCardPicture } from "../../animation/growEligibility.ts";
import { growWaitEndMs } from "../../animation/growMotion.ts";
import type { BoardArcRequest } from "../../animation/presenters/types.ts";
import { landingAtTakeoff, type LandingSpec } from "../../animation/landingSpec.ts";
import type { BackPresentation } from "../../services/sleeves.ts";
import { GAME_Z } from "../../constants/ui.ts";
import type { BoardFlightLayer } from "../../animation/boardMotion.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { cardImageDecoded } from "../card/DecodedCardImage.tsx";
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

function CardTileFallback({ cardName, ref }: { cardName: string | null; ref?: Ref<HTMLDivElement> }) {
  return (
    <div
      ref={ref}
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

export function CastCardImage({ snapshot, sleeve, size = "normal", onExhausted }: {
  snapshot: AnimationImageSnapshot | null; sleeve?: BackPresentation; size?: "normal" | "art_crop";
  onExhausted?: () => void;
}) {
  if (!snapshot) return <CardBackFallback sleeve={sleeve} style={fill} />;
  return (
    <ResolvedAnimationImage
      snapshot={snapshot}
      size={size}
      alt={snapshot.cardName}
      onExhausted={onExhausted}
      fallback={snapshot.faceDownMarker
        ? <CardBackFallback sleeve={sleeve} style={fill} />
        : <CardTileFallback cardName={snapshot.cardName} />}
      style={fill}
    />
  );
}

/** How much of the flight's length the fade to another arriving picture takes. */
const ARRIVAL_FADE_SHARE = 0.4;

export function CastArcAnimation({
  snapshot,
  mode,
  timeScale = 1,
  board,
  onComplete,
}: CastArcAnimationProps) {
  const nodeRef = useRef<HTMLDivElement>(null);
  const arrivalRef = useRef<HTMLDivElement>(null);
  const ownArrivalRef = useRef<HTMLDivElement>(null);
  const landingCopyRef = useRef<HTMLImageElement>(null);
  /** A tile with the name the landing writes, shown in place of the flight's own when neither has a picture.
   *  Each frame writes it directly, so that the name is on screen with the frame that reads it. */
  const rowTileRef = useRef<HTMLDivElement>(null);
  const departureRef = useRef<HTMLDivElement>(null);
  const growRef = useRef<GrowTile | null | undefined>(undefined);
  const growPaint = useRef<"unpainted" | "painted" | "stale-before-paint">("unpainted");
  const exhaustedFace = useRef<AnimationImageSnapshot | null>(null);
  const takeoff = useRef<{ at: number; landing: LandingSpec | null; differ: boolean } | null>(null);
  const isPermanentArrival = mode === "resolve-permanent";
  const rowOwnerId = board.opponentRow === true ? board.ownerId ?? board.flight?.route.ownerId : undefined;
  const { stripRef, clipRef, preparePaint: prepareOpponentRow, turn } = useOpponentRowFlight(board.opponentRow === true, rowOwnerId);
  // The grow tile outlives an effect re-run; StrictMode's remount starts fresh.
  useLayoutEffect(() => () => {
    growRef.current?.dispose();
    growRef.current = undefined;
    growPaint.current = "unpainted";
    takeoff.current = null;
  }, []);
  useLayoutEffect(() => {
    const node = nodeRef.current;
    if (!node) return;
    const origin = board.from;
    const duration = boardFlightMs(mode) * timeScale;
    const pressMs = boardPressMs(mode, timeScale);
    const previousTakeoff = isPermanentArrival ? takeoff.current : null;
    let landing = previousTakeoff ? previousTakeoff.landing : isPermanentArrival ? board.timing?.landing ?? null : null;
    let began = previousTakeoff?.at ?? board.timing?.startedAtMs;
    const face = board.endFace ?? snapshot;
    const selfTimed = mode === "activation-copy" && board.timing === undefined;
    // Start a copy's clock on the tick after its first aimed paint. A long first
    // frame can reach the screen much later than its frame timestamp.
    let painted = !selfTimed;
    let landedShown = false;
    const waitsForArrival = board.arrivalImageSize !== undefined
      && (board.arrivalImageSize !== (board.imageSize ?? "normal") || board.endFace !== snapshot);
    const fadeMs = duration * ARRIVAL_FADE_SHARE;
    let fadeFrom: number | undefined;
    let shownFade = 0;
    let usesLandingCopy = false;
    let usesRowLabel = false;
    let dueAt: number | null = null;
    let growWaitUntilMs = board.timing?.growWaitUntilMs;
    let heldForGrow = false;
    let lastDestination: CardPose | null = null;
    let differ = previousTakeoff?.differ ?? false;
    let cancelFrame: () => void;
    const schedule = () => {
      if (mode === "activation-copy") {
        const frame = requestAnimationFrame((now) => tick(now)());
        cancelFrame = () => cancelAnimationFrame(frame);
      } else {
        cancelFrame = scheduleFlightFrame(tick);
      }
    };
    /** The grow tile, built once its face has loaded. `null` stays
     *  "no grow" for this flight. */
    const growTileFor = (img: HTMLImageElement | null): GrowTile | null => {
      const current = growRef.current;
      if (current !== undefined) return current;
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
    const resting = () => boardFlightFrame(mode, origin, origin, 0, duration, pressMs, null);
    const paintArrival = (t: number, now: number, picture: HTMLImageElement | { label: string } | null) => {
      const ownArrival = ownArrivalRef.current;
      const ownImage = ownArrival?.querySelector("img");
      const copy = landingCopyRef.current;
      const rowTile = rowTileRef.current;
      const blank = picture !== null && !(picture instanceof HTMLImageElement);
      // Hold the choice of picture or tile once the fade begins.
      if (fadeFrom === undefined) {
        usesLandingCopy = false;
        if (copy && !(ownImage && cardImageDecoded(ownImage))
          && picture instanceof HTMLImageElement && cardImageDecoded(picture)) {
          const url = picture.currentSrc || picture.src;
          if (copy.getAttribute("src") !== url) copy.setAttribute("src", url);
          usesLandingCopy = cardImageDecoded(copy);
        }
        usesRowLabel = blank && !ownImage;
        if (ownArrival) setFlightStyle(ownArrival, "visibility", usesRowLabel ? "hidden" : "inherit");
      }
      if (copy) setFlightStyle(copy, "visibility", usesLandingCopy ? "inherit" : "hidden");
      if (rowTile) setFlightStyle(rowTile, "visibility", usesRowLabel ? "inherit" : "hidden");
      // The row's name may change when a translation loads during the fade.
      let renamed = false;
      if (rowTile && usesRowLabel && blank && rowTile.textContent !== picture.label) {
        rowTile.textContent = picture.label;
        renamed = true;
      }
      const decoded = fadeFrom !== undefined || usesLandingCopy
        || (ownImage ? cardImageDecoded(ownImage) : blank);
      const showArrival = t >= 0.5 && decoded;
      shownFade = showArrival ? Math.min(1, (now - (fadeFrom ??= now)) / fadeMs) : 0;
      if (arrivalRef.current) setFlightStyle(arrivalRef.current, "visibility", showArrival ? "inherit" : "hidden");
      if (departureRef.current) {
        setFlightStyle(departureRef.current, "visibility", shownFade >= 1 ? "hidden" : "inherit");
        setFlightStyle(departureRef.current, "opacity", String(1 - shownFade));
      }
      return (showArrival && shownFade < 1) || renamed;
    };
    const prepareCard = (pose: BoardFlightFrame, now: number) => {
      const { t, x, y, w, h, angleDeg, alpha } = pose;
      const paintOpponentRow = prepareOpponentRow(opponentRowStripProgress(t));
      return (grown: boolean, { scaleX, scaleY } = pose) => {
        setFlightStyle(node, "width", `${w}px`);
        setFlightStyle(node, "height", `${h}px`);
        setFlightStyle(node, "transform", `translate(${x - w / 2}px, ${y - h / 2}px) rotate(${angleDeg}deg) scale(${scaleX}, ${scaleY})`);
        setFlightStyle(node, "visibility", grown ? "hidden" : "visible");
        setFlightStyle(node, "opacity", String(alpha));
        paintOpponentRow();
        const wash = board.timing?.wash;
        if (wash) {
          const amount = boardFlightWashAmount(now, wash);
          const hue = wash.look === "water" ? amount * 160 : 0;
          setFlightStyle(node, "filter", `grayscale(${amount * 0.8}) brightness(${1 + amount * 0.25}) sepia(${amount * 0.2}) hue-rotate(${hue}deg)`);
        }
        if (waitsForArrival) return paintArrival(t, now, board.arrivalPicture?.() ?? null);
        shownFade = t >= 0.5 ? 1 : 0;
        if (arrivalRef.current) setFlightStyle(arrivalRef.current, "visibility", t >= 0.5 ? "inherit" : "hidden");
        if (departureRef.current) {
          setFlightStyle(departureRef.current, "visibility", t < 0.5 ? "inherit" : "hidden");
          setFlightStyle(departureRef.current, "opacity", String(1 - shownFade));
        }
        return false;
      };
    };
    const whileActive = (write: () => void) => () => {
      if (board.signal?.aborted) onComplete();
      else write();
    };
    const prepareRest = (now: number) => {
      const paint = prepareCard(resting(), now);
      return whileActive(() => {
        paint(false);
        schedule();
      });
    };
    function tick(now: number): () => void {
      if (board.signal?.aborted || !(duration > 0)) return onComplete;
      const aimed = board.aim();
      const waiting = !aimed && board.waitForAim?.() === true;
      const destination = aimed ?? (waiting ? lastDestination : null);
      if (!destination) {
        if (waiting) {
          // Hold at the origin only before the first destination is painted.
          began = undefined;
          dueAt = null;
          heldForGrow = false;
          return prepareRest(now);
        }
        return onComplete;
      }
      if (!painted) {
        const paint = prepareCard(resting(), now);
        return whileActive(() => {
          paint(false);
          painted = true;
          lastDestination = destination;
          schedule();
        });
      }
      let discardGrow = false;
      if (began === undefined) {
        const img = (board.endFace ? arrivalRef.current : departureRef.current)
          ?.querySelector<HTMLImageElement>("img") ?? null;
        const imageUrl = face && exhaustedFace.current !== face ? img?.src || undefined : null;
        if (!canPrepareGrow(board.objectId, mode, board.timing, imageUrl)) {
          began = Math.max(now, board.timing?.leaveAtMs ?? now);
          discardGrow = growRef.current != null;
          if (heldForGrow) takeoff.current = { at: began, landing, differ };
        } else {
          dueAt ??= Math.max(now, board.timing?.leaveAtMs ?? now);
          const due = dueAt;
          if (now < due) return prepareRest(now);
          const tile = growTileFor(img);
          if (growRef.current !== null && (tile === null || tile.poll() === "wait")) {
            growWaitUntilMs ??= growWaitEndMs(board.timing?.leaveAtMs ?? due, now);
            heldForGrow = true;
            if (now < growWaitUntilMs) return prepareRest(now);
          }
          // Make the choice while resting, even when the arriving face is still turned away.
          landing = landingAtTakeoff(board.objectId, tile);
          discardGrow = landing === null;
          if (landing) differ = facesDiffer();
          began = heldForGrow ? now : due;
          takeoff.current = { at: began, landing, differ };
        }
      }
      const elapsed = Math.max(0, now - began);
      const ordinaryPress = board.timing?.ordinaryPress || growPaint.current === "stale-before-paint";
      // The curve has reached its endpoint before switching the press.
      const inPress = elapsed > duration;
      const pose = boardFlightFrame(mode, origin, destination, elapsed, duration, pressMs,
        inPress && ordinaryPress ? null : landing);
      const grow = landing ? growRef.current : null;
      // A different departing picture still shows until the flip at the middle.
      const paintGrow = !(pose.t < 0.5 && differ)
        ? grow?.preparePaint({
          x: pose.x, y: pose.y, angleDeg: pose.angleDeg, scaleX: pose.scaleX, scaleY: pose.scaleY,
          flip: 0, t: pose.t, progress: pose.progress, from: origin, toWidth: destination.w,
        })
        : undefined;
      const paint = prepareCard(pose, now);
      return whileActive(() => {
        if (discardGrow) dropGrow();
        const grown = paintGrow?.();
        let press = pose;
        if (grown === "drawn") growPaint.current = "painted";
        if (grown === "stale") {
          dropGrow();
          if (growPaint.current === "unpainted") {
            growPaint.current = "stale-before-paint";
            if (inPress) press = boardFlightFrame(mode, origin, destination, elapsed, duration, pressMs, null);
          }
        }
        const fadeBefore = shownFade;
        const fadingOrRenamed = paint(grown === "drawn", press);
        lastDestination = destination;
        const landed = elapsed >= duration + pressMs;
        // Start the hold's deadline on the first landing paint.
        if (landed && !landedShown) board.holdLanding?.();
        const canFinish = landed && (!selfTimed || landedShown);
        const held = canFinish && board.holdLanding?.() === true;
        // The new face must paint alone before the stack row takes over.
        const crossing = canFinish && (fadingOrRenamed || (!!board.arrivalPicture?.() && fadeBefore < 1));
        if (canFinish && (board.landingOver?.() === true || (!held && !crossing))) {
          if (landing) growRef.current?.finish();
          onComplete();
        } else {
          landedShown = landed;
          schedule();
        }
      });
    }
    schedule();
    return () => cancelFrame();
  }, [board, isPermanentArrival, mode, onComplete, prepareOpponentRow, snapshot, timeScale]);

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
        <div ref={ownArrivalRef} style={fill}>
          <CastCardImage snapshot={board.endFace} sleeve={board.endBack} size={board.arrivalImageSize ?? board.imageSize}
            onExhausted={isPermanentArrival ? () => { exhaustedFace.current = board.endFace; } : undefined} />
        </div>
        {board.arrivalPicture && (<>
          <div style={{ position: "absolute", inset: 0 }}><CardTileFallback ref={rowTileRef} cardName={null} /></div>
          <img ref={landingCopyRef} alt="" draggable={false}
            style={{ position: "absolute", inset: 0, width: "100%", height: "100%", objectFit: "cover", visibility: "hidden" }} />
        </>)}
      </div>
      <div ref={departureRef} style={{ position: "absolute", inset: 0 }}>
        <CastCardImage snapshot={snapshot} sleeve={board.startBack} size={board.imageSize}
          onExhausted={isPermanentArrival && !board.endFace ? () => { exhaustedFace.current = snapshot; } : undefined} />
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
      <CastCardImage snapshot={snapshot} sleeve={board.startBack} size={board.imageSize} />
    </div>, document.body,
  );
}
