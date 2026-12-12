import { useCallback, useEffect, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { motion } from "framer-motion";

import { useCardCarry } from "../../animation/cardCarry.ts";
import { markPlaySurface } from "../../animation/playSurface.ts";
import {
  playUnplayableShake,
  UNPLAYABLE_GLIDE_EASE,
  UNPLAYABLE_GLIDE_MS,
  UNPLAYABLE_ROSE_EDGE,
  UNPLAYABLE_ROSE_FADE_RELEASE,
  UNPLAYABLE_SHAKE_MS,
} from "../../animation/unplayableCard.ts";
import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { CARD_RETURN_TRANSITION } from "../../hooks/useCardGesture.ts";
import { HAND_PLAY_THRESHOLD_PX } from "../../game/cardGesture/release.ts";
import type { GameObject } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore, type MobileHandGesture } from "../../stores/uiStore.ts";
import { spellCostDisplay } from "../../viewmodel/costLabel.ts";
import { useBackFaceSpellCost } from "../../hooks/useBackFaceSpellCost.ts";
import { CardCarrySurface } from "../animation/CardCarrySurface.tsx";
import { CardImage } from "../card/CardImage.tsx";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { StormCopyBadge } from "./StormCopyBadge.tsx";

interface MobileHeldHandCardProps {
  gesture: MobileHandGesture | null;
  object: GameObject | null;
  stormCopyCount?: number;
}

/**
 * Hand-sized drag visual for the mobile hold gesture.
 *
 * Portaled to the document so the hand container's `perspective` cannot turn a
 * fixed-position child into a container-relative element. The real HandCard
 * remains keyed in the fan but collapsed until the gesture ends.
 */
