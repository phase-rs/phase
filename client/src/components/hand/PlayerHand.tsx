import { memo, useState, useCallback, useEffect, useLayoutEffect, useMemo, useRef, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { AbilityChoiceRing, useAbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { animate, AnimatePresence, motion, useMotionValue, useMotionValueEvent, useSpring, useTransform, useReducedMotion } from "framer-motion";
import type { MotionValue, PanInfo } from "framer-motion";
import { useTranslation } from "react-i18next";

import { CardImage } from "../card/CardImage.tsx";
import { CardBackFallback } from "../card/CardBackFallback.tsx";
import { UnimplementedMechanicsBadge } from "../card/UnimplementedMechanicsBadge.tsx";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { spellCostDisplay } from "../../viewmodel/costLabel.ts";
import { useBackFaceSpellCost } from "../../hooks/useBackFaceSpellCost.ts";
import { useCardGesture } from "../../hooks/useCardGesture.ts";
import { CARD_CARRY_REFAN_DURATION_S, useCardCarry } from "../../animation/cardCarry.ts";
import { CardCarrySurface } from "../animation/CardCarrySurface.tsx";
import { UNPLAYABLE_ROSE_EDGE } from "../../animation/unplayableCard.ts";
import { useUnplayableNudge } from "../../hooks/useUnplayableNudge.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { hoverOwner, useUiStore } from "../../stores/uiStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { elementInCardPreview } from "../../utils/cardHoverProbe.ts";
import { useClickPointerType } from "../../hooks/useClickPointerType.ts";
import { useLongPress } from "../../hooks/useLongPress.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { getPlayerId, useCanActForWaitingState, usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { dispatchAction, dispatchActionWithOutcome, type DispatchOutcome } from "../../game/dispatch.ts";
import { previewAutomaticManaPayment } from "../../game/manaPaymentPreview.ts";
import type { CardPrinting, GameObject, ManaCost, ObjectAction, ObjectId, PrintedRef, Zone } from "../../adapter/types.ts";
import {
  collectObjectActions,
  isPlayOrCastAction,
  resolveSingleActionDispatch,
} from "../../viewmodel/cardActionChoice.ts";
import { HAND_PLAY_THRESHOLD_PX, decideCardRelease, type CardRelease } from "../../game/cardGesture/release.ts";
import {
  computeHandInsertionSlot,
  computeHandInsertionMarker,
  computeFlankDisplacement,
  computeGapPx,
  computeReorderedHand,
  flankingHandIndices,
  isHandPermutation,
  cardsInRow,
} from "./handInsertionSlot.ts";
import { useCanActivateCompanion, useHandArea, type HandAreaSection } from "../../hooks/useHandArea.ts";
import { pendingCastForSeat } from "../../viewmodel/pendingCast.ts";
import { useFlightVeil, useHandFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useObjectBack } from "../../hooks/useObjectBack.ts";
import { useStillPendingCast } from "../../hooks/useStillPendingCast.ts";
import { centreBandWithHand } from "../../hooks/useBandCentring.ts";
import { afterReorderFlight, useRestingHover } from "../../hooks/useRestingHover.ts";
import { isWatchedCardBack } from "../../viewmodel/cardProps.ts";
import { ZONE_THEME, type ZoneTheme } from "../../viewmodel/zoneAffordance.ts";
import { useCardOrganizer } from "../modal/cardChoice/useCardOrganizer.ts";
import { CardOrganizerToolbar } from "../modal/cardChoice/CardOrganizerToolbar.tsx";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { CompanionFanCard } from "./CompanionFanCard.tsx";
import { HandFanCardLayer } from "./HandFanCardLayer.tsx";
import { HAND_GAP_SPRING, moveCardsInPlace } from "./moveCardsInPlace.ts";
import {
  HAND_CARD_HEIGHT_SCALE,
  handDragCeiling,
  handDropZone,
  handFanGeometry,
  handFanVerticalMetrics,
  handHoldPatchGeometry,
  handOrganization,
  insideHandDropZone,
  playerHandFanSizingStyle,
  slimHandCardRotation,
  SLIM_HAND_SPRING,
  slimHandCardExit,
  slimHandCardTransition,
  useLiftAfterFrame,
  slimHandCardY,
  SLIM_HAND_RAISE_PX,
  slimHandArcRatio,
  slimHandRestingPose,
  useFanCardLayer,
  useFanAnimationY,
  useHeldTilt,
} from "./handFanPresentation.ts";
import { useHandScrubPreview } from "./useHandScrubPreview.ts";
import { MobileHeldHandCard } from "./MobileHeldHandCard.tsx";
import { StormCopyBadge } from "./StormCopyBadge.tsx";
import { GAME_Z } from "../../constants/ui.ts";

// Stable empty lookup so an undefined `objects` (pre-game) never busts the
// organizer's filter memo with a fresh `{}` each render.
const EMPTY_OBJECTS: Record<string, GameObject> = {};
const EMPTY_STORM_COUNTS: Record<string, number> = {};

// The whole-row fan geometry — the overlap / tilt / arc that lays hand cards
// (plus the castable exile / graveyard "wings") out as one held hand — now
// lives in the shared `card/fanGeometry` module. Every viewport uses the same
// wider, flatter profile so the hand silhouette stays consistent; responsive
// sizing caps the whole fan to the viewport, while mobile keeps its drawer as
// the interaction surface. `k` is a card's absolute position across the row:
// exile cards
// occupy [0, E), hand cards [E, E + H), graveyard [E + H, N). With no wings
// (E === 0, N === H) a hand card at index i sits at k === i, so the hand keeps
// its familiar standalone fan; wings only shift the shared center, never the
// hand's reorder bookkeeping (index/handSize stay hand-local).

// Rendered size (px) of the bouncing drop-arrow's square box. Fixed (not
// card-relative) so the imperative center / above-slot offsets stay exact in px.
const DROP_ARROW_PX = 28;
// Fraction of the box height at which the arrow's TIP (chevron point) sits —
// viewBox y=20/24. The arrow is anchored and pivots about this point so the tip
// stays on the gap center for any fan tilt.
const ARROW_TIP_FRAC = 20 / 24;

function readHandRects(container: HTMLElement) {
  return cardsInRow(container).map((el) => {
    const { left, width, top, height } = el.getBoundingClientRect();
    return { objectId: Number(el.dataset.objectId), left, width, top, height };
  });
}

/** A zero-area rect (unmeasured) has no inside. */
function pointInRect(x: number, y: number, rect: DOMRect) {
  return rect.width > 0 && rect.height > 0
    && x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
}
interface PlayerHandProps {
  interactionDisabled?: boolean;
  /** Resting cards peek above the slim bar; active cards draw in front of it. */
  slimBar?: boolean;
}

/** What a card's own next step is when it is released as a play. */
type PlayPlan =
  | { readonly kind: "dispatch"; readonly action: ObjectAction }
  | { readonly kind: "choose"; readonly objectId: ObjectId; readonly actions: ObjectAction[] };

// Separate the fan's transient hover from a deliberate inspection of
// the same object, including a finger hold that outlives a mouse leave.
const fanHoverOwner = (id: number) => `fan-hover:${id}`;

export function PlayerHand({ interactionDisabled = false, slimBar = false }: PlayerHandProps) {
  const { t } = useTranslation("game");
  const playerId = usePerspectivePlayerId();
  const handContainerRef = useRef<HTMLDivElement | null>(null);
  const peekSizeRef = useRef<HTMLSpanElement | null>(null);
  const [peekMetrics, setPeekMetrics] = useState({ drop: 0, peek: 0, width: 0 });
  const player = useGameStore((s) => s.gameState?.players[playerId]);
  const objects = useGameStore((s) => s.gameState?.objects);
  const hasPeek = slimBar && player != null && objects != null;
  useLayoutEffect(() => {
    if (!hasPeek) return;
    const probe = peekSizeRef.current;
    if (!probe) return;
    const measure = () => {
      const { width, height } = probe.getBoundingClientRect();
      const drop = width * HAND_CARD_HEIGHT_SCALE - height;
      setPeekMetrics((previous) => previous.drop === drop && previous.width === width && previous.peek === height
        ? previous
        : { drop, peek: height, width });
    };
    measure();
    const resize = new ResizeObserver(measure);
    resize.observe(probe);
    return () => resize.disconnect();
  }, [hasPeek]);
  // Drag-end only ever needs the hand, so depend on that slice rather than the
  // whole `player`: an unrelated player change (life, mana, counters) would
  // otherwise rebuild the drag-end callback on every update.
  const committedHand = player?.hand;
  // A drop shows its new order at once: waiting for the engine would send the card
  // home to its old slot first. The engine's answer ends it either way, and a hand
  // that changed in the meantime wins at once, for good.
  const [dropped, setDropped] = useState<ObjectId[] | null>(null);
  const dropShown = dropped !== null && committedHand !== undefined && isHandPermutation(dropped, committedHand);
  if (dropped !== null && !dropShown) setDropped(null);
  const hand = dropShown ? dropped : committedHand;
  // One order at a time: the queue throws away one that waited behind another's answer.
  const reorders = useRef<{ sent: ObjectId[] | null; latest: ObjectId[] | null }>({ sent: null, latest: null });
  const gameSession = useGameStore((s) => s.gameSessionGeneration);
  // An order the hand no longer shows is not sent any more either.
  useLayoutEffect(() => {
    if (dropped === null) reorders.current.latest = null;
  }, [dropped]);
  // Another seat or another game starts afresh: an answer still on its way belongs to the old one.
  useLayoutEffect(() => {
    const orders: typeof reorders.current = { sent: null, latest: null };
    reorders.current = orders;
    setDropped(null);
    return () => { orders.latest = null; };
  }, [playerId, gameSession]);
  const prospectiveStormCounts = useGameStore(
    (s) => s.gameState?.derived?.prospective_storm_counts ?? EMPTY_STORM_COUNTS,
  );
  const mobileHandGesture = useUiStore((s) => s.mobileHandGesture);
  const heldObject = mobileHandGesture ? objects?.[mobileHandGesture.objectId] : undefined;
  const inspectObject = useUiStore((s) => s.inspectObject);
  const leaveInspect = useUiStore((s) => s.leaveInspect);
  const requestInspect = useUiStore((s) => s.requestInspect);
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  const setMobileHandOpen = useUiStore((s) => s.setMobileHandOpen);
  const isMobile = useIsMobile();
  const isCompactHeight = useIsCompactHeight();
  const [expanded, setExpanded] = useState(false);
  const [selectedCardId, setSelectedCardId] = useState<number | null>(null);
  const [draggingCardId, setDraggingCardId] = useState<number | null>(null);
  const interactionWasDisabledRef = useRef(false);

  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const manaPaymentPreviewRequestId = useRef(0);

  // Only this seat's own cast locks its hand: another seat's payment is not ours to wait on.
  const pendingObjectId = useGameStore((s) => pendingCastForSeat(s.gameState, playerId));
  const stillPendingId = useStillPendingCast();

  const canActForWaitingState = useCanActForWaitingState();
  const hasPriority = useGameStore((s) =>
    canActForWaitingState && s.waitingFor?.type === "Priority",
  );
  const { priorityPauseLit } = useStateDisplay();

  const playableObjectIds = useMemo(() => {
    return new Set(Object.keys(legalActionsByObject ?? {}).map(Number));
  }, [legalActionsByObject]);

  // Display-only organizing of the player's own hand: persisted sort + ephemeral
  // hide-filter, sharing the discard grid's mechanism. This NEVER reorders
  // `player.hand` or touches the engine — it only permutes/hides what is shown.
  // While a sort or filter is active the displayed order diverges from
  // `player.hand`, so drag-to-reorder (ReorderHand) is suppressed below.
  const gameMode = useGameStore((s) => s.gameMode);
  const isSpectating = gameMode === "spectate";
  const heldCardHidden = heldObject !== undefined && isWatchedCardBack(heldObject, gameMode);
  const ownSort = usePreferencesStore((s) => s.handSort);
  const setHandSort = usePreferencesStore((s) => s.setHandSort);
  const ownFilter = useUiStore((s) => s.handFilter);
  const { sort: handSort, filter: handFilter } = handOrganization(ownSort, ownFilter, gameMode);
  const setHandFilter = useUiStore((s) => s.setHandFilter);
  // Customize Layout reaches the table seam grips the resting slim-bar hand strip lies over: there the strip takes no
  // presses (its cards still do). A board choice that disables the hand keeps it disabled.
  const flexEditMode = useUiStore((s) => s.flexEditMode);
  const stripTapThrough = slimBar && flexEditMode && !interactionDisabled;
  const {
    hand: handAreaIds, exile: exileCards, graveyard: graveyardCards, companion: companionCards,
  } = useHandArea(playerId);
  // The hand area decides which cards show; a drop only changes their order.
  const handCardIds = useMemo(
    () => dropped !== null && dropShown ? dropped.filter((id) => handAreaIds.includes(id)) : handAreaIds,
    [dropped, dropShown, handAreaIds],
  );
  // A card left out of the fan shifts every slot after it, so a drop would name the wrong place.
  // A watcher moves nobody's cards.
  const reorderLocked = isSpectating || pendingObjectId != null
    || (stillPendingId != null && (player?.hand.includes(stillPendingId) ?? false));

  useEffect(() => {
    const interactionBegan = interactionDisabled && !interactionWasDisabledRef.current;
    interactionWasDisabledRef.current = interactionDisabled;
    if (!interactionBegan) return;

    if (useUiStore.getState().previewSource === "playerHand") {
      useUiStore.getState().dismissPreview();
    }
  }, [interactionDisabled]);
  const organizer = useCardOrganizer({
    cards: handCardIds,
    objects: objects ?? EMPTY_OBJECTS,
    playableIds: playableObjectIds,
    sort: { value: handSort, onChange: setHandSort },
    filter: { value: handFilter, onChange: setHandFilter },
  });
  const organizeActive = handSort !== "none" || handFilter !== "none";

  // Castable graveyard/exile cards, rendered as colored "wings" continuing the
  // hand fan (engine authority — see useHandArea). These are NOT
  // hand cards: they carry no `data-hand-card`, so the reorder DOM sweep never
  // sees them and they can never be dragged into the middle of the hand. Their
  // only drag gesture is flick-up-to-cast. They DO carry `data-card-hover` —
  // that attribute means "inspectable", not "reorderable" (see ZoneFanCard).
  //
  // The perspective player's companion trails the fan as its far-right card
  // (see CompanionFanCard). Like the wings it carries no `data-hand-card`, so it
  // stays out of the reorder DOM sweep. Unlike the wings it also carries no
  // `data-card-hover` — correctly so: it opens no preview to keep alive, being a
  // name-only `CompanionInfo` with no `ObjectId` to inspect. Shown only until
  // used: on
  // `CompanionToHand` the engine flips `used` AND creates the real hand
  // GameObject, so a still-shown ghost would duplicate the real card.
  const canActivateCompanion = useCanActivateCompanion();

  /** The card's available next step, shared by tap and release. */
  const planPlay = useCallback(
    (objectId: number): PlayPlan | null => {
      if (!hasPriority || !objects) return null;
      const obj = objects[objectId];
      if (!obj) return null;
      const allActions = collectObjectActions(legalActionsByObject, objectId as ObjectId);
      if (allActions.length === 0) return null;
      // #506: a lone card-consuming action (cycling / Channel — its cost
      // discards the card, CR 702.29a) must surface the choice modal so the
      // player explicitly opts in. resolveSingleActionDispatch is the single
      // decision authority.
      const auto = resolveSingleActionDispatch(allActions, obj);
      return auto
        ? { kind: "dispatch", action: auto }
        : { kind: "choose", objectId: objectId as ObjectId, actions: allActions };
    },
    [hasPriority, objects, legalActionsByObject],
  );

  const playCard = useCallback(
    (objectId: number) => {
      const plan = planPlay(objectId);
      if (!plan) return;
      leaveInspect(objectId);
      if (plan.kind === "dispatch") dispatchAction(plan.action);
      else {
        // The chooser rings this card; a zoom still open over it would hide the
        // ring, so close the zoom synchronously.
        useUiStore.getState().dismissPreview();
        setPendingAbilityChoice({ objectId: plan.objectId, actions: plan.actions });
      }
    },
    [planPlay, leaveInspect, setPendingAbilityChoice],
  );

  /**
   * A drag release's submission. Returns the settlement so the gesture can
   * hold the pose only on `applied`; a null answer means the release opened the
   * existing choice modal and there is no dispatch to settle.
   */
  const commitPlay = useCallback(
    async (objectId: number, source: "hand" | "wing"): Promise<DispatchOutcome | null> => {
      const plan = planPlay(objectId);
      if (!plan) return { status: "refused", error: new Error("No playable action") };
      leaveInspect(objectId);
      if (plan.kind === "choose") {
        useUiStore.getState().dismissPreview();
        setPendingAbilityChoice({ objectId: plan.objectId, actions: plan.actions });
        return null;
      }
      if (source === "hand" && !isPlayOrCastAction(plan.action)) {
        // A hand release must not auto-activate a lone non-cast offer.
        useUiStore.getState().dismissPreview();
        setPendingAbilityChoice({ objectId: objectId as ObjectId, actions: [plan.action] });
        return null;
      }
      return dispatchActionWithOutcome(plan.action);
    },
    [planPlay, leaveInspect, setPendingAbilityChoice],
  );
  const commitHandPlay = useCallback((objectId: number) => commitPlay(objectId, "hand"), [commitPlay]);
  const commitWingPlay = useCallback((objectId: number) => commitPlay(objectId, "wing"), [commitPlay]);

  const isMobileHandCardPlayable = useCallback(
    (objectId: number) => hasPriority && playableObjectIds.has(objectId),
    [hasPriority, playableObjectIds],
  );
  // A resting mouse can lift a neighbour while a finger owns the preview.
  // Keep one live target for this fan, including its graveyard and exile wings.
  const restingPreview = useRef<{ id: number; stillOver: () => boolean } | null>(null);
  const cancelHandoff = useRef<(() => void) | null>(null);
  useLayoutEffect(() => () => {
    cancelHandoff.current?.();
    cancelHandoff.current = null;
    // A keyed card may survive the loss of its old hover handlers.
    restingPreview.current = null;
  }, [interactionDisabled, isMobile, slimBar, playerId]);
  const resumeHover = useCallback((id: number) => {
    cancelHandoff.current?.();
    cancelHandoff.current = null;
    const target = restingPreview.current;
    const next = useUiStore.getState();
    // endTouchHold keeps a newer deliberate inspection. A transient
    // battlefield hover that has already closed no longer owns the view.
    if (!target || target.id === id || !target.stillOver()) return;
    if (next.touchHoldObjectId != null || next.deliberateInspection || next.previewSticky) return;
    const show = () => inspectObject(target.id, undefined, "hover", "cursor", "playerHand", fanHoverOwner(target.id));
    if (next.cardReturnPreviewOwners.size === 0) {
      show();
      return;
    }
    // Only this explicit handoff waits through a refusal. Never replay
    // ordinary hovers that happened during someone else's return.
    const mark = next.previewRequestMark();
    const session = useGameStore.getState().gameSessionGeneration;
    cancelHandoff.current = useUiStore.subscribe((state) => {
      if (state.cardReturnPreviewOwners.size !== 0) return;
      cancelHandoff.current?.();
      cancelHandoff.current = null;
      if (restingPreview.current !== target || !target.stillOver()
        || state.previewRequestMark() !== mark || state.touchHoldObjectId != null
        || state.deliberateInspection || session !== useGameStore.getState().gameSessionGeneration) return;
      show();
    });
  }, [inspectObject]);

  /**
   * Whether a mobile release arms casting. Any offered action arms — a card
   * with several of them opens the same chooser a tap does (plan §2); gating on
   * one *direct* action made multi-action cards unreleasable.
   */
  const canReleaseMobileHandCardToCast = isMobileHandCardPlayable;
  const {
    handlers: handScrubHandlers,
    consumeClick: consumeHandScrubClick,
    invalidateScrub,
  } = useHandScrubPreview(handContainerRef, isMobile, {
    isPlayable: isMobileHandCardPlayable,
    canReleaseToCast: canReleaseMobileHandCardToCast,
    // The submission owns the held pose and auto-pass hold until it settles.
    // A refusal returns visually without extending the hold.
    onReleaseToCast: commitHandPlay,
    onPreviewRelease: resumeHover,
  });

  useLayoutEffect(() => {
    if (heldCardHidden) invalidateScrub();
  }, [heldCardHidden, invalidateScrub]);

  const previewManaPayment = useCallback((objectId: number) => {
    const requestId = ++manaPaymentPreviewRequestId.current;
    const store = useGameStore.getState();
    const object = store.gameState?.objects[objectId];
    const action = object
      ? resolveSingleActionDispatch(
          collectObjectActions(store.legalActionsByObject, objectId as ObjectId),
          object,
        )
      : null;
    if (!action) {
      store.clearManaPaymentPreview();
      return;
    }

    void previewAutomaticManaPayment(action, getPlayerId())
      .then((sourceIds) => {
        const current = useGameStore.getState();
        if (
          manaPaymentPreviewRequestId.current === requestId
          && sourceIds !== null
        ) {
          current.setManaPaymentPreviewSourceIds(sourceIds);
        } else if (manaPaymentPreviewRequestId.current === requestId) {
          current.clearManaPaymentPreview();
        }
      })
      .catch(() => {
        const current = useGameStore.getState();
        if (manaPaymentPreviewRequestId.current === requestId) {
          current.clearManaPaymentPreview();
        }
      });
  }, []);

  const reducedMotion = useReducedMotion();
  const motionEnabled = usePreferencesStore((s) => s.animationSpeedMultiplier > 0) && !reducedMotion;
  // The expanded slim hand lifts every resting card by this much, so a pointer
  // can grab a strip well above the resting peek. The drop band below must
  // include the raise, or a sideways reorder grabbed there reads as a release
  // outside the hand and only an upward drag can cast.
  const fanRaise = slimBar && expanded ? -SLIM_HAND_RAISE_PX : 0;

  // Drop-position arrow (drag-to-rearrange). A single bouncing arrow marks the
  // gap the flanking cards open. Driven by MotionValues set imperatively in
  // handleDrag — NOT React state — so the memoized fan never re-renders on
  // pointer move. A short spring glides the arrow between slots; when
  // animations are off, bind the raw values so it snaps. The arrow
  // is tilted to the average fan rotation of the two flanking cards so it sits
  // square in the angled gap.
  const arrowXRaw = useMotionValue(0);
  const arrowYRaw = useMotionValue(0);
  const arrowRotateRaw = useMotionValue(0);
  const arrowXSpring = useSpring(arrowXRaw, { stiffness: 900, damping: 48, mass: 0.4 });
  const arrowYSpring = useSpring(arrowYRaw, { stiffness: 900, damping: 48, mass: 0.4 });
  const arrowRotateSpring = useSpring(arrowRotateRaw, { stiffness: 900, damping: 48, mass: 0.4 });
  const arrowX = motionEnabled ? arrowXSpring : arrowXRaw;
  const arrowY = motionEnabled ? arrowYSpring : arrowYRaw;
  const arrowRotate = motionEnabled ? arrowRotateSpring : arrowRotateRaw;
  const arrowOpacity = useMotionValue(0);

  // Shared slide-apart signal: the active insertion slot (drag-excluded space)
  // and the dragged card's handObjects index, both -1 when no reorder drag is in
  // flight. Each HandCard derives its own edge highlight + displacement from
  // these via useTransform — set imperatively here so the fan never re-renders.
  const insertionSlotMV = useMotionValue(-1);
  const draggingIndexMV = useMotionValue(-1);
  // Measured-once-per-drag displacement that opens a visible slot of
  // VISIBLE_GAP_FRACTION of the card width between the flanking cards (set in
  // handleDragStart from the rendered card geometry). Each HandCard halves it.
  const gapPxMV = useMotionValue(0);
  // Rendered card height (transform-free), measured once per drag. Half of it
  // lifts the arrow from the gap center up to the slot's top edge along the fan.
  const cardHeightMV = useMotionValue(0);

  const handleDrag = useCallback(
    (objectId: number, info: PanInfo) => {
      const container = handContainerRef.current;
      if (!container) return;

      // One DOM sweep, reused for both the slot and the arrow position.
      const rects = readHandRects(container);
      const slot = computeHandInsertionSlot(rects, info.point.x, objectId);
      const fromIdx = rects.findIndex((r) => r.objectId === objectId);

      // Average fan tilt of the flanking card(s) (single neighbor at an edge) —
      // drives both the arrow's lean and the direction it lifts to reach the
      // (tilted) slot's top edge. Computed from the SAME whole-row fanGeometry
      // the cards actually render with (hand card `idx` sits at fan position
      // `E + idx`), so the arrow stays aligned — and on the correct side — even
      // when castable exile/graveyard wings shift the fan center off the hand.
      let angle = 0;
      if (slot != null) {
        const { left, right } = flankingHandIndices(slot, fromIdx, rects.length);
        const fan = handFanGeometry(
          exileCards.length + rects.length + graveyardCards.length + companionCards.length,
          "--hand-card-w", 1, 1, slimBar,
        );
        const rotations = [left, right]
          .filter((idx): idx is number => idx != null)
          .map((idx) => fan.rotation(exileCards.length + idx));
        if (rotations.length) angle = rotations.reduce((a, b) => a + b, 0) / rotations.length;
      }

      // Position the arrow whenever a target slot exists (so the spring tracks it
      // even while hidden), then gate visibility separately. Anchor the tip at the
      // TOP-center of the slot: take the gap-center point (cards' vertical center)
      // and lift it UP ALONG the fan tilt by half a card height, so the tip rides
      // the tilted corridor to its top edge. The tilt pivots about the tip
      // (overlay originX/originY), keeping it centered at any fan angle.
      const bounds = container.getBoundingClientRect();
      const marker = slot == null ? null : computeHandInsertionMarker(rects, slot, objectId);
      if (marker) {
        const aRad = (angle * Math.PI) / 180;
        const lift = cardHeightMV.get() / 2;
        const tipX = marker.x + Math.sin(aRad) * lift;
        const tipY = marker.y - Math.cos(aRad) * lift;
        arrowXRaw.set(tipX - bounds.left - DROP_ARROW_PX / 2);
        arrowYRaw.set(tipY - bounds.top - DROP_ARROW_PX * ARROW_TIP_FRAC);
      }

      // CR n/a — pure UI gating. Reorder is a sideways/inside gesture; an upward
      // drag past the play threshold (or leaving the hand band) is a play, so hide
      // the arrow then. Suppress during a pending cast and on mobile, and on the
      // no-op slot (releasing in place — mirrors the fromIdx === targetSlot guard).
      // The band is the visible hand, not the container's hidden full card
      // height, so the arrow and the drop test can never disagree about a point
      // above the peek.
      const insideHand = insideHandDropZone(
        handDropZone(
          bounds, slimBar, peekMetrics.peek, -fanRaise,
          handDragCeiling(info.point.y, info.offset.y),
        ),
        info.point.x,
        info.point.y,
      );
      const show =
        !isMobile &&
        !reorderLocked &&
        !organizeActive &&
        marker != null &&
        insideHand &&
        info.offset.y >= HAND_PLAY_THRESHOLD_PX &&
        slot !== fromIdx;
      arrowOpacity.set(show ? 1 : 0);

      // Lean the arrow to the fan tilt and open the slide-apart gap by publishing
      // the active slot + dragged index. -1 == inactive (no gap).
      if (show && slot != null) {
        arrowRotateRaw.set(angle);
        draggingIndexMV.set(fromIdx);
        insertionSlotMV.set(slot);
      } else {
        arrowRotateRaw.set(0);
        insertionSlotMV.set(-1);
        draggingIndexMV.set(-1);
      }
    },
    [isMobile, slimBar, fanRaise, peekMetrics.peek, reorderLocked, organizeActive, arrowXRaw, arrowYRaw, arrowRotateRaw, arrowOpacity, insertionSlotMV, draggingIndexMV, cardHeightMV, exileCards.length, graveyardCards.length, companionCards.length],
  );

  // The hand's release rule. The pointer decides (never the trailing card):
  // inside the fan is a reorder, above -64 px is a play, everything else is
  // the owned return. Reorder stays first so a lateral drag never casts.
  const decideHandRelease = useCallback(
    (objectId: number, offset: { x: number; y: number }, point: { x: number; y: number }) => {
      const bounds = handContainerRef.current?.getBoundingClientRect();
      const insideHand =
        bounds != null
        && insideHandDropZone(
          handDropZone(
            bounds, slimBar, peekMetrics.peek, -fanRaise,
            handDragCeiling(point.y, offset.y),
          ),
          point.x,
          point.y,
        );
      return decideCardRelease({
        source: "hand",
        offset,
        insideHand,
        reorderAllowed: hand != null && !reorderLocked && !organizeActive,
        eligible: hasPriority && playableObjectIds.has(objectId),
        disabled: interactionDisabled,
      });
    },
    [hand, reorderLocked, organizeActive, hasPriority, playableObjectIds, interactionDisabled, slimBar, fanRaise, peekMetrics.peek],
  );

  const commitHandReorder = useCallback(
    (objectId: number, point: { x: number; y: number }): boolean => {
      const container = handContainerRef.current;
      if (!hand || !container) return false;
      const targetSlot = computeHandInsertionSlot(readHandRects(container), point.x, objectId);
      // Reorder is suppressed while a cast is in progress (`pendingObjectId`)
      // OR while the hand is sorted/filtered (`organizeActive`): in both cases
      // the displayed slot index doesn't map 1:1 onto `player.hand`, so
      // dispatching from a displayed slot would scramble the hand. The pure
      // helper returns null in those states (and for no-op moves).
      const nextOrder = computeReorderedHand(
        hand,
        objectId as ObjectId,
        targetSlot,
        reorderLocked || organizeActive,
      );
      // Re-read the hand at drop time and drop the gesture when it no longer
      // matches, rather than replaying a slot index chosen against the old
      // layout. This closes only the narrow window where the store has
      // committed a new hand but React has not yet re-rendered this callback;
      // it CANNOT see the client/engine desync that issue #5913 actually
      // reports, because the store read here is the same snapshot `nextOrder`
      // was derived from (`dispatch.ts` commits the engine snapshot only
      // AFTER the animation window, so both are equally stale). That case is
      // absorbed on the engine's own verdict — see `isStaleReorderMessage`.
      //
      // `playerId` is the PERSPECTIVE seat, which is not the local seat while
      // controlling another player's turn (CR 117 / Mindslaver-style). The
      // order is built from that seat's hand, so it must be submitted as that
      // seat too — `dispatchAction` otherwise defaults the actor to the local
      // player and the engine validates against the wrong hand.
      const currentHand = useGameStore.getState().gameState?.players[playerId]?.hand;
      if (nextOrder && currentHand && isHandPermutation(nextOrder, currentHand)) {
        const show = () => setDropped(nextOrder);
        if (motionEnabled) moveCardsInPlace(container, objectId, show, () => insertionSlotMV.get() < 0);
        else show();
        const orders = reorders.current;
        orders.latest = nextOrder;
        const send = (order: ObjectId[]) => {
          orders.sent = order;
          const answered = () => {
            if (reorders.current !== orders) return;
            orders.sent = null;
            const { latest } = orders;
            const now = useGameStore.getState().gameState?.players[playerId]?.hand;
            // A newer drop shows its own order: only that one's answer ends it.
            if (latest !== null && latest !== order && now && isHandPermutation(latest, now)) send(latest);
            else setDropped(null);
          };
          void dispatchAction({ type: "ReorderHand", data: { order } }, playerId).then(answered, answered);
        };
        if (orders.sent === null) send(nextOrder);
        return true;
      }
      return false;
    },
    [hand, playerId, reorderLocked, organizeActive, motionEnabled, insertionSlotMV],
  );

  const handleCardClick = useCallback(
    (objectId: number, e: React.MouseEvent, pointerType?: string) => {
      if (useUiStore.getState().debugInteractionMode) {
        e.stopPropagation();
        useUiStore.getState().openDebugContextMenu({
          objectId,
          x: e.clientX,
          y: e.clientY,
          surface: "game",
        });
        return;
      }
      if (isMobile) {
        setMobileHandOpen(true);
        return;
      }
      if (!hasPriority) return;

      setSelectedCardId(objectId);
      requestInspect(objectId, undefined, "hover", "cursor", "playerHand", pointerType);
    },
    [isMobile, hasPriority, requestInspect, setMobileHandOpen],
  );

  const handleCardDoubleClick = useCallback(
    (objectId: number) => {
      if (useUiStore.getState().debugInteractionMode) return;
      if (!hasPriority) return;
      playCard(objectId);
      setSelectedCardId(null);
    },
    [hasPriority, playCard],
  );

  const handleContainerClick = useCallback(
    (e: React.MouseEvent) => {
      // A completed hold-and-scrub produces a synthetic click after pointerup.
      // Consume only that click; ordinary short taps still open the drawer.
      if (consumeHandScrubClick()) return;
      // On mobile the fanned cards handle no click (the drawer is the interaction
      // surface), so every tap in the hand area or on a card reaches this
      // container, directly or through the inner lift wrapper. Any such tap
      // opens the full-hand drawer. This MUST run before the target===currentTarget
      // guard below: the lift wrapper makes `e.target` the wrapper rather than the
      // container, so the guard alone would swallow taps that land over a card.
      if (isMobile) {
        setMobileHandOpen(true);
        return;
      }
      // Desktop: only a click on the empty container area (card clicks stop
      // propagation) toggles the hand lift.
      if (e.target === e.currentTarget) {
        setSelectedCardId(null);
        setExpanded((prev) => !prev);
      }
    },
    [consumeHandScrubClick, isMobile, setMobileHandOpen],
  );

  const lowerHand = useCallback(() => {
    setExpanded(false);
    setSelectedCardId(null);
  }, []);

  const handleStripMouseLeave = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      // The slim strip's empty boxes are pointer-events-none, so the pointer
      // crosses the board above the peek band before reaching a card and the
      // strip's own mouseleave fires there. Stay raised while the pointer is
      // still inside the strip's box; only a leave beyond it lowers the hand.
      if (slimBar) {
        const bounds = handContainerRef.current?.getBoundingClientRect();
        if (bounds && pointInRect(e.clientX, e.clientY, bounds)) return;
      }
      lowerHand();
    },
    [slimBar, lowerHand],
  );

  // Watch while the slim hand is raised or a card is selected: the strip's own
  // mouseleave returns early while the pointer is still inside the strip's box,
  // and no second leave fires once the pointer moves on to the board, so a card
  // clicked while the hand is not raised would stay lifted. Lower only outside
  // the strip's box and DOM; lowerHand clears both the raise and the selection.
  // mousemove, not pointermove: a tap elsewhere also sends a mousemove.
  const watchLeave = slimBar && (expanded || selectedCardId !== null);
  useEffect(() => {
    if (!watchLeave) return;
    const handleMouseMove = (e: MouseEvent) => {
      const container = handContainerRef.current;
      if (!container) return;
      if (pointInRect(e.clientX, e.clientY, container.getBoundingClientRect())) return;
      if (e.target instanceof Node && container.contains(e.target)) return;
      lowerHand();
    };
    window.addEventListener("mousemove", handleMouseMove);
    return () => window.removeEventListener("mousemove", handleMouseMove);
  }, [watchLeave, lowerHand]);

  const handleDragStart = useCallback(
    (id: number) => {
      setDraggingCardId(id);
      previewManaPayment(id);
      // Measure the rendered card geometry once per drag (stable while dragging)
      // so the slide-apart gap opens to a visible 2/3 card width. getComputedStyle
      // returns transform-free layout values, so the fan's rotation/scale don't
      // pollute the width or the resting overlap (the negative margin-left).
      const container = handContainerRef.current;
      // Same selector as the handleDrag sweep: the measurement assumes cards[0]
      // carries margin-left 0 and cards[1] the fan overlap, which only holds for
      // the hand's own cards, not the wings.
      const cards = container ? cardsInRow(container) : undefined;
      if (cards && cards.length >= 2) {
        const cs0 = getComputedStyle(cards[0]);
        const cardWidthPx = parseFloat(cs0.width);
        const cardHeightPx = parseFloat(cs0.height);
        // cards[0] has margin-left 0; any later card carries the overlap margin.
        const edgeOverlapPx = Math.abs(parseFloat(getComputedStyle(cards[1]).marginLeft));
        if (Number.isFinite(cardWidthPx) && Number.isFinite(edgeOverlapPx)) {
          gapPxMV.set(computeGapPx(cardWidthPx, edgeOverlapPx));
        }
        if (Number.isFinite(cardHeightPx)) cardHeightMV.set(cardHeightPx);
      }
    },
    [gapPxMV, cardHeightMV, previewManaPayment],
  );
  const handleDragStop = useCallback(() => {
    manaPaymentPreviewRequestId.current += 1;
    useGameStore.getState().clearManaPaymentPreview();
    setDraggingCardId(null);
    arrowOpacity.set(0);
    arrowRotateRaw.set(0);
    insertionSlotMV.set(-1);
    draggingIndexMV.set(-1);
  }, [arrowOpacity, arrowRotateRaw, insertionSlotMV, draggingIndexMV]);
  const handleMouseEnter = useCallback((id: number, stillOver?: () => boolean) => {
    if (stillOver) restingPreview.current = { id, stillOver };
    const ui = useUiStore.getState();
    if (ui.touchHoldObjectId != null || ui.retainTouchPreview(hoverOwner(id))) return;
    inspectObject(id, undefined, "hover", "cursor", "playerHand", fanHoverOwner(id));
  }, [inspectObject]);
  const handleMouseLeave = useCallback((id: number, relatedTarget: EventTarget | null) => {
    if (restingPreview.current?.id === id) restingPreview.current = null;
    // During a refusal leaveInspect retires the named owner immediately.
    // A mouse crossing the held card does not own the finger's inspection.
    const ui = useUiStore.getState();
    if (ui.touchHoldObjectId === id && ui.deliberateInspection?.mark === ui.touchHoldMark) return;
    if (ui.retainTouchPreview(hoverOwner(id), elementInCardPreview(relatedTarget))) return;
    leaveInspect(id);
  }, [leaveInspect]);
  const releaseTouchPreview = useCallback((id: number) => {
    const ui = useUiStore.getState();
    if (ui.touchHoldObjectId !== id) return;
    ui.endTouchHold(id);
    resumeHover(id);
  }, [resumeHover]);

  // Which cards, in any order: a reorder leaves the hand's centre alone. Side by side, because a discarded card can
  // go straight to the graveyard's.
  const fanCards = [organizer.ordered, exileCards.map(({ id }) => id), graveyardCards.map(({ id }) => id)]
    .map((ids) => [...ids].sort((a, b) => a - b).join()).join("|");
  const centredFor = useRef("");
  useLayoutEffect(() => {
    const cards = `${fanCards}|${companionCards.length}`;
    if (centredFor.current === cards) return;
    centredFor.current = cards;
    // Without motion no card would carry the step: the row then glides along with the bar.
    if (motionEnabled) centreBandWithHand();
  }, [fanCards, companionCards.length, motionEnabled]);

  if (!player || !objects) return null;

  // Displayed hand = the organizer's sorted/filtered order (already excludes the
  // pending cast card via `handCardIds`). A hide-filter shrinks this list, so
  // `handSize` and the fan geometry below resize to the visible cards. The
  // underlying `player.hand` is never touched — organizing is display-only.
  const handObjects = organizer.ordered
    .map((id) => objects[id])
    .filter((obj): obj is GameObject => obj != null);

  // The hand and its exile (left) / graveyard (right) castable wings render as
  // ONE fan sized by the total card count, so many wings tuck in tightly instead
  // of inheriting the loose hand-only spacing. `k` is each card's absolute
  // position across the row (exile [0,E), hand [E,E+H), graveyard [E+H,N)). On
  // the non-slim hand the first card of each section keeps margin 0, leaving a
  // hairline seam that groups the colored wings apart from the white cards. The
  // slim hand overlaps its seams like every other pair: with full-size cards,
  // reserving a whole card per run cannot fit a wing + hand + companion.
  const handSize = handObjects.length;
  const exileCount = exileCards.length;
  const fanCounts: Record<HandAreaSection, number> = {
    exile: exileCount,
    hand: handSize,
    graveyard: graveyardCards.length,
    companion: companionCards.length,
  };
  const totalFanCards = Object.values(fanCounts).reduce((sum, count) => sum + count, 0);
  const verticalMetrics = handFanVerticalMetrics(isCompactHeight);
  const fanSections = Object.values(fanCounts).filter((count) => count > 0).length;
  const fan = handFanGeometry(totalFanCards, "--hand-card-w", verticalMetrics.arcScale, fanSections, slimBar);
  const maxArc = fan.arc(0);
  const arcRatio = slimBar ? slimHandArcRatio(maxArc, peekMetrics.width) : 1;
  const restingY = (index: number) => slimBar
    ? slimHandRestingPose(fan, index, peekMetrics).restingY
    : verticalMetrics.restingY;

  const organizerVisible = !isMobile && !isSpectating && handCardIds.length > 0;

  if (!player || !objects) return null;

  // Framer supplies `touch-action: none` on a draggable, but the slim fan starts
  // its drag from `dragControls` with `dragListener={false}`, so the cards (and
  // the companion, a DOM descendant here) need the container's own.
  return (
    <>
      <div
      ref={handContainerRef}
      data-player-hand
      data-tap-through={stripTapThrough ? "" : undefined}
      data-slim-player-hand={slimBar || undefined}
      data-hand-raised={slimBar && expanded ? "" : undefined}
      data-draw-hand={playerId}
      className={`relative flex items-end justify-center overflow-visible px-4 ${slimBar ? "pt-1" : "py-1"} ${
        isCompactHeight ? "min-h-[40px]" : "min-h-[calc(var(--card-h)*0.7)]"
      } ${isMobile || slimBar ? "touch-none" : ""} ${interactionDisabled ? "pointer-events-none [--tap-through-events:none]" : slimBar && !stripTapThrough ? "pointer-events-none" : ""}`}
      style={{
        // With the slim bar the container must not be a stacking context: a
        // `perspective` (or a z-index) here would trap every card's layer below
        // the docked bar, and a hovered or carried card could never be drawn in
        // front of it. An expanded hand instead lifts each resting card into
        // `GAME_Z.handLifted`'s band (above the battlefield row, below the bar).
        perspective: slimBar ? undefined : "800px",
        ...playerHandFanSizingStyle(totalFanCards, fanSections, slimBar),
        ...(slimBar && {
          "--hand-fan-events": interactionDisabled ? "none" : "var(--tap-through-events, auto)",
          "--hand-fan-max-arc": `min(${maxArc}px, calc(var(--hand-card-h) * 0.2))`,
        }),
        zIndex: slimBar ? undefined : (draggingCardId != null || expanded ? 40 : undefined),
      } as CSSProperties}
      {...handScrubHandlers}
      onClick={handleContainerClick}
      onMouseLeave={handleStripMouseLeave}
    >
      {/* The resting peek band is the slim hand's empty-click surface: it ends
          at the bar, below the land row, so every point it covers is part of
          the painted hand rather than a permanent. Earlier in the tree than
          the lift, so the cards' positioned layers paint (and hit) above it.
          Clicking it runs handleContainerClick with target === currentTarget
          and toggles the raised hand; it stays this size when raised. */}
      {slimBar && !stripTapThrough && !interactionDisabled && !isMobile && (
        <div
          data-hand-raise-target=""
          aria-hidden
          className="absolute inset-x-0 bottom-0 h-[var(--hand-card-peek)] [pointer-events:var(--tap-through-events,auto)]"
          onClick={handleContainerClick}
        />
      )}
      {slimBar && (
        <span
          ref={peekSizeRef}
          // A player out of the game draws no more cards: only their hand gives its room to the table.
          // A spectator only watches this seat, so its player leaving moves nothing for them.
          data-hand-peek-probe={totalFanCards > 0 || !player.is_eliminated || isSpectating ? "" : undefined}
          aria-hidden
          className="pointer-events-none invisible absolute h-[var(--hand-card-peek)] w-[var(--hand-card-w)]"
        />
      )}
      {/* Hand organizer (desktop): a compact popover to sort / hide-filter the
          player's own hand for DISPLAY only. Gated on the TRUE hand count
          (`handCardIds`, not the post-filter `handObjects`) so a filter that
          hides every card can still be cleared. Hidden on mobile, where the
          drawer carries the same controls. The wrapper stops click propagation
          so opening it never toggles the hand-lift. */}
      {organizerVisible && (
        <div
          data-hand-organizer=""
          className={`absolute right-2 top-0 z-50${slimBar ? " [pointer-events:var(--tap-through-events,auto)]" : ""}`}
          // Portrait raises the whole fan by this much; the button rides above it.
          style={slimBar && peekMetrics.drop < 0 ? { top: peekMetrics.drop } : undefined}
          onClick={(e) => e.stopPropagation()}
        >
          <PopoverMenu
            ariaLabel={t("hand.organizeLabel")}
            menuWidthPx={220}
            triggerClassName="relative flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-black/35 text-gray-400 transition-colors hover:bg-white/15 hover:text-white pointer-coarse:before:absolute pointer-coarse:before:-inset-y-[10px] pointer-coarse:before:-left-5 pointer-coarse:before:right-0 pointer-coarse:before:content-['']"
          >
            {() => (
              <div className="flex flex-col gap-2 px-3 py-2">
                <CardOrganizerToolbar
                  className="flex flex-col gap-2 text-xs text-slate-300 pointer-coarse:[&_select]:min-h-11 pointer-coarse:[&_select]:min-w-11"
                  sort={handSort}
                  onSortChange={setHandSort}
                  filter={handFilter}
                  onFilterChange={setHandFilter}
                  showSort
                  showFilter
                  disabled={pendingObjectId != null}
                />
                {organizeActive && (
                  <p className="text-[11px] leading-snug text-amber-300/80">
                    {t("hand.reorderPausedHint")}
                  </p>
                )}
              </div>
            )}
          </PopoverMenu>
        </div>
      )}
      {/* The whole hand lifts as one unit only when the player deliberately
          clicks its empty area. Hovering a card must leave the hand's hit areas
          stable so moving between neighboring cards does not collapse previews.
          The slim layout lifts each card inside its layer, keeping the clip
          edge at the bar. Elsewhere the lift moves the legacy inner wrapper.
          The drag drop-arrow below is likewise driven by MotionValues (not state)
          so pointer-move updates never re-render these memoized cards — do not
          lift the hovered slot into React state. */}
      <motion.div
        data-hand-lift=""
        data-tap-through={stripTapThrough ? "" : undefined}
        // No transform (or `top`) in the slim layout: the cards' own layers must
        // interleave with the bar, so the expanded raise lives on each card
        // (`fanRaise`). `relative` keeps every card's offsetLeft in this
        // wrapper's coordinates (the fan-bounds contract) even though the
        // wrapper itself never moves.
        className={`${slimBar ? "relative " : ""}flex items-end justify-center${slimBar ? " pointer-events-none" : ""}`}
        animate={slimBar ? { y: 0 } : { y: expanded ? -50 : 0 }}
        transition={{ duration: motionEnabled ? 0.25 : 0 }}
      >
        <AnimatePresence>
          {/* Exile wing (left): absolute fan positions 0 .. E-1. Cast-only —
              never reorder targets. Keep their stacking level non-negative:
              a negative z-index puts the cards behind the transformed fan
              container's hit-test layer, so they render but cannot be grabbed
              for their flick-up-to-cast gesture. */}
          {exileCards.map((obj, j) => {
            return (
              <ZoneFanCard
                key={obj.id}
                objectId={obj.id}
                zone="Exile"
                cardName={obj.name}
                ownerPrinting={obj.printing}
                ownerPrintedRef={obj.printed_ref}
                manaCost={obj.mana_cost}
                backFaceManaCost={obj.back_face?.mana_cost}
                unimplementedMechanics={obj.unimplemented_mechanics}
                rotation={fan.rotation(j)}
                arcOffset={fan.arc(j) * arcRatio}
                restingY={restingY(j)}
                fanRaise={fanRaise}
                hoverY={verticalMetrics.hoverY}
                marginLeft={j === 0 ? 0 : fan.overlap}
                zIndex={j}
                theme={ZONE_THEME.exile}
                hasPriority={hasPriority}
                isSelected={selectedCardId === obj.id}
                isMobile={isMobile}
                slimBar={slimBar}
                expanded={expanded}
                commitPlay={commitWingPlay}
                disabled={interactionDisabled}
                onDragStart={previewManaPayment}
                onDragStop={handleDragStop}
                onClick={handleCardClick}
                onDoubleClick={handleCardDoubleClick}
                onMouseEnter={handleMouseEnter}
                onMouseLeave={handleMouseLeave}
                onTouchRelease={releaseTouchPreview}
              />
            );
          })}
          {handObjects.map((obj, i) => {
          // Hand cards occupy absolute fan positions E .. E+H-1.
          const k = exileCount + i;
          const isPlayable = hasPriority && playableObjectIds.has(Number(obj.id));

          return (
            <HandCard
              key={obj.id}
              objectId={obj.id}
              showsBack={isWatchedCardBack(obj, gameMode)}
              cardName={obj.name}
              oracleId={obj.printed_ref?.oracle_id}
              faceName={obj.printed_ref?.face_name}
              ownerPrinting={obj.printing}
              manaCost={obj.mana_cost}
              backFaceManaCost={obj.back_face?.mana_cost}
              unimplementedMechanics={obj.unimplemented_mechanics}
              index={i}
              handSize={handSize}
              fanIndex={k}
              insertionSlotMV={insertionSlotMV}
              draggingIndexMV={draggingIndexMV}
              gapPxMV={gapPxMV}
              rotation={fan.rotation(k)}
              arcOffset={fan.arc(k) * arcRatio}
              restingY={restingY(k)}
              fanRaise={fanRaise}
              hoverY={verticalMetrics.hoverY}
              marginLeft={i === 0 ? (slimBar && exileCount > 0 ? fan.overlap : 0) : fan.overlap}
              isPlayable={isPlayable}
              showPlayableGlow={priorityPauseLit}
              isSelected={selectedCardId === obj.id}
                slimBar={slimBar}
                expanded={expanded}
              hasPriority={hasPriority}
              isMobile={isMobile}
              stormCopyCount={prospectiveStormCounts[String(obj.id)]}
              onDecideRelease={decideHandRelease}
              commitPlay={commitHandPlay}
              commitReorder={commitHandReorder}
              disabled={interactionDisabled}
              onDrag={handleDrag}
              onClick={handleCardClick}
              onDoubleClick={handleCardDoubleClick}
              isDragging={draggingCardId === obj.id}
              onDragStart={handleDragStart}
              onDragStop={handleDragStop}
              onMouseEnter={handleMouseEnter}
              onMouseLeave={handleMouseLeave}
              onTouchRelease={releaseTouchPreview}
            />
          );
        })}
          {/* Graveyard wing (right): absolute fan positions E+H .. N-1. Cast-only
              — never reorder targets. zIndex stays above the hand cards. */}
          {graveyardCards.map((obj, j) => {
            const k = exileCount + handSize + j;
            return (
              <ZoneFanCard
                key={obj.id}
                objectId={obj.id}
                zone="Graveyard"
                cardName={obj.name}
                ownerPrinting={obj.printing}
                ownerPrintedRef={obj.printed_ref}
                manaCost={obj.mana_cost}
                backFaceManaCost={obj.back_face?.mana_cost}
                unimplementedMechanics={obj.unimplemented_mechanics}
                rotation={fan.rotation(k)}
                arcOffset={fan.arc(k) * arcRatio}
                restingY={restingY(k)}
                fanRaise={fanRaise}
                hoverY={verticalMetrics.hoverY}
                marginLeft={j === 0 ? (slimBar && exileCount + handSize > 0 ? fan.overlap : 0) : fan.overlap}
                zIndex={k}
                theme={ZONE_THEME.graveyard}
                hasPriority={hasPriority}
                isSelected={selectedCardId === obj.id}
                isMobile={isMobile}
                slimBar={slimBar}
                expanded={expanded}
                commitPlay={commitWingPlay}
                disabled={interactionDisabled}
                onDragStart={previewManaPayment}
                onDragStop={handleDragStop}
                onClick={handleCardClick}
                onDoubleClick={handleCardDoubleClick}
                onMouseEnter={handleMouseEnter}
                onMouseLeave={handleMouseLeave}
                onTouchRelease={releaseTouchPreview}
              />
            );
          })}
          {/* Companion (far-right trailing card): absolute fan position N-1,
              after the graveyard wing. Not a zone object — activates the global
              CompanionToHand special action, not an object cast. Hidden once
              used (the real hand card then exists). Synthetic key: no obj.id. */}
          {companionCards.map((companion) => (
            <CompanionFanCard
              key="companion"
              companion={companion}
              canActivate={canActivateCompanion}
              theme={ZONE_THEME.companion}
              rotation={fan.rotation(exileCount + handSize + graveyardCards.length)}
              arcOffset={fan.arc(exileCount + handSize + graveyardCards.length) * arcRatio}
              restingY={restingY(totalFanCards - 1)}
              fanRaise={fanRaise}
              slimBar={slimBar}
              hoverY={verticalMetrics.hoverY}
              marginLeft={slimBar && totalFanCards > 1 ? fan.overlap : 0}
              zIndex={totalFanCards - 1}
              expanded={expanded}
            />
          ))}
        </AnimatePresence>
      </motion.div>
      {/* Drop-position arrow: a single glowing arrow that bounces over the slot
          the flanking cards open (their inner edges light up via per-card edge
          highlights). x/y/rotate/opacity are MotionValues set in handleDrag, so
          the memoized fan never re-renders. The inner element bounces toward the
          slot (suppressed under prefers-reduced-motion). Hidden on mobile (the
          drawer is the surface). */}
      {!isMobile && (
        <motion.div
          aria-hidden
          // Above the carried card (z-9999, or `GAME_Z.handDrag` under
          // the slim bar), so the drop arrow is never occluded.
          className={`pointer-events-none absolute left-0 top-0 ${slimBar ? "" : "z-[10000]"}`}
          // Pivot the tilt around the arrow's TIP (chevron point, ARROW_TIP_FRAC
          // down the box), not its center. framer-motion manages the transform,
          // so the pivot must be set via originX/originY (a `transformOrigin`
          // style string is ignored). Rotating about the center swings the tip
          // sideways off the gap; pinning the tip keeps it on the gap-center for
          // any fan angle while the body leans with the fan.
          style={{
            ...(slimBar ? { zIndex: GAME_Z.handDrag + 1 } : {}),
            x: arrowX,
            y: arrowY,
            rotate: arrowRotate,
            opacity: arrowOpacity,
            originX: 0.5,
            originY: ARROW_TIP_FRAC,
          }}
        >
          <motion.div
            // It bounces all the time, seen or not, and moves nothing on the board.
            data-ambient-motion=""
            animate={motionEnabled ? { y: [0, 9, 0] } : undefined}
            transition={motionEnabled ? { duration: 0.85, repeat: Infinity, ease: "easeInOut" } : undefined}
          >
            <svg
              width={DROP_ARROW_PX}
              height={DROP_ARROW_PX}
              viewBox="0 0 24 24"
              fill="none"
              strokeWidth={3}
              strokeLinecap="round"
              strokeLinejoin="round"
              className="stroke-ember-bright drop-shadow-[0_0_8px_rgba(251,146,60,0.9)]"
            >
              {/* Downward arrow: stem + chevron head pointing into the slot. */}
              <path d="M12 3 V19 M5 12 l7 8 7-8" />
            </svg>
          </motion.div>
        </motion.div>
      )}
      </div>
      <MobileHeldHandCard
        gesture={mobileHandGesture}
        object={heldCardHidden ? null : heldObject ?? null}
        stormCopyCount={
          mobileHandGesture
            ? prospectiveStormCounts[String(mobileHandGesture.objectId)]
            : undefined
        }
      />
    </>
  );
}


