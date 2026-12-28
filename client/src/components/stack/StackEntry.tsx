import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { CARD_HOVER_EXEMPT_ATTRIBUTE, elementInCardHover, elementInCardPreview } from "../../utils/cardHoverProbe.ts";
import {
  useCallback, useContext, useEffect, useId, useLayoutEffect, useRef, useState, useSyncExternalStore, type CSSProperties, type FocusEvent, type KeyboardEvent, type ReactNode,
} from "react";
import { StackPanelLeavingContext } from "./stackPanelLeaving.ts";

import { AnimatePresence, motion, useIsPresent, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";

import { CardArtFallback } from "../card/CardArtFallback.tsx";
import { UnimplementedMechanicsBadge } from "../card/UnimplementedMechanicsBadge.tsx";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { stackEntryPicture, stackEntrySourceName } from "./stackEntryPicture.ts";
import { useFlightVeil } from "../../hooks/useFlightVeil.ts";
import { useIsMobile } from "../../hooks/useIsMobile.ts";
import { useClickPointerType } from "../../hooks/useClickPointerType.ts";
import { useLongPress } from "../../hooks/useLongPress.ts";
import { useLocalizedCardContent } from "../../hooks/useLocalizedCardContent.ts";
import { CardTextReference } from "../card/CardTextReference.tsx";
import { useOwnSeat } from "../../hooks/useOwnSeat.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { getWaitingForObjectChoiceIds } from "../../viewmodel/gameStateView.ts";
import { formatStackAbilityKind } from "../../utils/formatStackAbilityKind.ts";
import { renderDescription } from "../../utils/description.ts";
import { stackEntryDescription } from "../../utils/stackEntryDescription.ts";
import { useCopyPeel } from "./useCopyPeel.ts";
import { triggerArrival } from "./triggerArrival.ts";
import { getTargetsIllegalCuesSnapshot, subscribeTargetsIllegalCues } from "../../animation/targetsIllegalCues.ts";
import { StackCallout } from "./StackCallout.tsx";
import { TargetsIllegalMark } from "./TargetsIllegalMark.tsx";
import { tabbableElements, tabStopAfter } from "../ui/focusTarget.ts";
import {
  stackCalloutFontPx, stackCalloutWidthPx, stackFanStepPx, stackNameTagFontPx, stackNameTagHitHeightPx, stackNameTagHitTopPx,
  stackNameTagMaxWidthInRowPx, stackNameTagMaxWidthStyle, stackNameTagPadXPx, stackNameTagPillHeightPx, stackNameTagPillOffsetPx,
  stackNameTitleFontPx, stackTargetsChipHeightPx, stackChipFontPx, stackCopyTagTopPx, stackCornerBadgeStyle, stackCopyBadgeColumnBottomPx,
  stackCalloutToggleBox, stackCalloutToggleHitBox, stackNameTagLeftPx, stackSpellTargetsLeftPx, stackSpellTargetsRightInsetPx, stackToggleClearRightPx, STACK_NAME_TAG_LEFT_PX, STACK_TIGHT_PAD_X_PX,
} from "./stackLayout.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { ManaCostPips } from "../mana/ManaCostPips.tsx";
import { CastingBadge } from "./CastingBadge.tsx";
import { ControllerNamePill } from "./ControllerNamePill.tsx";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { PopoverMenu } from "../menu/PopoverMenu.tsx";
import { YieldMuteIcon } from "./YieldMuteIcon.tsx";
import { TriggerContextLabel } from "./TriggerContextLabel.tsx";
import { RichLabel } from "../mana/RichLabel.tsx";
import type {
  GameState,
  ObjectId,
  StackEntry as StackEntryType,
  StackEntryDisplay,
  StackPaidFactView,
} from "../../adapter/types.ts";

interface StackEntryProps {
  entry: StackEntryType;
  index: number;
  /** Laid out as the card drawn last in the pile; the Next badge also needs it live. */
  isTop: boolean;
  /** Set on a held picture: read its face from this state, and behave as departed. */
  heldState?: GameState;
  /** True while the held picture is drawn with an empty live stack (the panel stays for the hold). */
  heldStackEmpty?: boolean;
  /** Failed members of this live group entry, which shows the mark for them. */
  failedMemberIds?: readonly ObjectId[];
  isPending?: boolean;
  /** An ability whose text and controls show in the callout beside the panel (the active entry). */
  calloutOpen?: boolean;
  /** The panel's side the callout prefers: its board side. */
  calloutSide?: "left" | "right";
  cardSize: { width: number; height: number };
  style?: CSSProperties;
  onHoverChange?: (hovered: boolean) => void;
  /**
   * The pointer moved from the card onto a control of its own (its bolt tab) before a covered
   * card's hover rest ended: the rest stops. Returns whether one was waiting, so the hover is
   * reported again when the pointer comes back to the card.
   */
  onHoverRestCancel?: () => boolean;
  /** Keyboard focus is independent of pointer hover, including portal return. */
  onFocusChange?: (focused: boolean) => void;
  /**
   * Pacing multiplier for the stagger delay, sourced from the engine's
   * StackPressure (see utils/stackPressure.ts). 1.0 = Normal, 0 = Instant
   * (mount animation skipped). Defaults to 1.0 so callers that haven't
   * plumbed pressure keep the prior behavior.
   */
  pacingMultiplier?: number;
  /** Whether a new copy may fly in: the pile's decision, from the true stack depth. */
  copyFlights?: boolean;
  /**
   * Engine-authored coalesce count (from `stack_display_groups`). When > 1,
   * renders a ×N badge on the representative card. Defaults to 1 so callers
   * that don't proxy group data keep the prior per-entry rendering.
   */
  groupCount?: number;
  /**
   * A temporary row for a copy that is about to join its group: it leaves in
   * place, with no exit slide or fade, while the pile's layout motion closes its slot.
   */
  joinsGroup?: boolean;
  /**
   * The engine-selected object identity for a compact coalesced group. The
   * visible card remains `entry`; choice membership and dispatch use this id.
   */
  choiceObjectId?: ObjectId;
  /** All object identities represented by a compact group. */
  groupedObjectIds?: ObjectId[];
  /** Entries whose targets were all illegal, which `groupCount` already leaves out. */
  failedIds?: ReadonlySet<ObjectId>;
  details?: StackEntryDisplay;
  /** Touch/pen inspection pins this entry's target arcs, independently of hover. */
  onTap?: () => void;
  /** Escape on the card or in its bubble: shut the bubble until it is asked for again. */
  onDismissCallout?: () => void;
  /**
   * A click or tap on the card, by any pointer, or the mouse arriving on the card itself (not
   * on its bolt tab): asks for its bubble again after Escape.
   */
  onAskCallout?: () => void;
  /**
   * The bolt tab opened this entry's bubble: it shows ahead of the focused or hovered entry's
   * until another entry is asked for, without moving focus.
   */
  onClaimCallout?: () => void;
  /** Touch screens up to an iPad's width (`STACK_TOGGLE_ROOM_QUERY`): the bolt gets its full
   *  44px touch target and the name tag moves in beside it. */
  toggleRoom?: boolean;
  /**
   * While this card is raised over cards drawn after it: their bolts' touch targets, relative
   * to this card, where it covers them. Each is pressable here and presses that card's bolt.
   */
  coveredToggles?: { id: ObjectId; x: number; y: number; width: number; height: number }[];
}

/**
 * Each entry names itself as the owner of the previews it asks for, and the preview store
 * keeps that owner with the request: shown, waiting out the hover delay, or held back by a
 * refusal. A request the store drops (a hover or focus during a refusal) never takes the
 * owner over, and an entry only ever closes what it asked for.
 */
const stackPreviewOwnerKey = (entryId: number | string) => `stack:${entryId}`;
function ownsStackPreview(owner: string) {
  const ui = useUiStore.getState();
  return ui.previewOwner === owner || ui.deliberateInspection?.owner === owner;
}
function releaseStackPreview(owner: string) {
  useUiStore.getState().closePreviewOf(owner);
}

/** How long the pointer rests on a stack card before its preview first opens: long enough to
 *  cross the card to its bolt tab without opening it. */
const STACK_HOVER_PREVIEW_DELAY_MS = 250;

const NO_MEMBERS: readonly ObjectId[] = [];

/** The newest slot cue naming one of these objects. */
function useTargetsIllegalSlotCue(objectIds: readonly ObjectId[]): string | null {
  const cues = useSyncExternalStore(
    subscribeTargetsIllegalCues,
    getTargetsIllegalCuesSnapshot,
    getTargetsIllegalCuesSnapshot,
  );
  let key: string | null = null;
  for (const cue of cues) {
    if (cue.mode === "slot" && objectIds.includes(cue.objectId)) key = cue.key;
  }
  return key;
}

export function StackEntry({ entry, choiceObjectId = entry.id, groupedObjectIds, failedMemberIds = NO_MEMBERS, failedIds, heldState, heldStackEmpty = false, index, isTop, isPending, calloutOpen = false, calloutSide = "left", cardSize, style, onHoverChange, onHoverRestCancel, onFocusChange, pacingMultiplier = 1, copyFlights = true, groupCount = 1, joinsGroup = false, details, onTap, onDismissCallout, onAskCallout, onClaimCallout, toggleRoom = false, coveredToggles = [] }: StackEntryProps) {
  const { t } = useTranslation(["game", "common"]);
  const held = heldState !== undefined;
  const isMobile = useIsMobile();
  const ownSeat = useOwnSeat();
  const click = useClickPointerType();
  const calloutOpenAtPointerDown = useRef(false);
  /** Set by a touch or pen press, spent by the focus that press gives the card. */
  const touchFocusPending = useRef(false);
  /** A touch on an ability whose bubble was shut: it opens the bubble and inspects nothing. */
  const tapOpensCalloutOnly = () => !isSpell && !calloutOpenAtPointerDown.current && !isValidTarget;
  const cardRef = useRef<HTMLDivElement>(null);
  const calloutRef = useRef<HTMLDivElement>(null);
  // Whether this card has told the stack the pointer is on it (see the card's onMouseOver).
  const hoverReported = useRef(false);
  // Cancels the pointer's rest still waiting to open the preview (set by the hover effect).
  const cancelHoverRest = useRef<() => void>(() => {});
  const calloutId = useId();
  const [showControllerName, setShowControllerName] = useState(false);
  const liveObjects = useGameStore((s) => s.gameState?.objects);
  const objects = heldState ? heldState.objects : liveObjects;
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();
  const livePendingCast = useGameStore((s) => s.gameState?.pending_cast);
  const pendingCast = heldState ? heldState.pending_cast : livePendingCast;
  // CR 701.20a: engine-authored names of the cards this entry keeps revealed.
  const liveRevealedCards = useGameStore(
    (s) => s.gameState?.derived?.stack_revealed_cards?.[entry.id],
  );
  const revealedCards = heldState
    ? heldState.derived?.stack_revealed_cards?.[entry.id]
    : liveRevealedCards;
  const inspectObject = useUiStore((s) => s.inspectObject);
  const inspectObjectSticky = useUiStore((s) => s.inspectObjectSticky);
  // Live while the entry is on the stack. It is not once it has left (its own exit plays under
  // the pointer, beside entries still there) or once the stack has emptied (it leaves with the
  // panel, whose exit its own presence never sees). A card that is not live is inert: nothing
  // reaches it, focus leaves it, and it closes the preview it opened.
  const panelLeaving = useContext(StackPanelLeavingContext);
  // The slot cue is subscribed to rather than passed in: a card kept under the
  // panel's exit retains its old props but must still stop ignoring the veil
  // the moment its cue ends. Which cues count is the panel's answer: a held
  // picture's own, or those of a live group's failed members. A cue alone never
  // greys a live card.
  const targetsIllegalCue = useTargetsIllegalSlotCue(
    held ? [entry.id, ...(groupedObjectIds ?? NO_MEMBERS)] : failedMemberIds,
  );
  // A spell's stack entry id is its object id, so a card flight veils the
  // entry by that id. The row leaves with its panel too, and its veil stays
  // latched through that exit. While the card is held grey for its illegal
  // targets the flight waits, so the veil must not hide it.
  const flightVeil = useFlightVeil(entry.id, "Stack", panelLeaving);
  const flightHidden = targetsIllegalCue !== null ? false : flightVeil;
  // A member that joins this group counts once its own flight lands on it. A failed one is already out of the count.
  const landedCount = groupCount - useAnimationStore((s) =>
    groupedObjectIds?.filter((id) => id !== entry.id && !failedIds?.has(id) && flightVeilCovers(s, id, "Stack")).length ?? 0);
  const isPresent = useIsPresent();
  const isLive = isPresent && !panelLeaving && !held;
  const isLiveRef = useRef(isLive);
  const askCalloutRef = useRef(onAskCallout);
  useLayoutEffect(() => {
    isLiveRef.current = isLive;
    askCalloutRef.current = onAskCallout;
  });
  // Every card preview this entry opens (hover, click, keyboard focus, long-press) is the
  // stack's and this entry's, so the entry closes its own when it leaves the stack or unmounts
  // (the final entry goes with the panel's exit), and only its own: never another entry's
  // preview, nor one of the same card opened elsewhere (a trigger's source on the battlefield).
  const previewOwner = stackPreviewOwnerKey(entry.id);
  // A trigger keeps the name its source had: the source can turn over while it waits.
  const triggerSourceName =
    entry.kind.type === "TriggeredAbility" ? entry.kind.data.source_name : undefined;
  const openPreview = useCallback(() => {
    // Defence behind inertness: a card that is not live opens nothing.
    if (!isLiveRef.current) return;
    inspectObject(entry.source_id, triggerSourceName, undefined, undefined, "stack", previewOwner);
  }, [inspectObject, entry.source_id, triggerSourceName, previewOwner]);
  // A long press, or a click while a card's release is still being decided, is a deliberate
  // request: it waits out a refusal instead of being dropped.
  const openStickyPreview = useCallback((pointerType?: string) => {
    if (!isLiveRef.current) return;
    inspectObjectSticky(entry.source_id, triggerSourceName, "cursor", undefined, "stack", previewOwner, pointerType);
  }, [inspectObjectSticky, entry.source_id, triggerSourceName, previewOwner]);
  // Every other close this entry makes (the pointer leaving its card, focus leaving it, a menu
  // of its bubble opening) closes only a preview it still owns: the stack's latest request,
  // shown or still waiting out the hover delay, and not since replaced by another surface's.
  const closeOwnPreview = useCallback((passive = false) => {
    if (!ownsStackPreview(previewOwner)) return false;
    const ui = useUiStore.getState();
    // Alt pins the shown preview: the pointer or focus merely leaving the card must not dismiss
    // it, so the reader can cross into the preview and scroll its rulings (the store's own
    // guard for hover leaves). Explicit closes (menu opening, the entry leaving) still close it.
    // Only a preview on screen is pinned: one a refusal holds back is still closed by owner.
    if (passive && ui.altHeld && ui.cardReturnPreviewOwners.size === 0 && ui.previewOwner === previewOwner && ui.inspectedObjectId !== null) return true;
    // A request (long press, click while a release is pending) closes at once and by
    // owner; a hover goes through the leave's short grace period.
    if (ui.previewSticky || ui.deliberateInspection?.owner === previewOwner || ui.cardReturnPreviewOwners.size > 0) {
      ui.closePreviewOf(previewOwner);
    } else {
      inspectObject(null);
    }
    return true;
  }, [inspectObject, previewOwner]);
  // The panel this card sits in, kept for the moment the card is already gone (a menu of its
  // bubble unmounting with focus inside it).
  const stackPanelRef = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const panel = cardRef.current?.closest<HTMLElement>('[data-testid="stack-panel"]');
    if (panel) stackPanelRef.current = panel;
  });
  // The one place focus goes from this entry when it, or the trigger of one of its menus, can no
  // longer hold it: the stack panel while it stays, else nowhere (focus just leaves).
  const moveFocusToPanel = useCallback(() => {
    const panel = cardRef.current?.closest<HTMLElement>('[data-testid="stack-panel"]') ?? stackPanelRef.current;
    if (panel?.isConnected && !panel.closest("[inert]") && !panelLeaving) {
      panel.focus({ preventScroll: true });
      return;
    }
    const active = document.activeElement;
    if (active instanceof HTMLElement) active.blur();
  }, [panelLeaving]);
  // This entry left a stack that stays. Its portaled menus and dialogs (targets, ability text,
  // auto-pass) close with it and hand focus to the panel, so nothing stale stays open to act on
  // a departed entry. When the whole stack empties they stay readable and closable through the
  // panel's exit (#11537), and closing one then lets focus leave.
  const heldEmptyLive = held && heldStackEmpty;
  // Live stack empty during a hold behaves like the panel leaving (#11537): read-only
  // dialogs stay readable, menus close. With live entries left, the held card is a
  // departed entry.
  const entryDeparted = !isPresent || (held && !heldEmptyLive);
  const dialogPanelLeaving = panelLeaving || heldEmptyLive;
  // Ceasing to be live: close the preview it opened, and move focus off it (to its panel, which
  // takes focus without opening any card's preview or bubble), before inertness drops focus to
  // the page. With the panel leaving too, focus just leaves. Focus in one of its menus was
  // already handed back by the menu, whose layout effects run before this one.
  useLayoutEffect(() => {
    if (isLive) return;
    releaseStackPreview(previewOwner);
    const card = cardRef.current;
    const active = document.activeElement;
    if (!card || !(active instanceof HTMLElement)) return;
    if (!card.contains(active) && !calloutRef.current?.contains(active)) return;
    moveFocusToPanel();
  }, [isLive, moveFocusToPanel, previewOwner]);
  useEffect(() => () => releaseStackPreview(previewOwner), [previewOwner]);
  // The pointer on the card itself: not on its bubble (native mouse events follow the DOM,
  // where the bubble is portaled outside the card), and not on its bolt tab, a control of its
  // own. Arriving there asks for the bubble again (after Escape) and opens the card preview. The
  // preview waits for the pointer to rest a moment, so passing over the card on the way to the
  // tab opens nothing; with a preview already open it switches at once. An entry that has left
  // the stack opens nothing and closes the preview it opened.
  useEffect(() => {
    const card = cardRef.current;
    if (isMobile || !card || !isLive) return;
    let onSurface = false;
    let pending: ReturnType<typeof setTimeout> | null = null;
    const cancelPending = () => {
      if (pending !== null) clearTimeout(pending);
      pending = null;
    };
    const setOnSurface = (on: boolean, relatedTarget: EventTarget | null = null) => {
      if (on === onSurface) return;
      onSurface = on;
      cancelPending();
      if (useUiStore.getState().retainTouchPreview(previewOwner, on || elementInCardPreview(relatedTarget))) return;
      if (!on) {
        closeOwnPreview(true);
        return;
      }
      askCalloutRef.current?.();
      if (useUiStore.getState().inspectedObjectId !== null) {
        openPreview();
      } else {
        const mark = useUiStore.getState().previewRequestMark();
        pending = setTimeout(() => {
          pending = null;
          // A preview opened or asked for while it waited (a tap, focus, or another card)
          // stays: the rest does not replace it. Nor does the rest come back once that newer
          // preview is put away again.
          const ui = useUiStore.getState();
          if (ui.isPreviewShownOrPending() || ui.previewRequestMark() !== mark) return;
          openPreview();
        }, STACK_HOVER_PREVIEW_DELAY_MS);
      }
    };
    // A touch or pen tap also fires a compatibility mouseover; only a mouse rests on the card.
    let overPointerType: string | null = null;
    const pointerOver = (event: PointerEvent) => {
      overPointerType = event.pointerType || null;
    };
    const over = (event: MouseEvent) => {
      if (overPointerType === "touch" || overPointerType === "pen") return;
      setOnSurface(event.target instanceof Element && elementInCardHover(event.target));
    };
    const leave = (event: MouseEvent) => setOnSurface(false, event.relatedTarget);
    cancelHoverRest.current = cancelPending;
    card.addEventListener("pointerover", pointerOver);
    card.addEventListener("mouseover", over);
    card.addEventListener("mouseleave", leave);
    return () => {
      cancelPending();
      cancelHoverRest.current = () => {};
      if (onSurface) closeOwnPreview();
      card.removeEventListener("pointerover", pointerOver);
      card.removeEventListener("mouseover", over);
      card.removeEventListener("mouseleave", leave);
    };
  }, [isMobile, isLive, closeOwnPreview, openPreview, previewOwner]);

  const livePriorityYields = useGameStore((s) => s.gameState?.priority_yields);
  const priorityYields = heldState ? heldState.priority_yields : livePriorityYields;
  // CR 117.3d: a triggered ability can be pre-committed to auto-pass priority via
  // the always-visible yield pill rendered below (the menu it opens dispatches
  // SetPriorityYield through PopoverMenu). Long-press stays uniformly bound to
  // inspect-and-pin for every entry, so it never competes with the mobile
  // card-preview gesture and the yield control isn't a hidden gesture.
  const {
    handlers: { onPointerDown: onLongPressPointerDown, ...longPressHandlers },
    firedRef: longPressFired,
  } = useLongPress((pointerType) => {
    // A hold that began before the entry left the stack (or the stack emptied) opens nothing.
    if (!isLiveRef.current) return;
    openStickyPreview(pointerType);
    hoverReported.current = true;
    onHoverChange?.(true);
  });

  const sourceObj = objects?.[entry.source_id];
  // Prefer the engine-pre-resolved source name on triggered abilities (so the
  // display layer doesn't dereference ObjectId -> GameObject -> name itself).
  // Fall back to the objects map for spells/activated entries that don't carry
  // a captured name.
  //
  // There is deliberately NO last-resort literal here. This line used to end in
  // `|| "Unknown"` for the rule-defined sourceless abilities this engine
  // constructs (CR 726.2 monarch, CR 727.2 initiative, CR 729.1 rad counters,
  // and CR 702.179d speed). CR 113.7 defines an ability's source; CR 113.8
  // instead defines its controller. (CR 901.8 separately gives Planechase's
  // planeswalking ability no source.) "Unknown" is game-facing text no rule
  // ever produced, invented by the display layer because the wire carried
  // nothing. The engine names those abilities now, so the invention has nothing
  // left to cover; if a name is ever missing again, an empty label is the honest
  // answer and the engine-side guard is what should fail.
  const sourceName = stackEntrySourceName(entry, sourceObj, details);
  const localized = useLocalizedCardContent(sourceName);
  const displaySourceName = localized?.name || sourceName;
  const picture = stackEntryPicture(sourceObj, details, sourceName);

  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useCardImage(picture.cardName, {
    size: "normal",
    faceIndex: picture.faceIndex,
    isToken: picture.isToken,
    tokenFilters: picture.tokenFilters,
    tokenImageRef: picture.tokenImageRef,
    oracleId: picture.oracleId,
    faceName: picture.faceName,
    ownerPrinting: picture.ownerPrinting,
    ownerPrintedRef: picture.ownerPrintedRef,
  });

  const isSpell = entry.kind.type === "Spell";
  const displayManaCost =
    isSpell && pendingCast?.object_id === entry.source_id
      ? pendingCast.cost
      : sourceObj?.mana_cost;
  const isTriggered = entry.kind.type === "TriggeredAbility";
  const animationSpeed = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const reduced = useReducedMotion();
  const instantArrival = isSpell && (animationSpeed <= 0 || reduced);
  const markedAsCopy = details?.is_copy === true;
  // The row can be gone before its card has faded; the tag stays on that card.
  const [wasSpellCopy, setWasSpellCopy] = useState(markedAsCopy);
  if (details && markedAsCopy !== wasSpellCopy) setWasSpellCopy(markedAsCopy);
  const isSpellCopy = details ? markedAsCopy : wasSpellCopy;
  const copyArrival = useCopyPeel(isSpell ? entry.id : null, cardRef, instantArrival ? 0 : animationSpeed, copyFlights && !held);
  const targetsIllegal = reduced === true ? null : targetsIllegalCue;
  const groupedTargetsIllegal = targetsIllegal !== null && (!held || groupCount > 1);
  const singleTargetsIllegal = targetsIllegal !== null && !groupedTargetsIllegal;
  // CR 400.7 + CR 704.5d: the card identity an `AllCopies` yield matches on.
  // Prefer the engine-stamped `source_card_id` (set on triggered abilities so it
  // survives the source ceasing — a token that left the battlefield is gone from
  // `objects`), falling back to the live object for entries that carry no stamp.
  const yieldCardId =
    (entry.kind.type === "TriggeredAbility" ? entry.kind.data.ability.source_card_id : undefined) ??
    sourceObj?.card_id;
  // CR 117.3d: a stored yield the viewer already holds for this entry, so the
  // menu can surface a Revoke that echoes the exact engine-owned YieldTarget
  // (the frontend never constructs an incarnation or card_id itself).
  // The per-trigger `description` this entry carries — the G5 discriminator.
  const entryDescription =
    entry.kind.type === "TriggeredAbility" ? entry.kind.data.description ?? undefined : undefined;
  const matchingYield = priorityYields?.find((y) => {
    // Mirror the engine's None-wildcard rule (game_state.rs `is_priority_yielded`):
    // an absent/null `trigger_description` matches ANY entry description (coarse/
    // legacy yields), while a value matches only that exact trigger. A strict-only
    // compare would wrongly hide the Revoke pill for legacy yields still held.
    const stored = "ThisObject" in y.target ? y.target.ThisObject : y.target.AllCopies;
    const descMatches =
      stored.trigger_description == null || stored.trigger_description === entryDescription;
    return "ThisObject" in y.target
      ? y.target.ThisObject.source_id === entry.source_id && descMatches
      : yieldCardId !== undefined && y.target.AllCopies.card_id === yieldCardId && descMatches;
  });
  // Localize from the engine's typed `ability_kind`; with none (an older engine),
  // show the engine's `kind_label` verbatim. Never parse `kind_label`.
  // Ability descriptions below remain in their original text.
  const abilityLabel = details?.ability_kind
    ? formatStackAbilityKind(details.ability_kind, t)
    : details?.kind_label ?? (entry.kind.type === "ActivatedAbility"
    ? t("stack.activated")
    : isTriggered && triggerSourceName
      ? t("stack.triggeredFrom", { source: displaySourceName })
      : t("stack.triggered"));
  const triggerDescription = stackEntryDescription(entry, details, sourceName);
  // The WASM engine has no lobby names, so a player target arrives as "Player N".
  // Name it the way the controller pill is named (CR 115.1: players are targets too).
  const targetLabels = details?.targets?.map((target) =>
    "Player" in target.target
      ? getPlayerDisplayName(target.target.Player, ownSeat, ownSeat === undefined ? "seat" : "opponent")
      : target.label,
  ) ?? [];
  const hiddenTargetCount = Math.max(0, targetLabels.length - 2);
  const selectedModeLabels = isSpell ? details?.selected_mode_labels ?? [] : [];
  // The chosen {X} is a resolved value (like a chosen color), not just a cost —
  // pull it out for a dedicated chip beside the name pill and drop it from the
  // capped paid-chip row so it isn't shown twice.
  const xValueFact = details?.paid?.find((fact) => fact.type === "XValue");
  const xValue = xValueFact?.type === "XValue" ? xValueFact.data.value : undefined;
  const manaSpentFact = details?.paid?.find((fact) => fact.type === "ManaSpent");
  // A card with others on it shows only its top strip, so the tag moves up there, into the name's row.
  const copyTagInRow = isSpellCopy && !isTop;
  // "X=4 \u00B7 8 mana" needs about 160px of card width, or 200 beside a copy's tag; narrower cards keep "8 mana" as its own chip.
  const manaInXChip = xValue !== undefined && manaSpentFact !== undefined && cardSize.width >= (copyTagInRow ? 200 : 160);
  // On a narrower X spell the mana spent moves into the targets list, so the card keeps two rows.
  const manaInTargetsList = xValue !== undefined && manaSpentFact !== undefined && !manaInXChip
    && isSpell && (details?.targets?.length ?? 0) > 0;
  const manaOffChipRow = manaInXChip || manaInTargetsList;
  // The engine's X and mana spent through the existing paid-fact templates; the joint label is a template too.
  const xChipText = xValueFact === undefined
    ? ""
    : manaInXChip && manaSpentFact
      ? t("stack.paidXValueWithMana", { x: formatPaidFact(xValueFact, t), mana: formatPaidFact(manaSpentFact, t) })
      : formatPaidFact(xValueFact, t);
  const paidLabels =
    details?.paid
      ?.filter((fact) => fact.type !== "XValue" && !(manaOffChipRow && fact.type === "ManaSpent"))
      .map((fact) => formatPaidFact(fact, t)) ??
    [];
  const contextLabels = details?.trigger_context?.map((context) => context.label) ?? [];
  const stormCopyCount = details?.provenance?.type === "Storm"
    ? details.provenance.data.copy_count
    : undefined;
  const revealedLabel =
    revealedCards && revealedCards.length > 0
      ? t("stack.revealedCards", { cards: revealedCards.join(", ") })
      : undefined;
  // The engine computes the live controller (CR 112.2 + CR 613.1b); `??` is this
  // file's own established structural fallback for a prop the sole production
  // caller always supplies (`details?.source_name`, `details?.kind_label`,
  // `details?.targets` all use it above), not a semantic choice between two
  // engine fields.
  const liveController = details?.controller ?? entry.controller;
  const seatColor = useSeatColor(liveController);
  // Subscribe for lobby-name updates; the store helper owns display-name fallback.
  useMultiplayerStore((s) => s.playerNames);
  const controllerName = getPlayerDisplayName(liveController, ownSeat, ownSeat === undefined ? "seat" : "opponent");

  // Targeting: whether the engine is currently asking THIS seat to choose an
  // object and this stack entry is one of the choices. `getWaitingForObjectChoiceIds`
  // is the single WaitingFor -> choosable-ObjectId authority the battlefield,
  // zones, and attachment dialogs already read; the stack reads it too, so every
  // variant whose engine-authored legal set can name a stack object lights up
  // here without a per-variant branch — CR 115.7 retargets (Bolt Bend onto a
  // counterspell), CR 707.10c "may choose new targets for the copy", and plain
  // CR 601.2c target announcement alike.
  const isValidTarget =
    canActForWaitingState && getWaitingForObjectChoiceIds(waitingFor).includes(choiceObjectId);

  // Ring style: targeting glow overrides default ring
  const ringClass = isValidTarget
    ? "ring-4 ring-cyan-300 shadow-[0_0_18px_5px_rgba(103,232,249,0.85)]"
    : "ring-1 ring-white/10";

  // A covered copy's X chip lives inside the controller button (aria-label names
  // only the controller), so its value is announced on the entry instead.
  const copyLabel = isSpellCopy ? t("cardChoice.legend.identityCopy") : "";
  const accessibleEntryName =
    [displaySourceName, copyLabel, isSpell ? "" : abilityLabel, copyTagInRow ? xChipText : ""].filter(Boolean).join(", ")
    || t("stack.title");
  // `pointerType` is the input of the click that activated the card; keyboard activation has none.
  const performEntryAction = (pointerType?: string) => {
    if (isValidTarget) {
      dispatchAction({ type: "ChooseTarget", data: { target: { Object: choiceObjectId } } });
    } else if (
      useUiStore.getState().cardReturnPreviewOwners.size > 0 ||
      useUiStore.getState().cardGestureHoldOwners.size > 0
    ) {
      // A click made while a refusal holds previews back, or a card's release is still being
      // decided, is a request, not a hover: it waits, keeping the input that asked for it.
      openStickyPreview(pointerType);
    } else {
      openPreview();
    }
  };
  const handleClick = (event: React.MouseEvent) => {
    const pointerType = click.takePointerType(event);
    touchFocusPending.current = false;
    if (longPressFired.current) { longPressFired.current = false; return; }
    // A mouse click on a card already focused (Escape leaves focus there) fires no focus or
    // hover, so the click itself asks for the bubble again, as a tap does.
    onAskCallout?.();
    if (pointerType === "touch" || pointerType === "pen") {
      onTap?.();
      // A tap on an ability whose bubble is shut (a covered row's visible strip, say) opens
      // its bubble; the next tap inspects it, and a long press still inspects at once.
      // Choosing it as a target is never held back.
      if (tapOpensCalloutOnly()) return;
    }
    performEntryAction(pointerType);
  };
  // Escape shuts this entry's bubble, from its card or from inside the bubble (focus goes
  // back to the card). An open menu or dialog of the bubble takes Escape for itself.
  const dismissCallout = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Escape" || event.defaultPrevented || !showCallout || openCalloutMenus.current > 0) return false;
    const target = event.target as Node;
    const inCallout = Boolean(calloutRef.current?.contains(target));
    if (!inCallout && !cardRef.current?.contains(target)) return false;
    event.preventDefault();
    event.stopPropagation();
    if (inCallout) cardRef.current?.focus({ preventScroll: true });
    // Escape puts the card's own preview away too, at once (not the pointer's deferred leave);
    // focus back on the card opens none, nor does a rest the pointer began before it (a later
    // hover starts a new one).
    cancelHoverRest.current();
    releaseStackPreview(previewOwner);
    onDismissCallout?.();
    return true;
  };
  // One of the bubble's menus or dialogs is open (kept in step with `openCalloutMenus` below).
  const [calloutMenuOpen, setCalloutMenuOpen] = useState(false);
  // When the stack empties, the bubble fades out with the panel rather than staying whole
  // until the panel is gone. With one of its dialogs open it stays, so the dialog stays readable
  // and closable through the panel's exit like the stack's other dialogs (#11537); closing it
  // lets the bubble fade.
  const showCallout = calloutOpen && !isSpell && !flightHidden && (!panelLeaving || calloutMenuOpen);
  // The bolt tab shut the bubble: it shrinks back into its card (StackCallout's exit) rather
  // than only fading. Any later opening clears it.
  const [shrinkExit, setShrinkExit] = useState(false);
  if (showCallout && shrinkExit) setShrinkExit(false);
  // The bubble's presence is mounted only while a bubble shows or still plays its exit. A
  // `propagate` presence holds its card's exit until its own children have left, and one with no
  // child never reports that, so mounted empty (a spell, a shut bubble) it kept every departed
  // card in the page, invisible, for good.
  const [calloutPresenceMounted, setCalloutPresenceMounted] = useState(showCallout);
  if (showCallout && !calloutPresenceMounted) setCalloutPresenceMounted(true);
  const showCalloutRef = useRef(showCallout);
  useLayoutEffect(() => {
    showCalloutRef.current = showCallout;
  });
  const handleCalloutExitComplete = () => {
    if (showCalloutRef.current) return;
    setCalloutPresenceMounted(false);
    // The bubble has gone with every menu and dialog in it, though a menu that unmounts never
    // reports its close. Its count goes with it, so Escape, focus leaving and the stack's exit
    // stop treating a menu as open; and focus already gone from the card ends its hold.
    if (openCalloutMenus.current === 0) return;
    openCalloutMenus.current = 0;
    setCalloutMenuOpen(false);
    const active = document.activeElement;
    if (!active || !cardRef.current?.contains(active)) onFocusChange?.(false);
  };
  // The callout's circles: visible at the chip text's size plus room, inside 44px buttons.
  const calloutIconPx = Math.min(34, stackCalloutFontPx(cardSize.height) + 15);
  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    // Keys from a menu portaled out of the held card's bubble still bubble through React.
    if (held) return;
    if (dismissCallout(event)) return;
    // The callout is portaled, so the browser's tab order would skip it: Tab from the card's
    // last control continues into the callout's first.
    if (event.key === "Tab" && !event.shiftKey && showCallout && cardRef.current && calloutRef.current) {
      const inCard = tabbables(cardRef.current, true);
      const into = tabbables(calloutRef.current, false)[0];
      if (into && document.activeElement === inCard[inCard.length - 1]) {
        event.preventDefault();
        into.focus();
      }
      return;
    }
    if (event.key !== "Enter" && event.key !== " " && event.key !== "Spacebar") return;
    // Nested controls keep their native activation, not the card's action.
    event.stopPropagation();
    if (event.target !== event.currentTarget) return;
    event.preventDefault();
    performEntryAction();
  };
  // Whether focus entered the callout from its card (the Tab bridge, or a click). The portal
  // sits at the end of <body>, so Tab from the page's last control also reaches it; that
  // focus leaves natively, or Tab would jump back to the card and never leave the page.
  const calloutEnteredFromCardRef = useRef(false);
  const handleCalloutFocus = (event: FocusEvent<HTMLDivElement>) => {
    const from = event.relatedTarget as Node | null;
    // Focus coming back from the bubble's own menu (portaled apart from it) stays where it was.
    if (from && (event.currentTarget.contains(from) || (from instanceof Element && from.closest('[role="menu"]')))) return;
    calloutEnteredFromCardRef.current = !from || Boolean(cardRef.current?.contains(from));
  };
  // Tab out of the callout's last control continues after the card; Shift+Tab out of its
  // first returns to the card's last control.
  const handleCalloutKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (dismissCallout(event)) return;
    if (event.key !== "Tab" || !calloutEnteredFromCardRef.current || !cardRef.current || !calloutRef.current) return;
    // While one of the bubble's menus is open, Tab from its trigger belongs to the menu, which
    // takes it to its options (PopoverMenu); leaving for the next row would replace this bubble
    // and take the open menu with it. Shift+Tab still goes back to the card.
    if (!event.shiftKey && openCalloutMenus.current > 0) return;
    const inCallout = tabbables(calloutRef.current, false);
    const edge = event.shiftKey ? inCallout[0] : inCallout[inCallout.length - 1];
    if (document.activeElement !== edge) return;
    const inCard = tabbables(cardRef.current, true);
    const next = event.shiftKey ? inCard[inCard.length - 1] : tabbableAfter(cardRef.current);
    if (!next) return;
    event.preventDefault();
    event.stopPropagation();
    next.focus();
  };
  const handleEntryFocus = (event: FocusEvent<HTMLDivElement>) => {
    // Focus in a dialog portaled out of the held card's bubble still bubbles through React.
    if (held) return;
    // React also bubbles focus from body portals. Panel controls raise the entry, and so do
    // its callout's, which keep the callout open; other portals (menus, dialogs) do not.
    if (!event.currentTarget.contains(event.target)) {
      if (calloutRef.current?.contains(event.target)) onFocusChange?.(true);
      return;
    }
    onFocusChange?.(true);
    const fromTouch = touchFocusPending.current;
    touchFocusPending.current = false;
    // Focus coming back from this card's own bubble (Escape there) is not arriving: no preview.
    const fromOwnCallout = event.relatedTarget instanceof Node && Boolean(calloutRef.current?.contains(event.relatedTarget));
    if (event.target === event.currentTarget && !fromOwnCallout && !(fromTouch && tapOpensCalloutOnly())) openPreview();
  };
  // While one of the callout's menus or dialogs is open the entry stays focused, so its callout,
  // which holds the menu's trigger, stays too. When it closes, focus that left the entry and its
  // callout ends the hold.
  const openCalloutMenus = useRef(0);
  const handleCalloutMenuChange = (open: boolean) => {
    if (open) {
      openCalloutMenus.current += 1;
      setCalloutMenuOpen(true);
      closeOwnPreview();
      onFocusChange?.(true);
      return;
    }
    openCalloutMenus.current = Math.max(0, openCalloutMenus.current - 1);
    setCalloutMenuOpen(openCalloutMenus.current > 0);
    setTimeout(() => {
      const active = document.activeElement;
      if (openCalloutMenus.current > 0) return;
      if (active && (cardRef.current?.contains(active) || calloutRef.current?.contains(active))) return;
      onFocusChange?.(false);
    }, 0);
  };
  const handleEntryBlur = (event: FocusEvent<HTMLDivElement>) => {
    if (openCalloutMenus.current > 0) return;
    if (event.relatedTarget instanceof Node && (
      event.currentTarget.contains(event.relatedTarget) || calloutRef.current?.contains(event.relatedTarget)
    )) return;
    closeOwnPreview(true);
    onFocusChange?.(false);
  };

  const targetsControlLabel = hiddenTargetCount > 0
    ? t("stack.moreTargets", { count: hiddenTargetCount })
    : t("stack.allTargets");
  // "\u2192 You, Vraska +2": the first two targets, then a count of the rest. Only the names
  // truncate, so a long name never hides the count.
  const targetsChipNames = `\u2192 ${targetLabels.slice(0, 2).join(", ")}`;
  const targetsPopover = targetLabels.length > 0 && (
      <PopoverMenu
        ariaLabel={t("stack.allTargets")}
        variant="dialog"
        menuWidthPx={240}
        onOpenChange={isSpell ? undefined : handleCalloutMenuChange}
        dismissed={entryDeparted}
        returnFocus={moveFocusToPanel}
        renderTrigger={({ ref, open, toggle }) => (
          <button
            ref={ref}
            type="button"
            aria-haspopup="dialog"
            aria-expanded={open}
            aria-label={targetsControlLabel}
            title={t("stack.titleTargets", { targets: targetLabels.join(", ") })}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={toggle}
            className={isSpell
              ? "group relative z-30 flex min-h-11 min-w-11 max-w-full items-start bg-transparent p-0 outline-none"
              : "group relative flex min-h-11 min-w-11 max-w-full flex-1 items-center bg-transparent p-0 outline-none"}
          >
            {/* One chip names the first targets and counts the rest; the 44px button around it opens the list. */}
              <span
                data-testid="stack-targets-chip"
                className="flex max-w-full whitespace-nowrap rounded bg-cyan-950/90 font-semibold text-cyan-50 shadow ring-1 ring-cyan-400/55 group-hover:bg-cyan-900 group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white"
                style={{
                  height: stackTargetsChipHeightPx(cardSize.height),
                  lineHeight: `${stackTargetsChipHeightPx(cardSize.height)}px`,
                  fontSize: stackChipFontPx(cardSize.height),
                  paddingInline: stackNameTagPadXPx(cardSize.height),
                }}
              >
                <span className="min-w-0 truncate">{targetsChipNames}</span>
                {hiddenTargetCount > 0 && (
                  <>
                    {" "}
                    <span data-testid="stack-targets-count" className="shrink-0 pl-1">+{hiddenTargetCount}</span>
                  </>
                )}
              </span>
          </button>
        )}
      >
        {(close) => (
          <div className="p-3">
            <h2 className="text-xs font-semibold uppercase tracking-wide text-cyan-200">{t("stack.allTargets")}</h2>
            <ul className="mt-1.5 space-y-1">
              {targetLabels.map((label, targetIndex) => (
                <li key={`${targetIndex}-${label}`} className="break-words text-sm text-slate-100">
                  → {label}
                </li>
              ))}
            </ul>
            {manaInTargetsList && manaSpentFact && (
              <p className="mt-1.5 text-sm text-amber-100">{formatPaidFact(manaSpentFact, t)}</p>
            )}
            <button type="button" onClick={close} className="mt-3 min-h-11 rounded-lg border border-white/20 px-3 text-sm text-white">
              {t("common:actions.close")}
            </button>
          </div>
        )}
      </PopoverMenu>
  );
  // The paid, storm, revealed and event chips match the targets chip, so they grow with the card,
  // on a spell's card and in an ability's callout alike.
  const chipStyle: CSSProperties = {
    fontSize: stackChipFontPx(cardSize.height),
    height: stackTargetsChipHeightPx(cardSize.height),
    lineHeight: `${stackTargetsChipHeightPx(cardSize.height)}px`,
    paddingBlock: 0,
    paddingInline: stackNameTagPadXPx(cardSize.height),
  };
  const cornerBadgeStyle = stackCornerBadgeStyle(cardSize.width, cardSize.height);
  // The Next badge's bottom edge (its line plus 2px padding above and below).
  // The bolt tab peeking from an ability card's board-side edge (the mock-up's 18x26 tab).
  const toggleBox = stackCalloutToggleBox(cardSize, isTop, calloutSide);
  // The bolt's pressable box around its tab: 44px tall, and 44px wide where there is room.
  const toggleHitBox = stackCalloutToggleHitBox(cardSize, isTop, calloutSide, toggleRoom);
  const nameTagLeft = stackNameTagLeftPx(cardSize, isTop, calloutSide, toggleRoom, !isSpell);
  // The name tag's row ends clear of the bolt's touch target when that is on the right.
  const nameRowClearRight = stackToggleClearRightPx(cardSize, isTop, calloutSide, toggleRoom, !isSpell);
  const nameRowMaxWidth = `calc(100% - ${nameTagLeft + nameRowClearRight}px)`;
  // The whole spell flow keeps clear of the next row's bolt, not only its targets button:
  // paid chips start immediately below that button and can meet the bolt's lower corners.
  const spellRowInset: CSSProperties = {
    paddingLeft: stackSpellTargetsLeftPx(cardSize, calloutSide, toggleRoom) - STACK_NAME_TAG_LEFT_PX,
    paddingRight: Math.max(0, stackSpellTargetsRightInsetPx(cardSize, calloutSide, toggleRoom) - 4),
  };
  // The corner badge sits above its card, over the bottom of the row beneath; where the bolts
  // have their full touch target it lets taps through to the bolt's box there.
  const badgePassThrough = toggleRoom ? " pointer-events-none" : "";
  // While raised over cards drawn after it: stand-ins for their bolts' touch targets where this
  // card covers them, each pressing that card's bolt. They are not controls of their own: the
  // bolt itself stays the one button, for the keyboard and screen readers alike. `originX` and
  // `originY` are where the stand-ins' container sits on the card. A spell draws them in its
  // column, after its details, so they take the column's empty space but stay under its targets
  // button (z-30 there), which keeps clear of them (stackSpellTargetsLeftPx and RightInsetPx).
  // Only touch screens get them (StackDisplay); a stand-in is the bolt's box, so a drag that
  // starts on it does not scroll the spell's details, as on any control.
  const coveredToggleStandIns = (originX: number, originY: number) => coveredToggles.map((box) => (
    <div
      key={box.id}
      aria-hidden="true"
      data-testid="stack-covered-toggle"
      data-covered-entry={box.id}
      {...{ [CARD_HOVER_EXEMPT_ATTRIBUTE]: true }}
      className="absolute"
      style={{ left: box.x - originX, top: box.y - originY, width: box.width, height: box.height }}
      onPointerDown={(event) => event.stopPropagation()}
      onMouseDown={(event) => event.preventDefault()}
      onClick={(event) => {
        event.stopPropagation();
        // The covered card is a sibling of this one in the pile.
        const pile = event.currentTarget.closest("[data-stack-entry]")?.parentElement;
        pile?.querySelector<HTMLElement>(`[data-stack-entry="${box.id}"] [data-testid="stack-callout-toggle"]`)?.click();
      }}
    />
  ));
  const metadata = (stormCopyCount !== undefined || revealedLabel !== undefined || paidLabels.length > 0 || contextLabels.length > 0) && (
    <div
      className={`${isSpell ? "" : "mt-1.5 "}flex flex-wrap items-start gap-1`}
    >
      {stormCopyCount !== undefined && (
        <span
          className="max-w-full rounded bg-violet-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-violet-100 shadow"
          style={chipStyle}
          title={t("storm.copies", { count: stormCopyCount })}
        >
          {t("storm.copies", { count: stormCopyCount })}
        </span>
      )}
      {revealedLabel !== undefined && (
        <span
          data-testid="stack-revealed-cards"
          className="max-w-full truncate rounded bg-emerald-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-emerald-100 shadow"
          style={chipStyle}
          title={revealedLabel}
        >
          {revealedLabel}
        </span>
      )}
      {paidLabels.slice(0, 2).map((label) => (
        <span
          key={`paid-${label}`}
          data-testid="stack-paid-chip"
          className="max-w-full rounded bg-amber-950/90 px-1.5 py-0.5 text-[8px] font-semibold text-amber-100 shadow"
          style={chipStyle}
          title={label}
        >
          {label}
        </span>
      ))}
      {targetLabels.length === 0 && contextLabels.length > 0 && (
        <TriggerContextLabel label={contextLabels[0]} style={chipStyle} />
      )}
    </div>
  );

  // On a narrow covered copy the row has no room for the X chip, a 44px button and the tag side
  // by side: the chip goes into the button in the smaller chip text, the tag gives up half its side
  // padding, and on the narrowest cards the name is its glyph alone; a tap on the button still tells it.
  const copyChipInRow = copyTagInRow && xValue !== undefined && cardSize.width < 160;
  // No card represents a copy: say so for as long as it is on the stack.
  const copyTag = isSpellCopy && (
    <span
      data-testid="stack-copy-badge"
      className={`pointer-events-none z-20 rounded-full bg-indigo-600/95 ${copyChipInRow ? "px-1" : "px-2"} py-0.5 font-bold leading-none text-white shadow-md ${isTop ? "absolute bottom-1 left-1/2 -translate-x-1/2" : "ml-auto shrink-0"}`}
      style={{
        fontSize: stackChipFontPx(cardSize.height),
        marginTop: isTop ? undefined : stackCopyTagTopPx(cardSize.width, cardSize.height) - stackNameTagHitTopPx(cardSize.height),
      }}
    >
      {t("cardChoice.legend.identityCopy")}
    </span>
  );

  // The X chip: on its own in the name row, or inside the covered copy's button
  // (which already carries the pill's top offset as padding).
  const xChip = (insideButton: boolean) => xValue !== undefined && (
    <span
      data-testid="stack-x-badge"
      className="shrink-0 rounded-full bg-purple-600 text-center font-bold text-white shadow"
      style={{
        marginTop: insideButton ? 0 : stackNameTagPillOffsetPx(cardSize.height),
        height: stackNameTagPillHeightPx(cardSize.height),
        minWidth: stackNameTagPillHeightPx(cardSize.height),
        paddingInline: insideButton ? STACK_TIGHT_PAD_X_PX : stackNameTagPadXPx(cardSize.height),
        fontSize: insideButton ? stackChipFontPx(cardSize.height) : stackNameTagFontPx(cardSize.height),
        lineHeight: `${stackNameTagPillHeightPx(cardSize.height)}px`,
      }}
      title={xChipText}
    >
      {xChipText}
    </span>
  );

  // The name tag's button. Alone it is positioned on the card; on a copy or beside the X chip it is a flex item of that row.
  const nameTagButton = (inRow: boolean) => (
    <button
      type="button"
      data-testid="stack-controller-name"
      aria-label={controllerName}
      title={controllerName}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={(event) => {
        event.stopPropagation();
        // Touch browsers do not consistently focus buttons on tap. Keep the
        // tooltip's card raised until focus leaves this entry.
        event.currentTarget.focus();
        setShowControllerName((shown) => !shown);
      }}
      onBlur={() => setShowControllerName(false)}
      className={`group z-20 flex items-start bg-transparent p-0 outline-none ${copyChipInRow && inRow ? "gap-0.5" : ""} ${inRow ? `${held ? "pointer-events-none" : "pointer-events-auto"} relative min-w-0` : "absolute"}`}
      style={{
        ...(inRow ? (isSpellCopy && !copyChipInRow ? { maxWidth: stackNameTagMaxWidthInRowPx(cardSize.width, cardSize.height) } : {}) : {
          left: nameTagLeft,
          top: stackNameTagHitTopPx(cardSize.height),
          maxWidth: nameRowClearRight === STACK_NAME_TAG_LEFT_PX
            ? stackNameTagMaxWidthStyle(cardSize.height)
            : stackNameTagMaxWidthStyle(cardSize.height, nameRowMaxWidth),
        }),
        height: stackNameTagHitHeightPx(cardSize.height),
        minWidth: stackNameTagHitHeightPx(cardSize.height),
        paddingTop: stackNameTagPillOffsetPx(cardSize.height),
      }}
    >
      {copyChipInRow && inRow && xChip(true)}
      <ControllerNamePill cardSize={cardSize} seatColor={seatColor} name={controllerName} tight={copyChipInRow && inRow} />
    </button>
  );
  return (
    <motion.div
      layout
      initial={flightHidden || instantArrival || copyArrival ? false : { opacity: 0, x: 30, scale: 0.9 }}
      animate={{ opacity: 1, x: 0, scale: 1 }}
      exit={joinsGroup || flightHidden || instantArrival ? { opacity: 0, transition: { duration: 0 } } : { opacity: 0, x: 30, scale: 0.9 }}
      transition={
        // A triggered ability arrives a beat after the tag on its card.
        isTriggered
          ? triggerArrival(index, pacingMultiplier, animationSpeed)
          : {
              delay: index * 0.03 * pacingMultiplier,
              duration: pacingMultiplier === 0 ? 0 : undefined,
            }
      }
      style={{
        ...style,
        ...(flightHidden ? { visibility: "hidden" as const } : {}),
        // A card leaving the stack takes no pointer: what is under it does.
        ...(isLive ? {} : { pointerEvents: "none" as const }),
      }}
      ref={cardRef}
      // A card leaving the stack is out of reach: no focus, no events, not announced.
      inert={!isLive}
      aria-hidden={isLive ? undefined : true}
      data-stack-entry={entry.id}
      data-stack-departing={isLive ? undefined : ""}
      data-object-id={entry.id}
      data-grouped-ids={groupedObjectIds && groupedObjectIds.length > 1 ? groupedObjectIds.join(" ") : undefined}
      // A card leaving the stack is no longer one the preview may stay open for.
      data-card-hover={isLive ? true : undefined}
      role="group"
      tabIndex={0}
      aria-label={accessibleEntryName}
      aria-describedby={showCallout ? calloutId : undefined}
      className="relative cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cyan-300"
      {...click.handlers}
      onClick={handleClick}
      onKeyDown={handleKeyDown}
      onFocus={handleEntryFocus}
      onBlur={handleEntryBlur}
      // Hover keeps the bubble open: React counts the bubble (a portaled child) as part of the
      // card. The card preview follows the card's own DOM instead (the effect above), so the
      // pointer on the bubble never opens it.
      // The pointer on the card itself selects it (after a rest, for a covered card); on its
      // bolt tab alone it does not, so a closed bubble stays closed and the tab's first click
      // opens it. Moving from the card onto the tab keeps a hover the card has taken; a covered
      // card's rest still waiting stops there, so its closed bubble stays closed.
      onMouseOver={isMobile ? undefined : (event) => {
        // Pointer movement over a portaled dialog still bubbles through React.
        if (held) return;
        // The card's surface or its own bubble (portaled, but this card's in React's tree), so
        // reaching the bubble keeps the hover through its leave grace; the bolt alone does not.
        const target = event.target instanceof Element ? event.target : null;
        const onCardOrBubble = elementInCardHover(target) || Boolean(target && calloutRef.current?.contains(target));
        if (!onCardOrBubble) {
          if (hoverReported.current && onHoverRestCancel?.()) hoverReported.current = false;
          return;
        }
        if (hoverReported.current) return;
        hoverReported.current = true;
        onHoverChange?.(true);
      }}
      onMouseLeave={isMobile ? undefined : () => {
        if (!hoverReported.current) return;
        hoverReported.current = false;
        onHoverChange?.(false);
      }}
      {...longPressHandlers}
      onPointerDown={(event) => {
        // Read before the tap's emulated mouse events, which open the bubble on hover screens.
        calloutOpenAtPointerDown.current = calloutOpen;
        touchFocusPending.current = event.pointerType === "touch" || event.pointerType === "pen";
        onLongPressPointerDown(event);
      }}
    >
      {/* Seat-color left-edge bar — identifies controller at a glance in multiplayer. */}
      <div
        className="pointer-events-none absolute inset-y-0 left-0 z-[1] w-[3px] rounded-l-lg"
        style={{ backgroundColor: seatColor }}
      />
      {/* Card image with explicit inline dimensions (Tailwind can't handle dynamic values) */}
      <div
        style={{
          width: cardSize.width,
          height: cardSize.height,
          ...(singleTargetsIllegal
            ? {
                filter: "grayscale(1) brightness(0.72)",
                transform: "translateY(6px)",
                transition: "filter 120ms ease-out, transform 120ms ease-out",
              }
            : {}),
        }}
        className={`relative overflow-hidden rounded-lg shadow-lg ${ringClass}`}
        data-stack-art-label={displaySourceName}
      >
        {isLoading ? (
          <div
            data-stack-art-loading=""
            className="animate-pulse rounded-lg bg-gray-700 border border-gray-600"
            style={{ width: cardSize.width, height: cardSize.height }}
          />
        ) : !src ? (
          // Issue #6156 on the stack: this path is explicitly token-aware
          // (`stackEntryPicture`), so an artless
          // token's triggered or activated ability landed here and pulsed
          // forever — worse than a blank square, since it implies the art is
          // still coming. Name the source instead.
          <CardArtFallback
            name={displaySourceName}
            nameFontPx={stackNameTitleFontPx(cardSize.height)}
            className="h-full w-full rounded-lg border border-gray-600"
          />
        ) : (
          <CardFoilImage
            ownerFace={ownerFace}
            foilHidden={flightHidden}
            foilObjectId={entry.source_id ?? entry.id}
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={displaySourceName}
            className="h-full w-full object-cover"
            draggable={false}
            onError={() => advanceFailedSource?.(src)}
          />
        )}
      </div>
      {/* @container overlay sized to the card (sibling of the overflow-hidden
          image wrapper, so the pip backdrop isn't clipped at the card edge).
          absolute inset-0 takes its width from the relative outer wrapper, so
          container-type can't collapse it; pips scale in cqi with the stack
          card's width instead of a fixed px size. */}
      {isSpell && displayManaCost && (
        <div className="pointer-events-none absolute inset-0 @container">
          <ManaCostPips cost={displayManaCost} size="fluid" />
        </div>
      )}

      {/* Badge: unimplemented-mechanics warning (issue #4711). Hand and
          battlefield cards already surface this through CardImage; a spell is
          most consequential while it is on the stack about to resolve, so the
          same badge is shown here from the same engine-provided projection. */}
      <UnimplementedMechanicsBadge mechanics={sourceObj?.unimplemented_mechanics} variant="corner" />

      {isTop && copyTag}

      {/* Badge: ×N coalesce count for engine-grouped mass triggers. */}
      {landedCount > 1 && (
        <span
          data-testid="stack-group-count"
          className="pointer-events-none absolute -left-1.5 -top-2 z-30 rounded-full bg-purple-600 px-2 py-0.5 text-[10px] font-bold leading-none text-white shadow-md"
          style={{ fontSize: stackChipFontPx(cardSize.height) }}
        >
          ×{landedCount}
        </span>
      )}

      {/* Badge: "Casting..." for pending spells, "Next" for top of stack. It sits 8px above the
          card; on a small card its line height tightens so it never reaches the printed cost. */}
      {isPending ? (
        <CastingBadge cardSize={cardSize} passThrough={badgePassThrough} />
      ) : isTop && !held && (
        <span data-testid="stack-next-badge" className={`absolute -right-1 rounded-full bg-amber-500 px-2 py-0.5 text-[10px] font-bold text-black shadow-md${badgePassThrough}`} style={cornerBadgeStyle}>
          {t("stack.next")}
        </span>
      )}

      {/* An ability's bolt tab (the mock-up's): it peeks from the card's board-side edge, centred
          on its name strip (below the Next badge on the top card). It shrinks the open bubble
          back into its card, so what is behind it can be clicked, and opens it again. */}
      {!isSpell && (
        <button
          type="button"
          data-testid="stack-callout-toggle"
          // Its own target, not the card: the pointer on it keeps no card preview open.
          {...{ [CARD_HOVER_EXEMPT_ATTRIBUTE]: true }}
          aria-label={t(showCallout ? "stack.hideAbilityText" : "stack.showAbilityText")}
          aria-expanded={showCallout}
          aria-controls={showCallout ? calloutId : undefined}
          // The button is the transparent touch target (toggleHitBox); the drawn tab inside it
          // is the mock-up's 18x26 tab, which also carries its focus ring.
          className="group absolute z-30 bg-transparent p-0 outline-none"
          style={{
            left: toggleHitBox.x,
            top: toggleHitBox.y,
            width: toggleHitBox.width,
            height: toggleHitBox.height,
          }}
          // Its own control: never the card's inspect, target choice or long-press. A mouse or
          // tap leaves focus where it was, so the press is not also focus arriving at the
          // entry; opening claims the bubble for this entry instead, ahead of the focused or
          // hovered one. The one exception is closing a bubble that holds focus: focus moves
          // to this bolt so it doesn't fall to the page. Its keys are the card's: Enter and
          // Space stay on it, others reach the game's shortcuts.
          onPointerDown={(event) => event.stopPropagation()}
          onMouseDown={(event) => event.preventDefault()}
          onClick={(event) => {
            event.stopPropagation();
            if (showCallout) {
              // Focus inside the bubble would go to the page when it closes; keep it on the tab.
              if (calloutRef.current?.contains(document.activeElement)) event.currentTarget.focus();
              setShrinkExit(true);
              onDismissCallout?.();
            } else {
              // Focus inside another card's bubble would be left in that bubble as it goes
              // (inert, then gone); bring it to this tab. Focus anywhere else stays.
              const active = document.activeElement;
              if (active instanceof Element && active.closest("[data-stack-callout]") && !calloutRef.current?.contains(active)) {
                event.currentTarget.focus();
              }
              onClaimCallout?.();
            }
          }}
        >
          <span
            data-testid="stack-callout-toggle-tab"
            className={`absolute flex items-center justify-center bg-violet-600/95 text-white shadow-md ring-1 ring-violet-300/70 group-hover:bg-violet-500 group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white ${calloutSide === "left" ? "rounded-l-full" : "rounded-r-full"}`}
            style={{
              left: toggleBox.x - toggleHitBox.x,
              top: toggleBox.y - toggleHitBox.y,
              width: toggleBox.width,
              height: toggleBox.height,
            }}
          >
            <svg aria-hidden="true" viewBox="0 0 24 24" className="h-[11px] w-[11px]" fill="currentColor">
              <path d="M13 2 4 14h7l-1 8 9-12h-7l1-8z" />
            </svg>
          </span>
        </button>
      )}

      {/* Raised over cards drawn after it, this card covers most of their bolts' touch targets
          (only the tabs show through its holes). Each covered part takes the press for that
          card's bolt. A spell's are in its column (coveredToggleStandIns). */}
      {!isSpell && coveredToggleStandIns(0, 0)}

      {isSpell && (
        // The targets button is a fixed row under the name row; below it one scrolling
        // flow keeps every metadata row above the modes, even at the compact floor.
        // Scrolling the modes never slides the button under the name row.
        <div
          data-testid="stack-spell-column"
          className="absolute right-1 isolate flex flex-col"
          // In line with the name tag's usual place; the stand-ins inside it are placed from here.
          // On a top copy the column ends above the Copy badge so the details never scroll under it.
          style={{
            left: STACK_NAME_TAG_LEFT_PX,
            top: stackFanStepPx(cardSize.height),
            bottom: isTop && isSpellCopy ? stackCopyBadgeColumnBottomPx(cardSize.height) : 0,
          }}
        >
          {targetsPopover && (
            // On touch screens, clear of the next row's bolt: moved in when that is on the left,
            // kept short of it when on the right (the column already stops 4px from the edge).
            <div
              className="shrink-0"
              style={spellRowInset}
            >
              {targetsPopover}
            </div>
          )}
          <div data-testid="stack-spell-details" className="min-h-0 flex-1 overflow-y-auto" style={spellRowInset}>
          {metadata}
          {selectedModeLabels.length > 0 && (
            <section
              aria-label={t("stack.selectedModes")}
              className="game-scaled-chrome mt-1 rounded-b-lg border-t border-white/10 bg-gray-900/95 px-1.5 py-1 backdrop-blur-sm"
            >
              <span className="block break-words text-[10px] font-semibold uppercase tracking-wide text-purple-300">
                {t("stack.selectedModes")}
              </span>
              <ul className="mt-0.5 list-inside list-disc break-words text-[10px] leading-tight text-gray-300">
                {selectedModeLabels.map((label, index) => (
                  <li key={`${index}-${label}`}>{renderDescription(label, sourceName)}</li>
                ))}
              </ul>
            </section>
          )}
          </div>
          {coveredToggleStandIns(STACK_NAME_TAG_LEFT_PX, stackFanStepPx(cardSize.height))}
        </div>
      )}

      {/* The button is a transparent 44px-or-taller touch/keyboard target that ends
          a gutter above the fan step; the visible tag is the flat pill inside it. Player names
          remain engine/lobby data. When X was chosen, its chip sits to the left of the pill on the
          same row, the same height and text size, so it never covers the card's printed name,
          the cost pips or the pill. A covered copy's tag ends the row: the name gives way to it.
          A copy's name stays in the row when nothing covers it, so its button keeps the focus. */}
      {xValue === undefined && !isSpellCopy ? nameTagButton(false) : (
        <div
          className={`pointer-events-none absolute z-20 flex items-start ${copyChipInRow ? "gap-0.5" : "gap-1"}`}
          style={{
            left: nameTagLeft,
            top: stackNameTagHitTopPx(cardSize.height),
            height: stackNameTagHitHeightPx(cardSize.height),
            // The X chip never shrinks; the name truncates only past the card's width less both
            // margins. Only a spell has an X chip (the paid snapshot is a cast's), and a spell's
            // row has no bolt to clear, so this is main's calc(100% - 14px).
            // The copy tag stands 4px from the card's right edge, 2px in the crowded row.
            ...(copyTagInRow ? { width: `calc(100% - ${nameTagLeft + (copyChipInRow ? 2 : 4)}px)` } : { maxWidth: nameRowMaxWidth }),
          }}
        >
          {xValue !== undefined && !copyChipInRow && xChip(false)}
          {nameTagButton(true)}
          {copyTagInRow && copyTag}
        </div>
      )}
      {singleTargetsIllegal && (
        <motion.div
          key={targetsIllegal}
          className="pointer-events-none absolute inset-0 z-40"
          initial={{ opacity: 0, y: 0 }}
          animate={{ opacity: 1, y: 6 }}
          transition={{ duration: 0.12, ease: "easeOut" }}
        >
          <TargetsIllegalMark outline cardSize={cardSize} />
        </motion.div>
      )}
      {groupedTargetsIllegal && (
        <div className="pointer-events-none absolute inset-0 z-40">
          <TargetsIllegalMark cardSize={cardSize} />
        </div>
      )}
      {/* An ability's text and controls: a bubble beside the panel, so nothing covers its card.
          It shows for the entry that resolves next, or the one hovered, focused or tapped,
          and fades in and out (StackCallout's own enter and exit), also when its entry leaves
          the stack (propagate: the card's exit plays the bubble's). */}
      {calloutPresenceMounted && (
      <AnimatePresence propagate custom={shrinkExit} onExitComplete={handleCalloutExitComplete}>
      {showCallout && (
        <StackCallout
          key="callout"
          id={calloutId}
          anchorRef={cardRef}
          anchorOffsetPx={isTop ? Math.round(cardSize.height / 4) : Math.round(stackFanStepPx(cardSize.height) / 2)}
          side={calloutSide}
          preferredWidthPx={stackCalloutWidthPx(cardSize.height)}
          ariaLabel={accessibleEntryName}
          calloutRef={calloutRef}
          picture={held}
          onKeyDown={held ? undefined : handleCalloutKeyDown}
          onFocus={held ? undefined : handleCalloutFocus}
        >
          <div className="px-3 pb-1.5 pt-2.5" style={{ fontSize: stackCalloutFontPx(cardSize.height) }}>
            <RichLabel text={abilityLabel} size="xs" className="block font-semibold leading-tight text-purple-300" />
            {triggerDescription && (
              <CalloutDescription>
                <RichLabel
                  text={triggerDescription}
                  size="xs"
                  className="block whitespace-pre-wrap break-words leading-snug text-slate-100"
                />
              </CalloutDescription>
            )}
            {metadata}
            {/* Wraps in a narrow bubble, so no 44px control is pushed past its edge. */}
            <div className="-mx-1 mt-0.5 flex flex-wrap items-center">
              {targetsPopover}
            {localized?.oracle_text && (
              <PopoverMenu
                ariaLabel={t("stack.readAbility")}
                variant="dialog"
                menuWidthPx={360}
                onOpenChange={handleCalloutMenuChange}
                dismissed={entryDeparted}
                returnFocus={moveFocusToPanel}
                renderTrigger={({ ref, open, toggle }) => (
                  // A small circle inside a transparent 44px button.
                  <button
                    ref={ref}
                    type="button"
                    data-testid="stack-read-ability"
                    aria-label={t("stack.readAbility")}
                    aria-haspopup="dialog"
                    aria-expanded={open}
                    title={t("stack.readAbility")}
                    onPointerDown={(event) => event.stopPropagation()}
                    onClick={toggle}
                    className="group flex h-11 w-11 shrink-0 items-center justify-center bg-transparent p-0 outline-none"
                  >
                    <span
                      className="flex items-center justify-center rounded-full bg-slate-800/90 text-slate-100 shadow-md ring-1 ring-white/25 group-hover:bg-slate-700 group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white"
                      style={{ width: calloutIconPx, height: calloutIconPx }}
                    >
                      <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" aria-hidden="true" style={{ width: calloutIconPx * 0.55, height: calloutIconPx * 0.55 }}>
                        <path d="M3 3h5l2 2 2-2h5v13h-5l-2 2-2-2H3V3Zm7 2v13" />
                      </svg>
                    </span>
                  </button>
                )}
              >
                {(close) => (
                  <div className="p-3">
                    <h2 className="font-semibold text-white">{displaySourceName}</h2>
                    <p className="mt-1 text-xs text-purple-300">{abilityLabel}</p>
                    {triggerDescription && (
                      <div className="mt-3">
                        <h3 className="text-xs text-slate-400">{t("cardTextReference.originalAbility")}</h3>
                        <RichLabel text={triggerDescription} size="xs" className="mt-1 block whitespace-pre-wrap text-sm text-slate-200" />
                      </div>
                    )}
                    <CardTextReference text={localized.oracle_text} />
                    <button type="button" onClick={close} className="mt-3 min-h-11 rounded-lg border border-white/20 px-3 text-sm text-white">
                      {t("common:actions.close")}
                    </button>
                  </div>
                )}
              </PopoverMenu>
            )}
            {/* CR 117.3d: discoverable auto-pass (yield) control on triggered abilities.
                A fixed-size icon-button (amber when a yield stands) is the trigger;
                its accessible label and title describe the state. The menu uses
                PopoverMenu — portaled to <body>, so it escapes the stack panel's
                clipping/transform context, paints above the target-arc overlay, and
                dismisses on outside-click/Escape (the bespoke in-card menu did none of
                these). Each option dispatches SetPriorityYield; the frontend only names
                the source + scope (Add) or echoes a stored YieldTarget (Remove). */}
            {isTriggered && ownSeat !== undefined && (
              <PopoverMenu
                ariaLabel={matchingYield ? t("priorityYield.menuButtonActive") : t("priorityYield.menuButton")}
                ownsActivationKeys
                menuWidthPx={248}
                // Drops any hover or sticky card preview while the player reads the options.
                onOpenChange={handleCalloutMenuChange}
                // Its options act on the ability, so it closes once the ability has left, with
                // the whole stack too; only the read-only dialogs stay through the panel's exit.
                dismissed={entryDeparted || dialogPanelLeaving}
                returnFocus={moveFocusToPanel}
                renderTrigger={({ ref, open, toggle }) => {
                  // A standing yield turns the circle amber.
                  const active = matchingYield != null;
                  return (
                    <button
                      ref={ref}
                      type="button"
                      aria-haspopup="menu"
                      aria-expanded={open}
                      aria-label={active ? t("priorityYield.menuButtonActive") : t("priorityYield.menuButton")}
                      aria-pressed={active}
                      title={active ? t("priorityYield.menuButtonActive") : t("priorityYield.menuButton")}
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={toggle}
                      className="group flex h-11 w-11 shrink-0 items-center justify-center bg-transparent p-0 outline-none"
                    >
                      <span
                        className={`flex shrink-0 items-center justify-center rounded-full shadow-md ring-1 transition-colors group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-1 group-focus-visible:outline-white ${
                          active
                            ? "bg-amber-500/95 text-black ring-amber-300"
                            : open
                              ? "bg-black/70 text-white ring-white/40"
                              : "bg-black/45 text-white/85 ring-white/25 group-hover:bg-black/70 group-hover:text-white group-hover:ring-white/40"
                        }`}
                        style={{ width: calloutIconPx, height: calloutIconPx, padding: calloutIconPx * 0.2 }}
                      >
                        <YieldMuteIcon muted={active} />
                      </span>
                      {/* The bell alone, for room (Howard, 2026-12-05); its name is the full aria-label and title. */}
                    </button>
                  );
                }}
              >
                {(close) => (
                  <>
                    {/* Explanatory header — the "full context" of what this control does,
                        so the scope options below read as a refinement, not a mystery. */}
                    <div className="px-3 pb-2 pt-1.5">
                      <div className="flex items-center gap-1.5 text-sm font-bold text-white">
                        <YieldMuteIcon muted={false} />
                        {t("priorityYield.menuHeader")}
                      </div>
                      <p className="mt-1 text-xs font-normal leading-snug text-gray-400">
                        {t("priorityYield.menuExplainer")}
                      </p>
                    </div>
                    <div className="mx-2 mb-1 border-t border-white/10" />
                    <button
                      role="menuitem"
                      type="button"
                      className="flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-white/10"
                      onClick={() => {
                        dispatchAction({
                          type: "SetPriorityYield",
                          data: { op: { type: "Add", data: { source_id: entry.source_id, scope: "ThisObject" } } },
                        });
                        close();
                      }}
                    >
                      <span className="text-sm font-semibold text-purple-200">{t("priorityYield.yieldThis")}</span>
                      <span className="text-xs font-normal leading-tight text-gray-400">
                        {t("priorityYield.yieldThisHint", { source: displaySourceName })}
                      </span>
                    </button>
                    <button
                      role="menuitem"
                      type="button"
                      className="flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-white/10"
                      onClick={() => {
                        dispatchAction({
                          type: "SetPriorityYield",
                          data: { op: { type: "Add", data: { source_id: entry.source_id, scope: "AllCopies" } } },
                        });
                        close();
                      }}
                    >
                      <span className="text-sm font-semibold text-purple-200">{t("priorityYield.yieldAllCopies")}</span>
                      <span className="text-xs font-normal leading-tight text-gray-400">
                        {t("priorityYield.allCopiesHint", { source: displaySourceName })}
                      </span>
                    </button>
                    {matchingYield && (
                      <button
                        role="menuitem"
                        type="button"
                        className="flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-white/10"
                        onClick={() => {
                          dispatchAction({
                            type: "SetPriorityYield",
                            data: { op: { type: "Remove", data: { target: matchingYield.target } } },
                          });
                          close();
                        }}
                      >
                        <span className="text-sm font-semibold text-amber-200">{t("priorityYield.revoke")}</span>
                        <span className="text-xs font-normal leading-tight text-gray-400">
                          {t("priorityYield.revokeHint")}
                        </span>
                      </button>
                    )}
                  </>
                )}
              </PopoverMenu>
            )}
            </div>
          </div>
        </StackCallout>
      )}
      </AnimatePresence>
      )}
      {showControllerName && (
        <span role="tooltip" className="game-scaled-chrome pointer-events-none absolute bottom-2 left-2 z-40 max-w-[calc(100%-8px)] break-words rounded-md bg-slate-950/95 px-2 py-1 text-[10px] font-semibold text-white shadow-lg ring-1 ring-white/20">
          {controllerName}
        </span>
      )}
    </motion.div>
  );
}

