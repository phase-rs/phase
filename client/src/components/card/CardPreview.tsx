import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { ownPermanentSurface } from "../animation/cardVfx/cardAnchors.ts";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AnimatePresence,
  cancelFrame,
  frame,
  motion,
  useAnimationControls,
  useIsPresent,
  useMotionValue,
  useReducedMotion,
} from "framer-motion";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { carryFaceRect, springAtSpeed } from "../../animation/cardCarry.ts";
import { SLIM_HAND_SPRING } from "../hand/handFanPresentation.ts";

import type { AttackTarget, CardPrinting, ChosenAttribute, GameObject, Keyword, ManaCost, PlayerId, Zone } from "../../adapter/types.ts";
import { ABILITY_BLOCK_REASON_KEY } from "../../viewmodel/abilityBlockReason.ts";
import { collectObjectActions } from "../../viewmodel/cardActionChoice.ts";
import { abilityLabel, loyaltyBadge, spellCostDisplay, stripLoyaltyCostPrefix } from "../../viewmodel/costLabel.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import type { OwnerImageFace, SourcePrinting } from "../../hooks/useCardImage.ts";
import { useOpenedPrinting } from "../../hooks/useOpenedPrinting.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useEngineCardData, useCardParseDetails, useCardRulings, type ParsedItem } from "../../hooks/useEngineCardData.ts";
import { isUnbounded, pillsOf, useCounterDisplay } from "../../hooks/useCounterDisplay.ts";
import { cardImageLookup, ownerPrintedRefOf, tokenFiltersForObject } from "../../services/cardImageLookup.ts";
import { faceDownMarkerRef } from "./faceDownMarker.ts";
import { isOpenlyNamed, shouldRenderCardBack } from "../../viewmodel/cardProps.ts";
import type { CardRuling } from "../../services/engineRuntime.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getOpponentDisplayName, getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePlayerId } from "../../hooks/usePlayerId.ts";
import { useSpectatorMode } from "../../hooks/useSpectatorMode.ts";
import { useBackFaceSpellCost } from "../../hooks/useBackFaceSpellCost.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { observeViewportSize, screenScale } from "../../utils/screenScale.ts";
import { useUiStore, type MobileHandGesture } from "../../stores/uiStore.ts";
import { renderDescription } from "../../utils/description.ts";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { RichLabel } from "../mana/RichLabel.tsx";
import { KeywordMarker } from "../board/KeywordMarker.tsx";
import { CardArtFallback } from "./CardArtFallback.tsx";
import type { BackPresentation } from "../../services/sleeves.ts";
import { useObjectBack } from "../../hooks/useObjectBack.ts";
import { CardBackFallback } from "./CardBackFallback.tsx";
import { SUMMONED_CARD_IMAGE_PROPS } from "./cardImageSrcSet.ts";
import { UnimplementedMechanicsBadge } from "./UnimplementedMechanicsBadge.tsx";
import { ReportCardButton, type CardReportContext } from "./ReportCardButton.tsx";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { LoyaltyBadge } from "../ui/LoyaltyBadge.tsx";
import { CounterTooltip } from "../ui/CounterTooltip.tsx";
import { computePTDisplay, formatCounterType, formatTypeLine, toRoman } from "../../viewmodel/cardProps.ts";
import {
  compareKeywords,
  getKeywordDisplayText,
  getKeywordOriginText,
  getKeywordReminderText,
} from "../../viewmodel/keywordProps.ts";
import { getKeywordRows } from "../../viewmodel/keywordRows.ts";
import { distinctSeatNames } from "../../viewmodel/seatList.ts";
import {
  buildPTSources,
  formatPTDelta,
} from "../../viewmodel/attribution.ts";

type CardPreviewArt =
  | { kind: "back"; sleeve?: BackPresentation }
  | {
      kind: "face";
      src: string | null;
      isLoading: boolean;
      isRotated: boolean;
      isFlip: boolean;
      ownerFace?: OwnerImageFace;
      foilObjectId?: number;
      advanceFailedSource?(failedSrc: string): void;
      reload?(): void;
      cardArtFailed?: boolean;
    };

let lastPointerPosition: { x: number; y: number } | null = null;

if (typeof window !== "undefined") {
  window.addEventListener(
    "mousemove",
    (event) => {
      lastPointerPosition = { x: event.clientX, y: event.clientY };
    },
    { passive: true },
  );
}

export interface CardHoverInfo {
  name: string;
  scryfallId?: string;
  sourcePrinting?: SourcePrinting;
  /** The printing of an opened copy, for a surface that shows the card in it. */
  printing?: CardPrinting;
  backFaceName?: string;
  /** Opens on the `backFaceName` face, for a surface showing that side. */
  showsOtherFace?: boolean;
  /** Turns the card over on a surface that owns the side shown. The surface
   *  answers with that side's identity, so its card and preview stay in step. */
  onSwitchFace?: () => void;
}

export type CardPreviewDockPosition = "top-right" | "middle-right";

interface CardPreviewProps {
  cardName: string | null;
  /** In-game object whose details and art metadata belong to this preview.
   *  Explicitly carrying the identity keeps an exiting animation pinned to its
   *  original object while a rapid hover/scrub starts the next preview. */
  objectId?: number | null;
  /** The game `objectId` belongs to (`gameSessionGeneration`). A zoom that is
   *  still closing after the game was replaced keeps this, so it stops reading the
   *  replacement game's object for that id. Leave unset outside a live game. */
  objectGeneration?: number;
  /** The card this preview was opened for by name (the game log). It shows `objectId` only while that is openly this card, and
   *  otherwise the card of this name, so that it never follows a named card into hiding. */
  openedAs?: string | null;
  backFaceName?: string | null;
  /** Opens on the `backFaceName` face; switching faces then shows `cardName`'s. */
  showsOtherFace?: boolean;
  /** Turns the card over where it is shown, which then passes the new side. The
   *  mobile layouts, "compact" included, offer it as a button beside the card. */
  onSwitchFace?: () => void;
  backCatalogName?: string;
  faceIndex?: number;
  position?: { x: number; y: number };
  scryfallId?: string;
  sourcePrinting?: SourcePrinting;
  /** The opened copy's printing; its art goes ahead of the art preferences. */
  openedPrinting?: CardPrinting;
  /** When true, the desktop preview docks to the screen edge (the default
   *  top-right rail position) instead of following the cursor — keeps it from
   *  covering the board. Drives the "side" card-preview preference. Ignored
   *  when an explicit `position` is given or on mobile. */
  dockSide?: boolean;
  /** The inspected card is in a dialog. The dialog already covers the docked
   *  log, and it keeps the pointer where the preview lies over its choices. */
  fromDialog?: boolean;
  /** Vertical placement for a side-docked desktop preview. */
  dockPosition?: CardPreviewDockPosition;
  /** Overrides the mobile-overlay dismiss handler. Contexts that drive the
   *  preview via their own state (e.g. the deck builder's hoveredCard) pass
   *  this so a tap-to-dismiss clears THAT state; defaults to the in-game
   *  uiStore.dismissPreview. */
  onDismiss?: () => void;
  /** Mobile/touch presentation. "modal" (default) is the full-screen,
   *  tap-to-dismiss overlay used in-game. "compact" is a smaller, non-blocking
   *  floating card that auto-dismisses on the next tap or scroll — used by the
   *  deck builder, where you browse many cards quickly and a full-screen
   *  takeover requiring a separate dismiss tap is too heavy. "hover" keeps
   *  the passive pointer-follow layout even on a narrow screen. */
  mobileLayout?: "modal" | "compact" | "hover";
  /** Inspection opened by a touch gesture, at any viewport width. */
  touchInspection?: boolean;
  /** Object id of the originating player-hand card. When its DOM marker is
   *  present, desktop follow-mode previews grow out of that card and stay
   *  bottom-anchored like Arena instead of following the pointer. */
  handSourceObjectId?: number | null;
}

interface HandPreviewOrigin {
  objectId: number;
  bottom: number;
  centerX: number;
  rotation: number;
  width: number;
  /** The board's right edge: the window less the docked game log. */
  boardRight: number;
  /** The game session the inspection of this card began in. */
  sessionGeneration: number;
}

let handZoomTokenCounter = 0;
function nextHandZoomToken(): number {
  handZoomTokenCounter += 1;
  return handZoomTokenCounter;
}

/** Where an open zoom rests: fully opaque, unrotated, at its own place. The mouse's zoom gets its place
 *  directly: Motion writes an animated `left` a frame later, over a newer one. */
function previewRestingPose(left: number | string | undefined, duration: number, mouseSpeed?: number) {
  return {
    ...(mouseSpeed == null && { left }),
    opacity: 1,
    rotate: 0,
    scale: 1,
    x: 0,
    y: 0,
    transition: mouseSpeed == null
      ? { duration, ease: [0.22, 1, 0.36, 1] as [number, number, number, number] }
      : { ...springAtSpeed(SLIM_HAND_SPRING, mouseSpeed), opacity: { duration: 0 } },
  };
}

function findHandSource(objectId: number) {
  return document.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${objectId}"]`);
}

/** The width the docked game log takes from the board's right side. */
function dockedLogWidth(source: HTMLElement): number {
  const value = getComputedStyle(source).getPropertyValue("--game-log-width").trim();
  const length = Number.parseFloat(value) || 0;
  return value.endsWith("rem")
    ? length * (Number.parseFloat(getComputedStyle(document.documentElement).fontSize) || 16)
    : length;
}

/** A side safe-area inset in pixels, read as a number so one coordinate can
 *  place the held card and animate it. */
function sideInset(side: "left" | "right" | "bottom"): number {
  return Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue(`--safe-${side}`)) || 0;
}

function measureHandOrigin(
  objectId: number,
  source: HTMLElement,
  sessionGeneration: number,
): HandPreviewOrigin {
  const rect = carryFaceRect(source);
  const rotation = Number(source.dataset.handRotation);
  return {
    objectId,
    bottom: rect.bottom,
    centerX: rect.left + rect.width / 2,
    rotation: Number.isFinite(rotation) ? rotation : 0,
    width: source.offsetWidth || rect.width,
    boardRight: window.innerWidth - dockedLogWidth(source),
    sessionGeneration,
  };
}

export function CardPreview({
  cardName,
  objectId,
  objectGeneration,
  openedAs,
  backFaceName,
  showsOtherFace = false,
  onSwitchFace,
  backCatalogName,
  faceIndex,
  position,
  scryfallId,
  sourcePrinting,
  openedPrinting,
  dockSide,
  fromDialog,
  dockPosition,
  onDismiss,
  mobileLayout = "modal",
  touchInspection,
  handSourceObjectId,
}: CardPreviewProps) {
  const mobileHandGesture = useUiStore((s) => s.mobileHandGesture);
  const logPanelOpen = useUiStore((s) => s.logPanelOpen);
  const shouldReduceMotion = useReducedMotion();
  const animationSpeedMultiplier = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const isHeldCardDrag =
    mobileHandGesture?.phase === "drag"
    && mobileHandGesture.objectId === handSourceObjectId;
  const [dragHandoffComplete, setDragHandoffComplete] = useState(false);
  const heldSourceOrigin =
    mobileHandGesture != null && mobileHandGesture.objectId === handSourceObjectId
      ? mobileHandGesture.sourceOrigin
      : null;
  const [measuredHandOrigin, setMeasuredHandOrigin] = useState<{
    objectId: number;
    origin: HandPreviewOrigin | null;
    /** The hand card's loaded art. A zoom with no origin to grow from (a tablet
     *  long press, which fades in) draws it too. */
    artSrc?: string;
  } | null>(null);
  // An in-place import keeps the inspection open on a reused id, so the session is
  // taken when the inspected card changes, not each time it is measured again.
  const inspectionRef = useRef({ objectId: handSourceObjectId, generation: useGameStore.getState().gameSessionGeneration });
  if (inspectionRef.current.objectId !== handSourceObjectId) {
    inspectionRef.current = { objectId: handSourceObjectId, generation: useGameStore.getState().gameSessionGeneration };
  }

  useLayoutEffect(() => {
    // Same question as the render gate below, spelled the same way: an empty
    // name is a subject, only `null` is "nothing to preview".
    if (cardName == null || handSourceObjectId == null || typeof document === "undefined") {
      setMeasuredHandOrigin(null);
      return;
    }

    const source = findHandSource(handSourceObjectId);
    const art = source?.querySelector<HTMLImageElement>("[data-hand-card-face] img");
    // Only art that actually drew: a request that is pending or failed would underlay nothing or a broken image.
    const artSrc = art?.complete && art.naturalWidth > 0 ? art.currentSrc || art.getAttribute("src") || undefined : undefined;

    // The source card leaves the fan as soon as the hold becomes active. Keep
    // using the geometry captured immediately before that collapse so the
    // preview still grows from the card the player's finger actually lifted.
    if (heldSourceOrigin) {
      setMeasuredHandOrigin({
        objectId: handSourceObjectId,
        origin: {
          objectId: handSourceObjectId,
          sessionGeneration: inspectionRef.current.generation,
          ...heldSourceOrigin,
          boardRight: window.innerWidth - (source ? dockedLogWidth(source) : 0),
        },
        artSrc,
      });
      return;
    }

    // The same hand object can also render inside an overlay (most notably the
    // mulligan screen) while the board's resting PlayerHand remains mounted
    // underneath. Require either desktop hover or the explicit mobile scrub
    // marker so overlays retain their normal preview instead of inheriting the
    // hand-origin animation.
    // The slim hand's hover surface is the card's layer: a lifted card leaves a
    // hold patch under the pointer that is in the layer, not in the card.
    const isActiveHandSource =
      source?.dataset.handTouchActive === "true"
      // A long press leaves no hover behind, and the hold is placed over its card.
      || useUiStore.getState().touchHoldObjectId === handSourceObjectId
      || (!touchInspection
        && (source?.matches(":hover") || source?.closest("[data-hand-peek]")?.matches(":hover")));
    if (!source || !isActiveHandSource) {
      setMeasuredHandOrigin({ objectId: handSourceObjectId, origin: null, artSrc });
      return;
    }

    const measure = () => {
      const next = measureHandOrigin(handSourceObjectId, source, inspectionRef.current.generation);
      setMeasuredHandOrigin((previous) => {
        const origin = previous?.origin;
        return origin?.objectId === next.objectId && origin.bottom === next.bottom
          && origin.centerX === next.centerX && origin.rotation === next.rotation
          && origin.width === next.width && origin.boardRight === next.boardRight
          && origin.sessionGeneration === next.sessionGeneration
          && previous?.artSrc === artSrc
          ? previous : { objectId: next.objectId, origin: next, artSrc };
      });
    };
    const stop = observeViewportSize(measure);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(source);
    const board = source.closest("[data-game-board-column]");
    if (board) observer?.observe(board);
    return () => {
      stop();
      observer?.disconnect();
    };
  }, [cardName, handSourceObjectId, heldSourceOrigin, logPanelOpen, touchInspection]);

  useEffect(() => {
    if (!isHeldCardDrag) {
      setDragHandoffComplete(false);
      return undefined;
    }

    if (animationSpeedMultiplier <= 0) {
      setDragHandoffComplete(true);
      return undefined;
    }

    const durationMs = (shouldReduceMotion ? 60 : 120) * animationSpeedMultiplier;
    const timeoutId = window.setTimeout(() => {
      setDragHandoffComplete(true);
    }, durationMs);

    return () => window.clearTimeout(timeoutId);
  }, [animationSpeedMultiplier, isHeldCardDrag, shouldReduceMotion]);

  // Keep the large inspection card alive just long enough to crossfade into
  // the lifted card. The hand-sized drag visual already tracks the live finger
  // position, so translating this second copy during the handoff would make
  // the same card appear in two moving places at once.
  const hideForDrag = isHeldCardDrag && (dragHandoffComplete || animationSpeedMultiplier <= 0);

  const handMeasurementReady =
    handSourceObjectId == null || measuredHandOrigin?.objectId === handSourceObjectId;
  const handOrigin =
    measuredHandOrigin && measuredHandOrigin.objectId === handSourceObjectId
      ? measuredHandOrigin.origin
      : null;
  // A hand browse is one continuous preview session. Keeping this key stable
  // across adjacent cards prevents AnimatePresence from leaving a trail of
  // full-size previews that shrink onto previously scrubbed hand slots. The
  // initial appearance and final dismissal still mount/unmount normally.
  const previewKey = handOrigin != null && !position && !dockSide
    ? "hand-preview"
    : `${objectId ?? cardName}:${faceIndex ?? 0}:${scryfallId ?? ""}`;

  const mouseHandHover = handSourceObjectId != null && !position && !dockSide && !touchInspection
    && mobileHandGesture == null;
  const measuringNextHover = cardName != null && mouseHandHover && !handMeasurementReady;
  const handArtSrc = measuredHandOrigin?.objectId === handSourceObjectId ? measuredHandOrigin?.artSrc : undefined;

  // CR 709.5: a permanent with a shared type line doesn't have the name
  // of a half it hasn't unlocked, and CR 709.5d gives a copy of a Room
  // neither unlocked designation — so it has NO name at all. Its art
  // still resolves from the object's `printed_ref`, so an empty name is
  // a preview subject like any other. Only `null` is the caller's
  // "show nothing".
  const preview = useMemo(() => cardName != null && handMeasurementReady && !hideForDrag ? (
    <CardPreviewInner
      key={previewKey}
      cardName={cardName}
      objectId={objectId}
      objectGeneration={objectGeneration}
      openedAs={openedAs}
      backCatalogName={backCatalogName}
      backFaceName={backFaceName ?? null}
      showsOtherFace={showsOtherFace}
      onSwitchFace={onSwitchFace}
      faceIndex={faceIndex}
      position={position}
      scryfallId={scryfallId}
      sourcePrinting={sourcePrinting}
      openedPrinting={openedPrinting}
      dockSide={dockSide}
      fromDialog={fromDialog}
      dockPosition={dockPosition}
      onDismiss={onDismiss}
      mobileLayout={mobileLayout}
      touchInspection={touchInspection}
      handOrigin={handOrigin}
      handArtSrc={handArtSrc}
      mobileHandGesture={mobileHandGesture}
    />
  ) : null, [
    backCatalogName, backFaceName, cardName, dockPosition, dockSide, faceIndex, fromDialog,
    handArtSrc, handMeasurementReady, handOrigin, hideForDrag, mobileHandGesture, mobileLayout,
    objectGeneration, objectId, onDismiss, onSwitchFace, openedAs, openedPrinting, position, previewKey, scryfallId,
    showsOtherFace, sourcePrinting, touchInspection,
  ]);
  const measuredMousePreview = mouseHandHover && handOrigin != null ? preview : null;
  const [lastMeasuredMousePreview, setLastMeasuredMousePreview] = useState(measuredMousePreview);
  if (!measuringNextHover && lastMeasuredMousePreview !== measuredMousePreview) {
    setLastMeasuredMousePreview(measuredMousePreview);
  }

  if (hideForDrag) return null;

  // Keep the measured card present until its replacement is ready. An empty
  // presence boundary in the measurement commit starts a shrink to the hand.
  return <AnimatePresence>{measuringNextHover ? lastMeasuredMousePreview : preview}</AnimatePresence>;
}

