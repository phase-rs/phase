import { type Ref, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import {
  boardFlightFrame, boardFlightMs, boardFlightWashAmount, BOARD_LAND_PRESS_MS,
  type BoardFlightMode,
} from "../../animation/boardMotion.ts";
import { canPrepareGrow, sameCardPicture } from "../../animation/growEligibility.ts";
import { growWaitEndMs } from "../../animation/growMotion.ts";
import type { BoardArcRequest } from "../../animation/presenters/types.ts";
import { landingSpecFor } from "../../animation/landingSpec.ts";
import type { BackPresentation } from "../../services/sleeves.ts";
import { GAME_Z } from "../../constants/ui.ts";
import type { BoardFlightLayer } from "../../animation/boardMotion.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { cardImageDecoded } from "../card/DecodedCardImage.tsx";
import type { CardPose } from "./cardVfx/cardAnchors.ts";
import { createGrowTile, type GrowTile } from "./cardVfx/growTile.ts";
import { scheduleFlightFrame } from "./flightFrame.ts";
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
  const exhaustedFace = useRef<AnimationImageSnapshot | null>(null);
  const takeoff = useRef<{ at: number; differ: boolean } | null>(null);
  const isPermanentArrival = mode === "resolve-permanent";
  const rowOwnerId = board.opponentRow === true ? board.ownerId ?? board.flight?.route.ownerId : undefined;
  const { stripRef, clipRef, paint: paintOpponentRow, turn } = useOpponentRowFlight(board.opponentRow === true, rowOwnerId);
  // The grow tile outlives an effect re-run; StrictMode's remount starts fresh.
  useLayoutEffect(() => () => {
    growRef.current?.dispose();
    growRef.current = undefined;
    takeoff.current = null;
  }, []);
  useLayoutEffect(() => {
    const node = nodeRef.current;
    if (!node) return;
    const origin = board.from;
    const duration = boardFlightMs(mode) * timeScale;
    const pressMs = mode === "resolve-permanent" ? BOARD_LAND_PRESS_MS * timeScale : 0;
    const landingSpec = isPermanentArrival ? board.timing?.landing ?? landingSpecFor(board.objectId) : null;
    const departureSize = board.imageSize ?? "normal";
    // A flight that names its arriving picture's size may arrive as another picture: it keeps the face it
    // left with until that one has decoded, and fades across to it.
    const waitsForArrival = board.arrivalImageSize !== undefined
      && (board.arrivalImageSize !== departureSize || board.endFace !== snapshot);
    // Set once the flight arrives with a copy of the picture it lands on, its own not having decoded.
    let usesLandingCopy = false;
    // Set once it arrives as the tile that carries the landing's name.
    let usesRowLabel = false;
    // Whether the last painted frame changed that name.
    let renamed = false;
    const fadeMs = duration * ARRIVAL_FADE_SHARE;
    let fadeFrom: number | undefined;
    let fading = false;
    // How far across the last painted frame was.
    let shownFade = 0;
    const previousTakeoff = isPermanentArrival ? takeoff.current : null;
    const face = board.endFace ?? snapshot;
    let began = previousTakeoff?.at ?? board.timing?.startedAtMs;
    let selfTimed = board.timing === undefined && !previousTakeoff;
    let painted = !selfTimed;
    let dueAt: number | null = null;
    let growWaitUntilMs = board.timing?.growWaitUntilMs;
    let heldForGrow = false;
    let differ = previousTakeoff?.differ ?? false;
    let lastDestination: CardPose | null = null;
    let landedShown = false;
    let grownLastFrame = false;
    let cancelFrame: () => void;
    const schedule = () => {
      if (isPermanentArrival) cancelFrame = scheduleFlightFrame(tick);
      else {
        const frame = requestAnimationFrame((now) => tick(now)());
        cancelFrame = () => cancelAnimationFrame(frame);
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
    const paint = (pose: ReturnType<typeof boardFlightFrame>, now: number, grown = false) => {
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
      const ownImage = waitsForArrival ? ownArrivalRef.current?.querySelector("img") : null;
      const landing = waitsForArrival ? board.arrivalPicture?.() : null;
      const copy = landingCopyRef.current;
      // The choice between the two pictures of the same card holds once the fade to it has begun.
      if (fadeFrom === undefined) {
        usesLandingCopy = false;
        if (copy && !(ownImage && cardImageDecoded(ownImage))
          && landing instanceof HTMLImageElement && cardImageDecoded(landing)) {
          // The very URL the landing paints: the browser holds it already.
          const url = landing.currentSrc || landing.src;
          if (copy.getAttribute("src") !== url) copy.setAttribute("src", url);
          usesLandingCopy = cardImageDecoded(copy);
        }
      }
      if (copy) copy.style.visibility = usesLandingCopy ? "inherit" : "hidden";
      // A landing drawn without a picture is matched by a tile with the name it writes.
      const blank = !!landing && !(landing instanceof HTMLImageElement);
      // Like the choice of picture, the choice of tile holds once the fade has begun, whatever the landing does then.
      if (fadeFrom === undefined) {
        usesRowLabel = blank && !ownImage;
        if (ownArrivalRef.current) ownArrivalRef.current.style.visibility = usesRowLabel ? "hidden" : "inherit";
      }
      // The name follows the landing's for as long as it writes one: a translation can load during the fade.
      const rowTile = rowTileRef.current;
      if (rowTile) rowTile.style.visibility = usesRowLabel ? "inherit" : "hidden";
      renamed = false;
      if (rowTile && usesRowLabel && blank && rowTile.textContent !== landing.label) {
        rowTile.textContent = landing.label;
        renamed = true;
      }
      const arrivalDecoded = fadeFrom !== undefined || usesLandingCopy
        || (ownImage ? cardImageDecoded(ownImage) : blank);
      const showArrival = t >= 0.5 && (!waitsForArrival || arrivalDecoded);
      // The arriving face lies under the leaving one, so fading the upper one never shows the table through.
      const faded = !showArrival ? 0 : !waitsForArrival ? 1 : Math.min(1, (now - (fadeFrom ??= now)) / fadeMs);
      fading = showArrival && faded < 1;
      shownFade = faded;
      if (arrivalRef.current) arrivalRef.current.style.visibility = showArrival ? "inherit" : "hidden";
      if (departureRef.current) {
        departureRef.current.style.visibility = faded >= 1 ? "hidden" : "inherit";
        departureRef.current.style.opacity = String(1 - faded);
      }
    };
    const whileActive = (write: () => void) => () => {
      if (board.signal?.aborted) onComplete();
      else write();
    };
    const paintOrigin = (now: number) => {
      paint(boardFlightFrame(mode, origin, origin, 0, duration, pressMs, null), now);
    };
    const prepareRest = (now: number) => whileActive(() => {
      paintOrigin(now);
      schedule();
    });
    const tick = (now: number): (() => void) => {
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
        if (grownLastFrame) return whileActive(() => {
          // The aim is gone. Paint the card at its last pose before ending.
          dropGrow();
          node.style.visibility = "visible";
          cancelFrame = scheduleFlightFrame(() => onComplete);
        });
        return onComplete;
      }
      const img = isPermanentArrival && began === undefined
        ? (board.endFace ? arrivalRef.current : departureRef.current)?.querySelector<HTMLImageElement>("img") ?? null
        : null;
      const imageUrl = face && exhaustedFace.current !== face ? img?.src || undefined : null;
      const mayGrow = began === undefined && canPrepareGrow(board.objectId, mode, board.timing, imageUrl);
      if (!painted && !mayGrow) {
        return whileActive(() => {
          paintOrigin(now);
          painted = true;
          lastDestination = destination;
          schedule();
        });
      }
      let discardGrow = false;
      if (began === undefined) {
        if (!mayGrow) {
          began = Math.max(now, board.timing?.leaveAtMs ?? now);
          discardGrow = growRef.current != null;
          if (heldForGrow) takeoff.current = { at: began, differ };
        } else {
          selfTimed = false;
          painted = true;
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
          discardGrow = tile?.startTravel() !== true;
          if (!discardGrow) differ = facesDiffer();
          began = heldForGrow ? now : due;
          takeoff.current = { at: began, differ };
        }
      }
      const elapsed = Math.max(0, now - began);
      const pose = boardFlightFrame(mode, origin, destination, elapsed, duration, pressMs, landingSpec);
      const grow = discardGrow ? null : growRef.current;
      // A different departing picture still shows until the flip at the middle.
      const paintGrow = !(pose.t < 0.5 && differ)
        ? grow?.preparePaint({
          x: pose.x, y: pose.y, angleDeg: pose.angleDeg, scaleX: pose.scaleX, scaleY: pose.scaleY,
          flip: 0, t: pose.t, progress: pose.progress, from: origin, toWidth: destination.w, toHeight: destination.h,
        })
        : undefined;
      return whileActive(() => {
        if (discardGrow) dropGrow();
        const grown = paintGrow?.();
        const restoredCard = grown === "stale" && grownLastFrame;
        if (grown === "stale") dropGrow();
        grownLastFrame = grown === "drawn";
        const fadeBefore = shownFade;
        paint(pose, now, grownLastFrame);
        lastDestination = destination;
        const landed = elapsed >= duration + pressMs;
        // Start the hold's deadline on the first landing paint.
        if (landed && !landedShown) board.holdLanding?.();
        const canFinish = landed && (!selfTimed || landedShown);
        const held = canFinish && board.holdLanding?.() === true;
        // The new face must paint alone before the stack row takes over.
        const crossing = canFinish && (fading || renamed || (!!board.arrivalPicture?.() && fadeBefore < 1));
        if (canFinish && !restoredCard && (board.landingOver?.() === true || (!held && !crossing))) {
          if (!grownLastFrame || growRef.current?.finish()) {
            onComplete();
            return;
          }
          dropGrow();
          grownLastFrame = false;
          node.style.visibility = "visible";
        }
        landedShown = landed;
        schedule();
      });
    };
    schedule();
    return () => cancelFrame();
  }, [board, isPermanentArrival, mode, onComplete, paintOpponentRow, snapshot, timeScale]);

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