interface HandCardProps {
  objectId: number;
  /** A watched player's hidden card: a card back that takes no pointer. */
  showsBack: boolean;
  cardName: string;
  oracleId?: string;
  faceName?: string;
  ownerPrinting?: CardPrinting | null;
  manaCost: ManaCost;
  backFaceManaCost?: ManaCost;
  unimplementedMechanics?: string[];
  index: number;
  /** Absolute position in the whole fan (wings + hand + companion). With the
   *  slim hand overlapping its seams, every layer's stacking must follow this
   *  shared order or an earlier run would paint over the run it tucks under. */
  fanIndex: number;
  handSize: number;
  insertionSlotMV: MotionValue<number>;
  draggingIndexMV: MotionValue<number>;
  gapPxMV: MotionValue<number>;
  rotation: number;
  arcOffset: number;
  restingY: number;
  hoverY: number;
  fanRaise: number;
  marginLeft: string | number;
  isPlayable: boolean;
  showPlayableGlow: boolean;
  isSelected: boolean;
  slimBar: boolean;
  expanded: boolean;
  isDragging: boolean;
  hasPriority: boolean;
  isMobile: boolean;
  stormCopyCount?: number;
  onDragStart: (id: number) => void;
  onDragStop: () => void;
  /** One release decision for this card, taken from the pointer. */
  onDecideRelease: (
    objectId: number,
    offset: { x: number; y: number },
    point: { x: number; y: number },
  ) => CardRelease;
  /** The card's play submission, with its settlement (null = choice modal). */
  commitPlay: (objectId: number) => Promise<DispatchOutcome | null>;
  /** The hand reorder commit (no settlement: the gesture ends at once). Whether it changed the order. */
  commitReorder: (objectId: number, point: { x: number; y: number }) => boolean;
  /** A board choice overlay owns the board. */
  disabled: boolean;
  onDrag: (objectId: number, info: PanInfo) => void;
  onClick: (objectId: number, e: React.MouseEvent, pointerType?: string) => void;
  onDoubleClick: (objectId: number) => void;
  onMouseEnter: (id: number, stillOver?: () => boolean) => void;
  onTouchRelease: (id: number) => void;
  onMouseLeave: (id: number, relatedTarget: EventTarget | null) => void;
}

