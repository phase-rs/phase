import { create } from "zustand";

import { exportFileName, parseImport, serializeExport } from "../core/exchange";
import type { BoosterCard } from "../core/boosters";
import { createDeck, type CampaignDeck } from "../core/deck";
import { openBoosters } from "../core/openBoosters";
import { createCampaignSave, normalizeCampaignName } from "../core/save";
import { deleteDeck, upsertDeck } from "../core/saveDecks";
import { CampaignImportError, type CampaignSave } from "../core/types";
import { loadLimitedPools } from "../persistence/limitedPools";
import {
  deleteCampaignSave,
  listCampaignSaves,
  writeCampaignSave,
} from "../persistence/campaignDb";

/**
 * Bridge between the pure `core/` and the UI. This is the only place that
 * reads the clock, draws a seed or touches IndexedDB; `core/` stays pure.
 */

export interface CampaignStoreState {
  saves: CampaignSave[];
  status: "idle" | "loading" | "ready" | "error";
  hydrate: () => Promise<void>;
  /** Returns the created save, or `null` when the name is empty. */
  create: (rawName: string) => Promise<CampaignSave | null>;
  remove: (id: string) => Promise<void>;
  /** Imports a file's text; always stored under a new id so nothing is overwritten. */
  importText: (text: string) => Promise<CampaignSave>;
  /**
   * Opens `count` boosters of an edition for a campaign and saves the result.
   * Returns the cards per booster, or `null` for an unknown campaign.
   */
  openBoosters: (id: string, setCode: string, count: number) => Promise<BoosterCard[][] | null>;
  /** Creates an empty deck; `null` for an unknown campaign, a blank name or a full deck list. */
  createDeck: (id: string, rawName: string) => Promise<CampaignDeck | null>;
  /** Saves an edited deck (replaces the one with the same id). Returns whether it was stored. */
  saveDeck: (id: string, deck: CampaignDeck) => Promise<boolean>;
  removeDeck: (id: string, deckId: string) => Promise<void>;
  /** File name and contents for downloading a save. */
  exportSave: (id: string) => { filename: string; contents: string } | null;
}

function newSeed(): number {
  return crypto.getRandomValues(new Uint32Array(1))[0];
}

export const useCampaignStore = create<CampaignStoreState>((set, get) => {
  /**
   * Shows `next` right away and persists it. In-memory state moves first so
   * rapid edits (two clicks before the write finishes) build on each other
   * instead of on a stale save; a failed write puts `previous` back.
   */
  async function commitSave(previous: CampaignSave, next: CampaignSave): Promise<void> {
    const replace = (save: CampaignSave) => set((s) => ({ saves: s.saves.map((x) => (x.id === save.id ? save : x)) }));
    replace(next);
    try {
      await writeCampaignSave(next);
    } catch (cause) {
      replace(previous);
      throw cause;
    }
  }

  return {
  saves: [],
  status: "idle",

  async hydrate() {
    set({ status: "loading" });
    try {
      set({ saves: await listCampaignSaves(), status: "ready" });
    } catch (cause) {
      console.error("[campaignStore] could not load campaigns:", cause);
      set({ status: "error" });
    }
  },

  async create(rawName) {
    const name = normalizeCampaignName(rawName);
    if (name === null) return null;
    const save = createCampaignSave({
      id: crypto.randomUUID(),
      name,
      now: new Date().toISOString(),
      seed: newSeed(),
    });
    await writeCampaignSave(save);
    set((s) => ({ saves: [save, ...s.saves] }));
    return save;
  },

  async remove(id) {
    await deleteCampaignSave(id);
    set((s) => ({ saves: s.saves.filter((save) => save.id !== id) }));
  },

  async importText(text) {
    const parsed = parseImport(text);
    const now = new Date().toISOString();
    const save: CampaignSave = { ...parsed, id: crypto.randomUUID(), updatedAt: now };
    await writeCampaignSave(save);
    set((s) => ({ saves: [save, ...s.saves] }));
    return save;
  },

  async openBoosters(id, setCode, count) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return null;
    const pools = await loadLimitedPools();
    const pool = pools[setCode];
    if (!pool) throw new RangeError(`Unknown edition: ${setCode}`);
    const opened = openBoosters(save, pool, count, new Date().toISOString());
    await writeCampaignSave(opened.save);
    set((s) => ({ saves: s.saves.map((x) => (x.id === id ? opened.save : x)) }));
    return opened.boosters;
  },

  async createDeck(id, rawName) {
    const deck = createDeck(crypto.randomUUID(), rawName);
    if (!deck || !(await get().saveDeck(id, deck))) return null;
    return deck;
  },

  async saveDeck(id, deck) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return false;
    const next = upsertDeck(save, deck, new Date().toISOString());
    if (!next) return false;
    await commitSave(save, next);
    return true;
  },

  async removeDeck(id, deckId) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return;
    await commitSave(save, deleteDeck(save, deckId, new Date().toISOString()));
  },

  exportSave(id) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return null;
    return {
      filename: exportFileName(save),
      contents: serializeExport(save, new Date().toISOString()),
    };
  },
};
});

export { CampaignImportError };
