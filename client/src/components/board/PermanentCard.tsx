import { useObjectBack } from "../../hooks/useObjectBack.ts";
import { AbilityChoiceRing, useAbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { animate as animateMotion, motion, useReducedMotion, visualElementStore, type Transition } from "framer-motion";
import type React from "react";
import { memo, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { GameObject, ObjectId } from "../../adapter/types.ts";
import { cardImageLookup, tokenFiltersForObject } from "../../services/cardImageLookup.ts";
import { useCanActForWaitingState, usePerspectivePlayerId, usePlayerId } from "../../hooks/usePlayerId.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import { canPickBlocker, useBlockDraft } from "../../game/choiceDraft.ts";
import {
  ATTACHMENT_CONTROL_ATTRIBUTE,
  MARKER_LIST_ATTRIBUTE,
  MARKER_LIST_GRACE_MS,
  retainTouchTracking,
  UN_TOUCH_ATTRIBUTE,
  UN_TOUCH_INCARNATION_ATTRIBUTE,
} from "../../game/unTouch.ts";
import { ArtCropCard, artCropNameFontSize } from "../card/ArtCropCard.tsx";
import { CardImage } from "../card/CardImage.tsx";
import { tileFaceOf } from "../card/useTileFace.ts";
import { FULL_CARD_PT_INSET, PTBox } from "./PTBox.tsx";
import { ART_CROP_PT_INSET } from "../card/artCropGeometry.ts";
import { useCardHover } from "../../hooks/useCardHover.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useClickPointerType } from "../../hooks/useClickPointerType.ts";
import { OWNS_TAP_ATTRIBUTE, useLongPress } from "../../hooks/useLongPress.ts";
import { useSpectatorMode } from "../../hooks/useSpectatorMode.ts";
import { isUnbounded, pillsOf, useCounterDisplay } from "../../hooks/useCounterDisplay.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { attackLungeBand } from "../../animation/attackLunge.ts";
import { attackSlidePx, attackRoomPx, attackStepPx, seatNow, shapeLunge, turnedHalfHeight, useAttackRoom } from "../../animation/attackSlide.ts";
import { ownCombatMotion } from "../animation/CardSlamAnimation.tsx";
import { takeCardLanding } from "../../animation/cardLanding.ts";
import { useFacePhasing } from "../../animation/phasingCues.ts";
import { useControlGlow } from "../../animation/controlGlow.ts";
import {
  forgetEndedAttacks,
  lungeRecord,
  recordLunge,
  remainingLunge,
  type CardLunge,
} from "../../animation/attackLungeLedger.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { heldPictureFor } from "../../stores/pileLossStore.ts";
import { elementInCardHover, elementInCardPreview } from "../../utils/cardHoverProbe.ts";
import { renderDescription } from "../../utils/description.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { hoverOwner, useUiStore } from "../../stores/uiStore.ts";
import { ATTACK_MARK, ATTACK_RING, BLOCK_MARK, BLOCK_RING, TARGET_MARK } from "../../viewmodel/boardAffordance.ts";
import { ABILITY_BLOCK_REASON_KEY } from "../../viewmodel/abilityBlockReason.ts";
import { buildPTSources } from "../../viewmodel/attribution.ts";
import { COUNTER_COLORS, computePTDisplay, counterIconClass, formatCounterType } from "../../viewmodel/cardProps.ts";
import { getKeywordRows } from "../../viewmodel/keywordRows.ts";
import { getCardDisplayColors } from "../card/cardFrame.ts";
import { ManaFontIcon } from "../icons/ManaFontIcon.tsx";
import { CounterTooltip } from "../ui/CounterTooltip.tsx";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";
import { LoyaltyBadge } from "../ui/LoyaltyBadge.tsx";
import { useBoardInteractionState } from "./BoardInteractionContext.tsx";
import { BlockDrag, type BlockDragHandle } from "./BlockDrag.tsx";
import { KeywordStrip } from "./KeywordStrip.tsx";
import { PermanentStatuses } from "./PermanentStatuses.tsx";
import { PhasingDecoration } from "./PhasingDecoration.tsx";
import {
  boardChoiceMaxSelection,
  buildBoardChoiceAction,
  getBoardChoiceView,
  isBoardChoiceImmediate,
  type BoardChoiceIntent,
} from "../../viewmodel/gameStateView.ts";
import {
  collectObjectActions,
  resolveObjectActivation,
} from "../../viewmodel/cardActionChoice.ts";
import { PermanentCountBadge, permanentCountSlotStyle, type PermanentCount } from "./PermanentCountBadge.tsx";
import { attachmentPeekPx, EXILE_GHOST_OFFSET_PX, KEYWORD_STRIP_GEOMETRY, PERMANENT_SPRING, permanentKeywordStrip, permanentTapAngle, permanentTapOvershoot, tapRestOverhangCss, TILTED_CARD_Z_INDEX } from "./tapGeometry.ts";
import { InstantMovesContext, TapRoomContext, useTiltHold } from "./useTiltHold.ts";
import { DockedRailReserveContext } from "../../hooks/useRailFootprintReserve.ts";
import { KEEP_DECO_TAP_SIZE, KEEP_TAP_SIZE } from "./useFitSeatZoom.ts";

interface PermanentCardProps {
  objectId: number;
  attachmentsLiftedByAncestor?: boolean;
  attachmentRenderPath?: readonly number[];
  /** Members counted by a fan, pile or folded row; null suppresses the marker, omitted shows this card alone. */
  statusMemberIds?: readonly ObjectId[] | null;
  keywordMemberIds?: readonly ObjectId[];
  onPrimaryClickOverride?: () => void;
  /** When this card is the visible representative of a collapsed identical-permanent
   *  group (see GroupedPermanent collapsed mode), the full list of object ids it
   *  stands in for. Rendered as `data-grouped-ids` so DOM-driven animations
   *  (card slam, position lookup) can resolve a non-rendered swarm member to this
   *  visible card instead of silently no-op'ing. */
  coveredIds?: number[];
  /** The collapsed pile around this card steps and lunges; the card itself only turns. */
  movesWithPile?: boolean;
  /** A counted pile's outline, for every card in it. Drawn on this card in place of its own, so that it turns with it. */
  pileRingClass?: string;
  /** A face-local count, or the first face under its staggered fan's count. */
  countBadge?: PermanentCount | "fan";
  /** Stationary mixed fronts keep their marks but never carry the pile in a lunge. */
  pileAttack?: "advancing" | "stationary";
}

/** What a counted pile's own outline already says; a target, choice or other mark still shows beside it. */
const COMBAT_MARKS: ReadonlySet<string> = new Set([ATTACK_RING, ATTACK_MARK, BLOCK_RING, BLOCK_MARK]);

// Attachments stagger to the RIGHT of the host instead of above so the host
// row's vertical layout is unchanged — adding marginTop to reserve peek
// space made hosts uneven against their neighbors. The right side of a
// card naturally includes the mana-cost zone at top, which is where the
// subtype badge lives, so a rightward peek surfaces the type indicator
// without eating any of the host's frame.
//
/** The furthest a permanent's mounted attachment tree peeks past its right edge, before the decoration scale it is painted at. */
function attachmentReachPx(card: Element): number {
  return Math.max(0, ...Array.from(card.querySelectorAll<HTMLElement>(":scope > [data-attach-peek]"), (wrapper) =>
    Number(wrapper.dataset.attachPeek) + (wrapper.firstElementChild ? attachmentReachPx(wrapper.firstElementChild) : 0)));
}

// `attachmentPeekPx` is shared with the scrollport's swept paint bounds. Each
// subsequent attachment reveals another step, so multiple visible portions
// remain distinguishable.
// 22px = badge size (20) + right-0.5 padding (2). Just enough for the
// AttachmentTypeBadge to be visible past the host's right edge with no
// extra card art revealed — the badge alone carries the "is this
// attached?" + "what type?" signal; the actual card is hover-accessible
// via the recursive PermanentCard's existing handlers.
const HOVERED_CARD_Z_INDEX = 60;
const HOVERED_ATTACHMENT_HOST_Z_INDEX = 80;
const EMPTY_LINKED_EXILE_IDS: ObjectId[] = [];

interface SeenTap {
  incarnation: number | undefined;
  sessionGeneration: number;
  rewindCount: number;
  tapped: boolean;
  visible: boolean;
}

interface PublishedTap {
  sequence: number;
  incarnation: number | undefined;
  tapped: boolean;
  publishedAt: number;
}

// Painted state survives regrouping, including members represented by a pile.
// Edges are captured before React runs: two surfaces must not consume each
// other's transition, and a hidden pile member need not have mounted yet.
const seenTaps = new Map<ObjectId, SeenTap>();
const publishedTaps = new Map<ObjectId, PublishedTap>();
let tapEdgeSequence = 0;
const TAP_EDGE_MOUNT_WINDOW_MS = 100;
const TAP_EDGE_FRESH_MS = 1000;

// eslint-disable-next-line react-refresh/only-export-components -- Read-only test inspector.
export function inspectTapEdgeRecordsForTests(objectId: ObjectId) {
  return { seen: seenTaps.has(objectId), published: publishedTaps.has(objectId) };
}
const unsubscribeTapEdges = useGameStore.subscribe((state, previous) => {
  if (state.gameSessionGeneration !== previous.gameSessionGeneration) {
    seenTaps.clear();
    publishedTaps.clear();
    return;
  }
  if (state.gameState !== previous.gameState) {
    const objects = state.gameState?.objects;
    for (const id of seenTaps.keys()) {
      if (!objects?.[id]) seenTaps.delete(id);
    }
    // A restored snapshot can precede its rewind notice and retain old events.
    // Keep unpainted edges only while the published state still agrees.
    for (const [id, edge] of publishedTaps) {
      const object = objects?.[id];
      if (!object || object.incarnation !== edge.incarnation || object.tapped !== edge.tapped) {
        publishedTaps.delete(id);
      }
    }
  }
  if (state.rewindCount !== previous.rewindCount) {
    publishedTaps.clear();
    return;
  }
  if (state.events === previous.events || !state.eventsPresented) return;
  const publishedAt = performance.now();
  for (const event of state.events) {
    if (event.type !== "PermanentTapped" && event.type !== "PermanentUntapped") continue;
    const id = event.data.object_id;
    const before = previous.gameState?.objects[id];
    const after = state.gameState?.objects[id];
    const tapped = event.type === "PermanentTapped";
    if (!before || !after || before.incarnation !== after.incarnation
      || before.tapped === after.tapped || after.tapped !== tapped) continue;
    publishedTaps.set(id, { sequence: ++tapEdgeSequence, incarnation: after.incarnation, tapped, publishedAt });
  }
});
if (import.meta.hot) import.meta.hot.dispose(unsubscribeTapEdges);

/** Whether the committed update declares `id` attacking. */
function declaredNow(id: ObjectId): boolean {
  return useGameStore
    .getState()
    .events.some((event) => event.type === "AttackersDeclared" && event.data.attacker_ids.includes(id));
}

/** The y translation currently painted on a card (its own transform, if any). */
function currentTranslateY(element: HTMLElement | null): number {
  if (!element || typeof window === "undefined") return 0;
  const transform = window.getComputedStyle(element).transform;
  if (!transform || transform === "none") return 0;
  const match = /^matrix(3d)?\((.+)\)$/.exec(transform);
  if (!match) return 0;
  const values = match[2].split(",").map((value) => Number.parseFloat(value));
  const offset = match[1] ? values[13] : values[5];
  return Number.isFinite(offset) ? offset : 0;
}

// CR 602.5: display-only badge summarizing which of this permanent's activated
// abilities are currently blocked, and why. Reads the engine-provided
// `blocked_abilities` read-out verbatim — it performs no game logic. The tooltip
// lists each blocked ability's localized reason, labelling printed abilities with
// their description and naming the prohibiting source only when that object is
// still present in the state (a departed source renders the reason alone).
function BlockedAbilitiesBadge({ obj }: { obj: GameObject }) {
  const { t } = useTranslation("game");
  const objects = useGameStore((s) => s.gameState?.objects);
  const blocked = obj.blocked_abilities;
  if (!blocked || blocked.length === 0) return null;
  return (
    <span className="group absolute left-1/2 top-1 z-30 inline-flex -translate-x-1/2">
      <span
        style={{ zoom: "var(--screen-scale)" }}
        className="flex items-center gap-0.5 rounded bg-amber-600/90 px-1 py-0.5 text-[10px] font-bold text-amber-50 shadow ring-1 ring-amber-200/60"
        aria-label={t("abilityBlock.badge")}
      >
        <span aria-hidden>⊘</span>
        {t("abilityBlock.badge")}
      </span>
      <GameplayTooltip>
        {blocked.map((entry, i) => {
          // CR 201.5: `~` is the engine's self-reference token; bind it to the host
          // object so the badge reads the card's name, not a raw tilde.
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
            <span key={i} className="block">
              {abilityName ? `${abilityName}: ${reason}` : reason}
              {names.length
                ? ` ${t("preview.fromSource", { source: names.join(", ") })}`
                : ""}
            </span>
          );
        })}
      </GameplayTooltip>
    </span>
  );
}

// Subtype glyphs sit in the top-right of the peek (where the mana pips
// would normally be) so the player can identify the attachment's role
// without parsing the title. Glyph palette matches the original chip
// design, intentionally disjoint from CardPreview's category icons so
// the badge can never be confused with a parsed-ability pill.
function attachmentTypeGlyph(subtypes: string[]): string | null {
  if (subtypes.includes("Equipment")) return "⚒";
  if (subtypes.includes("Aura")) return "✧";
  if (subtypes.includes("Fortification")) return "▣";
  return null;
}

function attachmentTreeContains(
  objects: Record<string, GameObject> | undefined,
  rootId: number,
  candidateId: number | null,
): boolean {
  if (candidateId == null) return false;
  const remaining = [rootId];
  const visited = new Set<number>();

  while (remaining.length > 0) {
    const id = remaining.pop();
    if (id == null || visited.has(id)) continue;
    if (id === candidateId) return true;

    visited.add(id);
    const current = objects?.[id];
    if (current) {
      remaining.push(...current.attachments);
    }
  }

  return false;
}

function objectIdFromRelatedTarget(target: EventTarget | null): number | null {
  if (!(target instanceof Element)) return null;
  const objectEl = target.closest<HTMLElement>("[data-object-id]");
  if (!objectEl) return null;
  const objectId = Number(objectEl.dataset.objectId);
  return Number.isFinite(objectId) ? objectId : null;
}

// Selected board-choice cards get a bright ring PLUS an inset fill so the whole
// card reads as "lit up / chosen" — a clearly stronger signal than the outline-
// only `availableBoardChoiceGlowClass` used for eligible-but-unselected cards.
// The inset differentiates selection independently of card art (blank/tokened
// cards otherwise looked identical selected vs. merely available).
function selectedBoardChoiceGlowClass(intent: BoardChoiceIntent): string {
  switch (intent) {
    case "sacrifice":
      return "ring-2 ring-red-400 shadow-[0_0_14px_4px_rgba(248,113,113,0.55),inset_0_0_18px_5px_rgba(248,113,113,0.3)]";
    case "tap":
      return "ring-2 ring-emerald-400 shadow-[0_0_14px_4px_rgba(52,211,153,0.55),inset_0_0_18px_5px_rgba(52,211,153,0.3)]";
    case "untap":
      return "ring-2 ring-cyan-300 shadow-[0_0_14px_4px_rgba(103,232,249,0.55),inset_0_0_18px_5px_rgba(103,232,249,0.3)]";
    case "blight":
    case "putCounters":
      return "ring-2 ring-purple-400 shadow-[0_0_14px_4px_rgba(192,132,252,0.55),inset_0_0_18px_5px_rgba(192,132,252,0.3)]";
    case "ringBearer":
      return "ring-2 ring-amber-300 shadow-[0_0_14px_4px_rgba(252,211,77,0.55),inset_0_0_18px_5px_rgba(252,211,77,0.3)]";
    case "return":
    case "exile":
    case "crew":
    case "saddle":
    case "station":
    case "keep":
      return "ring-2 ring-sky-300 shadow-[0_0_14px_4px_rgba(125,211,252,0.55),inset_0_0_18px_5px_rgba(125,211,252,0.3)]";
  }
}

function availableBoardChoiceGlowClass(intent: BoardChoiceIntent): string {
  switch (intent) {
    case "sacrifice":
      return "ring-2 ring-red-300/80 shadow-[0_0_10px_3px_rgba(248,113,113,0.35)]";
    case "tap":
      return "ring-2 ring-emerald-300/70 shadow-[0_0_10px_3px_rgba(74,222,128,0.35)]";
    case "untap":
      return "ring-2 ring-cyan-300/80 shadow-[0_0_10px_3px_rgba(103,232,249,0.4)]";
    case "blight":
    case "putCounters":
      return "ring-2 ring-purple-300/80 shadow-[0_0_10px_3px_rgba(216,180,254,0.35)]";
    case "ringBearer":
      return "ring-2 ring-amber-300/80 shadow-[0_0_10px_3px_rgba(252,211,77,0.35)]";
    case "return":
    case "exile":
    case "crew":
    case "saddle":
    case "station":
    case "keep":
      return "ring-2 ring-sky-300/80 shadow-[0_0_10px_3px_rgba(125,211,252,0.35)]";
  }
}

function boardChoiceBadgeClass(intent: BoardChoiceIntent): string {
  switch (intent) {
    case "sacrifice":
      return "bg-red-500 text-white";
    case "tap":
      return "bg-emerald-500 text-emerald-950";
    case "untap":
      return "bg-cyan-400 text-cyan-950";
    case "blight":
    case "putCounters":
      return "bg-purple-500 text-white";
    case "ringBearer":
      return "bg-amber-400 text-amber-950";
    case "return":
    case "exile":
    case "crew":
    case "saddle":
    case "station":
    case "keep":
      return "bg-sky-400 text-sky-950";
  }
}

export const PermanentCard = memo(function PermanentCard({
  objectId,
  attachmentsLiftedByAncestor = false,
  attachmentRenderPath = [],
  statusMemberIds,
  keywordMemberIds,
  onPrimaryClickOverride,
  coveredIds,
  movesWithPile = false,
  pileRingClass = "",
  countBadge,
  pileAttack = "advancing",
}: PermanentCardProps) {
  const { t } = useTranslation("game");
  const isMobile = useIsMobile();
  const playerId = usePlayerId();
  // The seat whose area the board renders at the bottom — the layout's own
  // authority (GameBoard). It differs from the local seat while this client
  // controls another player's turn, and a card's lunge direction must follow
  // the area that renders it, not who owns it.
  const perspectivePlayerId = usePerspectivePlayerId();
  const canActForWaitingState = useCanActForWaitingState();
  const gameObjects = useGameStore((s) => s.gameState?.objects);
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);
  const packed = (coveredIds?.length ?? 0) > 1 ||
    (countBadge !== "fan" && (countBadge?.kind === "pile" || countBadge?.kind === "row-total"));
  const controlGlow = useControlGlow(packed ? undefined : objectId);
  const sleeve = useObjectBack(objectId);
  const keywordMarkers = useGameStore((s) => getKeywordRows(s.gameState?.derived, objectId));
  // CR 613.2a + CR 707.2: whether a live copy effect supplies this permanent's
  // copiable values. Engine-classified because a copy of a permanent lives in a
  // Layer 1a continuous effect, not on the object — and the copy overrides
  // `printed_ref` too, so a copy is pixel-identical to its source here.
  const isCopiedPermanent = useGameStore((s) =>
    (s.gameState?.derived?.copied_permanents ?? []).includes(objectId),
  );
  const counterDisplay = useCounterDisplay(objectId);
  // An active animation (the meld forge) or a card flight is presenting this
  // card itself.
  const isVeiledByAnimation = useAnimationStore((s) => s.veiledObjectIds.has(objectId));
  const rawFlightHidden = useFlightVeil(objectId, "Battlefield");
  // A collapsed group shows one shared tile for all its members. A flight
  // veiling the representative must not hide the members that never moved.
  const sharedTileStays = useAnimationStore((s) =>
    coveredIds !== undefined && coveredIds.length > 1
    && coveredIds.some((id) => !flightVeilCovers(s, id, "Battlefield")));
  const flightHidden = rawFlightHidden && !sharedTileStays;
  const isManaPaymentPreviewSource = useGameStore((s) =>
    s.manaPaymentPreviewSourceIds.includes(objectId),
  );
  const battlefieldCardDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay);
  const tapRotation = usePreferencesStore((s) => s.tapRotation);
  const isCompactHeight = useIsCompactHeight();
  const showKeywordStrip = usePreferencesStore((s) => s.showKeywordStrip) ?? true;
  // Only cards with P/T refs need to watch lasting effects.
  const objectAttribution = useGameStore(
    (s) => {
      const attribution = s.gameState?.attribution?.[objectId];
      return attribution?.by_layer?.ModifyPT?.length ? attribution : undefined;
    },
  );
  const transientContinuousEffects = useGameStore(
    (s) => objectAttribution ? s.gameState?.transient_continuous_effects : undefined,
  );
  const objId = obj?.id;
  const ptSources = useMemo(
    () =>
      objId !== undefined && objectAttribution
        ? buildPTSources(objectAttribution, objId, {
            objects: gameObjects,
            transientContinuousEffects,
          })
        : undefined,
    [objectAttribution, transientContinuousEffects, gameObjects, objId],
  );
  const {
    activatableObjectIds,
    boardChoiceObjectIds,
    committedAttackerIds,
    committedBlockerIds,
    incomingAttackerCounts,
    manaTappableObjectIds,
    selectableManaCostCreatureIds,
    showActivationRings,
    undoableTapObjectIds,
    validAttackerIds,
    validTargetObjectIds,
  } = useBoardInteractionState();

  const selectedObjectId = useUiStore((s) => s.selectedObjectId);
  const selectObject = useUiStore((s) => s.selectObject);
  const hoverObject = useUiStore((s) => s.hoverObject);
  const inspectObject = useUiStore((s) => s.inspectObject);
  const debugHighlightedObjectId = useUiStore((s) => s.debugHighlightedObjectId);
  const combatMode = useUiStore((s) => s.combatMode);
  const selectedAttackers = useUiStore((s) => s.selectedAttackers);
  const toggleAttacker = useUiStore((s) => s.toggleAttacker);
  const { offer: blockOffer, assignments: draftBlockerAssignments } = useBlockDraft();
  const blockerAssignments = useUiStore((s) => s.blockerAssignments);
  const pendingBlocker = useUiStore((s) => s.pendingBlocker);
  const combatClickHandler = useUiStore((s) => s.combatClickHandler);
  const selectedCardIds = useUiStore((s) => s.selectedCardIds);
  const toggleSelectedCard = useUiStore((s) => s.toggleSelectedCard);
  // Hover is read as derived booleans, NOT the raw hoveredObjectId, so hovering
  // any permanent re-renders only the card whose hovered/lifted state actually
  // flips — not every PermanentCard on the board. O(1) per hover, not O(N).
  const isHovered = useUiStore((s) => s.hoveredObjectId === objectId);
  const isInspected = useUiStore((s) => s.inspectedObjectId === objectId);
  const isRemovalRowHighlighted = useUiStore((s) =>
    (s.hoveredRemovalObjectId ?? s.focusedRemovalObjectId) === objectId,
  );
  const isRemovalCandidate = useUiStore((s) => s.removalCandidateIds?.has(objectId) ?? false);
  // Lifting a host's attachments only applies to cards that HAVE attachments;
  // for the common (unattached) card this selector is a constant `false`, so it
  // never re-renders on hover. Attached cards re-render only when their lifted
  // state changes. Mirrors the `obj.attachments.length > 0` gate below.
  const hasAttachments = (obj?.attachments.length ?? 0) > 0;
  const isInHoveredAttachmentTree = useUiStore((s) =>
    hasAttachments ? attachmentTreeContains(gameObjects, objectId, s.hoveredObjectId) : false,
  );
  // Debug-panel preview highlight: lights up only when the user is hovering
  // an ObjectSelect option (or otherwise dispatching `setDebugHighlightedObjectId`).
  // Deliberately distinct from the standard hover-lift so the debug signal
  // never blends into ambient interaction state.
  const isDebugHighlighted = debugHighlightedObjectId === objectId;
  const isValidTarget = validTargetObjectIds.has(objectId);
  const isValidAttacker = validAttackerIds.has(objectId);
  const hasActivatableAbility = activatableObjectIds.has(objectId);
  const canTapForMana = manaTappableObjectIds.has(objectId);
  const isActivatable = hasActivatableAbility || canTapForMana;
  const waitingFor = useGameStore((s) => s.waitingFor);
  const boardChoice = useMemo(() => {
    const choice = getBoardChoiceView(waitingFor, gameObjects);
    return canActForWaitingState ? choice : null;
  }, [canActForWaitingState, gameObjects, waitingFor]);
  // The prompt authority may authorize a different viewer from its named seat.
  const tapCreatureCostChoice = canActForWaitingState
    && waitingFor?.type === "PayCost"
    && waitingFor.data.kind.type === "TapCreatures"
    ? waitingFor.data
    : null;
  const equipTargetChoice = canActForWaitingState && waitingFor?.type === "EquipTarget"
    ? waitingFor.data
    : null;
  const isSelectableForManaCost = selectableManaCostCreatureIds.has(objectId);
  const isSelectedForManaCost = isSelectableForManaCost && selectedCardIds.includes(objectId);
  const isSelectableForBoardChoice = boardChoiceObjectIds.has(objectId) && boardChoice != null;
  const isSelectedForBoardChoice = isSelectableForBoardChoice && selectedCardIds.includes(objectId);
  const selectedBoardChoiceIds = boardChoice
    ? selectedCardIds.filter((id) => boardChoice.objectIds.includes(id))
    : [];

  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  // The open chooser's ring replaces the "you can act on this" glow, which is
  // the same cyan and would hide the ring's own colour behind it.
  const choosing = useAbilityChoiceRing(objectId, coveredIds);
  const setAttachmentFanHost = useUiStore((s) => s.setAttachmentFanHost);
  const dismissPreview = useUiStore((s) => s.dismissPreview);
  const cardRef = useRef<HTMLDivElement | null>(null);
  // How far a fanned-out attachment tree reaches past this permanent's right edge. Read from what is mounted after every render, so
  // a fan nested under an attachment counts too; only the outermost permanent takes the room. The peeks paint at the decoration
  // scale, which changes without a render here, so this stays unscaled and the room it takes is scaled in CSS, as the peeks are.
  const [fanReserve, setFanReserve] = useState(0);
  const isAttachment = attachmentRenderPath.length > 0;
  useLayoutEffect(() => {
    const card = cardRef.current;
    if (!card || isAttachment) return;
    const next = card.matches("[data-fan]") || card.querySelector("[data-fan]") ? attachmentReachPx(card) : 0;
    setFanReserve((previous) => (previous === next ? previous : next));
  });

  const tapAngle = permanentTapAngle(isCompactHeight, tapRotation);
  // Keeps the tilt's room until the untap spring has settled.
  const reservesTilt = useTiltHold(obj?.tapped ? 1 : 0) > 0;
  // A roomy row holds the same room for an untapped card.
  const holdsTapRoom = useContext(TapRoomContext) || reservesTilt;
  const useArtCropFace = battlefieldCardDisplay === "art_crop";

  const exileLinks = useGameStore(
    (s) => s.gameState?.derived?.linked_exile_ids?.[String(objectId)] ?? EMPTY_LINKED_EXILE_IDS,
  );

  const isUndoableTap = undoableTapObjectIds.has(objectId);

  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  const leaveInspect = useUiStore((s) => s.leaveInspect);
  const retainTouchPreview = useUiStore((s) => s.retainTouchPreview);
  const { handlers: clickHandlers, takePointerType } = useClickPointerType();
  const blockDragRef = useRef<BlockDragHandle | null>(null);
  const pressBlockDrag = (event: React.PointerEvent) => blockDragRef.current?.press(event) ?? null;
  const { handlers: longPressHandlers, firedRef: longPressFired, consumeDragClick } = useLongPress(
    useCallback((pointerType: string) => {
      inspectObjectSticky(objectId, undefined, undefined, undefined, undefined, hoverOwner(objectId), pointerType);
    }, [inspectObjectSticky, objectId]),
    { drag: pressBlockDrag },
  );

  // Gate on the event's own `pointerType`, not on a `(any-hover: hover)` media
  // query. The hazard is a touch-synthesized enter — it fires inspectObject on
  // every touch, opening the full-screen MobilePreviewOverlay and blocking
  // combat interactions (blocker/attacker selection) — and `pointerType`
  // reports that per-event. Capability metadata lies on hosts that still
  // deliver honest pointer events: a remote-desktop session advertises no
  // hover-capable input while sending `pointerType: "mouse"`. See useCardHover
  // for why this is a denylist on "touch" rather than a "mouse" allowlist.
  //
  // Un-card touch (Vile Bile): the engine lists the objects whose touch
  // abilities function (`un_actions.touchable`). An opted-in player's pointer
  // entering one is a touch — each entry one instance — and any pointer type
  // counts, since a finger on the screen touches the card too. The card only
  // marks itself with `UN_TOUCH_ATTRIBUTE`; the shared tracker in
  // game/unTouch.ts resolves the card under the pointer (never a host whose
  // attachment the pointer is on) and counts each entry once.
  const spectator = useSpectatorMode();
  const touchableRef = useGameStore((s) => {
    const unActions = s.gameState?.un_actions;
    if (spectator || !(unActions?.enabled_players?.includes(playerId) ?? false)) {
      return null;
    }
    return unActions?.touchable?.find((t) => t.object_id === objectId) ?? null;
  });
  const reportsTouch = touchableRef != null;
  useEffect(() => (reportsTouch ? retainTouchTracking() : undefined), [reportsTouch]);
  const handlePointerEnter = useCallback((event: React.PointerEvent<HTMLDivElement>) => {
    if (isMobile || event.pointerType === "touch") return;
    hoverObject(objectId);
    if (!(event.target instanceof Element && elementInCardHover(event.target))) return;
    if (retainTouchPreview(hoverOwner(objectId))) return;
    inspectObject(objectId);
  }, [hoverObject, inspectObject, isMobile, objectId, retainTouchPreview]);

  // Composes with useLongPress's own `onPointerLeave` instead of replacing it —
  // this handler wins the key collision in the spread below, so dropping the
  // delegation would leave the long-press timer running after the pointer
  // slides off the card.
  const cancelLongPress = longPressHandlers.onPointerLeave;
  // A marker's list hangs off its marker with a strip of this card's face between them. Coming
  // off either one onto the face, the card waits out the list's own closing grace before it asks
  // for its preview. The pointer reaching the other side first, or leaving the face any other
  // way, ends the wait, so the strip opens nothing in passing.
  const facePreviewWait = useRef<number | null>(null);
  const endFacePreviewWait = useCallback(() => {
    if (facePreviewWait.current == null) return;
    window.clearTimeout(facePreviewWait.current);
    facePreviewWait.current = null;
  }, []);
  useEffect(() => endFacePreviewWait, [endFacePreviewWait]);
  const handlePointerLeave = useCallback((event: React.PointerEvent<HTMLDivElement>) => {
    cancelLongPress(event);
    endFacePreviewWait();
    if (isMobile || event.pointerType === "touch") return;
    const nextObjectId = objectIdFromRelatedTarget(event.relatedTarget);
    hoverObject(nextObjectId);
    // The touch overlay can cover this card under a stationary mouse.
    if (retainTouchPreview(hoverOwner(objectId), elementInCardPreview(event.relatedTarget))) return;
    // Moving straight onto a neighbour still ends this card's own request: during a
    // refusal the neighbour's hover is dropped, so nothing else would close it.
    leaveInspect(objectId);
    if (nextObjectId != null && event.relatedTarget instanceof Element && elementInCardHover(event.relatedTarget)) {
      // The native event is the pointerout itself: its target is what the pointer was on.
      // Off a marker or a marker's list (this card's or an attachment's), the card entered asks
      // for itself: a host after its wait below, any other card on its own enter.
      const left = event.nativeEvent.target;
      if (left instanceof Element && elementInCardHover(left)) inspectObject(nextObjectId);
    }
  }, [cancelLongPress, endFacePreviewWait, hoverObject, inspectObject, isMobile, leaveInspect, objectId, retainTouchPreview]);

  // React enter/leave skips crossings within a card, including its portalled marker list.
  // Only the face's own card handles the transition (attachments nest inside their host).
  const handlePointerOut = useCallback((event: React.PointerEvent<HTMLDivElement>) => {
    if (isMobile || event.pointerType === "touch") return;
    const { target: from, relatedTarget: to, currentTarget: card } = event;
    const staysOnOwnFace = to instanceof Element && elementInCardHover(to) && to.closest("[data-card-hover]") === card;
    if (!staysOnOwnFace) endFacePreviewWait();
    if (!(from instanceof Element && to instanceof Element)) return;
    if (!card.contains(to) && !to.closest(`[${MARKER_LIST_ATTRIBUTE}]`)) return;
    // Back from the list, which is outside the card on the page: no enter follows to highlight it again.
    if (!card.contains(from) && to.closest("[data-permanent-card]") === card) hoverObject(objectId);
    const enteringFace = elementInCardHover(to);
    if (enteringFace === elementInCardHover(from)) return;
    if ((enteringFace ? to : from).closest("[data-card-hover]") !== card) return;
    if (retainTouchPreview(hoverOwner(objectId), enteringFace)) return;
    if (!enteringFace) {
      leaveInspect(objectId);
      return;
    }
    endFacePreviewWait();
    facePreviewWait.current = window.setTimeout(() => {
      facePreviewWait.current = null;
      inspectObject(objectId);
    }, MARKER_LIST_GRACE_MS);
  }, [endFacePreviewWait, hoverObject, inspectObject, isMobile, leaveInspect, objectId, retainTouchPreview]);

  const controllerIdentity = useGameStore(
    (s) => obj && s.gameState?.players?.find((p) => p.id === obj.controller)?.commander_color_identity,
  );
  const viewerInteraction = useGameStore((s) => s.viewerInteraction);
  // The engine's own list of what is attached to this permanent, with a
  // submission on each card it published a pick for. Same field `AttachmentFan`
  // renders, so the badge's label can never promise a card the fan won't show.
  const attachmentView = useMemo(
    () => viewerInteraction?.attachmentViews[objectId] ?? null,
    [objectId, viewerInteraction],
  );
  // The fan closes before it opens a chooser, so the attachment the chooser
  // names must be on the board for its ring to show.
  const choosingAttachment = useUiStore(
    (s) => attachmentView?.cards.some((card) => card.objectId === s.pendingAbilityChoice?.objectId) ?? false,
  );

  const showAttachmentFan = useCallback(() => {
    dismissPreview();
    setAttachmentFanHost(objectId);
  }, [dismissPreview, objectId, setAttachmentFanHost]);

  const openAttachmentFan = useCallback((event: React.MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    showAttachmentFan();
  }, [showAttachmentFan]);

  // An attacker lunges once per attack: when its controller picks it, or, for an
  // attack nobody picked here, on the update that declares it. The ledger lets a
  // redrawn card carry on where it was. A restored session is never a new attack.
  const reduceMotion = useReducedMotion() === true;
  const attackPace = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const attackingMember = (coveredIds ?? [objectId]).find((id) =>
    committedAttackerIds.has(id)
    || (combatMode === "attackers" && selectedAttackers.includes(id)));
  const attackingNow = attackingMember !== undefined;
  const [lunge, setLunge] = useState<CardLunge | null>(null);
  const sessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  const rewindCount = useGameStore((s) => s.rewindCount);
  const effectPace = usePreferencesStore((s) => s.animationSpeedMultiplier * s.pacingMultipliers.effects);
  // A landing is owed at any speed above zero; the effects pacing slider does not decide it.
  const landingSpeed = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const tapped = obj?.tapped === true;
  const incarnation = obj?.incarnation;
  const tapVisible = obj != null && !isVeiledByAnimation && !flightHidden;
  const effectsEnabled = !reduceMotion && effectPace > 0;
  const canAnimateTap = tapVisible && effectsEnabled;
  // Only the individual face sweeps, never a counted stand-in.
  const { isPhasedOut, phaseCue, showPhasedOpacity } = useFacePhasing(obj, effectsEnabled && !countBadge);
  const restingRotate = tapped ? tapAngle : 0;
  const tapEvents = useGameStore((s) => s.events);
  // Capture pre-commit paint before either surface's layout effect updates it.
  // Each surface consumes sequences independently; later batches do not erase
  // another object's unpainted edge.
  const tapSeenOnInstance = useRef({
    objectId, painted: seenTaps.get(objectId), mounted: false, consumedSequence: 0,
  });
  const tapSeen = tapSeenOnInstance.current;
  const tapRemounted = !tapSeen.mounted || tapSeen.objectId !== objectId;
  let pendingTap: { edge: PublishedTap; member: boolean } | undefined;
  const tapEdgeNow = performance.now();
  for (const id of coveredIds ?? [objectId]) {
    const member = gameObjects?.[id];
    const previous = id === objectId ? tapSeen.painted : seenTaps.get(id);
    const edge = publishedTaps.get(id);
    if (!member || !previous || !edge || edge.sequence <= tapSeen.consumedSequence
      || previous.tapped === tapped || !previous.visible
      || previous.incarnation !== member.incarnation || edge.incarnation !== member.incarnation
      || previous.sessionGeneration !== sessionGeneration || previous.rewindCount !== rewindCount
      || member.tapped !== tapped || edge.tapped !== tapped
      || tapEdgeNow - edge.publishedAt > (tapRemounted ? TAP_EDGE_MOUNT_WINDOW_MS : TAP_EDGE_FRESH_MS)) continue;
    if (!pendingTap || edge.sequence > pendingTap.edge.sequence) {
      pendingTap = { edge, member: id !== objectId };
    }
  }
  const [tapEdge, setTapEdge] = useState<{
    sequence: number; tapped: boolean; from: boolean | null; angle: number; pace: number;
  } | null>(null);
  const [completedTapTurn, setCompletedTapTurn] = useState<number | null>(null);
  const [expiredTapFlash, setExpiredTapFlash] = useState<number | null>(null);
  const previousTap = tapSeen.objectId === objectId ? tapSeen.painted : undefined;
  const tapEdgeEligible = canAnimateTap && previousTap?.visible === true
    && previousTap.incarnation === incarnation && previousTap.sessionGeneration === sessionGeneration
    && previousTap.rewindCount === rewindCount;

  // Only a fresh engine-published tap/untap turns and flashes. Takeback state
  // arrives before its approval notice on P2P, with no transition events; the
  // notice-driven rewindCount alone cannot fence that render. Eventless views
  // (including reconnects) settle normally, never inventing a gameplay edge.
  useLayoutEffect(() => {
    const seen = tapSeenOnInstance.current;
    const painted = {
      incarnation, sessionGeneration, rewindCount, tapped, visible: tapVisible,
    };
    tapSeenOnInstance.current = {
      objectId, painted, mounted: true,
      consumedSequence: pendingTap?.edge.sequence ?? seen.consumedSequence,
    };
    if (gameObjects?.[objectId]) seenTaps.set(objectId, painted);
    for (const id of coveredIds ?? []) {
      const member = gameObjects?.[id];
      if (id === objectId || !member) continue;
      seenTaps.set(id, { ...painted, incarnation: member.incarnation, tapped: member.tapped });
    }
    if (!tapEdgeEligible) {
      setTapEdge(null);
      return;
    }
    if (pendingTap) {
      setTapEdge(document.visibilityState !== "hidden" ? {
        sequence: pendingTap.edge.sequence,
        tapped,
        from: tapRemounted || pendingTap.member ? !tapped : null,
        angle: tapAngle,
        pace: effectPace,
      } : null);
    } else if (previousTap?.tapped !== tapped) {
      setTapEdge(null);
    }
  }, [objectId, incarnation, sessionGeneration, rewindCount, tapped, tapVisible, tapEvents, tapEdgeEligible, previousTap?.tapped, coveredIds, gameObjects, pendingTap, tapRemounted, tapAngle, effectPace]);

  useEffect(() => {
    if (!tapEdge) return;
    // The flash keeps the pace its edge started with, as the turn does: a pace
    // change mid-flash must not cut it short or stretch it.
    const { sequence } = tapEdge;
    const timer = window.setTimeout(() => setExpiredTapFlash(sequence), 300 * tapEdge.pace);
    // A hidden page spends the flash, whether or not its turn is still running
    // (a layout change settles the turn and removes the turn's own listener).
    const expireIfHidden = () => {
      if (document.visibilityState === "hidden") setExpiredTapFlash(sequence);
    };
    expireIfHidden();
    document.addEventListener("visibilitychange", expireIfHidden);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", expireIfHidden);
    };
  }, [tapEdge]);
  const seenAttack = useRef<{ generation: number; attacking: boolean } | null>(null);

  useLayoutEffect(() => {
    const isAttacker = (id: ObjectId) =>
      committedAttackerIds.has(id)
      || (combatMode === "attackers" && selectedAttackers.includes(id));
    forgetEndedAttacks(isAttacker);
    const seen = seenAttack.current;
    seenAttack.current = { generation: sessionGeneration, attacking: attackingNow };

    const advance = () => {
      if ((movesWithPile && pileAttack === "stationary") || !attackingNow || (seen && seen.generation !== sessionGeneration)) {
        setLunge(null);
        return;
      }
      const multiplier = attackPace;
      const still = reduceMotion || !(multiplier > 0);
      if (seen?.attacking) {
        if (still) setLunge(null);
        return;
      }
      const played = lungeRecord(attackingMember ?? objectId, sessionGeneration);
      if (played) {
        setLunge(still ? null : remainingLunge(played, performance.now()));
        return;
      }
      // A card that appears already attacking is new only if this update says so.
      const picked = !committedAttackerIds.has(attackingMember ?? objectId);
      if (!seen && !picked && !declaredNow(attackingMember ?? objectId)) return;
      if (still) {
        // Spent unplayed: turning motion on later must not start it late.
        recordLunge(attackingMember ?? objectId, { generation: sessionGeneration, startedAt: 0, lunge: null });
        setLunge(null);
        return;
      }
      if (!obj) return;
      const band = attackLungeBand(obj.power);
      // Compact height uses its own smaller magnitude; an opponent's card mirrors
      // the direction because its slide already points the other way. Direction
      // follows the area that renders the card: the perspective seat's own area
      // is at the bottom, every other seat's is mirrored above it.
      const direction = obj.controller === perspectivePlayerId ? -1 : 1;
      // A counted pile moves as one: its wrapper is what steps.
      const moving = movesWithPile ? cardRef.current?.closest<HTMLElement>("[data-group-visual]") ?? null : cardRef.current;
      // The thrust and the rest both stop at the edge of the card's own area, the line between the seats.
      // An attacker picked but not yet declared is measured already turned: a small tilt arrives with the declaration.
      const turn = obj.tapped || tapAngle <= 45 ? tapAngle : 0;
      const room = attackRoomPx(cardRef.current, direction, turn, seatNow(cardRef.current));
      const half = turnedHalfHeight(cardRef.current, turn);
      const intent = { band, direction, from: currentTranslateY(moving), durationMs: band.durationMs * Math.min(multiplier, 1) } as const;
      const next = shapeLunge(intent, room, half, attackSlidePx(isCompactHeight));
      recordLunge(attackingMember ?? objectId, { generation: sessionGeneration, startedAt: performance.now(), lunge: next, intent });
      setLunge(next);
    };
    advance();

    // A collapsed card plays for the members it stands in for: spend theirs too,
    // so expanding the group later does not play them late.
    const own = lungeRecord(attackingMember ?? objectId, sessionGeneration);
    for (const id of coveredIds ?? []) {
      if (id === objectId || !isAttacker(id) || lungeRecord(id, sessionGeneration)) continue;
      recordLunge(id, own ?? { generation: sessionGeneration, startedAt: 0, lunge: null });
    }
  }, [attackingNow, attackingMember, combatMode, committedAttackerIds, coveredIds, objectId, obj, isCompactHeight, perspectivePlayerId, reduceMotion, selectedAttackers, sessionGeneration, movesWithPile, pileAttack, attackPace, tapAngle]);

  // The lunge is a finite keyframe run; after it, y is the resting slide again.
  useEffect(() => {
    if (!lunge) return;
    const timer = window.setTimeout(() => setLunge(null), lunge.durationMs - lunge.elapsedMs);
    return () => window.clearTimeout(timer);
  }, [lunge]);

  // Paint the representative's schedule on the complete pile; the card turns inside it.
  useLayoutEffect(() => {
    if (!movesWithPile || pileAttack === "stationary" || !lunge || reduceMotion) return;
    const visual = cardRef.current?.closest<HTMLElement>("[data-group-visual]");
    if (!visual?.animate) return;
    const frames = lunge.yKeyframes.map((y, index) => {
      const ease = Array.isArray(lunge.ease) ? lunge.ease[index] : lunge.ease;
      return {
        transform: `translateY(${y}px) scale(${lunge.scaleKeyframes[index]})`,
        offset: lunge.times[index],
        easing: ease === "easeOut" ? "ease-out" : ease === "easeIn" ? "ease-in" : "linear",
      };
    });
    const animation = visual.animate(frames, { duration: lunge.durationMs, delay: -lunge.elapsedMs, fill: "none" });
    return ownCombatMotion(() => animation.cancel());
  }, [movesWithPile, pileAttack, lunge, reduceMotion]);

  const lungeY = lunge?.yKeyframes ?? null;
  const lungeScale = lunge?.scaleKeyframes ?? null;
  const tapFlashActive = canAnimateTap && tapEdge?.tapped === tapped;
  const tapTurnCompleted = completedTapTurn === tapEdge?.sequence;
  const activeTapTurn = tapFlashActive && !tapTurnCompleted ? tapEdge : null;
  // Keep the last declarative target while the imperative edge owns rotation.
  // Removing the key makes Motion start a competing fallback animation.
  const tapTurnPending = pendingTap !== undefined && tapEdgeEligible && document.visibilityState !== "hidden";
  const previousRotate = useRef<number | (number | null)[]>(restingRotate);
  const previousTurnOwned = useRef(false);
  const tapTurnOwned = activeTapTurn !== null || tapTurnPending;
  // At a settled quarter turn the whole fan points down. Its bottom margin already
  // pays for the reach; keep the inline margin during the turn and on untap.
  const fanDown = useContext(DockedRailReserveContext) && fanReserve > 0 && restingRotate === 90 && !tapTurnOwned;
  const declarativeRotate = useMemo(() => {
    if (tapTurnOwned) return previousRotate.current;
    // Only force a keyframe target when Motion cached this same scalar. If it
    // cached a previous cancellation's keyframes, the scalar already differs.
    return previousTurnOwned.current && !tapTurnCompleted && previousRotate.current === restingRotate
      ? [null, restingRotate] : restingRotate;
  }, [tapTurnOwned, tapTurnCompleted, restingRotate]);
  useLayoutEffect(() => {
    previousRotate.current = declarativeRotate;
    previousTurnOwned.current = tapTurnOwned;
  }, [declarativeRotate, tapTurnOwned]);
  const settleTapTurn = useCallback((sequence: number, angle: number) => {
    const card = cardRef.current;
    // Use the value already shared by animate(element) and animate={rotate}.
    if (card) visualElementStore.get(card)?.getValue("rotate", angle)?.jump(angle);
    setCompletedTapTurn(sequence);
  }, []);
  useLayoutEffect(() => {
    if (!activeTapTurn || tapTurnPending || activeTapTurn.angle === tapAngle) return;
    // The old sweep may not fit the new layout. Settle at its resting angle
    // without replaying the edge or restarting its independent flash.
    settleTapTurn(activeTapTurn.sequence, restingRotate);
  }, [activeTapTurn, tapTurnPending, tapAngle, restingRotate, settleTapTurn]);
  const instantMoves = useContext(InstantMovesContext);
  // A pile that lost its front card mounts a new tile in the same place: it starts turned, not turning.
  const [replacesPileTile] = useState(() => heldPictureFor(objectId) !== undefined);
  const cardTransition = useMemo<Transition>(() => {
    const spring = PERMANENT_SPRING;
    // Reduced motion and game speed zero move a card to its new place at once,
    // as instant moves do: its layout animation would otherwise run inside a
    // stepping pile and feed back into the pile's measured attack room.
    const moves = instantMoves || reduceMotion || !(attackPace > 0) ? { layout: { duration: 0 } } : {};
    if (!lunge) return { rotate: spring, opacity: spring, y: spring, scale: spring, ...moves };
    // Declarative rotation/opacity keep the spring; only y and scale run
    // lunge keyframes. Tap edges own rotation through the imperative tween.
    const keyframes = {
      duration: lunge.durationMs / 1000,
      times: lunge.times,
      ease: lunge.ease,
      // A negative delay starts the run partway through.
      delay: -lunge.elapsedMs / 1000,
    };
    return { rotate: spring, opacity: spring, y: keyframes, scale: keyframes, ...moves };
  }, [lunge, instantMoves, reduceMotion, attackPace]);
  useEffect(() => {
    if (!activeTapTurn || !cardRef.current) return;
    const { sequence, from, tapped: turningTapped, angle, pace } = activeTapTurn;
    const rest = turningTapped ? angle : 0;
    const settleIfHidden = () => {
      if (document.visibilityState !== "hidden") return false;
      // RAF may be suspended even before Motion resolves its first keyframe.
      // Stop the turn before it can replay on resume; the flash effect spends
      // the flash.
      settleTapTurn(sequence, rest);
      return true;
    };
    if (settleIfHidden()) return;

    const overshoot = permanentTapOvershoot(angle);
    let cancelled = false;
    const turn = animateMotion(cardRef.current, {
      rotate: [from === null ? null : from ? angle : 0, turningTapped ? angle + overshoot : -overshoot, rest],
    }, {
      // Geometry and pace belong to the edge, not later renders.
      type: "tween", duration: 0.22 * pace, times: [0, 0.7, 1], ease: "easeOut",
      onComplete: () => {
        if (!cancelled) setCompletedTapTurn(sequence);
      },
    });
    document.addEventListener("visibilitychange", settleIfHidden);
    return () => {
      document.removeEventListener("visibilitychange", settleIfHidden);
      cancelled = true;
      turn.stop();
    };
  }, [activeTapTurn, settleTapTurn]);

  // Attacker slide-forward: the perspective player's creatures slide up, every
  // other area's slide down; the card follows the area that renders it and
  // stops at the edge of that area, the line between the seats.
  const attackDirection = obj?.controller === perspectivePlayerId ? -1 : 1;
  const attackTurn = obj?.tapped || tapAngle <= 45 ? tapAngle : 0;
  const { room: attackRoom, half: attackHalf } = useAttackRoom(
    cardRef,
    attackingNow && !(movesWithPile && pileAttack === "stationary"),
    attackDirection,
    attackTurn,
  );
  const attackStep = attackStepPx(attackRoom, attackSlidePx(isCompactHeight));
  // A lunge is recorded as what it means to do and when it began. What plays is shaped from that in the geometry there is now, so room
  // that shrinks or comes back and a card that changes size while it runs (a row wraps, the screen turns), or before a redrawn card
  // picks it up, shape the rest of the run: same timing, nothing replayed.
  useLayoutEffect(() => {
    if (!lunge || !Number.isFinite(attackRoom)) return;
    const record = lungeRecord(attackingMember ?? objectId, sessionGeneration);
    const left = record && remainingLunge(record, performance.now());
    if (!record?.intent || !left) return;
    const shaped = shapeLunge(record.intent, attackRoom, attackHalf, attackSlidePx(isCompactHeight));
    // Compared by value: an equal shape set again would never settle. Any difference is played, however small: each frame is held
    // to the room on its own, and a near-equal older one could reach past it.
    const same = (a: number[], b: number[]) => a.every((value, index) => value === b[index]);
    if (same(shaped.yKeyframes, lunge.yKeyframes) && same(shaped.scaleKeyframes, lunge.scaleKeyframes)) return;
    setLunge({ ...shaped, elapsedMs: left.elapsedMs });
  }, [lunge, attackRoom, attackHalf, isCompactHeight, objectId, attackingMember, sessionGeneration]);

  const landingSeq = useGameStore((s) => s.lastCommittedSeq);
  useLayoutEffect(() => {
    const card = cardRef.current;
    if (!card || !(landingSpeed > 0)) return;
    // AttachLayer gets first refusal in its layout effect later in this commit.
    if (isAttachment) {
      queueMicrotask(() => {
        if (cardRef.current === card) takeCardLanding(objectId, incarnation ?? 0, sessionGeneration, landingSeq, card);
      });
    } else {
      takeCardLanding(objectId, incarnation ?? 0, sessionGeneration, landingSeq, card);
    }
  }, [objectId, incarnation, sessionGeneration, landingSeq, landingSpeed, isAttachment]);
  if (!obj) return null;

  const isLand = obj.card_types.core_types.includes("Land");
  const displayColors = getCardDisplayColors(
    obj.color,
    isLand,
    obj.card_types.subtypes,
    obj.available_mana_pips,
    controllerIdentity || undefined,
  );
  const { name: imgName, faceIndex: imgFace, oracleId: imgOracleId, faceName: imgFaceName, ownerPrinting } = cardImageLookup(obj);
  // The battlefield TILE of a face-down permanent always shows the cause
  // marker / card back, exactly as the physical card lies in paper — for the
  // controller too: the engine blanks a face-down permanent's live name and
  // art (CR 708.2a), so there is no real face to draw here. The controller's
  // peek lives in the hover preview, which resolves the stored face for
  // `display_visible_to_viewer` objects (#7547).
  const renderCardBack = obj.face_down === true;
  const hasSummoningSickness = obj.has_summoning_sickness ?? false;

  const ptDisplay = computePTDisplay(obj);
  const isSelected = selectedObjectId === objectId;
  // The viewer-scoped engine projection owns both the attachment relationship
  // and whether one is actionable for this interaction. The board must not
  // rediscover either fact from the raw snapshot. "Actionable" is per card:
  // the projection lists every attachment and marks the ones it published a
  // pick for, so this asks whether ANY of them carries one.
  const attachmentsActionable =
    attachmentView?.cards.some((card) => card.submission !== null) ?? false;
  const attachmentsLifted =
    obj.attachments.length > 0
    && (attachmentsLiftedByAncestor || isInHoveredAttachmentTree);
  // A multi-pick decision ("Tap X untapped artifacts", "sacrifice two", crew)
  // publishes no one-step fan pick — one pick is not its whole answer — so
  // `attachmentsActionable` stays false while an attachment is still a
  // candidate the player toggles in place. Keep the peek stack expanded for
  // it. Like `attachmentsActionable`, this reads the engine's whole-subtree
  // membership, so a candidate nested under a later attachment is reachable
  // too; the candidate sets are the engine-provided board affordances the
  // attachment's own click branches already read.
  const attachmentsChoosable =
    attachmentView?.cards.some(
      (card) =>
        boardChoiceObjectIds.has(card.objectId)
        || selectableManaCostCreatureIds.has(card.objectId)
        || validTargetObjectIds.has(card.objectId),
    ) ?? false;
  const attachmentsExpanded =
    obj.attachments.length <= 1
    || isSelected
    || attachmentsActionable
    || attachmentsChoosable
    || choosingAttachment;
  const visibleAttachmentIds = attachmentsExpanded ? obj.attachments : obj.attachments.slice(0, 1);
  const attachmentPathIds = new Set([...attachmentRenderPath, objectId]);
  const renderableAttachmentIds = visibleAttachmentIds.filter((id) => !attachmentPathIds.has(id));
  const hiddenAttachmentCount = obj.attachments.length - visibleAttachmentIds.length;
  // What the fan will actually put on screen, for the `⧉` control's label: the
  // very list the fan renders. Counting `obj.attachments` here would be both a
  // second derivation and a wrong number — the projection also carries the
  // attachments OF the attachments, which the fan shows and the peek stack
  // cannot.
  const attachmentFanCardCount = attachmentView?.cards.length ?? 0;
  const exileLinksExpanded = exileLinks.length <= 1 || isHovered || isSelected || isInspected;
  const visibleExileLinks = exileLinksExpanded ? exileLinks : exileLinks.slice(0, 1);
  const hiddenExileCount = exileLinks.length - visibleExileLinks.length;
  // Room below for the exile ghost cards, and for the peek a quarter-turned host's fanned attachments swing down by. Both paint
  // down from the same edge, so the host keeps the larger of the two.
  const roomBelowPx = Math.max(
    visibleExileLinks.length * EXILE_GHOST_OFFSET_PX,
    reservesTilt && tapAngle > 45 ? Math.ceil(fanReserve * Math.sin(tapAngle * Math.PI / 180)) : 0,
  );

  // Combat state — check both UI selection and committed combat state
  const isSelectingAttacker =
    combatMode === "attackers" && selectedAttackers.includes(objectId);
  const isCommittedAttacker = committedAttackerIds.has(objectId);
  const isAttacking = isSelectingAttacker || isCommittedAttacker;
  const canAttackNow = canActForWaitingState
    && combatMode === "attackers" && isValidAttacker;
  // The outline follows the same live offer as the click: none while an Undo is pending.
  const canBlockNow = canActForWaitingState
    && combatMode === "blockers"
    && waitingFor?.type === "DeclareBlockers"
    && canPickBlocker(blockOffer, draftBlockerAssignments, objectId);
  const isBlocking =
    (combatMode === "blockers"
      && (pendingBlocker === objectId || blockerAssignments.has(objectId)))
    || committedBlockerIds.has(objectId);
  // Passive imposed state: how many creatures are attacking this permanent?
  // Nonzero means a Planeswalker / Battle target declaration points here.
  const incomingAttackerCount = incomingAttackerCounts.get(objectId) ?? 0;
  const isUnderAttack = incomingAttackerCount > 0;

  // Glow ring styles.
  // Priority tiers: (0) a candidate of the current target/choice prompt — the
  // lime outline is the only target signal (no label), so it outranks combat
  // rings; combat keeps its arrow/slide and ⚔ badge, (1) action I'm taking —
  // attacking / blocking, (2) passive imposed state — under attack,
  // (3) affordances offered — mana cost selection, activatable, tap undo,
  // (4) idle selection.
  let glowClass = "";
  if (isValidTarget) {
    glowClass = TARGET_MARK;
  } else if (isAttacking) {
    glowClass = ATTACK_RING;
  } else if (canAttackNow) {
    glowClass = ATTACK_MARK;
  } else if (isBlocking) {
    glowClass = BLOCK_RING;
  } else if (canBlockNow) {
    glowClass = BLOCK_MARK;
  } else if (isUnderAttack) {
    glowClass =
      "ring-2 ring-red-500 shadow-[0_0_14px_4px_rgba(220,38,38,0.55)]";
  } else if (isSelectedForBoardChoice && boardChoice) {
    glowClass = selectedBoardChoiceGlowClass(boardChoice.intent);
  } else if (isSelectableForBoardChoice && boardChoice) {
    glowClass = availableBoardChoiceGlowClass(boardChoice.intent);
  } else if (isSelectedForManaCost) {
    glowClass =
      "ring-2 ring-emerald-400 shadow-[0_0_14px_4px_rgba(52,211,153,0.55)]";
  } else if (isSelectableForManaCost) {
    glowClass =
      "ring-2 ring-emerald-300/70 shadow-[0_0_10px_3px_rgba(74,222,128,0.35)]";
  } else if (isActivatable && showActivationRings) {
    glowClass =
      "ring-2 ring-cyan-400 shadow-[0_0_14px_4px_rgba(34,211,238,0.55)]";
  } else if (isUndoableTap) {
    glowClass =
      "ring-1 ring-amber-400/40 shadow-[0_0_6px_1px_rgba(201,176,55,0.3)]";
  } else if (isSelected) {
    glowClass =
      "ring-2 ring-white shadow-[0_0_8px_2px_rgba(255,255,255,0.6)]";
  }

  // CR 707.2: A token-copy of a real card (Twinflame, Helm of the Host, or a
  // debug `CreateTokenCopy`) is `is_token` yet keeps `display_source = "Card"`,
  // so it renders pixel-identical to the printed permanent. Generic tokens
  // (Treasure, Goblin) already use distinct token art and need no provenance
  // badge. A token-copy remains a token even if the engine also includes it in
  // `copied_permanents`, so TOKEN takes precedence over COPY.
  // CR 613.2a + CR 707.2: COPY is reserved for a nontoken permanent whose live
  // Layer 1a copy effect appears in the engine-authored projection.
  // CR 708.2: the face-down guard covers both sources; surfacing either badge
  // would leak a hidden permanent's identity.
  const isTokenCopy =
    !obj.face_down && obj.is_token === true && obj.display_source !== "Token";
  const isNontokenCopy =
    !obj.face_down && obj.is_token !== true && isCopiedPermanent;

  // CR 306.5c: the engine already split the loyalty TOTAL out of the pill strip, so this site
  // classifies nothing — it renders the rows it is given, in the order it is given them.
  const counters = pillsOf(counterDisplay);

  // Tap opacity follows the selected style; tapGeometry owns all rotation angles.
  const tapBaseOpacity = (isCompactHeight || tapRotation === "mtga") && obj.tapped ? 0.85 : 1;
  // CR 702.26: Phased-out permanents render at 70% opacity (matching the
  // player-area phasing treatment in PlayerArea.tsx commit 4d6cfb506) so the
  // sky-blue tint reads as "ethereal" rather than overpowering the art.
  const tapOpacity = showPhasedOpacity ? Math.min(tapBaseOpacity, 0.7) : tapBaseOpacity;
  const isRotatedFull = obj.tapped;

  const attackSlide = isAttacking ? attackDirection * attackStep : 0;

  const handleClick = (e: React.MouseEvent) => {
    const pointerType = takePointerType(e);
    if (consumeDragClick(e)) return;
    if (longPressFired.current) { longPressFired.current = false; return; }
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
    if (onPrimaryClickOverride) {
      e.stopPropagation();
      onPrimaryClickOverride();
      return;
    }
    // Attached cards (Auras / Equipment / Fortifications) render as nested
    // <PermanentCard> inside their host's wrapper so they get full
    // click/hover/target handling for free. Without stopping propagation, a
    // click on an attachment would bubble to the host and `selectObject(host)`
    // would steal focus — preventing the player from selecting the Equipment
    // to activate Equip and reattach it. Stop the bubble so the attachment's
    // own intent (target / activate / select) wins cleanly.
    if (obj.attached_to !== null) e.stopPropagation();
    // A permanent and its attachments are each independently clickable in place
    // — the host by its face, an attached Equipment/Aura by its right-edge peek
    // (CR 301.5 / 303.4: an attachment is its own legal object). We deliberately
    // do NOT hijack an ambiguous click into the AttachmentFan here: direct
    // targeting must always work. When the peek is an awkward click target the
    // player can open the fan explicitly via the attachment badge instead of being
    // forced through it.
    // A PayCost TapCreatures prompt is mid-cost resolution — check before combat
    // mode so clicks land even when DeclareAttackers combat mode is active.
    if (isSelectableForBoardChoice && boardChoice) {
      if (isBoardChoiceImmediate(boardChoice)) {
        dispatchAction(buildBoardChoiceAction(boardChoice, [objectId]));
      } else {
        const maxSelection = boardChoiceMaxSelection(boardChoice);
        if (
          isSelectedForBoardChoice
          || maxSelection == null
          || selectedBoardChoiceIds.length < maxSelection
        ) {
          toggleSelectedCard(objectId);
        }
      }
    } else if (isSelectableForManaCost && tapCreatureCostChoice) {
      if (
        isSelectedForManaCost
        || selectedCardIds.length < tapCreatureCostChoice.count
      ) {
        toggleSelectedCard(objectId);
      }
    } else if (combatMode === "attackers" && waitingFor?.type === "DeclareAttackers") {
      if (isValidAttacker) toggleAttacker(objectId);
    } else if (combatMode === "blockers" && waitingFor?.type === "DeclareBlockers" && combatClickHandler) {
      combatClickHandler(objectId);
    } else if (equipTargetChoice?.valid_targets.includes(objectId)) {
      dispatchAction({
        type: "Equip",
        data: {
          equipment_id: equipTargetChoice.equipment_id,
          target_id: objectId,
        },
      });
    } else if (isValidTarget) {
      dispatchAction({ type: "ChooseTarget", data: { target: { Object: objectId } } });
    } else if (isActivatable) {
      // THE single authority for "what does a click on this bucket do"
      // (viewmodel/cardActionChoice.ts). Owns the CR 605.1a mana/non-mana
      // partition and the #506 confirmation gate; this site never re-derives it.
      const store = useGameStore.getState();
      const verdict = resolveObjectActivation(
        collectObjectActions(store.legalActionsByObject, objectId),
        store.gameState?.objects[objectId],
        { activatableObjectIds, manaTappableObjectIds },
        objectId,
      );
      switch (verdict.kind) {
        case "dispatch":
          dispatchAction(verdict.action);
          return;
        case "choose":
          setPendingAbilityChoice({ objectId, actions: verdict.actions });
          return;
        case "none":
          // Reachable only through the render→click staleness window: the ring
          // was painted from a bucket this click no longer sees. Doing nothing
          // is correct — and, as before, this branch does NOT fall through to
          // select/inspect, because the chain already committed to it.
          return;
        default: {
          // CLAUDE.md "exhaustive match without wildcard fallbacks": a new
          // ObjectActivation variant is a compile error here, never a silent drop.
          const _exhaustive: never = verdict;
          return _exhaustive;
        }
      }
    } else if (isUndoableTap) {
      dispatchAction({ type: "UntapLandForMana", data: { object_id: objectId } });
    } else if (attachmentsActionable) {
      // The host is not a legal choice, but one of its attachments is. Open
      // the full-card chooser rather than requiring a precise click on an
      // overlapping attachment peek. The fan derives every selectable card
      // from the engine's current legal-target set.
      //
      // Placed after the host's own target / activation / undo intent for the
      // same reason the affordance-set branch below is placed last: the premise
      // "the host is not a legal choice" is not something this branch can see.
      // During Priority `HumanResponseModel::ExactCandidates` publishes a fan for
      // EVERY activatable attachment, so the fan's existence says nothing about
      // the host — and while this sat above `isActivatable`, a creature with its
      // own ability was unreachable whenever an Aura or Equipment on it was also
      // activatable. The fan cannot stand in for the host either: it excludes the
      // host by design (`AttachmentFan.tsx`, `id !== host.id`), so the host's
      // ability had no path at all. Reported for Slumbering Keepguard under
      // Cooped Up, whose `{2}{W}` is legitimately activatable from the
      // battlefield — no engine defect required.
      showAttachmentFan();
    } else if (
      obj.attachments.some(
        (attachId) => activatableObjectIds.has(attachId) || manaTappableObjectIds.has(attachId),
      )
    ) {
      // The host offers nothing, but an attached Aura/Equipment/Fortification does
      // (CR 301.5 / CR 303.4 — it is its own object). Its only in-place affordance is
      // a ~22px peek deliberately rendered BELOW the host (attachmentPeekPx, zIndex
      // 5 - i), under the 44px touch-target floor. Fall through to the full-card
      // chooser. Same affordance sets the host's own ring uses, so this can never
      // offer what the board would not; placed LAST so it can never pre-empt the
      // host's target / activation / undo intent.
      //
      // Selection is set UNCONDITIONALLY, deliberately unlike the plain-click
      // fallback below which TOGGLES (`selectObject(isSelected ? null : objectId)`).
      // This branch always opens the fan, so a toggle would strand the fan open over
      // a host that just lost its white ring, its attachment expansion and its
      // exile-link expansion.
      selectObject(objectId);
      showAttachmentFan();
    } else if (isMobile) {
      inspectObjectSticky(objectId, undefined, undefined, undefined, undefined, hoverOwner(objectId), pointerType);
    } else {
      selectObject(isSelected ? null : objectId);
    }
  };

  const useArtCrop = battlefieldCardDisplay === "art_crop";
  const keywordStrip = permanentKeywordStrip(battlefieldCardDisplay, showKeywordStrip, keywordMarkers?.length ?? 0);
  const countedCorner = countBadge !== undefined && !(isRotatedFull && tapAngle === 90);
  // The keyword button cancels seat/row zoom; the label uses screen zoom.
  // Convert the strip's painted inner edge (plus its ring and a pixel) to label units.
  const copyLabelInset = countedCorner && keywordStrip
    ? `max(0.25rem, calc((${keywordStrip.badgeSize} * ${1 - KEYWORD_STRIP_GEOMETRY.leftOverlap} + 2px) / (var(--seat-zoom, 1) * var(--row-zoom, 1) * var(--screen-scale))))`
    : undefined;
  const tiltInset = holdsTapRoom && !isAttachment ? tapRestOverhangCss(useArtCropFace ? "--art-crop" : "--card", tapAngle, 1).inline : undefined;
  const highlightRadiusClass = useArtCrop ? "rounded-[6px]" : "rounded-lg";

  // ⧉ badge scales with the active card width var (same idiom as the keyword
  // strip / tap glyph) so it stays a corner affordance instead of covering
  // half of a small battlefield card.
  const attachmentBadgeInset = "calc(-0.625rem * var(--deco-scale, var(--screen-scale)))";
  const attachmentBadgeSize = useArtCrop
    ? "clamp(calc(20px * var(--deco-scale, var(--screen-scale))), calc(var(--art-crop-w) * 0.24), calc(26px * var(--deco-scale, var(--screen-scale))))"
    : "clamp(calc(20px * var(--deco-scale, var(--screen-scale))), calc(var(--card-w) * 0.22), calc(28px * var(--deco-scale, var(--screen-scale))))";
  const attachmentBadgeFontSize = useArtCrop
    ? "clamp(calc(12px * var(--deco-scale, var(--screen-scale))), calc(var(--art-crop-w) * 0.13), calc(14px * var(--deco-scale, var(--screen-scale))))"
    : "clamp(calc(12px * var(--deco-scale, var(--screen-scale))), calc(var(--card-w) * 0.12), calc(15px * var(--deco-scale, var(--screen-scale))))";

  const face = (
    <motion.div
      ref={cardRef}
      data-object-id={objectId}
      data-permanent-card={objectId}
      data-click-opens={onPrimaryClickOverride ? "" : undefined}
      // Keep the host from recapturing a mouse press on the attachment's peek.
      // Touch already delivers the tap to the attachment, so leave its press alone.
      {...(isAttachment ? { [OWNS_TAP_ATTRIBUTE]: "mouse" } : {})}
      data-fan={obj.attachments.length > 1 && attachmentsExpanded ? "true" : undefined}
      data-fan-reserve={fanReserve || undefined}
      data-fan-down={fanDown ? "" : undefined}
      data-object-incarnation={obj.incarnation ?? 0}
      data-tap-angle={isRotatedFull ? tapAngle : undefined}
      data-permanent-count-anchor={countBadge === "fan" ? countBadge : countBadge?.kind}
      {...(touchableRef ? { [UN_TOUCH_ATTRIBUTE]: objectId, [UN_TOUCH_INCARNATION_ATTRIBUTE]: touchableRef.incarnation } : {})}
      data-grouped-ids={coveredIds && coveredIds.length > 1 ? coveredIds.join(" ") : undefined}
      data-grouped-occurrences={coveredIds?.map((id) => {
        const member = gameObjects?.[id];
        return member ? `${id}:${member.incarnation ?? 0}` : null;
      }).filter((token) => token !== null).join(" ") || undefined}
      data-card-hover
      // Reduced motion has no layout projection, so a newly arrived permanent paints at full size.
      // A melded permanent is another card than the one whose id it keeps: its tile stands in its place at once,
      // open to clicks there, rather than glide over from that card's.
      layoutId={reduceMotion ? undefined : `permanent-${objectId}${obj.merge_kind === "Meld" ? "-meld" : ""}`}
      // The class keeps the veil: a shared-layout projection resets an inline
      // visibility, and a landing veils the card just after it mounts.
      className={`permanent-card-face relative inline-flex w-fit cursor-pointer overflow-visible rounded-lg self-end select-none${useArtCrop ? " permanent-card-art-crop" : ""}${countBadge ? " permanent-card-counted" : ""}${isVeiledByAnimation || flightHidden ? " invisible" : ""}`}
      style={{
        // A small tilt's corners reach into the row beside it, and that row's layer (z-10) would take their clicks.
        zIndex: attachmentsLifted ? HOVERED_ATTACHMENT_HOST_Z_INDEX : isHovered ? HOVERED_CARD_Z_INDEX : isAttacking ? 50 : isRotatedFull && tapAngle <= 45 ? TILTED_CARD_Z_INDEX : undefined,
        visibility: isVeiledByAnimation || flightHidden ? "hidden" : undefined,
        transformOrigin: "center center",
        // A tapped permanent on the board takes the room its tilt paints into on the inline axis (its own slot grows, untapped cards
        // keep theirs); the row reserves the block axis once for all its cards so tapped and untapped cards keep one baseline.
        // Attachments are positioned by their host.
        marginInline: tiltInset,
        // A host whose attachments were fanned out on demand (selected, or a choice among them) also takes the room the fan
        // peeks into past its right edge, so it cannot cover the next permanent.
        ...(fanReserve > 0 && !fanDown
          ? {
            marginRight: `calc(${fanReserve}px * var(--deco-scale, var(--screen-scale)) + ${tiltInset ?? "0px"})`,
          }
          : {}),
        marginBottom: roomBelowPx > 0 ? `calc(${roomBelowPx}px * var(--deco-scale, var(--screen-scale)))` : undefined,
      }}
      initial={replacesPileTile ? false : undefined}
      animate={{
        rotate: declarativeRotate,
        opacity: tapOpacity,
        y: movesWithPile ? 0 : lungeY ?? attackSlide,
        scale: movesWithPile ? 1 : lungeScale ?? 1,
      }}
      // A turn with no tap event would still sweep the fan sideways after its side room went.
      transition={fanDown ? { ...cardTransition, rotate: { duration: 0 } } : cardTransition}
      {...clickHandlers}
      onClick={handleClick}
      {...longPressHandlers}
      onPointerEnter={handlePointerEnter}
      onPointerOut={handlePointerOut}
      onPointerLeave={handlePointerLeave}
    >
      {isAttacking && <AttackArrow upward={attackDirection < 0} reachPx={attackRoom - attackStep} />}
      {tapFlashActive && expiredTapFlash !== tapEdge?.sequence && (
        <motion.div
          key={`tap-flash-${tapEdge?.sequence}`}
          data-tap-flash
          aria-hidden
          className="pointer-events-none absolute inset-0 z-[70] rounded-lg bg-white"
          initial={{ opacity: 0.75 }}
          animate={{ opacity: 0 }}
          transition={{ duration: 0.3 * (tapEdge?.pace ?? effectPace), ease: "easeOut" }}
        />
      )}
      {isManaPaymentPreviewSource && (
        <div
          aria-hidden
          data-live-mark=""
          className="pointer-events-none absolute inset-0 z-[70] rounded-lg outline outline-2 outline-orange-400 shadow-[0_0_12px_3px_rgba(251,146,60,0.55)]"
        />
      )}
      {/* Attachments stagger out to the right of the host with their right
          edge peeking past the host's right edge. The recursive PermanentCard
          render gives each attachment full click/hover/target handling for
          free, mirroring how an Aura/Equipment behaves anywhere else on the
          battlefield.

          Card 0 (innermost) is closest to the host with the smallest peek;
          subsequent cards shift further right so each one's right edge is
          visible past the previous one. z-index counts DOWN from a value
          below the host's z-10 so attachments stay tucked behind the host
          face. While the host or one of its attachment descendants is
          hovered, lift only the outer permanent tree above sibling
          permanents; internal host/attachment ordering stays unchanged. */}
      {renderableAttachmentIds.map((attachId, i) => {
        const peekPx = attachmentPeekPx(i);
        return (
          <div
            key={attachId}
            data-attach-peek={peekPx}
            className="absolute top-0"
            style={{
              left: "100%",
              // There is no remaining inline space at left:100%. An auto
              // width lets the image's max-width:100% shrink a full-card
              // attachment to its borders. Give it the row's face width.
              width: useArtCrop ? undefined : "var(--card-w)",
              transform: `translateX(calc(-100% + ${peekPx}px * var(--deco-scale, var(--screen-scale))))`,
              zIndex: 5 - i,
            }}
          >
            <PermanentCard
              objectId={attachId}
              attachmentsLiftedByAncestor={attachmentsLifted}
              attachmentRenderPath={[...attachmentRenderPath, objectId]}
              statusMemberIds={null}
            />
            <AttachmentTypeBadge attachId={attachId} />
          </div>
        );
      })}
      {hiddenAttachmentCount > 0 && (
        <button
          type="button"
          data-live-mark=""
          {...{ [ATTACHMENT_CONTROL_ATTRIBUTE]: "true" }}
          className="game-deco-chrome absolute -right-3 top-6 z-30 flex h-6 min-w-6 items-center justify-center rounded-full bg-amber-300 px-1.5 text-[11px] font-black leading-none text-amber-950 ring-2 ring-amber-950/80 shadow transition-transform hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white"
          title={t("permanent.hiddenAttachmentsAria", { count: hiddenAttachmentCount })}
          aria-label={t("permanent.hiddenAttachmentsAria", { count: hiddenAttachmentCount })}
          style={KEEP_DECO_TAP_SIZE}
          onPointerDown={(event) => event.stopPropagation()}
          onClick={openAttachmentFan}
        >
          +{hiddenAttachmentCount}
        </button>
      )}

      {/* Exile ghosts — cards held in exile by this permanent, peeking from below */}
      {visibleExileLinks.map((exiledId, i) => (
        <ExileGhostCard
          key={exiledId}
          objectId={exiledId}
          offset={(i + 1) * EXILE_GHOST_OFFSET_PX}
        />
      ))}
      {hiddenExileCount > 0 && (
        <div
          data-live-mark=""
          className="game-deco-chrome pointer-events-none absolute left-8 z-30 flex h-6 min-w-6 items-center justify-center rounded-full bg-purple-300 px-1.5 text-[11px] font-black leading-none text-purple-950 ring-2 ring-purple-950/80 shadow"
          // The badge's own zoom (game-deco-chrome) scales this offset with it.
          style={{ bottom: `-${(visibleExileLinks.length + 1) * EXILE_GHOST_OFFSET_PX}px` }}
          title={t("permanent.hiddenExileCards", { count: hiddenExileCount })}
          aria-label={t("permanent.hiddenExileCards", { count: hiddenExileCount })}
        >
          +{hiddenExileCount}
        </div>
      )}

      {/* Main card — art crop or full card based on preference */}
      {useArtCrop ? (
        <div className="relative z-10 rounded-lg">
          <ArtCropCard objectId={objectId} foilHidden={isVeiledByAnimation || flightHidden} keepsFace />
          <PhasingDecoration phasedOut={isPhasedOut} cue={phaseCue} />
          <BlockedAbilitiesBadge obj={obj} />
        </div>
      ) : (
        <>
          <div className="relative z-10 rounded-lg overflow-hidden">
            <CardImage battlefieldTile tileFace={tileFaceOf(obj)} cardName={imgName} faceIndex={imgFace} oracleId={imgOracleId} faceName={imgFaceName} ownerPrinting={ownerPrinting} foilObjectId={objectId} heldPictureOf={objectId} foilHidden={isVeiledByAnimation || flightHidden} size="small" labelsName unimplementedMechanics={obj.unimplemented_mechanics} colors={displayColors} isToken={obj.display_source === "Token"} tokenFilters={obj.display_source === "Token" ? tokenFiltersForObject(obj) : undefined} tokenImageRef={obj.token_image_ref} oracleText={obj.display_source === "Token" ? obj.token_rules_text : undefined} sleeve={sleeve} faceDown={renderCardBack} faceDownCause={obj.face_down ? obj.face_down_cause : undefined} />
            <PhasingDecoration phasedOut={isPhasedOut} cue={phaseCue} />
          </div>

          {/* P/T box for creatures */}
          {ptDisplay && (
            <PTBox
              ptDisplay={ptDisplay}
              position={obj.loyalty != null ? "left" : "right"}
              ptSources={ptSources}
              basePower={obj.base_power}
              baseToughness={obj.base_toughness}
            />
          )}

          {/* Damage overlay for non-creatures only (creatures use P/T box) */}
          {!ptDisplay && obj.damage_marked > 0 && (
            <div className="game-scaled-chrome absolute inset-x-0 bottom-0 z-20 flex h-6 items-center justify-center rounded-b-lg bg-red-600/60 text-xs font-bold text-white">
              -{obj.damage_marked}
            </div>
          )}

          {obj.loyalty != null && (
            <LoyaltyBadge
              amount={obj.loyalty}
              kind="total"
              isUnbounded={isUnbounded(counterDisplay.loyalty)}
              size="battlefield"
              className="game-scaled-chrome absolute bottom-0 right-0 z-30"
              style={{ position: "absolute" }}
            />
          )}

          {/* Under-attack badge — ⚔×N in top-left. A single attacker shows
              just ⚔ (the ring carries the count of 1 well enough); multiple
              attackers show the count so gang-attack lethality is parseable
              at a glance. */}
          {isUnderAttack && (
            <div
              data-live-mark=""
              className={`absolute left-1 top-1 z-20 flex items-center gap-0.5 rounded bg-red-700/85 px-1 py-0.5 text-[10px] font-bold text-white shadow${countedCorner ? " tabular-nums" : ""}`}
              style={{
                zoom: "var(--screen-scale)",
                left: countedCorner ? "var(--permanent-count-sword-left)" : undefined,
              }}
              title={t("permanent.underAttack", { count: incomingAttackerCount })}
            >
              <span aria-hidden>⚔</span>
              {incomingAttackerCount > 1 && <span>×{incomingAttackerCount}</span>}
            </div>
          )}

          <BlockedAbilitiesBadge obj={obj} />

          {/* Top-right overlay stack: counter badges kept clear of the
              bottom-right P/T box. */}
          <div className="game-scaled-chrome absolute right-0.5 top-0.5 z-[60] flex flex-col items-end gap-0.5">
            {counters.map((row) => {
              const type = row.counter;
              const iconClass = counterIconClass(type);
              // CR 733.2a / CR 701.34a: an accepted counter-growth loop pumps this
              // counter unboundedly — render ∞ instead of the (still-finite) real count.
              const unbounded = isUnbounded(row);
              return (
                <CounterTooltip
                  key={type}
                  type={type}
                  count={row.count}
                  isUnbounded={unbounded}
                >
                  <span
                    className={`flex items-center gap-0.5 rounded px-1 text-[10px] font-bold text-white ${COUNTER_COLORS[type] ?? "bg-purple-600"}`}
                  >
                    {iconClass && (
                      <ManaFontIcon
                        iconClass={iconClass}
                        fallbackText=""
                        label={formatCounterType(type)}
                      />
                    )}
                    {formatCounterType(type)} {unbounded ? "∞" : `x${row.count}`}
                  </span>
                </CounterTooltip>
              );
            })}
          </div>

        </>
      )}

      {/* The engine's rows include public keywords on face-down permanents. */}
      {keywordStrip && keywordMarkers && (
        <KeywordStrip
          cardName={obj.face_down ? t("card.faceDownName") : obj.name}
          keywords={keywordMarkers}
          objectId={objectId}
          memberIds={keywordMemberIds}
          badgeSize={keywordStrip.badgeSize}
          availableHeight={keywordStrip.availableHeight}
          counted={countBadge !== undefined}
        />
      )}
      {statusMemberIds !== null && (
        <PermanentStatuses
          object={obj}
          memberIds={statusMemberIds}
          display={battlefieldCardDisplay}
          nameFontSize={useArtCrop ? artCropNameFontSize(isCompactHeight) : undefined}
          ptInset={ptDisplay ? (useArtCrop ? ART_CROP_PT_INSET : FULL_CARD_PT_INSET) : undefined}
          keywordSize={keywordStrip?.badgeSize}
        />
      )}

      {hasSummoningSickness && (
        <SummoningSicknessOverlay variant={useArtCrop ? "artCrop" : "fullCard"} />
      )}

      {/* Tapped indicator: a light wash + a centered tap glyph. The glyph
          counter-rotates by the card's tap angle so it reads upright even when
          the whole card is turned 90°. */}
      {obj.tapped && !obj.face_down && (
        <div
          aria-hidden
          className="pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-lg bg-white/20"
        >
          <ManaFontIcon
            iconClass="ms-tap"
            fallbackText=""
            className="text-white/90 drop-shadow-[0_1px_4px_rgba(0,0,0,0.95)]"
            style={{
              fontSize: useArtCrop
                ? "clamp(16px, calc(var(--art-crop-w) * 0.42), calc(40px * var(--screen-scale)))"
                : "clamp(20px, calc(var(--card-w) * 0.4), calc(56px * var(--screen-scale)))",
              transform: `rotate(${-tapAngle}deg)`,
            }}
          />
        </div>
      )}

      <AbilityChoiceRing objectId={objectId} coveredIds={coveredIds} radiusClass={highlightRadiusClass} />

      {pileRingClass && (
        <div
          aria-hidden
          data-pile-ring=""
          data-live-mark=""
          className={`pointer-events-none absolute inset-[-3px] z-30 rounded-xl ${pileRingClass}`}
        />
      )}

      {glowClass && !(pileRingClass && COMBAT_MARKS.has(glowClass)) && !choosing && (
        <div
          aria-hidden
          data-card-affordance-highlight="true"
          data-live-mark=""
          className={`pointer-events-none absolute inset-0 z-30 ${highlightRadiusClass} ${glowClass}`}
        />
      )}

      {waitingFor?.type === "RemoveCountersChoice" && (isRemovalRowHighlighted || (renderCardBack && isRemovalCandidate)) && (
        <div
          data-live-mark=""
          data-removal-highlight={isRemovalRowHighlighted ? "" : undefined}
          className={`pointer-events-none absolute inset-0 z-40 ${highlightRadiusClass} ${isRemovalRowHighlighted ? "border-2 border-white" : ""}`}
        >
          {renderCardBack && isRemovalCandidate && (
            <span className="absolute bottom-1 left-1 rounded bg-gray-950 px-1.5 py-0.5 text-xs font-bold text-white">
              {t("priorZoneChoices.object", { id: objectId })}
            </span>
          )}
        </div>
      )}

      {isSelectableForBoardChoice && boardChoice && (
        // Selected cards get a checkmark + solid, white-ringed badge; eligible-
        // but-unselected cards get the same opaque label, so the current
        // selection is unambiguous and the badge reads as a toggle.
        <div
          data-live-mark=""
          style={{ zoom: "var(--screen-scale)" }}
          className={`pointer-events-none absolute ${isUnderAttack ? "right-1 top-7" : "right-1 top-1"} z-40 rounded ${boardChoiceBadgeClass(boardChoice.intent)} px-1.5 py-0.5 text-[9px] font-black uppercase leading-none tracking-normal shadow-[0_1px_4px_rgba(0,0,0,0.75)] ${isSelectedForBoardChoice ? "ring-1 ring-white/90" : "ring-1 ring-black/70"}`}
        >
          {isSelectedForBoardChoice ? `✓ ${t(`permanent.boardChoiceBadges.${boardChoice.intent}`)}` : t(`permanent.boardChoiceBadges.${boardChoice.intent}`)}
        </div>
      )}

      {/* CR 707.2: provenance badge for card-art token copies and nontoken
          permanents under copy effects. Stays visible while the card is a valid
          target — the lime outline marks the candidate — and shifts down under
          attack to clear the ⚔ badge. */}
      {(isTokenCopy || isNontokenCopy) && (
        <div
          style={{
            zoom: "var(--screen-scale)",
            ...(countedCorner && { left: copyLabelInset }),
          }}
          className={`pointer-events-none absolute left-1 ${isUnderAttack || countedCorner ? "top-7" : "top-1"}${countedCorner ? " permanent-counted-copy-label" : ""} z-20 rounded bg-indigo-600/90 px-1 py-0.5 text-[9px] font-black uppercase leading-none tracking-wide text-white ring-1 ring-black/60 shadow-[0_1px_4px_rgba(0,0,0,0.6)]`}
          title={t(isTokenCopy ? "permanent.tokenTooltip" : "permanent.copyTooltip")}
        >
          {t(isTokenCopy ? "permanent.token" : "permanent.copy")}
        </div>
      )}

      {/* Debug-panel preview highlight — fuchsia neon ring + animated pulse.
          Triggered when an ObjectSelect option in the debug panel is hovered
          (`debugHighlightedObjectId` state). Deliberately loud and visually
          unrelated to seat/turn/attack/target treatments so it never reads
          as part of the normal game UI. `pointer-events-none` keeps it from
          intercepting clicks/hovers on the card beneath. */}
      {isDebugHighlighted && (
        <div
          aria-hidden
          data-live-mark=""
          className="pointer-events-none absolute inset-[-4px] z-40 rounded-xl ring-4 ring-fuchsia-400 shadow-[0_0_22px_6px_rgba(232,121,249,0.7),inset_0_0_18px_4px_rgba(232,121,249,0.45)] animate-pulse"
        />
      )}

      {/* The explicit route into the fan, and the ONLY one once the host's own
          click belongs to the host (see the `attachmentsActionable` branch). The
          `+N` control above covers the collapsed case and this covers the
          expanded one — `attachmentsExpanded` is the same predicate `+N` is
          derived from, so the two are complementary by construction and exactly
          one entry point renders in every state.
          Was `length === 1`, which left a host with SEVERAL expanded attachments
          with no entry point at all — the state Priority produces, because
          `attachmentsActionable` is itself one of the disjuncts that expands the
          stack, and each attachment is then reachable only through a ~22px peek
          rendered behind the host face.
          Two states the gate deliberately leaves without a control, so the
          "complementary" claim above is not unconditional: with no attachments
          neither renders and none is needed, and on a NESTED host the button is
          painted inside the peek wrapper's `zIndex: 5 - i` and so sits under the
          parent's card face, focus ring included — the working fallback there is
          that host's OWN peek, which opens a fan keyed to it, and since a fan
          lists a host plus its direct children that is one hop per level and
          therefore enough.
          The size is left exactly as it was, deliberately. This control is now
          the pointer route where the host's own click used to open the fan, and
          at `clamp(20px, …, 28px)` it is under the 44px floor the branch above
          cites — but 44px is not reachable here. Battlefield cards sit in an
          8px gap (`BattlefieldRow.tsx:176`, `const gap = 8`) and `--card-base`
          floors at 3.5rem, so the corner badge already overhangs the
          gap; growing outward to 44px would put ~26px over the NEIGHBOUR's face
          at `z-40` and steal its clicks, and growing inward would swallow most
          of a 56px card — either way re-creating, in miniature, the click theft
          this branch exists to undo. A sub-44px target that takes only its own
          corner is the better trade; the floor needs a layout-level answer. */}
      {/* Gated on the projected count, not on `obj.attachments`: the control
          opens a fan built from the projection, so if the engine published no
          membership there is nothing behind the badge to show. */}
      {attachmentFanCardCount > 0 && attachmentsExpanded && (
        <button
          type="button"
          data-live-mark=""
          {...{ [ATTACHMENT_CONTROL_ATTRIBUTE]: "true" }}
          className="absolute z-40 flex items-center justify-center rounded-full bg-black/90 leading-none text-amber-200 ring-2 ring-amber-200/80 shadow-[0_2px_8px_rgba(0,0,0,0.65)] transition-transform hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white"
          style={{
            top: attachmentBadgeInset,
            left: attachmentBadgeInset,
            width: attachmentBadgeSize,
            height: attachmentBadgeSize,
            fontSize: attachmentBadgeFontSize,
            ...KEEP_TAP_SIZE,
          }}
          title={t("permanent.viewAttachmentsFor", { count: attachmentFanCardCount, name: obj.name })}
          aria-label={t("permanent.viewAttachmentsFor", { count: attachmentFanCardCount, name: obj.name })}
          onPointerDown={(event) => event.stopPropagation()}
          onClick={openAttachmentFan}
        >
          <span aria-hidden>⧉</span>
        </button>
      )}
      {controlGlow && <span key={controlGlow.key} aria-hidden data-live-mark="" className="control-glow" ref={controlGlow.start} style={controlGlow.style} />}
      {canBlockNow && !onPrimaryClickOverride && (
        <BlockDrag ref={blockDragRef} objectId={objectId} />
      )}
    </motion.div>
  );
  if (!countBadge || countBadge === "fan") return face;
  return (
    <div className="permanent-count-slot relative flex self-end"
      style={permanentCountSlotStyle(battlefieldCardDisplay, isRotatedFull ? tapAngle : 0, tiltInset, countBadge.value)}>
      {face}
      <PermanentCountBadge {...countBadge} />
    </div>
  );
});

