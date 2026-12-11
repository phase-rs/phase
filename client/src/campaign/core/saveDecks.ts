import { MAX_DECKS_PER_SAVE } from "../config/campaignConfig";
import type { CampaignDeck } from "./deck";
import type { CampaignSave } from "./types";

/** Adds a deck or replaces the one with the same id; `null` when the save is at its deck limit. */
export function upsertDeck(save: CampaignSave, deck: CampaignDeck, now: string): CampaignSave | null {
  const exists = save.decks.some((d) => d.id === deck.id);
  if (!exists && save.decks.length >= MAX_DECKS_PER_SAVE) return null;
  const decks = exists ? save.decks.map((d) => (d.id === deck.id ? deck : d)) : [...save.decks, deck];
  return { ...save, decks, updatedAt: now };
}

export function deleteDeck(save: CampaignSave, deckId: string, now: string): CampaignSave {
  return { ...save, decks: save.decks.filter((d) => d.id !== deckId), updatedAt: now };
}
