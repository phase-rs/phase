import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { drawFaceWithdrawn } from "../../animation/cardDrawFlights.ts";
import { CLASSIC_DRAW_FLIGHT_MS, DRAW_LANDING_MS } from "../../animation/cardFlightTiming.ts";
import type { ActiveHandDraw } from "../../animation/presenters/types.ts";
import { GAME_Z } from "../../constants/ui.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { CARD_IMAGE_REVEAL_MAX_MS } from "../card/DecodedCardImage.tsx";
import { ResolvedAnimationImage } from "./ResolvedAnimationImage.tsx";
import { anonymousDrawHandSurface, drawFaceReady, drawHandSurface, measureDrawHandCard, type CardPose } from "./cardVfx/cardAnchors.ts";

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
const seatHosts = new Map<number, HTMLElement>();
let frame: number | undefined;

function requestDrawFrame() {
  if (frame === undefined && drawFrames.size > 0) frame = requestAnimationFrame(paintDrawFrame);
}

function paintDrawFrame(now: number) {
  try {
    // All draws in one seat share this frame's host lookup.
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
    seatHosts.clear();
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

/** The stacking context a flight lands in. Opponent fans are clipped to their
 * seat's peek window, so their flights paint inside that same clip. */
function drawHost({ layer, ownerId }: Pick<ActiveHandDraw, "layer" | "ownerId">): HTMLElement {
  if (layer !== "opponent") return document.body;
  const hand = document.querySelector(`[data-opponent-hand="${ownerId}"]`);
  return (hand && (
    document.querySelector<HTMLElement>(`[data-opponent-draw-host="${ownerId}"]`)
    ?? hand.closest<HTMLElement>('[data-flex-zone="opp-row"]')
  )) ?? document.body;
}

/** The projection covers the slot through commit and the first unveiled paint. */
export function HandDrawAnimation({ draw }: { draw: ActiveHandDraw }) {
  const shell = useRef<HTMLDivElement>(null);
  const faces = useRef<HTMLDivElement>(null);
  const departureBack = useRef<HTMLDivElement>(null);
  // React always portals into this element, even if its seat host is removed.
  const [portal] = useState(() => {
    const host = document.createElement("div");
    host.style.position = "absolute"; // Never take a track in the split hand's grid.
    return host;
  });
  const withdrawn = useGameStore((state) => draw.snapshot !== null && drawFaceWithdrawn(state, draw));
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
    let host = drawHost(draw);
    let origin = { left: 0, top: 0 };
    // The board column contains its painting, so a flight inside it is laid out
    // from that column's corner, while every pose is in viewport coordinates.
    const mount = (next: HTMLElement) => {
      host = next;
      host.append(portal);
      node.style.transform = "none";
      origin = node.getBoundingClientRect();
    };
    mount(host);
    let committedAt: number | undefined;
    let landingAt: number | undefined;
    let missingFrames = 0;
    let parked = false;
    let released = false;
    const paint = (pose: CardPose) => {
      node.style.width = `${pose.w}px`;
      node.style.height = `${pose.h}px`;
      node.style.transform = `translate(${pose.x - pose.w / 2 - origin.left}px, ${pose.y - pose.h / 2 - origin.top}px) rotate(${pose.angleDeg}deg)`;
    };
    const tick = (now: number) => {
      const committedSeq = useGameStore.getState().lastCommittedSeq;
      if (released || draw.signal?.aborted || (draw.handIndex !== undefined && committedSeq > snapshotSeq)) {
        draw.complete();
        return false;
      }
      if (host !== document.body) {
        let current = seatHosts.get(ownerId);
        if (!current) seatHosts.set(ownerId, current = drawHost(draw));
        if (host !== current) {
          // The old flight path need not fit the new seat's clip. Keep it in
          // viewport space until it can aim at the real post-commit card.
          mount(document.body);
        }
      }
      if (now >= launchAt) {
        node.style.visibility = "visible";
        const t = clamp((now - launchAt) / duration);
        if (t >= 1 && host.hasAttribute("data-opponent-draw-host") && portal.parentElement === host) {
          // Travel can cross the seat below the header; the parked and landing
          // card must paint only inside the same peek window as the real fan.
          host.parentElement?.querySelector(`[data-opponent-draw-landing="${ownerId}"]`)?.append(portal);
        }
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
        } else {
          committedAt ??= now;
          const target = draw.handIndex === undefined
            ? drawHandSurface(objectId, ownerId)
            : anonymousDrawHandSurface(ownerId, draw.handIndex);
          if (target) {
            missingFrames = 0;
            landingAt ??= now;
            const settle = clamp((now - landingAt) / (DRAW_LANDING_MS * pace));
            paint(between(to, measureDrawHandCard(target).pose, ease(settle)));
            // The opening-hand review keeps its own loading face: its Keep and
            // Mulligan buttons wait for this release, never for the art.
            released = settle >= 1 && (draw.handIndex !== undefined || draw.layer === "review" || drawFaceReady(target)
              || now - committedAt >= CARD_IMAGE_REVEAL_MAX_MS);
          } else {
            released = ++missingFrames >= 3;
          }
          if (released) draw.release();
        }
      }
      return true;
    };
    const stop = addDrawFrame(tick);
    return () => {
      stop();
      portal.remove();
    };
  }, [draw, portal]);

  const back = <CardBackFallback sleeve={draw.endBack ?? draw.startBack} style={fill} />;
  const flight = (
    <div
      ref={shell}
      data-hand-draw-flight
      aria-hidden="true"
      className="rounded-lg shadow-lg"
      style={{
        position: "fixed", left: 0, top: 0, pointerEvents: "none", visibility: "hidden",
        zIndex: draw.layer === "drawer" ? GAME_Z.mobileHandDrawer + 1
          : draw.layer === "review" ? GAME_Z.modal + 1
          : GAME_Z.handDrag,
      }}
    >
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
          {back}
          {draw.from && draw.startBack?.seat !== draw.endBack?.seat && (
            <div ref={departureBack} style={{ position: "absolute", inset: 0 }}>
              <CardBackFallback sleeve={draw.startBack} className="rounded-lg" style={fill} />
            </div>
          )}
        </div>
      )}
    </div>
  );
  return createPortal(flight, portal);
}
