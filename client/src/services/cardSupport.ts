import { evaluateDeckCompatibility, type UnsupportedCard } from "./deckCompatibility";

/** The engine's support verdict for one card name. */
export type CardSupport =
  | { status: "supported" }
  | { status: "unsupported"; card: UnsupportedCard }
  /** The engine's card database has no card by this name. */
  | { status: "unknown" };

interface PendingLookup {
  resolve(support: CardSupport): void;
  reject(error: unknown): void;
}

const lookups = new Map<string, Promise<CardSupport>>();
let pending = new Map<string, PendingLookup>();

async function flush(): Promise<void> {
  const batch = pending;
  pending = new Map();
  try {
    const result = await evaluateDeckCompatibility({
      main: [...batch.keys()].map((name) => ({ name, count: 1 })),
      sideboard: [],
    });
    const unsupported = new Map<string, UnsupportedCard>();
    for (const card of result.coverage?.unsupported_cards ?? []) {
      // `entry_names` are the requested spellings the engine resolved to this card.
      for (const name of card.entry_names ?? [card.name]) unsupported.set(name, card);
    }
    const unknown = new Set(result.unknown_cards);
    for (const [name, lookup] of batch) {
      const card = unsupported.get(name);
      if (card) lookup.resolve({ status: "unsupported", card });
      else lookup.resolve({ status: unknown.has(name) ? "unknown" : "supported" });
    }
  } catch (error) {
    for (const [name, lookup] of batch) {
      lookups.delete(name);
      lookup.reject(error);
    }
  }
}

/**
 * Asks the engine's deck-coverage authority — the one behind the constructed
 * deck builder's unsupported flags — about a single card. Names requested in
 * the same tick (a whole pack mounting) share one engine call, and each answer
 * is cached for the session. A failed call is not cached.
 */
export function lookupCardSupport(name: string): Promise<CardSupport> {
  const cached = lookups.get(name);
  if (cached) return cached;
  const lookup = new Promise<CardSupport>((resolve, reject) => {
    if (pending.size === 0) queueMicrotask(() => void flush());
    pending.set(name, { resolve, reject });
  });
  lookups.set(name, lookup);
  return lookup;
}
