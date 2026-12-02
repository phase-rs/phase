import type { CardFinish, DeckPrinting, DeckSection } from "../adapter/types";
import { getSharedAdapter } from "../adapter/wasm-adapter";
import {
  usePreferencesStore,
  type ArtChainEntry,
  type CardArtOverride,
} from "../stores/preferencesStore";
import { ACTIVE_DECK_KEY, getDeckMeta, loadSavedDeck, loadSavedDeckBracket, loadSavedDeckComboDeclaration } from "../constants/storage";
import { UNDECLARED_COMBO } from "../types/bracketEstimate";
import { sleeveRef, type ProfileSleeve, type SleeveRef } from "./sleeves";
import { hasAutomaticBasicLandArt, selectSubmissionPrinting } from "./artSelection";
import { expandParsedDeck, type DeckSourcePrinting, type ExpandedDeck, type FinishIntent, type ParsedDeck } from "./deckParser";
import { getCardPrintings, getCanonicalFinishPrinting, type FinishPrintingEntry, type PrintingEntry } from "./scryfall";

export type SubmissionArtSnapshot = Readonly<{
  artChain: ArtChainEntry[];
  artOverrides: Record<string, CardArtOverride>;
}>;

type CardSection = Exclude<DeckSection, "unknown">;
export type SubmissionDeck = {
  main_deck: string[];
  sideboard: string[];
  sticker_sheets?: string[];
  printings?: DeckPrinting[];
  sleeve?: SleeveRef;
} & Partial<Record<Exclude<CardSection, "main_deck" | "sideboard">, string[]>>;
export type SubmittedDeck<T> = T & { printings?: DeckPrinting[]; sleeve?: SleeveRef };

function captureSleeve(selection: ProfileSleeve, secondaryCustom?: string): {
  presentation: Pick<SubmissionDeck, "sleeve">;
  localSleeve?: string[];
} {
  const sleeve = sleeveRef(selection);
  if (!sleeve) return { presentation: {} };
  const localSleeve = [selection?.custom, selection?.custom ? secondaryCustom : undefined]
    .filter((hash): hash is string => hash !== undefined);
  return {
    presentation: { sleeve },
    ...(localSleeve.length > 0 && { localSleeve: [...new Set(localSleeve)] }),
  };
}

export function captureSeatSleeve(savedDeckName: string | null = null): ReturnType<typeof captureSleeve> {
  const choice = savedDeckName ? getDeckMeta(savedDeckName)?.sleeve?.choice : undefined;
  const profile = usePreferencesStore.getState().defaultSleeve;
  return captureSleeve(choice && choice !== "profileDefault" ? choice : profile, profile?.custom);
}

/** AI seats inherit only the saved deck's explicit choice. */
export function captureAiDeckSleeve(savedDeckName: string): ReturnType<typeof captureSleeve> {
  const choice = getDeckMeta(savedDeckName)?.sleeve?.choice;
  return captureSleeve(choice && choice !== "profileDefault" ? choice : null);
}

export function captureSubmissionSleeve(savedDeckName: string | null = null): Pick<SubmissionDeck, "sleeve"> {
  return captureSeatSleeve(savedDeckName).presentation;
}

export function captureActiveDeckSleeve(): Pick<SubmissionDeck, "sleeve"> {
  return captureSubmissionSleeve(localStorage.getItem(ACTIVE_DECK_KEY));
}

/** A saved list and its seat metadata, read synchronously at launch. */
export function captureLaunchDeck(name: string | null, sleeveDeckName = name) {
  return {
    name,
    parsedDeck: name ? loadSavedDeck(name) : null,
    bracket: name ? loadSavedDeckBracket(name) : null,
    combo: name ? loadSavedDeckComboDeclaration(name) : UNDECLARED_COMBO,
    ...captureSeatSleeve(sleeveDeckName),
  };
}

export type LaunchDeckSnapshot = ReturnType<typeof captureLaunchDeck>;

const CARD_SECTIONS = [
  "main_deck", "sideboard", "commander", "companion", "attraction_deck",
  "planar_deck", "scheme_deck", "contraption_deck", "signature_spell",
] as const satisfies readonly CardSection[];
const PREPARATION_MS = 5000;

type EntryContext = {
  section: CardSection;
  name: string;
  count: number;
  source?: DeckSourcePrinting;
  finishIntent?: FinishIntent;
};

type PrintingPolicy = "resolve-finishes" | "art-only";
type FinishInput = Pick<PrintingEntry, "games" | "finishes" | "promo_types"> & { intent?: FinishIntent };

