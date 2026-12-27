import { create } from "zustand";
import type { BlockOffer } from "../game/choiceDraft";
import type {
  AttackTarget,
  ObjectAction,
  ObjectId,
  PlayerId,
  WaitingFor,
} from "../adapter/types";
import {
  DICE_RESULT_HOLD_MS,
  DICE_RESULT_MIN_HOLD_MS,
  DICE_ROLL_LANDING_TIMEOUT_MS,
  DICE_ROLL_MIN_DURATION_MS,
  TURN_BANNER_DURATION_MS,
} from "../animation/types";
import { usePreferencesStore } from "./preferencesStore";
import { calloutPassesStillMouse, pointerOverCardHover } from "../utils/cardHoverProbe";
import type { FilterKey } from "../components/modal/cardChoice/gridSelection";

/**
 * Ephemeral, player-selected blocker pairs. A creature can block more than one
 * attacker, so the value is a set rather than a single attacker id.
 */
export type BlockerAssignments = Map<ObjectId, Set<ObjectId>>;

const EMPTY_ATTACK_TARGETS: ReadonlyMap<ObjectId, AttackTarget | null> = new Map();

/** The attack window's tab and targets, and the attack declaration they were chosen for. */
export interface AttackTargetDraft {
  key: string;
  mode: "all" | "distribute";
  assignments: ReadonlyMap<ObjectId, AttackTarget | null>;
}

/** A creature taken out of the attack gives up its kept target, also if it is picked again. */
function selectAttackers(state: { attackTargetDraft: AttackTargetDraft | null }, selectedAttackers: ObjectId[]) {
  const draft = state.attackTargetDraft;
  if (draft === null) return { selectedAttackers };
  const kept = [...draft.assignments].filter(([id]) => selectedAttackers.includes(id));
  return { selectedAttackers, attackTargetDraft: { ...draft, assignments: new Map(kept) } };
}
export type PreviewPlacement = "cursor" | "side";
export type PreviewTiming = "hover" | "immediate" | { atLeastMs: number };
type PreviewInput = "touch" | "other";
/** Where a preview was opened, for a surface that must close only its own. */
export type PreviewSource = "playerHand" | "stack" | "pointerHover";
export type DebugContextMenuSurface =
  | "game"
  | "zone-viewer"
  | "debug-library-viewer";

/** Flatten the UI's per-blocker representation at the engine action boundary. */
export function blockerAssignmentPairs(
  assignments: ReadonlyMap<ObjectId, ReadonlySet<ObjectId>>,
): [ObjectId, ObjectId][] {
  return Array.from(assignments, ([blockerId, attackerIds]) =>
    Array.from(attackerIds, (attackerId): [ObjectId, ObjectId] => [blockerId, attackerId]),
  ).flat();
}

/**
 * A dice-roll / coin-flip moment to animate, surfaced from engine-authored
 * `DieRolled` / `CoinFlipped` events. `context` is supplied by the delivering
 * code path (the starting-player contest hand-off vs. an in-game roll), never
 * inferred from event ordering. The engine owns the result; this is display.
 */
export type DiceRollPayload =
  | {
      kind: "die";
      /** d-sides (e.g. 20 for the first-player contest, dN for card rolls). */
      sides: number;
      /** One entry per physical die shown. For the contest this is the FINAL
       *  (decisive) round — kept for the no-rounds fallback and overlay keying.
       *  `ignored` marks a CR 706.6-ignored die (engine `DieRollIgnored` event):
       *  shown so players see what the lowest roll was, never a rules roll. */
      rolls: { playerId: PlayerId; value: number; sides?: number; ignored?: boolean }[];
      context: "startingPlayer" | "ability";
      /** Starting-player contest (CR 103.1): the roll-off winner, from the engine's `StartingPlayerContest.winner` — the player who chooses who takes the first turn. */
      winner?: PlayerId;
      /** Starting-player contest only (CR 103.1): the roll-off by round. Round 0
       *  is every seat; each later round is the previous round's tied-max group
       *  that rerolled. Rendered round-by-round so the winner is always the high
       *  roller of the round shown — never conflated across rounds (the bug that
       *  made an eliminated seat's higher earlier die look like it beat the
       *  winner's lower reroll). Absent for in-game `ability` rolls. */
      rounds?: { playerId: PlayerId; value: number }[][];
    }
  | {
      kind: "coin";
      playerId: PlayerId;
      /** The engine `won` flag (relative to the flipping player); the overlay
       *  maps it to a heads/tails face (presentation choice, not engine data). */
      won: boolean;
      context: "startingPlayer" | "ability";
    };

/** A completed, public scry outcome. Counts originate in the engine event; the
 * UI only controls how long the outcome remains visible. */
export interface ScryOutcomePayload {
  playerId: PlayerId;
  topCount: number;
  bottomCount: number;
}

/** Direct-manipulation state for the mobile hand's held-card preview. The
 * engine-authored action set determines `playable` / whether `castReady` may
 * ever become true; offsets and the release threshold are presentation only. */
export interface MobileHandGesture {
  objectId: ObjectId;
  phase: "preview" | "drag" | "submitted" | "return";
  sourceOrigin: {
    bottom: number;
    centerX: number;
    height: number;
    rotation: number;
    top: number;
    width: number;
  };
  offsetX: number;
  offsetY: number;
  /** Finger offset from the source card's center at pickup. */
  grabX?: number;
  grabY?: number;
  /** An above-line refusal or a cast submission the engine refused. */
  refused?: boolean;
  /** Settles the animated refusal that owns this exact return pose. */
  completeReturn?: () => void;
  playable: boolean;
  castReady: boolean;
}

// Guard against spurious mouseleave events caused by Framer Motion layout
// recalculations or pointer-events-auto overlays stealing focus from the card.
// Clears are deferred — if the cursor is still over a card/preview element
// when the timer fires, the clear is suppressed.
let pendingClearTimer: ReturnType<typeof setTimeout> | null = null;
// Deferred show for the configurable hover latency (cardPreviewHoverDelayMs).
// A leave is verified after the existing 50ms layout-shift grace period before
// this is cancelled. That distinction matters for animated card surfaces: a
// transient leave can arrive while the pointer is still over the same card.
interface PendingPreviewShow {
  timer: ReturnType<typeof setTimeout> | null;
  ready: boolean;
  apply: () => void;
}
let pendingShow: PendingPreviewShow | null = null;
// Counts the requests to show a preview (hover, immediate or sticky), so a caller waiting to
// show one can tell a newer request came, even one already dismissed again.
let previewRequestCount = 0;

function cancelPendingShow(): void {
  if (pendingShow?.timer != null) clearTimeout(pendingShow.timer);
  pendingShow = null;
}

function flushPendingShow(): void {
  if (!pendingShow?.ready) return;
  const apply = pendingShow.apply;
  pendingShow = null;
  apply();
}

interface DeliberateInspection {
  mark: number;
  /** Null for a published card name without a game object (`fallbackCardName`). */
  id: ObjectId | null;
  faceName: string | null;
  placement: PreviewPlacement;
  fallbackCardName: string | null;
  source: PreviewSource | null;
  owner: string | null;
  input: PreviewInput;
}

const CLEARED_PREVIEW = {
  inspectedObjectId: null,
  inspectedCardName: null,
  inspectedFaceName: null,
  previewPlacement: "cursor",
  previewSource: null,
  previewSticky: false,
  previewInput: null,
  altHeld: false,
  previewOwner: null,
  restoredInspection: false,
} as const;

const previewInputOf = (pointerType: string | undefined): PreviewInput =>
  pointerType === "touch" ? "touch" : "other";

/** Whether the preview shows object `id`, or the name-only card `name` when `id` is null. */
function showsTarget(
  s: Pick<UiStoreState, "inspectedObjectId" | "inspectedCardName">,
  id: ObjectId | null,
  name: string | null,
): boolean {
  return id != null ? s.inspectedObjectId === id : s.inspectedCardName === name;
}

/** The owner a pointer surface gives the requests made on it (a long press, a click), so that
 *  surface's own hover leave, and only that, closes them. The surface is a card's object id, or
 *  the key of a tile showing a published card name, which has no object. */
