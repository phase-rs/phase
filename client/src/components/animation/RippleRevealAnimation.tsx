import { motion } from "framer-motion";
import { useEffect, useRef } from "react";

import type { LayerFrame } from "../../animation/presenters/types.ts";
import { ResolvedAnimationImage } from "./ResolvedAnimationImage.tsx";
import type { MillCard } from "./MillRevealAnimation.tsx";

interface RippleRevealAnimationProps {
  cards: MillCard[];
  /** Origin the fan flies out from (the revealing player's library pile). */
  from: { x: number; y: number };
  /** The presenting layer's box, which the fan must stay inside. Omitted or
   *  null reads the window, the fan's pre-existing frame. */
  frame?: LayerFrame | null;
  /** Compresses the stagger, flight and hold with the step when presentation runs faster than 1. */
  timeScale?: number;
  onComplete: () => void;
}

const CARD_WIDTH = 88;
const CARD_HEIGHT = 123;
const CARD_GAP = 12;
/** Gap kept between the fan and the layer's edges. */
const FRAME_INSET_PX = 8;
const STAGGER_MS = 70;
const FLIGHT_DURATION = 0.32;
const HOLD_MS = 1200;

/** The fan's row, fitted inside `frame`: cards shrink uniformly until the whole
 *  row — five cards need 488px at full size — fits the board, and the row stays
 *  inside the box vertically on a short screen. Layer coordinates. */
export function rippleFanLayout(cardCount: number, frame: LayerFrame | null) {
  const box =
    frame ??
    {
      left: 0,
      top: 0,
      width: typeof window !== "undefined" ? window.innerWidth : 640,
      height: typeof window !== "undefined" ? window.innerHeight : 480,
    };
  const naturalSpan = cardCount * CARD_WIDTH + Math.max(0, cardCount - 1) * CARD_GAP;
  const usableWidth = Math.max(CARD_WIDTH, box.width - FRAME_INSET_PX * 2);
  const fit = Math.min(1, usableWidth / naturalSpan);
  const cardWidth = CARD_WIDTH * fit;
  const cardHeight = CARD_HEIGHT * fit;
  const gap = CARD_GAP * fit;
  const span = cardCount * cardWidth + Math.max(0, cardCount - 1) * gap;
  const rowY = Math.min(
    Math.max(box.height * 0.3, cardHeight / 2 + FRAME_INSET_PX),
    Math.max(cardHeight / 2 + FRAME_INSET_PX, box.height - cardHeight / 2 - FRAME_INSET_PX),
  );
  return {
    cardWidth,
    cardHeight,
    gap,
    startX: (box.width - span) / 2 + cardWidth / 2,
    rowY,
  };
}

function RippleCardElement({
  card,
  from,
  target,
  width,
  height,
  index,
  isLast,
  timeScale,
  onComplete,
}: {
  card: MillCard;
  from: { x: number; y: number };
  target: { x: number; y: number };
  width: number;
  height: number;
  index: number;
  isLast: boolean;
  timeScale: number;
  onComplete: () => void;
}) {
  const glowColor = card.colors.length > 0 ? card.colors[0] : "#f59e0b";
  const delay = index * (STAGGER_MS / 1000) * timeScale;
  const holdSeconds = HOLD_MS / 1000;
  const totalSeconds = (FLIGHT_DURATION + holdSeconds) * timeScale;

  return (
    <motion.div
      initial={{
        x: from.x - width / 2,
        y: from.y - height / 2,
        scale: 0.5,
        opacity: 0,
      }}
      animate={{
        x: [
          from.x - width / 2,
          target.x - width / 2,
          target.x - width / 2,
          target.x - width / 2,
        ],
        y: [
          from.y - height / 2,
          target.y - height / 2,
          target.y - height / 2,
          target.y - height / 2,
        ],
        scale: [0.5, 1, 1, 0.85],
        opacity: [0, 1, 1, 0],
      }}
      transition={{
        duration: totalSeconds,
        delay,
        ease: "easeInOut",
        times: [0, FLIGHT_DURATION / (FLIGHT_DURATION + holdSeconds), 0.9, 1],
      }}
      onAnimationComplete={isLast ? onComplete : undefined}
      style={{
        position: "fixed",
        left: 0,
        top: 0,
        width,
        height,
        pointerEvents: "none",
        zIndex: 46,
        borderRadius: 7,
        overflow: "hidden",
        boxShadow: `0 0 14px ${glowColor}88, 0 4px 18px rgba(0,0,0,0.55)`,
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
                backgroundColor: "rgba(0,0,0,0.75)",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                color: "white",
                fontSize: "0.62rem",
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
            backgroundColor: "rgba(0,0,0,0.75)",
          }}
        />
      )}
    </motion.div>
  );
}

/**
 * CR 702.60a + CR 701.20b: Ripple reveals the top N cards of the revealing
 * player's library WITHOUT moving them. This overlay fans those cards out from
 * the library pile, holds them face-up for every player to read, then fades —
 * the transient counterpart to `RevealOverlay`'s persistent strip (which only
 * renders while the same-named free-cast offer is open).
 *
 * Modeled on `MillRevealAnimation` but ends in a centered hold + fade rather
 * than a flight into the graveyard.
 */
export function RippleRevealAnimation({
  cards,
  from,
  frame = null,
  timeScale = 1,
  onComplete,
}: RippleRevealAnimationProps) {
  const completedRef = useRef(false);
  const displayedCards = cards;
  // A non-positive scale is instant: there is no wall-clock duration to divide
  // by, and no frame worth presenting.
  const instant = timeScale <= 0;

  useEffect(() => {
    if (instant) {
      if (!completedRef.current) {
        completedRef.current = true;
        onComplete();
      }
      return;
    }
    // Every part of the fan — stagger, flight, hold and the safety buffer —
    // scales together, so the picture is the same, only sooner.
    const expectedMs =
      ((displayedCards.length - 1) * STAGGER_MS + FLIGHT_DURATION * 1000 + HOLD_MS + 500) * timeScale;
    const timer = setTimeout(() => {
      if (!completedRef.current) {
        completedRef.current = true;
        onComplete();
      }
    }, expectedMs);
    return () => clearTimeout(timer);
  }, [displayedCards.length, instant, onComplete, timeScale]);

  const handleComplete = () => {
    if (!completedRef.current) {
      completedRef.current = true;
      onComplete();
    }
  };

  if (instant) return null;

  const layout = rippleFanLayout(displayedCards.length, frame);

  return (
    <>
      {displayedCards.map((card, i) => (
        <RippleCardElement
          key={`ripple-${card.objectId}`}
          card={card}
          from={from}
          target={{
            x: layout.startX + i * (layout.cardWidth + layout.gap),
            y: layout.rowY,
          }}
          width={layout.cardWidth}
          height={layout.cardHeight}
          index={i}
          isLast={i === displayedCards.length - 1}
          timeScale={timeScale}
          onComplete={handleComplete}
        />
      ))}
    </>
  );
}