// Bell (will stop for this trigger) vs. bell-off (auto-passing / muted). An SVG
// glyph is theme-aware via `currentColor` and crisp at badge size, unlike an
// emoji whose rendering varies by platform. Paths adapted from Lucide (MIT).
function formatPaidFact(fact: StackPaidFactView, t: TFunction<"game">): string {
  switch (fact.type) {
    case "XValue":
      return t("stack.paidXValue", { value: fact.data.value });
    case "ManaSpent":
      return t("stack.paidManaSpent", { amount: fact.data.amount });
    case "ColorsSpent":
      return t("stack.paidColorsSpent", { count: fact.data.distinct });
    case "Kicked":
      return fact.data.count > 1 ? t("stack.paidKickedTimes", { count: fact.data.count }) : t("stack.paidKicked");
    case "AdditionalCostPaid":
      return t("stack.paidAdditionalCost");
    case "CastVariant":
      return fact.data.variant;
    case "Convoked":
      return t("stack.paidConvoked", { count: fact.data.count });
    default:
      return "";
  }
}


/**
 * An ability's text in its bubble, capped at 40% of the screen's height. When it is longer it
 * scrolls, and it joins the tab order (the bubble's Tab bridge reaches it before the bubble's
 * controls), so the keyboard can reach and scroll its last line; arrow and page keys scroll it.
 */