/** The latest value seen while `current` held; once it stops holding, that value stays. */
function useRetainedWhileStale<T>(live: T, current: boolean): T {
  const retained = useRef(live);
  if (current) retained.current = live;
  return current ? live : retained.current;
}

/**
 * The game-store display inputs a preview reads besides its own object, read in one place.
 * A preview that outlives the game it was opened in must keep ALL of these from that game
 * together, so a restore can never set one game's price, counters or combat next to another's
 * power and toughness. Add any new game-store read for the preview HERE, not in a child.
 * The viewer's seat, spectator mode and opponents' display names, and the card-back sleeve,
 * are read separately.
 */
function useLivePreviewGameReads(obj: GameObject | null, printedBackFaceCost: ManaCost | undefined) {
  const objectId = obj?.id;
  const key = objectId == null ? undefined : String(objectId);
  return {
    spellCost: useGameStore((s) => (key == null ? undefined : s.spellCosts[key])),
    backFaceCost: useBackFaceSpellCost(objectId, printedBackFaceCost),
    legalActionsByObject: useGameStore((s) => s.legalActionsByObject),
    attribution: useGameStore((s) => (key == null ? undefined : s.gameState?.attribution?.[key])),
    objects: useGameStore((s) => s.gameState?.objects),
    transientContinuousEffects: useGameStore((s) => s.gameState?.transient_continuous_effects),
    keywordMarkers: useGameStore((s) => getKeywordRows(s.gameState?.derived, objectId)),
    previewOnlyKeywords: useGameStore((s) => getKeywordRows(s.gameState?.derived, objectId, "preview_only_keywords")),
    battlefieldClassLevel: useGameStore((s) => objectId == null ? undefined
      : s.gameState?.derived?.battlefield_statuses?.[objectId]?.find((row) => row.kind === "class_level")?.level),
    counterDisplay: useCounterDisplay(objectId ?? -1),
    attacker: useGameStore((s) =>
      objectId == null ? undefined : s.gameState?.combat?.attackers.find((a) => a.object_id === objectId),
    ),
    attackTarget: useGameStore((s) =>
      key == null ? undefined : s.gameState?.derived?.attack_targets?.[key],
    ),
    activationPreviewText: useGameStore((s) =>
      key == null ? undefined : s.gameState?.derived?.activation_preview_text?.[key],
    ),
    gameId: useGameStore((s) => s.gameId),
    gameMode: useGameStore((s) => s.gameMode),
  };
}

type PreviewGameReads = ReturnType<typeof useLivePreviewGameReads>;

/** The preview container's 1px border on each side; the card frame is inset by it. */
const PREVIEW_BORDER_PX = 2;

/**
 * The centred touch hold's card size. The percentage is the card's LONG edge,
 * taken from the viewport height: 86% on a landscape phone, 70% on a landscape
 * tablet, 56% on a portrait phone and 42% on a portrait tablet (a tablet's
 * shorter side is >= 600). A rotated (landscape-art)
 * face swaps which edge that long side is, so its width carries the percentage.
 * The short edge follows the card's 5:7 ratio, the width never exceeds 90vw, and
 * the whole card is then drawn at TOUCH_HOLD_SCALE of that.
 */
const TOUCH_HOLD_SCALE = 0.85;

function touchHoldCardSize(viewportWidth: number, viewportHeight: number, rotated: boolean) {
  const shortSide = Math.min(viewportWidth, viewportHeight);
  const tablet = shortSide >= 600;
  const fraction = viewportWidth > viewportHeight ? (tablet ? 0.7 : 0.86) : tablet ? 0.42 : 0.56;
  // The hold never shrinks below what the old bottom-anchored Zoom showed on a
  // narrow viewport: a 190px-wide fan card (266px tall, 5:7), or 80vh when that
  // is shorter still.
  const longSide = Math.max(viewportHeight * fraction, Math.min(viewportHeight * 0.8, 266));
  const width = TOUCH_HOLD_SCALE * Math.min(rotated ? longSide : (longSide * 5) / 7, viewportWidth * 0.9);
  return { width, height: rotated ? (width * 5) / 7 : (width * 7) / 5 };
}