export function MobileHeldHandCard({ gesture, object, stormCopyCount }: MobileHeldHandCardProps) {
  const effectiveCost = useGameStore((s) =>
    object ? s.spellCosts[String(object.id)] : undefined,
  );
  const backFace = useBackFaceSpellCost(object?.id, object?.back_face?.mana_cost);
  const carry = useCardCarry();
  const animationSpeedMultiplier = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const overlayRef = useRef<HTMLDivElement>(null);
  const dragging = gesture?.phase === "drag";
  const returning = gesture?.phase === "return";
  const origin = gesture?.sourceOrigin;
  const objectId = gesture?.objectId;
  const refused = returning && gesture.refused === true;
  const animatedRefusal = refused && carry.enabled;
  const { begin, sample, release } = carry;

  const clearReturn = useCallback(() => {
    const state = useUiStore.getState();
    if (returning && !refused && state.mobileHandGesture === gesture) {
      state.setMobileHandGesture(null);
    }
  }, [gesture, refused, returning]);

  useLayoutEffect(() => {
    if (!dragging || !origin || objectId == null) return;
    begin({ centerX: origin.centerX, centerY: origin.top + origin.height / 2 });
  }, [begin, dragging, objectId, origin]);

  useLayoutEffect(() => {
    if (!dragging || !gesture) return;
    const { offsetX: x, offsetY: y, grabX = 0, grabY = 0, sourceOrigin } = gesture;
    const pointer = {
      x: sourceOrigin.centerX + grabX + x,
      y: sourceOrigin.top + sourceOrigin.height / 2 + grabY + y,
    };
    sample({ x, y }, pointer);
    return markPlaySurface(overlayRef.current, pointer, gesture.playable && gesture.castReady);
  }, [dragging, gesture, sample]);

  useLayoutEffect(() => {
    if (!dragging && !animatedRefusal) release();
    if (returning && !carry.enabled) clearReturn();
  }, [animatedRefusal, carry.enabled, clearReturn, dragging, release, returning]);

  useEffect(() => {
    if (!animatedRefusal) return;
    const shake = playUnplayableShake(overlayRef.current, false);
    let live = true;
    void shake.promise.then(() => { if (live) release(); });
    return () => {
      live = false;
      shake.stop();
    };
  }, [animatedRefusal, release]);

  useEffect(() => {
    if (!returning || refused || !carry.enabled) return;
    const timer = window.setTimeout(clearReturn, UNPLAYABLE_SHAKE_MS + UNPLAYABLE_GLIDE_MS + 120);
    return () => window.clearTimeout(timer);
  }, [carry.enabled, clearReturn, refused, returning]);

  if (
    typeof document === "undefined"
    || !gesture || (!dragging && !returning) || (returning && !refused && !carry.enabled)
    || object == null
    || gesture.objectId !== object.id
  ) {
    return null;
  }

  const { displayCost, isReduced } = spellCostDisplay(effectiveCost, object.mana_cost);
  const { sourceOrigin } = gesture;
  // An above-line drag without an offer gets a cue; a refusal keeps it until home.
  const roseEdge = refused || (dragging && !gesture.playable && gesture.offsetY < HAND_PLAY_THRESHOLD_PX);
  // The refusal's edge fades out over the glide home; with motion off it is cut as before.
  const highlightClass = roseEdge
    ? `${UNPLAYABLE_ROSE_EDGE} ${animatedRefusal ? UNPLAYABLE_ROSE_FADE_RELEASE : ""}`
    : gesture.castReady
      ? "ring-2 ring-amber-300 shadow-[0_0_22px_6px_rgba(251,191,36,0.72)]"
      : gesture.playable
        ? "ring-2 ring-cyan-400 shadow-[0_0_16px_4px_rgba(34,211,238,0.6)]"
        : "";
  const returnTransition = !carry.enabled
    ? { duration: 0 }
    : refused
      ? {
          delay: UNPLAYABLE_SHAKE_MS / 1000,
          duration: UNPLAYABLE_GLIDE_MS / 1000,
          ease: UNPLAYABLE_GLIDE_EASE,
        }
      : CARD_RETURN_TRANSITION;

  return createPortal(
    <motion.div
      ref={overlayRef}
      className={`pointer-events-none fixed ${GAME_Z_LAYER.mobileHeldCard} overflow-visible rounded-lg ${carry.enabled ? "" : "drop-shadow-[0_16px_22px_rgba(0,0,0,0.58)]"}`}
      style={{
        height: sourceOrigin.height,
        left: sourceOrigin.centerX - sourceOrigin.width / 2 + gesture.offsetX,
        top: sourceOrigin.top + gesture.offsetY,
        transformOrigin: "50% 50%",
        width: sourceOrigin.width,
      }}
      initial={carry.enabled ? { opacity: 0 } : false}
      animate={{
        opacity: 1,
        x: returning ? -gesture.offsetX : 0,
        y: returning ? -gesture.offsetY : 0,
        rotate: returning ? sourceOrigin.rotation : 0,
      }}
      transition={{
        opacity: { duration: 0.12 * animationSpeedMultiplier, ease: [0.22, 1, 0.36, 1] },
        x: returnTransition,
        y: returnTransition,
        rotate: returnTransition,
      }}
      onAnimationComplete={clearReturn}
      data-mobile-held-card
      data-mobile-held-card-motion={carry.enabled ? "velocity" : undefined}
      data-mobile-held-card-state={
        refused ? "refused" : gesture.castReady ? "cast-ready" : gesture.playable ? "playable" : "held"
      }
      data-mobile-held-card-phase={gesture.phase}
    >
      <CardCarrySurface carry={carry}>
        <div className={`relative h-full w-full rounded-lg ${highlightClass}`}>
          <CardImage
            cardName={object.name}
            size="normal"
            oracleId={object.printed_ref?.oracle_id}
            faceName={object.printed_ref?.face_name}
            ownerPrinting={object.printing}
            foilObjectId={object.id}
            foilTilt={carry.enabled ? { x: carry.tiltY, y: carry.tiltX } : undefined}
            unimplementedMechanics={object.unimplemented_mechanics}
            className="!h-full !w-full"
          />
          <div className="pointer-events-none absolute inset-0 @container">
            <ManaCostPips cost={displayCost} isReduced={isReduced} backFace={backFace} size="fluid" />
          </div>
          {stormCopyCount !== undefined && (
            <StormCopyBadge count={stormCopyCount} variant="held" />
          )}
        </div>
      </CardCarrySurface>
    </motion.div>,
    document.body,
  );
}