export const hoverOwner = (surface: ObjectId | string): string => `hover:${surface}`;

// Set while `leaveInspect` runs, and kept by the leave waiting out its grace period when the
// surface being left is the one whose preview is shown.
let leavingSurface: ObjectId | string | null = null;
let pendingLeaveIsShownCards = false;

function cancelPreviewTimers(): void {
  if (pendingClearTimer != null) {
    clearTimeout(pendingClearTimer);
    pendingClearTimer = null;
  }
  pendingLeaveIsShownCards = false;
  cancelPendingShow();
}

// Serial FIFOs for transient game outcomes. Full-screen dice/coin overlays and
// board-visible scry notices each show one payload at a time, so simultaneous
// outcomes play in event order instead of clobbering one another. The queues are
// distinct from the board-event step queue (animationStore), which coordinates
// spatial per-object effects.
let diceAdvanceTimer: ReturnType<typeof setTimeout> | null = null;
// The active auto-advancing roll while its dice or coin are still in the air.
// Its first landing report (`settleDiceRoll`) swaps the landing wait for the
// read-the-result countdown; any other report is ignored.
let diceRollAwaitingLanding: DiceRollPayload | null = null;
// When the active auto-advancing roll showed (`performance.now()`), for its
// minimum time on screen. Monotonic, so a wall-clock step can't move it.
let diceRollShownAt = 0;
let scryOutcomeTimer: ReturnType<typeof setTimeout> | null = null;

let turnBannerTimer: ReturnType<typeof setTimeout> | null = null;
let pendingTurnBanner: (() => void) | null = null;

function cancelTurnBanner(): void {
  if (turnBannerTimer !== null) {
    clearTimeout(turnBannerTimer);
    turnBannerTimer = null;
  }
  if (pendingTurnBanner !== null) {
    document.removeEventListener("visibilitychange", pendingTurnBanner);
    pendingTurnBanner = null;
  }
}

// CR 103.1: the starting-player contest determines who's on the play — a moment
// the player should acknowledge, not one that flashes by. It holds on screen
// until the player dismisses it (backdrop tap / Escape, both via `skipDiceRoll`).
// In-game ability rolls (planar die, "roll a dN") keep their timer so a run of
// them advances hands-free. Keyed on the payload's own `context`, so a queue
// that mixes kinds is handled correctly whatever the order.
function autoAdvances(payload: DiceRollPayload): boolean {
  return payload.context !== "startingPlayer";
}

// Cancel whatever the active roll is waiting on: its landing or its countdown.
// Every path that moves off a roll clears both.
function cancelDiceAdvance(): void {
  if (diceAdvanceTimer) {
    clearTimeout(diceAdvanceTimer);
    diceAdvanceTimer = null;
  }
  diceRollAwaitingLanding = null;
}

// Arm (or deliberately withhold) the auto-advance timer for the now-active roll.
// Single authority for the timer lifecycle: both the initial show (`flashDiceRoll`)
// and each FIFO step (`advanceDiceQueue`) route through here so the
// hold-for-input rule is applied in exactly one place.
//
// An ability roll's countdown starts when its dice land (`settleDiceRoll`), not
// here: the 3D die only starts tumbling once its lazy chunk and WebGL are ready,
// so a countdown from the show could close the overlay before the result is
// seen. Until the landing, only the landing wait is armed.
function scheduleDiceAdvance(payload: DiceRollPayload): void {
  cancelDiceAdvance();
  if (!autoAdvances(payload)) return;
  diceRollAwaitingLanding = payload;
  diceRollShownAt = performance.now();
  diceAdvanceTimer = setTimeout(stallDiceRoll, DICE_ROLL_LANDING_TIMEOUT_MS);
}

// The landing never arrived (a 3D chunk that never loads, or a renderer that
// stops drawing). The overlay shows the result as the static face, as it does
// for a renderer that throws, and the countdown starts now, so no roll closes
// without its result having shown.
function stallDiceRoll(): void {
  cancelDiceAdvance();
  useUiStore.setState({ diceRollStalled: true });
  startDiceResultHold();
}

// Count down once the active roll's result shows: the read beat, and never
// sooner than DICE_ROLL_MIN_DURATION_MS × speed after the roll showed, so a
// result that shows at once (a static face) stays about as long as an animated
// roll does.
// Speed is re-read here so a live Animation Speed change (incl. switching to
// instant, which closes at once) applies to the countdown.
function startDiceResultHold(): void {
  const speed = usePreferencesStore.getState().animationSpeedMultiplier;
  if (speed <= 0) {
    diceAdvanceTimer = setTimeout(advanceDiceQueue, 0);
    return;
  }
  // The floor keeps the result readable at fast speeds, where the beat would
  // otherwise shrink to a few frames.
  const readBeatMs = Math.max(DICE_RESULT_HOLD_MS * speed, DICE_RESULT_MIN_HOLD_MS);
  const shownForMs = performance.now() - diceRollShownAt;
  const minimumLeftMs = DICE_ROLL_MIN_DURATION_MS * speed - shownForMs;
  diceAdvanceTimer = setTimeout(advanceDiceQueue, Math.max(readBeatMs, minimumLeftMs));
}

function advanceDiceQueue(): void {
  const queue = useUiStore.getState().diceRollQueue;
  if (queue.length === 0) {
    cancelDiceAdvance();
    useUiStore.setState({ diceRoll: null, diceRollStalled: false });
    return;
  }
  const next = queue[0];
  useUiStore.setState({ diceRoll: next, diceRollQueue: queue.slice(1), diceRollStalled: false });
  scheduleDiceAdvance(next);
}

function scheduleScryOutcomeAdvance(): void {
  if (scryOutcomeTimer) {
    clearTimeout(scryOutcomeTimer);
  }
  scryOutcomeTimer = setTimeout(advanceScryOutcomeQueue, 4_000);
}

function advanceScryOutcomeQueue(): void {
  const queue = useUiStore.getState().scryOutcomeQueue;
  if (queue.length === 0) {
    useUiStore.setState({ scryOutcome: null });
    scryOutcomeTimer = null;
    return;
  }
  const next = queue[0];
  useUiStore.setState({ scryOutcome: next, scryOutcomeQueue: queue.slice(1) });
  scheduleScryOutcomeAdvance();
}