function CardPreviewInner({
  cardName,
  objectId,
  objectGeneration,
  openedAs,
  backFaceName: backFaceNameProp,
  showsOtherFace,
  onSwitchFace,
  backCatalogName,
  faceIndex,
  position,
  scryfallId,
  sourcePrinting,
  openedPrinting,
  dockSide,
  fromDialog,
  dockPosition,
  onDismiss,
  mobileLayout,
  touchInspection,
  handOrigin,
  handArtSrc,
  mobileHandGesture,
}: {
  cardName: string;
  objectId?: number | null;
  objectGeneration?: number;
  openedAs?: string | null;
  backFaceName: string | null;
  showsOtherFace: boolean;
  onSwitchFace?: () => void;
  backCatalogName?: string;
  faceIndex?: number;
  position?: { x: number; y: number };
  scryfallId?: string;
  sourcePrinting?: SourcePrinting;
  openedPrinting?: CardPrinting;
  dockSide?: boolean;
  fromDialog?: boolean;
  dockPosition?: CardPreviewDockPosition;
  onDismiss?: () => void;
  mobileLayout?: CardPreviewProps["mobileLayout"];
  touchInspection?: boolean;
  handOrigin: HandPreviewOrigin | null;
  handArtSrc?: string;
  mobileHandGesture: MobileHandGesture | null;
}) {
  const isPresent = useIsPresent();
  const { t } = useTranslation("game");
  const inspectedObjectId = useUiStore((s) => s.inspectedObjectId);
  const previewObjectId = objectId === undefined ? inspectedObjectId : objectId;
  // A finger/pen held on this card owns a centred, viewport-sized view. The
  // store only names the hold while the finger is down, so mouse hover and the
  // board/drawer previews never take this path.
  const touchHoldObjectId = useUiStore((s) => s.touchHoldObjectId);
  // Lifting the finger clears the hold in the same update that closes the zoom. The leaving
  // zoom keeps the centred view it had, or it would redraw as the hand hover on its way out.
  const touchHoldPreview = useRetainedWhileStale(
    touchHoldObjectId != null && previewObjectId != null && touchHoldObjectId === previewObjectId,
    isPresent,
  );
  // Past a replaced game the id names whatever the new game put there.
  const inObjectsGame = useGameStore(
    (s) => objectGeneration === undefined || s.gameSessionGeneration === objectGeneration,
  );
  // A face-down card's sleeve is part of what the closing zoom shows, so it stays with the card.
  const sleeve = useRetainedWhileStale(useObjectBack(inObjectsGame ? previewObjectId : null), inObjectsGame);
  const dismissPreview = useUiStore((s) => s.dismissPreview);
  const showDebugId = useUiStore((s) => s.debugPanelOpen || s.debugInteractionMode);
  const liveObj = useGameStore((s) => {
    const object = previewObjectId != null && inObjectsGame ? s.gameState?.objects[previewObjectId] : undefined;
    return object && (openedAs == null || isOpenlyNamed(object, openedAs)) ? object : null;
  });
  // A zoom that is still closing after the game was replaced keeps the last object
  // it showed, so its art and cost do not change while it fades out.
  const lastObjRef = useRef(liveObj);
  if (inObjectsGame) lastObjRef.current = liveObj;
  const obj = inObjectsGame ? liveObj : lastObjRef.current;
  // Catalog previews may inherit legacy inspection metadata, but not owner art.
  const ownerLookup = objectId !== undefined && obj ? cardImageLookup(obj) : undefined;
  const ownerPrinting = ownerLookup?.ownerPrinting;
  const ownerPrintedRef = ownerLookup ? ownerPrintedRefOf(ownerLookup) : undefined;
  // `card_report` context needs a live, participating game: `obj == null` (deck
  // builder) has no zone and a possibly-stale `gameMode`, `gameId == null` means
  // no game at all, and spectators don't report — building no context in these
  // cases keeps both the event and the button's wrapper elements out entirely.
  const gameReads = useRetainedWhileStale(
    useLivePreviewGameReads(obj, obj?.back_face?.mana_cost),
    inObjectsGame,
  );
  const { gameId, gameMode } = gameReads;

  // Auto-derive back face name from " // " separator when not explicitly provided
  // (e.g., deck builder passes "Delver of Secrets // Insectile Aberration" as cardName)
  const backFaceName = backFaceNameProp ?? (
    cardName.includes(" // ") ? cardName.split(" // ")[1] : null
  );

  // For DFC names ("Front // Back"), extract the front face name for engine lookup
  const frontFaceName = cardName.includes(" // ") ? cardName.split(" // ")[0] : cardName;

  // When no game object exists (deck builder context), look up engine-parsed data via WASM.
  // Fetch both faces so Alt+Ctrl shows the back face's parsed data.
  const engineFrontFace = useEngineCardData(obj ? null : frontFaceName);
  const engineBackFace = useEngineCardData(obj ? null : backFaceName);

  const isToken = obj?.display_source === "Token";
  // Face-down permanents (#7547): opponents preview the cause MARKER full
  // size (it carries the mechanic's reminder text); the controller previews
  // the real card alone — the marker would only cover its rules text, and the
  // controller already knows the mechanic (playtest call, 2026-08-19).
  const previewMarkerRef = faceDownMarkerRef(
    obj?.face_down ?? false,
    obj?.face_down_cause,
  );
  const markerIsPrimary =
    previewMarkerRef != null && obj != null && shouldRenderCardBack(obj);
  // A hidden face-down PERMANENT whose cause has NO marker printing (unknown
  // cause from an older save, or the Ixidron class) still gets a preview: the
  // plain card back. It reveals nothing (CR 708.2a — the public face is a
  // blank 2/2), and every art lookup below is suppressed so neither the
  // generic label nor a blanked ref can leak into a network search.
  // Battlefield only: a face-down card in a hidden zone (hideaway exile,
  // issue #2889) has no public characteristics at all and keeps no preview.
  const genericFaceDownBack =
    obj != null
    && obj.zone === "Battlefield"
    && shouldRenderCardBack(obj)
    && previewMarkerRef == null;
  // For transformed DFCs, the active face is the back (Scryfall faceIndex 1).
  // The engine swaps obj.name to the active face, but Scryfall always indexes
  // 0=front, 1=back regardless of search name — so we must flip the index.
  const isTransformed = obj?.transformed ?? false;
  const defaultFaceIndex = faceIndex ?? (isTransformed ? 1 : 0);
  // Battlefield path: route through oracle_id when the engine attached one.
  // Deck-builder path: `obj` is null, so we keep the name-based fallback.
  const suppressArtLookup = markerIsPrimary || genericFaceDownBack;
  // Parse details are identity lookups too. A stale concealed object may still
  // carry its real name or face metadata, so neither face may cross this same
  // hidden-information boundary.
  const lookupName = suppressArtLookup ? null : obj?.name ?? frontFaceName;
  const frontParseDetails = useCardParseDetails(lookupName);
  const backParseDetails = useCardParseDetails(suppressArtLookup ? null : backFaceName);
  const opened = useOpenedPrinting(suppressArtLookup ? null : cardName, openedPrinting);
  const primaryImage = useCardImage(
    suppressArtLookup ? "" : !obj && backCatalogName ? frontFaceName : cardName,
    {
      size: "normal",
      faceIndex: defaultFaceIndex,
      isToken: isToken || markerIsPrimary,
      tokenFilters: isToken && obj && !suppressArtLookup
        ? tokenFiltersForObject(obj)
        : undefined,
      tokenImageRef: markerIsPrimary
        ? previewMarkerRef
        : isToken && obj && !genericFaceDownBack
          ? obj.token_image_ref
          : undefined,
      oracleId: suppressArtLookup ? undefined : obj?.printed_ref?.oracle_id,
      faceName: suppressArtLookup ? undefined : obj?.printed_ref?.face_name,
      scryfallId: suppressArtLookup ? undefined : scryfallId,
      sourcePrinting: suppressArtLookup ? undefined : sourcePrinting,
      ownerPrinting: suppressArtLookup ? undefined : ownerPrinting,
      ownerPrintedRef: suppressArtLookup ? undefined : ownerPrintedRef,
      ...(opened && { ...opened, faceName: undefined }),
    },
  );
  const classLevel = obj?.zone === "Battlefield" ? gameReads.battlefieldClassLevel
    : shouldRenderCardBack(obj ?? undefined) ? undefined : obj?.class_level;
  const previewRef = useRef<HTMLDivElement | null>(null);
  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  const frameRef = useRef<number | null>(null);
  const altHeld = useUiStore((s) => s.altHeld);
  const previewSticky = useUiStore((s) => s.previewSticky);
  const [ctrlHeld, setCtrlHeld] = useState(false);
  const narrowViewport = useIsMobile();
  const isMobile = narrowViewport && mobileLayout !== "hover";
  const isCompactHeight = useIsCompactHeight();
  const [mobileOtherFace, setMobileOtherFace] = useState(false);
  const canSwitchFaces = !suppressArtLookup && backFaceName != null && !primaryImage.isFlip;
  // A held hand card closes when the finger lifts, so it has no tap to switch faces with.
  const canTapToSwitchFaces = canSwitchFaces && !touchHoldPreview
    && (touchInspection || (isMobile && mobileLayout === "modal"));
  const usesOverlay = isMobile || canTapToSwitchFaces;
  const [viewport, setViewport] = useState(() => ({
    width: typeof window === "undefined" ? 1440 : window.innerWidth,
    height: typeof window === "undefined" ? 900 : window.innerHeight,
  }));
  useEffect(() => observeViewportSize(() => {
    setViewport((previous) => previous.width === window.innerWidth && previous.height === window.innerHeight
      ? previous
      : { width: window.innerWidth, height: window.innerHeight });
  }), []);
  const shouldReduceMotion = useReducedMotion();
  const animationSpeedMultiplier = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const showCardPreviewFooter = usePreferencesStore((s) => s.showCardPreviewFooter) ?? true;

  useEffect(() => {
    if (typeof window === "undefined") return undefined;

    function handleKeyDown(event: KeyboardEvent) {
      if (event.key === "Control") setCtrlHeld(true);
    }

    function handleKeyUp(event: KeyboardEvent) {
      if (event.key === "Control") setCtrlHeld(false);
    }

    window.addEventListener("keydown", handleKeyDown, true);
    window.addEventListener("keyup", handleKeyUp);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, true);
      window.removeEventListener("keyup", handleKeyUp);
    };
  }, []);

  // Kamigawa flip cards print both halves in one image, the alternate half
  // rotated 180°. There's no second face to fetch, so Ctrl spins the same image
  // 180° (flip180) instead of swapping faces the way DFC/MDFC do (showOtherFace).
  const flip180 = !isMobile && ctrlHeld && primaryImage.isFlip;
  const facesSwitched = (!isMobile && ctrlHeld) || (canTapToSwitchFaces && mobileOtherFace);
  const showOtherFace = canSwitchFaces && facesSwitched !== showsOtherFace;
  // Fetch the other face when selected (hook must always be called, but with empty
  // string when not needed so useCardImage short-circuits without a network request).
  // Battlefield path: the back_face's printed_ref carries the other face's
  // oracle_id (same as front for DFC/MDFC) and the other face's name.
  // Name-based lookups keep the catalog key, unless the back has its own entry.
  const otherFaceIndex = isTransformed ? 0 : 1;
  const otherFaceOracleId = showOtherFace
    ? obj?.back_face?.printed_ref?.oracle_id
    : undefined;
  const otherFaceName = showOtherFace
    ? obj?.back_face?.printed_ref?.face_name
    : undefined;
  const otherFaceCatalogName = obj ? backFaceName! : backCatalogName ?? cardName;
  const otherFaceImgResult = useCardImage(showOtherFace ? otherFaceCatalogName : "", {
    size: "normal",
    faceIndex: !obj && backCatalogName ? 0 : otherFaceIndex,
    oracleId: otherFaceOracleId,
    faceName: otherFaceName,
    sourcePrinting: showOtherFace && !obj ? sourcePrinting : undefined,
    ownerPrinting: showOtherFace ? ownerPrinting : undefined,
    ...(showOtherFace && opened && { ...opened, faceName: backFaceName ?? undefined }),
  });

  const activeImage = showOtherFace ? otherFaceImgResult : primaryImage;
  const activeArt: CardPreviewArt = genericFaceDownBack
    || (markerIsPrimary && !activeImage.isLoading && !activeImage.src)
    ? { kind: "back", sleeve }
    : {
        kind: "face",
        src: activeImage.src,
        isLoading: activeImage.isLoading,
        isRotated: activeImage.isRotated,
        isFlip: activeImage.isFlip,
        ownerFace: activeImage.ownerFace,
        foilObjectId: obj?.id,
        advanceFailedSource: activeImage.advanceFailedSource,
        reload: activeImage.reload,
        cardArtFailed: activeImage.cardArtFailed,
      };
  const activeRotated = activeArt.kind === "face" && activeArt.isRotated;
  const activeImageSrc = activeArt.kind === "face" ? activeArt.src : null;
  const activeImageIsLoading = activeArt.kind === "face" && activeArt.isLoading;
  const displayName = showOtherFace ? backFaceName! : cardName;
  const showInfoPanel = obj?.zone === "Battlefield";
  const handPreview = handOrigin != null && !position && !dockSide;
  // Kept by value: the positioning effect reads it, and a new object on every
  // render would restart the entrance.
  const touchHoldCard = useMemo(
    () => (touchHoldPreview ? touchHoldCardSize(viewport.width, viewport.height, activeRotated) : null),
    [touchHoldPreview, viewport.width, viewport.height, activeRotated],
  );
  // The face's art lookup settled with no art: the one answer every surface
  // below reads. `isLoading` is load-bearing, not decoration: `useCardImage`
  // assigns `src` in a post-render effect, so `src` is null on EVERY first
  // paint, and deriving this from `!src` alone would flash the artless tile
  // before every normal card's art. A hidden face's art is the card back, so
  // it never gets here.
  const missingArt = activeArt.kind === "face" && !activeArt.isLoading && !activeArt.src
    ? activeArt
    : null;
  // The mobile preview's artless tile shows the card's rules text, so the card
  // stays readable while its art is missing, and names the card in the same
  // language. As in `CardImage`, the lookup waits until the tile shows. Without
  // a game object the front face is already looked up, and a token carries its
  // own rules text. The preview that follows a finger held on the hand takes no
  // taps and closes when the finger lifts, so it keeps its name-only
  // placeholder; the hand drawer's modal preview carries the text and reload.
  const showsMobileArtFallback = missingArt != null && usesOverlay && !handPreview && !suppressArtLookup;
  const objectFallbackFace = useEngineCardData(
    showsMobileArtFallback && obj && !isToken ? displayName : null,
  );
  const fallbackFace = obj ? objectFallbackFace : showOtherFace ? engineBackFace : engineFrontFace;
  const artFallback = missingArt && {
    name: fallbackFace?.name ?? displayName,
    rulesText: isToken ? obj?.token_rules_text : fallbackFace?.oracle_text ?? undefined,
    reload: missingArt.reload,
  };
  // This preview's own art is on screen, but another surface of the card shows
  // none because its image failed: a battlefield tile asks for a smaller
  // image, so its failure never reaches this request. The preview offers that
  // surface's reload too. A hidden face never asks for the card's art, so its
  // image result carries no failure.
  const reloadOtherSurfaces = !suppressArtLookup
    && activeArt.kind === "face"
    && activeArt.src
    && activeArt.cardArtFailed
    ? activeArt.reload
    : undefined;
  const infoPanelHeight = showCardPreviewFooter && showInfoPanel ? 120 : 0;
  const [handChrome, setHandChrome] = useState(0);
  const fittedHand = handPreview && !narrowViewport;
  const aspect = activeRotated ? 680 / 488 : 488 / 680;
  // Taller than a short window allows, the zoom keeps main's fit; otherwise the
  // card stands 58% of the viewport tall. A landscape face scales its long side.
  const zoomWidth = isCompactHeight
    ? Math.min(
      Math.min(Math.max(190, viewport.width * 0.18), 300 * screenScale()) * (activeRotated ? aspect : 1),
      0.36 * viewport.width, 0.66 * viewport.height * aspect,
    )
    : Math.min(viewport.width * 0.9,
      Math.max(Math.min(Math.max(viewport.width * 0.18, 190), 300), viewport.height * 0.58 * (5 / 7))
        * (activeRotated ? 7 / 5 : 1));
  const handWidth = fittedHand ? Math.max(1, Math.min(
    viewport.width - 32, (viewport.height - 16 - handChrome) * aspect,
    Math.max(handOrigin.width, zoomWidth),
  )) : null;
  const needsDetailView = handWidth != null && handOrigin != null && handWidth < handOrigin.width;
  useLayoutEffect(() => {
    const preview = previewRef.current;
    const frame = preview?.querySelector<HTMLElement>("[data-hand-preview-frame]");
    if (!fittedHand || needsDetailView || !preview || !frame) return;
    const measure = () => setHandChrome(Math.max(0, preview.offsetHeight - frame.offsetHeight));
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(preview);
    observer?.observe(frame);
    return () => observer?.disconnect();
  }, [altHeld, fittedHand, needsDetailView]);
  const portraitPreviewWidth = handPreview
    ? Math.min(Math.max(viewport.width * 0.18, 190), 300)
    : Math.min(Math.max(viewport.width * 0.26, 220), 472 * screenScale());
  const margin = 16;
  // A wing has no hand origin. Read its inherited log width after the
  // layout commits, even when the viewport and card dimensions stay put.
  const wingHold = touchHoldPreview && !handOrigin;
  const wingLogOpen = useUiStore((s) => wingHold && s.logPanelOpen);
  const [wingLogWidth, setWingLogWidth] = useState(0);
  useLayoutEffect(() => {
    if (!wingHold) return;
    const row = document.querySelector<HTMLElement>("[data-player-hand]");
    const measure = () => setWingLogWidth(row ? dockedLogWidth(row) : 0);
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    if (row) observer?.observe(row);
    return () => observer?.disconnect();
  }, [wingHold, wingLogOpen, viewport.width]);
  const holdBoardRight = handOrigin?.boardRight ?? viewport.width - wingLogWidth;
  const holdLeft = touchHoldCard ? Math.max(margin, sideInset("left")) : margin;
  const holdRight = touchHoldCard
    ? Math.min(holdBoardRight - margin, viewport.width - Math.max(margin, sideInset("right")))
    : viewport.width;
  // Clamp the box itself before positioning it. A rotated Room can be
  // wider than the space left of a docked log on a tall portrait display.
  const previewWidth = touchHoldCard
    ? Math.min(touchHoldCard.width + PREVIEW_BORDER_PX, Math.max(PREVIEW_BORDER_PX + 1, holdRight - holdLeft))
    : handWidth ?? (activeRotated ? portraitPreviewWidth * 1.4 : portraitPreviewWidth);
  const previewHeight = (touchHoldCard
    ? (previewWidth - PREVIEW_BORDER_PX) * touchHoldCard.height / touchHoldCard.width + PREVIEW_BORDER_PX
    : handWidth != null ? handWidth / aspect + handChrome : activeRotated
      ? portraitPreviewWidth
      : Math.min(viewport.height * 0.8, portraitPreviewWidth * (7 / 5)))
    + infoPanelHeight;
  const viewportWidth = viewport.width;
  const viewportHeight = viewport.height;
  const gap = 20;
  const dockRight = `calc(env(safe-area-inset-right) + 1rem + var(--game-right-rail-offset, 0px) + max(${fromDialog ? "0px" : "var(--game-log-width, 0px)"}, var(--right-drawer-width, 0px)))`;
  const dockTop = "calc(env(safe-area-inset-top) + var(--game-top-overlay-offset, 0px) + 1rem)";
  const topInset = dockSide && dockPosition !== "middle-right" && !position ? dockTop : `${margin}px`;
  const defaultDesktopStyle: React.CSSProperties =
    dockSide && dockPosition === "middle-right"
      ? {
          right: dockRight,
          ...(infoPanelHeight
            ? { top: "50%", translate: "0 -50%" }
            : { top: `calc(50% - ${previewHeight / 2}px)` }),
        }
      : {
          right: dockRight,
          top: dockTop,
        };

  // The dialog keeps the pointer, so a finger can't scroll this preview. Give it
  // no scroll area and no Alt hint. Either could take the room of a detail row.
  const touchFromDialog = fromDialog && touchInspection;
  const docksAtTop = dockSide && dockPosition !== "middle-right" && !position
    && !usesOverlay && !handOrigin && !touchHoldCard;
  useLayoutEffect(() => {
    const preview = previewRef.current;
    if (!docksAtTop || !preview) return;
    // A preview that followed the pointer onto a dialog kept the position
    // written below, over the dialog's choices.
    preview.style.left = "";
    preview.style.right = dockRight;
    preview.style.top = dockTop;
  }, [docksAtTop, dockRight, dockTop]);

  // A docked preview can lie over the card it shows, and its counter, keyword and
  // scrolling rows would then take a click meant for that card. While they overlap,
  // a hover's preview leaves the pointer to the card. A pinned one keeps it.
  const hoverDocked = dockSide && !position && !usesOverlay && !handOrigin
    && !touchHoldCard && !previewSticky && !altHeld;
  const [coversCard, setCoversCard] = useState(false);
  useLayoutEffect(() => {
    const preview = previewRef.current;
    const card = hoverDocked && previewObjectId != null ? ownPermanentSurface(previewObjectId) : null;
    if (!preview || !card) {
      setCoversCard(false);
      return;
    }
    const measure = () => {
      const shown = preview.getBoundingClientRect();
      const source = card.getBoundingClientRect();
      setCoversCard(shown.left < source.right && source.left < shown.right
        && shown.top < source.bottom && source.top < shown.bottom);
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(preview);
    observer?.observe(card);
    return () => observer?.disconnect();
  }, [hoverDocked, previewObjectId, dockRight, dockTop]);

  useEffect(() => {
    // `dockSide` keeps the preview pinned to `defaultDesktopStyle` (the
    // top-right rail) by skipping the cursor-follow positioning entirely.
    if (
      typeof window === "undefined"
      || (position && !infoPanelHeight)
      || usesOverlay
      || (dockSide && !position)
      || handOrigin
      || touchHoldCard
    ) return undefined;

    pointerRef.current = position ?? lastPointerPosition;

    const applyPreviewPosition = () => {
      frameRef.current = null;
      const preview = previewRef.current;
      const pointer = pointerRef.current;
      if (!preview || !pointer) return;

      // Clamp against the ACTUAL rendered size, not the image-only estimate:
      // the "Alt: parsed abilities" / "Hold Ctrl" hint bars add height below the
      // card, and clamping on the estimate let that overflow the bottom of short
      // (e.g. tablet) viewports.
      const measuredWidth = preview.offsetWidth || previewWidth;
      const measuredHeight = preview.offsetHeight || previewHeight;
      const left =
        pointer.x > viewportWidth / 2
          ? Math.max(16, pointer.x - measuredWidth - gap)
          : Math.min(pointer.x + gap, viewportWidth - measuredWidth - 16);
      const top = altHeld
        ? margin
        : Math.min(
            Math.max(margin, pointer.y - measuredHeight / 2),
            viewportHeight - measuredHeight - margin,
          );

      preview.style.right = "auto";
      preview.style.left = `${left}px`;
      preview.style.top = `${top}px`;
    };

    const schedulePositionUpdate = () => {
      if (frameRef.current != null) return;
      frameRef.current = window.requestAnimationFrame(applyPreviewPosition);
    };

    const handlePointerMove = (event: MouseEvent) => {
      pointerRef.current = { x: event.clientX, y: event.clientY };
      schedulePositionUpdate();
    };

    // Alt toggles a FROZEN preview. Once the parsed-abilities panel is showing,
    // the user needs to move the cursor ONTO it to click "Report a Problem" or
    // scroll rulings — but a cursor-following panel always sits `gap` px from the
    // pointer and dodges it forever. While Alt is active, skip the mousemove
    // listener so the panel holds its position (it stays top-anchored via
    // `altHeld` in applyPreviewPosition, and the ResizeObserver still re-clamps it
    // as async rulings grow it). Toggling Alt off re-runs this effect (altHeld is
    // a dep) and restores cursor-follow — matching the user's "side"/"follow"
    // preference, since the `dockSide` early-return above already owns "side".
    if (!altHeld && !position) {
      window.addEventListener("mousemove", handlePointerMove);
    }
    schedulePositionUpdate();

    // The preview grows when async content settles (image load, hint bars, face
    // swap); re-clamp on size change so a late-appearing hint bar can't leave the
    // card hanging off the bottom. Source state is also a dependency below:
    // changing an image's intrinsic content does not reliably notify
    // ResizeObserver on every browser.
    const resizeObserver =
      previewRef.current != null && typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => schedulePositionUpdate())
        : null;
    if (resizeObserver && previewRef.current) resizeObserver.observe(previewRef.current);

    return () => {
      window.removeEventListener("mousemove", handlePointerMove);
      resizeObserver?.disconnect();
      if (frameRef.current != null) {
        window.cancelAnimationFrame(frameRef.current);
        frameRef.current = null;
      }
    };
  }, [
    activeImageIsLoading,
    activeImageSrc,
    altHeld,
    dockSide,
    gap,
    handOrigin,
    infoPanelHeight,
    usesOverlay,
    margin,
    position,
    previewHeight,
    previewWidth,
    touchHoldCard,
    viewportHeight,
    viewportWidth,
  ]);

  // Identity + parse counts for the "report this card" button, carrying the
  // DISPLAYED face (back face under Ctrl) so the report matches what the player
  // sees. Undefined outside the current participating game (`obj == null`,
  // `gameId == null`, spectate, or a closing preview whose game was replaced:
  // its retained card would pair with the new game's turn and mode), so the
  // button never renders in the deck builder. On mobile `showOtherFace` is
  // always false, so this resolves to the front face there.
  // No front-face fallback for the counts: if the back face's parse details
  // haven't loaded, 0/0 ("no parse data") is honest — front-face counts under a
  // back-face identity would corrupt the misparse-vs-known-gap triage columns.
  const reportItems = showOtherFace ? backParseDetails : frontParseDetails;
  const reportContext: CardReportContext | undefined =
    !suppressArtLookup && inObjectsGame && obj != null && gameId !== null && gameMode !== "spectate"
      ? {
          oracleId:
            (showOtherFace ? obj.back_face?.printed_ref?.oracle_id : obj.printed_ref?.oracle_id) ?? "",
          faceName:
            (showOtherFace ? obj.back_face?.printed_ref?.face_name : obj.printed_ref?.face_name) ?? "",
          name: showOtherFace ? (obj.back_face?.printed_ref?.face_name ?? backFaceName ?? obj.name) : obj.name,
          zone: obj.zone,
          supported: (reportItems ?? []).filter((item) => item.supported).length,
          total: (reportItems ?? []).length,
        }
      : undefined;

  // A held card sits at the bottom of the screen, over the card it came from
  // and left of the docked log. A wing has no measured origin: it is centred,
  // and kept off the log the same way.
  const touchHoldRestLeft = touchHoldCard
    ? Math.max(holdLeft, Math.min((handOrigin?.centerX ?? viewportWidth / 2) - previewWidth / 2, holdRight - previewWidth))
    : 0;
  const touchHoldX = touchHoldCard && handOrigin
    ? handOrigin.centerX - (touchHoldRestLeft + previewWidth / 2)
    : 0;
  const holdInset = touchHoldCard ? sideInset("bottom") : 0;
  const previewBottom = viewportHeight - holdInset;
  const touchHoldY = touchHoldCard && handOrigin
    ? handOrigin.bottom - previewBottom
    : 0;
  const touchHoldScale = touchHoldCard && handOrigin
    ? Math.min(1, Math.max(0.1, handOrigin.width / previewWidth))
    : 1;
  const handPreviewLeft = handPreview
    ? Math.min(
        Math.max(margin, handOrigin.centerX - previewWidth / 2),
        Math.max(margin, viewportWidth - previewWidth - margin),
      )
    : 0;
  const handPreviewScale = handPreview
    ? Math.min(1, Math.max(0.1, handOrigin.width / previewWidth))
    : 1;
  const handPreviewX = handPreview
    ? handOrigin.centerX - (handPreviewLeft + previewWidth / 2)
    : 0;
  const handPreviewY = handPreview ? handOrigin.bottom - viewportHeight : 0;

  const style: React.CSSProperties = touchHoldCard
    ? {
        left: touchHoldRestLeft,
        bottom: holdInset,
      }
    : handPreview
    ? {
        bottom: 0,
        left: handPreviewLeft,
      }
    : position
      ? (() => {
          const estimatedWidth = Math.min(previewWidth, viewportWidth - margin * 2);
          const estimatedHeight = Math.min(previewHeight, viewportHeight - margin * 2);
          const unclampedLeft =
            position.x > viewportWidth / 2
              ? position.x - previewWidth - gap
              : position.x + gap;
          const unclampedTop = altHeld ? margin : position.y - estimatedHeight / 2;

          return {
            left: Math.min(
              Math.max(margin, unclampedLeft),
              Math.max(margin, viewportWidth - estimatedWidth - margin),
            ),
            top: Math.min(
              Math.max(margin, unclampedTop),
              Math.max(margin, viewportHeight - estimatedHeight - margin),
            ),
          };
        })()
      : defaultDesktopStyle;

  const showsParsedPanel =
    altHeld && !suppressArtLookup && Boolean(frontParseDetails || engineFrontFace);
  // A held card's centred view is not an overlay, unless its art is missing.
  const showsDetailOverlay = (usesOverlay && !handPreview && (!touchHoldCard || showsMobileArtFallback))
    || (needsDetailView && !showsParsedPanel && !touchHoldCard);
  const animatePreview = animationSpeedMultiplier > 0;
  const movePreview = animatePreview && !shouldReduceMotion;
  const previewControls = useAnimationControls();
  const previousHandSourceRef = useRef<number | null>(null);
  const previousHandCenterRef = useRef(0);
  const mouseLedRef = useRef(false);
  const previewX = useMotionValue(0);
  const glideFromRef = useRef<{ x: number; velocity: number } | null>(null);
  const glideAnimationRef = useRef<typeof previewX.animation>(undefined);
  const stopGlide = useCallback(() => {
    const glide = glideAnimationRef.current;
    if (!glide) return;
    glideAnimationRef.current = undefined;
    // Motion can sample a spring when stopping it. Keep the offset at the
    // handoff, and leave any animation now registered on x alone.
    const attached = glide === previewX.animation;
    previewX.jump(previewX.get(), attached);
    if (!attached) glide.stop();
  }, [previewX]);
  useLayoutEffect(() => stopGlide, [stopGlide]);
  const transformOrigin = touchHoldCard
    ? handOrigin
      ? "50% 100%"
      : "50% 50%"
    : handPreview
    ? "50% 100%"
    : position && position.x <= viewportWidth / 2
      ? "0% 50%"
      : "100% 50%";
  const activeMobileHandGesture =
    handPreview
      && mobileHandGesture?.phase === "preview"
      && mobileHandGesture.objectId === previewObjectId
      ? mobileHandGesture
      : null;
  const activeMobileHandDrag =
    handPreview
      && mobileHandGesture?.phase === "drag"
      && mobileHandGesture.objectId === previewObjectId
      ? mobileHandGesture
      : null;
  const activeMobileHandDragObjectId = activeMobileHandDrag?.objectId ?? null;
  const mobileHandPreviewState = activeMobileHandGesture?.castReady
    ? "cast-ready"
    : activeMobileHandGesture?.playable
      ? "playable"
      : undefined;
  const mobileHandHighlightClass = activeMobileHandGesture?.castReady
    ? "ring-2 ring-amber-300 shadow-[0_0_22px_6px_rgba(251,191,36,0.72)]"
    : activeMobileHandGesture?.playable
      ? "ring-2 ring-cyan-400 shadow-[0_0_16px_4px_rgba(34,211,238,0.6)]"
      : "";
  const wobbleHeldPreview =
    activeMobileHandGesture != null
    && animatePreview
    && !shouldReduceMotion;

  // A mouse hover grows the hand zoom a little faster than a touch hold does.
  const handEnterDuration = activeMobileHandGesture ? 0.24 : 0.167;
  const enterDuration = (
    shouldReduceMotion ? 0.12 : handPreview ? handEnterDuration : 0.2
  ) * animationSpeedMultiplier;

  // The mouse's zoom moves with the hand card it stands in for, on the same spring.
  const mouseZoomSpeed = handPreview && !touchHoldCard && mobileHandGesture == null && movePreview
    ? animationSpeedMultiplier
    : undefined;

  useLayoutEffect(() => {
    if (!isPresent || showsDetailOverlay || mouseZoomSpeed == null) stopGlide();
    // A leaving zoom belongs to its exit animation: an imperative one would interrupt it.
    // The short-window detail doesn't subscribe to these controls. Start the
    // arrival when Alt replaces it with a newly mounted Motion element.
    if (!isPresent || showsDetailOverlay) {
      glideFromRef.current = null;
      return;
    }
    if (activeMobileHandDragObjectId != null) {
      const duration = (
        shouldReduceMotion ? 0.06 : 0.12
      ) * animationSpeedMultiplier;
      void previewControls.start({
        opacity: 0,
        rotate: 0,
        scale: 1,
        x: 0,
        y: 0,
        transition: {
          duration,
          ease: "easeOut",
        },
      });
      return;
    }

    const handSourceChanged =
      handOrigin != null
      && (handPreview || touchHoldCard)
      && handOrigin.objectId !== previousHandSourceRef.current;

    const switchesCard = handSourceChanged && previousHandSourceRef.current != null;
    const handPreviewCenter = handPreviewLeft + previewWidth / 2;
    if (mouseZoomSpeed != null) {
      // A middle that shifts under a zoom on its way (a resize, or art that turns out sideways
      // at the edge of the screen) counts as a new place too.
      const underWay = previousHandSourceRef.current != null
        && previousHandCenterRef.current !== handPreviewCenter
        && (glideFromRef.current !== null || previewX.isAnimating()
          || (glideAnimationRef.current != null && previewX.get() !== 0));
      if (switchesCard || underWay) {
        // From card to card the open zoom glides on from where it is painted. Its
        // place changes at once and the transform takes up the difference, so
        // only the transform moves. From its middle: a sideways face is wider.
        glideFromRef.current = {
          x: previewX.get() + previousHandCenterRef.current - handPreviewCenter,
          velocity: glideFromRef.current?.velocity ?? previewX.getVelocity(),
        };
      }
      // A finger's hold moves `left` over time, and setting it would not end that.
      if (!mouseLedRef.current) previewControls.stop();
      mouseLedRef.current = true;
      previousHandSourceRef.current = handOrigin?.objectId ?? null;
      previousHandCenterRef.current = handPreviewCenter;
      // Motion puts a zoom at rest back on its place in the next frame's update, a
      // finger's hold on its old `left` too: hold the start again behind it, before
      // that frame is drawn.
      const from = glideFromRef.current;
      const hold = () => {
        previewControls.set({ left: handPreviewLeft });
        if (from) {
          stopGlide();
          previewX.jump(from.x);
        }
      };
      hold();
      // After the frame that draws the new face: Motion counts the time that
      // takes towards a movement started with it, and would begin with a jump.
      const glide = () => {
        glideFromRef.current = null;
        // Both can be queued across two frame batches: a `hold` left over would stop the glide started here.
        cancelFrame(hold);
        // A spring finishing in update can clear the new spring's MotionValue
        // handle after postRender. Stop the retained spring before replacing it.
        // Stopping clears the value's speed: read it first, so a glide restarted under way keeps it.
        const velocity = from?.velocity ?? previewX.getVelocity();
        stopGlide();
        const pose = previewRestingPose(handPreviewLeft, enterDuration, mouseZoomSpeed);
        void previewControls.start({
          ...pose,
          transition: {
            ...pose.transition,
            x: { ...springAtSpeed(SLIM_HAND_SPRING, mouseZoomSpeed), velocity },
          },
        });
        glideAnimationRef.current = previewX.animation;
      };
      frame.update(hold);
      frame.postRender(glide);
      return () => {
        cancelFrame(hold);
        cancelFrame(glide);
      };
    }

    mouseLedRef.current = false;
    if (switchesCard && handOrigin != null && movePreview) {
      // A scrubbed card becomes the preview itself: reset the one persistent
      // layer to the new source card's exact fan geometry, then grow it into
      // the resting inspection size (centred for a held card). Starting another
      // scrub cancels this motion and restarts from the next source, so no exit
      // clones accumulate.
      previewControls.set({
        left: touchHoldCard ? touchHoldRestLeft : handPreviewLeft,
        opacity: 1,
        rotate: handOrigin.rotation,
        scale: touchHoldCard ? touchHoldScale : handPreviewScale,
        x: touchHoldCard ? touchHoldX : handPreviewX,
        y: touchHoldCard ? touchHoldY : handPreviewY,
      });
    }

    previousHandSourceRef.current = handOrigin != null && (handPreview || touchHoldCard)
      ? handOrigin.objectId
      : null;
    glideFromRef.current = null;
    previousHandCenterRef.current = (touchHoldCard ? touchHoldRestLeft : handPreviewLeft) + previewWidth / 2;
    void previewControls.start(
      previewRestingPose(
        touchHoldCard ? touchHoldRestLeft : handPreview ? handPreviewLeft : undefined,
        enterDuration,
      ),
    );
  }, [
    activeMobileHandDragObjectId,
    animationSpeedMultiplier,
    enterDuration,
    handOrigin,
    handPreview,
    handPreviewLeft,
    handPreviewScale,
    handPreviewX,
    handPreviewY,
    isPresent,
    mouseZoomSpeed,
    movePreview,
    previewControls,
    previewWidth,
    previewX,
    shouldReduceMotion,
    stopGlide,
    touchHoldCard,
    touchHoldRestLeft,
    touchHoldScale,
    touchHoldX,
    touchHoldY,
    showsDetailOverlay,
  ]);

  // Tell the hand fan which card this zoom replaced so it can hide that one
  // card. Published only while the hand-origin zoom is what is on screen, and
  // cleared on unmount, which AnimatePresence defers until the exit animation
  // has shrunk the zoom back onto the card.
  // This zoom instance's claim token: only the instance that claimed the id may
  // release it, so an old exiting zoom never clears a newer zoom's claim.
  const handZoomToken = useRef<number | null>(null);
  if (handZoomToken.current == null) handZoomToken.current = nextHandZoomToken();
  const claimHandZoomSource = useUiStore((s) => s.claimHandZoomSource);
  const releaseHandZoomSource = useUiStore((s) => s.releaseHandZoomSource);
  // The zoom owns the card only while it draws the card: the parsed-abilities
  // panel shows neither art nor cost.
  // The detail view draws the card elsewhere, so the fan keeps its face: no claim.
  const handZoomSourceId = handPreview && !showsParsedPanel && !needsDetailView ? handOrigin.objectId : null;
  const handZoomGeneration = handPreview ? handOrigin.sessionGeneration : null;
  const handZoomOwner = useUiStore((s) => s.handZoomOwner);
  // An exiting zoom (presence ended) keeps its claim but never renews it: a
  // drag start releases the id on purpose while the zoom is still leaving.
  // Reduced motion (or the speed multiplier's fade-only path) does not grow the
  // zoom out of the card: it fades in and out in place. The source may only be
  // hidden while that fade is fully opaque, otherwise the card vanishes before
  // its replacement is visible and pops back after it has faded.
  const fadesInPlace = animatePreview && !movePreview;
  const [fadeSettled, setFadeSettled] = useState(false);
  // The detail view unmounts the zoom, so its next instance has to finish its own fade-in.
  useLayoutEffect(() => {
    if (showsDetailOverlay) setFadeSettled(false);
  }, [showsDetailOverlay]);
  const desktopDrag = useUiStore((s) => handPreview && s.isDragging);
  const [exitInterrupted, setExitInterrupted] = useState(false);
  const hideExit = !isPresent && (desktopDrag || exitInterrupted);
  // An exit variant only picks its destination once. If a drag begins during
  // that trip, stop painting the copy immediately. Keep it hidden even if the
  // drag ends before Motion finishes removing it.
  useLayoutEffect(() => {
    if (isPresent) setExitInterrupted(false);
    else if (desktopDrag) setExitInterrupted(true);
  }, [desktopDrag, isPresent]);
  // Layout effects, like the geometry reset above: claim and release land in the
  // same commit as the zoom, so no frame shows the source card at the zoom's new
  // position, or neither the card nor the zoom. Re-runs when the store's owner
  // changes, so a zoom that is brought back (same key) re-claims after a release.
  useLayoutEffect(() => {
    const token = handZoomToken.current!;
    if (hideExit || handZoomSourceId == null || handZoomGeneration == null) {
      releaseHandZoomSource(token);
      return;
    }
    if (fadesInPlace && (!isPresent || !fadeSettled)) {
      // An exit that starts voids the entrance's completion: if the same zoom is
      // brought back mid-exit it must finish a fresh fade-in before it hides the
      // card again.
      if (fadeSettled && !isPresent) setFadeSettled(false);
      releaseHandZoomSource(token);
      return;
    }
    if (!isPresent) return;
    const state = useUiStore.getState();
    if (
      state.handZoomOwner !== token
      || state.handZoomSourceId !== handZoomSourceId
      || state.handZoomGeneration !== handZoomGeneration
    ) {
      claimHandZoomSource(handZoomSourceId, token, handZoomGeneration);
    }
  }, [hideExit, handZoomSourceId, handZoomGeneration, handZoomOwner, isPresent, fadesInPlace, fadeSettled, claimHandZoomSource, releaseHandZoomSource]);
  // A zoom brought back while it is leaving (same key) is put back by framer at
  // its `initial` pose, which is invisible, and the effect that grows it in does
  // not run again when nothing it reads has changed. Grow it in again here. This
  // is a passive effect so that it lands after framer's own.
  const hasLeftRef = useRef(false);
  const returnPoseRef = useRef(previewRestingPose(undefined, 0));
  returnPoseRef.current = previewRestingPose(
    touchHoldCard ? touchHoldRestLeft : handPreview ? handPreviewLeft : undefined,
    enterDuration,
    mouseZoomSpeed,
  );
  useEffect(() => {
    if (!isPresent) {
      hasLeftRef.current = true;
      return;
    }
    if (!hasLeftRef.current) return;
    hasLeftRef.current = false;
    if (activeMobileHandDragObjectId == null) {
      stopGlide();
      void previewControls.start(returnPoseRef.current);
      if (mouseZoomSpeed != null) glideAnimationRef.current = previewX.animation;
    }
  }, [isPresent, activeMobileHandDragObjectId, mouseZoomSpeed, previewControls, previewX, stopGlide]);
  // Released when this zoom finally unmounts, which AnimatePresence defers until
  // the exit animation has shrunk the zoom back onto the card.
  useLayoutEffect(() => {
    const token = handZoomToken.current!;
    return () => releaseHandZoomSource(token);
  }, [releaseHandZoomSource]);

  // Touch inspections can use the overlay at any viewport width. A held hand card is the
  // exception: it uses the same bottom-anchored Arena animation as desktop so
  // the player can keep their finger down and scrub the stable fan beneath it.
  // A desktop hover that can't fit a zoom still leaves the fan painted and
  // hit-testable, including while the cursor sits still over its source.
  // Alt's parsed-abilities panel is not held to the card's size, so it still opens.
  // A centred touch hold is the other exception: touch holds use the non-blocking
  // zoom unless the mobile art fallback needs the modal, so the finger keeps
  // owning the gesture.
  if (showsDetailOverlay) {
    return (
      <MobilePreviewOverlay
        cardName={displayName}
        art={activeArt}
        flip180={flip180}
        fallback={artFallback}
        reloadOtherSurfaces={reloadOtherSurfaces}
        onDismiss={onDismiss ?? dismissPreview}
        layout={needsDetailView
          ? (!isMobile && !previewSticky ? "passive" : "modal")
          : mobileLayout === "compact" ? "compact" : "modal"}
        onSwitchFace={onSwitchFace
          ?? (canTapToSwitchFaces ? () => setMobileOtherFace((other) => !other) : undefined)}
        report={reportContext}
      />
    );
  }

  // An open zoom leaves by shrinking back onto its source card. A centred touch
  // hold without a measured origin (a wing, or a tablet long press) fades.
  // Lifted while it was fading into the dragged card, it keeps fading instead.
  const holdReturnsToCard = movePreview
    && activeMobileHandDragObjectId == null
    && (touchHoldCard ? handOrigin != null : handPreview);

  return (
    <motion.div
      ref={previewRef}
      className={`fixed z-[100] pointer-events-none drop-shadow-[0_22px_28px_rgba(0,0,0,0.62)] ${coversCard ? "[&_*]:pointer-events-none!" : ""}`}
      style={{ ...style, x: previewX, transformOrigin, visibility: hideExit ? "hidden" : undefined }}
      initial={
        animatePreview
          ? touchHoldCard
            ? handOrigin && movePreview
              ? {
                  opacity: 1,
                  rotate: handOrigin.rotation,
                  scale: touchHoldScale,
                  x: touchHoldX,
                  y: touchHoldY,
                }
              : { opacity: 0, scale: movePreview ? 0.975 : 1, y: movePreview ? 6 : 0 }
            : handPreview && movePreview
              ? {
                  opacity: 1,
                  rotate: handOrigin.rotation,
                  scale: handPreviewScale,
                  x: handPreviewX,
                  y: handPreviewY,
                }
              : { opacity: 0, scale: movePreview ? 0.975 : 1, y: movePreview ? 6 : 0 }
          : false
      }
      animate={previewControls}
      onAnimationComplete={(definition) => {
        // Only an arrival counts: framer also completes its own return to `initial`.
        if (isPresent && (definition as { opacity?: number } | undefined)?.opacity !== 0) {
          setFadeSettled(true);
        }
      }}
      exit="dismissed"
      variants={{
        dismissed: () => {
          // Desktop drag takes over the face immediately. Shrinking that preview
          // to the hand now would send a second copy across the lifted card.
          if (handPreview && useUiStore.getState().isDragging) {
            return { opacity: 0, transition: { duration: 0 } };
          }
          // Motion can translate or rotate the source without resizing it.
          // Resolve the destination when exit starts, not when hover began.
          let destination = holdReturnsToCard ? handOrigin : null;
          if (destination && destination.sessionGeneration === useGameStore.getState().gameSessionGeneration) {
            const source = findHandSource(destination.objectId);
            if (source && !source.hasAttribute("data-hand-held-source")) {
              const liveOrigin = measureHandOrigin(destination.objectId, source, destination.sessionGeneration);
              if (liveOrigin.width > 0) destination = liveOrigin;
            }
          }
          // The hand zoom and the hold are both bottom-anchored.
          const restLeft = touchHoldCard ? touchHoldRestLeft : handPreviewLeft;
          return {
            left: destination && !touchHoldCard && mouseZoomSpeed == null ? handPreviewLeft : undefined,
            opacity: animatePreview && !destination ? 0 : 1,
            rotate: destination?.rotation ?? 0,
            scale: destination
              ? Math.min(1, Math.max(0.1, destination.width / previewWidth))
              : movePreview ? 0.985 : 1,
            x: destination ? destination.centerX - (restLeft + previewWidth / 2) : 0,
            y: destination ? destination.bottom - previewBottom : movePreview ? 3 : 0,
            transition: {
              duration: (
                shouldReduceMotion ? 0.08 : handPreview || touchHoldCard ? 0.18 : 0.15
              ) * animationSpeedMultiplier,
              ease: [0.4, 0, 1, 1],
            },
          };
        },
      }}
      data-card-preview
    >
      <motion.div
        className={`relative rounded-[4%] transition-[box-shadow] motion-safe:duration-100 ${mobileHandHighlightClass}`}
        style={{ transformOrigin: "50% 85%" }}
        animate={wobbleHeldPreview ? { rotate: [0, -0.55, 0.55, 0] } : { rotate: 0 }}
        transition={
          wobbleHeldPreview
            ? {
                duration: 1.2 * animationSpeedMultiplier,
                ease: "easeInOut",
                repeat: Infinity,
              }
            : { duration: 0.08 * animationSpeedMultiplier }
        }
        data-mobile-hand-preview-state={mobileHandPreviewState}
        data-mobile-hand-preview-wobble={wobbleHeldPreview || undefined}
      >
        {showsParsedPanel ? (
          <ParsedAbilitiesPanel
            name={showOtherFace ? (engineBackFace?.name ?? backFaceName ?? "") : (obj?.name ?? engineFrontFace?.name ?? frontFaceName)}
            cardTypes={showOtherFace ? engineBackFace?.card_type : (obj?.card_types ?? engineFrontFace?.card_type)}
            keywords={showOtherFace ? undefined : obj?.keywords}
            localizedTypeLine={showOtherFace ? engineBackFace?.localized_type_line : engineFrontFace?.localized_type_line}
            parseDetails={showOtherFace && backParseDetails ? backParseDetails : frontParseDetails}
            maxHeight={viewportHeight - margin * 2}
            report={reportContext}
            onReloadArt={missingArt?.reload ?? reloadOtherSurfaces}
          />
        ) : (
          <CardImagePreview
            cardName={displayName}
            classLevel={classLevel}
            showInfoPanel={showInfoPanel}
            fromDialog={fromDialog}
            maxPreviewHeight={touchFromDialog ? undefined : `calc(100dvh - ${topInset} - ${fromDialog ? 0 : margin}px)`}
            showFooter={showCardPreviewFooter}
            compactDesktop={handPreview && !touchHoldCard}
            fittedWidth={touchHoldCard ? previewWidth : handWidth}
            // The centred hold is a 5:7 card; the hand zoom keeps the printed ratio.
            fittedRatio={touchHoldCard ? { upright: "5 / 7", rotated: "7 / 5" } : undefined}
            obj={obj}
            gameReads={gameReads}
            showOtherFace={showOtherFace}
            otherFaceCost={showOtherFace ? obj?.back_face?.mana_cost ?? null : null}
            art={activeArt}
            underlaySrc={showOtherFace ? undefined : handArtSrc}
            flip180={flip180}
            backFaceHint={primaryImage.isFlip
              ? (flip180 ? null : t("preview.holdCtrlFlip"))
              : !suppressArtLookup && backFaceName != null && !facesSwitched
                ? (isTransformed !== showOtherFace ? t("preview.holdCtrlFront") : t("preview.holdCtrlBack"))
                : null}
            altAvailable={!touchFromDialog && Boolean(frontParseDetails || engineFrontFace)}
            debugObjectId={showDebugId && previewObjectId != null ? previewObjectId : null}
          />
        )}
        {/* The hand zoom lies over its card, so it carries the card's warning. */}
        {handPreview && !showsParsedPanel && (
          <UnimplementedMechanicsBadge mechanics={obj?.unimplemented_mechanics} variant="overlay" />
        )}
      </motion.div>
    </motion.div>
  );
}

