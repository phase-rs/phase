import { create } from "zustand";

export const usePassPress = create<{
  /** The board line whose pass is on its way: from the press until the game has answered it and played what it did. */
  sending: string | null;
  /** The board line whose player pressed pass and has had no decision since: until the next one the panel and Enter arm nothing. */
  unanswered: string | null;
  /** True while the game loop is about to pass the window on offer by itself, or is doing so; false once it gave up on it. */
  automatic: boolean;
  /** The offer the controller decided, or null when no controller is running. */
  automaticWindow: string | null;
}>()(() => ({ sending: null, unanswered: null, automatic: false, automaticWindow: null }));

/** The game loop reports what it does with the window on offer. */
export function publishPassDecision(automaticWindow: string | null, automatic = false): void {
  const previous = usePassPress.getState();
  if (previous.automaticWindow !== automaticWindow || previous.automatic !== automatic) {
    usePassPress.setState({ automaticWindow, automatic });
  }
}

const never = { at: -Infinity, game: -1 };

export type DrawnPassWindow = { key: string; at: number; unlockedAt?: number; canPress?: () => boolean };

/** What the pass press remembers between two presses. Apart from the rule in passPress.ts, so that it can be cleared without it. */
export const passPresses: {
  /** The window the main button offers now and when it was first drawn; `null` while the button is up but offers none. */
  shown: DrawnPassWindow | null | undefined;
  /** When the last press that passed began, and in which game: another game's press is none of this one's. */
  last: { at: number; game: number };
  /** Counts the passes sent, so only the newest one's answer frees the button. */
  sends: number;
} = { shown: undefined, last: never, sends: 0 };

/** Forgets every press, for a page or a test that starts over. */
export function forgetPassPresses(): void {
  passPresses.shown = undefined;
  passPresses.last = never;
  passPresses.sends++;
  usePassPress.setState({ sending: null, unanswered: null, automatic: false, automaticWindow: null });
}
