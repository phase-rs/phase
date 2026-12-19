import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { drawFaceWithdrawn } from "../../animation/cardDrawFlights.ts";
import { CLASSIC_DRAW_FLIGHT_MS, DRAW_LANDING_MS, FAN_SETTLE_MAX_MS } from "../../animation/cardFlightTiming.ts";
import type { ActiveHandDraw } from "../../animation/presenters/types.ts";
import { GAME_Z } from "../../constants/ui.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { OPPONENT_CARD_TURN } from "../hand/handFanPresentation.ts";
import { ResolvedAnimationImage } from "./ResolvedAnimationImage.tsx";
import { createHandSettleTracker, drawHandSurface, measureDrawHandCard, type CardPose } from "./cardVfx/cardAnchors.ts";

const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
const clamp = (t: number) => Math.min(1, Math.max(0, t));
const ease = (t: number) => 1 - (1 - t) ** 3;
const side = { position: "absolute", inset: 0, backfaceVisibility: "hidden" } as const;
const fill = { width: "100%", height: "100%", objectFit: "cover" } as const;

function between(from: CardPose, to: CardPose, t: number): CardPose {
  const turn = ((to.angleDeg - from.angleDeg + 540) % 360) - 180;
  return {
    x: lerp(from.x, to.x, t), y: lerp(from.y, to.y, t),
    w: lerp(from.w, to.w, t), h: lerp(from.h, to.h, t),
    angleDeg: from.angleDeg + turn * t,
  };
}

type DrawFrame = (now: number) => boolean;
const drawFrames = new Set<DrawFrame>();
let frame: number | undefined;

function requestDrawFrame() {
  if (frame === undefined && drawFrames.size > 0) frame = requestAnimationFrame(paintDrawFrame);
}

function paintDrawFrame(now: number) {
  try {
    for (const draw of drawFrames) {
      let flying = false;
      try {
        flying = draw(now);
      } finally {
        // A draw that threw is dropped too: it must not stop the others.
        if (!flying) drawFrames.delete(draw);
      }
    }
  } finally {
    frame = undefined;
    requestDrawFrame();
  }
}

function addDrawFrame(draw: DrawFrame): () => void {
  drawFrames.add(draw);
  requestDrawFrame();
  return () => {
    drawFrames.delete(draw);
    if (drawFrames.size === 0 && frame !== undefined) {
      cancelAnimationFrame(frame);
      frame = undefined;
    }
  };
}