/**
 * The mobile modal preview's frame, sized to the drawn card so the frame IS the
 * card: the image, the art fallback tile, the skeleton and the card back all
 * fill it, and nothing can anchor to empty space beside the card (#11001). The
 * width is the smallest of three bounds:
 * - a ceiling: 488px for an upright card, the `normal` image's native width,
 *   so it is never upscaled; 420px across for a rotated card, the cap this
 *   preview already used;
 * - the room across: the screen less padding in portrait, and 45vw in
 *   landscape, which keeps the board in view and leaves the action strip room
 *   on the left;
 * - the room down, converted to a width through the frame's ratio (488:680
 *   upright, 680:488 rotated): the screen less padding, and in portrait less
 *   the action strip under the card as well (5.5rem covers the p-4 padding,
 *   the gap-3 and the strip's 44px pill).
 */
const MOBILE_PREVIEW_FRAME_CLASS = {
  upright: [
    "aspect-[488/680]",
    "w-[min(488px,calc(100vw_-_2rem),calc((100dvh_-_5.5rem)*488/680))]",
    "landscape:w-[min(488px,45vw,calc((100dvh_-_3rem)*488/680))]",
  ].join(" "),
  rotated: [
    "aspect-[680/488]",
    "w-[min(420px,calc(100vw_-_2rem),calc((100dvh_-_5.5rem)*680/488))]",
    "landscape:w-[min(420px,45vw,calc((100dvh_-_3rem)*680/488))]",
  ].join(" "),
};

