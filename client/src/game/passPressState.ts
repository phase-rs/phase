import { create } from "zustand";

/** True from a press that passes until the game has answered it and played what it did. */
export const usePassPress = create<{ sending: boolean }>()(() => ({ sending: false }));

const never = { at: -Infinity, game: -1 };

/** What the pass press remembers between two presses. Apart from the rule in passPress.ts, so that it can be cleared without it. */
export const passPresses: {
  /** The window the main button offers now and when it was first drawn; `null` while the button is up but offers none. */
  shown: { key: string; at: number } | null | undefined;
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
  usePassPress.setState({ sending: false });
}