interface UiStoreState {
  /** The prompt whose answer the engine has taken and whose animations are still
   *  playing, before the board that follows it is committed. */
  answeredPrompt: WaitingFor | null;
  selectedObjectId: ObjectId | null;
  hoveredObjectId: ObjectId | null;
  inspectedObjectId: ObjectId | null;
  focusedRemovalObjectId: ObjectId | null;
  hoveredRemovalObjectId: ObjectId | null;
  removalCandidateIds: ReadonlySet<ObjectId> | null;
  /** Public printed-card name retained by a historical log entry when its live
   * object is no longer in the current game state. */
  inspectedCardName: string | null;
  inspectedFaceName: string | null;
  /** Presentation requested by the element that opened the current preview. */
  previewPlacement: PreviewPlacement;
  /** UI surface that owns the active or pending preview, when cleanup must be
   * scoped more narrowly than the inspected object's current zone. */
  previewSource: PreviewSource | null;
  altHeld: boolean;
  /** Whether the Shift key is currently held. Drives the "shift" card-preview
   *  mode (preview shows only while Shift is down). Tracked as held-state via
   *  keydown/keyup (unlike altHeld, which press-toggles). */
  shiftHeld: boolean;
  selectedCardIds: ObjectId[];
  autoPass: boolean;
  combatMode: "attackers" | "blockers" | null;
  selectedAttackers: ObjectId[];
  /** Unsubmitted picker choices, shared only so the board can expose mixed piles. */
  attackTargetAssignments: ReadonlyMap<ObjectId, AttackTarget | null>;
  /** What the attack window held when it last closed, for when it opens again. Kept apart from
   *  `attackTargetAssignments`, so the board shows no targets while the window is shut. */
  attackTargetDraft: AttackTargetDraft | null;
  /** The blocker awaiting its next assignment (two-click assignment flow).
   *  Lifted out of `ActionButton`'s local state so the collapsed-pile picker
   *  can also read it (`GroupedPermanent.tsx::pickerContext`), which local
   *  state cannot reach. Reset by `clearCombatSelection`. */
  pendingBlocker: ObjectId | null;
  /** CR 702.22c: attacking bands declared this combat (each inner array is one
   *  band of attacker ids). Empty when no bands are declared. */
  attackerBands: ObjectId[][];
  blockerAssignments: BlockerAssignments;
  /** The engine-room offer `blockerAssignments` is drafted against (see
   *  `game/choiceDraft.ts`). Null until the live blocker prompt's own rooms are
   *  bound; edits are refused without a bound offer. Owned by
   *  `useBindBlockOffer`, which rebinds it per decision and clears it when the
   *  prompt ends. */
  blockOffer: BlockOffer | null;
  combatClickHandler: ((id: ObjectId) => void) | null;
  previewSticky: boolean;
  /** The input that opened the preview: a touch inspection gets the tap-enabled overlay
   *  and face switch at any width; mouse and keyboard keep the pointer-transparent peek. */
  previewInput: PreviewInput | null;
  /** The last explicit request for a preview (tap, click, long press), kept apart
   *  from hover so a hover cannot take its place across a pending refusal. */
  deliberateInspection: DeliberateInspection | null;
  /** The surface entry that asked for the shown (or waiting) preview, or null for an
   *  anonymous hover or request. Only that owner's close takes it away. */
  previewOwner: string | null;
  /** True while the preview on screen is an explicit request a refusal held back and
   *  then revealed: a hover leave, which carries no identity, must not take it away. */
  restoredInspection: boolean;
  /** Object id of the hand card the on-screen hand zoom grew out of, or null.
   *  Published by the preview while it renders; the hand fan reads it to hide
   *  that card's face (its zoom replaces it) while neighbours stay visible.
   *  The zoom instance that claimed it is `handZoomOwner`: only that instance
   *  may release it (`releaseHandZoomSource`), so an old exiting zoom can never
   *  clear a newer zoom's claim. `setHandZoomSourceId(null)` is the unconditional
   *  release (hand card drag start; a game boundary with no zoom mounted). */
  handZoomSourceId: ObjectId | null;
  handZoomOwner: number | null;
  /** The `gameSessionGeneration` the claim was made in. A replacement game reuses
   *  object ids, so the fan honours the claim only for that session. */
  handZoomGeneration: number | null;
  /** Desktop drags hide the hover preview; a mobile held card must keep its
   *  own preview visible, so this stays a desktop-only derived flag. */
  isDragging: boolean;
  /** Unique ids of every card gesture or pending submission that currently
   *  holds the priority decision. Auto-pass may fire only when this is empty,
   *  and a gesture releases only its own id — never a neighbour's. */
  cardGestureHoldOwners: ReadonlySet<string>;
  /** The subset of hold owners whose desktop drag suppresses the hover
   *  preview. */
  draggingGestureOwners: ReadonlySet<string>;
  /** Visual-only clip claims; never part of the priority hold. */
  cardCarrySettleOwners: ReadonlySet<symbol>;
  /** Refused returns hide previews without holding the priority decision. */
  cardReturnPreviewOwners: ReadonlySet<string>;
  /**
   * A board choice layer (a modal prompt) is covering the board. Cards read
   * this to refuse a drag that was already active when the overlay appeared;
   * the overlay's own pointer-events guard only stops NEW gestures.
   */
  boardChoiceLayerActive: boolean;
  showTurnBanner: boolean;
  turnBannerText: string;
  turnBannerNumber: number | null;
  /** Whether the banner announces the local viewer's own turn (drives styling). */
  turnBannerIsYours: boolean;
  /** Active dice-roll / coin-flip overlay payload, or null when idle. Set by
   *  `flashDiceRoll`, auto-advanced through `diceRollQueue`, then cleared. */
  diceRoll: DiceRollPayload | null;
  /** Pending dice/coin overlays behind the active one. Simultaneous or
   *  back-to-back rolls play serially instead of clobbering. */
  diceRollQueue: DiceRollPayload[];
  /** The active roll's landing never arrived in time, so the overlay shows its
   *  result as the static face (as it does for a renderer that throws). */
  diceRollStalled: boolean;
  /** Active engine-authored public scry result, temporarily shown on board. */
  scryOutcome: ScryOutcomePayload | null;
  /** Pending public scry notices, shown FIFO after the active outcome. */
  scryOutcomeQueue: ScryOutcomePayload[];
  focusedOpponent: number | null;
  pendingAbilityChoice: { objectId: ObjectId; actions: ObjectAction[] } | null;
  /** Bumped each time a chooser is opened, so a new prompt is told apart from the
   *  last even when it names the same object. Keys the chooser's remount (fresh
   *  pointer guard) and resets the dialog host's peek. */
  abilityChoicePromptSeq: number;
  /** True while the pending chooser is slid away by the dialog host's peek.
   *  Mirrored by `DialogHost`; the keyboard hook reads it so a hidden chooser
   *  does not take keys that belong to the visible page. */
  abilityChoicePeeked: boolean;
  /** When non-null, the AttachmentsDialog is open showing every Aura
   *  enchanting this player. Lives in uiStore (not local React state inside
   *  the badge) so the dialog can be rendered as a child of `<DialogHost>`
   *  — that's the only place where `fixed inset-0` dialog descendants
   *  reliably anchor to the viewport. Rendering from inside HudPlate would
   *  inherit Tailwind's `transform` containing block and shrink the
   *  dialog. See DialogHost.tsx:113-122 for the contract. */
  enchantmentsDialogPlayer: number | null;
  /** When true, the Archenemy `SchemesDialog` is open (active schemes at full
   *  size plus the engine-provided scheme history). In uiStore for the same
   *  reason as `enchantmentsDialogPlayer`: the dialog must render inside
   *  `<DialogHost>` to anchor to the viewport. */
  schemesDialogOpen: boolean;
  /** True while the open `SchemesDialog` is slid away by the dialog host's
   *  peek. Mirrored by `DialogHost`; the keyboard hook lets only a visible
   *  viewer own Escape. */
  schemesDialogPeeked: boolean;
  /** When non-null, the AttachmentFan is open: a centered spread of this host
   *  plus every permanent (Aura / Equipment / Fortification) attached to it,
   *  each card carrying its own live selection affordance. Opened by clicking
   *  a permanent-with-attachments during a target / board-choice prompt (so an
   *  attached Equipment that overlaps its host is reachable) and by the host's
   *  ⧉ badge for out-of-prompt viewing / re-equip. The object-host counterpart
   *  to `enchantmentsDialogPlayer` (player-attached Aura curses, which still
   *  use the modal AttachmentsDialog). Cleared by `clearPromptOverlayState`. */
  attachmentFanHostId: ObjectId | null;
  mobileHandOpen: boolean;
  mobileHandGesture: MobileHandGesture | null;
  /** The hand-fan card a finger or pen is holding, or null. A touch hold shows
   *  that card centred and viewport-sized at every breakpoint, whatever the
   *  preview-mode preference; a mouse hover never sets it. Released on lift. */
  touchHoldObjectId: ObjectId | null;
  /** `previewRequestMark` when the hold began: a later request is not the hold's own. */
  touchHoldMark: number;
  /** Ephemeral hide-filter for the player's own hand (display-only). Lives here
   *  rather than in `preferencesStore` so it resets each game (cleared by
   *  `clearPromptOverlayState`) — a per-game focus aid, not a durable
   *  preference. The companion sort lives in `preferencesStore.handSort`. */
  handFilter: FilterKey;
  debugPanelOpen: boolean;
  /** Which top-level tab the debug panel shows. Lifted out of DebugPanel's
   *  local state so entry points (Sandbox Tools nudge/button) can open the
   *  panel straight to "actions" instead of the default "console" log view. */
  debugPanelTab: "console" | "actions";
  /** Local, non-persistent capture control for AI decision diagnostics. */
  aiDecisionCaptureEnabled: boolean;
  debugInteractionMode: boolean;
  /** Whether the quick floating Click Mode control is pinned on-screen. The
   *  mode itself stays in `debugInteractionMode`; this only controls access to
   *  the fast toggle for repeated sandbox edits. */
  debugClickModeButtonVisible: boolean;
  debugContextMenu: {
    objectId: ObjectId;
    x: number;
    y: number;
    surface: DebugContextMenuSurface;
  } | null;
  /** Debug-only library browser: when set, a modal lists the player's full
   *  library (in a stable randomized order) so individual cards can be moved to
   *  any zone via the standard debug context menu. `null` when closed. */
  debugLibraryViewer: { playerId: number } | null;
  helpSheetOpen: boolean;
  /** Whether the game menu's dropdown is open. The menu owns it; page chrome
   *  painted above the board (the game-over review banner) reads it to step
   *  out of the dropdown's way. */
  gameMenuOpen: boolean;
  /** Whether the "Report a card problem" picker dialog is open. A plain boolean
   *  open-flag, mirroring the sandbox-tools / help-sheet open patterns. */
  cardReportDialogOpen: boolean;
  /** Object currently being "previewed" by a debug-panel control (e.g. an
   *  ObjectSelect dropdown option under the cursor). Drives a distinct,
   *  always-obvious highlight on the board permanent / player avatar that is
   *  intentionally separate from `hoveredObjectId` — most board elements
   *  don't visibly react to plain hover, so a debug-panel preview needs its
   *  own loud signal. */
  debugHighlightedObjectId: ObjectId | null;
  debugHighlightedPlayerId: number | null;
  logPanelOpen: boolean;
  /** Whether Flex Layout edit mode is active. Ephemeral (never persisted) — the
   *  layout DATA lives in `preferencesStore.flexLayout`; this is just the
   *  transient "the user is currently rearranging the board" toggle that gates
   *  the edit overlay, widget dragging, and resize grabbers. */
  flexEditMode: boolean;
  /** Per-game override that forces Manual mana payment for the current game
   *  only, without touching the persisted `spellPaymentMode` preference.
   *  Ephemeral (never persisted) and reset on every game-session boundary
   *  (see `clearPromptOverlayState`) so it can't leak across games. Manual
   *  payment wins if EITHER this override or the durable preference is on. */
  manualManaOverride: boolean;
}

