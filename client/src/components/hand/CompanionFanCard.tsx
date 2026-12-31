import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { memo, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { motion, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";

import type { CompanionInfo } from "../../adapter/types.ts";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useCardGesture } from "../../hooks/useCardGesture.ts";
import { useCardCarry } from "../../animation/cardCarry.ts";
import { CardCarrySurface } from "../animation/CardCarrySurface.tsx";
import { UNPLAYABLE_ROSE_EDGE } from "../../animation/unplayableCard.ts";
import { useUnplayableNudge } from "../../hooks/useUnplayableNudge.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { dispatchAction, dispatchActionWithOutcome } from "../../game/dispatch.ts";
import { decideCardRelease } from "../../game/cardGesture/release.ts";
import type { ZoneTheme } from "../../viewmodel/zoneAffordance.ts";
import { HandFanCardLayer } from "./HandFanCardLayer.tsx";
import {
  handHoldPatchGeometry,
  slimHandCardRotation,
  useFanCardLayer,
  useFanAnimationY,
  useHeldTilt,
  SLIM_HAND_SPRING,
  slimHandCardExit,
  slimHandCardTransition,
  useLiftAfterFrame,
} from "./handFanPresentation.ts";
import { useRestingHover } from "../../hooks/useRestingHover.ts";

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
  fanRaise?: number;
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
  fanRaise = 0,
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
  const [dragging, setDraggingCard] = useState(false);
  const reduceMotion = useReducedMotion();
  // The lift moves the face out from under a still pointer; the hold patch
  // below keeps the pointer on this card from the moment the lift starts.
  const [holdLayer, setHoldLayer] = useState<HTMLElement | null>(null);
  const [holdPatch, setHoldPatch] = useState<CSSProperties | null>(null);
  const hover = useRestingHover((element, point) => {
    if (!slimBar) return;
    setHoldPatch(handHoldPatchGeometry(element, point, gesture.scope.current) ?? null);
  });
  const resting = slimBar && hover.resting;
  const hovered = useLiftAfterFrame(resting);
  const upright = slimBar && (resting || dragging);
  const liftedY = Math.min(0, restingY) - arcOffset - 36;
  const radiusClass = slimBar ? "hand-fan-radius" : "rounded-lg";

  // Both the click and the flick dispatch the GLOBAL `CompanionToHand`; one
  // gesture now covers both, so a successful drag cannot activate twice (the
  // synthetic click is swallowed) and a short/sideways drag sends nothing.
  const activate = () => {
    void dispatchAction({ type: "CompanionToHand" });
  };
  const interactionDisabled = useUiStore((s) => s.boardChoiceLayerActive);
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const nudgeRef = useRef<HTMLDivElement>(null);
  const restTilt = useHeldTilt(slimHandCardRotation(rotation, slimBar && hovered), dragging);
  const carry = useCardCarry(
    restTilt, 0, slimBar && hover.visited.current ? SLIM_HAND_SPRING : undefined,
  );
  const cardTransition = slimBar
    ? slimHandCardTransition(upright, hover.visited.current, reduceMotion, carry.speed)
    : { duration: 0.25 * carry.speed, layout: { duration: 0.15 * carry.speed, delay: 0 } };
  const gesture = useCardGesture<HTMLDivElement>({
    source: "companion",
    carry,
    // An unactivatable companion still drags, so the refusal can answer it.
    draggable: !interactionDisabled,
    playable: canActivate,
    disabled: interactionDisabled,
    // The return lands on the card's own raised resting spot: the expanded slim
    // hand lifts each card by `fanRaise`, so the spring home must too.
    restY: () => fanRaise + (hovered ? liftedY : restingY + arcOffset),
    decide: ({ offset }) => decideCardRelease({
      source: "companion",
      offset,
      insideHand: false,
      reorderAllowed: false,
      eligible: canActivate,
      disabled: interactionDisabled,
    }),
    commitPlay: () => dispatchActionWithOutcome({ type: "CompanionToHand" }),
    onLift: () => {
      hover.cancelRest();
      setHoldPatch(null);
      setDraggingCard(true);
    },
    onRelease: () => setDraggingCard(false),
    onCancel: () => setDraggingCard(false),
  });
  const roseEdge = gesture.refusing || (!canActivate && (gesture.armed || refusalRose));
  // Preserve the captured card node, but retire hover work belonging
  // to the old surface before the new layout can paint.
  const animationY = useFanAnimationY(fanRaise + (hovered ? liftedY : restingY + arcOffset), gesture);
  const cancelRest = hover.cancelRest;
  useLayoutEffect(() => () => {
    cancelRest();
    setHoldPatch(null);
  }, [cancelRest, slimBar, interactionDisabled]);
  useLayoutEffect(() => {
    setHoldLayer(slimBar ? gesture.scope.current?.parentElement ?? null : null);
  }, [slimBar, gesture.scope]);
  const layer = useFanCardLayer(gesture, { position: zIndex, slimBar, expanded, active: resting, instantHover: !slimBar });

  return (
    <HandFanCardLayer
      slimBar={slimBar}
      active={resting || dragging}
      zIndex={layer.zIndex}
      surfaceHandlers={slimBar ? hover.handlers : undefined}
    >
    <motion.div
      ref={gesture.scope}
      data-companion-fan-card
      data-carry-slot={carry.enabled || undefined}
      layout={carry.enabled}
      initial={carry.enabled ? { opacity: 0, y: restingY + 10 } : false}
      animate={{ opacity: 1, y: animationY, rotate: carry.enabled ? 0 : slimHandCardRotation(rotation, upright), ...(slimBar && { scale: hovered ? 1.08 : 1 }) }}
      exit={slimHandCardExit(carry.enabled, carry.speed)}
      whileHover={slimBar ? undefined : { y: hoverY + arcOffset, scale: 1.08 }}
      whileDrag={{ scale: 1 }}
      {...layer.hoverHandlers}
      transition={carry.enabled ? cardTransition : { duration: 0 }}
      {...gesture.surface}
      dragListener={slimBar ? false : undefined}
      onPointerDown={slimBar && gesture.surface.drag
        ? (event: React.PointerEvent<HTMLDivElement>) => gesture.surface.dragControls.start(event)
        : undefined}
      onClick={(e) => {
        e.stopPropagation();
        if (canActivate) activate();
        else nudge(nudgeRef.current);
      }}
      data-fan-edge=""
      className={`relative cursor-pointer leading-[0] select-none${slimBar ? " [&:not([data-carry-slot])]:[pointer-events:var(--tap-through-events,auto)]" : ""} ${
        canActivate ? "" : "cursor-default"
      }`}
      style={{ marginLeft, zIndex: slimBar ? undefined : layer.zIndex }}
      title={
        canActivate
          ? t("zone.companionActivate", { name: cardName })
          : t("zone.companionTitle", { name: cardName })
      }
    >
      <CardCarrySurface carry={carry}>
      <motion.div
        ref={nudgeRef}
        className={`relative overflow-hidden ${radiusClass} ${roseEdge ? UNPLAYABLE_ROSE_EDGE : ""}`}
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
        <div className={`pointer-events-none absolute inset-0 ${radiusClass} border transition-colors ${theme.cardBorder} ${theme.overlayCard}`} />
      </motion.div>
      {/* Identity badge — required so the purple companion card never reads as
          just another purple exile wing. */}
      <div data-fan-badge="" className="game-scaled-chrome absolute -top-1 left-1/2 z-10 -translate-x-1/2 rounded-sm bg-purple-700 px-1.5 py-px text-[8px] font-bold text-purple-100 shadow">
        {t("zone.companion")}
      </div>
      {/* Activatable glow ring (sibling of the clipped image so it isn't cropped). */}
      {canActivate && !gesture.refusing && (
        <div className={`pointer-events-none absolute inset-0 ${radiusClass} ${theme.ring}`} />
      )}
      {holdLayer != null && resting && holdPatch != null && createPortal(
        <span aria-hidden data-hand-hold-patch="" data-companion-hold-patch="" className="absolute" style={holdPatch} />,
        holdLayer,
      )}
      </CardCarrySurface>
    </motion.div>
    </HandFanCardLayer>
  );
});

export { CompanionFanCard };
