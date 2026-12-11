import { create } from "zustand";

import { exportFileName, parseImport, serializeExport } from "../core/exchange";
import type { BoosterCard } from "../core/boosters";
import { openSealedBooster } from "../core/boosterOpening";
import { buildCatalog } from "../core/collection";
import { buyDailyOffer, type DailyBuyRefusal } from "../core/dailyShop";
import { claimEditionBonuses } from "../core/editionBonus";
import type { LimitedSetPool } from "../core/limitedPool";
import { recycle, type RecycleRefusal } from "../core/recycle";
import { buyBoosters, type BoosterPurchase, type BuyRefusal } from "../core/shop";
import { spendWildcard, type WildcardRefusal } from "../core/wildcards";
import type { SelectableAiDifficulty } from "../../constants/ai";
import { createDeck, deckColorCount, deckIssues, type CampaignDeck, type DeckFormat } from "../core/deck";
import { claimMission, recordMissionEvent, refreshMissions, type MissionClaimRefusal } from "../core/missions";
import type { MissionPeriod } from "../config/campaignConfig";
import { loadCardFacts } from "../persistence/cardFacts";
import { drawEnemyDeck, type EnemyDeck } from "../core/enemyDeck";
import { buildCampaignLaunch, type CampaignLaunch } from "../core/launch";
import { drawEnemySeed, expireStaleMatch, finishQuickMatch, startQuickMatch } from "../core/quickMatch";
import { claimSpoil, type SpoilRefusal } from "../core/spoils";
import { TOURNAMENTS, type TournamentTier } from "../config/campaignConfig";
import { hashSeed, pickOne } from "../core/rng";
import { pendingRoundIndex, weekIndex, weekStart, weeklyFormat, type TournamentEntryRefusal } from "../core/tournament";
import { closeTournament, enterTournament, startTournamentMatch } from "../core/tournamentPlay";
import { loadEnemyFacts } from "../persistence/enemyFacts";
import { createCampaignSave, normalizeCampaignName } from "../core/save";
import { deleteDeck, upsertDeck } from "../core/saveDecks";
import { CampaignImportError, type CampaignSave, type MatchRecord, type MatchResult, type MatchStats } from "../core/types";
import { boosterEditions, loadLimitedPools } from "../persistence/limitedPools";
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
  /** Creates a campaign with its starter kit; returns it, or `null` when the name is empty. */
  create: (rawName: string, startEdition: string) => Promise<CampaignSave | null>;
  remove: (id: string) => Promise<void>;
  /** Imports a file's text; always stored under a new id so nothing is overwritten. */
  importText: (text: string) => Promise<CampaignSave>;
  /** Opens one closed booster; the opening (cards, god pack, Wildcard) and any edition bonus are saved. */
  openBooster: (id: string, boosterId: string) => Promise<OpenedBooster | null>;
  buyBoosters: (id: string, purchase: BoosterPurchase) => Promise<ActionResult<BuyRefusal>>;
  buyDailyCard: (id: string, index: number) => Promise<ActionResult<DailyBuyRefusal>>;
  spendWildcard: (id: string, cardKey: string) => Promise<ActionResult<WildcardRefusal>>;
  recycle: (id: string, selection: Record<string, number>) => Promise<ActionResult<RecycleRefusal> & { received?: string }>;
  /** Creates an empty deck; `null` for an unknown campaign, a blank name or a full deck list. */
  createDeck: (id: string, rawName: string, format?: DeckFormat) => Promise<CampaignDeck | null>;
  /** Saves an edited deck (replaces the one with the same id). Returns whether it was stored. */
  saveDeck: (id: string, deck: CampaignDeck) => Promise<boolean>;
  removeDeck: (id: string, deckId: string) => Promise<void>;
  /**
   * Draws the next enemy for a match of `format` (Limited by default; advances the save's enemy counter, so "draw another"
   * gives a new one). `null` when card data is missing or no edition yields a playable deck.
   */
  drawEnemy: (id: string, format?: DeckFormat) => Promise<EnemyDeck | null>;
  /**
   * Writes the match in progress and returns what the game needs to start. Persisted BEFORE the
   * game begins. `null` for an unknown campaign, a match already in progress, or a deck that
   * cannot be played with this collection.
   */
  startMatch: (id: string, input: { deckId: string; difficulty: SelectableAiDifficulty; enemy: EnemyDeck }) => Promise<CampaignLaunch | null>;
  /**
   * Starts a training match: same decks and difficulties as a quick match, but nothing is written to
   * the save (no match in progress, gold, history, objectives, spoils or missions). `null` for an
   * unknown campaign or a deck that cannot be played with this collection.
   */
  startTraining: (id: string, input: { deckId: string; difficulty: SelectableAiDifficulty; enemy: EnemyDeck }) => Promise<CampaignLaunch | null>;
  /** Settles the match in progress (pays gold, writes history). `null` when nothing was settled. */
  settleMatch: (id: string, input: { matchId: string; result: MatchResult; abandoned: boolean; stats: MatchStats | null }) => Promise<MatchRecord | null>;
  /** Takes one card of a pending spoil offer; reports the editions it completed (their reward is paid). */
  claimSpoil: (id: string, matchId: string, cardKey: string) => Promise<ActionResult<SpoilRefusal> & { completedEditions?: string[] }>;
  /**
   * Signs up for a tournament with a deck: takes the fee and builds the bracket. Refused with
   * `bad-deck` when the deck is missing, invalid or not in the weekly tournament's format.
   */
  enterTournament: (id: string, input: { tier: TournamentTier; deckId: string }) => Promise<ActionResult<TournamentEntryRefusal | "bad-deck" | "no-editions">>;
  /** Draws the rival of the pending round and writes the match in progress; the launch to start it, or `null`. */
  startTournamentRound: (id: string) => Promise<CampaignLaunch | null>;
  /** Dismisses a finished tournament. */
  closeTournament: (id: string) => Promise<void>;
  /** Redraws the boards when the day or the week changed (what was not collected is lost). */
  refreshMissions: (id: string) => Promise<void>;
  /** Collects the prize of a finished mission; booster prizes come from an edition drawn now. */
  claimMission: (id: string, period: MissionPeriod, index: number) => Promise<ActionResult<MissionClaimRefusal>>;
  /** Counts a match left unfinished for too long as an abandoned loss. */
  expireStaleMatch: (id: string) => Promise<void>;
  /** File name and contents for downloading a save. */
  exportSave: (id: string) => { filename: string; contents: string } | null;
}