function CalloutDescription({ children }: { children: ReactNode }) {
  const [element, setElement] = useState<HTMLDivElement | null>(null);
  const [overflows, setOverflows] = useState(false);
  // After every render (new text, new card size) and whenever its box or text resizes.
  useLayoutEffect(() => {
    if (element) setOverflows(element.scrollHeight > element.clientHeight + 1);
  });
  useLayoutEffect(() => {
    if (!element) return;
    const measure = () => setOverflows(element.scrollHeight > element.clientHeight + 1);
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    if (element.firstElementChild) observer.observe(element.firstElementChild);
    return () => observer.disconnect();
  }, [element]);
  return (
    <div
      ref={setElement}
      data-testid="stack-callout-description"
      tabIndex={overflows ? 0 : undefined}
      className="mt-1 max-h-[40vh] overflow-y-auto overscroll-contain rounded-sm focus-visible:outline focus-visible:outline-2 focus-visible:outline-purple-300"
    >
      {children}
    </div>
  );
}

/** Elements Tab reaches inside `root`, in tab order (the shared tab-stop rules); `withRoot`
 *  counts `root` itself first. */
function tabbables(root: HTMLElement, withRoot: boolean): HTMLElement[] {
  // A row veiled for a card flight (visibility: hidden) is laid out but takes no focus, nor
  // does anything inert or hidden; nor does an element with no box.
  const inside = tabbableElements(root).filter((element) => element.getClientRects().length > 0);
  return withRoot && root.tabIndex >= 0 ? [root, ...inside] : inside;
}

/** The element Tab reaches after everything inside `root`, in the page's tab order. */
function tabbableAfter(root: HTMLElement): HTMLElement | undefined {
  return tabStopAfter(root, tabbables(document.body, false), (element) => Boolean(element.closest("[data-stack-callout]")));
}
