import { create } from "zustand";

const STORAGE_KEY = "phase-site-prefs-v1";

export const DEFAULT_DRAFT_PICK_HINTS = true;

function readPersistedHint(): boolean | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === "object" && "draftPickHints" in parsed) {
      const value = (parsed as { draftPickHints: unknown }).draftPickHints;
      return typeof value === "boolean" ? value : null;
    }
  } catch {
    /* corrupted/blocked storage -> default */
  }
  return null;
}

function persist(draftPickHints: boolean) {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(STORAGE_KEY, JSON.stringify({ draftPickHints }));
    }
  } catch {
    /* storage unavailable: keep the in-memory choice */
  }
}

export interface SitePrefsState {
  /** R8.3 — draft pick suggestions are on for new players, optional-off. */
  draftPickHints: boolean;
  setDraftPickHints: (value: boolean) => void;
  toggleDraftPickHints: () => void;
}

export const useSitePrefsStore = create<SitePrefsState>()((set, get) => ({
  draftPickHints: readPersistedHint() ?? DEFAULT_DRAFT_PICK_HINTS,
  setDraftPickHints: (value) => {
    persist(value);
    set({ draftPickHints: value });
  },
  toggleDraftPickHints: () => {
    const next = !get().draftPickHints;
    persist(next);
    set({ draftPickHints: next });
  },
}));

/** Ranked is always hints-off, regardless of the stored preference. */
export function draftPickHintsEnabled(preference: boolean, ranked: boolean): boolean {
  return preference && !ranked;
}