const SummoningSicknessOverlay = memo(function SummoningSicknessOverlay({ variant }: { variant: "artCrop" | "fullCard" }) {
  return (
    <div
      aria-hidden
      data-summoning-sickness-underwater="true"
      className={`summoning-sickness-underwater summoning-sickness-underwater--${variant}`}
    />
  );
});

/**
 * Subtype glyph badge rendered as a circular pill in the top-right of an
 * attached card's peek. Sits where the mana pips would normally be so the
 * player gets a clear "this is an Aura / Equipment / Fortification" hint
 * without parsing the title bar.
 *
 * The badge is sized + colored to read unmistakably as a UI label rather
 * than a sliver of card frame: bright amber on near-black with a sharp
 * ring + drop shadow, and slightly larger than typical inline badges so
 * the glyph is recognizable at a glance.
 *
 * Hidden when the card has no recognized attachment subtype (defensive —
 * current MTG only attaches via Aura / Equipment / Fortification).
 */
const AttachmentTypeBadge = memo(function AttachmentTypeBadge({ attachId }: { attachId: number }) {
  const subtypes = useGameStore((s) => s.gameState?.objects[attachId]?.card_types.subtypes);
  if (!subtypes) return null;
  const glyph = attachmentTypeGlyph(subtypes);
  if (!glyph) return null;
  return (
    <span
      aria-hidden
      style={{ zoom: "var(--deco-scale, var(--screen-scale))" }}
      data-attachment-type-badge
      // pointer-events-none so the badge doesn't intercept clicks/hovers on
      // the underlying PermanentCard — events must continue to reach the
      // card's own handlers for targeting/selection/preview.
      className="pointer-events-none absolute right-0.5 top-0.5 z-30 flex h-5 w-5 items-center justify-center rounded-full bg-gradient-to-b from-amber-400 to-amber-600 text-[12px] font-bold leading-none text-amber-950 ring-2 ring-amber-200/80 shadow-[0_2px_4px_rgba(0,0,0,0.6),inset_0_1px_1px_rgba(255,255,255,0.5)]"
    >
      {glyph}
    </span>
  );
});