/** What opening a booster showed, for the opening screen. */
export interface OpenedBooster {
  cards: BoosterCard[];
  godPack: boolean;
  wildcard: "common" | "uncommon" | "rare" | "mythic" | null;
  /** Editions that became complete with these cards (their reward is already paid). */
  completedEditions: string[];
}

export type ActionResult<Reason extends string> = { ok: true } | { ok: false; reason: Reason | "unknown-campaign" };

/** Local calendar day (`YYYY-MM-DD`): the "day" of the daily shop and the daily bonus. */
export function localDay(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** Edition code of an inventory key (`SET:number[:foil]`). */
const setOfKey = (key: string) => key.split(":")[0];

// The catalog covers every edition (tens of thousands of cards): build it once per pools object.
const catalogs = new WeakMap<Record<string, LimitedSetPool>, ReturnType<typeof buildCatalog>>();
function catalogFor(pools: Record<string, LimitedSetPool>) {
  let catalog = catalogs.get(pools);
  if (!catalog) {
    catalog = buildCatalog(pools);
    catalogs.set(pools, catalog);
  }
  return catalog;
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

  async create(rawName, startEdition) {
    const name = normalizeCampaignName(rawName);
    if (name === null) return null;
    const save = createCampaignSave({
      id: crypto.randomUUID(),
      name,
      startEdition,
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

  async openBooster(id, boosterId) {
    const save = get().saves.find((s) => s.id === id);
    const sealed = save?.sealedBoosters.find((b) => b.id === boosterId);
    if (!save || !sealed) return null;
    const pools = await loadLimitedPools();
    const pool = pools[sealed.setCode];
    if (!pool) throw new RangeError(`Unknown edition: ${sealed.setCode}`);
    const now = new Date().toISOString();
    const opened = openSealedBooster(save, pool, boosterId, now);
    if (!opened) return null;
    const touched = [...new Set(opened.cards.map((c) => c.setCode.toUpperCase()))];
    const bonus = claimEditionBonuses(opened.save, catalogFor(pools), touched, now);
    await commitSave(save, recordMissionEvent(bonus.save, { type: "boosterOpened" }, localDay(new Date())));
    return {
      cards: opened.cards,
      godPack: opened.godPack,
      wildcard: opened.wildcard,
      completedEditions: bonus.claimed,
    };
  },

  async buyBoosters(id, purchase) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const editions = boosterEditions(await loadLimitedPools()).map((e) => e.code);
    const result = buyBoosters(save, purchase, editions, new Date().toISOString());
    if (!result.ok) return result;
    await commitSave(save, result.save);
    return { ok: true };
  },

  async buyDailyCard(id, index) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const pools = await loadLimitedPools();
    const now = new Date();
    const result = buyDailyOffer(save, localDay(now), index, catalogFor(pools), now.toISOString());
    if (!result.ok) return result;
    const changed = Object.keys(result.save.inventory).filter((k) => result.save.inventory[k] !== save.inventory[k]);
    const bonus = claimEditionBonuses(result.save, catalogFor(pools), changed.map(setOfKey), now.toISOString());
    await commitSave(save, recordMissionEvent(bonus.save, { type: "cardBought" }, localDay(now)));
    return { ok: true };
  },

  async spendWildcard(id, cardKey) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const pools = await loadLimitedPools();
    const now = new Date().toISOString();
    const result = spendWildcard(save, cardKey, catalogFor(pools), now);
    if (!result.ok) return result;
    const bonus = claimEditionBonuses(result.save, catalogFor(pools), [setOfKey(cardKey)], now);
    await commitSave(save, recordMissionEvent(bonus.save, { type: "cardBought" }, localDay(new Date())));
    return { ok: true };
  },

  async recycle(id, selection) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const pools = await loadLimitedPools();
    const now = new Date().toISOString();
    const result = recycle(save, selection, catalogFor(pools), now);
    if (!result.ok) return result;
    const bonus = claimEditionBonuses(result.save, catalogFor(pools), [setOfKey(result.received)], now);
    await commitSave(save, recordMissionEvent(bonus.save, { type: "recycled" }, localDay(new Date())));
    return { ok: true, received: result.received };
  },

  async createDeck(id, rawName, format) {
    const deck = createDeck(crypto.randomUUID(), rawName, format);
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

  async drawEnemy(id, format) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return null;
    const [pools, facts] = await Promise.all([loadLimitedPools(), loadEnemyFacts()]);
    if (!facts) return null;
    const drawn = drawEnemySeed(save);
    const enemy = drawEnemyDeck(drawn.seed, boosterEditions(pools).map((e) => e.code), pools, facts, format);
    await commitSave(save, { ...drawn.save, updatedAt: new Date().toISOString() });
    return enemy;
  },

  async startMatch(id, { deckId, difficulty, enemy }) {
    const save = get().saves.find((s) => s.id === id);
    const deck = save?.decks.find((d) => d.id === deckId);
    if (!save || !deck || save.activeMatch) return null;
    const catalog = catalogFor(await loadLimitedPools());
    if (deckIssues(deck, save.inventory, catalog).length > 0) return null;
    const now = new Date().toISOString();
    const matchId = crypto.randomUUID();
    const facts = await loadCardFacts();
    const deckColors = facts ? deckColorCount(deck, catalog, facts) : 0;
    const next = startQuickMatch(save, { id: matchId, startedAt: now, difficulty, deckId, deckName: deck.name, deckColors, enemy });
    await commitSave(save, { ...next, updatedAt: now });
    return buildCampaignLaunch({ saveId: id, matchId, difficulty, deck, enemy, catalog });
  },

  async startTraining(id, { deckId, difficulty, enemy }) {
    const save = get().saves.find((s) => s.id === id);
    const deck = save?.decks.find((d) => d.id === deckId);
    if (!save || !deck) return null;
    const catalog = catalogFor(await loadLimitedPools());
    if (deckIssues(deck, save.inventory, catalog).length > 0) return null;
    return { ...buildCampaignLaunch({ saveId: id, matchId: crypto.randomUUID(), difficulty, deck, enemy, catalog }), training: true };
  },

  async settleMatch(id, { matchId, result, abandoned, stats }) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return null;
    const now = new Date();
    const out = finishQuickMatch(save, {
      matchId, result, abandoned, stats, endedAt: now.toISOString(), day: localDay(now),
    });
    if (!out.record) return null;
    await commitSave(save, { ...out.save, updatedAt: now.toISOString() });
    return out.record;
  },

  async claimSpoil(id, matchId, cardKey) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const pools = await loadLimitedPools();
    const now = new Date().toISOString();
    const result = claimSpoil(save, matchId, cardKey, now);
    if (!result.ok) return result;
    const bonus = claimEditionBonuses(result.save, catalogFor(pools), [setOfKey(result.key)], now);
    await commitSave(save, bonus.save);
    return { ok: true, completedEditions: bonus.claimed };
  },

  async enterTournament(id, { tier, deckId }) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const deck = save.decks.find((d) => d.id === deckId);
    const pools = await loadLimitedPools();
    const catalog = catalogFor(pools);
    const now = new Date();
    const weekly = TOURNAMENTS[tier].period === "week";
    if (!deck || deckIssues(deck, save.inventory, catalog).length > 0 || (weekly && deck.format !== weeklyFormat(weekIndex(now)))) {
      return { ok: false, reason: "bad-deck" };
    }
    const editions = boosterEditions(pools).map((e) => e.code);
    if (editions.length === 0) return { ok: false, reason: "no-editions" };
    // The prize edition is fixed at sign-up by the save and the tournament number.
    const prizeEdition = pickOne(hashSeed(`${save.id}:tournament:${save.counters.tournaments}:prize`), editions).value;
    const result = enterTournament(save, {
      tier, deckId, deckName: deck.name, deckFormat: deck.format, now: now.toISOString(), day: localDay(now), weekStart: weekStart(now), prizeEdition,
    });
    if (!result.ok) return result;
    await commitSave(save, result.save);
    return { ok: true };
  },

  async startTournamentRound(id) {
    const save = get().saves.find((s) => s.id === id);
    const tournament = save?.tournament;
    const round = tournament ? pendingRoundIndex(tournament) : null;
    const deck = save?.decks.find((d) => d.id === tournament?.deckId);
    if (!save || !tournament || round === null || !deck || save.activeMatch) return null;
    const [pools, facts] = await Promise.all([loadLimitedPools(), loadEnemyFacts()]);
    if (!facts) return null;
    const catalog = catalogFor(pools);
    if (deckIssues(deck, save.inventory, catalog).length > 0) return null;
    // The rival's deck depends only on (save, tournament, round), so a retry meets the same one.
    const enemy = drawEnemyDeck(hashSeed(`${save.id}:tournament:${tournament.number}:round:${round}`), boosterEditions(pools).map((e) => e.code), pools, facts, tournament.format);
    if (!enemy) return null;
    const now = new Date().toISOString();
    const matchId = crypto.randomUUID();
    const next = startTournamentMatch(save, { id: matchId, startedAt: now, enemy });
    if (!next) return null;
    await commitSave(save, { ...next, updatedAt: now });
    return { ...buildCampaignLaunch({ saveId: id, matchId, difficulty: TOURNAMENTS[tournament.tier].difficulty, deck, enemy, catalog }), tournament: true };
  },

  async closeTournament(id) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return;
    const now = new Date().toISOString();
    const next = closeTournament(save, now);
    if (next !== save) await commitSave(save, next);
  },

  async refreshMissions(id) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return;
    const next = refreshMissions(save, localDay(new Date()));
    if (next !== save) await commitSave(save, { ...next, updatedAt: new Date().toISOString() });
  },

  async claimMission(id, period, index) {
    const save = get().saves.find((s) => s.id === id);
    if (!save) return { ok: false, reason: "unknown-campaign" };
    const editions = boosterEditions(await loadLimitedPools()).map((e) => e.code);
    const now = new Date();
    const result = claimMission(save, { period, index, day: localDay(now), editions });
    if (!result.ok) return result;
    await commitSave(save, { ...result.save, updatedAt: now.toISOString() });
    return { ok: true };
  },

  async expireStaleMatch(id) {
    const save = get().saves.find((s) => s.id === id);
    if (!save?.activeMatch) return;
    const now = new Date();
    const next = expireStaleMatch(save, now.toISOString(), localDay(now));
    if (next !== save) await commitSave(save, { ...next, updatedAt: now.toISOString() });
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