/** The same back as in the other players' hands. */
function HandCardBack({ objectId, className }: { objectId: number; className: string }) {
  return (
    <CardBackFallback
      sleeve={useObjectBack(objectId)}
      className={`${className} border border-gray-600 shadow-md`}
      style={{ width: "var(--hand-card-w)", height: "var(--hand-card-h)" }}
    />
  );
}

const HandCard = memo(function HandCard({
  objectId,
  showsBack,
  cardName,
  oracleId,
  faceName,
  ownerPrinting,
  manaCost,
  backFaceManaCost,
  unimplementedMechanics,
  index,
  fanIndex,
  handSize,
  insertionSlotMV,
  draggingIndexMV,
  gapPxMV,
  rotation,
  arcOffset,
  restingY,
  hoverY,
  fanRaise,
  marginLeft,
  isPlayable,
  showPlayableGlow,
  isSelected,
  slimBar,
  expanded,
  isDragging,
  hasPriority,
  isMobile,
  stormCopyCount,
  onDragStart: onDragStartProp,
  onDragStop,
  onDecideRelease,
  commitPlay,
  commitReorder,
  disabled,
  onDrag,
  onClick,
  onDoubleClick,
  onMouseEnter,
  onMouseLeave,
  onTouchRelease,
}: HandCardProps) {
  const setHandZoomSourceId = useUiStore((s) => s.setHandZoomSourceId);
  // The hand zoom grew out of this card and now stands in for it, so the fan
  // hides just this card's face and cost pips (opacity, not visibility: the
  // card keeps its box and hover so the zoom still measures it and the pointer
  // stays on it). The glow, selection ring, ability-choice ring and storm count
  // are not hidden: the zoom does not draw them. While the zoom is open they
  // sit under it, which is fine for a plain hover; opening the chooser closes
  // the zoom (playCard) so its ring shows. Drag start releases the id
  // (onDragStart), so a dragged card is never hidden for the zoom's exit.
  const sessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  const isZoomSource = useUiStore(
    (s) => s.handZoomSourceId === objectId && s.handZoomGeneration === sessionGeneration,
  );
  const isMobileDragged = useUiStore(
    (s) =>
      !showsBack && s.mobileHandGesture?.objectId === objectId && s.mobileHandGesture.phase !== "preview",
  );
  const veil = useHandFlightVeil(objectId);
  const flightHidden = veil.hidden;
  // While a draw is being brought into the hand, the neighbours must open room
  // together: a per-card stagger would keep the last card moving after the
  // draw commits, and the flight waits on the fan settling.
  const drawing = useAnimationStore((s) => s.drawVeils.size > 0);

  // Slide-apart displacement: derive this card's signed x offset from the shared
  // insertion signal. useTransform updates imperatively when the MotionValues
  // change (pointer move) and never re-renders this memoized component; the
  // transformer closure is refreshed on every real re-render, so index stays
  // current after a reorder. A gentle spring keeps cards from oscillating;
  // with animations off, bind the raw target so the gap snaps open/closed.
  const foilDragX = useMotionValue(0);
  const foilDragY = useMotionValue(0);
  const displaceTarget = useTransform(
    [insertionSlotMV, draggingIndexMV, gapPxMV],
    ([slot, draggingIndex, gapPx]: number[]) =>
      computeFlankDisplacement(index, slot, draggingIndex, gapPx),
  );
  const displaceSpring = useMotionValue(0);
  const displaceY = useMotionValue(0);
  useMotionValueEvent(displaceTarget, "change", (gap) => { animate(displaceSpring, gap, HAND_GAP_SPRING); });

  // Inner-edge highlights: when this card flanks the active slot, light up the
  // edge facing the gap. The card to the LEFT of the gap lights its RIGHT edge;
  // the card to the RIGHT lights its LEFT edge. Driven by the same shared signal
  // via useTransform, so toggling the glow never re-renders this memoized card.
  const rightEdgeOpacity = useTransform(
    [insertionSlotMV, draggingIndexMV],
    ([slot, draggingIndex]: number[]) =>
      slot >= 0 && draggingIndex >= 0
        && flankingHandIndices(slot, draggingIndex, handSize).left === index
        ? 1
        : 0,
  );
  const leftEdgeOpacity = useTransform(
    [insertionSlotMV, draggingIndexMV],
    ([slot, draggingIndex]: number[]) =>
      slot >= 0 && draggingIndex >= 0
        && flankingHandIndices(slot, draggingIndex, handSize).right === index
        ? 1
        : 0,
  );

  // Effective spell cost from the engine (reflects cost reductions and
  // free-cast permissions such as Omniscience); falls back to the printed cost.
  const effectiveCost = useGameStore((s) => s.spellCosts[String(objectId)]);
  const { displayCost, isReduced } = spellCostDisplay(effectiveCost, manaCost);
  const backFace = useBackFaceSpellCost(objectId, backFaceManaCost);


  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  const beginTouchHold = useUiStore((s) => s.beginTouchHold);
  const endTouchHold = useUiStore((s) => s.endTouchHold);
  // Touch tablets at the slim-bar breakpoint use this generic long press (the
  // sub-1024 scrub hook is not mounted). A finger or pen hold shows the same
  // centred view as that hook and closes when it lifts; a mouse hold keeps
  // today's sticky preview untouched.
  const phonePress = useRef<number | null>(null);
  const phoneRelease = useRef<number | null>(null);
  const { handlers: longPressHandlers, firedRef: longPressFired, firedPointer, consumeClick: consumeHoldClick, cancel: cancelLongPress } = useLongPress(
    (pointerType) => {
      // A deliberate request: it waits out a refusal instead of being dropped.
      inspectObjectSticky(objectId, undefined, "cursor", undefined, "playerHand", hoverOwner(objectId), pointerType);
      // After the request, so the hold's mark covers it.
      if (pointerType !== "mouse") beginTouchHold(objectId);
    },
    {
      onRelease: (pointerType) => {
        if (pointerType !== "mouse") onTouchRelease(objectId);
      },
    },
  );
  // A hold this card owns cannot outlive it: a cast, a hide-filter or a
  // breakpoint change unmounts the card while the finger is still down, and the
  // centred view would stay up with no owner left to clear it. A `slimBar` or `isMobile` flip
  // re-targets the layer's hold surface, so the hold ends then too rather than
  // waiting for a gesture the old surface no longer receives.
  useEffect(() => () => {
    cancelLongPress();
    useUiStore.getState().endTouchHold(objectId);
  }, [objectId, slimBar, isMobile, cancelLongPress]);

  const finishPhonePress = (event: React.PointerEvent) => {
    phoneRelease.current = event.pointerId;
    if (event.pointerId !== phonePress.current) return;
    phonePress.current = null;
    if (event.pointerId === firedPointer.current) longPressFired.current = false;
  };
  // The open chooser's ring replaces the playable glow and selection ring: all
  // three are cyan, and the ring is the one that says "this card is asking".
  const choosing = useAbilityChoiceRing(objectId);
  const playableGlow = !choosing && showPlayableGlow && hasPriority && isPlayable;
  const selectedRing = isSelected && !choosing;
  const glowClass = slimBar
    ? playableGlow || selectedRing ? "hand-fan-glow" : ""
    : `${playableGlow ? "shadow-[0_0_16px_4px_rgba(34,211,238,0.6)] ring-2 ring-cyan-400" : ""} ${selectedRing ? "ring-2 ring-cyan-400" : ""}`;
  const radiusClass = slimBar ? "hand-fan-radius" : "rounded-lg";

  // Over the slim bar the hand lies between the board and the bar, so a pointer
  // on its way there crosses the cards: one lifts and previews only when the
  // pointer slows or stops on it. The lift moves the face out from under a
  // still pointer, so the hold patch keeps the pointer on this card from the
  // moment the lift starts.
  const [holdLayer, setHoldLayer] = useState<HTMLElement | null>(null);
  const [holdPatch, setHoldPatch] = useState<CSSProperties | null>(null);
  const hover = useRestingHover((element, point) => {
    if (!slimBar) return;
    setHoldPatch(handHoldPatchGeometry(element, point, gesture.scope.current) ?? null);
    onMouseEnter(objectId, () => element.isConnected && hover.pointing.current && !hover.holding.current);
  }, slimBar ? { release: (target) => { setHoldPatch(null); onMouseLeave(objectId, target); }, back: () => onMouseEnter(objectId) } : undefined);
  const resting = slimBar && hover.resting;
  const lifted = useLiftAfterFrame(resting);
  // One Y for the resting pose, the selection's rise and the hover lift: the
  // resting animation and the gesture's spring home both read it, so a refused
  // or returned card lands exactly where it lifted.
  const cardY = slimHandCardY(
    fanRaise,
    restingY,
    arcOffset,
    lifted ? "lifted" : isSelected && slimBar ? "selected" : "resting",
  );

  // One gesture, owned here: the release decision comes from the pointer, the
  // click that follows a moved drag is swallowed, and a refused or superseded
  // cast springs home. The fan's own sample work (drop arrow / slot) is the
  // `onSample` callback.
  // A card with no engine offer hops on click or tap and shakes home when
  // flicked past the play line. Same engine fact as the playable glow.
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const nudgeRef = useRef<HTMLDivElement>(null);
  const refanDelay = drawing || (slimBar && hover.visited.current) ? 0 : index * 0.03;
  const restTilt = useHeldTilt(slimHandCardRotation(rotation, slimBar && (lifted || isSelected)), isDragging);
  const tiltMotion = slimBar && hover.visited.current ? SLIM_HAND_SPRING : CARD_CARRY_REFAN_DURATION_S;
  const carry = useCardCarry(restTilt, refanDelay, flightHidden ? 0 : tiltMotion);
  const displaceX = carry.enabled ? displaceSpring : displaceTarget;
  useEffect(() => {
    if (!isDragging || !carry.enabled) {
      foilDragX.set(0);
      foilDragY.set(0);
    }
  }, [isDragging, carry.enabled, foilDragX, foilDragY]);
  const gesture = useCardGesture<HTMLDivElement>({
    objectId,
    source: "hand",
    carry,
    // On mobile the hand surface (drawer / scrub) owns every touch.
    draggable: !isMobile,
    disabled,
    playable: isPlayable,
    // The return lands on the card's own raised resting spot: the expanded slim
    // hand lifts each card by `fanRaise`, so the spring home must too.
    restY: () => cardY,
    decide: ({ offset, point }) => onDecideRelease(objectId, offset, point),
    commitPlay: () => commitPlay(objectId),
    commitReorder: (point) => commitReorder(objectId, point),
    onLift: () => {
      // This card's touch hold ends its centred view at once when it turns into
      // a drag; another card's hold and a newer inspection are left alone.
      // Its own long press may still be waiting: a drag under way is not a hold.
      hover.cancelRest();
      setHoldPatch(null);
      cancelLongPress();
      endTouchHold(objectId);
      onMouseLeave(objectId, null);
      // A lifted card is never hidden for the hand zoom's exit.
      setHandZoomSourceId(null);
      onDragStartProp(objectId);
    },
    onRelease: () => {
      foilDragX.set(0);
      foilDragY.set(0);
      onDragStop();
    },
    onCancel: () => {
      foilDragX.set(0);
      foilDragY.set(0);
      onDragStop();
    },
    onSample: (info) => {
      if (carry.enabled && ownerPrinting) {
        foilDragX.set(Math.max(-5, Math.min(5, info.offset.x / 24)));
        foilDragY.set(Math.max(-5, Math.min(5, info.offset.y / 24)));
      }
      onDrag(objectId, info);
    },
  });
  // The hand zoom hides this card's face while it owns it, so a rose edge here would be a
  // hollow frame around nothing; the zoom itself stays up as the cue.
  const roseEdge = gesture.refusing || (!isPlayable && !isZoomSource && (gesture.armed || refusalRose));

  // `rotation`, `arcOffset` and `marginLeft` come from the parent's whole-row
  // `fanGeometry` (sized by hand + wing count) so the hand stays continuous with
  // any castable wings. `index`/`handSize` remain purely for the reorder system.

  const instantHover = !isMobile && !slimBar;
  const click = useClickPointerType(gesture.surface.onPointerDownCapture, veil.interrupt);
  const layer = useFanCardLayer(gesture, {
    position: fanIndex, slimBar, expanded, active: isSelected || resting, instantHover,
  });
  const zIndex = layer.zIndex;
  // Preserve the captured card node, but retire hover work belonging
  // to the old surface before the new layout can paint.
  const animationY = useFanAnimationY(cardY, gesture);
  const cancelRest = hover.cancelRest;
  // Calls off an enter that waits for a reordered card to land.
  const waitingEnter = useRef<(() => void) | null>(null);
  useLayoutEffect(() => () => {
    cancelRest();
    waitingEnter.current?.();
    setHoldPatch(null);
    // A pending hover belongs to the old surface. An inspection already
    // open can stay visible as the desktop switches to its compact view.
    const ui = useUiStore.getState();
    if (ui.inspectedObjectId == null) ui.closePreviewOf(fanHoverOwner(objectId));
  }, [cancelRest, objectId, slimBar, isMobile, disabled]);
  useLayoutEffect(() => () => {
    useUiStore.getState().closePreviewOf(fanHoverOwner(objectId));
  }, [objectId, isMobile, disabled]);
  useLayoutEffect(() => {
    setHoldLayer(slimBar ? gesture.scope.current?.parentElement ?? null : null);
  }, [slimBar, gesture.scope]);
  // Upright while the pointer, the selection or a drag holds it.
  const upright = slimBar && (lifted || isSelected || isDragging);
  const cardTransition = slimBar
    ? {
        ...slimHandCardTransition(upright, hover.visited.current, !carry.enabled, carry.speed),
        // The deal-in stagger must not hold back a card the pointer has visited
        // or a neighbour opening room for a draw in flight.
        delay: drawing || hover.visited.current || !carry.enabled ? 0 : index * 0.03 * carry.speed,
      }
    : { delay: refanDelay * carry.speed, duration: CARD_CARRY_REFAN_DURATION_S * carry.speed, layout: { duration: 0.15 * carry.speed, delay: 0 } };

  // Chromium's touch adjustment hands a tap to the nearest element with a local click
  // listener. React puts a local `onclick` on an element given `onClick`, so a card
  // carrying it can steal a tap from a rail control whose edge is inside the adjustment
  // window (client/e2e/handTaps.spec.ts "a rail control that covers a hand card keeps
  // its own tap"). On mobile the card passes no `onClick`; the hold-click consumption
  // rides `onClickCapture`, which React keeps delegated at the root.
  const handleCardClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const pointerType = click.takePointerType(e);
    if (consumeHoldClick(e, null)) {
      e.stopPropagation();
      return;
    }
    e.stopPropagation();
    if (!isPlayable) nudge(nudgeRef.current);
    onClick(objectId, e, pointerType);
  };
  const handleMobileClickCapture = (e: React.MouseEvent<HTMLDivElement>) => {
    // Keep the gesture's own guarded-click suppression, then consume a hold's click.
    gesture.surface.onClickCapture(e);
    if (consumeHoldClick(e, phoneRelease.current)) e.stopPropagation();
  };

  return (
    <HandFanCardLayer
      slimBar={slimBar}
      active={resting || isSelected || isDragging}
      zIndex={zIndex}
      surfaceHandlers={slimBar ? {
        ...hover.handlers,
        onPointerLeave: (event) => {
          hover.handlers.onPointerLeave(event);
          if (!hover.holding.current && !hover.pointing.current) setHoldPatch(null);
        },
        onMouseEnter: isMobile ? undefined : () => {
          if (!hover.touched.current && (!slimBar || !hover.pointing.current)) onMouseEnter(objectId);
        },
        onMouseLeave: isMobile ? undefined : (event) => { if (!hover.holding.current) onMouseLeave(objectId, event.relatedTarget); },
      } : undefined}
    >
    <motion.div
      ref={gesture.scope}
      // On mobile the card takes taps only to pass them to the hand surface (which
      // opens the drawer or scrubs): no hover, drag, click or press of its own.
      data-card-hover={isMobile ? undefined : true}
      data-hand-card
      data-carry-slot={carry.enabled || undefined}
      data-hand-rotation={rotation}
      data-object-id={objectId}
      data-card-back={showsBack || undefined}
      layout={carry.enabled}
      initial={carry.enabled && !flightHidden ? { opacity: 0, y: restingY + 10 } : false}
      animate={{
        opacity: 1,
        y: animationY,
        scale: lifted ? 1.08 : 1,
        rotate: carry.enabled ? 0 : slimHandCardRotation(rotation, upright),
      }}
      exit={slimHandCardExit(carry.enabled, carry.speed)}
      whileHover={instantHover ? { y: hoverY + arcOffset, scale: 1.08 } : undefined}
      whileDrag={{ scale: 1 }}
      {...layer.hoverHandlers}
      transition={carry.enabled ? cardTransition : { duration: 0 }}
      {...gesture.surface}
      {...click.handlers}
      // Mobile must not pass `onClick` (React would add a local click listener that
      // Chromium touch adjustment prefers over a nearby control); it only needs the
      // capture handler, which React keeps delegated at the root.
      {...(isMobile
        ? { onClickCapture: handleMobileClickCapture }
        : { onClick: handleCardClick })}
      dragListener={slimBar ? false : undefined}
      onDoubleClick={isMobile ? undefined : (e) => {
        e.stopPropagation();
        onDoubleClick(objectId);
      }}
      onMouseEnter={isMobile || slimBar ? undefined : (event) => {
        const card = event.currentTarget;
        const enter = () => {
          if (!hover.touched.current) onMouseEnter(objectId, () => card.isConnected);
        };
        waitingEnter.current?.();
        waitingEnter.current = afterReorderFlight(() => { if (card.matches(":hover")) enter(); });
        if (!waitingEnter.current) enter();
      }}
      onMouseLeave={isMobile || slimBar ? undefined : (event) => onMouseLeave(objectId, event.relatedTarget)}
      data-hand-held-source={isMobileDragged || undefined}
      aria-hidden={isMobileDragged || undefined}
      // Keep concealment independent of Motion's layout projection and opacity
      // animation. Only the cancel return leaves the real box hit-testable.
      className={`relative leading-[0] select-none${slimBar ? " [&:not([data-carry-slot])]:[pointer-events:var(--tap-through-events,auto)]" : ""} ${
        isMobileDragged ? "w-0 overflow-hidden opacity-0" : ""
      } ${
        isMobile ? "" : "cursor-pointer"
      }${veil.invisible ? " invisible" : veil.interrupt ? " opacity-0!" : ""}`}
      style={{
        marginLeft: isMobileDragged ? 0 : marginLeft,
        zIndex: slimBar ? undefined : zIndex,
        visibility: veil.invisible ? "hidden" : undefined,
        // On a phone a tap still passes through the card to open the drawer.
        // The variable is for the face inside: index.css gives it the pointer back while cards carry.
        ...(showsBack && !isMobile ? { pointerEvents: "none" as const, "--tap-through-events": "none" } : {}),
      }}
      {...(isMobile ? {
        // A tablet hold can outlive the layout switch. Only its own click
        // is suppressed. A new phone tap belongs to the drawer.
        onPointerDown: (event: React.PointerEvent) => {
          if (event.isPrimary) phonePress.current = event.pointerId;
        },
        onPointerUp: finishPhonePress,
        onPointerCancel: finishPhonePress,
      } : {
        ...longPressHandlers,
        // In the slim hand the layer is the hover surface, so the patch (a DOM
        // child of the layer) keeps the pointer inside it. The card only keeps
        // the long press, whose leave must not cancel when the pointer steps
        // onto that patch.
        ...(slimBar ? {
          onPointerLeave: (event: React.PointerEvent<HTMLDivElement>) => {
            const next = event.relatedTarget;
            if (next instanceof Node && gesture.scope.current?.parentElement?.contains(next)) return;
            longPressHandlers.onPointerLeave(event);
          },
        } : {
          onPointerEnter: hover.handlers.onPointerEnter,
          onPointerMove: (event: React.PointerEvent<HTMLDivElement>) => {
            longPressHandlers.onPointerMove(event);
            // A mouse back after a finger: its mouseenter came first and was taken for the finger's.
            if (hover.touched.current && event.pointerType !== "touch") {
              const card = event.currentTarget;
              onMouseEnter(objectId, () => card.isConnected);
            }
            hover.handlers.onPointerMove(event);
          },
          onPointerLeave: (event: React.PointerEvent<HTMLDivElement>) => {
            longPressHandlers.onPointerLeave(event);
            hover.handlers.onPointerLeave(event);
          },
        }),
        onPointerDown: (event: React.PointerEvent<HTMLDivElement>) => {
          longPressHandlers.onPointerDown(event);
          hover.handlers.onPointerDown(event);
          // A click selects the card, which lifts it from under the pointer before the
          // pointer has rested. Hold that spot now, measured while the card is still
          // where it was pressed, so a second click lands on the same card. An existing
          // patch is already under the pointer.
          if (slimBar && holdPatch == null && event.pointerType !== "touch" && event.button === 0) {
            const layer = event.currentTarget.parentElement;
            const point = { x: event.clientX, y: event.clientY };
            if (layer) setHoldPatch(handHoldPatchGeometry(layer, point, event.currentTarget) ?? null);
          }
          // The slim layer's hold patch is a portal, so Framer's native
          // pointerdown listener on the card never sees a press that starts on
          // it while React's does. Starting the hook's own pan from here routes
          // the patch and the card through the one gesture.
          if (slimBar && gesture.surface.drag) gesture.surface.dragControls.start(event);
        },
      })}
    >
      <CardCarrySurface carry={carry}>
      <motion.div
        ref={nudgeRef}
        // The refusal edge and the selection/play affordance can coexist: a
        // click on an unplayable card both shakes it (rose) and selects it.
        data-draw-hand-card={objectId}
        className={`relative ${radiusClass} ${glowClass} ${!slimBar && isSelected && !choosing && !gesture.refusing ? "ring-2 ring-cyan-400" : ""} ${roseEdge ? UNPLAYABLE_ROSE_EDGE : ""}`}
        style={{ x: displaceX, y: displaceY, boxShadow: roseEdge ? (gesture.refusing ? gesture.roseShadow : roseShadow) : "" }}
      >
        <AbilityChoiceRing objectId={objectId} radiusClass={radiusClass} />
        <div data-hand-card-face className={isZoomSource ? "opacity-0" : undefined}>
        {showsBack ? <HandCardBack objectId={objectId} className={radiusClass} /> : <>
        <CardImage
          cardName={cardName}
          size="normal"
          oracleId={oracleId}
          faceName={faceName}
          ownerPrinting={ownerPrinting}
          foilObjectId={objectId}
          foilHidden={flightHidden || isMobileDragged}
          foilTilt={isDragging && carry.enabled ? { x: foilDragX, y: foilDragY } : undefined}
          className={`!w-[var(--hand-card-w)] !h-[var(--hand-card-h)] ${slimBar ? radiusClass : ""}`}
        />
        {/* The cost pips are part of the face: the zoom redraws the cost, so a
            pip left behind would ghost through it. @container overlay sized to
            the card (absolute inset-0 takes width from the card wrapper, so
            container-type can't collapse it); lets the pips scale in cqi with
            --hand-card-w instead of a fixed px size. */}
        <div className="pointer-events-none absolute inset-0 @container">
          <ManaCostPips cost={displayCost} isReduced={isReduced} backFace={backFace} size="fluid" />
        </div>
        </>}
        </div>
        {/* Outside the face: the warning stays when the face is handed to the zoom. */}
        {!showsBack && <UnimplementedMechanicsBadge mechanics={unimplementedMechanics} variant="overlay" />}
        {/* The storm count stays visible: the zoom does not draw it. */}
        {!showsBack && stormCopyCount !== undefined && (
          <StormCopyBadge count={stormCopyCount} variant="fan" />
        )}
        {/* Inner-edge drop highlights. Always rendered, normally invisible; their
            opacity is driven by MotionValues so the glow toggles without a
            re-render. They sit inside the displaced + rotated card, so they track
            the slid-apart edge and the fan tilt. */}
        <motion.div
          aria-hidden
          className="pointer-events-none absolute inset-y-0 left-0 w-[3px] rounded-full bg-ember-bright shadow-[0_0_10px_3px_rgba(251,146,60,0.85)]"
          style={{ opacity: leftEdgeOpacity }}
        />
        <motion.div
          aria-hidden
          className="pointer-events-none absolute inset-y-0 right-0 w-[3px] rounded-full bg-ember-bright shadow-[0_0_10px_3px_rgba(251,146,60,0.85)]"
          style={{ opacity: rightEdgeOpacity }}
        />
      </motion.div>
      </CardCarrySurface>
      {holdLayer != null && slimBar && holdPatch != null && createPortal(
        <span aria-hidden data-card-hover data-hand-hold-patch="" className="absolute" style={holdPatch} />,
        holdLayer,
      )}
    </motion.div>
    </HandFanCardLayer>
  );
});