interface UiStoreActions {
  setAnsweredPrompt: (prompt: WaitingFor | null) => void;
  selectObject: (id: ObjectId | null) => void;
  hoverObject: (id: ObjectId | null) => void;
  /** `timing` defaults to "hover" (subject to the configurable preview latency);
   *  "immediate" bypasses the hover delay; `{ atLeastMs }` is a hover that waits at
   *  least that long, and a leave before then cancels it; a request kept until
   *  dismissed is `inspectObjectSticky`. A string target is a published card name without a
   *  game object. `pointerType` is the input that asked for the preview. */
  inspectObject: (
    target: ObjectId | string | null,
    faceName?: string,
    timing?: PreviewTiming,
    placement?: PreviewPlacement,
    source?: PreviewSource,
    owner?: string,
    pointerType?: string,
  ) => void;
  /** Whether a card preview is shown, or asked for and waiting out the hover delay. */
  isPreviewShownOrPending: () => boolean;
  /** How many previews have been asked for so far; a later, larger value means a newer request. */
  previewRequestMark: () => number;
  /** Open a preview from an explicit interaction and keep it visible until a
   * later outside interaction dismisses it. A string target is a published card
   * name without a game object; `pointerType` is the input that asked for it. */
  inspectObjectSticky: (
    target: ObjectId | string,
    faceName?: string,
    placement?: PreviewPlacement,
    fallbackCardName?: string,
    source?: PreviewSource,
    owner?: string,
    pointerType?: string,
  ) => void;
  /** Close the preview, or the held-back request, that `owner` asked for, and nothing
   *  else. Returns whether it owned either. Unlike a hover leave it is immediate. */
  closePreviewOf: (owner: string) => boolean;
  /** Keep a touch request when the mouse crosses between its surface and preview. */
  retainTouchPreview: (owner: string, leavingIntoPreview?: boolean) => boolean;
  /** The pointer left `surface` (a card's object id, or a published-name tile's key): a hover
   *  leave that names its surface. A request a refusal held back outlasts the leave of any
   *  surface, except the leave of the pointer surface (`hoverOwner(surface)`) that made it: a log
   *  click for the same card is not that surface's. */
  leaveInspect: (surface: ObjectId | string) => void;
  /** Ask for a preview from an interaction that means it (a click): shown at once, unless a
   *  refusal or a card release still being decided holds previews back, when it waits, keeping
   *  `pointerType`, the input that asked for it. */
  requestInspect: (
    id: ObjectId,
    faceName?: string,
    timing?: PreviewTiming,
    placement?: PreviewPlacement,
    source?: PreviewSource,
    pointerType?: string,
  ) => void;
  dismissPreview: () => void;
  setAltHeld: (held: boolean) => void;
  setShiftHeld: (held: boolean) => void;
  addSelectedCard: (cardId: ObjectId) => void;
  toggleSelectedCard: (cardId: ObjectId) => void;
  cycleSelectedCard: (cardId: ObjectId, max: number) => void;
  setGroupSelectedCards: (groupIds: ObjectId[], selectedIds: ObjectId[]) => void;
  clearSelectedCards: () => void;
  toggleAutoPass: () => void;
  setCombatMode: (mode: "attackers" | "blockers" | null) => void;
  toggleAttacker: (id: ObjectId) => void;
  setGroupSelectedAttackers: (groupIds: ObjectId[], selectedIds: ObjectId[]) => void;
  selectAllAttackers: (ids: ObjectId[]) => void;
  setAttackTargetAssignments: (assignments: ReadonlyMap<ObjectId, AttackTarget | null> | null) => void;
  setAttackTargetDraft: (draft: AttackTargetDraft | null) => void;
  setAttackerBands: (bands: ObjectId[][]) => void;
  setPendingBlocker: (id: ObjectId | null) => void;
  clearCombatSelection: () => void;
  setCombatClickHandler: (handler: ((id: ObjectId) => void) | null) => void;
  setPreviewSticky: (sticky: boolean) => void;
  /** Claim the auto-pass hold for one gesture/submission owner. `hidesPreview`
   *  additionally suppresses the hover preview for a desktop drag. */
  acquireCardGestureHold: (owner: string, options?: { hidesPreview?: boolean }) => void;
  /** Release one owner's hold. Another owner's hold is untouched. */
  releaseCardGestureHold: (owner: string) => void;
  /**
   * `restoreRequestsSince`: the `previewRequestMark` taken at release. An
   * explicit request made after it (a tap, click or long press) is shown again
   * once the return settles, whatever hover came in between; hover is cleared.
   */
  suppressCardReturnPreview: (owner: string, options?: { restoreRequestsSince?: number }) => void;
  releaseCardReturnPreview: (owner: string) => void;
  setBoardChoiceLayerActive: (active: boolean) => void;
  setHandZoomSourceId: (id: ObjectId | null) => void;
  claimHandZoomSource: (id: ObjectId, owner: number, generation: number) => void;
  releaseHandZoomSource: (owner: number) => void;
  flashTurnBanner: (text: string, turnNumber: number, isYourTurn: boolean, isCurrent?: () => boolean) => void;
  /** Cancel visible and deferred banners at a game-session boundary. */
  resetTurnBanner: () => void;
  /** Show the dice-roll / coin-flip overlay for the engine's already-known
   *  result. No-ops when animation speed is "instant" (0). */
  flashDiceRoll: (payload: DiceRollPayload) => void;
  /** Report that the active roll's dice or coin have landed, starting its
   *  close countdown. Counts once per roll; a report for any other payload (a
   *  skipped or superseded roll, or the contest, which holds for input) is
   *  ignored. */
  settleDiceRoll: (payload: DiceRollPayload) => void;
  /** Clear the active dice overlay, pending queue, and advance timer. Called at
   *  a game-session boundary (`sessionCleanup`) so rolls can't leak across games. */
  resetDiceRoll: () => void;
  /** Dismiss the current dice/coin overlay immediately (user tap-to-skip),
   *  advancing to the next queued roll if any. */
  skipDiceRoll: () => void;
  /** Queue one public scry outcome for a short, non-interactive board notice. */
  flashScryOutcome: (payload: ScryOutcomePayload) => void;
  /** Clear the active and queued scry results on a game-session boundary. */
  resetScryOutcome: () => void;
  setFocusedOpponent: (id: number | null) => void;
  setPendingAbilityChoice: (choice: { objectId: ObjectId; actions: ObjectAction[] } | null) => void;
  setAbilityChoicePeeked: (peeked: boolean) => void;
  setEnchantmentsDialogPlayer: (id: number | null) => void;
  setSchemesDialogOpen: (open: boolean) => void;
  setSchemesDialogPeeked: (peeked: boolean) => void;
  setAttachmentFanHost: (id: ObjectId | null) => void;
  setMobileHandOpen: (open: boolean) => void;
  setMobileHandGesture: (gesture: MobileHandGesture | null) => void;
  beginTouchHold: (id: ObjectId) => void;
  /** Ends `id`'s touch hold. Leaves another card's hold alone, and keeps a
   *  preview requested for another card since the hold began. */
  endTouchHold: (id: ObjectId) => void;
  setCardCarrySettling: (owner: symbol, settling: boolean) => void;
  setHandFilter: (filter: FilterKey) => void;
  toggleDebugPanel: () => void;
  setDebugPanelTab: (tab: "console" | "actions") => void;
  setAiDecisionCaptureEnabled: (enabled: boolean) => void;
  /** Open the debug panel directly to the Actions ("Sandbox Tools") tab. */
  openSandboxTools: () => void;
  toggleDebugInteractionMode: () => void;
  toggleDebugClickModeButtonVisible: () => void;
  openDebugContextMenu: (menu: {
    objectId: ObjectId;
    x: number;
    y: number;
    surface: DebugContextMenuSurface;
  }) => void;
  closeDebugContextMenu: () => void;
  openDebugLibraryViewer: (playerId: number) => void;
  closeDebugLibraryViewer: () => void;
  setHelpSheetOpen: (open: boolean) => void;
  toggleHelpSheet: () => void;
  setGameMenuOpen: (open: boolean) => void;
  openCardReportDialog: () => void;
  closeCardReportDialog: () => void;
  /** Set or clear the debug-panel preview highlight for an object. */
  setDebugHighlightedObjectId: (id: ObjectId | null) => void;
  /** Set or clear the debug-panel preview highlight for a player. */
  setDebugHighlightedPlayerId: (id: number | null) => void;
  /** Engine-initiated visibility change. Does NOT remember the value. */
  setLogPanelOpen: (open: boolean) => void;
  /** User-initiated visibility change. Remembers the value for the next game. */
  setLogPanelOpenByUser: (open: boolean) => void;
  /** User-initiated visibility change. Remembers the value for the next game. */
  toggleLogPanel: () => void;
  setFlexEditMode: (active: boolean) => void;
  toggleFlexEditMode: () => void;
  setManualManaOverride: (on: boolean) => void;
  toggleManualManaOverride: () => void;
}

