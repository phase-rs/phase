import { create } from "zustand";

export type CommanderCastLook = "commander" | "signature";
export interface CommanderCastBurstState {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
  readonly look: CommanderCastLook;
  readonly key: number;
}

interface CommanderCastState {
  bursts: readonly CommanderCastBurstState[];
  show: (burst: Omit<CommanderCastBurstState, "key">) => void;
  remove: (key: number) => void;
  clear: () => void;
}

let sequence = 0;

/** The cast can remove its source card before the burst finishes. */
export const useCommanderCastStore = create<CommanderCastState>((set) => ({
  bursts: [],
  show: (burst) => set((s) => ({ bursts: [...s.bursts, { ...burst, key: ++sequence }] })),
  remove: (key) => set((s) => ({ bursts: s.bursts.filter((burst) => burst.key !== key) })),
  clear: () => set({ bursts: [] }),
}));
