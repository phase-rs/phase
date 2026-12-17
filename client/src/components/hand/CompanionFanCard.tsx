import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { memo, useRef } from "react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { CompanionInfo } from "../../adapter/types.ts";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useCardGesture } from "../../hooks/useCardGesture.ts";
import { useCardCarry } from "../../animation/cardCarry.ts";
import { CardCarrySurface } from "../animation/CardCarrySurface.tsx";
import { useFanCardLayer } from "./handFanPresentation.ts";
import { UNPLAYABLE_ROSE_EDGE } from "../../animation/unplayableCard.ts";
import { useUnplayableNudge } from "../../hooks/useUnplayableNudge.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { dispatchAction, dispatchActionWithOutcome } from "../../game/dispatch.ts";
import { decideCardRelease } from "../../game/cardGesture/release.ts";
import type { ZoneTheme } from "../../viewmodel/zoneAffordance.ts";

interface CompanionFanCardProps {
  companion: CompanionInfo;
  /** Whether the global `CompanionToHand` special action is currently legal.
   *  A display affordance derived by the parent — never a mode flag. */
  canActivate: boolean;
  theme: ZoneTheme;
  rotation: number;
  arcOffset: number;
  restingY: number;
  hoverY: number;
  marginLeft: string | number;
  zIndex: number;
  slimBar: boolean;
  expanded: boolean;
}

// The perspective player's companion, rendered as the trailing (far-right) card
// of the hand fan. It mirrors ZoneFanCard's resting animation (arc + tilt +
// hover lift + flick-up gesture) for visual continuity with the castable
// graveyard/exile wings, but is standalone because a companion is not a battle-
// field/zone object: it is a name-only `CompanionInfo` with no `ObjectId` and no
// printed mana cost, so it images by name unless the engine sends the owner's
// printing (CR 702.139a), renders no mana pips, and carries no
// `data-object-id`/`data-card-hover` (keeping it out of the reorder DOM sweep).
// Both its click and flick-up dispatch the GLOBAL `CompanionToHand` special
// action — its {3} activation cost is not the card's printed cost — and only
// when that action is legal (`canActivate`); otherwise the gesture is a no-op.
const CompanionFanCard = memo(function CompanionFanCard({
  companion,
  canActivate,
  theme,
  rotation,
  arcOffset,
  restingY,
  hoverY,
  marginLeft,
  zIndex,
  slimBar,
  expanded,
}: CompanionFanCardProps) {
  const { t } = useTranslation("game");
  const cardName = companion.card.card.name;
  const { src, rungs, advanceFailedSource, ownerFace } = useCardImage(cardName, {
    size: "normal",
    // The hook admits an owner printing only with the face's Oracle id, so the
    // name-only companion relies on the id the engine mirrored on the face.
    oracleId: companion.card.card.scryfall_oracle_id ?? undefined,
    ownerPrinting: companion.printing,
  });
  // Both the click and the flick dispatch the GLOBAL `CompanionToHand`; one
  // gesture now covers both, so a successful drag cannot activate twice (the
  // synthetic click is swallowed) and a short/sideways drag sends nothing.
  const activate = () => {
    void dispatchAction({ type: "CompanionToHand" });
  };
  const interactionDisabled = useUiStore((s) => s.boardChoiceLayerActive);
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const nudgeRef = useRef<HTMLDivElement>(null);
  const carry = useCardCarry(rotation);
  const gesture = useCardGesture<HTMLDivElement>({
    source: "companion",
    carry,
    // An unactivatable companion still drags, so the refusal can answer it.
    draggable: !interactionDisabled,
    playable: canActivate,
    disabled: interactionDisabled,
    restY: () => restingY + arcOffset,
    decide: ({ offset }) => decideCardRelease({
      source: "companion",
      offset,
      insideHand: false,
      reorderAllowed: false,
      eligible: canActivate,
      disabled: interactionDisabled,
    }),
    commitPlay: () => dispatchActionWithOutcome({ type: "CompanionToHand" }),
  });
  const roseEdge = gesture.refusing || (!canActivate && (gesture.armed || refusalRose));
  const layer = useFanCardLayer(gesture, { position: zIndex, slimBar, expanded, instantHover: !slimBar });

  return (
    <motion.div
      ref={gesture.scope}
      data-companion-fan-card
      data-carry-slot={carry.enabled || undefined}
      layout={carry.enabled}
      initial={carry.enabled ? { opacity: 0, y: restingY + 10 } : false}
      animate={{ opacity: 1, y: restingY + arcOffset, rotate: carry.enabled ? 0 : rotation }}
      exit={{ opacity: 0, scale: 0.8 }}
      whileHover={{ y: hoverY + arcOffset, scale: 1.08 }}
      whileDrag={{ scale: 1 }}
      {...layer.hoverHandlers}
      transition={carry.enabled ? { duration: 0.25 * carry.speed, layout: { duration: 0.15 * carry.speed, delay: 0 } } : { duration: 0 }}
      {...gesture.surface}
      onClick={(e) => {
        e.stopPropagation();
        if (canActivate) activate();
        else nudge(nudgeRef.current);
      }}
      data-fan-edge=""
      className={`relative cursor-pointer leading-[0] select-none ${
        canActivate ? "" : "cursor-default"
      }`}
      style={{ marginLeft, zIndex: layer.zIndex }}
      title={
        canActivate
          ? t("zone.companionActivate", { name: cardName })
          : t("zone.companionTitle", { name: cardName })
      }
    >
      <CardCarrySurface carry={carry}>
      <motion.div
        ref={nudgeRef}
        className={`relative overflow-hidden rounded-lg ${roseEdge ? UNPLAYABLE_ROSE_EDGE : ""}`}
        style={{ boxShadow: roseEdge ? (gesture.refusing ? gesture.roseShadow : roseShadow) : "" }}
      >
        {src ? (
          <CardFoilImage
            ownerFace={ownerFace}
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={cardName}
            draggable={false}
            className="!h-[var(--hand-card-h)] !w-[var(--hand-card-w)] object-cover"
            onError={() => advanceFailedSource?.(src)}
          />
        ) : (
          <div className="h-[var(--hand-card-h)] w-[var(--hand-card-w)] bg-gray-700" />
        )}
        {/* Translucent wash marking the companion affordance, with the border
            drawn over the face so the card keeps a hand card's width. */}
        <div className={`pointer-events-none absolute inset-0 rounded-lg border transition-colors ${theme.cardBorder} ${theme.overlayCard}`} />
      </motion.div>
      {/* Identity badge — required so the purple companion card never reads as
          just another purple exile wing. */}
      <div className="game-scaled-chrome absolute -top-1 left-1/2 z-10 -translate-x-1/2 rounded-sm bg-purple-700 px-1.5 py-px text-[8px] font-bold text-purple-100 shadow">
        {t("zone.companion")}
      </div>
      {/* Activatable glow ring (sibling of the clipped image so it isn't cropped). */}
      {canActivate && !gesture.refusing && (
        <div className={`pointer-events-none absolute inset-0 rounded-lg ${theme.ring}`} />
      )}
      </CardCarrySurface>
    </motion.div>
  );
});

export { CompanionFanCard };
