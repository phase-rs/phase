import { useLayoutEffect } from "react";
import { createPortal } from "react-dom";
import { motion, useAnimate, useMotionValue } from "framer-motion";

import { useCardCarry } from "../../animation/cardCarry.ts";
import { markPlaySurface } from "../../animation/playSurface.ts";
import {
  fadeUnplayableRose,
  shakeUnplayableX,
  UNPLAYABLE_GLIDE_EASE,
  UNPLAYABLE_GLIDE_MS,
  UNPLAYABLE_ROSE_EDGE,
  UNPLAYABLE_ROSE_SHADOW,
  UNPLAYABLE_SHAKE_MS,
} from "../../animation/unplayableCard.ts";
import { GAME_Z, GAME_Z_LAYER } from "../../constants/ui.ts";
import { CARD_RETURN_TRANSITION, RETURN_SETTLE_FALLBACK_MS, settleWhenDone } from "../../hooks/useCardGesture.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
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
  const [overlayRef, animate] = useAnimate<HTMLDivElement>();
  const roseShadow = useMotionValue(UNPLAYABLE_ROSE_SHADOW);
  const shakeX = useMotionValue(0);
  const dragging = gesture?.phase === "drag";
  const held = dragging || gesture?.phase === "submitted";
  const returning = gesture?.phase === "return";
  const origin = gesture?.sourceOrigin;
  const objectId = gesture?.objectId;
  const flightHidden = useFlightVeil(objectId ?? 0, "hand");
  const refused = returning && gesture.refused === true;
  const animatedRefusal = refused && carry.enabled && gesture.completeReturn !== undefined;
  const { begin, sample, release, reset } = carry;

  useLayoutEffect(() => {
    if (!held || !origin || objectId == null) return;
    begin({ centerX: origin.centerX, centerY: origin.top + origin.height / 2 });
  }, [begin, held, objectId, origin]);

  useLayoutEffect(() => {
    if (!held || !gesture) return;
    const { offsetX: x, offsetY: y, grabX = 0, grabY = 0, sourceOrigin } = gesture;
    const pointer = {
      x: sourceOrigin.centerX + grabX + x,
      y: sourceOrigin.top + sourceOrigin.height / 2 + grabY + y,
    };
    // Pointerup may supply a new position. Sample it for the submitted pose,
    // but only a live drag is allowed to light the drop surface.
    sample({ x, y }, pointer);
    if (dragging) return markPlaySurface(overlayRef.current, pointer, gesture.playable && gesture.castReady);
  }, [dragging, gesture, held, overlayRef, sample]);

  useLayoutEffect(() => {
    if (held || animatedRefusal) return;
    // Only a return draws the card after it is let go.
    if (returning) release();
    else reset();
  }, [animatedRefusal, held, release, reset, returning]);

  useLayoutEffect(() => {
    if (gesture?.phase !== "return") return;
    const complete = () => {
      const state = useUiStore.getState();
      if (state.mobileHandGesture !== gesture) return;
      if (gesture.completeReturn) gesture.completeReturn();
      else if (!gesture.refused) state.setMobileHandGesture(null);
    };
    const element = overlayRef.current;
    if (!element) {
      complete();
      return;
    }

    const glide = () => {
      const animation = animate(element, {
        x: -gesture.offsetX,
        y: -gesture.offsetY,
        rotate: gesture.sourceOrigin.rotation,
      }, animatedRefusal
        ? { duration: UNPLAYABLE_GLIDE_MS / 1000, ease: UNPLAYABLE_GLIDE_EASE }
        : carry.enabled && !gesture.refused ? CARD_RETURN_TRANSITION : { duration: 0 });
      let cancelSettlement: (() => void) | undefined;
      if (animatedRefusal || !gesture.refused) {
        cancelSettlement = settleWhenDone(animation, complete, animatedRefusal
          ? UNPLAYABLE_GLIDE_MS + RETURN_SETTLE_FALLBACK_MS
          : UNPLAYABLE_SHAKE_MS + UNPLAYABLE_GLIDE_MS + 120);
      } else if (gesture.completeReturn) {
        // Motion was switched off during this return. Finish with the static cue.
        const timer = setTimeout(complete, UNPLAYABLE_GLIDE_MS);
        cancelSettlement = () => clearTimeout(timer);
      }
      return () => {
        cancelSettlement?.();
        animation.stop?.();
      };
    };
    if (!animatedRefusal) return glide();

    // The edge stays whole through the shake, however long it takes, and fades
    // over the glide home.
    roseShadow.jump(UNPLAYABLE_ROSE_SHADOW);
    let fade: ReturnType<typeof fadeUnplayableRose> | undefined;
    const shake = shakeUnplayableX(shakeX);
    let stopGlide: (() => void) | undefined;
    const cancelShakeSettlement = settleWhenDone(shake.promise, () => {
      if (useUiStore.getState().mobileHandGesture !== gesture) return;
      shake.stop();
      release();
      fade = fadeUnplayableRose(roseShadow, UNPLAYABLE_GLIDE_MS);
      stopGlide = glide();
    }, UNPLAYABLE_SHAKE_MS + RETURN_SETTLE_FALLBACK_MS);
    return () => {
      cancelShakeSettlement();
      if (stopGlide) stopGlide();
      else shake.stop();
      fade?.stop();
    };
  }, [animate, animatedRefusal, carry.enabled, gesture, overlayRef, release, roseShadow, shakeX]);

  if (
    typeof document === "undefined"
    || !gesture || (!held && !returning) || (returning && !refused && !carry.enabled)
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
    ? UNPLAYABLE_ROSE_EDGE
    : gesture.castReady
      ? "ring-2 ring-amber-300 shadow-[0_0_22px_6px_rgba(251,191,36,0.72)]"
      : gesture.playable
        ? "ring-2 ring-cyan-400 shadow-[0_0_16px_4px_rgba(34,211,238,0.6)]"
        : "";

  return createPortal(
    <motion.div
      ref={overlayRef}
      className={`pointer-events-none fixed ${GAME_Z_LAYER.mobileHeldCard} overflow-visible rounded-lg ${carry.enabled ? "" : "drop-shadow-[0_16px_22px_rgba(0,0,0,0.58)]"}`}
      style={{
        // A let-go card glides home below any dialog its release opened.
        zIndex: returning && !refused ? GAME_Z.handReturn : undefined,
        height: sourceOrigin.height,
        left: sourceOrigin.centerX - sourceOrigin.width / 2 + gesture.offsetX,
        top: sourceOrigin.top + gesture.offsetY,
        transformOrigin: "50% 50%",
        width: sourceOrigin.width,
        visibility: flightHidden ? "hidden" : undefined,
      }}
      initial={carry.enabled ? { opacity: 0 } : false}
      animate={{ opacity: 1 }}
      transition={{ duration: 0.12 * animationSpeedMultiplier, ease: [0.22, 1, 0.36, 1] }}
      data-mobile-held-card
      data-held-hand-card={object.id}
      data-mobile-held-card-motion={carry.enabled ? "velocity" : undefined}
      data-mobile-held-card-state={
        refused ? "refused" : gesture.castReady ? "cast-ready" : gesture.playable ? "playable" : "held"
      }
      data-mobile-held-card-phase={gesture.phase}
    >
      {/* The refusal shake moves the face, its shadow and its sheen together. */}
      <motion.div className="relative h-full w-full" style={{ x: shakeX }}>
        <CardCarrySurface carry={carry}>
          <motion.div
            className={`relative h-full w-full rounded-lg ${highlightClass}`}
            style={{ boxShadow: animatedRefusal ? roseShadow : "" }}
          >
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
          </motion.div>
        </CardCarrySurface>
      </motion.div>
    </motion.div>,
    document.body,
  );
}
