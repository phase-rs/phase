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

let cached: DeckMap | null = null;
let fetchPromise: Promise<DeckMap | null> | null = null;
let lastLoadFailed = false;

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

export function loadPreconDeckMap(): Promise<DeckMap | null> {
  if (!fetchPromise) {
    const pending = (async () => {
      const response = await fetch(__DECKS_URL__);
      if (!response.ok) return null;
      const data: unknown = await response.json();
      if (!isDeckMap(data)) return null;
      cached = withDuelDeckProducts(data, await loadSetList());
      return cached;
    })()
      .catch(() => null);
    fetchPromise = pending;
    void pending.then((data) => {
      if (!data) {
        lastLoadFailed = true;
        if (fetchPromise === pending) fetchPromise = null;
      } else if (lastLoadFailed) {
        // The deck grid and the AI deck catalog were built from the failed load without the
        // published decks; have both read them again.
        lastLoadFailed = false;
        window.dispatchEvent(new Event(DECKS_CHANGED_EVENT));
      }
    });
  }
  return fetchPromise;
}

export type UseDecksStatus = "loading" | "success" | "error";

export interface UseDecksResult {
  /** Catalog entries keyed by MTGJSON filename stem; `null` until the first fetch settles. */
  decks: DeckMap | null;
  status: UseDecksStatus;
}

/**
 * Returns the preconstructed deck catalog keyed by deck id (MTGJSON filename
 * stem, e.g. `RedDeckB_10E`). Includes every deck above MIN_DECK_CARDS — each
 * entry carries a `coveragePct`, so consumers (e.g. the precon picker) can
 * apply their own coverage-floor filter rather than dropping decks at build
 * time.
 *
 * Loads when `active` turns true, so a picker that stays mounted while closed
 * tries again after a failed load each time it is opened.
 */
export function useDecks(active: boolean): UseDecksResult {
  const [loaded, setLoaded] = useState<DeckMap | null>(null);
  const [status, setStatus] = useState<UseDecksStatus>("loading");
  const decks = loaded ?? cached;

  useEffect(() => {
    if (!active || decks) return;
    let current = true;
    setStatus("loading");
    void loadPreconDeckMap().then((d) => {
      if (!current) return;
      setLoaded(d);
      setStatus(d ? "success" : "error");
    });
    return () => {
      current = false;
    };
  }, [active, decks]);

  return { decks, status: decks ? "success" : status };
}
