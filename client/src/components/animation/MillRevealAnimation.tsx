import { motion } from "framer-motion";
import { useEffect, useRef } from "react";

import { batchGapMs, type BatchTiming } from "../../animation/batchTiming.ts";
import {
  ResolvedAnimationImage,
  type AnimationImageSnapshot,
} from "./ResolvedAnimationImage.tsx";

export interface MillCard {
  objectId: number;
  snapshot: AnimationImageSnapshot | null;
  colors: string[];
}

interface MillRevealAnimationProps {
  cards: MillCard[];
  /** Where this reveal's first card falls in its step's mill batch. */
  timing: BatchTiming;
  from: { x: number; y: number };
  to: { x: number; y: number };
  /** Scales the flight, and the stagger's base, when presentation runs faster than 1. */
  timeScale?: number;
  onComplete: () => void;
}

const CARD_WIDTH = 80;
const CARD_HEIGHT = 112;
/** The gap between consecutive milled cards, before the step compresses it. */
const MILL_STAGGER_MS = 80;
const FLIGHT_DURATION = 0.35;

function MillCardElement({
  card,
  from,
  to,
  delayMs,
  flightMs,
  isLast,
  onComplete,
}: {
  card: MillCard;
  from: { x: number; y: number };
  to: { x: number; y: number };
  delayMs: number;
  flightMs: number;
  isLast: boolean;
  onComplete: () => void;
}) {
  // `normal`, not `small`: this renders a bare image element with no ladder at
  // CARD_WIDTH 80 (160 device px at DPR 2), so the real 146px asset would
  // upscale. Requesting `normal` keeps this overlay byte-identical to before
  // `small` became a distinct asset.
  const glowColor = card.colors.length > 0
    ? card.colors[0]
    : "#6366f1";
  const delay = delayMs / 1000;

  const midX = (from.x + to.x) / 2;
  const midY = Math.min(from.y, to.y) - 60;

  return (
    <motion.div
      initial={{
        x: from.x - CARD_WIDTH / 2,
        y: from.y - CARD_HEIGHT / 2,
        scale: 0.6,
        opacity: 0,
      }}
      animate={{
        x: [from.x - CARD_WIDTH / 2, midX - CARD_WIDTH / 2, to.x - CARD_WIDTH / 2],
        y: [from.y - CARD_HEIGHT / 2, midY - CARD_HEIGHT / 2, to.y - CARD_HEIGHT / 2],
        scale: [0.6, 1, 0.8],
        opacity: [0, 1, 0],
      }}
      transition={{
        duration: flightMs / 1000,
        delay,
        ease: "easeInOut",
        times: [0, 0.4, 1],
      }}
      onAnimationComplete={isLast ? onComplete : undefined}
      style={{
        position: "fixed",
        left: 0,
        top: 0,
        width: CARD_WIDTH,
        height: CARD_HEIGHT,
        pointerEvents: "none",
        zIndex: 45,
        borderRadius: 6,
        overflow: "hidden",
      }}
    >
      {card.snapshot ? (
        <ResolvedAnimationImage
          snapshot={card.snapshot}
          size="normal"
          alt={card.snapshot.cardName}
          fallback={(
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
              {card.snapshot.cardName}
            </div>
          )}
          style={{ width: "100%", height: "100%", objectFit: "cover" }}
        />
      ) : (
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
        </div>
      )}
      <motion.div
        initial={{ boxShadow: `0 0 4px ${glowColor}33` }}
        animate={{
          boxShadow: [
            `0 0 4px ${glowColor}33`,
            `0 0 16px ${glowColor}99`,
            `0 0 8px ${glowColor}66`,
          ],
        }}
        transition={{ duration: flightMs / 1000, delay, times: [0, 0.4, 1] }}
        style={{
          position: "absolute",
          inset: 0,
          borderRadius: 6,
          pointerEvents: "none",
        }}
      />
    </motion.div>
  );
}

export function MillRevealAnimation({
  cards,
  timing,
  from,
  to,
  timeScale = 1,
  onComplete,
}: MillRevealAnimationProps) {
  const completedRef = useRef(false);
  const displayedCards = cards;
  // One gap, compressed so this batch's last card still leaves inside the
  // step's first half; the rule itself lives in batchTiming.
  const gapMs = batchGapMs(MILL_STAGGER_MS, timing, timeScale);
  const lastIndex = Math.max(0, timing.index + displayedCards.length - 1);
  // Departures count from the step's start. A card presented after its turn
  // leaves at once; one that leaves late flies faster, so it also lands inside
  // the step.
  const elapsedMs = timing.elapsedMs ?? 0;
  const movementOf = (index: number) => {
    const departureMs = Math.max(index * gapMs, elapsedMs);
    return {
      delayMs: departureMs - elapsedMs,
      flightMs: Math.max(
        0,
        Math.min(FLIGHT_DURATION * 1000 * timeScale, timing.stepMs - departureMs),
      ),
    };
  };
  const last = movementOf(lastIndex);
  const expectedMs = last.delayMs + last.flightMs + 500;

  // Safety timeout: if onAnimationComplete never fires, clean up after expected duration + buffer
  useEffect(() => {
    const timer = setTimeout(() => {
      if (!completedRef.current) {
        completedRef.current = true;
        onComplete();
      }
    }, expectedMs);
    return () => clearTimeout(timer);
  }, [onComplete, expectedMs]);

  const handleComplete = () => {
    if (!completedRef.current) {
      completedRef.current = true;
      onComplete();
    }
  };

  return (
    <>
      {displayedCards.map((card, i) => (
        <MillCardElement
          key={`mill-${card.objectId}`}
          card={card}
          from={from}
          to={to}
          {...movementOf(timing.index + i)}
          isLast={i === displayedCards.length - 1}
          onComplete={handleComplete}
        />
      ))}
    </>
  );
}