interface ZoneFanCardProps {
  objectId: number;
  /** The zone whose wing shows the card, so an anchor can tell a graveyard
   *  card from an exiled one. */
  zone: Zone;
  cardName: string;
  ownerPrinting?: CardPrinting | null;
  ownerPrintedRef?: PrintedRef | null;
  manaCost: ManaCost;
  backFaceManaCost?: ManaCost;
  unimplementedMechanics?: string[];
  rotation: number;
  arcOffset: number;
  restingY: number;
  hoverY: number;
  fanRaise: number;
  marginLeft: string | number;
  zIndex: number;
  theme: ZoneTheme;
  hasPriority: boolean;
  isSelected: boolean;
  isMobile: boolean;
  slimBar: boolean;
  expanded: boolean;
  /** The card's play submission, with its settlement. */
  commitPlay: (objectId: number) => Promise<DispatchOutcome | null>;
  /** A board choice overlay owns the board. */
  disabled: boolean;
  onDragStart: (objectId: number) => void;
  onDragStop: () => void;
  onClick: (objectId: number, e: React.MouseEvent, pointerType?: string) => void;
  onDoubleClick: (objectId: number) => void;
  onMouseEnter: (id: number, stillOver?: () => boolean) => void;
  onTouchRelease: (id: number) => void;
  onMouseLeave: (id: number, relatedTarget: EventTarget | null) => void;
}