interface ExileGhostCardProps {
  objectId: number;
  offset: number;
}

const ExileGhostCard = memo(function ExileGhostCard({ objectId, offset }: ExileGhostCardProps) {
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);
  const sleeve = useObjectBack(objectId);
  const { handlers: hoverHandlers } = useCardHover(objectId);
  const battlefieldCardDisplay = usePreferencesStore((s) => s.battlefieldCardDisplay);
  const flightHidden = useFlightVeil(objectId, "Exile");
  const controllerIdentity = useGameStore(
    (s) => obj && s.gameState?.players?.find((p) => p.id === obj.controller)?.commander_color_identity,
  );

  if (!obj) return null;

  const isLand = obj.card_types.core_types.includes("Land");
  const displayColors = getCardDisplayColors(
    obj.color,
    isLand,
    obj.card_types.subtypes,
    obj.available_mana_pips,
    controllerIdentity || undefined,
  );
  const { name: imgName, faceIndex: imgFace, oracleId: imgOracleId, faceName: imgFaceName, ownerPrinting } = cardImageLookup(obj);
  const useArtCrop = battlefieldCardDisplay === "art_crop";

  return (
    <div
      data-exile-ghost={objectId}
      className="absolute z-0 cursor-default opacity-70"
      style={{ bottom: `calc(-${offset}px * var(--deco-scale, var(--screen-scale)))`, left: `calc(${offset}px * var(--deco-scale, var(--screen-scale)))`, visibility: flightHidden ? "hidden" : undefined }}
      {...hoverHandlers}
    >
      {/* Purple exile tint */}
      <div className="absolute inset-0 z-10 rounded-lg bg-purple-600/30 pointer-events-none" />
      {useArtCrop ? (
        <ArtCropCard objectId={objectId} foilHidden={flightHidden} />
      ) : (
        <CardImage battlefieldTile cardName={imgName} faceIndex={imgFace} oracleId={imgOracleId} faceName={imgFaceName} ownerPrinting={ownerPrinting} foilObjectId={objectId} foilHidden={flightHidden} size="small" colors={displayColors} isToken={obj.display_source === "Token"} tokenFilters={obj.display_source === "Token" ? tokenFiltersForObject(obj) : undefined} tokenImageRef={obj.token_image_ref} oracleText={obj.display_source === "Token" ? obj.token_rules_text : undefined} sleeve={sleeve} faceDown={obj.face_down} faceDownCause={obj.face_down_cause} />
      )}
    </div>
  );
});