/** A rotated card's art is upright art turned a quarter inside the 680:488
 *  frame: as wide as the frame is tall and as tall as it is wide, centered
 *  before the turn. */
const MOBILE_PREVIEW_ROTATED_IMAGE_CLASS = [
  "absolute left-1/2 top-1/2 h-[calc(100%*680/488)] w-[calc(100%*488/680)]",
  "-translate-x-1/2 -translate-y-1/2 rotate-90 object-cover",
].join(" ");

/** One button in the mobile preview's action strip, without a text color.
 *  `min-h-11` keeps the touch target at least 44px tall. */
const MOBILE_ACTION_PILL_CLASS = [
  "min-h-11 rounded-full border border-white/20 bg-black/70 px-4 py-2",
  "text-sm font-semibold shadow-lg backdrop-blur active:bg-black/80",
].join(" ");

/**
 * The compact peek's flip button. A long press opens the peek with the finger
 * still down, so the button can appear under it, and lifting the finger then
 * clicks the button. Only a press that began on the button, or the keyboard
 * (`detail === 0`), turns the card.
 */
function PeekFlipButton({ onFlip }: { onFlip: () => void }) {
  const { t } = useTranslation("game");
  const pressedHere = useRef(false);
  return (
    <button
      type="button"
      onPointerDown={() => { pressedHere.current = true; }}
      onClick={(event) => {
        const ownPress = pressedHere.current || event.detail === 0;
        pressedHere.current = false;
        if (ownPress) onFlip();
      }}
      className={`${MOBILE_ACTION_PILL_CLASS} text-white`}
    >
      ⟳ {t("preview.flip")}
    </button>
  );
}

/**
 * Mobile/tablet: card anchored right (landscape) or center (portrait), whole
 * card visible. Its actions (Flip, Reload art, Report) sit in a strip beside the
 * card, left of it in landscape and below it in portrait, so they never cover
 * the card.
 */
