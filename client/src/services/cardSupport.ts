import * as wasmAdapter from "../adapter/wasm-adapter";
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

type SupportListener = (support: CardSupport) => void;
type RecoveryListener = () => void;

const lookups = new Map<string, Promise<CardSupport>>();
const resolved = new Map<string, CardSupport>();
const listeners = new Map<string, Set<SupportListener>>();
const recoveryListeners = new Set<RecoveryListener>();
let unsubscribeCardDbReady: (() => void) | null = null;
let pending = new Map<string, PendingLookup>();
let batchScheduled = false;
let cacheGeneration = 0;

function notifySupport(name: string, support: CardSupport): void {
  const subs = listeners.get(name);
  if (!subs) return;
  for (const listener of [...subs]) listener(support);
}

function notifyRecovery(): void {
  if (recoveryListeners.size === 0) return;
  for (const listener of [...recoveryListeners]) listener();
}

function attachCardDbRecovery(): void {
  if (unsubscribeCardDbReady !== null) return;
  if (
    "subscribeSharedCardDbReady" in wasmAdapter
    && typeof wasmAdapter.subscribeSharedCardDbReady === "function"
  ) {
    unsubscribeCardDbReady = wasmAdapter.subscribeSharedCardDbReady(notifyRecovery);
    return;
  }
  const adapter = "getSharedAdapter" in wasmAdapter
    && typeof wasmAdapter.getSharedAdapter === "function"
    ? wasmAdapter.getSharedAdapter()
    : null;
  if (typeof adapter?.subscribeCardDbReady === "function") {
    unsubscribeCardDbReady = adapter.subscribeCardDbReady(notifyRecovery);
  }
}

function detachCardDbRecovery(): void {
  if (unsubscribeCardDbReady === null) return;
  unsubscribeCardDbReady();
  unsubscribeCardDbReady = null;
}

async function flush(): Promise<void> {
  batchScheduled = false;
  const batch = pending;
  pending = new Map();
  if (batch.size === 0) return;
  const generation = cacheGeneration;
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
    const stale = generation !== cacheGeneration;
    for (const [name, lookup] of batch) {
      const card = unsupported.get(name);
      const support: CardSupport = card
        ? { status: "unsupported", card }
        : { status: unknown.has(name) ? "unknown" : "supported" };
      if (!stale) resolved.set(name, support);
      lookup.resolve(support);
      if (!stale) notifySupport(name, support);
    }
    if (!stale) notifyRecovery();
  } catch (error) {
    const stale = generation !== cacheGeneration;
    for (const [name, lookup] of batch) {
      if (!stale) lookups.delete(name);
      lookup.reject(error);
    }
  }
}

/** Synchronous read of an already-resolved verdict, if cached. */
export function getCachedCardSupport(name: string): CardSupport | null {
  return resolved.get(name) ?? null;
}

/** Subscribe to resolved verdicts for a card name, including retries started by another mount. */
export function subscribeCardSupport(name: string, listener: SupportListener): () => void {
  let subs = listeners.get(name);
  if (!subs) {
    subs = new Set();
    listeners.set(name, subs);
  }
  subs.add(listener);
  return () => {
    const current = listeners.get(name);
    if (!current) return;
    current.delete(listener);
    if (current.size === 0) listeners.delete(name);
  };
}

/**
 * Subscribe to any later successful support batch or shared card-database load
 * so failed mounted lookups can retry.
 */
export function subscribeCardSupportRecovery(listener: RecoveryListener): () => void {
  recoveryListeners.add(listener);
  attachCardDbRecovery();
  return () => {
    recoveryListeners.delete(listener);
    if (recoveryListeners.size === 0) detachCardDbRecovery();
  };
}

/** Clears cached verdicts and listeners (for test isolation). */
export function resetCardSupportCache(): void {
  cacheGeneration += 1;
  lookups.clear();
  resolved.clear();
  listeners.clear();
  recoveryListeners.clear();
  detachCardDbRecovery();
  pending.clear();
  batchScheduled = false;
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
    if (!batchScheduled) {
      batchScheduled = true;
      queueMicrotask(() => void flush());
    }
    pending.set(name, { resolve, reject });
  });
  lookups.set(name, lookup);
  return lookup;
}
