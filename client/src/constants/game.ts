/**
 * All card names with the Basic supertype per CR 205.4c.
 * CR 100.2a: basic lands are exempt from the 4-copy deck construction limit.
 */
export const BASIC_LAND_NAMES = new Set([
  "Plains",
  "Island",
  "Swamp",
  "Mountain",
  "Forest",
  "Wastes",
  "Snow-Covered Plains",
  "Snow-Covered Island",
  "Snow-Covered Swamp",
  "Snow-Covered Mountain",
  "Snow-Covered Forest",
]);

/** Action types that don't reveal hidden information and are safe to undo. */
export const UNDOABLE_ACTIONS = new Set([
  "PassPriority",
  "DeclareAttackers",
  "DeclareBlockers",
  "ActivateAbility",
]);

/** Maximum number of undo history entries. */
export const MAX_UNDO_HISTORY = 5;

/** Player ID for the human player (always player 0). */
export const PLAYER_ID = 0;

/** Player ID for the AI opponent (always player 1 in WASM mode). */
export const AI_PLAYER_ID = 1;

/**
 * Non-seat viewer id used by the multiplayer server for spectators
 * (`SPECTATOR_PLAYER_ID` in `crates/phase-server/src/main.rs`).
 */
export const SPECTATOR_PLAYER_ID = 255;

/** Brief visual beat between auto-passed phases in ms. */
export const AUTO_PASS_BEAT_MS = 200;

/** Base delay in ms before the AI acts (humanizing pause). */
export const AI_BASE_DELAY_MS = 500;

/** Random variance added to AI delay in ms. */
export const AI_DELAY_VARIANCE_MS = 400;

/**
 * Window after an ability chooser opens during which a pointer click or tap on
 * a row is ignored, so the click that opened the chooser cannot also accept
 * it. Keyboard activation and dismissal stay immediate.
 */
export const CONFIRM_ACTIVATION_GUARD_MS = 500;
