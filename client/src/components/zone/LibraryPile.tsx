import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { AbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { useCallback, useMemo, useState, type CSSProperties } from "react";
import { useShallow } from "zustand/react/shallow";
import { libraryBack, type BackPresentation } from "../../services/sleeves.ts";
import { useTranslation } from "react-i18next";

import type { GameObject, ObjectId } from "../../adapter/types.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useGameDispatch } from "../../hooks/useGameDispatch.ts";
import { useInspectHoverProps } from "../../hooks/useInspectHoverProps.ts";
import { useCanActForWaitingState, usePlayerId } from "../../hooks/usePlayerId.ts";
import { objectImageProps } from "../../services/cardImageLookup.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { finishLibraryRiffle, useLibraryRiffleStore } from "../../stores/libraryRiffleStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { LIBRARY_TOP_PLAYABLE, LIBRARY_TOP_REST, TARGET_MARK_GLIDE } from "../../viewmodel/boardAffordance.ts";
import {
  isPlayOrCastAction,
  resolveSingleActionDispatch,
  zoneSurfaceActionsForObject,
} from "../../viewmodel/cardActionChoice.ts";
import { isLibraryCardRevealedToViewer, resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";

interface LibraryPileProps {
  playerId: number;
  size?: { width: string; height: string };
  /**
   * Opens the full library viewer (ZoneViewer, zone="library"). When provided
   * and the top of the library is visible to this viewer (a public reveal or a
   * private look — CR 701.20b), a pile click opens the modal instead of
   * casting directly; play-from-top then happens inside the modal, matching the
   * graveyard/exile click→view→cast flow. Without this prop the pile falls back
   * to its standalone click-to-play behavior.
   */
  onView?: (launcher: HTMLButtonElement) => void;
  /**
   * Draw the 44px phone tap area around the pile's face. Only the viewer's own
   * pile takes it: in a split seat pane the neighbouring Exile pile sits 4px
   * away, so the area would take Exile's taps.
   */
  phoneHitArea?: boolean;
}

function VisibleTopCard({ object }: { object: GameObject }) {
  const imageProps = objectImageProps(object);
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(
    imageProps.cardName,
    {
      size: "normal",
      faceIndex: imageProps.faceIndex,
      isToken: imageProps.isToken,
      tokenFilters: imageProps.tokenFilters,
      tokenImageRef: imageProps.tokenImageRef,
      oracleId: imageProps.oracleId,
      faceName: imageProps.faceName,
      ownerPrinting: imageProps.ownerPrinting,
    },
  );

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

function RiffleBacks({ seat, id, age, duration, sleeve, backClass, facing }: {
  seat: number; id: number; age: number; duration: number;
  sleeve: BackPresentation | undefined; backClass: string; facing: number;
}) {
  // Keep the delay stable across updates to this mount; a new mount resumes by age.
  const [delay] = useState(() => -age);
  return (
    <div
      data-library-riffle inert aria-hidden="true"
      className="pointer-events-none absolute inset-0 z-[5]"
      style={{ "--riffle-length": `${duration}ms`, animationDelay: `${delay}ms` } as CSSProperties}
      onAnimationEnd={(event) => {
        if (event.target === event.currentTarget && event.animationName === "library-riffle-bump") {
          finishLibraryRiffle(seat, id);
        }
      }}
    >
      {Array.from({ length: 8 }, (_, index) => {
        const side = index % 2 ? 1 : -1;
        return (
          <div key={index} className="absolute inset-0 overflow-hidden rounded-[6px] shadow-[0_1px_4px_rgba(0,0,0,0.6)]"
            style={{
              zIndex: index >> 1, "--riffle-drop": (30 + index * 5.5) / 100,
              "--riffle-x": `${facing * side * 30}%`, "--riffle-y": `${facing * (-4 - index)}%`,
              "--riffle-angle": `${side * 9}deg`,
            } as CSSProperties}
          >
            <CardBackFallback sleeve={sleeve} className={backClass} />
          </div>
        );
      })}
    </div>
  );
}

export function LibraryPile({ playerId, size, onView, phoneHitArea = false }: LibraryPileProps) {
  const { t } = useTranslation("game");
  const myId = usePlayerId();
  const pileSeat = useGameStore((s) => resolvePileSeat(s.gameState, "library", playerId));
  const riffle = useLibraryRiffleStore((s) => s.bySeat.get(pileSeat));
  const presentedState = useAnimationStore((s) => riffle ? s.animationNewState : null);
  const sleeve = useGameStore(useShallow((s) => libraryBack(s.gameState, pileSeat)));
  const count = useGameStore(
    (s) => s.gameState?.players[pileSeat]?.library?.length ?? 0,
  );
  const topObjectId = useGameStore((s) => {
    const lib = s.gameState?.players[pileSeat]?.library;
    if (!lib || lib.length === 0) return null;
    // library[0] = top of library (engine convention from zones.rs)
    return lib[0];
  });
  // A card flight is presenting the top card itself, so the pile shows a back
  // in its place.
  const topInFlight = useAnimationStore(
    (s) => topObjectId != null && flightVeilCovers(s, topObjectId, "Library"),
  );
  const isRevealed = useGameStore((s) => {
    if (topObjectId == null) return false;
    return s.gameState?.revealed_cards?.includes(topObjectId) ?? false;
  });
  const visibleTopObject = useGameStore((s) => {
    if (topObjectId == null) return null;
    // Rust has already resolved public reveals, private looks, and continuous
    // top-card permissions into the per-object display projection.
    const revealedToMe = isLibraryCardRevealedToViewer(s.gameState ?? null, topObjectId, myId);
    if (!revealedToMe) return null;
    return s.gameState?.objects[topObjectId] ?? null;
  });
  const topCardName = visibleTopObject?.name ?? null;

  const topObject = useGameStore((s) =>
    topObjectId == null ? undefined : s.gameState?.objects[topObjectId],
  );
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  // `hoverProps` owns the long-press → sticky-preview gesture and swallows the
  // click that follows it in the capture phase, so this component needs neither
  // its own useLongPress nor a firedRef guard on the button.
  const hoverProps = useInspectHoverProps();
  const dispatchAction = useGameDispatch();

  const hasPriority = waitingFor?.type === "Priority" && canActForWaitingState;

  // CR 401.5 + CR 118.9 + CR 305.9 + CR 702.170f: top-card action surfacing
  // is engine-authoritative — the entry exists in `legalActionsByObject` only
  // when the engine has already validated the permission filter, mana, timing,
  // and (for `PlayLand`) the land-drop slot. The frontend renders the reported
  // actions, never computes them. Future Sight / Bolas's Citadel / Magus of
  // the Future surface `PlayLand` here; Mystic Forge / Realmwalker surface the
  // `CastSpell` family; Fblthp, Lost on the Range surfaces the plot
  // `ActivateAbility`.
  const playActions = useMemo(() => {
    if (!hasPriority || topObjectId == null) return [];
    return zoneSurfaceActionsForObject(legalActionsByObject, topObject, topObjectId);
  }, [hasPriority, topObject, topObjectId, legalActionsByObject]);

  const canPlay = playActions.length > 0;

  const handlePlay = useCallback(() => {
    if (playActions.length === 0 || topObjectId == null) return;
    // #506: one authority for the lone-action decision. Multiple options (e.g.
    // cast normal + alt-cost) defer to the shared ability-choice modal.
    const auto = resolveSingleActionDispatch(playActions, topObject);
    if (auto) void dispatchAction(auto);
    else setPendingAbilityChoice({ objectId: topObjectId as ObjectId, actions: playActions });
  }, [playActions, topObject, topObjectId, dispatchAction, setPendingAbilityChoice]);

  // A finished search can leave the committed top visible until presentation drains.
  const riffleAge = riffle ? performance.now() - riffle.startedAt : Infinity;
  const presentedLibrary = presentedState?.players[pileSeat]?.library;
  const presentedTop = presentedLibrary?.[0];
  const riffleCount = presentedState ? presentedLibrary?.length ?? 0 : count;
  const riffleFaceUp = presentedState
    ? presentedTop != null && isLibraryCardRevealedToViewer(presentedState, presentedTop, myId)
    : visibleTopObject != null;
  const showRiffle = riffle && riffleAge < riffle.duration && riffleCount >= 2 && !riffleFaceUp;
  if (count === 0 && !showRiffle) return null;

  const stackDepth = Math.min((showRiffle ? riffleCount : count) - 1, 4);
  const isPeeking = topCardName != null;
  // A visible top (public reveal or private look) means there's something to
  // see in the library viewer; clicking opens it (when the parent wires onView)
  // rather than casting directly. Cast-from-top then lives inside the modal.
  const canView = isPeeking && onView != null;
  // Desktop hover preview for the revealed top card (skipped on mobile by the
  // hook, where a tap would spuriously open the full-screen preview overlay).
  const topHoverProps =
    isPeeking && topObjectId != null ? hoverProps(topObjectId as ObjectId) : undefined;
  const libraryLabel = t("zone.libraryCount", { count });
  const playLabel = t(
    playActions.every(isPlayOrCastAction) ? "zone.playFromTop" : "zone.activateFromTop",
    { name: topCardName ?? t("zone.topOfLibrary") },
  );
  const w = size?.width ?? "var(--card-w)";
  const h = size?.height ?? "var(--card-h)";
  const backFacesAway = sleeve != null && sleeve.seat !== myId;
  const backClass = `h-full w-full ${backFacesAway ? "rotate-180" : ""}`;

  return (
    <div
      className="relative"
      title={canPlay ? playLabel : libraryLabel}
      data-library-pile={pileSeat}
      style={{ width: w, height: h }}
    >
      {/* Stack layers */}
      {Array.from({ length: stackDepth }).map((_, i) => (
        <div
          key={i}
          className="pointer-events-none absolute rounded-lg border border-gray-700 bg-gray-800"
          style={{
            width: w,
            height: h,
            bottom: (i + 1) * 3,
            left: (i + 1) * 1,
          }}
        />
      ))}

      {/* Top card */}
      <button
        type="button"
        onClick={(event) => {
          // Prefer opening the viewer when the top is visible — the modal is
          // where play-from-top happens (mirrors graveyard/exile). Fall back to
          // direct cast only when no viewer is wired.
          if (canView) {
            onView(event.currentTarget);
            return;
          }
          if (canPlay) handlePlay();
        }}
        disabled={!canView && !canPlay && topCardName == null}
        aria-label={canPlay ? playLabel : libraryLabel}
        data-library-top-cast={canPlay ? "true" : "false"}
        data-grouped-ids={isPeeking && topObjectId != null ? String(topObjectId) : undefined}
        {...topHoverProps}
        className={`${phoneHitArea ? "phone-hit touch-phone:overflow-visible " : ""}relative block h-full w-full overflow-hidden rounded-lg border ${TARGET_MARK_GLIDE} ${canPlay ? LIBRARY_TOP_PLAYABLE : LIBRARY_TOP_REST} ${
          canPlay
            ? "cursor-pointer"
            : isRevealed
              ? `border-amber-500 ${canView ? "cursor-pointer" : "cursor-default"}`
              : isPeeking
                ? `border-cyan-600 ${canView ? "cursor-pointer" : "cursor-default"}`
                : "border-gray-600 cursor-default"
        }`}
      >
        {visibleTopObject && !topInFlight && !showRiffle ? (
          <VisibleTopCard object={visibleTopObject} />
        ) : (
          // An opponent's library faces them, so its back reads upside down to the viewer.
          <CardBackFallback sleeve={sleeve} className={`${backClass} rounded-lg`} />
        )}
      </button>
      {showRiffle && (
        <RiffleBacks key={riffle.id} seat={pileSeat} id={riffle.id} age={riffleAge}
          duration={riffle.duration} sleeve={sleeve} backClass={backClass}
          facing={backFacesAway ? -1 : 1} />
      )}
      <AbilityChoiceRing objectId={topObjectId as ObjectId | undefined} />

      {/* Count badge */}
      <div data-pile-count className="game-scaled-chrome pointer-events-none absolute -bottom-1 -right-1 z-10 flex h-5 w-5 items-center justify-center rounded-full bg-gray-900 text-[9px] font-bold text-gray-300 ring-1 ring-gray-600">
        {count}
      </div>
    </div>
  );
}
