import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { useTranslation } from "react-i18next";

import type { GameObject } from "../../adapter/types.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { getWaitingForObjectChoiceIds, resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import { delveActionsForObject } from "../../viewmodel/cardActionChoice.ts";
import { TARGET_MARK, TARGET_MARK_GLIDE, TARGET_MARK_REST } from "../../viewmodel/boardAffordance.ts";
import { CASTABLE_AFFORDANCE_ACTIVE } from "../../viewmodel/castableAffordance.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";

const EMPTY: readonly number[] = [];

interface GraveyardPileProps {
  playerId: number;
  onClick: (launcher: HTMLButtonElement) => void;
  size?: { width: string; height: string };
}

function TopCard({ object }: { object: GameObject }) {
  // Resolve via the engine's printed_ref (oracle_id + face) like every other
  // object-rendering surface — name-only lookup fails for DFC / transformed /
  // back-face cards (e.g. a transformed planeswalker) and would show the empty
  // placeholder instead of the card art.
  const imageProps = objectImageProps(object);
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(imageProps.cardName, {
    size: "normal",
    faceIndex: imageProps.faceIndex,
    isToken: imageProps.isToken,
    tokenFilters: imageProps.tokenFilters,
    tokenImageRef: imageProps.tokenImageRef,
    oracleId: imageProps.oracleId,
    faceName: imageProps.faceName,
    ownerPrinting: imageProps.ownerPrinting,
  });

  if (isLoading) {
    return (
      <div className="h-full w-full animate-pulse rounded-lg border border-gray-600 bg-gray-700" />
    );
  }
  if (!src) {
    return <CardArtFallback name={object.name} className="h-full w-full rounded-lg" />;
  }

  return (
    <CardFoilImage
      ownerFace={ownerFace}
      foilObjectId={object.id}
      src={src}
      {...getCardImageSrcSetProps(src, rungs)}
      alt={object.name}
      className="h-full w-full rounded-lg object-cover"
      draggable={false}
      onError={() => advanceFailedSource?.(src)}
    />
  );
}

export function GraveyardPile({ playerId, onClick, size }: GraveyardPileProps) {
  const { t } = useTranslation("game");
  const pileSeat = useGameStore((s) => resolvePileSeat(s.gameState, "graveyard", playerId));
  const graveyard = useGameStore(
    (s) => s.gameState?.players[pileSeat]?.graveyard ?? EMPTY,
  );
  // A card still in flight toward this pile is not shown yet: the top slot
  // shows what would be visible without it (the count still includes it).
  const shownTopId = useAnimationStore((s) => {
    for (let i = graveyard.length - 1; i >= 0; i--) {
      if (!flightVeilCovers(s, graveyard[i], "Graveyard")) return graveyard[i];
    }
    return null;
  });
  const topObject = useGameStore((s) =>
    shownTopId != null ? (s.gameState?.objects[shownTopId] ?? null) : null,
  );

  // Check if any graveyard card is selectable for the current engine prompt.
  const canActForWaitingState = useCanActForWaitingState();
  const hasTargetableCards = useGameStore((s) => {
    if (!canActForWaitingState) return false;
    const objectChoiceIds = new Set(getWaitingForObjectChoiceIds(s.waitingFor));
    const gy = s.gameState?.players[pileSeat]?.graveyard ?? [];
    return gy.some((id) => objectChoiceIds.has(id));
  });

  // CR 702.66: during a Delve payment the graveyard cards aren't shown in the
  // hand fan (they carry only a mana-payment tap, excluded by
  // useCastableZoneObjects), so glow the pile to invite the player to open the
  // delve modal (ZoneViewer's `canDelveFromGraveyard`). Engine-authoritative:
  // glow exactly when a graveyard card has a mana-payment (delve) action.
  const hasDelveableCards = useGameStore((s) => {
    if (!canActForWaitingState) return false;
    const objects = s.gameState?.objects;
    const gy = s.gameState?.players[pileSeat]?.graveyard ?? [];
    return gy.some((id) => {
      const obj = objects?.[id];
      return (
        obj != null
        && delveActionsForObject(s.waitingFor, s.legalActionsByObject, obj).length > 0
      );
    });
  });

  const count = graveyard.length;
  if (count === 0) return null;

  const stackDepth = Math.min(count - 1, 3);
  const w = size?.width ?? "var(--card-w)";
  const h = size?.height ?? "var(--card-h)";

  return (
    <button
      onClick={(event) => onClick(event.currentTarget)}
      className={`touch-hit group relative shrink-0 cursor-pointer rounded-lg ${TARGET_MARK_GLIDE} ${hasTargetableCards ? TARGET_MARK : hasDelveableCards ? CASTABLE_AFFORDANCE_ACTIVE : TARGET_MARK_REST}`}
      title={t("zone.graveyardTitle", { count })}
      data-graveyard-pile={pileSeat}
      data-grouped-ids={graveyard.join(" ")}
      style={{ width: w, height: h }}
    >
      {/* Shadow stack layers */}
      {Array.from({ length: stackDepth }).map((_, i) => (
        <div
          key={i}
          className="absolute rounded-lg border border-gray-600 bg-gray-800"
          style={{
            width: w,
            height: h,
            bottom: (i + 1) * 3,
            left: (i + 1) * -1,
          }}
        />
      ))}

      {/* Top card — full card image */}
      <div className="relative h-full w-full overflow-hidden rounded-lg border border-gray-500 shadow-md group-hover:border-gray-300 transition-colors">
        {topObject && <TopCard object={topObject} />}
        <div className="absolute inset-0 bg-black/20 group-hover:bg-black/0 transition-colors" />
      </div>

      {/* Count badge */}
      <div data-pile-count className="game-scaled-chrome absolute -bottom-1 -right-1 z-10 flex h-5 w-5 items-center justify-center rounded-full bg-gray-900 text-[9px] font-bold text-gray-300 ring-1 ring-gray-600">
        {count}
      </div>
    </button>
  );
}