function decodeFinishes(value: unknown, count: number): CardFinish[] | undefined {
  if (!Array.isArray(value) || value.length !== count) return undefined;
  const finishes: CardFinish[] = [];
  for (let index = 0; index < count; index++) {
    if (!Object.prototype.hasOwnProperty.call(value, index)) return undefined;
    const finish: unknown = value[index];
    if (finish === "nonfoil" || finish === "etched") {
      finishes.push(finish);
    } else if (finish && typeof finish === "object" && Reflect.ownKeys(finish).length === 1
      && Object.prototype.hasOwnProperty.call(finish, "foil") && "foil" in finish
      && (finish.foil === "standard" || finish.foil === "surge")) {
      finishes.push({ foil: finish.foil });
    } else {
      return undefined;
    }
  }
  return finishes;
}

type CanonicalDeckPrinting = DeckPrinting & {
  printing: Omit<DeckPrinting["printing"], "finish"> & { finish?: CardFinish };
};

function appendPrinting(rows: CanonicalDeckPrinting[], context: EntryContext, match: FinishPrintingEntry, finish?: CardFinish) {
  const last = rows.at(-1);
  const count = Math.ceil(context.count);
  const lastFinish = last?.printing.finish;
  const sameFinish = lastFinish === finish
    || (typeof lastFinish === "object" && typeof finish === "object" && lastFinish.foil === finish.foil);
  if (last && last.section === context.section && last.name === context.name
      && last.printing.set_code === match.set && last.printing.collector_number === match.collector_number
      && sameFinish) {
    last.count += count;
  } else {
    rows.push({
      section: context.section, name: context.name, count,
      printing: { set_code: match.set, collector_number: match.collector_number, ...(finish ? { finish } : {}) },
    });
  }
}

/** Bind once at fresh submission; pass this owned snapshot to every seat in a batch. */
export function captureSubmissionArtPreferences(): SubmissionArtSnapshot {
  const { artChain, artOverrides } = usePreferencesStore.getState();
  return {
    artChain: artChain.map((entry) => ({ ...entry })),
    artOverrides: Object.fromEntries(
      Object.entries(artOverrides).map(([id, override]) => [id, { ...override }]),
    ),
  };
}

function copySections<T extends SubmissionDeck>(deck: T): T {
  const copy = { ...deck };
  for (const section of [...CARD_SECTIONS, "sticker_sheets"] as const) {
    const names = deck[section];
    if (names !== undefined) copy[section] = [...names];
  }
  return copy;
}

function listContexts(deck: SubmissionDeck): EntryContext[] {
  return CARD_SECTIONS.flatMap((section) =>
    (deck[section] ?? []).map((name) => ({ section, name, count: 1 })),
  );
}

/**
 * Preserve parser name projection, but own every section and entry source before
 * awaiting metadata. String-only sections deliberately have no imported source.
 * Each parsed entry supplies its own count and optional printing to submission.
 */
export function submitParsedDeck(
  deck: ParsedDeck,
  snapshot: SubmissionArtSnapshot = captureSubmissionArtPreferences(),
  presentation: Pick<SubmissionDeck, "sleeve"> = {},
): Promise<SubmittedDeck<ExpandedDeck>> {
  const expanded = copySections({ ...expandParsedDeck(deck), ...presentation });
  const contexts: EntryContext[] = [];
  for (const [section, entries] of [["main_deck", deck.main], ["sideboard", deck.sideboard]] as const) {
    for (const entry of entries) {
      contexts.push({
        section, name: entry.name, count: entry.count,
        source: entry.sourcePrinting ? { ...entry.sourcePrinting } : undefined,
        finishIntent: entry.finishIntent,
      });
    }
  }
  contexts.push(...listContexts(expanded).filter(({ section }) => section !== "main_deck" && section !== "sideboard"));
  return annotate(expanded, contexts, snapshot, "resolve-finishes");
}

/**
 * Decorate a fresh draft name list with art without modifying its payload or extras.
 * Existing sidecars (including []) are authoritative and pass through untouched.
 */
export function submitDeckList<T extends SubmissionDeck>(
  deck: T,
  snapshot?: SubmissionArtSnapshot,
): Promise<SubmittedDeck<T>> {
  if (deck.printings !== undefined) return Promise.resolve(deck);
  const captured = snapshot ?? captureSubmissionArtPreferences();
  const copy = copySections(deck);
  return annotate(copy, listContexts(copy), captured, "art-only");
}

