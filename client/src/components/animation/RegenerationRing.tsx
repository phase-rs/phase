import { type CSSProperties, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { GameState } from "../../adapter/types.ts";
import {
  getRegenerationRingsSnapshot,
  REGENERATION_RING_GAP_PX,
  REGENERATION_RING_STROKE_PX,
  type RegenerationRingCue,
} from "../../animation/regenerationRings.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { scrollportClip, type PresentingBounds } from "../../utils/visibleRect.ts";
import { firstRendered, permanentSurface, viewportCardPose, type CardPose } from "./cardVfx/cardAnchors.ts";

const RING_PAD = REGENERATION_RING_GAP_PX + REGENERATION_RING_STROKE_PX;
const RING_RADIUS = 10;
/** Above the hit flash (ParticleCanvas, 55) so the word stays readable, below the damage numbers (60). */
const RING_Z = 56;
/** Above an open battlefield drawer (58), for a card that is shown in it. */
const DRAWER_RING_Z = 59;
/** Above an open attachment fan (120), for a card that is spread out in it. */
const FAN_RING_Z = 121;

/** The layer one ring stacks in. It covers the viewport, so its clip is in viewport coordinates
 *  and holds for a turned ring as well. */
const LAYER_STYLE: CSSProperties = { position: "fixed", inset: 0, pointerEvents: "none", zIndex: RING_Z };

/** Where one ring stacks, and what of it may show. */
interface RingLayer {
  zIndex: number;
  clip?: PresentingBounds;
}

function layerFor(card: Element, box: PresentingBounds, clip: PresentingBounds): RingLayer {
  if (card.closest("[data-attachment-fan]")) return { zIndex: FAN_RING_Z };
  if (card.closest("[data-battlefield-drawer]")) return { zIndex: DRAWER_RING_Z, clip };
  // Keep the whole ring around an uncut card, even in a tight row.
  const cut = box.top < clip.top || box.bottom > clip.bottom || box.left < clip.left || box.right > clip.right;
  return { zIndex: RING_Z, clip: cut ? clip : undefined };
}
/** Clear card the word needs on each side; a card without that room wears the ring alone. */
const CHIP_MARGIN_PX = 2;

const ROOT_STYLE: CSSProperties = {
  position: "fixed",
  pointerEvents: "none",
  transformOrigin: "50% 50%",
  opacity: 0,
  willChange: "left, top, width, height, transform, opacity",
};
const SVG_STYLE: CSSProperties = {
  position: "absolute",
  inset: 0,
  width: "100%",
  height: "100%",
  overflow: "visible",
  filter: "drop-shadow(0 0 4px #22c55e) drop-shadow(0 0 10px rgba(34,197,94,0.55))",
};
const CHIP_STYLE: CSSProperties = {
  position: "absolute",
  left: "50%",
  top: "50%",
  transform: "translate(-50%, -50%)",
  padding: "2px 4px",
  border: "1px solid #86efac",
  borderRadius: 9999,
  background: "#14532d",
  color: "#dcfce7",
  fontSize: 11,
  fontWeight: 600,
  lineHeight: "15px",
  whiteSpace: "nowrap",
  pointerEvents: "none",
};

function paintRing(
  node: HTMLDivElement,
  stroke: SVGRectElement | null,
  chip: HTMLDivElement | null,
  pose: CardPose,
  elapsed: number,
  durationMs: number,
  chipFits: boolean,
  reduceMotion: boolean,
  layer: RingLayer,
): void {
  const width = pose.w + RING_PAD * 2;
  const height = pose.h + RING_PAD * 2;
  node.style.left = `${pose.x - width / 2}px`;
  node.style.top = `${pose.y - height / 2}px`;
  node.style.width = `${width}px`;
  node.style.height = `${height}px`;
  node.style.transform = `rotate(${pose.angleDeg}deg)`;

  const half = durationMs * 0.5;
  const progress = reduceMotion ? 1 : Math.min(1, Math.max(0, elapsed / half));
  const fadeStart = durationMs * 0.75;
  const fadeMs = Math.max(1, durationMs * 0.25);
  const opacity = elapsed <= fadeStart ? 1 : Math.max(0, 1 - (elapsed - fadeStart) / fadeMs);
  node.style.opacity = String(opacity);
  if (node.parentElement) {
    node.parentElement.style.zIndex = String(layer.zIndex);
    const clip = layer.clip;
    node.parentElement.style.clipPath = clip
      ? `inset(${clip.top}px ${window.innerWidth - clip.right}px ${window.innerHeight - clip.bottom}px ${clip.left}px)`
      : "";
  }

  if (stroke) {
    stroke.setAttribute("x", String(REGENERATION_RING_STROKE_PX / 2));
    stroke.setAttribute("y", String(REGENERATION_RING_STROKE_PX / 2));
    stroke.setAttribute("width", String(Math.max(0, width - REGENERATION_RING_STROKE_PX)));
    stroke.setAttribute("height", String(Math.max(0, height - REGENERATION_RING_STROKE_PX)));
    stroke.setAttribute("rx", String(RING_RADIUS));
    stroke.style.strokeDashoffset = String(1 - progress);
  }
  if (chip) {
    chip.style.display = chipFits ? "" : "none";
    chip.style.transform = `translate(-50%, -50%) rotate(${-pose.angleDeg}deg)`;
    // The word fades in while the ring draws, and out with it.
    chip.style.opacity = String(Math.min(1, Math.max(0, elapsed / (durationMs * 0.2))));
  }
}

/** Whether the upright word lies inside the card as painted now, turn and scale
 *  included, with `margin` to spare at each end. */
function wordFits(chip: { width: number; height: number }, { w, h, angleDeg }: CardPose, margin: number): boolean {
  const cos = Math.abs(Math.cos((angleDeg * Math.PI) / 180));
  const sin = Math.abs(Math.sin((angleDeg * Math.PI) / 180));
  const half = chip.width / 2 + margin;
  return half * cos + (chip.height / 2) * sin <= w / 2 && half * sin + (chip.height / 2) * cos <= h / 2;
}

/** The card to circle. An open attachment fan or drawer lies over the board, so
 *  a card shown there is taken from there. */
function ringSurface(objectId: number): HTMLElement | null {
  return firstRendered(`[data-attachment-fan] [data-object-id="${objectId}"]`)
    ?? firstRendered(`[data-battlefield-drawer] [data-permanent-card="${objectId}"]`)
    ?? firstRendered(`[data-battlefield-drawer] [data-permanent-card][data-grouped-ids~="${objectId}"]`)
    ?? permanentSurface(objectId);
}

/** Whether any of the card shows through the scroll boxes around it. */
function inView(box: PresentingBounds, clip: PresentingBounds): boolean {
  return box.right > clip.left && box.left < clip.right && box.bottom > clip.top && box.top < clip.bottom;
}

/** A collapsed pile's one card stands in for every member: only the first of
 *  them that has a ring draws it, so the rings do not stack. */
function drawsFor(card: Element, cue: RegenerationRingCue, state: GameState | null): boolean {
  const grouped = card.getAttribute("data-grouped-ids")?.split(" ");
  if (!grouped) return true;
  const first = getRegenerationRingsSnapshot().find((member) =>
    grouped.includes(String(member.objectId)) && isCurrentPermanent(member, state));
  return first === undefined || first === cue;
}

function isCurrentPermanent(cue: RegenerationRingCue, state: GameState | null): boolean {
  const object = state?.objects[cue.objectId];
  return object?.zone === "Battlefield" && (object.incarnation ?? 0) === cue.incarnation;
}

/**
 * One regenerated permanent's ring and chip. The card is measured every frame
 * through `cardAnchors`, so the ring follows its tapped, tilted, scaled,
 * piled or sliding painted pose. Nothing is drawn while the card is absent,
 * veiled, off screen, or no longer on the battlefield. Never reads or names the card.
 */
export function RegenerationRing({ cue, reduceMotion }: { cue: RegenerationRingCue; reduceMotion: boolean }) {
  const { t } = useTranslation("game");
  const [mounted, setMounted] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const strokeRef = useRef<SVGRectElement>(null);
  const chipRef = useRef<HTMLDivElement>(null);
  const poseRef = useRef<CardPose | null>(null);
  const layerRef = useRef<RingLayer>({ zIndex: RING_Z });
  const shownRef = useRef(false);
  // The word's own size, read while it is laid out, and whether it shows.
  const chipSizeRef = useRef<{ width: number; height: number } | null>(null);
  const chipShownRef = useRef(false);
  const reduceMotionRef = useRef(reduceMotion);
  reduceMotionRef.current = reduceMotion;

  // The word needs its margin to appear and leaves only once it no longer lies on the
  // card at all, so a card turning past the edge of the rule does not blink it.
  const chipFitsNow = (pose: CardPose): boolean => {
    const chip = chipRef.current;
    if (!chipSizeRef.current && chip?.offsetWidth) {
      const { width, height } = chip.getBoundingClientRect();
      chipSizeRef.current = { width: width || chip.offsetWidth, height: height || chip.offsetHeight };
    }
    const size = chipSizeRef.current;
    const clip = layerRef.current.clip;
    chipShownRef.current = !!size && wordFits(size, pose, chipShownRef.current ? 0 : CHIP_MARGIN_PX)
      && (!clip || (pose.x - size.width / 2 >= clip.left && pose.x + size.width / 2 <= clip.right
        && pose.y - size.height / 2 >= clip.top && pose.y + size.height / 2 <= clip.bottom));
    return chipShownRef.current;
  };

  useEffect(() => {
    let alive = true;
    let raf = 0;
    const tick = () => {
      if (!alive) return;
      const elapsed = performance.now() - cue.startedAt;
      if (elapsed >= cue.durationMs) {
        if (shownRef.current) {
          if (rootRef.current) rootRef.current.style.opacity = "0";
          shownRef.current = false;
          poseRef.current = null;
          setMounted(false);
        }
        return;
      }
      const state = useGameStore.getState().gameState;
      const card = isCurrentPermanent(cue, state) ? ringSurface(cue.objectId) : null;
      // A veiled card keeps its layout while an effect stands in for it; a ring there
      // would circle nothing.
      let pose: CardPose | null = null;
      if (card && getComputedStyle(card).visibility !== "hidden" && drawsFor(card, cue, state)) {
        const box = card.getBoundingClientRect();
        const clip = scrollportClip(card);
        if (inView(box, clip)) {
          pose = viewportCardPose(card);
          layerRef.current = layerFor(card, box, clip);
        }
      }
      if (!pose) {
        if (shownRef.current) {
          if (rootRef.current) rootRef.current.style.opacity = "0";
          shownRef.current = false;
          poseRef.current = null;
          setMounted(false);
        }
        raf = requestAnimationFrame(tick);
        return;
      }
      poseRef.current = pose;
      if (!shownRef.current) {
        shownRef.current = true;
        setMounted(true);
        raf = requestAnimationFrame(tick);
        return;
      }
      if (rootRef.current) {
        paintRing(
          rootRef.current,
          strokeRef.current,
          chipRef.current,
          pose,
          elapsed,
          cue.durationMs,
          chipFitsNow(pose),
          reduceMotionRef.current,
          layerRef.current,
        );
      }
      raf = requestAnimationFrame(tick);
    };
    chipSizeRef.current = null;
    chipShownRef.current = false;
    raf = requestAnimationFrame(tick);
    return () => {
      alive = false;
      cancelAnimationFrame(raf);
    };
  }, [cue]);

  useLayoutEffect(() => {
    const pose = poseRef.current;
    if (!mounted || !rootRef.current || !pose) return;
    paintRing(
      rootRef.current,
      strokeRef.current,
      chipRef.current,
      pose,
      performance.now() - cue.startedAt,
      cue.durationMs,
      chipFitsNow(pose),
      reduceMotion,
      layerRef.current,
    );
  }, [mounted, cue, reduceMotion]);

  if (!mounted) return null;
  return (
    <div style={LAYER_STYLE}>
      <div ref={rootRef} data-regeneration-ring="" aria-hidden="true" style={ROOT_STYLE}>
        <svg aria-hidden="true" focusable="false" style={SVG_STYLE}>
          <rect
            ref={strokeRef}
            x={REGENERATION_RING_STROKE_PX / 2}
            y={REGENERATION_RING_STROKE_PX / 2}
            rx={RING_RADIUS}
            fill="none"
            stroke="#4ade80"
            strokeWidth={REGENERATION_RING_STROKE_PX}
            strokeLinecap="round"
            pathLength={1}
            strokeDasharray="1"
            strokeDashoffset={reduceMotion ? 0 : 1}
          />
        </svg>
        <div ref={chipRef} data-regeneration-chip="" style={CHIP_STYLE}>
          {`↻ ${t("animation.regenerated")}`}
        </div>
      </div>
    </div>
  );
}
