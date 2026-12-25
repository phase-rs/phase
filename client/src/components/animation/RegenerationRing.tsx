import { type CSSProperties, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  getRegenerationRingsSnapshot,
  REGENERATION_RING_GAP_PX,
  REGENERATION_RING_STROKE_PX,
  type RegenerationRingCue,
} from "../../animation/regenerationRings.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { permanentSurface, viewportCardPose, type CardPose } from "./cardVfx/cardAnchors.ts";

const RING_PAD = REGENERATION_RING_GAP_PX + REGENERATION_RING_STROKE_PX;
const RING_RADIUS = 10;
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

/** How wide the card will be on screen once it rests, which the upright word must fit.
 *  Layout size times the seat's zoom ignores the row and tap transforms still running;
 *  a card resting a quarter turned offers its height. */
function restingRoom(card: HTMLElement, pose: CardPose): number {
  const quarter = Math.abs(Number(card.dataset.tapAngle ?? 0) % 180) > 45;
  let zoom = 1;
  for (let node: Element | null = card; node; node = node.parentElement) {
    zoom *= Number(getComputedStyle(node).zoom) || 1;
  }
  const layout = quarter ? card.offsetHeight : card.offsetWidth;
  return layout ? layout * zoom : quarter ? pose.h : pose.w;
}

/** Measures the word once, as soon as it is in the document, and keeps the answer. */
function wordFits(
  chip: HTMLDivElement | null,
  room: number,
  answer: { current: boolean | null },
): boolean {
  if (answer.current === null && chip) answer.current = chip.offsetWidth + CHIP_MARGIN_PX * 2 <= room;
  return answer.current === true;
}

/** A collapsed pile's one card stands in for every member: only the first of
 *  them that has a ring draws it, so the rings do not stack. */
function drawsFor(card: Element, objectId: number): boolean {
  const grouped = card.getAttribute("data-grouped-ids")?.split(" ");
  if (!grouped) return true;
  const first = getRegenerationRingsSnapshot().find((cue) => grouped.includes(String(cue.objectId)));
  return !first || first.objectId === objectId;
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
  const shownRef = useRef(false);
  // The card's room for the word as it will rest, and whether the word fits it: both
  // settled once, when the ring starts, so the word never appears or leaves mid-effect.
  const restRoomRef = useRef(0);
  const chipFitsRef = useRef<boolean | null>(null);
  const reduceMotionRef = useRef(reduceMotion);
  reduceMotionRef.current = reduceMotion;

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
      const card = permanentSurface(cue.objectId);
      const onBattlefield = useGameStore.getState().gameState?.battlefield.includes(cue.objectId) === true;
      // A veiled card keeps its layout while an effect stands in for it; a ring there
      // would circle nothing.
      const pose = card && onBattlefield && getComputedStyle(card).visibility !== "hidden"
        && drawsFor(card, cue.objectId)
        ? viewportCardPose(card)
        : null;
      if (!pose) {
        if (shownRef.current) {
          shownRef.current = false;
          poseRef.current = null;
          setMounted(false);
        }
        raf = requestAnimationFrame(tick);
        return;
      }
      poseRef.current = pose;
      restRoomRef.current ||= restingRoom(card as HTMLElement, pose);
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
          wordFits(chipRef.current, restRoomRef.current, chipFitsRef),
          reduceMotionRef.current,
        );
      }
      raf = requestAnimationFrame(tick);
    };
    restRoomRef.current = 0;
    chipFitsRef.current = null;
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
      wordFits(chipRef.current, restRoomRef.current, chipFitsRef),
      reduceMotion,
    );
  }, [mounted, cue, reduceMotion]);

  if (!mounted) return null;
  return (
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
  );
}