/** The projection covers the slot through commit and the first unveiled paint. */
export function HandDrawAnimation({ draw }: { draw: ActiveHandDraw }) {
  const shell = useRef<HTMLDivElement>(null);
  const clipLayer = useRef<HTMLDivElement>(null);
  const stripLayer = useRef<HTMLDivElement>(null);
  const faces = useRef<HTMLDivElement>(null);
  const departureBack = useRef<HTMLDivElement>(null);
  const [portal] = useState(() => {
    const host = document.createElement("div");
    host.style.position = "absolute";
    return host;
  });
  const withdrawn = useGameStore((state) => draw.snapshot !== null && drawFaceWithdrawn(state, draw));
  // The board decides whose row the card lands in (see `drawAnchors`), not the viewer's seat.
  const opponentRow = draw.opponentRow === true;
  const [redacted, setRedacted] = useState(false);
  if (withdrawn && !redacted) setRedacted(true);
  const snapshot = withdrawn || redacted ? null : draw.snapshot;
  useLayoutEffect(() => {
    const node = shell.current;
    if (!node) return;
    const { from, to, pace, delayMs, snapshot, startsFaceUp, snapshotSeq, objectId, ownerId } = draw;
    const launchAt = performance.now() + delayMs;
    const duration = CLASSIC_DRAW_FLIGHT_MS * pace;
    const flip = from !== null && snapshot !== null && !startsFaceUp;
    document.body.append(portal);
    node.style.transform = "none";
    const origin = node.getBoundingClientRect();
    let landingAt: number | undefined;
    let missingFrames = 0;
    let parked = false;
    let released = false;
    const fanSettled = createHandSettleTracker(ownerId);
    const paint = (pose: CardPose) => {
      node.style.width = `${pose.w}px`;
      node.style.height = `${pose.h}px`;
      node.style.transform = `translate(${pose.x - pose.w / 2 - origin.left}px, ${pose.y - pose.h / 2 - origin.top}px) rotate(${pose.angleDeg}deg)`;
    };
    // An opponent's life plate stays readable: the card passes under it, as their resting hand does.
    const clipLayerNode = clipLayer.current;
    const paintPlateClip = () => {
      if (!clipLayerNode || !opponentRow) return;
      const plate = document.querySelector<HTMLElement>(`[data-player-hud="${ownerId}"]`);
      const box = plate?.getBoundingClientRect();
      clipLayerNode.style.clipPath = box && box.width > 0 && box.height > 0
        ? `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${box.left}px ${box.top}px, ${box.left}px ${box.bottom}px, ${box.right}px ${box.bottom}px, ${box.right}px ${box.top}px, ${box.left}px ${box.top}px)`
        : "";
    };
    // A split-board seat shows only a strip of its fan: its cards are cut at the strip's edge. The flight
    // is cut there too as it lands, so no pixel it paints disappears when the resting card takes over.
    const stripLayerNode = stripLayer.current;
    const paintStripClip = (progress: number) => {
      if (!stripLayerNode || !opponentRow) return;
      const strip = document.querySelector<HTMLElement>(`[data-opponent-hand-clip="${ownerId}"]`);
      const box = strip?.getBoundingClientRect();
      if (!box || box.width <= 0 || box.height <= 0 || progress <= 0) {
        stripLayerNode.style.clipPath = "";
        return;
      }
      const edge = (open: number) => Math.max(0, open * progress);
      stripLayerNode.style.clipPath = `inset(${edge(box.top)}px ${edge(window.innerWidth - box.right)}px ${edge(window.innerHeight - box.bottom)}px ${edge(box.left)}px)`;
    };
    const tick = (now: number) => {
      const committedSeq = useGameStore.getState().lastCommittedSeq;
      if (released || draw.signal?.aborted) {
        draw.complete();
        return false;
      }
      if (now >= launchAt) {
        node.style.visibility = "visible";
        const t = clamp((now - launchAt) / duration);
        if (departureBack.current) departureBack.current.style.visibility = t < 0.5 ? "inherit" : "hidden";
        if (faces.current && flip) faces.current.style.transform = `rotateY(${180 * (1 - ease(t))}deg)`;
        if (!from) node.style.opacity = String(ease(t));
        if (t < 1 || committedSeq < snapshotSeq) {
          if (parked) return true;
          parked = t >= 1;
          const pose = from ? between(from, to, ease(t)) : to;
          if (from) {
            const lift = Math.sin(Math.PI * t);
            pose.y -= lift * to.h * 0.24;
            pose.w *= 1 + lift * 0.14;
            pose.h *= 1 + lift * 0.14;
          }
          paint(pose);
          paintPlateClip();
          paintStripClip(ease(clamp((t - 0.6) / 0.4)));
        } else {
          const target = drawHandSurface(objectId, ownerId);
          if (target) {
            missingFrames = 0;
            landingAt ??= now;
            const settle = clamp((now - landingAt) / (DRAW_LANDING_MS * pace));
            paint(between(to, measureDrawHandCard(target).pose, ease(settle)));
            paintPlateClip();
            paintStripClip(1);
            // Release only once the whole hand fan has stopped: the engine
            // commit starts a ~150 ms neighbour re-fan that outlasts this landing
            // leg, and handing over early shows the neighbours' settle as a jump.
            // The card's own placeholder covers a pending or failed image; the
            // card must be usable as soon as the flight lands.
            released =
              (settle >= 1 && fanSettled()) ||
              now - landingAt >= (DRAW_LANDING_MS + FAN_SETTLE_MAX_MS) * pace;
          } else {
            released = ++missingFrames >= 3;
          }
          if (released) {
            draw.release();
          }
        }
      }
      return true;
    };
    const stop = addDrawFrame(tick);
    return () => {
      stop();
      portal.remove();
    };
  }, [draw, portal, opponentRow]);

  const back = <CardBackFallback sleeve={draw.endBack ?? draw.startBack} style={fill} />;
  // A face-down card in flight looks like the resting one it becomes: the same back, border and corners.
  const hiddenBack = (
    <CardBackFallback sleeve={draw.endBack ?? draw.startBack} className="rounded-lg border border-gray-600" style={fill} />
  );
  const layerZ = draw.layer === "drawer" ? GAME_Z.mobileHandDrawer + 1
    : draw.layer === "review" ? GAME_Z.modal + 1
    : GAME_Z.handDrag;
  const flight = (
    <div
      ref={stripLayer}
      style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex: layerZ }}
    >
    <div
      ref={clipLayer}
      style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex: layerZ }}
    >
    <div
      ref={shell}
      data-hand-draw-flight
      aria-hidden="true"
      className="rounded-lg shadow-lg"
      style={{
        position: "fixed", left: 0, top: 0, pointerEvents: "none", visibility: "hidden", zIndex: layerZ,
      }}
    >
      <div style={{ ...fill, transform: opponentRow ? OPPONENT_CARD_TURN : undefined }}>
      {snapshot ? (
        <div ref={faces} style={{ ...fill, transformStyle: "preserve-3d" }}>
          <div className="overflow-hidden rounded-lg" style={side}>
            <ResolvedAnimationImage
              snapshot={snapshot}
              alt=""
              size="normal"
              decodingFallback={back}
              fallback={<div className="flex h-full items-center justify-center bg-slate-800 p-1 text-center text-xs text-white">{snapshot.cardName}</div>}
              style={fill}
            />
          </div>
          <div className="overflow-hidden rounded-lg" style={{ ...side, transform: "rotateY(180deg)" }}>
            <CardBackFallback sleeve={draw.startBack} style={fill} />
          </div>
        </div>
      ) : (
        <div className="h-full overflow-hidden rounded-lg">
          {hiddenBack}
          {draw.from && draw.startBack?.seat !== draw.endBack?.seat && (
            <div ref={departureBack} style={{ position: "absolute", inset: 0 }}>
              <CardBackFallback sleeve={draw.startBack} className="rounded-lg border border-gray-600" style={fill} />
            </div>
          )}
        </div>
      )}
      </div>
    </div>
    </div>
    </div>
  );
  return createPortal(flight, portal);
}
