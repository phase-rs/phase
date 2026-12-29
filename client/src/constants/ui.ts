/** Card width over height (63 × 88 mm). */
export const CARD_ASPECT = 63 / 88;

/** Tilt angle in degrees for attacking/blocking creatures. */
export const COMBAT_TILT_DEGREES = 15;

/** Default animation duration in ms for UI transitions. */
export const DEFAULT_ANIMATION_DURATION_MS = 200;

/**
 * Game-surface stacking layers. Use these for board, prompt, modal, and debug
 * surfaces instead of raw z-* classes.
 *
 * Keep board-choice chrome above ordinary rails, but below DialogHost: the host
 * owns prompt controls such as targeting/crew/sacrifice Confirm buttons while
 * using pointer-events:none so battlefield clicks still pass through.
 */
export const GAME_Z = {
  board: 10,
  combatArrow: 30,
  hudRail: 30,
  boardChoiceGrid: 35,
  /**
   * A full-window overlay portaled into the board column (the attack-target
   * picker's backdrop). It must cover the `hudRail`/action rail whatever the
   * DOM paint order, while staying below `dialogHost` and the z-40 reconnect
   * banners, whose Return to Menu action must remain reachable.
   */
  boardOverlay: 38,
  dialogHost: 40,
  /** The game log panel: above the board, which stays on its own layer while a card is carried. */
  gameLog: 40,
  /** The docked desktop slim bar. Resting hand cards run on behind it. */
  slimBar: 40,
  /** A returning card: above the resting fan, behind the slim bar. */
  handReturn: 39,
  /** A hovered or selected hand card: above the bar, below a carried one. */
  handActive: 41,
  /**
   * First layer of a resting hand card while the hand is deliberately expanded:
   * above the battlefield row (`hudRail`) and still below the docked slim bar.
   * An expanded hand owns these per-card layers instead of raising its
   * container, so a hovered, selected or carried card can still rise above the
   * bar and a drag changes no resting card's paint.
   */
  handLifted: 31,
  /** A carried hand card, above the docked slim bar and below modals. */
  handDrag: 45,
  /** What a hit was stopped by: readable over the dust, sparks and arrows of the hit itself. */
  preventionShield: 46,
  modal: 50,
  floatingOverlay: 60,
  nestedDialog: 70,
  mobileHandBackdrop: 90,
  mobileHandDrawer: 91,
  debugPanel: 9999,
} as const;

export const GAME_Z_LAYER = {
  board: "z-10",
  combatArrow: "z-30",
  hudRail: "z-30",
  boardChoiceGrid: "z-[35]",
  /** Over the stack panel, whose cards the arrows start on. */
  spellArrow: "z-[35]",
  boardOverlay: "z-[38]",
  dialogHost: "z-40",
  handDrag: "z-[45]",
  preventionShield: "z-[46]",
  modal: "z-50",
  floatingOverlay: "z-[60]",
  mobileHeldCard: "z-[180]",
  nestedDialog: "z-[70]",
  debugPanel: "z-[9999]",
} as const;

/**
 * A phone on its side: the short screens that index.css's compact styles
 * target (`max-height: 500px`), in landscape. A short portrait window, such as
 * a narrow desktop sliver, does not match. Read it with `useMediaQuery`.
 */
export const SHORT_LANDSCAPE_QUERY = "(max-height: 500px) and (orientation: landscape)";

/** The game log stacks below the board at Tailwind's `max-lg` boundary. */
export const STACKED_GAME_LOG_QUERY = "(width < 64rem)";