export type UiStore = UiStoreState & UiStoreActions;

let nextCardGestureHoldOwnerId = 0;

/** A fresh, never-reused owner id for one card gesture or pending submission. */
export function newCardGestureHoldOwner(): string {
  nextCardGestureHoldOwnerId += 1;
  return `card-gesture-${nextCardGestureHoldOwnerId}`;
}

/**
 * Whether a card gesture currently owns the priority decision. Every desktop
 * drag and every mobile held gesture or in-flight cast claims its own owner
 * id, so a settling gesture can only release its own hold.
 */
export function isCardGestureHeld(
  state: Pick<UiStoreState, "cardGestureHoldOwners">,
): boolean {
  return state.cardGestureHoldOwners.size > 0;
}

export const useUiStore = create<UiStore>()((set, get) => ({
  selectedObjectId: null,
  hoveredObjectId: null,
  inspectedObjectId: null,
  focusedRemovalObjectId: null,
  hoveredRemovalObjectId: null,
  removalCandidateIds: null,
  inspectedCardName: null,
  inspectedFaceName: null,
  previewPlacement: "cursor",
  previewSource: null,
  altHeld: false,
  shiftHeld: false,
  selectedCardIds: [],
  autoPass: false,
  combatMode: null,
  selectedAttackers: [],
  attackTargetAssignments: EMPTY_ATTACK_TARGETS,
  attackTargetDraft: null,
  pendingBlocker: null,
  attackerBands: [],
  blockerAssignments: new Map(),
  blockOffer: null,
  combatClickHandler: null,
  previewSticky: false,
  previewInput: null,
  deliberateInspection: null,
  previewOwner: null,
  restoredInspection: false,
  handZoomSourceId: null,
  handZoomOwner: null,
  handZoomGeneration: null,
  isDragging: false,
  cardGestureHoldOwners: new Set(),
  draggingGestureOwners: new Set(),
  cardCarrySettleOwners: new Set(),
  cardReturnPreviewOwners: new Set(),
  boardChoiceLayerActive: false,
  showTurnBanner: false,
  turnBannerText: "",
  turnBannerNumber: null,
  turnBannerIsYours: false,
  diceRoll: null,
  diceRollQueue: [],
  diceRollStalled: false,
  scryOutcome: null,
  scryOutcomeQueue: [],
  focusedOpponent: null,
  pendingAbilityChoice: null,
  abilityChoicePromptSeq: 0,
  abilityChoicePeeked: false,
  enchantmentsDialogPlayer: null,
  schemesDialogOpen: false,
  answeredPrompt: null,
  schemesDialogPeeked: false,
  attachmentFanHostId: null,
  mobileHandOpen: false,
  mobileHandGesture: null,
  touchHoldObjectId: null,
  touchHoldMark: 0,
  handFilter: "none",
  debugPanelOpen: false,
  debugPanelTab: "console",
  aiDecisionCaptureEnabled: false,
  debugInteractionMode: false,
  debugClickModeButtonVisible: false,
  debugContextMenu: null,
  debugLibraryViewer: null,
  helpSheetOpen: false,
  gameMenuOpen: false,
  cardReportDialogOpen: false,
  debugHighlightedObjectId: null,
  debugHighlightedPlayerId: null,
  logPanelOpen: false,
  flexEditMode: false,
  manualManaOverride: false,

  selectObject: (id) => set({ selectedObjectId: id }),
  hoverObject: (id) => set({ hoveredObjectId: id }),
  setDebugHighlightedObjectId: (id) => set({ debugHighlightedObjectId: id }),
  setDebugHighlightedPlayerId: (id) => set({ debugHighlightedPlayerId: id }),
  setAltHeld: (held) => set({ altHeld: held }),
  setShiftHeld: (held) => set({ shiftHeld: held }),
  isPreviewShownOrPending: () =>
    get().inspectedObjectId != null || get().inspectedCardName != null || pendingShow != null,
  previewRequestMark: () => previewRequestCount,
  inspectObject: (target, faceName, timing = "hover", placement = "cursor", source, owner, pointerType) => {
    // Dropped while a refusal holds previews back: a hover is not a request to keep.
    if (get().cardReturnPreviewOwners.size > 0) return;
    if (target != null) {
      const id = typeof target === "number" ? target : null;
      const name = typeof target === "string" ? target : null;
      previewRequestCount += 1;
      // Setting a new inspection target: cancel any pending clear, and drop a
      // pending delayed-show for a previous target before scheduling this one.
      cancelPreviewTimers();
      const applyInspect = () =>
        set((s) => ({
          inspectedObjectId: id,
          inspectedCardName: name,
          inspectedFaceName: faceName ?? null,
          previewPlacement: placement,
          previewSource: source ?? null,
          previewInput: previewInputOf(pointerType),
          // Inspecting a DIFFERENT object replaces (dismisses) the previous
          // preview, so a pinned Alt state must not leak onto the new card —
          // Alt has to be pressed again to expand it. Re-inspecting the SAME
          // object (e.g. a face flip or a re-hover) preserves the pin so the
          // reader isn't kicked out mid-scroll.
          altHeld: showsTarget(s, id, name) ? s.altHeld : false,
          // A hover is not a request to keep: replacing another card's preview drops its
          // sticky flag, so the hover's own leave closes it as it would any hover.
          previewSticky: showsTarget(s, id, name) ? s.previewSticky : false,
          previewOwner: owner ?? null,
          restoredInspection: false,
        }));
      // Configurable hover latency (cardPreviewHoverDelayMs). The delay gates only
      // the FIRST appearance on a hover-capable device: while a preview is already
      // open, sweeping to an adjacent card switches instantly, and the "shift"
      // bind-key mode is keypress-triggered so it never waits (mutually exclusive
      // with the latency). A 0ms delay (the default) keeps the prior instant feel.
      const prefs = usePreferencesStore.getState();
      const canHover =
        typeof window !== "undefined" &&
        typeof window.matchMedia === "function" &&
        window.matchMedia("(hover: hover)").matches;
      const hoverDelay =
        canHover &&
        timing !== "immediate" &&
        prefs.cardPreviewMode !== "shift" &&
        !get().isPreviewShownOrPending()
          ? prefs.cardPreviewHoverDelayMs
          : 0;
      // A request that asks to wait at least so long does so always: with a preview
      // already open (which stays up meanwhile), in "shift" mode and without hover.
      const delay = Math.max(hoverDelay, typeof timing === "object" ? timing.atLeastMs : 0);
      if (delay > 0) {
        // A preview still up keeps its own source and owner until this one shows.
        if (get().inspectedObjectId == null && get().inspectedCardName == null) {
          set({ previewSource: source ?? null, previewOwner: owner ?? null });
        }
        const show: PendingPreviewShow = {
          timer: null,
          ready: false,
          apply: applyInspect,
        };
        show.timer = setTimeout(() => {
          show.timer = null;
          if (pendingShow !== show) return;
          // A leave inside the 50ms layout-shift grace period is still being
          // verified. Mark the delay complete and let that verification either
          // reveal the preview or cancel it, avoiding a one-frame flash.
          if (pendingClearTimer != null) {
            show.ready = true;
            return;
          }
          pendingShow = null;
          applyInspect();
        }, delay);
        pendingShow = show;
      } else {
        applyInspect();
      }
    } else {
      // Defer the clear so spurious mouseleave from re-render-induced layout shifts
      // is cancelled if a new inspectObject(id) arrives in the same frame. Keep a
      // delayed show pending until this check resolves: cancelling it immediately
      // made a configured hover delay uniquely vulnerable to transient leaves.
      if (leavingSurface !== null && get().previewOwner === hoverOwner(leavingSurface)) pendingLeaveIsShownCards = true;
      if (pendingClearTimer != null) return; // already scheduled
      // Read now: the finger may lift before the clear runs.
      const heldAtLeave = get().touchHoldObjectId != null;
      const clearIfLeft = () => {
        // The stack's bubble sliding over a still mouse only covers the card. Look again until
        // the bubble has gone, or has come to rest there.
        if (calloutPassesStillMouse()) {
          pendingClearTimer = setTimeout(clearIfLeft, 50);
          return;
        }
        pendingClearTimer = null;
        const leftShownCard = pendingLeaveIsShownCards;
        pendingLeaveIsShownCards = false;
        // What is kept open below keeps only itself: a show still waiting goes with its pointer.
        const dropWaitingShow = () => {
          if (!pointerOverCardHover()) cancelPendingShow();
        };
        // Alt PINS the preview (frozen in place — see CardPreview's cursor-follow
        // effect). While pinned, a mouseleave must not dismiss it, so the user can
        // traverse the gap from the card to the panel and click "Report a Problem"
        // or scroll rulings. Toggling Alt off (or a click outside) still dismisses.
        if (get().altHeld) {
          dropWaitingShow();
          return;
        }
        // While a finger holds a card, a pointer leaving something else (a second input
        // dragging another card) takes away neither its view nor a later deliberate one.
        // Another shown card's own leave still closes it; the held card's waits for the lift.
        const { touchHoldObjectId, inspectedObjectId, previewSticky } = get();
        const showsHeld = touchHoldObjectId != null && inspectedObjectId === touchHoldObjectId;
        if (heldAtLeave && previewSticky && (!leftShownCard || showsHeld)) {
          cancelPendingShow();
          return;
        }
        // A request a refusal held back outlasts the leave of any card (a leave names no card);
        // its own surface closes it by owner, and a later hover replaces it.
        if (get().restoredInspection && get().previewSticky && !leftShownCard) {
          dropWaitingShow();
          return;
        }
        // Keep the preview (and finish a delay that already elapsed) when the
        // pointer is still over an inspectable card. Ask the browser for its own
        // `:hover` element rather than sampling elementFromPoint() against a
        // JS-tracked pointer: that coordinate is only as fresh as the last
        // `pointermove`, and over sparse/coalesced streams (remote-desktop / RDP
        // webviews) it lands a few px off the card while the OS cursor is still
        // on it — so a spurious Framer-Motion mouseleave's 50ms clear would
        // false-fire and cancel a live preview (visible only with a non-zero
        // hover delay, where the re-show is deferred rather than instant).
        // `:hover` is the engine's continuous hit-test, correct with no
        // pointermove event at all.
        // A control of its own inside a card (`data-card-hover-exempt`) is not the card.
        if (pointerOverCardHover()) {
          flushPendingShow();
          return;
        }
        cancelPendingShow();
        // A request closed by its pointer leaving is not kept for a later refusal to restore.
        set({
          ...CLEARED_PREVIEW,
          deliberateInspection: get().previewSticky ? null : get().deliberateInspection,
        });
      };
      pendingClearTimer = setTimeout(clearIfLeft, 50);
    }
  },

  retainTouchPreview: (owner, leavingIntoPreview = true) => {
    if (!leavingIntoPreview) return false;
    const { previewInput, previewOwner } = get();
    if (previewInput !== "touch" || previewOwner !== owner) return false;
    // A re-entry within the layout-shift grace period also cancels the pending leave.
    cancelPreviewTimers();
    return true;
  },

  leaveInspect: (surface) => {
    // A refusal drops every hover event, a leave included: close what this surface asked for now.
    if (get().cardReturnPreviewOwners.size > 0) {
      get().closePreviewOf(hoverOwner(surface));
      return;
    }
    leavingSurface = surface;
    try {
      get().inspectObject(null);
    } finally {
      leavingSurface = null;
    }
  },

  requestInspect: (id, faceName, timing, placement = "cursor", source, pointerType) => {
    const held = get().cardReturnPreviewOwners.size > 0 || get().cardGestureHoldOwners.size > 0;
    if (held) get().inspectObjectSticky(id, faceName, placement, undefined, source, hoverOwner(id), pointerType);
    else get().inspectObject(id, faceName, timing, placement, source);
  },

  closePreviewOf: (owner) => {
    const state = get();
    const shown = state.previewOwner === owner;
    const requested = state.deliberateInspection?.owner === owner;
    if (!shown && !requested) return false;
    if (shown) cancelPreviewTimers();
    set({
      ...(shown ? CLEARED_PREVIEW : {}),
      ...(requested ? { deliberateInspection: null } : {}),
    });
    return true;
  },

  inspectObjectSticky: (target, faceName, placement = "cursor", fallbackCardName, source, owner, pointerType) => {
    // Deliberate requests survive a refusal; GameCardPreview hides them until
    // the return settles. Hover requests are still discarded by inspectObject.
    const id = typeof target === "number" ? target : null;
    const name = typeof target === "string" ? target : fallbackCardName ?? null;
    const input = previewInputOf(pointerType);
    previewRequestCount += 1;
    cancelPreviewTimers();
    set({
      inspectedObjectId: id,
      inspectedCardName: name,
      inspectedFaceName: faceName ?? null,
      previewPlacement: placement,
      previewSource: source ?? null,
      previewSticky: true,
      previewOwner: owner ?? null,
      previewInput: input,
      // A request made while a refusal holds previews back is revealed when it ends.
      restoredInspection: get().cardReturnPreviewOwners.size > 0,
      // Re-inspecting the same card keeps an Alt pin, as the hover path does.
      altHeld: showsTarget(get(), id, name) ? get().altHeld : false,
      deliberateInspection: {
        mark: previewRequestCount,
        id,
        faceName: faceName ?? null,
        placement,
        fallbackCardName: name,
        source: source ?? null,
        owner: owner ?? null,
        input: input,
      },
    });
  },

  dismissPreview: () => {
    cancelPreviewTimers();
    set({ ...CLEARED_PREVIEW, deliberateInspection: null, mobileHandGesture: null, touchHoldObjectId: null });
  },

  addSelectedCard: (cardId) =>
    set((state) => ({
      selectedCardIds: [...state.selectedCardIds, cardId],
    })),

  toggleSelectedCard: (cardId) =>
    set((state) => ({
      selectedCardIds: state.selectedCardIds.includes(cardId)
        ? state.selectedCardIds.filter((id) => id !== cardId)
        : [...state.selectedCardIds, cardId],
    })),

  // Capped multi-select for "choose exactly N" prompts (e.g. London mulligan
  // bottoming). Clicking a selected card deselects it; clicking an unselected
  // card adds it while under `max`; clicking an unselected card at `max` evicts
  // the oldest selection so the click swaps the choice instead of being ignored
  // (a straight swap when max === 1).
  cycleSelectedCard: (cardId, max) =>
    set((state) => {
      const selected = state.selectedCardIds;
      if (selected.includes(cardId)) {
        return { selectedCardIds: selected.filter((id) => id !== cardId) };
      }
      if (selected.length < max) {
        return { selectedCardIds: [...selected, cardId] };
      }
      return { selectedCardIds: [...selected.slice(1), cardId] };
    }),

  setGroupSelectedCards: (groupIds, selectedIds) =>
    set((state) => {
      const groupIdSet = new Set(groupIds);
      return {
        selectedCardIds: [
          ...state.selectedCardIds.filter((id) => !groupIdSet.has(id)),
          ...selectedIds,
        ],
      };
    }),

  clearSelectedCards: () =>
    set({
      selectedCardIds: [],
    }),

  toggleAutoPass: () =>
    set((state) => ({ autoPass: !state.autoPass })),

  setCombatMode: (mode) => set({ combatMode: mode }),

  toggleAttacker: (id) =>
    set((state) => selectAttackers(state, state.selectedAttackers.includes(id)
      ? state.selectedAttackers.filter((a) => a !== id)
      : [...state.selectedAttackers, id])),

  setGroupSelectedAttackers: (groupIds, selectedIds) =>
    set((state) => {
      const groupIdSet = new Set(groupIds);
      return selectAttackers(state, [
        ...state.selectedAttackers.filter((id) => !groupIdSet.has(id)),
        ...selectedIds,
      ]);
    }),

  selectAllAttackers: (ids) => set((state) => selectAttackers(state, ids)),
  setAttackTargetAssignments: (assignments) => set({ attackTargetAssignments: assignments ?? EMPTY_ATTACK_TARGETS }),

  setAttackTargetDraft: (draft) => set({ attackTargetDraft: draft }),

  setAttackerBands: (bands) => set({ attackerBands: bands }),

  setPendingBlocker: (id) => set({ pendingBlocker: id }),

  clearCombatSelection: () =>
    set({
      combatMode: null,
      selectedAttackers: [],
      attackTargetAssignments: EMPTY_ATTACK_TARGETS,
      attackTargetDraft: null,
      pendingBlocker: null,
      attackerBands: [],
      blockerAssignments: new Map(),
      combatClickHandler: null,
    }),

  setCombatClickHandler: (handler) => set({ combatClickHandler: handler }),
  setPreviewSticky: (sticky) => {
    if (!sticky) set({ previewSticky: false });
    else if (get().cardReturnPreviewOwners.size === 0) set({ previewSticky: true });
  },
  acquireCardGestureHold: (owner, options) =>
    set((state) => {
      const holds = new Set(state.cardGestureHoldOwners);
      holds.add(owner);
      if (options?.hidesPreview !== true) {
        return { cardGestureHoldOwners: holds };
      }
      const dragging = new Set(state.draggingGestureOwners);
      dragging.add(owner);
      return {
        cardGestureHoldOwners: holds,
        draggingGestureOwners: dragging,
        isDragging: true,
      };
    }),
  releaseCardGestureHold: (owner) =>
    set((state) => {
      const holds = new Set(state.cardGestureHoldOwners);
      const dragging = new Set(state.draggingGestureOwners);
      const held = holds.delete(owner);
      const dragged = dragging.delete(owner);
      if (!held && !dragged) return {};
      return {
        cardGestureHoldOwners: holds,
        draggingGestureOwners: dragging,
        isDragging: dragging.size > 0,
      };
    }),
  setCardCarrySettling: (owner, settling) =>
    set((state) => {
      if (state.cardCarrySettleOwners.has(owner) === settling) return state;
      const owners = new Set(state.cardCarrySettleOwners);
      if (settling) owners.add(owner);
      else owners.delete(owner);
      return { cardCarrySettleOwners: owners };
    }),
  suppressCardReturnPreview: (owner, options) => {
    // A refusal is not a mouseleave: neither a pinned preview nor a hover
    // under the pointer should survive, and a delayed hover must not reappear.
    cancelPreviewTimers();
    set((state) => {
      const owners = new Set(state.cardReturnPreviewOwners);
      owners.add(owner);
      // Entering suppression clears the old preview. A later overlapping
      // return must not clear a deliberate request made during suppression.
      if (state.cardReturnPreviewOwners.size > 0) return { cardReturnPreviewOwners: owners };
      const request = state.deliberateInspection;
      if (options?.restoreRequestsSince !== undefined && request && request.mark > options.restoreRequestsSince) {
        return {
          inspectedObjectId: request.id,
          inspectedCardName: request.fallbackCardName,
          inspectedFaceName: request.faceName,
          previewPlacement: request.placement,
          previewSource: request.source,
          previewSticky: true,
          previewOwner: request.owner,
          previewInput: request.input,
          restoredInspection: true,
          altHeld: showsTarget(state, request.id, request.fallbackCardName) ? state.altHeld : false,
          cardReturnPreviewOwners: owners,
        };
      }
      return { ...CLEARED_PREVIEW, deliberateInspection: null, cardReturnPreviewOwners: owners };
    });
  },
  releaseCardReturnPreview: (owner) =>
    set((state) => {
      if (!state.cardReturnPreviewOwners.has(owner)) return state;
      const owners = new Set(state.cardReturnPreviewOwners);
      owners.delete(owner);
      return { cardReturnPreviewOwners: owners };
    }),
  setBoardChoiceLayerActive: (active) => {
    if (get().boardChoiceLayerActive !== active) set({ boardChoiceLayerActive: active });
  },
  setHandZoomSourceId: (id) => set({ handZoomSourceId: id, handZoomOwner: null, handZoomGeneration: null }),
  claimHandZoomSource: (id, owner, generation) =>
    set({ handZoomSourceId: id, handZoomOwner: owner, handZoomGeneration: generation }),
  releaseHandZoomSource: (owner) =>
    set((s) => (s.handZoomOwner === owner
      ? { handZoomSourceId: null, handZoomOwner: null, handZoomGeneration: null }
      : {})),
  flashTurnBanner: (text, turnNumber, isYourTurn, isCurrent) => {
    // Only the latest turn matters when a background tab catches up. Replace
    // both the previous hide timer and any deferred visibility listener.
    cancelTurnBanner();
    const deferred = typeof document !== "undefined" && document.visibilityState !== "visible";
    const show = () => {
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return;
      cancelTurnBanner();
      // Deferred turns may have been undone by an authoritative snapshot.
      // Visible calls run before the remote snapshot commits, so do not gate them.
      if (deferred && isCurrent && !isCurrent()) {
        set({ showTurnBanner: false });
        return;
      }
      // Re-read pacing on return: switching to instant while hidden must not
      // resurrect a banner. Its full duration starts when it can be seen.
      const prefs = usePreferencesStore.getState();
      const duration = TURN_BANNER_DURATION_MS * prefs.animationSpeedMultiplier * prefs.pacingMultipliers.banners;
      if (duration <= 0) {
        set({ showTurnBanner: false });
        return;
      }
      set({
        showTurnBanner: true,
        turnBannerText: text,
        turnBannerNumber: turnNumber,
        turnBannerIsYours: isYourTurn,
      });
      turnBannerTimer = setTimeout(() => {
        turnBannerTimer = null;
        set({ showTurnBanner: false });
      }, duration);
    };
    if (deferred) {
      set({ showTurnBanner: false });
      pendingTurnBanner = show;
      document.addEventListener("visibilitychange", show);
    } else {
      show();
    }
  },
  resetTurnBanner: () => {
    cancelTurnBanner();
    set({ showTurnBanner: false, turnBannerText: "", turnBannerNumber: null, turnBannerIsYours: false });
  },
  flashDiceRoll: (payload) => {
    // Instant speed (0) skips the overlay entirely. When a roll is already
    // showing, queue this one so simultaneous/back-to-back rolls play serially
    // instead of clobbering. `scheduleDiceAdvance` owns how long the active roll
    // stays up: ability rolls wait for their dice to land, then count down
    // (`settleDiceRoll`); the starting-player contest holds for player input.
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    if (speed <= 0) return;
    if (get().diceRoll === null) {
      set({ diceRoll: payload, diceRollStalled: false });
      scheduleDiceAdvance(payload);
    } else {
      set({ diceRollQueue: [...get().diceRollQueue, payload] });
    }
  },
  settleDiceRoll: (payload) => {
    // Only the active roll's first landing counts. A late report from a roll
    // that was skipped or superseded would cut the next roll short, and a
    // repeated one (an effect re-running) would push the countdown back.
    if (payload !== diceRollAwaitingLanding) return;
    cancelDiceAdvance();
    startDiceResultHold();
  },
  resetDiceRoll: () => {
    // Clears the active overlay, the pending queue, AND the module-level timer.
    // Called at a game-session boundary (`sessionCleanup`) so an in-flight roll
    // can't leak across games (the store is a module singleton that outlives
    // the GamePage mount).
    cancelDiceAdvance();
    set({ diceRoll: null, diceRollQueue: [], diceRollStalled: false });
  },
  skipDiceRoll: () => {
    // User tap-to-skip: advance now, so the next queued roll plays immediately
    // or the overlay clears. Reuses the same FIFO drain as the timer, which
    // cancels whatever the skipped roll was waiting on, so a skipped roll hands
    // off to the next exactly as a timed one would (and the GamePage mulligan
    // gate releases on schedule).
    advanceDiceQueue();
  },
  flashScryOutcome: (payload) => {
    if (get().scryOutcome === null) {
      set({ scryOutcome: payload });
      scheduleScryOutcomeAdvance();
    } else {
      set({ scryOutcomeQueue: [...get().scryOutcomeQueue, payload] });
    }
  },
  resetScryOutcome: () => {
    if (scryOutcomeTimer) {
      clearTimeout(scryOutcomeTimer);
      scryOutcomeTimer = null;
    }
    set({ scryOutcome: null, scryOutcomeQueue: [] });
  },
  setFocusedOpponent: (id) => set({ focusedOpponent: id }),
  setPendingAbilityChoice: (choice) =>
    set((state) => ({
      pendingAbilityChoice: choice,
      abilityChoicePromptSeq:
        choice == null ? state.abilityChoicePromptSeq : state.abilityChoicePromptSeq + 1,
    })),
  setAbilityChoicePeeked: (peeked) => set({ abilityChoicePeeked: peeked }),
  setEnchantmentsDialogPlayer: (id) => set({ enchantmentsDialogPlayer: id }),
  setSchemesDialogOpen: (open) => set({ schemesDialogOpen: open }),
  setAnsweredPrompt: (answeredPrompt) => set({ answeredPrompt }),
  setSchemesDialogPeeked: (peeked) => set({ schemesDialogPeeked: peeked }),
  setAttachmentFanHost: (id) => set({ attachmentFanHostId: id }),
  setMobileHandOpen: (open) => set({ mobileHandOpen: open }),
  setMobileHandGesture: (gesture) => set({ mobileHandGesture: gesture }),
  beginTouchHold: (id) => set({ touchHoldObjectId: id, touchHoldMark: previewRequestCount }),

  endTouchHold: (id) => {
    const { touchHoldObjectId, touchHoldMark, inspectedObjectId, inspectedCardName, deliberateInspection } = get();
    if (touchHoldObjectId !== id) return;
    // A request made since the hold began is the player's own: it outlives the lift.
    if (deliberateInspection && deliberateInspection.mark > touchHoldMark) {
      set({ touchHoldObjectId: null });
      return;
    }
    // Dismissal clears the hold atomically, so the exit never re-renders as a
    // docked/cursor preview for a frame.
    if (inspectedObjectId === id || (inspectedObjectId == null && inspectedCardName == null)) get().dismissPreview();
    // Its saved request goes with it, or a later refusal would bring the card back.
    else set({
      touchHoldObjectId: null,
      deliberateInspection: deliberateInspection?.id === id ? null : deliberateInspection,
    });
  },
  setHandFilter: (filter) => set({ handFilter: filter }),
  toggleDebugPanel: () => set((state) => ({ debugPanelOpen: !state.debugPanelOpen })),
  setDebugPanelTab: (tab) => set({ debugPanelTab: tab }),
  setAiDecisionCaptureEnabled: (enabled) => set({ aiDecisionCaptureEnabled: enabled }),
  openSandboxTools: () => set({ debugPanelOpen: true, debugPanelTab: "actions" }),
  toggleDebugInteractionMode: () => set((state) => ({
    debugInteractionMode: !state.debugInteractionMode,
    debugContextMenu: null,
  })),
  toggleDebugClickModeButtonVisible: () =>
    set((state) => ({ debugClickModeButtonVisible: !state.debugClickModeButtonVisible })),
  openDebugContextMenu: (menu) => set({ debugContextMenu: menu, selectedObjectId: menu.objectId }),
  closeDebugContextMenu: () => set({ debugContextMenu: null }),
  openDebugLibraryViewer: (playerId) => set({ debugLibraryViewer: { playerId } }),
  closeDebugLibraryViewer: () => set({ debugLibraryViewer: null }),
  setHelpSheetOpen: (open) => set({ helpSheetOpen: open }),
  toggleHelpSheet: () => set((state) => ({ helpSheetOpen: !state.helpSheetOpen })),
  setGameMenuOpen: (open) => set({ gameMenuOpen: open }),
  openCardReportDialog: () => set({ cardReportDialogOpen: true }),
  closeCardReportDialog: () => set({ cardReportDialogOpen: false }),
  // Engine-initiated visibility. Deliberately does NOT remember: the mount
  // seed and the game-over reveal both open the panel without the user asking,
  // and remembering those would re-open the log at the start of every game for
  // a player who keeps it closed.
  setLogPanelOpen: (open) => set({ logPanelOpen: open }),
  // The single authority for a USER-initiated visibility change — it updates
  // the live panel and remembers the choice for the next game. Every user entry
  // point (game menu, board context menu, the panel's own ×) routes here, so no
  // call site has to remember to persist.
  setLogPanelOpenByUser: (open) => {
    set({ logPanelOpen: open });
    usePreferencesStore.getState().setLogPanelLastChoice(open ? "open" : "closed");
  },
  toggleLogPanel: () => get().setLogPanelOpenByUser(!get().logPanelOpen),
  setFlexEditMode: (active) => set({ flexEditMode: active }),
  toggleFlexEditMode: () => set((state) => ({ flexEditMode: !state.flexEditMode })),
  setManualManaOverride: (on) => set({ manualManaOverride: on }),
  toggleManualManaOverride: () =>
    set((s) => ({ manualManaOverride: !s.manualManaOverride })),
}));
