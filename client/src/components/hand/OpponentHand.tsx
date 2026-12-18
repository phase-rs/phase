import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { useMemo } from "react";
import { anonymousDrawKey } from "../../animation/cardDrawFlights.ts";
import { motion, AnimatePresence, useIsPresent, useReducedMotion } from "framer-motion";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { useObjectBack } from "../../hooks/useObjectBack.ts";

import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import type { GameObject, ObjectId, PlayerId } from "../../adapter/types.ts";
import { getOpponentIds, resolveFocusedOpponent } from "../../viewmodel/gameStateView.ts";
import {
  OPPONENT_HAND_VERTICAL_SCALE,
  OPPONENT_HAND_BADGE_CLASS,
  OPPONENT_HAND_BADGE_THRESHOLD,
  handFanGeometry,
  handFanVerticalMetrics,
  opponentHandFanSizingStyle,
} from "./handFanPresentation.ts";

interface OpponentHandProps {
  playerId?: PlayerId;
  layout?: "default" | "split";
}

export function OpponentHand({ playerId, layout = "default" }: OpponentHandProps) {
  const myId = usePerspectivePlayerId();
  const isCompactHeight = useIsCompactHeight();
  const focusedOpponent = useUiStore((s) => s.focusedOpponent);
  const gameState = useGameStore((s) => s.gameState);
  const snapshotSeq = useGameStore((s) => s.lastCommittedSeq);
  const players = useGameStore((s) => s.gameState?.players);
  const opponents = useMemo(() => {
    return getOpponentIds(gameState ?? null, myId);
  }, [gameState, myId]);
  const opponentId =
    playerId
    ?? resolveFocusedOpponent(focusedOpponent, opponents)
    ?? (myId === 0 ? 1 : 0);
  const opponent = players?.[opponentId];
  const objects = useGameStore((s) => s.gameState?.objects);

  if (!opponent) return null;

  const cardCount = opponent.hand.length;
  const isSplitLayout = layout === "split";
  const verticalMetrics = handFanVerticalMetrics(
    isCompactHeight,
    OPPONENT_HAND_VERTICAL_SCALE,
  );
  const fan = handFanGeometry(
    cardCount,
    "--opponent-hand-card-w",
    verticalMetrics.arcScale,
  );

  // Mirror the player's shallow bottom ribbon across the top edge: same arc
  // depth and tilt magnitude, with signs reversed so the hand opens downward.
  const minHeightClass = isSplitLayout
    ? "min-h-[calc(var(--card-h)*0.55)]"
    : isCompactHeight ? "min-h-[32px]" : "min-h-[calc(var(--card-h)*0.7)]";

  return (
    <div
      data-opponent-hand={opponentId}
      data-draw-hand={opponentId}
      className={`relative flex items-start justify-center overflow-visible ${isSplitLayout ? "px-1 pb-0" : "px-4 pb-1"} ${minHeightClass}`}
      style={
        {
          perspective: "800px",
          ...opponentHandFanSizingStyle(),
        } as React.CSSProperties
      }
    >
      <AnimatePresence>
        {opponent.hand.map((id, i) => {
          const obj = objects ? objects[id] : null;
          // The engine owns hidden-card disclosure (including the sandbox
          // "Show AI Hand" reveal); render a face only when it says so.
          const showFace = obj?.display_visible_to_viewer ?? false;
          const arcOffset = fan.arc(i);

          return (
            <OpponentHandCard
              key={id}
              id={id}
              ownerId={opponentId}
              snapshotSeq={snapshotSeq}
              index={i}
              rotation={-fan.rotation(i)}
              arcOffset={arcOffset}
              y={-(verticalMetrics.restingY + arcOffset)}
              marginLeft={i > 0 ? fan.overlap : undefined}
              card={showFace ? obj ?? null : null}
            />
          );
        })}
      </AnimatePresence>
      {cardCount > OPPONENT_HAND_BADGE_THRESHOLD && (
        <span className={OPPONENT_HAND_BADGE_CLASS}>
          {cardCount}
        </span>
      )}
    </div>
  );
}