/** Optional art has one deadline, including the engine's complete bounds check. */
async function annotate<T extends SubmissionDeck>(
  deck: T,
  contexts: EntryContext[],
  snapshot: SubmissionArtSnapshot,
  printingPolicy: PrintingPolicy,
): Promise<SubmittedDeck<T>> {
  if (printingPolicy === "art-only" && snapshot.artChain.length === 0
      && Object.keys(snapshot.artOverrides).length === 0
      && !contexts.some(({ source }) => source !== undefined)) return deck;

  const deadline = Date.now() + PREPARATION_MS;
  let timer: number | undefined;
  const expired = () => Date.now() >= deadline;
  let validatedBase: SubmittedDeck<T> = deck;
  const timeout = new Promise<SubmittedDeck<T>>((resolve) => {
    timer = window.setTimeout(() => resolve(validatedBase), PREPARATION_MS);
  });
  async function prepare(): Promise<SubmittedDeck<T>> {
    const adapter = getSharedAdapter();
    const catalogs = new Map<string, Promise<PrintingEntry[]>>();
    const identities = new Map<string, Promise<{ oracleId: string; printings: PrintingEntry[] } | null>>();
    for (const { name, count } of contexts) {
      if (count <= 0 || identities.has(name)) continue;
      identities.set(name, (async () => {
        try {
          const face = await adapter.getCardFaceData(name);
          if (expired() || !face || typeof face !== "object"
              || !("scryfall_oracle_id" in face)
              || typeof face.scryfall_oracle_id !== "string" || !face.scryfall_oracle_id) return null;
          const oracleId = face.scryfall_oracle_id;
          let catalog = catalogs.get(oracleId);
          if (!catalog) {
            catalog = getCardPrintings(oracleId);
            catalogs.set(oracleId, catalog);
          }
          return { oracleId, printings: await catalog };
        } catch {
          return null;
        }
      })());
    }
    await Promise.all(identities.values());
    if (expired()) return deck;
    const rows: CanonicalDeckPrinting[] = [];
    const selected: { context: EntryContext; oracleId: string; printings: PrintingEntry[]; art: PrintingEntry | null }[] = [];
    for (const context of contexts) {
      const identity = await identities.get(context.name);
      if (!identity || !(context.count > 0)) continue;
      const art = selectSubmissionPrinting(
        identity.oracleId, identity.printings, snapshot.artChain, snapshot.artOverrides, context.source,
      );
      selected.push({ context, ...identity, art });
      if (art) appendPrinting(rows, context, art);
    }
    if (expired()) return deck;
    // The engine alone owns row and UTF-8 byte bounds. Never truncate a rejection.
    if (rows.length > 0) {
      await adapter.checkDeckPrintingsBounds(rows);
      if (expired()) return deck;
      validatedBase = { ...deck, printings: rows };
    }
    if (printingPolicy === "art-only") return validatedBase;

    // Preserve validated art on timeout. Concurrent lookups share one catalog request.
    const matches = await Promise.all(selected.map(async ({ context, oracleId, printings, art }) => {
      const { section } = context;
      const canResolveFinish = section === "main_deck" || section === "sideboard" || section === "commander";
      // A vacant library copy gets rotating art, including after sideboarding.
      const canUseCanonical = canResolveFinish && (section === "commander" || !hasAutomaticBasicLandArt(oracleId));
      const match = art ?? (canUseCanonical
        ? await getCanonicalFinishPrinting(oracleId, printings)
        : undefined);
      return { context, art, match, canResolveFinish };
    }));
    if (expired()) return validatedBase;
    const inputs: FinishInput[] = [];
    const finishRows: { context: EntryContext; match: FinishPrintingEntry; art: PrintingEntry | null; finishIndex?: number }[] = [];
    for (const { context, art, match, canResolveFinish } of matches) {
      if (!match) continue;
      const intent = context.finishIntent;
      const finishIndex = canResolveFinish && (intent !== undefined || match.finishes !== undefined)
        ? inputs.push({
          intent, games: match.games, finishes: match.finishes, promo_types: match.promo_types,
        }) - 1 : undefined;
      finishRows.push({ context, match, art, finishIndex });
    }
    if (inputs.length === 0) return validatedBase;
    const reply = await adapter.resolveDeckPrintingFinishes(inputs);
    if (expired()) return validatedBase;
    const finishes = decodeFinishes(reply, inputs.length);
    if (!finishes || finishes.every((finish) => finish === "nonfoil")) return validatedBase;
    const candidate: CanonicalDeckPrinting[] = [];
    for (const { context, match, art, finishIndex } of finishRows) {
      const finish = finishIndex === undefined ? undefined : finishes[finishIndex];
      if (art || (finish && finish !== "nonfoil")) {
        appendPrinting(candidate, context, match, finish === "nonfoil" ? undefined : finish);
      }
    }
    await adapter.checkDeckPrintingsBounds(candidate);
    return expired() ? validatedBase : { ...deck, printings: candidate };
  }

  try {
    // Late work owns only private rows, never a returned submission's arrays.
    return await Promise.race([prepare().catch(() => validatedBase), timeout]);
  } finally {
    clearTimeout(timer);
  }
}