function MobilePreviewOverlay({
  cardName,
  art,
  flip180 = false,
  fallback,
  reloadOtherSurfaces,
  onDismiss,
  layout = "modal",
  onSwitchFace,
  report,
}: {
  cardName: string;
  /** The parent's RESOLVED art state (marker / generic back / peek already
   *  applied). The overlay must never run its own lookup: a second
   *  `useCardImage` with raw `printed_ref` fields is exactly the mobile
   *  hidden-information bypass the PR 7551 review flagged. */
  art: CardPreviewArt;
  /** Desktop's held Ctrl on a flip card; a touch screen uses the button. */
  flip180?: boolean;
  /** The artless tile's name, rules text and reload, or null while the face
   *  has art or is still resolving it. Resolved by the parent for the same
   *  reason: the overlay never looks a card up itself. */
  fallback: { name: string; rulesText?: string; reload?: () => void } | null;
  /** Reloads the card's art for another surface that failed while this
   *  preview's own art loaded; the full modal layout shows it as a pill. */
  reloadOtherSurfaces?: () => void;
  onDismiss: () => void;
  layout?: "modal" | "compact" | "passive";
  /** Turns the card over. Shown as a button beside the card, never over it. */
  onSwitchFace?: () => void;
  /** In-game report context; absent in the deck builder. Only the full modal
   *  layout hosts the button. */
  report?: CardReportContext;
}) {
  const { t } = useTranslation("game");
  const src = art.kind === "face" ? art.src : null;
  const isRotated = art.kind === "face" && art.isRotated;
  const isFlip = art.kind === "face" && art.isFlip;

  // Mobile has no Ctrl key, so a Kamigawa flip card's 180° spin is a tap toggle
  // (desktop holds Ctrl). Only the full-screen modal layout hosts that button.
  const [flipped, setFlipped] = useState(false);

  // Compact layout: dismiss on the next tap or scroll anywhere, so no separate
  // dismiss gesture is needed. A press on a control marked
  // `data-keeps-card-preview` belongs to the card shown, so it changes the
  // preview instead of closing it.
  // Listeners attach on a deferred tick so the very tap that opened a compact
  // preview doesn't immediately close it. Capture phase catches nested scrolls.
  useEffect(() => {
    if (layout !== "compact") return undefined;
    const dismissOnPress = (event: Event) => {
      if (event.target instanceof Element && event.target.closest("[data-keeps-card-preview]")) return;
      onDismiss();
    };
    const id = window.setTimeout(() => {
      document.addEventListener("pointerdown", dismissOnPress, true);
      document.addEventListener("scroll", onDismiss, true);
      document.addEventListener("touchmove", dismissOnPress, true);
      document.addEventListener("wheel", onDismiss, true);
    }, 0);
    return () => {
      window.clearTimeout(id);
      document.removeEventListener("pointerdown", dismissOnPress, true);
      document.removeEventListener("scroll", onDismiss, true);
      document.removeEventListener("touchmove", dismissOnPress, true);
      document.removeEventListener("wheel", onDismiss, true);
    };
  }, [layout, onDismiss]);

  if (layout === "compact") {
    // Non-blocking peek: a smaller card, no dimming backdrop, click-through
    // container (taps fall through to the deck so the next card can be tapped
    // directly). In the touch peek, the card itself dismisses on tap.
    const peek = art.kind === "back" ? (
      <CardBackFallback sleeve={art.sleeve} className={`pointer-events-auto w-[min(68vw,calc(60vh*488/680))] rounded-xl border border-white/15 shadow-2xl`} />
    ) : fallback ? (
      <CardArtFallback
        name={fallback.name}
        oracleText={fallback.rulesText}
        variant="peek"
        className={`pointer-events-auto aspect-[5/7] max-h-[60vh] max-w-[68vw] w-[68vw] rounded-xl border border-white/15 shadow-2xl`}
      />
    ) : !src ? (
      // Still resolving. The compact peek is a non-blocking overlay, so it
      // stays empty rather than flashing a skeleton over the board.
      null
    ) : (
      <CardFoilImage
        ownerFace={art.ownerFace}
        foilObjectId={art.foilObjectId}
        src={src}
        {...SUMMONED_CARD_IMAGE_PROPS}
        alt={cardName}
        draggable={false}
        onPointerDown={onDismiss}
        onError={() => art.advanceFailedSource?.(src)}
        className={
          isRotated
            // A quarter turn makes the height set here the width shown. Beside a
            // flip button it also keeps the turned card within the frame's height.
            ? `pointer-events-auto ${onSwitchFace
              ? "h-[min(58vw,calc(60vh*680/488))] w-auto max-w-none shrink-0"
              : "max-h-[58vw] max-w-[80vh]"} rotate-90 rounded-xl border border-white/15 object-contain shadow-2xl`
            : `pointer-events-auto max-h-[60vh] max-w-[68vw] rounded-xl border border-white/15 object-contain shadow-2xl`
        }
      />
    );
    const overlayClass = "pointer-events-none fixed inset-0 z-[100] flex items-center justify-center p-4";
    if (!onSwitchFace) return <div className={overlayClass} data-card-preview>{peek}</div>;
    // The peek can lie over the control that turns its card on the page, so it
    // carries its own. In the body, that button is above the shell's tab bar,
    // which is stacked over the whole page the peek belongs to. The frame holds
    // an upright card's size while the other side loads or lies sideways, so the
    // button stays under the finger for the next press. Frame and button strip
    // meet, so a mouse crosses from one to the other without leaving the preview.
    return createPortal(
      <div className={overlayClass} data-card-preview>
        <div className="flex flex-col items-center">
          <div className="pointer-events-auto flex aspect-[488/680] min-h-0 w-[min(488px,68vw,calc(60vh*488/680))] items-center justify-center">
            {peek}
          </div>
          <div className="pointer-events-auto relative px-2 pt-3" data-keeps-card-preview data-card-preview-actions>
            <PeekFlipButton onFlip={onSwitchFace} />
          </div>
        </div>
      </div>,
      document.body,
    );
  }

  const passive = layout === "passive";
  const hasActions = !passive && (isFlip || onSwitchFace != null || report != null || reloadOtherSurfaces != null);

  // pointerdown (not click): the touch-release that opened this overlay fires
  // pointerup, not pointerdown, so a fresh tap is required to dismiss. Only the
  // card and its action strip take taps, and the wrapper stops their
  // pointerdown, so tapping either never dismisses. The wrapper itself is
  // click-through: the empty space it spans beside the card (left of the card
  // and above the strip, in landscape) still reads as backdrop and dismisses.
  return (
    <div
      className={passive
        ? "pointer-events-none fixed right-6 top-1/2 z-[100] -translate-y-1/2"
        : "fixed inset-0 z-[100] flex items-center justify-center bg-black/40 p-4 landscape:justify-end landscape:p-6"}
      data-card-preview
      onPointerDown={passive ? undefined : onDismiss}
    >
      <div
        className="pointer-events-none flex flex-col items-center gap-3 landscape:flex-row-reverse landscape:items-end"
        onPointerDown={passive ? undefined : (event) => event.stopPropagation()}
      >
        {/* The frame's size comes from its own width and aspect ratio alone;
            every child is laid over it, so none depends on a percentage of a
            height the browser might not treat as definite. */}
        <div
          className={`${passive ? "" : "pointer-events-auto"} relative shrink-0 overflow-hidden rounded-lg shadow-2xl ${
            isRotated ? MOBILE_PREVIEW_FRAME_CLASS.rotated : MOBILE_PREVIEW_FRAME_CLASS.upright
          }`}
        >
          {art.kind === "back" ? (
            <CardBackFallback sleeve={art.sleeve} className="absolute inset-0 h-full w-full" />
          ) : fallback ? (
            // The reload lives here, not on the compact peek: that layout
            // dismisses on the pointerdown before a button's click lands.
            <CardArtFallback
              name={fallback.name}
              oracleText={fallback.rulesText}
              variant="preview"
              className="absolute inset-0 h-full w-full"
              onReload={passive ? undefined : fallback.reload}
            />
          ) : !src ? (
            // Still resolving: a skeleton, not the artless tile.
            <div className="absolute inset-0 animate-pulse bg-gray-700" />
          ) : (
            <CardFoilImage
              ownerFace={art.ownerFace}
              foilObjectId={art.foilObjectId}
              src={src}
              {...SUMMONED_CARD_IMAGE_PROPS}
              alt={cardName}
              draggable={false}
              onError={() => art.advanceFailedSource?.(src)}
              className={isRotated
                ? MOBILE_PREVIEW_ROTATED_IMAGE_CLASS
                : `absolute inset-0 h-full w-full object-cover${isFlip ? " transition-transform duration-200" : ""}${flipped || flip180 ? " rotate-180" : ""}`}
            />
          )}
        </div>
        {hasActions && (
          // `-m-2 p-2` widens the strip's tap area by 8px on every side
          // without moving the pills, so a near miss lands on the strip.
          <div
            className="pointer-events-auto -m-2 flex items-center gap-2 p-2 landscape:flex-col landscape:items-end"
            data-card-preview-actions
          >
            {(isFlip || onSwitchFace) && (
              <button
                type="button"
                onClick={onSwitchFace ?? (() => setFlipped((isFlipped) => !isFlipped))}
                className={`${MOBILE_ACTION_PILL_CLASS} text-white`}
              >
                ⟳ {t("preview.flip")}
              </button>
            )}
            {reloadOtherSurfaces && (
              <button
                type="button"
                onClick={reloadOtherSurfaces}
                className={`${MOBILE_ACTION_PILL_CLASS} text-white`}
              >
                {t("preview.reloadArt")}
              </button>
            )}
            {report && (
              <ReportCardButton
                key={report.oracleId || report.name}
                className={MOBILE_ACTION_PILL_CLASS}
                {...report}
              />
            )}
          </div>
        )}
      </div>
    </div>
  );
}

/** Shared card image preview used by both desktop and mobile modes */
function CardImagePreview({
  cardName,
  classLevel,
  showInfoPanel,
  fromDialog,
  maxPreviewHeight,
  showFooter,
  compactDesktop,
  fittedWidth,
  fittedRatio = { upright: "488 / 680", rotated: "680 / 488" },
  obj,
  gameReads,
  showOtherFace,
  otherFaceCost,
  art,
  underlaySrc,
  flip180,
  backFaceHint,
  altAvailable,
  mobileMode,
  debugObjectId,
}: {
  cardName: string;
  classLevel?: number | null;
  showInfoPanel?: boolean;
  fromDialog?: boolean;
  maxPreviewHeight?: string;
  showFooter?: boolean;
  compactDesktop?: boolean;
  fittedWidth?: number | null;
  fittedRatio?: { upright: string; rotated: string };
  obj: GameObject | null;
  /** The game reads, kept with the preview's own object once its game was replaced. */
  gameReads: PreviewGameReads;
  showOtherFace?: boolean;
  otherFaceCost?: ManaCost | null;
  art: CardPreviewArt;
  /** Art already on screen for this card; shows until this face's own image draws. */
  underlaySrc?: string;
  flip180?: boolean;
  backFaceHint: string | null;
  altAvailable: boolean;
  mobileMode?: boolean;
  debugObjectId?: number | null;
}) {
  const { t } = useTranslation("game");
  const src = art.kind === "face" ? art.src : null;
  const isLoading = art.kind === "face" && art.isLoading;
  const isRotated = art.kind === "face" && art.isRotated;
  const fitted = fittedWidth != null;
  const frameClass = fitted ? "w-full" : mobileMode
    ? isRotated
      ? "h-[min(40vw,300px)] w-[min(56vw,420px)] max-h-[75vh] max-w-[84vw]"
      : "max-h-[75vh] w-[40vw] max-w-[300px]"
    : compactDesktop
      ? isRotated
        ? "h-[clamp(190px,18vw,300px)] w-[clamp(266px,25.2vw,420px)] max-h-[36vw] max-w-[66vh]"
        : "max-h-[66vh] max-w-[36vw] w-[clamp(190px,18vw,300px)]"
      : isRotated
        ? "h-[max(clamp(220px,26vw,472px),min(43.7vh,24.6vw))] w-[max(clamp(308px,36.4vw,661px),min(61.2vh,34.4vw))] max-h-[45vw] max-w-[80vh]"
        : "max-h-[80vh] max-w-[42vw] w-[max(clamp(220px,26vw,472px),min(43.7vh,24.6vw))] md:max-w-[45vw]";
  const renderInfoPanel = showFooter && showInfoPanel;
  // Reserve a few lines for the footer even on very short windows. Limit
  // both dimensions together so the image can't be cropped by object-cover.
  const infoFrameStyle: React.CSSProperties | undefined = renderInfoPanel ? {
    width: "100%",
    maxWidth: `calc(${maxPreviewHeight ? `min(80vh, ${maxPreviewHeight} - 5rem)` : "80vh"} * ${isRotated ? "680 / 488" : "488 / 680"})`,
    aspectRatio: isRotated ? "680 / 488" : "488 / 680",
    containerType: "size",
  } : undefined;
  const underlay = art.kind === "face" && !isRotated && !flip180 ? underlaySrc : undefined;
  const containerClass = fitted ? "" : renderInfoPanel
    ? mobileMode
      ? isRotated
        ? "w-[min(56vw,420px)] max-w-[84vw]"
        : "w-[40vw] max-w-[300px]"
      : compactDesktop
        ? isRotated
          ? "w-[clamp(266px,25.2vw,420px)] max-w-[66vh]"
          : "max-w-[36vw] w-[clamp(190px,18vw,300px)]"
        : isRotated
          ? "w-[max(clamp(308px,36.4vw,661px),min(61.2vh,34.4vw))] max-w-[80vh]"
          : "max-w-[42vw] w-[max(clamp(220px,26vw,472px),min(43.7vh,24.6vw))] md:max-w-[45vw]"
    : frameClass;
  const imageClass = isRotated
    ? fitted
      ? "absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 rotate-90 object-cover"
      : mobileMode
        ? "absolute left-1/2 top-1/2 h-[min(56vw,420px)] w-[min(40vw,300px)] -translate-x-1/2 -translate-y-1/2 rotate-90 object-cover"
        : compactDesktop
          ? "absolute left-1/2 top-1/2 h-[clamp(266px,25.2vw,420px)] w-[clamp(190px,18vw,300px)] max-h-[66vh] max-w-[36vw] -translate-x-1/2 -translate-y-1/2 rotate-90 object-cover"
          : "absolute left-1/2 top-1/2 h-[max(clamp(308px,36.4vw,661px),min(61.2vh,34.4vw))] w-[max(clamp(220px,26vw,472px),min(43.7vh,24.6vw))] max-h-[80vh] max-w-[42vw] -translate-x-1/2 -translate-y-1/2 rotate-90 object-cover"
    : `h-full w-full object-cover transition-transform duration-200${flip180 ? " rotate-180" : ""}`;
  const fittedImageStyle = renderInfoPanel && isRotated
    ? { width: "100cqh", height: "100cqw", maxHeight: "none", maxWidth: "none" }
    : fitted && isRotated
      ? { width: fittedWidth * 488 / 680, height: fittedWidth }
      : undefined;

  // Use effective spell cost from engine if available (reflects alt costs, reductions),
  // otherwise fall back to printed mana cost. When the user holds Ctrl to view the
  // OTHER face of a DFC/MDFC, show THAT face's printed cost — the engine's effective
  // cost only applies to the active face, so for the back face we use its printed
  // mana cost (e.g. The Prismatic Bridge's {W}{U}{B}{R}{G} instead of Esika's
  // {1}{G}{G}). See cardImageLookup / back_face wiring.
  // CR 709.3 + CR 712.8b: `backFaceCost` is the other castable spell face's live cost, when
  // the engine published one; only the cast-cost badge shows it, never the Ctrl "other face"
  // view, which already IS that face. All of these come from `gameReads`, which holds the
  // game the preview opened in.
  const { spellCost: effectiveCost, backFaceCost, legalActionsByObject, activationPreviewText } = gameReads;
  const activateLabels = useMemo<ActivateLabel[]>(() => {
    if (!obj || obj.zone !== "Battlefield") return [];
    const seen = new Set<string>();
    const result: ActivateLabel[] = [];
    for (const action of collectObjectActions(legalActionsByObject, obj.id)) {
      if (action.type !== "ActivateAbility") continue;
      const ability = obj.abilities[action.data.ability_index];
      // The engine can offer an activation beyond the stored ability list.
      const previewText = activationPreviewText?.[action.data.ability_index];
      if (!ability && !previewText) continue;
      // CR 201.5: bind self-references to the host before deduplicating the visible labels.
      const rawLabel = renderDescription(previewText ?? abilityLabel(ability), obj.name);
      if (!rawLabel || seen.has(rawLabel)) continue;
      seen.add(rawLabel);
      // CR 606.1: a Loyalty ability cost renders as a mana-font badge; strip
      // the "[+2]"-style prefix so the cost isn't shown twice.
      const loyalty = loyaltyBadge(ability?.cost);
      result.push({
        rawLabel,
        label: loyalty ? stripLoyaltyCostPrefix(rawLabel) : rawLabel,
        loyalty,
      });
    }
    return result;
  }, [activationPreviewText, legalActionsByObject, obj]);
  const castManaZones: Zone[] = ["Hand", "Command", "Exile", "Graveyard", "Library"];
  const showCastManaCost =
    !showOtherFace && obj != null && castManaZones.includes(obj.zone);
  // The engine's effective cost reflects reductions and free-cast permissions
  // (Omniscience); spellCostDisplay decides the shown value + reduced styling.
  const castCostDisplay =
    showCastManaCost && obj ? spellCostDisplay(effectiveCost, obj.mana_cost) : null;
  const displayCost = showOtherFace ? otherFaceCost : (castCostDisplay?.displayCost ?? null);
  const displayCostReduced = castCostDisplay?.isReduced ?? false;
  const displayBackFace = showOtherFace || castCostDisplay == null ? undefined : backFaceCost;

  return (
    <div
      className={`${containerClass} overflow-hidden shadow-2xl ${renderInfoPanel
        ? "flex flex-col rounded-t-[4%] rounded-b-lg bg-gray-900 outline outline-1 -outline-offset-1 outline-gray-600"
        : "rounded-[4%] border border-gray-600"}`}
      style={fitted ? { width: fittedWidth } : renderInfoPanel ? { maxHeight: maxPreviewHeight } : undefined}
    >
      <div
        data-preview-face
        data-hand-preview-frame={fitted || undefined}
        style={{
          ...(underlay ? { backgroundImage: `url("${underlay}")`, backgroundSize: "100% 100%" } : undefined),
          ...(fitted ? { aspectRatio: isRotated ? fittedRatio.rotated : fittedRatio.upright } : infoFrameStyle),
        }}
        className={`${renderInfoPanel ? "mx-auto shrink-0" : frameClass} ${!fitted && !isRotated ? "aspect-[488/680]" : ""} relative rounded-[4%] overflow-hidden`}
      >
        {art.kind === "back" ? (
          <CardBackFallback sleeve={art.sleeve} className={`${fitted || renderInfoPanel ? "h-full w-full" : frameClass} rounded-[4%] border border-gray-600 shadow-2xl`} />
        ) : isLoading && underlay ? (
          <img src={underlay} alt={cardName} className={imageClass} draggable={false} />
        ) : isLoading ? (
          <div
            className={`${fitted || renderInfoPanel ? "h-full w-full" : frameClass} aspect-[488/680] animate-pulse rounded-[4%] bg-gray-700`}
            aria-label={t("card.loading", { name: cardName })}
          />
        ) : !src ? (
          <div
            // `frameClass` is width-only when upright — the <img> normally
            // supplies the height, so without an aspect ratio this placeholder
            // collapses to a squat strip. The loading branch above compensates
            // the same way; this branch now carries the headline #6156 case
            // (`!src`), so it needs it too.
            className={`${fitted || renderInfoPanel ? "h-full w-full" : frameClass} ${isRotated ? "" : "aspect-[5/7]"} flex items-center justify-center rounded-[4%] border border-gray-600 bg-gray-800 p-4 text-center`}
            role="img"
            aria-label={cardName}
          >
            <span className="text-sm font-medium text-gray-300">{cardName}</span>
          </div>
        ) : (
          <CardFoilImage
            ownerFace={art.ownerFace}
            foilObjectId={art.foilObjectId}
            src={src}
            {...SUMMONED_CARD_IMAGE_PROPS}
            alt={cardName}
            className={imageClass}
            style={fittedImageStyle}
            draggable={false}
            onError={() => art.advanceFailedSource?.(src)}
          />
        )}
        {displayCost && (
          // @container overlay sized to the frame so the pips scale with the
          // preview's own width, which varies from a 300px hand hover to a
          // 472px docked preview — a fixed px size can only be right at one end.
          <div className="pointer-events-none absolute inset-0 z-10 @container">
            <ManaCostPips cost={displayCost} isReduced={displayCostReduced} backFace={displayBackFace} size="fluid" />
          </div>
        )}
        {classLevel != null && (
          <div className="absolute bottom-3 left-3 z-10">
            <div className="rounded-t-[4px] rounded-b-none bg-gradient-to-b from-amber-950 to-stone-900 px-3 pt-1.5 pb-2 border border-amber-800/60 shadow-lg clip-bookmark">
              <span className="font-serif text-base font-bold text-amber-300 drop-shadow-[0_1px_2px_rgba(0,0,0,0.8)]">
                {toRoman(classLevel)}
              </span>
            </div>
          </div>
        )}
        {debugObjectId != null && (
          <div className="absolute top-2 left-2 z-10 rounded bg-black/80 px-1.5 py-0.5 font-mono text-[11px] font-bold text-amber-300 ring-1 ring-amber-500/50">
            {t("preview.debugId", { id: debugObjectId })}
          </div>
        )}
      </div>
      {renderInfoPanel && obj && (
        <PreviewInfoScroll key={obj.id} objectId={obj.id} passPointer={fromDialog}>
          <CardInfoPanel
            obj={obj}
            altAvailable={altAvailable}
            activateLabels={activateLabels}
            gameReads={gameReads}
          />
        </PreviewInfoScroll>
      )}
      {showFooter && backFaceHint && (
        <div className="shrink-0 bg-gray-900/80 text-center py-1 text-[10px] text-gray-400">{backFaceHint}</div>
      )}
      {showFooter && !showInfoPanel && altAvailable && (
        <div className="bg-gray-900/80 text-center py-1 text-[10px] text-gray-400">{t("preview.altParsedAbilities")}</div>
      )}
    </div>
  );
}

