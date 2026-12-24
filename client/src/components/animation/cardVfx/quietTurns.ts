// ─── Quiet turns ───
// When the card VFX layer may do the next small piece of its warm-up. Preparing
// a shader program can hold the main thread or the GPU for a while, so each
// piece waits for a moment in which nothing on the board moves.

import { cardsInMotion, isOverlayMutation } from "../../../hooks/useLiveElementRects.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";

/** How long the board rests after a press, a key, a scroll or a movement. */
export const QUIET_MS = 300;
/** Shorter for a pointer that only passes over the board. */
export const HOVER_QUIET_MS = 100;
/** The rest after a movement once an effect already ran without the layer;
 *  passing pointers then no longer count. */
export const MISSED_QUIET_MS = 100;
/** After this long movements no longer count either, so a board that never
 *  rests still gets its effects. Running presentations, drags, dice, presses,
 *  keys and scrolling always do. */
export const PATIENCE_MS = 10_000;

export interface QuietTurns {
  /** Resolves in a task after a painted frame, once the board is quiet. */
  quiet(): Promise<void>;
  /** Ends every wait: a pending promise never settles, so its caller stops. */
  dispose(): void;
}

const PLACE = /(?:^|;)\s*(?:transform|translate|rotate|scale|left|top|right|bottom|width|height)\s*:[^;]*/g;
const placeIn = (style: string | null) => style?.match(PLACE)?.join("") ?? "";

/** Whether a change in the page moves something a player looks at: a node comes
 *  or goes, or its style puts it elsewhere. Glows and colours move nothing. */
function moves(record: MutationRecord): boolean {
  if (isOverlayMutation(record)) return false;
  return record.type === "childList"
    || placeIn(record.oldValue) !== placeIn((record.target as Element).getAttribute("style"));
}

const PRESS_EVENTS = ["pointerdown", "pointerup", "pointercancel", "keydown", "wheel", "scroll"] as const;

/** `effectMissed` tells whether an effect already ran without the layer. */
export function createQuietTurns(effectMissed: () => boolean): QuietTurns {
  const patientUntil = performance.now() + PATIENCE_MS;
  let movedAt = performance.now();
  let hoveredAt = -Infinity;
  let pressedAt = -Infinity;
  let ended = false;
  let raf = 0;
  let task: ReturnType<typeof setTimeout> | undefined;

  const onPress = () => {
    pressedAt = performance.now();
  };
  const onPointerMove = (event: PointerEvent) => {
    if (event.buttons !== 0) onPress();
    else hoveredAt = performance.now();
  };
  // Capture phase: inner containers scroll and stop events on their own.
  for (const type of PRESS_EVENTS) window.addEventListener(type, onPress, { capture: true, passive: true });
  window.addEventListener("pointermove", onPointerMove, { capture: true, passive: true });
  // JavaScript springs move a card by writing its style every frame, which no
  // animation API reports.
  const mutations = new MutationObserver((records) => {
    if (records.some(moves)) movedAt = performance.now();
  });
  mutations.observe(document.body, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeOldValue: true,
    attributeFilter: ["style"],
  });

  function isQuiet(): boolean {
    const now = performance.now();
    const { isDragging, diceRoll } = useUiStore.getState();
    if (useAnimationStore.getState().isPlaying || isDragging || diceRoll) {
      movedAt = now;
      return false;
    }
    if (now - pressedAt < QUIET_MS) return false;
    if (now >= patientUntil) return true;
    if (cardsInMotion()) movedAt = now;
    if (effectMissed()) return now - movedAt >= MISSED_QUIET_MS;
    return now - movedAt >= QUIET_MS && now - hoveredAt >= HOVER_QUIET_MS;
  }

  const quiet = () => new Promise<void>((resolve) => {
    if (ended) return;
    const check = () => {
      if (isQuiet()) task = setTimeout(resolve, 0);
      else raf = requestAnimationFrame(check);
    };
    raf = requestAnimationFrame(check);
  });

  return {
    quiet,
    dispose() {
      ended = true;
      cancelAnimationFrame(raf);
      clearTimeout(task);
      mutations.disconnect();
      for (const type of PRESS_EVENTS) window.removeEventListener(type, onPress, { capture: true });
      window.removeEventListener("pointermove", onPointerMove, { capture: true });
    },
  };
}