// A castable graveyard/exile card sitting in the hand fan's wing. It mirrors
// HandCard's resting animation (arc + tilt + hover lift) for visual continuity
// but is deliberately NOT part of the reorder system: no `data-hand-card`, no
// insertion-slot wiring, no displacement spring. Its sole drag gesture is
// flick-up-to-cast (CR-agnostic UI gating, the shared `WING_PLAY_THRESHOLD_PX`
// as the commander zone uses its own upward rule). Per-source drag policy
// lives here — a zone card can be flung up to cast but can never be dropped
// into the middle of the hand.
const ZoneFanCard = memo(function ZoneFanCard({
  objectId,
  zone,
  cardName,
  ownerPrinting,
  ownerPrintedRef,
  manaCost,
  backFaceManaCost,
  unimplementedMechanics,
  rotation,
  arcOffset,
  restingY,
  hoverY,
  fanRaise,
  marginLeft,
  zIndex,
  theme,
  hasPriority,
  isSelected,
  isMobile,
  slimBar,
  expanded,
  commitPlay,
  disabled,
  onDragStart,
  onDragStop,
  onClick,
  onDoubleClick,
  onMouseEnter,
  onMouseLeave,
  onTouchRelease,
}: ZoneFanCardProps) {
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  const beginTouchHold = useUiStore((s) => s.beginTouchHold);
  const endTouchHold = useUiStore((s) => s.endTouchHold);
  // A touch hold on a castable exile/graveyard wing gets the same centred view
  // and lift-to-close as a hand card (the wing's own drag gesture is untouched).
  const { handlers: longPressHandlers, consumeClick: consumeHoldClick, cancel: cancelLongPress } = useLongPress(
    (pointerType) => {
      // A deliberate request: it waits out a refusal instead of being dropped.
      inspectObjectSticky(objectId, undefined, "cursor", undefined, "playerHand", hoverOwner(objectId), pointerType);
      // After the request, so the hold's mark covers it.
      if (pointerType !== "mouse") beginTouchHold(objectId);
    },
    {
      onRelease: (pointerType) => {
        if (pointerType !== "mouse") onTouchRelease(objectId);
      },
    },
  );
  // A hold this card owns cannot outlive it: a cast, a hide-filter or a
  // breakpoint change unmounts the card while the finger is still down, and the
  // centred view would stay up with no owner left to clear it. A `slimBar` or `isMobile` flip
  // re-targets the layer's hold surface, so the hold ends then too rather than
  // waiting for a gesture the old surface no longer receives.
  useEffect(() => () => {
    cancelLongPress();
    useUiStore.getState().endTouchHold(objectId);
  }, [objectId, slimBar, isMobile, cancelLongPress]);
  const flightHidden = useFlightVeil(objectId, zone);
  const choosing = useAbilityChoiceRing(objectId);
  const [dragging, setWingDragging] = useState(false);
  const reduceMotion = useReducedMotion();
  const radiusClass = slimBar ? "hand-fan-radius" : "rounded-lg";

  const effectiveCost = useGameStore((s) => s.spellCosts[String(objectId)]);
  const { displayCost, isReduced } = spellCostDisplay(effectiveCost, manaCost);
  const backFace = useBackFaceSpellCost(objectId, backFaceManaCost);
  // Over the slim bar the hand lies between the board and the bar, so a pointer
  // on its way there crosses the cards: one lifts and previews only when the
  // pointer slows or stops on it. The lift moves the face out from under a
  // still pointer, so the hold patch below keeps the pointer on this card from
  // the moment the lift starts.
  const [holdLayer, setHoldLayer] = useState<HTMLElement | null>(null);
  const [holdPatch, setHoldPatch] = useState<CSSProperties | null>(null);
  const hover = useRestingHover((element, point) => {
    if (!slimBar) return;
    setHoldPatch(handHoldPatchGeometry(element, point, gesture.scope.current) ?? null);
    onMouseEnter(objectId, () => element.isConnected && hover.pointing.current && !hover.holding.current);
  }, slimBar ? { release: (target) => { setHoldPatch(null); onMouseLeave(objectId, target); }, back: () => onMouseEnter(objectId) } : undefined);
  const resting = slimBar && hover.resting;
  const lifted = useLiftAfterFrame(resting);
  // One Y for the resting pose, the selection's rise and the hover lift: the
  // resting animation and the gesture's spring home both read it, so a refused
  // or returned wing card lands exactly where it lifted.
  const cardY = slimHandCardY(
    fanRaise,
    restingY,
    arcOffset,
    lifted ? "lifted" : isSelected && slimBar ? "selected" : "resting",
  );
  const active = resting || isSelected || dragging;
  const upright = slimBar && active;

  // No reorder branch: a wing card can only be flung up to cast, and a short or
  // sideways drag springs home sending nothing.
  const { rose: refusalRose, nudge, roseShadow } = useUnplayableNudge();
  const nudgeRef = useRef<HTMLDivElement>(null);
  const restTilt = useHeldTilt(slimHandCardRotation(rotation, slimBar && (lifted || isSelected)), dragging);
  const carry = useCardCarry(
    restTilt, 0, slimBar && hover.visited.current ? SLIM_HAND_SPRING : undefined,
  );
  const cardTransition = slimBar
    ? slimHandCardTransition(upright, hover.visited.current, reduceMotion, carry.speed)
    : { duration: 0.25 * carry.speed, layout: { duration: 0.15 * carry.speed, delay: 0 } };
  const gesture = useCardGesture<HTMLDivElement>({
    objectId,
    source: "wing",
    carry,
    draggable: true,
    disabled,
    playable: hasPriority,
    // The return lands on the card's own raised resting spot: the expanded slim
    // hand lifts each card by `fanRaise`, so the spring home must too.
    restY: () => cardY,
    decide: ({ offset }) => decideCardRelease({
      source: "wing",
      offset,
      insideHand: false,
      reorderAllowed: false,
      eligible: hasPriority,
      disabled,
    }),
    commitPlay: () => commitPlay(objectId),
    onLift: () => {
      if (slimBar) setWingDragging(true);
      // This card's touch hold ends its centred view at once when it turns into
      // a flick-to-cast; the deferred inspectObject(null) below can be swallowed
      // by the pointer still resting on the card. Another card's hold stays.
      // Its own long press may still be waiting: a drag under way is not a hold.
      hover.cancelRest();
      setHoldPatch(null);
      cancelLongPress();
      endTouchHold(objectId);
      onMouseLeave(objectId, null);
      onDragStart(objectId);
    },
    onRelease: () => {
      if (slimBar) setWingDragging(false);
      onDragStop();
    },
    onCancel: () => {
      if (slimBar) setWingDragging(false);
      onDragStop();
    },
  });
  const roseEdge = gesture.refusing || (!hasPriority && (gesture.armed || refusalRose));
  // Preserve the captured card node, but retire hover work belonging
  // to the old surface before the new layout can paint.
  const animationY = useFanAnimationY(cardY, gesture);
  const cancelRest = hover.cancelRest;
  // Calls off an enter that waits for a reordered card to land.
  const waitingEnter = useRef<(() => void) | null>(null);
  useLayoutEffect(() => () => {
    cancelRest();
    waitingEnter.current?.();
    setHoldPatch(null);
    // A pending hover belongs to the old surface. An inspection already
    // open can stay visible as the desktop switches to its compact view.
    const ui = useUiStore.getState();
    if (ui.inspectedObjectId == null) ui.closePreviewOf(fanHoverOwner(objectId));
  }, [cancelRest, objectId, slimBar, isMobile, disabled]);
  useLayoutEffect(() => () => {
    useUiStore.getState().closePreviewOf(fanHoverOwner(objectId));
  }, [objectId, isMobile, disabled]);
  useLayoutEffect(() => {
    setHoldLayer(slimBar ? gesture.scope.current?.parentElement ?? null : null);
  }, [slimBar, gesture.scope]);
  const click = useClickPointerType(gesture.surface.onPointerDownCapture);
  const layer = useFanCardLayer(gesture, {
    position: zIndex, slimBar, expanded, active: isSelected || resting, instantHover: !slimBar,
  });

  return (
    <HandFanCardLayer
      slimBar={slimBar}
      active={active}
      zIndex={layer.zIndex}
      surfaceHandlers={slimBar ? {
        ...hover.handlers,
        onPointerLeave: (event) => {
          hover.handlers.onPointerLeave(event);
          if (!hover.holding.current && !hover.pointing.current) setHoldPatch(null);
        },
        onMouseEnter: isMobile ? undefined : () => {
          if (!hover.touched.current && (!slimBar || !hover.pointing.current)) onMouseEnter(objectId);
        },
        onMouseLeave: isMobile ? undefined : (event) => { if (!hover.holding.current) onMouseLeave(objectId, event.relatedTarget); },
      } : undefined}
    >
    <motion.div
      ref={gesture.scope}
      data-zone-fan-card={zone}
      data-object-id={objectId}
      // Marks the card as inspectable, which is what usePreviewDismiss's 300ms
      // `[data-card-hover]:hover` poll (and uiStore's 50ms deferred clear) test
      // for. Without it the poll saw nothing hovered and tore the preview down
      // ~600ms after it appeared, so a flashback/escape/encore card could only
      // be read for an instant — the preview now lasts as long as the hover,
      // exactly like a hand card. It does NOT make the card reorderable: the
      // reorder sweeps select `[data-hand-card]`.
      data-card-hover
      data-carry-slot={carry.enabled || undefined}
      layout={carry.enabled}
      initial={carry.enabled && !flightHidden ? { opacity: 0, y: restingY + 10 } : false}
      animate={{
        opacity: 1,
        y: animationY,
        scale: lifted ? 1.08 : 1,
        rotate: carry.enabled ? 0 : slimHandCardRotation(rotation, upright),
      }}
      exit={slimHandCardExit(carry.enabled, carry.speed)}
      whileHover={slimBar ? undefined : { y: hoverY + arcOffset, scale: 1.08 }}
      whileDrag={{ scale: 1 }}
      {...layer.hoverHandlers}
      transition={carry.enabled ? cardTransition : { duration: 0 }}
      {...gesture.surface}
      {...click.handlers}
      dragListener={slimBar ? false : undefined}
      onClick={(e) => {
        e.stopPropagation();
        const pointerType = click.takePointerType(e);
        if (consumeHoldClick(e)) return;
        if (!hasPriority) nudge(nudgeRef.current);
        onClick(objectId, e, pointerType);
      }}
      onDoubleClick={(e) => {
        e.stopPropagation();
        onDoubleClick(objectId);
      }}
      onMouseEnter={slimBar ? undefined : (event) => {
        const card = event.currentTarget;
        const enter = () => {
          if (!hover.touched.current) onMouseEnter(objectId, () => card.isConnected);
        };
        waitingEnter.current?.();
        waitingEnter.current = afterReorderFlight(() => { if (card.matches(":hover")) enter(); });
        if (!waitingEnter.current) enter();
      }}
      onMouseLeave={slimBar ? undefined : (event) => onMouseLeave(objectId, event.relatedTarget)}
      // The class keeps the veil: a layout projection resets an inline
      // visibility while the fan re-lays out around an exiting card.
      className={`relative cursor-grab active:cursor-grabbing leading-[0] select-none${slimBar ? " [&:not([data-carry-slot])]:[pointer-events:var(--tap-through-events,auto)]" : ""}${flightHidden ? " invisible" : ""}`}
      style={{ marginLeft, zIndex: slimBar ? undefined : layer.zIndex, visibility: flightHidden ? "hidden" : undefined }}
      {...longPressHandlers}
      onPointerDown={(event) => {
        longPressHandlers.onPointerDown(event);
        hover.handlers.onPointerDown(event);
        // A click selects the card, which lifts it from under the pointer before the
        // pointer has rested. Hold that spot now, measured while the card is still
        // where it was pressed, so a second click lands on the same card. An existing
        // patch is already under the pointer.
        if (slimBar && holdPatch == null && event.pointerType !== "touch" && event.button === 0) {
          const layer = event.currentTarget.parentElement;
          const point = { x: event.clientX, y: event.clientY };
          if (layer) setHoldPatch(handHoldPatchGeometry(layer, point, event.currentTarget) ?? null);
        }
        // The slim layer's hold patch is a portal: Framer's native pointerdown
        // listener on the card never sees a press that starts on it, but
        // React's does. Starting the hook's own pan from here routes the patch
        // and the card through the one gesture.
        if (slimBar && gesture.surface.drag) gesture.surface.dragControls.start(event);
      }}
      {...(slimBar ? {
        // The layer is the hover surface, so stepping onto the hold patch is
        // still inside this card; only leaving the layer cancels the press.
        onPointerLeave: (event) => {
          const next = event.relatedTarget;
          if (next instanceof Node && gesture.scope.current?.parentElement?.contains(next)) return;
          longPressHandlers.onPointerLeave(event);
        },
      } : {
        onPointerEnter: hover.handlers.onPointerEnter,
        onPointerMove: (event) => {
          longPressHandlers.onPointerMove(event);
          // Wings still take a real mouse hover on a narrow tablet.
          if (hover.touched.current && event.pointerType !== "touch") {
            const card = event.currentTarget;
            onMouseEnter(objectId, () => card.isConnected);
          }
          hover.handlers.onPointerMove(event);
        },
        onPointerLeave: (event) => {
          longPressHandlers.onPointerLeave(event);
          hover.handlers.onPointerLeave(event);
        },
      })}
    >
      <CardCarrySurface carry={carry}>
      <motion.div
        ref={nudgeRef}
        className={`relative overflow-hidden ${radiusClass} ${
          isSelected && slimBar && !choosing ? "hand-fan-glow" : ""
        } ${
          !slimBar && isSelected && !gesture.refusing ? "ring-2 ring-cyan-400" : ""
        } ${roseEdge ? UNPLAYABLE_ROSE_EDGE : ""}`}
        style={{ boxShadow: roseEdge ? (gesture.refusing ? gesture.roseShadow : roseShadow) : "" }}
      >
        <CardImage
          cardName={cardName}
          ownerPrinting={ownerPrinting}
          foilObjectId={objectId}
          foilHidden={flightHidden}
          ownerPrintedRef={ownerPrintedRef}
          size="normal"
          unimplementedMechanics={unimplementedMechanics}
          className={`!w-[var(--hand-card-w)] !h-[var(--hand-card-h)] ${slimBar ? radiusClass : ""}`}
        />
        {/* Per-zone translucent wash marking "castable from elsewhere". It draws
            the zone's border over the face, so the card keeps a hand card's
            width, which is what the row's width budget counts. */}
        <div className={`pointer-events-none absolute inset-0 ${radiusClass} border transition-colors ${theme.cardBorder} ${theme.overlayCard}`} />
      </motion.div>
      {/* Per-zone castable glow ring (sibling of the clipped image so it isn't cropped). */}
      <div className={`pointer-events-none absolute inset-0 ${radiusClass} ${choosing || gesture.refusing || (slimBar && isSelected) ? "" : theme.ring}`} />
      <AbilityChoiceRing objectId={objectId} radiusClass={radiusClass} />
      {/* @container overlay sized to the card so the pips scale in cqi with
          --hand-card-w (see the hand-card render above). */}
      <div className="pointer-events-none absolute inset-0 @container">
        <ManaCostPips cost={displayCost} isReduced={isReduced} backFace={backFace} size="fluid" />
      </div>
      </CardCarrySurface>
      {holdLayer != null && slimBar && holdPatch != null && createPortal(
        <span aria-hidden data-card-hover data-hand-hold-patch="" className="absolute" style={holdPatch} />,
        holdLayer,
      )}
    </motion.div>
    </HandFanCardLayer>
  );
});