type ItemCategory = ParsedItem["category"];

/** Stable key for a ParsedItem — category + label is unique within a card's parse tree */
function itemKey(item: ParsedItem, index: number): string {
  return `${item.category}-${item.label}-${index}`;
}

const CATEGORY_STYLES: Record<ItemCategory, { border: string; badge: string; icon: string }> = {
  keyword:     { border: "border-l-violet-400/60", badge: "bg-violet-400/15 text-violet-300", icon: "◆" },
  ability:     { border: "border-l-sky-400/60",    badge: "bg-sky-400/15 text-sky-300",       icon: "✦" },
  trigger:     { border: "border-l-amber-400/60",  badge: "bg-amber-400/15 text-amber-300",   icon: "⚡" },
  static:      { border: "border-l-teal-400/60",   badge: "bg-teal-400/15 text-teal-300",     icon: "🛡" },
  replacement: { border: "border-l-orange-400/60", badge: "bg-orange-400/15 text-orange-300", icon: "↺" },
  cost:        { border: "border-l-rose-400/60",   badge: "bg-rose-400/15 text-rose-300",     icon: "$" },
};

const CATEGORY_ABBR: Record<ItemCategory, string> = {
  keyword: "KW", ability: "EFF", trigger: "TRG", static: "STC", replacement: "RPL", cost: "CST",
};

/** Detail pills rendered as key:value badges */
function DetailPills({ details, badgeClass }: { details: [string, string][]; badgeClass: string }) {
  if (details.length === 0) return null;
  return (
    <div className="mt-1 flex flex-wrap gap-1">
      {details.map(([key, value]) => (
        <span key={key} className={`inline-block rounded-[4px] px-1.5 py-px text-[9px] leading-tight ${badgeClass}`}>
          <span className="opacity-60">{key}:</span>{" "}
          <RichLabel text={value} size="xs" />
        </span>
      ))}
    </div>
  );
}

/** Renders a single ParsedItem node with support status and recursive children */
function ParsedItemRow({ item, depth = 0 }: { item: ParsedItem; depth?: number }) {
  const { t } = useTranslation("game");
  const catStyle = CATEGORY_STYLES[item.category];
  const statusColor = item.supported ? "text-emerald-400" : "text-rose-400";

  return (
    <div className={depth ? "ml-3 mt-0.5" : undefined}>
      <div className={`border-l-2 ${catStyle.border} pl-2.5 py-1`}>
        <div className="flex items-start gap-1.5">
          <span className={`text-[10px] mt-px shrink-0 ${statusColor}`}>
            {item.supported ? "●" : "○"}
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5">
              <span className={`text-[8px] font-bold uppercase tracking-wider ${statusColor} opacity-70`}>
                {CATEGORY_ABBR[item.category]}
              </span>
              <RichLabel
                text={item.label}
                size="xs"
                className="text-[11px] leading-snug text-gray-200 font-medium"
              />
              {!item.supported && <span className="text-[9px] text-rose-400">{t("preview.unsupported")}</span>}
            </div>
            {item.source_text && (
              <RichLabel
                text={item.source_text}
                size="xs"
                className="mt-0.5 block text-[10px] italic leading-snug text-gray-500"
              />
            )}
            <DetailPills details={item.details ?? []} badgeClass={catStyle.badge} />
          </div>
        </div>
      </div>
      {item.children?.map((child, i) => (
        <ParsedItemRow key={itemKey(child, i)} item={child} depth={(depth ?? 0) + 1} />
      ))}
    </div>
  );
}

/** Support coverage summary: progress bar + fraction */
function SupportSummary({ items }: { items: ParsedItem[] }) {
  if (items.length === 0) return null;
  const supported = items.filter((item) => item.supported).length;
  const total = items.length;
  const allSupported = supported === total;

  return (
    <div className="mt-1.5 flex items-center gap-2">
      <div className="flex-1 h-1 rounded-full bg-gray-800 overflow-hidden">
        <div
          className={`h-full rounded-full ${allSupported ? "bg-emerald-500" : "bg-amber-500"}`}
          style={{ width: `${(supported / total) * 100}%` }}
        />
      </div>
      <span className={`text-[9px] font-medium ${allSupported ? "text-emerald-400" : "text-amber-400"}`}>
        {supported}/{total}
      </span>
    </div>
  );
}

interface ParsedAbilitiesPanelProps {
  name: string;
  cardTypes?: { supertypes: string[]; core_types: string[]; subtypes: string[] } | null;
  /** Live object keywords, used to collapse a Changeling's expanded subtype
   *  list to "Changeling" in the type line (CR 702.73a). */
  keywords?: Keyword[];
  /** Localized type line from the content sidecar; preferred over formatting
   *  `cardTypes` when present (non-English locale with a translated card). */
  localizedTypeLine?: string | null;
  parseDetails: ParsedItem[] | null;
  maxHeight?: number;
  /** In-game report context for the displayed face; absent in the deck builder
   *  (no live game), where the report button is not shown. */
  report?: CardReportContext;
  /** Reloads the card's art; present when the displayed face's art failed, or
   *  another surface of the card failed while this one loaded. The pinned panel
   *  is the desktop preview's one surface that takes clicks, so the reload sits
   *  beside Report. */
  onReloadArt?: () => void;
}

function ParsedAbilitiesPanel({
  name,
  cardTypes,
  keywords,
  localizedTypeLine,
  parseDetails,
  maxHeight,
  report,
  onReloadArt,
}: ParsedAbilitiesPanelProps) {
  const { t } = useTranslation("game");
  const items = parseDetails ?? [];
  const rulings = useCardRulings(name);
  const typeLine = localizedTypeLine ?? (cardTypes ? formatTypeLine(cardTypes, keywords) : null);

  return (
    <div
      className="w-[max(clamp(220px,26vw,472px),min(43.7vh,24.6vw))] overflow-y-auto pointer-events-auto rounded-[3.5%] border border-gray-600 bg-gray-950/95 shadow-2xl backdrop-blur-sm"
      style={{ maxHeight: maxHeight ?? "80vh" }}
      data-card-hover
    >
      <div className="sticky top-0 z-10 bg-gray-950 border-b border-gray-700/80 px-3 py-2">
        <div className="flex items-center justify-between">
          <div className="text-sm font-semibold text-gray-200">{name}</div>
          <div className="text-[9px] uppercase tracking-widest text-gray-600">{t("preview.engineParse")}</div>
        </div>
        {typeLine && (
          <div className="text-[10px] text-gray-500 mt-0.5">{typeLine}</div>
        )}
        <SupportSummary items={items} />
        {(report || onReloadArt) && (
          <div className="mt-1 flex items-center justify-end gap-3">
            {onReloadArt && (
              // `min-h-11` keeps the target at least 44px tall.
              <button
                type="button"
                onClick={onReloadArt}
                className="min-h-11 px-1 text-[11px] text-indigo-300 hover:text-indigo-200"
              >
                {t("preview.reloadArt")}
              </button>
            )}
            {report && (
              <ReportCardButton
                key={report.oracleId || report.name}
                className="text-[11px]"
                {...report}
              />
            )}
          </div>
        )}
      </div>
      <div className="px-2 py-2 space-y-0.5">
        {items.length === 0 && (
          <div className="px-1 py-2 text-xs text-gray-500 italic">{t("preview.vanilla")}</div>
        )}
        {items.map((item, i) => (
          <ParsedItemRow key={itemKey(item, i)} item={item} />
        ))}
      </div>
      {rulings.length > 0 && <RulingsSection rulings={rulings} />}
    </div>
  );
}

/** The display label for an available battlefield activation.
 * `loyalty` is set only for planeswalker Loyalty costs (rendered as a badge). */
type ActivateLabel = {
  rawLabel: string;
  label: string;
  loyalty: { amount: number; iconClasses: string | null; text: string } | null;
};

const DIALOG_SELECTOR = "dialog, [role=dialog], [role=alertdialog]";

// A permanent can also be inspected inside a drawer. Leave scrolling with
// that surface even when it has reached the beginning or end of its content.
// `inspectedFrom` is a dialog that keeps only what its own scroll areas use.
function ownsVerticalScroll(target: Element, inspectedFrom: Element | null = null) {
  const dialog = target.closest(DIALOG_SELECTOR);
  if (dialog && dialog !== inspectedFrom) return true;
  for (let el: Element | null = target; el && el !== document.body; el = el.parentElement) {
    const { overflowY } = getComputedStyle(el);
    if ((overflowY === "auto" || overflowY === "scroll") && el.scrollHeight > el.clientHeight) return true;
  }
  return false;
}

function canPagePreview(panel: HTMLElement, target: EventTarget | null, inspectedFrom: Element | null) {
  if (!(target instanceof Element)) return true;
  if (target instanceof HTMLElement && target.isContentEditable) return false;
  if (target.closest("input, textarea, select, [role=region][tabindex]")) return false;
  return panel.contains(target) || !ownsVerticalScroll(target, inspectedFrom);
}

