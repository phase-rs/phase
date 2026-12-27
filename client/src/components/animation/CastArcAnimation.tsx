import { type Ref, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import {
  boardFlightFrame, boardFlightMs, boardFlightWashAmount, BOARD_LAND_PRESS_MS,
  type BoardFlightMode,
} from "../../animation/boardMotion.ts";
import type { BoardArcRequest } from "../../animation/presenters/types.ts";
import { arrivalCrop, arrivalCropAmount } from "../../animation/arrivalArt.ts";
import { landingSpecFor } from "../../animation/landingSpec.ts";
import type { BackPresentation } from "../../services/sleeves.ts";
import { GAME_Z } from "../../constants/ui.ts";
import type { BoardFlightLayer } from "../../animation/boardMotion.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { cardImageDecoded } from "../card/DecodedCardImage.tsx";
import type { CardPose } from "./cardVfx/cardAnchors.ts";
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

export function CastCardImage({ snapshot, sleeve, size = "normal" }: {
  snapshot: AnimationImageSnapshot | null; sleeve?: BackPresentation; size?: "normal" | "art_crop";
}) {
  if (!snapshot) return <CardBackFallback sleeve={sleeve} style={fill} />;
  return (
    <ResolvedAnimationImage
      snapshot={snapshot}
      size={size}
      alt={snapshot.cardName}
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
  const rowOwnerId = board.opponentRow === true ? board.ownerId ?? board.flight?.route.ownerId : undefined;
  const { stripRef, clipRef, paint: paintOpponentRow, turn } = useOpponentRowFlight(board.opponentRow === true, rowOwnerId);
  useLayoutEffect(() => {
    const node = nodeRef.current;
    if (!node) return;
    const origin = board.from;
    const duration = boardFlightMs(mode) * timeScale;
    const pressMs = mode === "resolve-permanent" ? BOARD_LAND_PRESS_MS * timeScale : 0;
    const landingSpec = mode === "resolve-permanent" ? landingSpecFor(board.objectId) : null;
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
    let began = board.timing?.startedAtMs;
    // A flight with no given timing starts its clock on the tick after its first paint. A frame's
    // timestamp is when it began, which after a long task is well before anything was shown.
    let painted = board.timing !== undefined;
    let lastDestination: CardPose | null = null;
    let landedShown = false;
    const artAim = !waitsForArrival && departureSize === "normal" ? board.artAim : undefined;
    const picture = ownArrivalRef.current?.style;
    let cropped: HTMLImageElement | null = null;
    const clearCrop = () => {
      if (!cropped || !picture) return;
      cropped.style.objectFit = fill.objectFit;
      cropped = null;
      node.style.clipPath = "";
      Object.assign(picture, fill, { position: "", left: "", top: "" });
    };
    let frame: number;
    const paint = (destination: CardPose, elapsed: number, now: number, liveAim = false) => {
      const { t, x, y, w, h, angleDeg, scaleX, scaleY, alpha } = boardFlightFrame(mode, origin, destination, elapsed, duration, pressMs, landingSpec);
      node.style.width = `${w}px`;
      node.style.height = `${h}px`;
      node.style.transform = `translate(${x - w / 2}px, ${y - h / 2}px) rotate(${angleDeg}deg) scale(${scaleX}, ${scaleY})`;
      node.style.visibility = "visible";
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
      if (artAim && picture) {
        const amount = arrivalCropAmount(elapsed, duration, pressMs);
        const image = amount > 0 && showArrival && liveAim ? ownArrivalRef.current?.querySelector("img") : null;
        const art = amount > 0 ? artAim(image) : null;
        if (art && image) {
          const { box, uv } = arrivalCrop({ w, h }, destination, art, amount, image.naturalWidth / image.naturalHeight);
          const fullW = box.w / uv.w;
          const fullH = box.h / uv.h;
          node.style.clipPath = `inset(${box.y}px ${w - box.x - box.w}px ${h - box.y - box.h}px ${box.x}px)`;
          Object.assign(picture, {
            position: "absolute", left: `${box.x - uv.x * fullW}px`, top: `${box.y - uv.y * fullH}px`,
            width: `${fullW}px`, height: `${fullH}px`,
          });
          if (cropped !== image) {
            if (cropped) cropped.style.objectFit = fill.objectFit;
            image.style.objectFit = "fill";
            cropped = image;
          }
        } else clearCrop();
      }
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
          paint(origin, 0, now);
          frame = requestAnimationFrame(tick);
          return;
        }
        onComplete();
        return;
      }
      if (!painted) {
        painted = true;
        paint(destination, 0, now);
        lastDestination = destination;
        frame = requestAnimationFrame(tick);
        return;
      }
      began ??= Math.max(now, board.timing?.leaveAtMs ?? now);
      const elapsed = Math.max(0, now - began);
      const fadeBefore = shownFade;
      paint(destination, elapsed, now, aimed !== null);
      lastDestination = destination;
      const landed = elapsed >= duration + pressMs;
      // Any limit on the hold runs from the first paint of the landing, not from the frame after it.
      if (landed && !landedShown) board.holdLanding?.();
      // A self-timed flight stays one more frame after painting its landing, so that the landing is shown.
      let done = false;
      if (landed && (board.timing || landedShown)) {
        const held = board.holdLanding?.() === true;
        // A picture still crossing over must have been on screen alone before the flight goes, and a new name shown.
        const crossing = fading || renamed || (!!board.arrivalPicture?.() && fadeBefore < 1);
        done = board.landingOver?.() === true || (!held && !crossing);
      }
      if (done) onComplete();
      else {
        landedShown = landed;
        frame = requestAnimationFrame(tick);
      }
    };
    frame = requestAnimationFrame(tick);
    return () => { cancelAnimationFrame(frame); clearCrop(); };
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
        <div ref={ownArrivalRef} style={fill}>
          <CastCardImage snapshot={board.endFace} sleeve={board.endBack} size={board.arrivalImageSize ?? board.imageSize} />
        </div>
        {board.arrivalPicture && (<>
          <div style={{ position: "absolute", inset: 0 }}><CardTileFallback ref={rowTileRef} cardName={null} /></div>
          <img ref={landingCopyRef} alt="" draggable={false}
            style={{ position: "absolute", inset: 0, width: "100%", height: "100%", objectFit: "cover", visibility: "hidden" }} />
        </>)}
      </div>
      <div ref={departureRef} style={{ position: "absolute", inset: 0 }}>
        <CastCardImage snapshot={snapshot} sleeve={board.startBack} size={board.imageSize} />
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
