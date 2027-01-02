import { type CSSProperties, type ReactNode, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { AnimatePresence, motion, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";

import { BOARD_STACK_SLIDE_MS, clearStackSlideWait, recordStackSlideWait, stackSlideCue } from "../../animation/boardMotion.ts";
import { getTargetsIllegalCuesSnapshot, subscribeTargetsIllegalCues } from "../../animation/targetsIllegalCues.ts";
import { onScreen } from "../animation/cardVfx/cardAnchors.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { stackCalloutFitsBeside } from "./stackCalloutArea.ts";
import { deriveHeldStack, emptyHeldStackMemory, type DrawnStackItem, type HeldStackCard, type HeldStackMemory, type LiveStackItem } from "./heldStackEntries.ts";
import { StackEntry } from "./StackEntry.tsx";
import { incomingCopyIds, settleArrivingCopies, useArrivingCopies } from "./useCopyPeel.ts";
import {
  STACK_STAGGER_X_PX, STACK_TOGGLE_ROOM_QUERY, stackCalloutToggleBox, stackCalloutToggleHitBox, stackFanStepPx, stackRectsCoverEligibleTarget, stackToggleHolesClipPath,
} from "./stackLayout.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { StackPanelLeavingContext } from "./stackPanelLeaving.ts";
import { pressureMultiplier, stackPressureFromLength } from "../../utils/stackPressure.ts";
import { effectiveStackPressure } from "../../utils/stackThroughput.ts";
import { StackTargetArcs } from "./StackTargetArcs.tsx";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import type { MultiplayerBoardLayout } from "../../stores/preferencesStore.ts";
import { useTargetingPromptStore } from "../../stores/targetingPromptStore.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import {
  getObjectChoicePromptKey,
  getSeatCount,
  getWaitingForObjectChoiceIds,
  getWaitingForSelectableObjectIds,
  isSplitBoardActive,
} from "../../viewmodel/gameStateView.ts";
import type { GameState, ObjectId, StackDisplayGroup, StackEntry as StackEntryType, StackEntryDisplay } from "../../adapter/types.ts";
import { getStackCardSize } from "../board/boardSizing.ts";
import { printingComparison } from "../../services/cardImageLookup.ts";
import { DraggableWidget } from "../flexlayout/DraggableWidget.tsx";
import { observeViewportSize, screenScale } from "../../utils/screenScale.ts";

const EMPTY_STACK: StackEntryType[] = [];
const EMPTY_GROUPS: StackDisplayGroup[] = [];
const EMPTY_DETAILS: Record<string, StackEntryDisplay> = {};
const EMPTY_OBJECT_IDS: ObjectId[] = [];

interface DisplayStackEntry {
  entry: StackEntryType;
  choiceObjectId?: ObjectId;
  groupedObjectIds?: ObjectId[];
  groupCount: number;
  /** A temporary row that vanishes in place when it joins its stack group. */
  joinsGroup?: boolean;
}

type DrawnStackRenderEntry =
  | { item: HeldStackCard; held: true; liveIndex: number; heldState: GameState }
  | { item: DrawnStackItem; held: false; liveIndex: number; heldState?: undefined };

interface CalloutSnapshot {
  readonly entryId: ObjectId;
  readonly side: "left" | "right";
}

function ownerArtKey(details: StackEntryDisplay | undefined): string {
  return JSON.stringify(printingComparison(details?.printing, details?.printed_ref));
}

/** A missing details row is missing comparison authority, not an absent printing. */
function shouldSplitStackGroup(
  group: StackDisplayGroup,
  legalMemberIds: readonly ObjectId[],
  detailsByEntry: Readonly<Record<string, StackEntryDisplay>>,
  showOwnerPrintings: boolean,
): boolean {
  if (legalMemberIds.length >= 2) return true;
  if (!showOwnerPrintings) return false;
  const firstKey = ownerArtKey(detailsByEntry[String(group.member_ids[0])]);
  return group.member_ids.some((id) => {
    const details = detailsByEntry[String(id)];
    return !details || ownerArtKey(details) !== firstKey;
  });
}

/** Use the same engine groups and temporary rows for drawing and reserving the pile. */
function stackGroupRows(
  groups: readonly StackDisplayGroup[],
  entries: ReadonlyMap<ObjectId, StackEntryType>,
  choices: ReadonlySet<ObjectId>,
  details: Record<string, StackEntryDisplay>,
  showOwnerPrintings: boolean,
  flies: (id: ObjectId) => boolean,
): DisplayStackEntry[] {
  if (!groups.some((group) => group.count > 1)) {
    return Array.from(entries.values(), (entry) => ({ entry, groupCount: 1 }));
  }
  const rows: DisplayStackEntry[] = [];
  for (const group of groups) {
    if (!entries.has(group.representative)) continue;
    const memberIds = group.member_ids.filter((id) => entries.has(id));
    const split = shouldSplitStackGroup(group, memberIds.filter((id) => choices.has(id)), details, showOwnerPrintings);
    for (const ids of splitStackRows(memberIds, (id) => split || (entries.get(id)?.kind.type === "Spell" && flies(id)))) {
      const entry = entries.get(ids[0])!;
      rows.push({
        entry,
        choiceObjectId: ids.find((id) => choices.has(id)),
        groupedObjectIds: ids.length > 1 ? ids : undefined,
        groupCount: ids.length,
        joinsGroup: !split && entry.id !== group.representative,
      });
    }
  }
  return rows;
}

/** Cut the engine's bottom-first members at each entry that needs its own row. */
function splitStackRows(memberIds: readonly ObjectId[], solo: (id: ObjectId) => boolean): ObjectId[][] {
  const rows: ObjectId[][] = [];
  let run: ObjectId[] | undefined;
  for (const id of memberIds) {
    if (solo(id)) {
      rows.push([id]);
      run = undefined;
    } else {
      if (!run) {
        run = [];
        rows.push(run);
      }
      run.push(id);
    }
  }
  return rows;
}

const STAGGER_X = STACK_STAGGER_X_PX;
const PANEL_PADDING_X = 16;
/** How long a card stays hovered after the pointer leaves it, to reach its callout. */
const STACK_CALLOUT_HOVER_GRACE_MS = 250;
/** How long the pointer rests on a covered card before it takes the hover (and is raised). */
const STACK_COVERED_HOVER_REST_MS = 150;
const PANEL_PADDING_Y = 14;
const PANEL_HEADER_HEIGHT = 44;
// The entire collapsed tab remains on screen at either dock edge.
const COLLAPSED_PEEK_PX = 44;
const STACK_RIGHT_OFFSET_PX = 112;
// Minimum gap kept between the panel and the top/bottom viewport edges so the
// header controls never clip off-screen on short windows or deep stacks.
const VERTICAL_VIEWPORT_INSET = 12;
// Gap kept between the panel's header and the targeting prompt, above or below it.
const TARGETING_PROMPT_GAP = 8;
// Gap kept between the panel's bottom and the top of the action rail below it.
const ACTION_RAIL_GAP = 8;
// The panel's border (`border`, 1px on each edge) takes this much of its height.
const PANEL_BORDER_HEIGHT = 2;
// The least the panel shrinks to: its header inside its border.
const MIN_PANEL_HEIGHT = PANEL_HEADER_HEIGHT + PANEL_BORDER_HEIGHT;
// The Flex Layout zones of this panel and of the action rail: the `flexZone`
// this file and GamePage give their DraggableWidgets.
const STACK_PANEL_ZONE = "stackPanel";
const ACTION_RAIL_SELECTOR = '[data-flex-zone="actionRail"]';
/** The rail parts the stack keeps clear of: the status line and buttons, and Undo (its host is
 *  zero-width, so Undo counts by itself). Not the commander's home: as on main, where the
 *  commander is a board card, an open stack floats over the commander. */
const ACTION_RAIL_PARTS = "[data-player-hud-side-host] > *, [data-mobile-action-left], [data-mobile-action-right]";

/** The top of those rail parts the stack panel would cover (they overlap it across), in the
 *  board's coordinates; null when none does. */
function railTopUnder(rail: HTMLElement | null, panelRect: DOMRect, originTop: number): number | null {
  if (!rail) return null;
  const parts = Array.from(rail.querySelectorAll<HTMLElement>(ACTION_RAIL_PARTS), (part) => part.getBoundingClientRect())
    .filter((part) => part.width > 0 && part.height > 0);
  // A rail drawn without these parts counts as one box.
  const tops = (parts.length ? parts : [rail.getBoundingClientRect()])
    .filter((part) => part.left < panelRect.right && part.right > panelRect.left)
    .map((part) => part.top);
  return tops.length ? Math.min(...tops) - originTop : null;
}

function getViewportSize() {
  if (typeof window === "undefined") {
    return { width: 1440, height: 900 };
  }
  return { width: window.innerWidth, height: window.innerHeight };
}

type StackPanelAnchorStyle = CSSProperties & {
  "--stack-safe-top": string;
  "--stack-safe-bottom": string;
  "--stack-safe-left": string;
  "--stack-safe-right": string;
};

interface StackBoardBounds {
  height: number;
  originTop: number;
  top: number;
  bottom: number;
  left: number;
  right: number;
  anchorLeft: number;
  anchorWidth: number;
  railTop: number | null;
}

/** Measure the paint-contained board, not the window: the log can take either
 * dimension. Rail and prompt coordinates are converted to that same space.
 * `onChange` runs too whenever the panel, board, rail or menu changes size or style,
 * including each frame of a drag, which moves the panel by its widget's transform and
 * re-renders nothing (the bounds here can stay the same). */
function useStackBoardBounds(panel: HTMLElement | null, onChange?: () => void): StackBoardBounds | null {
  const [bounds, setBounds] = useState<StackBoardBounds | null>(null);
  const measure = useCallback(() => {
    if (!panel) return;
    const viewport = getViewportSize();
    const board = panel.closest<HTMLElement>(".contain-paint");
    const boardRect = board?.getBoundingClientRect();
    const originLeft = boardRect?.left ?? 0;
    const originTop = boardRect?.top ?? 0;
    const width = boardRect?.width ?? viewport.width;
    const height = boardRect?.height ?? viewport.height;
    const style = getComputedStyle(panel);
    const safe = (edge: string) => Number.parseFloat(style.getPropertyValue(`--stack-safe-${edge}`)) || 0;
    const rail = document.querySelector<HTMLElement>(ACTION_RAIL_SELECTOR);
    const menuRect = board?.querySelector<HTMLElement>("[data-game-menu-anchor]")?.getBoundingClientRect();
    const panelRect = panel.getBoundingClientRect();
    const left = Number.parseFloat(style.left);
    const right = Number.parseFloat(style.right);
    const next: StackBoardBounds = {
      height,
      originTop,
      // Persistent chrome paints above the stack. A shortened board or saved
      // horizontal offset must not put the header behind its menu/badge row.
      top: Math.max(
        Math.max(0, -originTop) + Math.max(VERTICAL_VIEWPORT_INSET, safe("top")),
        menuRect && menuRect.left < panelRect.right && menuRect.right > panelRect.left
          ? menuRect.bottom - originTop + TARGETING_PROMPT_GAP : 0,
      ),
      bottom: Math.min(height, viewport.height - originTop) - Math.max(VERTICAL_VIEWPORT_INSET, safe("bottom")),
      left: Math.max(0, -originLeft) + safe("left"),
      right: Math.min(width, viewport.width - originLeft) - safe("right"),
      // Resolved CSS edges retain fractions that offsetLeft rounds away.
      anchorLeft: Number.isFinite(left) ? left
        : Number.isFinite(right) ? width - right - panelRect.width : panel.offsetLeft,
      anchorWidth: panelRect.width,
      railTop: railTopUnder(rail, panelRect, originTop),
    };
    setBounds((current) => current && (Object.keys(next) as Array<keyof StackBoardBounds>).every((key) => {
      const a = current[key];
      const b = next[key];
      return a === b || (a !== null && b !== null && Math.abs(a - b) < 0.05);
    }) ? current : next);
  }, [panel]);

  useLayoutEffect(() => measure());
  useLayoutEffect(() => {
    if (!panel) return;
    const rail = document.querySelector<HTMLElement>(ACTION_RAIL_SELECTOR);
    const board = panel.closest<HTMLElement>(".contain-paint");
    const menu = board?.querySelector<HTMLElement>("[data-game-menu-anchor]");
    const changed = () => {
      measure();
      onChange?.();
    };
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(changed);
    // Observe the board even when the rail is absent or sits beside the stack.
    for (const element of new Set([panel, board, rail, rail?.parentElement, menu])) {
      if (element) resizeObserver?.observe(element);
    }
    const styleObserver = new MutationObserver(changed);
    for (const element of [panel, board, rail, menu]) {
      if (element) styleObserver.observe(element, { attributes: true, attributeFilter: ["style"] });
    }
    return () => {
      resizeObserver?.disconnect();
      styleObserver.disconnect();
    };
  }, [panel, measure, onChange]);
  return bounds;
}

interface StackPileScrollerProps {
  /** The entry that resolves next, drawn last, at the bottom of the pile. */
  nextToResolveId: ObjectId | undefined;
  /** The whole pile's height. */
  pileHeight: number;
  /** How much of the pile the panel's height leaves out, which is the scroll
   *  that shows the pile's end. 0 when the whole pile fits. */
  scrollEnd: number;
  children: ReactNode;
}

/**
 * The panel's body under its header, which scrolls the pile when the panel is
 * too short for all of it (#11119), and clips it when it fits.
 *
 * It shows the end of the pile, where the entry that resolves next is drawn,
 * whenever that entry or the pile's height changes. When only the room
 * changes (the action rail growing as its buttons appear, a targeting prompt
 * pushing the panel down), it keeps a player who was at the end there and
 * leaves anyone who scrolled up where they are; within a pixel of the end
 * counts as there, since a browser can round a fractional scroll position.
 * The end comes from the panel's geometry rather than `scrollHeight`, which
 * also counts a resolved entry still animating out below the pile.
 *
 * A swipe here scrolls on a touch screen: nothing in the pile is draggable (an
 * entry's long-press preview reads pointer events without cancelling them),
 * and `touch-pan-y` claims vertical pans, as the game menu's scrolling list
 * does. `layoutScroll` lets the entries' layout animations account for the
 * scroll offset.
 */
function StackPileScroller({ nextToResolveId, pileHeight, scrollEnd, children }: StackPileScrollerProps) {
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const shownRef = useRef<Pick<StackPileScrollerProps, "nextToResolveId" | "pileHeight" | "scrollEnd"> | null>(null);

  useLayoutEffect(() => {
    const scroller = scrollerRef.current;
    if (!scroller) return;
    const shown = shownRef.current;
    shownRef.current = { nextToResolveId, pileHeight, scrollEnd };
    const showEnd =
      shown === null ||
      shown.nextToResolveId !== nextToResolveId ||
      shown.pileHeight !== pileHeight ||
      scroller.scrollTop >= shown.scrollEnd - 1;
    if (showEnd) {
      scroller.scrollTop = scrollEnd;
    }
  }, [nextToResolveId, pileHeight, scrollEnd]);

  const overflowClassName = scrollEnd > 0
    ? "touch-pan-y overflow-y-auto overflow-x-hidden overscroll-contain thin-scrollbar"
    : "overflow-hidden";
  return (
    <motion.div
      ref={scrollerRef}
      layoutScroll
      data-testid="stack-pile-scroller"
      data-stack-pile-scroller
      className={`relative min-h-0 flex-1 ${overflowClassName}`}
    >
      {children}
    </motion.div>
  );
}

export function StackDisplay({
  effectiveMultiplayerBoardLayout,
}: {
  effectiveMultiplayerBoardLayout: MultiplayerBoardLayout;
}) {
  const { t } = useTranslation("game");
  const shouldReduceMotion = useReducedMotion() === true;
  const gameState = useGameStore((s) => s.gameState);
  const commitSeq = useGameStore((s) => s.lastCommittedSeq);
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const activeStep = useAnimationStore((s) => s.activeStep);
  const cancellation = useAnimationStore((s) => s.presentationCancellationGeneration);
  const abandonedSeq = useAnimationStore((s) => s.abandonedSnapshotSeq);
  const instant = usePreferencesStore((s) => s.animationSpeedMultiplier <= 0);
  // Copies whose announcement is still fresh and eligible to fly: each is drawn
  // as its own row, then joins its group when its flight ends.
  const arrivingCopies = useArrivingCopies();
  const pace = usePresentationPace();
  const rewindCount = useGameStore((s) => s.rewindCount);
  const cues = useSyncExternalStore(
    subscribeTargetsIllegalCues,
    getTargetsIllegalCuesSnapshot,
    getTargetsIllegalCuesSnapshot,
  );
  const [reserved, reserve] = useState<{ seq: number; next: GameState; incomingCopies: ReadonlySet<ObjectId>; pace: number; generation: number; cancellation: number }>();
  const heldMemoryRef = useRef<HeldStackMemory | null>(null);
  const previousGeometryRef = useRef({ held: false, depth: 0, cardDepth: 0, width: 0, height: 0 });
  const panelOpenRef = useRef(false);
  const lastLiveCalloutRef = useRef<CalloutSnapshot | null>(null);
  const heldCalloutRef = useRef<CalloutSnapshot | null>(null);
  const [holdSlide, setHoldSlide] = useState<{ pace: number; seq: number } | null>(null);
  const holdSlideSeq = useRef(0);
  const stack = gameState?.stack ?? EMPTY_STACK;
  // Engine-authored stack grouping rides on the same state snapshot that
  // carries `state.stack` (see `engine::game::derived_views`). Reading
  // directly from the selector makes the grouped view atomically
  // consistent with the stack it describes — no async RPC, no race guard,
  // no generation counter. Absent `derived` (legacy cached state) falls
  // through to one-per-entry rendering below.
  const groups = useGameStore(
    (s) => s.gameState?.derived?.stack_display_groups ?? EMPTY_GROUPS,
  );
  const stackEntryDetails = useGameStore(
    (s) => s.gameState?.derived?.stack_entry_details ?? EMPTY_DETAILS,
  );
  const waitingFor = useGameStore((s) => s.waitingFor);
  const canActForWaitingState = useCanActForWaitingState();
  // Keep AnimatePresence alive for the render that removes its last child.
  const [panelExited, setPanelExited] = useState(stack.length === 0);
  const [userCollapsed, setUserCollapsed] = useState(false);
  // Tracks whether the stack auto-collapsed because it covered an eligible
  // battlefield target (#12448), or was manually re-expanded for that prompt.
  // Clears when the prompt ends so the stack restores without overriding a
  // manual collapse.
  const [autoCollapse, setAutoCollapse] = useState<{
    promptKey: string;
    state: "collapsed" | "dismissed";
  } | null>(null);
  const selectableObjectIds = useMemo(
    () => canActForWaitingState
      ? getWaitingForSelectableObjectIds(waitingFor, gameState?.objects, gameState?.allows_cancel_cast)
      : EMPTY_OBJECT_IDS,
    [canActForWaitingState, waitingFor, gameState?.objects, gameState?.allows_cancel_cast],
  );
  const hasEligibleStackTarget = selectableObjectIds.length > 0
    && stack.some((entry) => selectableObjectIds.includes(entry.id));
  const autoCollapsePromptKey = selectableObjectIds.length > 0 && !hasEligibleStackTarget
    ? getObjectChoicePromptKey(waitingFor, selectableObjectIds)
    : null;
  const activeAutoCollapse = autoCollapsePromptKey !== null && autoCollapse?.promptKey === autoCollapsePromptKey
    ? autoCollapse.state
    : null;
  const isAutoCollapsed = !userCollapsed && activeAutoCollapse === "collapsed";
  const isCollapsed = userCollapsed || isAutoCollapsed;
  const toggleRef = useRef<HTMLButtonElement>(null);
  const restoreToggleFocus = useRef(false);
  const toggleCollapsed = (button: HTMLButtonElement) => {
    restoreToggleFocus.current = document.activeElement === button;
    if (isAutoCollapsed && autoCollapsePromptKey !== null) {
      setAutoCollapse({ promptKey: autoCollapsePromptKey, state: "dismissed" });
      return;
    }
    if (userCollapsed && autoCollapsePromptKey !== null) {
      setAutoCollapse({ promptKey: autoCollapsePromptKey, state: "dismissed" });
    }
    setUserCollapsed((collapsed) => !collapsed);
  };
  useLayoutEffect(() => {
    setAutoCollapse((current) =>
      current !== null && current.promptKey !== autoCollapsePromptKey ? null : current,
    );
  }, [autoCollapsePromptKey]);
  useLayoutEffect(() => {
    if (!restoreToggleFocus.current) return;
    restoreToggleFocus.current = false;
    // The replacement can still be offscreen during the collapse spring.
    // Focus must not scroll the board's overflow-hidden containing block.
    toggleRef.current?.focus({ preventScroll: true });
  }, [isCollapsed]);
  const [viewport, setViewport] = useState(getViewportSize);
  const [hoveredStackEntryId, setHoveredStackEntryId] = useState<ObjectId | null>(null);
  const [focusedStackEntryId, setFocusedStackEntryId] = useState<ObjectId | null>(null);
  const [pinnedStackEntryId, setPinnedStackEntryId] = useState<ObjectId | null>(null);
  // The entry whose bubble its bolt tab opened. The tab leaves focus where it was, so this
  // shows ahead of the focused or hovered entry's until another entry is asked for (hovered,
  // focused, tapped), its own bubble is shut, or a press lands off the stack.
  const [claimedStackEntryId, setClaimedStackEntryId] = useState<ObjectId | null>(null);
  // The entries drawn now. A card that has left the stack still plays its exit under the
  // pointer with its last props; what it asks for (hover, focus, tap, its bolt tab) no longer
  // takes the selection from the entries still there.
  const liveEntryIds = useRef<ReadonlySet<ObjectId>>(new Set());
  const isLiveEntry = (entryId: ObjectId) => liveEntryIds.current.has(entryId);
  const releaseClaimFor = useCallback((entryId: ObjectId) => {
    if (!liveEntryIds.current.has(entryId)) return;
    setClaimedStackEntryId((current) => current === null || current === entryId ? current : null);
  }, []);
  // The entries whose bubbles Escape or the bolt tab shut. Each stays shut, also as the default
  // bubble, until that entry itself is asked for again (hovered, clicked or tapped, or focus
  // arriving at it); focus or hover leaving, or another entry asked for or shut, does not reopen it.
  // A card drawn for a folded group stands for all its members: shutting or asking for it shuts or
  // asks for each of them, and it is shut while any of them is.
  const [dismissedCalloutEntryIds, setDismissedCalloutEntryIds] = useState<ReadonlySet<ObjectId>>(() => new Set());
  const clearCalloutDismissal = useCallback((memberIds: readonly ObjectId[]) => {
    setDismissedCalloutEntryIds((current) => {
      if (!memberIds.some((id) => current.has(id))) return current;
      const next = new Set(current);
      for (const id of memberIds) next.delete(id);
      return next;
    });
  }, []);
  const dismissCallout = useCallback((memberIds: readonly ObjectId[]) => {
    setDismissedCalloutEntryIds((current) => {
      if (memberIds.every((id) => current.has(id))) return current;
      const next = new Set(current);
      for (const id of memberIds) next.add(id);
      return next;
    });
  }, []);
  // Whether an ability callout fits beside the panel, measured after every render (resize,
  // dock and scale all re-render), on each frame of a drag (see useStackBoardBounds), and
  // when the panel's slide-in or collapse settles.
  const stackPanelRef = useRef<HTMLDivElement>(null);
  const [calloutFitsBeside, setCalloutFitsBeside] = useState(true);
  const measureCalloutFit = useCallback(() => {
    if (stackPanelRef.current) setCalloutFitsBeside(stackCalloutFitsBeside(stackPanelRef.current));
  }, []);
  useLayoutEffect(measureCalloutFit);
  // User-chosen dock edge. Lives in preferences (not local state) because this
  // component unmounts whenever the stack empties — local state would reset the
  // choice on every resolution.
  const stackDockSide = usePreferencesStore((s) => s.stackDockSide);
  const setStackDockSide = usePreferencesStore((s) => s.setStackDockSide);
  const dockedLeft = stackDockSide === "left";
  const calloutSide = dockedLeft ? "right" : "left";
  // User size multiplier over the viewport-derived auto-scale (absent ⇒ 1).
  // Cards derive width AND height from one scale, so this stays aspect-correct.
  const userStackScale = usePreferencesStore((s) => s.flexLayout.scales?.stack) ?? 1;
  const showOwnerPrintings = usePreferencesStore((s) => s.showOwnerPrintings);
  // Where the targeting prompt sits, both edges 0 while none is shown.
  // TargetingOverlay publishes them; see the top clamp below for their use.
  const targetingPromptTopPx = useTargetingPromptStore((s) => s.topPx);
  const targetingPromptBottomPx = useTargetingPromptStore((s) => s.bottomPx);
  const [panelAnchor, setPanelAnchor] = useState<HTMLElement | null>(null);
  const attachPanel = useCallback((container: HTMLDivElement | null) => {
    setPanelAnchor(container?.closest<HTMLElement>(`[data-flex-zone="${STACK_PANEL_ZONE}"]`) ?? null);
  }, []);
  // The bubble room is re-measured on every render (a resize re-renders through
  // observeViewportSize below) and, through the board observers, on each frame of a drag,
  // so the bubble that opens unasked follows where the panel is now.
  const boardBounds = useStackBoardBounds(panelAnchor, measureCalloutFit);
  const actionRailTopPx = boardBounds?.railTop ?? null;
  const anchorWidth = boardBounds?.anchorWidth || null;

  useEffect(() => observeViewportSize(() => setViewport(getViewportSize())), []);

  // Leaving a card whose callout is open keeps it hovered for a moment, so the pointer can cross
  // the gap to the callout beside the panel; entering the callout (a child of the card in React)
  // hovers it again. A card with no callout lets go at once.
  const hoverLeaveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  // A covered card takes the hover only once the pointer rests on it. Its visible strip
  // runs beside the bolt tab of the card over it, and selecting it at once would raise it
  // whole over that tab while the pointer crosses the strip to reach the tab.
  const hoverEnterTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hoverEnterEntry = useRef<ObjectId | null>(null);
  const cancelHoverEnter = useCallback(() => {
    if (hoverEnterTimer.current !== null) clearTimeout(hoverEnterTimer.current);
    hoverEnterTimer.current = null;
    hoverEnterEntry.current = null;
  }, []);
  // The pointer reached the covered card's own bolt tab before its rest ended: the card does not
  // take the hover, so its closed bubble waits for the tab's click.
  const cancelHoverRestFor = useCallback((entryId: ObjectId) => {
    if (hoverEnterEntry.current !== entryId) return false;
    cancelHoverEnter();
    return true;
  }, [cancelHoverEnter]);
  const hoverTarget = useRef<ObjectId | null>(null);
  const handleStackEntryHover = useCallback((entryId: ObjectId, hovered: boolean, calloutOpen: boolean, drawnOnTop: boolean) => {
    // A card that has left the stack takes no hover (its exit may still play under the pointer).
    if (hovered && !liveEntryIds.current.has(entryId)) return;
    const takeHover = () => {
      if (!liveEntryIds.current.has(entryId)) return;
      if (hoverLeaveTimer.current !== null) {
        clearTimeout(hoverLeaveTimer.current);
        hoverLeaveTimer.current = null;
      }
      hoverTarget.current = entryId;
      // Hovering selects; the card itself (not its bolt tab) asks for a shut bubble again
      // through onAskCallout, so returning to the tab to reopen does not reopen it first.
      setHoveredStackEntryId(entryId);
      releaseClaimFor(entryId);
    };
    cancelHoverEnter();
    if (hovered) {
      if (drawnOnTop) {
        takeHover();
        return;
      }
      hoverEnterEntry.current = entryId;
      hoverEnterTimer.current = setTimeout(() => {
        hoverEnterTimer.current = null;
        hoverEnterEntry.current = null;
        takeHover();
      }, STACK_COVERED_HOVER_REST_MS);
      return;
    }
    // Leaving a card that never took the hover (the pointer only crossed it) lets the card
    // that has it, and that card's leave grace, be.
    if (hoverTarget.current !== entryId) return;
    hoverTarget.current = null;
    if (hoverLeaveTimer.current !== null) {
      clearTimeout(hoverLeaveTimer.current);
      hoverLeaveTimer.current = null;
    }
    if (!calloutOpen) {
      setHoveredStackEntryId((current) => current === entryId ? null : current);
      return;
    }
    hoverLeaveTimer.current = setTimeout(() => {
      hoverLeaveTimer.current = null;
      setHoveredStackEntryId((current) => current === entryId ? null : current);
    }, STACK_CALLOUT_HOVER_GRACE_MS);
  }, [cancelHoverEnter, releaseClaimFor]);
  useEffect(() => () => {
    if (hoverLeaveTimer.current !== null) clearTimeout(hoverLeaveTimer.current);
    cancelHoverEnter();
  }, [cancelHoverEnter]);

  // The entry focus is in now, kept beside the state so a focus event can tell arriving
  // focus (from outside the entry and its bubble) from focus moving inside them.
  const focusedEntryRef = useRef<ObjectId | null>(null);
  const handleStackEntryFocus = useCallback((entryId: ObjectId, memberIds: readonly ObjectId[], focused: boolean) => {
    // Focus reaching a card that has left the stack (it is inert, so only by script) changes
    // nothing; focus leaving one still clears it.
    if (focused && !liveEntryIds.current.has(entryId)) return;
    const arriving = focused && focusedEntryRef.current !== entryId;
    const current = focusedEntryRef.current;
    focusedEntryRef.current = focused ? entryId : current === entryId ? null : current;
    setFocusedStackEntryId(focusedEntryRef.current);
    // Focus arriving at the shut bubble's own entry asks for it again (as hovering, clicking
    // or tapping it does). Focus leaving, or moving inside the entry and its bubble (Escape inside a bubble
    // focuses its card first), keeps it shut.
    // Any focus in an entry, arriving or moving within it (Tab back into keyboard use), takes
    // the selection back from another entry's bolt-tab claim.
    if (focused) releaseClaimFor(entryId);
    if (arriving) clearCalloutDismissal(memberIds);
  }, [clearCalloutDismissal, releaseClaimFor]);

  const holdsSelection = pinnedStackEntryId !== null || claimedStackEntryId !== null;
  useEffect(() => {
    if (!holdsSelection) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof Element && target.closest("[data-stack-entry], [data-stack-callout]")) return;
      setPinnedStackEntryId(null);
      setClaimedStackEntryId(null);
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    return () => window.removeEventListener("pointerdown", onPointerDown, true);
  }, [holdsSelection]);

  // Engine groups remain authoritative. One display-only split decision governs
  // both the drawn entries and the DOM representatives used by target arcs.
  const entryById = new Map(stack.map((e) => [e.id, e] as const));
  const choiceObjectIds = new Set(getWaitingForObjectChoiceIds(waitingFor));
  const stackEntryRepresentatives = new Map<ObjectId, ObjectId>();
  for (const entry of stack) {
    stackEntryRepresentatives.set(entry.id, entry.id);
  }
  const pacing = pressureMultiplier(effectiveStackPressure(stack.length));
  const copyFlights = !instant && !shouldReduceMotion && pacing > 0;
  // A copy that arrives with flights disabled counts as shown even if they are re-enabled.
  useLayoutEffect(() => {
    if (!copyFlights) settleArrivingCopies();
  }, [copyFlights, arrivingCopies]);
  const groupedStack = stackGroupRows(groups, entryById, choiceObjectIds, stackEntryDetails, showOwnerPrintings,
    (id) => copyFlights && arrivingCopies.has(id));
  for (const { entry, groupedObjectIds } of groupedStack) {
    for (const id of groupedObjectIds ?? []) stackEntryRepresentatives.set(id, entry.id);
  }
  // Cards in the committed stack. The slide to the next board is measured from
  // these; what the player can use comes from `liveStack` below.
  const boardDepth = groupedStack.length;
  const session = { generation, rewindCount };
  const canHold = !shouldReduceMotion && !instant;
  const boardInputs: LiveStackItem[] = groupedStack.map((entry) => ({
    ...entry,
    details: stackEntryDetails[String(entry.entry.id)],
  }));
  const heldDraw = deriveHeldStack({
    memory: heldMemoryRef.current ?? emptyHeldStackMemory(session),
    board: boardInputs,
    cues,
    gameState: gameState ?? null,
    session,
    canHold,
  });
  useLayoutEffect(() => {
    heldMemoryRef.current = heldDraw.memory;
  });
  // The one answer to which entries are still in play: a grey card is a picture
  // from its first frame, before and after the board that removes it commits.
  const liveStack = heldDraw.failedIds.size === 0
    ? stack
    : stack.filter((entry) => !heldDraw.failedIds.has(entry.id));
  const hasLiveStack = liveStack.length > 0;
  const displayStack = heldDraw.live.map((item) => item.entry);
  const liveDepth = displayStack.length;
  const liveTopEntry = displayStack[liveDepth - 1];
  const heldCards: readonly HeldStackCard[] = heldDraw.held;
  const holdingCards = heldCards.length > 0;
  const drawnEntries: DrawnStackRenderEntry[] = [
    ...heldCards.map((item): DrawnStackRenderEntry => ({
      item, held: true, liveIndex: -1, heldState: item.heldState,
    })),
    ...heldDraw.live.map((item, liveIndex): DrawnStackRenderEntry => ({
      item, held: false, liveIndex,
    })),
  ].sort((a, b) => a.item.index - b.item.index);
  const drawnExtent = drawnEntries.reduce((max, { item }) => Math.max(max, item.index + 1), 0);
  const panelOpen = hasLiveStack || holdingCards;
  useEffect(() => {
    if (panelOpen) setPanelExited(false);
  }, [panelOpen]);
  /** How many rows the pile will draw once the incoming board commits. */
  const depthOf = (next: GameState, incomingCopies: ReadonlySet<ObjectId>): number => {
    const nextCopyFlights = !instant && !shouldReduceMotion && stackPressureFromLength(next.stack.length) !== "Instant";
    return stackGroupRows(
      next.derived?.stack_display_groups ?? EMPTY_GROUPS,
      new Map(next.stack.map((entry) => [entry.id, entry])),
      new Set(getWaitingForObjectChoiceIds(next.waiting_for)),
      next.derived?.stack_entry_details ?? EMPTY_DETAILS,
      showOwnerPrintings,
      (id) => nextCopyFlights && (arrivingCopies.has(id) || incomingCopies.has(id)),
    ).length;
  };
  const lastSettledSeq = Math.max(commitSeq, abandonedSeq);
  const reservation = reserved && !isCollapsed && !shouldReduceMotion && !instant &&
    reserved.generation === generation && reserved.cancellation === cancellation && reserved.seq > lastSettledSeq &&
    (!activeStep || activeStep.snapshotSeq === reserved.seq)
    // Counted again on every drawing: a copy that lands folds rows together under a reservation already made.
    ? { ...reserved, depth: depthOf(reserved.next, reserved.incomingCopies) }
    : undefined;
  // The reservation outlives a beat; read it without re-running the effect
  // when its timer sets or refreshes it.
  const reservationRef = useRef(reservation);
  reservationRef.current = reservation;
  useLayoutEffect(() => {
    if (!activeStep) return;
    const noSlide = () => recordStackSlideWait(activeStep, 0);
    const panel = stackPanelRef.current;
    if (!panel || !onScreen(panel) || activeStep.snapshotSeq <= lastSettledSeq
      || shouldReduceMotion || instant || isCollapsed || boardDepth === 0) {
      noSlide();
      return;
    }
    const cue = stackSlideCue(activeStep.effects);
    const { animationNewState: next, animationNewEvents } = useAnimationStore.getState();
    if (!cue || !next || !(pace * cue.pacing > 0)) {
      noSlide();
      return;
    }
    const incomingCopies = incomingCopyIds(animationNewEvents);
    const nextDepth = depthOf(next, incomingCopies);
    if (nextDepth < 1 || Math.sign(nextDepth - boardDepth) !== cue.delta) {
      noSlide();
      return;
    }
    // A later beat of the same snapshot whose reserved depth already equals
    // this target has no slide of its own to wait for.
    if (reservationRef.current?.depth === nextDepth) {
      noSlide();
      return;
    }
    const timeScale = pace * cue.pacing;
    // The slide this render schedules is the only board-flight wait the step shows.
    recordStackSlideWait(activeStep, (cue.delay + BOARD_STACK_SLIDE_MS) * cue.pacing);
    const timer = setTimeout(() => reserve({
      seq: activeStep.snapshotSeq, next, incomingCopies, pace: timeScale, generation, cancellation,
    }), cue.delay * timeScale);
    return () => {
      clearStackSlideWait(activeStep);
      clearTimeout(timer);
    };
    // `depthOf` reads nothing that is not listed here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeStep, arrivingCopies, cancellation, boardDepth, generation, instant, isCollapsed, lastSettledSeq, pace, shouldReduceMotion, showOwnerPrintings]);
  const displayIdsKey = displayStack.map((entry) => entry.id).join(" ");
  useLayoutEffect(() => {
    const ids = new Set(displayIdsKey === "" ? [] : displayIdsKey.split(" ").map(Number));
    liveEntryIds.current = ids;
    // A covered card that leaves while the pointer rests on it never takes the hover.
    if (hoverEnterEntry.current !== null && !ids.has(hoverEnterEntry.current)) cancelHoverEnter();
  }, [displayIdsKey, cancelHoverEnter]);
  // A row that joined its group is gone: the focus and selection it had pass to the
  // group's row. (Hover does not: the pointer finds the card now under it.) Any other row keeps its own handling.
  const joiningIds = groupedStack.filter((entry) => entry.joinsGroup).map(({ entry }) => entry.id);
  const joiningIdsKey = joiningIds.join(" ");
  const joiningIdsRef = useRef<readonly ObjectId[]>([]);
  useLayoutEffect(() => {
    const joined = new Map(joiningIdsRef.current.flatMap((id): [ObjectId, ObjectId][] => {
      const row = stackEntryRepresentatives.get(id);
      return row === undefined || row === id ? [] : [[id, row]];
    }));
    joiningIdsRef.current = joiningIds;
    if (joined.size === 0) return;
    const rowNow = (id: ObjectId | null) => id === null ? null : joined.get(id) ?? id;
    setPinnedStackEntryId(rowNow);
    setClaimedStackEntryId(rowNow);
    // From this render: the row that left has given its focus to the panel by now.
    const row = focusedStackEntryId === null ? undefined : joined.get(focusedStackEntryId);
    if (row !== undefined) stackPanelRef.current?.querySelector<HTMLElement>(`[data-stack-entry="${row}"]`)?.focus({ preventScroll: true });
    // The rest is read from the render in which those rows changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [joiningIdsKey]);
  // A shut bubble's card that has left the stack is never asked for again: forget it. This
  // follows the stack itself, not the drawn entries: a member folded into its group (owner
  // printings turned off) is still on the stack, and keeps its dismissal for when it is drawn again.
  const stackIdsKey = stack.map((entry) => entry.id).join(" ");
  useLayoutEffect(() => {
    const ids = new Set(stackIdsKey === "" ? [] : stackIdsKey.split(" ").map(Number));
    setDismissedCalloutEntryIds((current) => {
      if (Array.from(current).every((entryId) => ids.has(entryId))) return current;
      return new Set(Array.from(current).filter((entryId) => ids.has(entryId)));
    });
  }, [stackIdsKey]);
  const pinnedEntry = displayStack.find((entry) => entry.id === pinnedStackEntryId);
  useEffect(() => {
    if (pinnedStackEntryId !== null && !pinnedEntry) setPinnedStackEntryId(null);
  }, [pinnedStackEntryId, pinnedEntry]);
  const claimedEntry = displayStack.find((entry) => entry.id === claimedStackEntryId);
  useEffect(() => {
    if (claimedStackEntryId !== null && !claimedEntry) setClaimedStackEntryId(null);
  }, [claimedStackEntryId, claimedEntry]);
  // Target arcs key on the drawn (representative) entry id, so the active id is
  // resolved through the same map: the raw stack's last entry belongs to the
  // top display group, whose representative is what is drawn there. Comparing
  // the raw id against representative-keyed arcs leaves every arc inactive
  // whenever the group that resolves next is coalesced.
  const hoveredEntry = displayStack.find((entry) => entry.id === hoveredStackEntryId);
  const focusedEntry = displayStack.find((entry) => entry.id === focusedStackEntryId);
  const inspectedEntryId = focusedEntry?.id ?? hoveredEntry?.id;
  const askedEntry = claimedEntry?.id ?? inspectedEntryId ?? pinnedEntry?.id;
  const activeEntry = askedEntry ?? liveStack[liveStack.length - 1]?.id;
  const activeStackEntryId = activeEntry === undefined
    ? null
    : stackEntryRepresentatives.get(activeEntry) ?? activeEntry;
  // The entry whose ability callout shows: the active one while a callout fits beside the
  // panel; otherwise only one hovered, focused or tapped, since a callout anywhere else
  // would cover other rows or controls (see stackCalloutFitsBeside).
  const calloutEntry = calloutFitsBeside ? activeEntry : askedEntry;
  const calloutRepresentative = calloutEntry === undefined
    ? null
    : stackEntryRepresentatives.get(calloutEntry) ?? calloutEntry;
  const calloutMemberIds = calloutRepresentative === null
    ? []
    : (groupedStack.find(({ entry }) => entry.id === calloutRepresentative)?.groupedObjectIds ?? [calloutRepresentative])
      .filter((id) => !heldDraw.failedIds.has(id));
  const calloutEntryId = calloutMemberIds.some((id) => dismissedCalloutEntryIds.has(id))
    ? null
    : calloutRepresentative;
  const liveCalloutEntry = !isCollapsed
    ? displayStack.find((entry) => entry.id === calloutEntryId && entry.kind.type !== "Spell")
    : undefined;
  const liveCalloutSnapshot: CalloutSnapshot | null = liveCalloutEntry
    ? { entryId: liveCalloutEntry.id, side: calloutSide }
    : null;
  // A held ability alone with an empty live stack keeps the callout it had in
  // the last committed render, without making selection state keep it alive.
  const emptyLiveHold = !hasLiveStack && holdingCards && !isCollapsed;
  const storedCallout = heldCalloutRef.current;
  const storedHeldCallout = emptyLiveHold && storedCallout !== null
    && heldCards.some((card) => card.entry.id === storedCallout.entryId)
    ? storedCallout
    : null;
  const previousLiveCallout = lastLiveCalloutRef.current;
  const adoptedHeldCallout = emptyLiveHold && storedHeldCallout === null
    && previousLiveCallout !== null
    && !dismissedCalloutEntryIds.has(previousLiveCallout.entryId)
    && heldCards.some((card) => card.entry.id === previousLiveCallout.entryId)
    ? previousLiveCallout
    : null;
  const activeHeldCallout = storedHeldCallout ?? adoptedHeldCallout;
  const widthScale =
    viewport.width < 640 ? 0.58 :
      viewport.width < 1024 ? 0.72 :
        viewport.width < 1440 ? 0.86 : 1;
  const heightScale = viewport.height < 820 ? 0.9 : 1;
  const responsiveScale = widthScale * heightScale * userStackScale * screenScale();
  const previousGeometry = previousGeometryRef.current;
  const reservedLiveDepth = reservation?.depth ?? liveDepth;
  // A held picture keeps its room: the panel does not shrink under it until
  // the last hold ends.
  const geometryDepth = holdingCards
    ? Math.max(drawnExtent, previousGeometry.depth, reservedLiveDepth + heldCards.length)
    : reservedLiveDepth;
  const cardDepth = holdingCards
    ? Math.max(drawnExtent, previousGeometry.cardDepth)
    : drawnExtent;
  const rawCardSize = getStackCardSize(cardDepth, responsiveScale);
  const preferredCardSize = {
    width: Math.max(112, rawCardSize.width),
    height: Math.max(156, rawCardSize.height),
  };
  const preferredStaggerX = viewport.width < 768 ? 5 : STAGGER_X;
  // Touch screens up to an iPad's width give each bolt its full touch target.
  const toggleRoom = useMediaQuery(STACK_TOGGLE_ROOM_QUERY);
  // That target reaches 16px past its card's edge (stackCalloutToggleHitBox), and the pile clips
  // what overflows it, so a touch screen keeps the full 16px of padding on a phone too.
  const panelPaddingX = viewport.width < 768 && !toggleRoom ? 12 : PANEL_PADDING_X;
  const panelPaddingY = viewport.width < 768 ? 10 : PANEL_PADDING_Y;
  const rightOffsetPx =
    viewport.width < 640 ? 12 :
      viewport.width < 1024 ? 28 :
        viewport.width < 1440 ? 56 : STACK_RIGHT_OFFSET_PX;
  // Vertical anchor as a fraction of viewport height (narrower viewports nudge
  // the panel above dead-center to clear the hand/board). The fraction is
  // clamped to a pixel top below so the panel header — the only controls (swap,
  // collapse, count) — can never be pushed off the top edge when the pile is
  // taller than the viewport.
  const splitBoardActive = isSplitBoardActive(effectiveMultiplayerBoardLayout, getSeatCount(gameState));
  const topFraction = splitBoardActive
    ? viewport.width < 640 ? 0.52 : viewport.width < 1024 ? 0.58 : 0.66
    : viewport.width < 640 ? 0.38 :
      viewport.width < 1024 ? 0.43 : 0.5;

  const gaps = Math.max(0, geometryDepth - 1);
  const preferredPanelWidth = Math.max(
    200, preferredCardSize.width + preferredStaggerX * gaps + panelPaddingX * 2 + 2,
  );
  const panelWidth = Math.min(preferredPanelWidth, anchorWidth ?? preferredPanelWidth);
  // Fit the card first, then spend remaining room on the fan. Neither scaling
  // nor a deep stack may put controls beyond the panel's clipped body.
  const cardWidth = Math.min(
    preferredCardSize.width, Math.max(112, Math.floor(panelWidth - panelPaddingX * 2 - 2)),
  );
  const cardSize = {
    width: cardWidth,
    height: Math.max(156, Math.round(preferredCardSize.height * cardWidth / preferredCardSize.width)),
  };
  const staggerX = gaps === 0 ? 0 : Math.min(
    preferredStaggerX, Math.max(0, (panelWidth - panelPaddingX * 2 - cardSize.width - 2) / gaps),
  );
  // Every row, spell or ability, steps by the same strip: an ability's text and
  // controls are in its callout beside the panel, never over its card.
  const fanStep = stackFanStepPx(cardSize.height);
  const pileWidth = cardSize.width + staggerX * gaps;
  // Keep outgoing entries inside the scroller while its frame reflows.
  const pileHeight = cardSize.height + Math.max(drawnExtent - 1, geometryDepth - 1) * fanStep;
  const fullPanelHeight = cardSize.height + gaps * fanStep + panelPaddingY * 2 + PANEL_HEADER_HEIGHT;
  const collapsedOffset = Math.max(0, panelWidth - COLLAPSED_PEEK_PX);
  // Collapse slides the panel out toward its docked edge: right dock → positive
  // x (off the right), left dock → negative x (off the left).
  const collapsedX = dockedLeft ? -collapsedOffset : collapsedOffset;
  const topDrawn = drawnEntries[drawnEntries.length - 1];
  const nextName =
    (liveTopEntry && stackEntryDetails[String(liveTopEntry.id)]?.source_name) ||
    (liveTopEntry?.kind.type === "TriggeredAbility" ? liveTopEntry.kind.data.source_name : undefined) ||
    (liveTopEntry ? gameState?.objects[liveTopEntry.source_id]?.name : undefined) ||
    "";
  const expandLabel = liveTopEntry
    ? t("stack.expandPanelWithCount", { count: liveStack.length, next: nextName })
    : t("stack.title");
  // All panel geometry is in the containing board's coordinates. The log can
  // shorten this box without changing the viewport or overlapping the rail.
  const boardTopInset = boardBounds?.top ?? VERTICAL_VIEWPORT_INSET;
  const boardBottomLimit = boardBounds?.bottom ?? viewport.height - VERTICAL_VIEWPORT_INSET;
  const centredTopPx = (boardBounds?.height ?? viewport.height) * topFraction - fullPanelHeight / 2;
  const topAbove = (bottomLimitPx: number) =>
    Math.max(boardTopInset, Math.min(centredTopPx, bottomLimitPx - fullPanelHeight));
  const railBottomLimitPx =
    actionRailTopPx !== null &&
    actionRailTopPx >= topAbove(boardBottomLimit) &&
    actionRailTopPx - ACTION_RAIL_GAP >= boardTopInset + MIN_PANEL_HEIGHT
      ? actionRailTopPx - ACTION_RAIL_GAP
      : null;
  const panelBottomLimitPx = railBottomLimitPx === null
    ? boardBottomLimit
    : Math.min(boardBottomLimit, railBottomLimitPx);
  const viewportTopPx = topAbove(panelBottomLimitPx);
  // A targeting prompt renders on a layer above this panel
  // (`GAME_Z_LAYER.dialogHost`) and stays there, so the panel keeps its header
  // clear of the prompt instead (#11004). Covered, the header's controls can be
  // neither seen nor reliably tapped, and its dock-side toggle is the only
  // control that moves the panel to the other side, off the targets the prompt
  // asks for. A header that already ends at least the gap above the prompt
  // stays put: the split layout starts the prompt below its seat panes, and
  // pushing a tall panel under it there would only leave its pile less room.
  // Any other panel starts no higher than the gap below the prompt. With no
  // prompt both edges are 0, so the panel keeps the top found above its bottom
  // limit (the 12px inset already exceeds the 8px gap).
  const promptTop = targetingPromptTopPx - (boardBounds?.originTop ?? 0);
  const promptBottom = targetingPromptBottomPx - (boardBounds?.originTop ?? 0);
  const headerClearsPrompt =
    viewportTopPx + PANEL_HEADER_HEIGHT + TARGETING_PROMPT_GAP <= promptTop;
  const headerFloor = headerClearsPrompt
    ? boardTopInset
    : Math.max(boardTopInset, promptBottom + TARGETING_PROMPT_GAP);
  // If the prompt leaves no room at all, keeping the header inside the board
  // takes precedence; the pile still scrolls in whatever space remains.
  const panelTopPx = Math.min(
    Math.max(viewportTopPx, headerFloor), Math.max(boardTopInset, boardBottomLimit - MIN_PANEL_HEIGHT),
  );
  // The panel ends at the bottom limit at the latest, and its pile scrolls in
  // whatever room that leaves. Pushed down under a targeting prompt, it can
  // have less room than its header: it keeps the header then, whose controls
  // collapse the panel or move it to the other side.
  const panelHeight = Math.min(
    fullPanelHeight,
    Math.max(MIN_PANEL_HEIGHT, panelBottomLimitPx - panelTopPx),
  );
  // Auto-collapse the stack while it covers an eligible battlefield target and
  // no eligible target sits on the stack itself (#12448). Measure the resting
  // anchor box when available so entrance motion never delays the collapse.
  useLayoutEffect(() => {
    if (
      !hasLiveStack
      || !panelOpen
      || userCollapsed
      || autoCollapsePromptKey === null
      || activeAutoCollapse !== null
    ) {
      return;
    }
    const panel = stackPanelRef.current;
    if (!panel) return;
    const scope = panel.closest<HTMLElement>(".contain-paint") ?? document;
    const eligibleIdSet = new Set(selectableObjectIds);
    const check = () => {
      const anchorRect = panelAnchor?.getBoundingClientRect();
      const restingRect = anchorRect && anchorRect.width > 0 && anchorRect.height > 0
        ? {
            left: dockedLeft ? anchorRect.left : anchorRect.right - panelWidth,
            right: dockedLeft ? anchorRect.left + panelWidth : anchorRect.right,
            top: anchorRect.top,
            bottom: anchorRect.top + panelHeight,
          }
        : panel.getBoundingClientRect();
      const calloutRects = Array.from(
        scope.querySelectorAll<HTMLElement>("[data-stack-callout]"),
      )
        .filter((el) => !el.hasAttribute("inert") && getComputedStyle(el).visibility !== "hidden")
        .map((el) => el.getBoundingClientRect());
      if (stackRectsCoverEligibleTarget([restingRect, ...calloutRects], eligibleIdSet, scope, panel)) {
        setAutoCollapse({ promptKey: autoCollapsePromptKey, state: "collapsed" });
      }
    };
    check();
    const observeRoot = scope instanceof Element ? scope : document.body;
    window.addEventListener("scroll", check, true);
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(check);
    resizeObserver?.observe(panel);
    resizeObserver?.observe(observeRoot);
    const mutationObserver = typeof MutationObserver === "undefined" ? null : new MutationObserver(check);
    mutationObserver?.observe(observeRoot, {
      childList: true,
      attributes: true,
      attributeFilter: ["style"],
      subtree: true,
    });
    return () => {
      window.removeEventListener("scroll", check, true);
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
    };
  }, [
    hasLiveStack,
    panelOpen,
    userCollapsed,
    autoCollapsePromptKey,
    activeAutoCollapse,
    selectableObjectIds,
    panelAnchor,
    dockedLeft,
    panelTopPx,
    panelWidth,
    panelHeight,
  ]);
  const holdEndedShrinking = previousGeometry.held && !holdingCards && canHold && (
    geometryDepth < previousGeometry.depth
    || cardDepth < previousGeometry.cardDepth
    || panelWidth < previousGeometry.width
    || panelHeight < previousGeometry.height
  );
  const holdSlidePace = holdEndedShrinking ? pace : holdSlide?.pace;
  const stackSlide = reservation
    ? `${BOARD_STACK_SLIDE_MS * reservation.pace}ms cubic-bezier(.3,.7,.25,1)`
    : holdSlidePace !== undefined && holdSlidePace > 0
      ? `${BOARD_STACK_SLIDE_MS * holdSlidePace}ms cubic-bezier(.3,.7,.25,1)`
      : undefined;
  useLayoutEffect(() => {
    panelOpenRef.current = panelOpen;
    previousGeometryRef.current = {
      held: holdingCards || joiningIds.length > 0,
      depth: geometryDepth,
      cardDepth,
      width: panelWidth,
      height: panelHeight,
    };
    heldCalloutRef.current = emptyLiveHold ? activeHeldCallout : null;
    lastLiveCalloutRef.current = liveCalloutSnapshot;
  });
  useEffect(() => {
    if (!holdEndedShrinking) return;
    setHoldSlide({ pace, seq: ++holdSlideSeq.current });
  }, [holdEndedShrinking, pace]);
  useEffect(() => {
    if (!holdSlide) return;
    const duration = BOARD_STACK_SLIDE_MS * Math.max(0, holdSlide.pace);
    const timer = setTimeout(() => {
      setHoldSlide((current) => current?.seq === holdSlide.seq ? null : current);
    }, duration);
    return () => clearTimeout(timer);
  }, [holdSlide]);
  // Fit the saved translation to this same rectangle, not the viewport. These
  // are render/drag bounds only: resizing must not rewrite the saved offset.
  const offsetBounds = boardBounds ? {
    left: boardBounds.left - boardBounds.anchorLeft,
    right: Math.max(boardBounds.left, boardBounds.right - panelWidth) - boardBounds.anchorLeft,
    top: Math.min(headerFloor, panelTopPx) - panelTopPx,
    bottom: Math.max(0, Math.min(
      panelBottomLimitPx - panelTopPx - panelHeight,
      headerClearsPrompt ? promptTop - TARGETING_PROMPT_GAP - PANEL_HEADER_HEIGHT - panelTopPx : Infinity,
    )),
  } : undefined;
  // Anchor to the docked edge. Only the right side reserves room for the right
  // action rail (`--game-right-rail-offset`); the left edge has no such rail.
  const panelAnchorStyle: StackPanelAnchorStyle = {
    // Resolve safe areas through CSS, then measure the same values for the
    // translation bounds. Defaults remain native env() values on the board.
    "--stack-safe-top": "env(safe-area-inset-top, 0px)",
    "--stack-safe-bottom": "env(safe-area-inset-bottom, 0px)",
    "--stack-safe-left": "env(safe-area-inset-left, 0px)",
    "--stack-safe-right": "env(safe-area-inset-right, 0px)",
    transition: stackSlide ? `top ${stackSlide}, width ${stackSlide}` : undefined,
    width: preferredPanelWidth,
    maxWidth: `calc(100% - var(--stack-safe-left) - var(--stack-safe-right) - ${rightOffsetPx}px - ${dockedLeft ? "0px" : "var(--game-right-rail-offset, 0px)"})`,
    ...(dockedLeft
      ? { top: panelTopPx, left: `calc(var(--stack-safe-left) + ${isCollapsed ? 0 : rightOffsetPx}px)` }
      : {
          top: panelTopPx,
          right: isCollapsed ? "var(--stack-safe-right)"
            : `calc(var(--stack-safe-right) + ${rightOffsetPx}px + var(--game-right-rail-offset, 0px))`,
        }),
  };
  // Freeze the dock anchor while AnimatePresence retains the departing panel.
  const lastPanelAnchorStyle = useRef<CSSProperties | null>(null);
  useLayoutEffect(() => {
    if (panelOpen) lastPanelAnchorStyle.current = panelAnchorStyle;
  });
  const panelPositionStyle = panelOpen ? panelAnchorStyle : lastPanelAnchorStyle.current ?? panelAnchorStyle;
  if (!panelOpen && panelExited) return null;

  // The card drawn over every other: the inspected one, else the last.
  const drawnOnTopId = inspectedEntryId ?? liveTopEntry?.id;
  const entryLayouts = drawnEntries.map(({ item, held }) => {
    const entry = item.entry;
    const slot = item.index;
    const raised = !held && entry.id === inspectedEntryId;
    const laterLive = drawnEntries.filter(({ held: otherHeld, item: other }) =>
      !otherHeld && other.index > slot);
    // A raised card leaves the bolt tabs of the cards drawn after it uncovered and pressable.
    const tabHoles = raised
      ? laterLive.flatMap(({ item: other }) => {
        const otherEntry = other.entry;
        if (otherEntry.kind.type === "Spell") return [];
        const box = stackCalloutToggleBox(cardSize, otherEntry.id === liveTopEntry?.id, calloutSide);
        return [{
          ...box,
          x: box.x + (other.index - slot) * staggerX,
          y: box.y + (other.index - slot) * fanStep,
        }];
      })
      : [];
    // ...and takes the presses for their bolts' touch targets where it covers them.
    // Only where the bolts have their full touch target; elsewhere the holes are the targets.
    const coveredToggles = raised && toggleRoom
      ? laterLive.flatMap(({ item: other }) => {
        const otherEntry = other.entry;
        if (otherEntry.kind.type === "Spell") return [];
        const box = stackCalloutToggleHitBox(cardSize, otherEntry.id === liveTopEntry?.id, calloutSide, toggleRoom);
        return [{
          ...box,
          id: otherEntry.id,
          x: box.x + (other.index - slot) * staggerX,
          y: box.y + (other.index - slot) * fanStep,
        }];
      })
      : [];
    return { coveredToggles, style: {
      position: "absolute" as const,
      top: slot * fanStep,
      left: slot * staggerX,
      // Cards overlap to form the stack pile. Raise the inspected card above
      // every sibling so its engine-provided targets, modes, and paid-cost chips
      // remain readable even when it is below the top stack entry.
      zIndex: raised ? drawnExtent + 1 : slot + 1,
      clipPath: stackToggleHolesClipPath(tabHoles, calloutSide),
    } };
  });

  return (
    // The DraggableWidget owns the fixed dock anchor so its Flex Layout offset
    // composes with the panel's own entry/collapse animations below. Its
    // `pointer-events-none`: the outer box keeps its full panel width even when
    // the inner panel is transform-collapsed offscreen, so a transparent region
    // would otherwise hover over (and swallow clicks meant for) battlefield
    // objects. Click-through here; the real interactive surfaces below opt back
    // in with `pointer-events-auto`. Vertical position comes entirely from the
    // clamped pixel `top` in `panelAnchorStyle` — no `top-1/2`/`-translate-y-1/2`
    // centering, which would let a tall panel's header slide above the viewport.
    // This live boundary must sit outside AnimatePresence: departing children
    // retain their last props. Inert also removes their controls from tab order.
    <div
      inert={!hasLiveStack}
      style={hasLiveStack ? undefined : { pointerEvents: "none" }}
      onClickCapture={(event) => {
        // Portaled menus are outside the inert DOM, even though React captures
        // their clicks here. Keep their pointer and keyboard activation live.
        if (!hasLiveStack && event.target instanceof Node && event.currentTarget.contains(event.target)) {
          event.preventDefault();
          event.stopPropagation();
        }
      }}
    >
    <DraggableWidget
      target={{ kind: "widget", key: "stackPanel" }}
      flexZone={STACK_PANEL_ZONE}
      className="pointer-events-none fixed z-[35]"
      style={panelPositionStyle}
      scaleKey="stack"
      offsetMode={isCollapsed ? "home" : "saved"}
      offsetBounds={offsetBounds}
      resizeCorner={dockedLeft ? "br" : "bl"}
    >
      <StackPanelLeavingContext.Provider value={!panelOpen}>
      <AnimatePresence onExitComplete={() => setPanelExited(!panelOpenRef.current)}>
        {panelOpen && (
        <motion.div
          key="stack-container"
          ref={attachPanel}
          initial={shouldReduceMotion || pace <= 0 ? false : { opacity: 0, x: dockedLeft ? -60 : 60 }}
          animate={{ opacity: 1, x: 0 }}
          exit={shouldReduceMotion || pace <= 0
            ? { opacity: 0, transition: { duration: 0 } }
            : { opacity: 0, x: dockedLeft ? -60 : 60 }}
          transition={{ type: "spring", stiffness: 300, damping: 30 }}
          onAnimationComplete={measureCalloutFit}
          className="pointer-events-none"
        >
          <motion.div
          ref={stackPanelRef}
          animate={{ x: isCollapsed ? collapsedX : 0 }}
          transition={{ type: "spring", stiffness: 340, damping: 34 }}
          onAnimationComplete={measureCalloutFit}
          data-testid="stack-panel"
          data-stack-panel=""
          // Takes focus (by script only) from a focused card that leaves the stack, so a
          // keyboard user stays in the panel without opening another card's preview.
          tabIndex={-1}
          onKeyDown={(event) => {
            if (event.key === "Enter" || event.key === " " || event.key === "Spacebar") {
              event.stopPropagation();
            }
          }}
          className={`relative outline-none${hasLiveStack ? "" : " pointer-events-none"}`}
          style={{
            width: panelWidth,
            height: panelHeight,
            transition: stackSlide ? `height ${stackSlide}, width ${stackSlide}` : undefined,
            ...(hasLiveStack ? {} : { pointerEvents: "none" as const }),
          }}
        >
          {isCollapsed ? (
            <button
              type="button"
              ref={toggleRef}
              data-testid="stack-collapsed-tab"
              // A moved-aside dialog's restore tab on the left edge stands past this one (`PEEK_RESTORE_TAB`).
              data-dock={dockedLeft ? "left" : "right"}
              data-collapsed-peek={COLLAPSED_PEEK_PX}
              onClick={(event) => toggleCollapsed(event.currentTarget)}
              className={`${hasLiveStack ? "pointer-events-auto" : "pointer-events-none"} absolute top-1/2 z-20 flex h-16 w-11 -translate-y-1/2 flex-col items-center justify-center gap-1 border border-white/12 bg-gray-950 text-gray-300 shadow-[0_8px_18px_rgba(0,0,0,0.36)] transition-colors hover:bg-gray-900 hover:text-white ${dockedLeft ? "right-0 rounded-r-[8px]" : "left-0 rounded-l-[8px]"}`}
              aria-label={expandLabel}
              title={expandLabel}
            >
              <span aria-hidden="true" className="rounded-full bg-cyan-500/15 px-1.5 py-0.5 text-[10px] font-semibold leading-none text-cyan-200">
                {liveStack.length}
              </span>
              {/* Chevron points back toward the board (the direction the panel
                  expands): ◀ for a right dock, ▶ (rotated) for a left dock. */}
              <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className={`h-5 w-5 ${dockedLeft ? "rotate-180" : ""}`}>
                <path
                  fillRule="evenodd"
                  d="M12.78 4.22a.75.75 0 0 1 0 1.06L8.06 10l4.72 4.72a.75.75 0 1 1-1.06 1.06l-5.25-5.25a.75.75 0 0 1 0-1.06l5.25-5.25a.75.75 0 0 1 1.06 0Z"
                  clipRule="evenodd"
                />
              </svg>
            </button>
          ) : (

          <div className={`${hasLiveStack ? "pointer-events-auto" : "pointer-events-none"} relative flex h-full flex-col overflow-hidden rounded-[10px] border border-white/10 bg-[rgba(3,7,18,0.55)] shadow-[0_16px_36px_rgba(0,0,0,0.25)] backdrop-blur-sm`}>
            <div
              className="relative z-20 flex shrink-0 items-center justify-between border-b border-white/10 px-3"
              style={{ height: PANEL_HEADER_HEIGHT }}
            >
              <div className="flex shrink-0 items-center gap-2">
                <span className="text-[11px] font-semibold uppercase tracking-[0.24em] text-gray-400">
                  {t("stack.title")}
                </span>
                <span className="rounded-full bg-cyan-500/15 px-2 py-0.5 text-[10px] font-semibold text-cyan-200">
                  {liveStack.length}
                </span>
              </div>
              <div className="flex shrink-0 items-center">
                <button
                  type="button"
                  onClick={() => setStackDockSide(dockedLeft ? "right" : "left")}
                  className="flex h-11 w-11 shrink-0 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-white/8 hover:text-white"
                  aria-label={t(dockedLeft ? "stack.dockRight" : "stack.dockLeft")}
                  title={t(dockedLeft ? "stack.dockRight" : "stack.dockLeft")}
                >
                  <svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" strokeWidth={2} stroke="currentColor" className="h-4 w-4">
                    <path strokeLinecap="round" strokeLinejoin="round" d="M7.5 21 3 16.5m0 0L7.5 12M3 16.5h13.5m0-9L21 3m0 0-4.5 4.5M21 3H7.5" />
                  </svg>
                </button>
                <button
                  type="button"
                  ref={toggleRef}
                  onClick={(event) => toggleCollapsed(event.currentTarget)}
                  className="flex h-11 w-11 shrink-0 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-white/8 hover:text-white"
                  aria-label={t("stack.collapsePanel")}
                >
                  {/* Points toward the docked edge — the direction it collapses. */}
                  <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" className={`h-4 w-4 ${dockedLeft ? "rotate-180" : ""}`}>
                    <path
                      fillRule="evenodd"
                      d="M7.22 4.22a.75.75 0 0 1 1.06 0l5.25 5.25a.75.75 0 0 1 0 1.06l-5.25 5.25a.75.75 0 1 1-1.06-1.06L11.94 10 7.22 5.28a.75.75 0 0 1 0-1.06Z"
                      clipRule="evenodd"
                    />
                  </svg>
                </button>
              </div>
            </div>

            <StackPileScroller
              nextToResolveId={liveTopEntry?.id}
              pileHeight={pileHeight}
              scrollEnd={pileHeight + panelPaddingY * 2 + PANEL_HEADER_HEIGHT - panelHeight}
            >
              {/* The pile's box runs on below its last card by the bottom
                  padding, less the 2px the panel's border takes from its
                  height, so its scroll range is exactly `scrollEnd`: none for
                  a pile that fits, and for a capped pile an end that shows the
                  same space under the entry that resolves next. The space
                  belongs to the box rather than to a bottom margin, which not
                  every browser counts in a scroll range. */}
              <div
                className="relative"
                style={{
                  width: pileWidth,
                  height: pileHeight + panelPaddingY - PANEL_BORDER_HEIGHT,
                  marginLeft: panelPaddingX,
                  marginTop: panelPaddingY,
                }}
              >
                <AnimatePresence mode="popLayout">
                  {(() => {
                    return drawnEntries.map((drawnEntry, drawnIndex) => {
                      const { item, liveIndex } = drawnEntry;
                      const { entry, choiceObjectId, groupedObjectIds, groupCount, details } = item;
                      if (drawnEntry.held) {
                        const heldMemberIds = groupedObjectIds ?? [entry.id];
                        const heldCalloutOpen = emptyLiveHold && activeHeldCallout?.entryId === entry.id;
                        return (
                          <StackEntry
                            key={entry.id}
                            entry={entry}
                            choiceObjectId={choiceObjectId}
                            groupedObjectIds={groupedObjectIds}
                            index={item.index}
                            isTop={!hasLiveStack && entry.id === topDrawn?.item.entry.id}
                            calloutOpen={heldCalloutOpen}
                            calloutSide={heldCalloutOpen ? activeHeldCallout?.side ?? calloutSide : calloutSide}
                            cardSize={cardSize}
                            isPending={details?.is_pending}
                            style={entryLayouts[drawnIndex].style}
                            coveredToggles={[]}
                            toggleRoom={toggleRoom}
                            pacingMultiplier={pacing}
                            copyFlights={copyFlights}
                            groupCount={groupCount}
                            joinsGroup={item.joinsGroup}
                            details={details}
                            heldState={drawnEntry.heldState}
                            heldStackEmpty={!hasLiveStack}
                            onHoverChange={(hovered) => handleStackEntryHover(entry.id, hovered, false, false)}
                            onHoverRestCancel={() => cancelHoverRestFor(entry.id)}
                            onFocusChange={(focused) => handleStackEntryFocus(entry.id, heldMemberIds, focused)}
                          />
                        );
                      }
                      const calloutOpen = !isCollapsed && entry.kind.type !== "Spell" && entry.id === calloutEntryId;
                      const memberIds = groupedObjectIds ?? [entry.id];
                      return (
                      <StackEntry
                        key={entry.id}
                        entry={entry}
                        choiceObjectId={choiceObjectId}
                        groupedObjectIds={groupedObjectIds}
                        failedMemberIds={heldDraw.failedMemberIds.get(entry.id)}
                        failedIds={heldDraw.failedIds}
                        index={liveIndex}
                        isTop={entry.id === liveTopEntry?.id}
                        calloutOpen={calloutOpen}
                        calloutSide={calloutSide}
                        isPending={details?.is_pending}
                        cardSize={cardSize}
                        onHoverChange={(hovered) => handleStackEntryHover(entry.id, hovered, calloutOpen, entry.id === drawnOnTopId)}
                        onHoverRestCancel={() => cancelHoverRestFor(entry.id)}
                        onFocusChange={(focused) => handleStackEntryFocus(entry.id, memberIds, focused)}
                        onTap={() => {
                          if (!isLiveEntry(entry.id)) return;
                          setPinnedStackEntryId(entry.id);
                          releaseClaimFor(entry.id);
                        }}
                        onAskCallout={() => clearCalloutDismissal(memberIds)}
                        onClaimCallout={() => {
                          if (!isLiveEntry(entry.id)) return;
                          clearCalloutDismissal(memberIds);
                          setClaimedStackEntryId(entry.id);
                        }}
                        onDismissCallout={() => {
                          dismissCallout(memberIds);
                          setPinnedStackEntryId((current) => current === entry.id ? null : current);
                          setClaimedStackEntryId((current) => current === entry.id ? null : current);
                        }}
                        style={entryLayouts[drawnIndex].style}
                        coveredToggles={entryLayouts[drawnIndex].coveredToggles}
                        toggleRoom={toggleRoom}
                        pacingMultiplier={pacing}
                        copyFlights={copyFlights}
                        groupCount={groupCount}
                        joinsGroup={item.joinsGroup}
                        details={details}
                      />
                      );
                    });
                  })()}
                </AnimatePresence>
              </div>
            </StackPileScroller>
          </div>
          )}
        </motion.div>
        <StackTargetArcs
          stack={displayStack}
          activeEntryId={activeStackEntryId}
          isCollapsed={isCollapsed}
          detailsByEntry={stackEntryDetails}
          stackEntryRepresentatives={stackEntryRepresentatives}
        />
      </motion.div>
        )}
    </AnimatePresence>
      </StackPanelLeavingContext.Provider>
    </DraggableWidget>
    </div>
  );
}