/** The pointer often has to stay on the permanent to keep its preview open. */
function PreviewInfoScroll({ objectId, passPointer, children }: {
  objectId: number;
  /** Leave clicks and the wheel to what lies under the preview. */
  passPointer?: boolean;
  children: React.ReactNode;
}) {
  const { t } = useTranslation("game");
  const isPresent = useIsPresent();
  const scrollRef = useRef<HTMLDivElement>(null);
  const inspectedFromRef = useRef<Element | null>(null);
  // The dialog or drawer around the inspected card, if any. Its focus must not
  // block paging: it keeps the wheel over that card, and a preview that follows
  // the pointer can't be reached. Kept while the pointer is on the info itself.
  const inspectedFrom = useCallback((panel: HTMLElement) => {
    const card = document.querySelector("[data-card-hover]:hover");
    if (card && !panel.contains(card)) inspectedFromRef.current = card.closest(DIALOG_SELECTOR);
    return inspectedFromRef.current;
  }, []);
  const [showKeys, setShowKeys] = useState(false);
  const [overflow, setOverflow] = useState(false);

  useLayoutEffect(() => {
    const panel = scrollRef.current!;
    const content = panel.firstElementChild!;
    const available = panel.parentElement!;
    // Include the space taken by the paging hint when deciding whether it
    // is still needed. Otherwise the hint can keep itself on screen.
    const updateKeys = () => setShowKeys(canPagePreview(panel, document.activeElement, inspectedFrom(panel)));
    const measure = () => {
      setOverflow(panel.scrollHeight > available.clientHeight);
      updateKeys();
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(available);
    observer?.observe(content);
    document.addEventListener("focusin", updateKeys);
    document.addEventListener("focusout", updateKeys);
    return () => {
      observer?.disconnect();
      document.removeEventListener("focusin", updateKeys);
      document.removeEventListener("focusout", updateKeys);
    };
  }, [inspectedFrom]);

  useEffect(() => {
    if (!isPresent || !overflow) return;
    const panel = scrollRef.current!;
    const pageSize = () => Math.max(1, panel.clientHeight - 16); // keep one line for context
    function onKeyDown(event: KeyboardEvent) {
      if (event.key !== "PageDown" && event.key !== "PageUp") return;
      if (event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
      if (!canPagePreview(panel, event.target, inspectedFrom(panel))) return;
      event.preventDefault();
      panel.scrollTop += event.key === "PageDown" ? pageSize() : -pageSize();
    }
    function onWheel(event: WheelEvent) {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return;
      const target = event.target;
      if (!(target instanceof Element)) return;
      if (!panel.contains(target)) {
        if (!target.closest(`[data-permanent-card="${objectId}"]`) || ownsVerticalScroll(target)) return;
      }
      // Keep the same wheel event from reaching the battlefield.
      event.preventDefault();
      event.stopPropagation();
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? pageSize()
        : event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16 : 1;
      panel.scrollTop += event.deltaY * unit;
    }
    // Capture: a dialog that contains focus stops key events at its own edge.
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("wheel", onWheel, { capture: true, passive: false });
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("wheel", onWheel, true);
    };
  }, [inspectedFrom, isPresent, objectId, overflow]);

  return (
    <div className="flex min-h-0 flex-col">
      <div
        ref={scrollRef}
        data-preview-info
        data-card-hover
        className={`thin-scrollbar min-h-0 overflow-y-auto overscroll-contain ${overflow && isPresent && !passPointer ? "pointer-events-auto" : ""}`}
      >
        {children}
      </div>
      {overflow && showKeys && (
        <kbd className="shrink-0 border-t border-gray-700 bg-gray-800 py-0.5 text-center text-[10px] text-gray-300">
          {t("preview.pageKeys")}
        </kbd>
      )}
    </div>
  );
}

function CardInfoPanel({
  obj,
  altAvailable,
  activateLabels,
  gameReads,
}: {
  obj: GameObject;
  altAvailable: boolean;
  activateLabels: ActivateLabel[];
  gameReads: PreviewGameReads;
}) {
  const { t } = useTranslation("game");
  const ptDisplay = computePTDisplay(obj);
  const keywords = [...(gameReads.keywordMarkers ?? []), ...(gameReads.previewOnlyKeywords ?? [])]
    .sort((a, b) => compareKeywords(a.keyword, b.keyword));
  const colorsChanged =
    obj.color.length !== obj.base_color.length ||
    obj.color.some((c, i) => c !== obj.base_color[i]);
  const rulings = useCardRulings(obj.name);

  // P/T source names still use the engine's attribution refs.
  const { attribution, objects, transientContinuousEffects, counterDisplay, attacker, attackTarget } = gameReads;
  // CR 122.1 + CR 306.5c: the engine's complete counter projection for this object. Same channel
  // PermanentCard's pill and ArtCropCard's badge read — every counter display mode must agree, or
  // a row silently drops in one of them. The loyalty TOTAL is already partitioned out by the
  // engine; this site renders no loyalty badge, so it takes the pills alone.
  const counters = pillsOf(counterDisplay);
  const deref = { objects, transientContinuousEffects };
  const ptSources = buildPTSources(attribution, obj.id, deref);
  const chosenAttributes = obj.chosen_attributes ?? [];
  // CR 506.3 + CR 508.1b: this creature's attack declaration, if it is attacking.
  // CR 506.4c: `attackTarget` is the engine's current target of this creature's attack; absent
  // once that relation has ended, while the creature is still attacking.
  const myId = usePlayerId();
  // `usePlayerId()` answers seat 0 in spectate mode, so the second-person arms are gated on
  // `useSpectatorMode()`: a spectator reads the third-person copy, never "you".
  const spectating = useSpectatorMode();
  const playerNames = useMultiplayerStore((s) => s.playerNames);

  const formatAttackTarget = (target: AttackTarget | undefined, defendingPlayer: PlayerId): string => {
    if (!target) return t("preview.attacking.nothing");
    switch (target.type) {
      case "Player":
        return !spectating && target.data === myId
          ? t("preview.attacking.you")
          : t("preview.attacking.player", { player: getOpponentDisplayName(target.data) });
      case "Planeswalker": {
        const name = objects?.[String(target.data)]?.name;
        // CR 506.2: the planeswalker's controller is the defending player the engine recorded.
        return !spectating && defendingPlayer === myId
          ? t("preview.attacking.yourPlaneswalker", { name })
          : t("preview.attacking.planeswalker", {
              name,
              player: getOpponentDisplayName(defendingPlayer),
            });
      }
      case "Battle":
        return t("preview.attacking.battle", { name: objects?.[String(target.data)]?.name });
      default: {
        const _exhaustive: never = target;
        return _exhaustive;
      }
    }
  };

  const formatChosenPlayer = (player: PlayerId): string => {
    const table = new Map([...playerNames.keys(), player].map((seat) => [seat,
      getPlayerDisplayName(seat, spectating ? undefined : myId, spectating ? "seat" : "opponent")]));
    return distinctSeatNames([player], table,
      (name, seat) => t("markers.playerAtSeat", { name, seat: seat + 1 }))[0];
  };

  const formatChosenAttribute = (attribute: ChosenAttribute): { label: string; value: string } => {
    switch (attribute.type) {
      case "Color":
        return { label: t("preview.chosen.kind.color"), value: attribute.value };
      case "CreatureType":
        return { label: t("preview.chosen.kind.creatureType"), value: attribute.value };
      case "BasicLandType":
        return { label: t("preview.chosen.kind.basicLandType"), value: attribute.value };
      case "CardType":
        return { label: t("preview.chosen.kind.cardType"), value: attribute.value };
      case "OddOrEven":
        return { label: t("preview.chosen.kind.oddOrEven"), value: attribute.value };
      case "CardName":
        return { label: t("preview.chosen.kind.cardName"), value: attribute.value };
      case "Number":
        return { label: t("preview.chosen.kind.number"), value: String(attribute.value) };
      case "Player":
        return {
          label: t("preview.chosen.kind.player"),
          value: formatChosenPlayer(attribute.value),
        };
      case "TwoColors":
        return {
          label: t("preview.chosen.kind.twoColors"),
          value: t("preview.chosen.twoColorsValue", {
            first: attribute.value[0],
            second: attribute.value[1],
          }),
        };
      case "TributeOutcome":
        return { label: t("preview.chosen.kind.tributeOutcome"), value: attribute.value };
      case "Keyword":
        return {
          label: t("preview.chosen.kind.keyword"),
          value: getKeywordDisplayText(attribute.value),
        };
      case "Label":
        return { label: t("preview.chosen.kind.label"), value: attribute.value };
      default:
        return { label: t("preview.chosen.kind.fallback"), value: t("preview.chosen.unknown") };
    }
  };

  return (
    <div className="relative flow-root w-full border-t border-gray-600 bg-gray-900/95 px-3 py-2 text-xs text-gray-200">
      {altAvailable && (
        <div className="pointer-events-none float-right ml-2 flex items-center gap-1.5 text-[10px] font-medium uppercase tracking-wider text-gray-300">
          <kbd className="rounded border border-gray-600 bg-gray-800 px-1.5 py-0.5 font-mono text-[10px] leading-none text-gray-200 shadow-sm">
            {t("preview.altKey")}
          </kbd>
          <span>{t("preview.parse")}</span>
          {rulings.length > 0 && (
            <span className="ml-1 rounded bg-indigo-900/70 px-1.5 py-0.5 text-[9px] font-normal normal-case tracking-normal text-indigo-200">
              {t("preview.rulingCount", { count: rulings.length })}
            </span>
          )}
        </div>
      )}
      {/* Type line */}
      <div className="font-semibold text-gray-300">
        <RichLabel text={formatTypeLine(obj.card_types, obj.keywords)} size="xs" />
      </div>
      {attacker && (
        <div className="mt-1 font-semibold text-red-300">⚔ {formatAttackTarget(attackTarget, attacker.defending_player)}</div>
      )}

      {activateLabels.length > 0 && (
        <div className="mt-1 text-cyan-300/90">
          {activateLabels.map((entry) =>
            entry.loyalty ? (
              <div key={entry.rawLabel} className="flex items-center gap-1">
                <LoyaltyBadge amount={entry.loyalty.amount} kind="cost" />
                <RichLabel
                  text={t("preview.activateCost", { cost: entry.label })}
                  size="xs"
                />
              </div>
            ) : (
              <RichLabel
                key={entry.rawLabel}
                text={t("preview.activateCost", { cost: entry.label })}
                size="xs"
                className="block"
              />
            ),
          )}
        </div>
      )}

      {/* CR 602.5: blocked activated abilities (display-only read-out from the
          engine). One row per blocked ability; the ability's description labels
          printed abilities, runtime-granted ones (index past the printed list)
          show the reason alone. Each prohibiting source name(s) is shown only
          when that object is still present in the state. */}
      {(obj.blocked_abilities?.length ?? 0) > 0 && (
        <div className="mt-1 space-y-0.5 text-amber-300/90">
          {(obj.blocked_abilities ?? []).map((entry, i) => {
            // CR 201.5: same `~` binding as the activate read-out above — the blocked row
            // shows the ability's own description, so it leaks the raw token otherwise.
            const rawAbilityName =
              entry.ability_index < obj.abilities.length
                ? obj.abilities[entry.ability_index]?.description
                : undefined;
            const abilityName = rawAbilityName
              ? renderDescription(rawAbilityName, obj.name)
              : undefined;
            const names = (entry.sources ?? [])
              .map((id) => objects?.[String(id)]?.name)
              .filter((n): n is string => !!n);
            const reason = t(ABILITY_BLOCK_REASON_KEY[entry.type]);
            return (
              <div key={i} className="flex items-start gap-1">
                <span aria-hidden>⊘</span>
                <span>
                  {abilityName && (
                    <span className="text-gray-300">{abilityName}: </span>
                  )}
                  {reason}
                  {names.length > 0 && (
                    <span className="ml-1 text-amber-400/70">
                      {t("preview.fromSource", { source: names.join(", ") })}
                    </span>
                  )}
                </span>
              </div>
            );
          })}
        </div>
      )}

      {/* Keywords */}
      {keywords.length > 0 && (
        <div className="pointer-events-auto mt-1 flex flex-wrap gap-x-2 gap-y-0.5">
          {keywords.map(({ keyword: kw, origin }, i) => {
            const originText = origin.kind === "printed" || (origin.kind === "granted" && !origin.source_name)
              ? undefined
              : getKeywordOriginText(origin);
            const reminder = getKeywordReminderText(kw);
            const tooltipId = reminder ? `card-preview-keyword-${obj.id}-${i}` : undefined;
            return (
              <span
                key={i}
                tabIndex={reminder ? 0 : undefined}
                aria-describedby={tooltipId}
                className={`group relative cursor-default rounded-sm focus-visible:outline focus-visible:outline-1 focus-visible:outline-white/60 ${origin.kind === "printed" || origin.kind === "unknown" ? "text-white" : "text-indigo-300"}`}
              >
                <span className="inline-flex items-baseline gap-1">
                  <span aria-hidden="true" className="inline-block h-[1.35em] w-[1.35em] shrink-0 self-center">
                    <KeywordMarker keyword={kw} diamond={origin.kind !== "printed"} />
                  </span>
                  <RichLabel text={getKeywordDisplayText(kw)} size="xs" />
                </span>
                {originText && (
                  <span className="ml-1 text-[10px] text-indigo-400/80">
                    {originText}
                  </span>
                )}
                {reminder && (
                  <GameplayTooltip
                    id={tooltipId}
                    touch="toggle"
                    className="right-auto left-0 mb-1.5 w-52 px-2.5 py-1.5 text-[10px] font-normal text-slate-200 shadow-xl"
                  >
                    <RichLabel text={reminder} size="xs" />
                  </GameplayTooltip>
                )}
              </span>
            );
          })}
        </div>
      )}

      {/* Counters. Like the keywords row, the row takes pointer events inside
          the click-through preview, so hovering or tapping a counter reaches
          its explanation. */}
      {counters.length > 0 && (
        <div className="pointer-events-auto mt-1 flex flex-wrap gap-x-3 text-gray-400">
          {counters.map((row) => {
            const type = row.counter;
            // CR 733.2a / CR 701.34a: an accepted counter-growth loop pumps this counter
            // unboundedly — render ∞ instead of the (still-finite) real count, and tell the
            // tooltip so its summary can't contradict the row.
            const unbounded = isUnbounded(row);
            return (
              <CounterTooltip key={type} type={type} count={row.count} isUnbounded={unbounded} touch="toggle">
                <span>
                  {formatCounterType(type)}: {unbounded ? "∞" : row.count}
                </span>
              </CounterTooltip>
            );
          })}
        </div>
      )}

      {/* P/T breakdown */}
      {ptDisplay && (
        <div className="mt-1 text-gray-400">
          <span className={ptDisplay.powerColor === "green" ? "text-green-400" : ptDisplay.powerColor === "red" ? "text-red-400" : "text-white"}>
            {ptDisplay.power}
          </span>
          <span className="text-gray-500">/</span>
          <span className={ptDisplay.toughnessColor === "green" ? "text-green-400" : ptDisplay.toughnessColor === "red" ? "text-red-400" : "text-white"}>
            {ptDisplay.toughness}
          </span>
          {obj.base_power != null && obj.base_toughness != null && (
            <span className="ml-1 text-gray-500">{t("preview.basePT", { power: obj.base_power, toughness: obj.base_toughness })}</span>
          )}
          {obj.damage_marked > 0 && (
            <span className="ml-2 text-red-400">{t("preview.damage", { amount: obj.damage_marked })}</span>
          )}
          {ptSources.length > 0 && (
            <ul className="mt-0.5 ml-1 space-y-px text-[10px] text-indigo-300/90">
              {ptSources.map((c) => (
                <li key={`${c.sourceName}-${c.deltaPower}-${c.deltaToughness}`}>
                  {t("preview.ptDeltaFrom", { delta: formatPTDelta(c), source: c.sourceName })}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {/* Color changes */}
      {colorsChanged && (
        <div className="mt-1 text-gray-400">
          {t("preview.colors", { colors: obj.color.length > 0 ? obj.color.join(", ") : t("preview.colorless") })}
        </div>
      )}

      {chosenAttributes.length > 0 && (
        <div className="mt-1 text-gray-400">
          <div className="font-semibold text-gray-300">{t("preview.chosen.title")}</div>
          <div className="mt-0.5 space-y-0.5">
            {chosenAttributes.map((attribute, index) => {
              const formatted = formatChosenAttribute(attribute);
              const key = `${attribute.type}-${index}`;
              const text = t("preview.chosen.entry", {
                kind: formatted.label,
                value: formatted.value,
              });
              // A player's name can hold braces, which `RichLabel` would draw as mana symbols.
              return attribute.type === "Player"
                ? <span key={key} className="block">{text}</span>
                : <RichLabel key={key} text={text} size="xs" className="block" />;
            })}
          </div>
        </div>
      )}
    </div>
  );
}

const RULINGS_INITIAL_LIMIT = 3;

function RulingsSection({ rulings }: { rulings: CardRuling[] }) {
  const { t } = useTranslation("game");
  const [expanded, setExpanded] = useState(false);

  // Sort by date descending (most recent first). React interpolation escapes all
  // text by default — never use dangerouslySetInnerHTML for ruling text.
  const sorted = [...rulings].sort((a, b) => b.date.localeCompare(a.date));
  const visible = expanded ? sorted : sorted.slice(0, RULINGS_INITIAL_LIMIT);
  const hiddenCount = sorted.length - visible.length;

  return (
    <div className="mt-3 border-t border-gray-700 px-2 pb-2 pt-2 text-xs text-gray-300">
      <div className="mb-1 font-semibold uppercase tracking-wide text-[10px] text-gray-500">
        {t("preview.rulings")}
      </div>
      <ul className="space-y-1.5">
        {visible.map((ruling, i) => (
          <li key={`${ruling.date}-${i}`} className="leading-snug">
            <span className="mr-1 text-gray-500">[{ruling.date}]</span>
            <RichLabel text={ruling.text} size="xs" />
          </li>
        ))}
      </ul>
      {hiddenCount > 0 && (
        <button
          type="button"
          onClick={() => setExpanded(true)}
          className="mt-1.5 text-[11px] text-indigo-300 hover:text-indigo-200"
        >
          {t("preview.showMore", { count: hiddenCount })}
        </button>
      )}
      {expanded && sorted.length > RULINGS_INITIAL_LIMIT && (
        <button
          type="button"
          onClick={() => setExpanded(false)}
          className="mt-1.5 text-[11px] text-indigo-300 hover:text-indigo-200"
        >
          {t("preview.showLess")}
        </button>
      )}
    </div>
  );
}