interface OpponentHandCardProps {
  id: ObjectId;
  ownerId: PlayerId;
  snapshotSeq: number;
  index: number;
  rotation: number;
  arcOffset: number;
  y: number;
  marginLeft: string | undefined;
  card: GameObject | null;
}

function OpponentHandCard({ id, ownerId, snapshotSeq, index, rotation, arcOffset, y, marginLeft, card }: OpponentHandCardProps) {
  const isPresent = useIsPresent();
  const flightHidden = useFlightVeil(id, "hand", isPresent ? anonymousDrawKey(ownerId, index) : undefined, snapshotSeq);
  const reduceMotion = useReducedMotion();
  const instantDraws = usePreferencesStore((s) => s.animationSpeedMultiplier <= 0);

  return (
    <motion.div
      initial={flightHidden || reduceMotion || instantDraws ? false : { opacity: 0, y: -60 }}
      animate={{ opacity: 1, y, rotate: rotation }}
      exit={{ opacity: 0, y: -60 }}
      transition={{ delay: index * 0.03, duration: 0.25 }}
      style={{ marginLeft, zIndex: index, visibility: flightHidden ? "hidden" : undefined }}
      className="relative"
      data-opponent-hand-card={id}
      data-draw-hand-card={id}
      data-draw-hand-slot={isPresent ? index : undefined}
      data-hand-rotation={rotation}
      data-hand-arc={arcOffset}
    >
      <OpponentCardThumbnail cardId={id} card={card} foilHidden={flightHidden} />
    </motion.div>
  );
}

const cardStyle = {
  width: "var(--opponent-hand-card-w)",
  height: "var(--opponent-hand-card-h)",
  transform: "rotate(180deg)",
} as const;

/** Renders a single opponent hand card — face or back, same sizing either way. */
function HiddenOpponentCardThumbnail({ cardId }: { cardId: ObjectId }) {
  const sleeve = useObjectBack(cardId);
  return <CardBackFallback sleeve={sleeve} className="rounded-lg border border-gray-600 shadow-md" style={cardStyle} />;
}

function VisibleOpponentCardThumbnail({ cardId, card, foilHidden }: { cardId: ObjectId; card: GameObject; foilHidden: boolean }) {
  const { src, rungs, advanceFailedSource, ownerFace } = useCardImage(card.name, {
    size: "small",
    oracleId: card.printed_ref?.oracle_id,
    faceName: card.printed_ref?.face_name,
    ownerPrinting: card.printing,
    isToken: card.display_source === "Token",
    tokenImageRef: card.token_image_ref,
  });
  const { handlers: hoverHandlers } = useCardHover(cardId);

  if (src) {
    return (
      <CardFoilImage
        ownerFace={ownerFace}
        foilHidden={foilHidden}
        foilObjectId={cardId}
        src={src}
        {...getCardImageSrcSetProps(src, rungs)}
        alt={card.name}
        // `pointer-events-auto` so the card is the hit-test target even when an
        // ancestor opts out of pointer events (the split-seat fan wrapper does,
        // so gaps between cards fall through to the seat header beneath). In the
        // default layout the ancestor chain is already interactive, so this is a
        // no-op there.
        className="pointer-events-auto rounded-lg border border-gray-600 shadow-md object-cover"
        style={cardStyle}
        draggable={false}
        {...hoverHandlers}
        onError={() => advanceFailedSource?.(src)}
      />
    );
  }

  return (
    <div
      role="img"
      aria-label={card.name}
      className="flex items-center justify-center rounded-lg border border-gray-600 bg-gray-700 text-xs text-gray-200 shadow-md"
      style={cardStyle}
      {...hoverHandlers}
    >
      {card.name}
    </div>
  );
}

/** Renders a single opponent hand card — face or back, same sizing either way. */
function OpponentCardThumbnail({ cardId, card, foilHidden }: { cardId: ObjectId; card: GameObject | null; foilHidden: boolean }) {
  return card
    ? <VisibleOpponentCardThumbnail cardId={cardId} card={card} foilHidden={foilHidden} />
    : <HiddenOpponentCardThumbnail cardId={cardId} />;
}