/** Two sharp chevrons pointing out of the attacking card's leading edge, under the card's face. They reach up to a third of the card
 * past it, but no further than the room left in front of the stepped card (`reachPx`: to the line between the seats, or to a card in
 * the next line of a wrapped row), so they cross into another seat or over another card only by the short floor that keeps them
 * readable when there is no room at all. */
function AttackArrow({ upward, reachPx }: { upward: boolean; reachPx: number }) {
  const gradientId = `attack-arrow-${useId()}`;
  const reduceMotion = useReducedMotion();
  const quality = usePreferencesStore((s) => s.vfxQuality);
  const animateEnergy = !reduceMotion && quality !== "minimal";
  // Unmeasured, or nothing in the way: the full reach.
  const reach = Number.isFinite(reachPx) ? `clamp(12%, ${Math.max(0, reachPx)}px, 34%)` : "34%";
  return (
    <motion.div
      aria-hidden
      data-attack-arrow={upward ? "up" : "down"}
      data-row-overlay=""
      className={`pointer-events-none absolute inset-x-[4%] z-0 ${upward ? "bottom-[94%]" : "top-[94%]"}`}
      initial={{ opacity: 0, scaleY: reduceMotion ? 1 : 0.72 }}
      animate={{ opacity: 1, scaleY: 1 }}
      style={{ transformOrigin: upward ? "bottom" : "top", [upward ? "top" : "bottom"]: `calc(-1 * ${reach})` }}
      transition={{ duration: 0.2, ease: "easeOut" }}
    >
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" className={`block h-full w-full overflow-visible ${upward ? "" : "rotate-180"}`}>
        <defs>
          <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stopColor="#ffe7d1" stopOpacity="0.9" />
            <stop offset="0.35" stopColor="#fb923c" stopOpacity="0.55" />
            <stop offset="1" stopColor="#c2410c" stopOpacity="0" />
          </linearGradient>
        </defs>
        <path d="M4 62 L50 4 L96 62 L96 81 L50 28 L4 81 Z" fill={`url(#${gradientId})`} />
        <path d="M20 90 L50 52 L80 90 L80 100 L50 68 L20 100 Z" fill={`url(#${gradientId})`} opacity="0.45" />
        <path
          d="M4 62 L50 4 L96 62"
          fill="none"
          stroke="#fdba74"
          strokeWidth="1.5"
          strokeLinejoin="miter"
          vectorEffect="non-scaling-stroke"
        />
        {animateEnergy && (
          <motion.path
            d="M4 62 L50 4 L96 62"
            fill="none"
            stroke="#fff7ed"
            strokeWidth="2"
            vectorEffect="non-scaling-stroke"
            pathLength={1}
            strokeDasharray="0.22 0.78"
            animate={{ strokeDashoffset: [1, 0], opacity: [0, 0.8, 0] }}
            transition={{ duration: 0.7, repeat: Infinity, repeatDelay: 2, ease: "linear" }}
          />
        )}
      </svg>
    </motion.div>
  );
}
