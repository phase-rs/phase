import { useEffect, useState } from "react";

import type { GameFormat } from "../adapter/types";
import { DECKS_CHANGED_EVENT } from "../constants/storage";
import { isDuelDeck, withDuelDeckProducts } from "../services/duelDecks";
import { loadSetList } from "./useSetList";

export interface DeckCardEntry {
  name: string;
  count: number;
}

export interface DeckEntry {
  code: string;
  name: string;
  type: string;
  /** "Elves vs. Goblins", for a half of a two-deck product. Derived on load, not in the file. */
  product?: string;
  releaseDate?: string;
  /** Share of mainboard+commander copies (counting duplicates) the engine
   *  can play right now, rounded to the nearest percent. 100 = fully
   *  playable; lower values mean some cards will silently no-op. */
  coveragePct: number;
  /** Unique card names the engine can't play yet. Empty/omitted at 100%. */
  unsupported?: string[];
  mainBoard: DeckCardEntry[];
  sideBoard?: DeckCardEntry[];
  commander?: DeckCardEntry[];
}

export type DeckMap = Record<string, DeckEntry>;

/**
 * The format a precon's product line is offered under, or `undefined` for a line
 * the client does not offer. Duel Decks were never built for a sanctioned format:
 * they span many sets, and a withdrawn card leaves one a card short of sixty.
 * Freeform is the format with no card pool, ban list or deck minimum. Whether a
 * listed deck is legal there stays the engine's answer.
 */
export function preconFormat(deck: DeckEntry): GameFormat | undefined {
  if (deck.type === "Commander Deck") return "Commander";
  return isDuelDeck(deck) ? "Freeform" : undefined;
}

/** The published decks as downloaded, kept so that only the set list is requested again. */
let published: DeckMap | null = null;
/** The complete catalog. Stays `null` while the set list, and so every Duel Deck, is missing. */
let cached: DeckMap | null = null;
let fetchPromise: Promise<DeckMap | null> | null = null;
/** What the last load to settle had to offer; `null` before the first one. Only ever grows. */
let lastOffered: PreconCatalogNeed | "nothing" | null = null;

function isDeckMap(value: unknown): value is DeckMap {
  if (!value || typeof value !== "object" || Array.isArray(value) || !Object.keys(value).length) {
    return false;
  }

  const isCardList = (cards: unknown) => Array.isArray(cards) && cards.every((card) => {
    if (!card || typeof card !== "object" || Array.isArray(card)) return false;
    const entry = card as Partial<DeckCardEntry>;
    return typeof entry.name === "string" && typeof entry.count === "number";
  });

  return Object.values(value).every((value) => {
    if (!value || typeof value !== "object" || Array.isArray(value)) return false;
    const deck = value as Partial<DeckEntry>;
    return typeof deck.code === "string"
      && typeof deck.name === "string"
      && typeof deck.type === "string"
      && typeof deck.coveragePct === "number"
      && (deck.releaseDate === undefined || typeof deck.releaseDate === "string")
      && isCardList(deck.mainBoard)
      && (deck.sideBoard === undefined
        || isCardList(deck.sideBoard))
      && (deck.commander === undefined
        || isCardList(deck.commander));
  });
}

/**
 * What a caller can use when the set list could not be loaded, which leaves the Duel Decks
 * without their titles: `"available"` takes the other decks, `"complete"` takes only the
 * whole catalog.
 */
export type PreconCatalogNeed = "available" | "complete";

/** The published decks, or `null` if what `need` asks for could not be loaded; the next call tries again. */
export function loadPreconDeckMap(need: PreconCatalogNeed = "available"): Promise<DeckMap | null> {
  if (!fetchPromise) {
    const pending = (async () => {
      if (!published) {
        const response = await fetch(__DECKS_URL__);
        if (!response.ok) return null;
        const data: unknown = await response.json();
        if (!isDeckMap(data)) return null;
        published = data;
      }
      const sets = await loadSetList();
      const decks = withDuelDeckProducts(published, sets);
      if (sets) cached = decks;
      return decks;
    })()
      .catch(() => null);
    fetchPromise = pending;
    void pending.then(() => {
      if (!cached && fetchPromise === pending) fetchPromise = null;
      const offered = cached ? "complete" : published ? "available" : "nothing";
      const grew = lastOffered !== null && lastOffered !== offered;
      lastOffered = offered;
      // The deck grid and the AI deck catalog were built without the decks this load
      // added; have both read them again.
      if (grew) window.dispatchEvent(new Event(DECKS_CHANGED_EVENT));
    });
  }
  return need === "complete" ? fetchPromise.then(() => cached) : fetchPromise;
}

export type UseDecksStatus = "loading" | "success" | "error";

export interface UseDecksResult {
  /** Catalog entries keyed by MTGJSON filename stem; `null` until the first fetch settles. */
  decks: DeckMap | null;
  status: UseDecksStatus;
}

/**
 * Returns the preconstructed deck catalog keyed by deck id (MTGJSON filename
 * stem, e.g. `RedDeckB_10E`). Includes every deck above MIN_DECK_CARDS, except
 * Duel Decks still waiting for their titles (see `PreconCatalogNeed`) — each
 * entry carries a `coveragePct`, so consumers (e.g. the precon picker) can
 * apply their own coverage-floor filter rather than dropping decks at build
 * time.
 *
 * Loads when `active` turns true, so a picker that stays mounted while closed
 * tries again after an incomplete load each time it is opened. Decks already
 * loaded stay listed meanwhile.
 */
export function useDecks(active: boolean, need: PreconCatalogNeed = "available"): UseDecksResult {
  const [loaded, setLoaded] = useState<DeckMap | null>(null);
  const [status, setStatus] = useState<UseDecksStatus>("loading");
  const complete = cached !== null;
  const decks = cached ?? loaded;

  useEffect(() => {
    if (!active || complete) return;
    let current = true;
    setStatus("loading");
    void loadPreconDeckMap(need).then((d) => {
      if (!current) return;
      if (d) setLoaded(d);
      setStatus(d ? "success" : "error");
    });
    return () => {
      current = false;
    };
  }, [active, complete, need]);

  return { decks, status: decks ? "success" : status };
}
