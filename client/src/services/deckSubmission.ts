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
import { commanderDeckEntry, expandParsedDeck, type DeckSourcePrinting, type ExpandedDeck, type FinishIntent, type ParsedDeck } from "./deckParser";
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
  for (const [section, entries] of [
    ["main_deck", deck.main],
    ["sideboard", deck.sideboard],
    ["commander", (deck.commander ?? []).map(commanderDeckEntry)],
  ] as const) {
    for (const entry of entries) {
      contexts.push({
        section, name: entry.name, count: entry.count,
        source: entry.sourcePrinting ? { ...entry.sourcePrinting } : undefined,
        finishIntent: entry.finishIntent,
      });
    }
  }
  contexts.push(...listContexts(expanded).filter(({ section }) =>
    section !== "main_deck" && section !== "sideboard" && section !== "commander",
  ));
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

type FaceIdentity = { name: string; roundTripName: string };
type PrintingChoice = {
  context: EntryContext;
  face?: FaceIdentity;
  art?: PrintingEntry | null;
  canonical?: FinishPrintingEntry;
  finish?: CardFinish;
};

function commanderStreams(choices: readonly PrintingChoice[]): Map<string, number[]> {
  const streams = new Map<string, number[]>();
  const spellingOrder = new Map<string, number>();
  let firstUnresolved = choices.length;
  for (const [index, { context, face }] of choices.entries()) {
    if (context.section !== "commander") continue;
    if (!spellingOrder.has(context.name)) spellingOrder.set(context.name, index);
    if (!face) {
      firstUnresolved = Math.min(firstUnresolved, index);
      continue;
    }
    const key = face.name.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
    const stream = streams.get(key);
    if (stream) stream.push(index);
    else streams.set(key, [index]);
  }
  for (const [key, stream] of streams) {
    const first = choices[stream[0]].face!;
    const reorders = stream.some((index, at) => at > 0
      && spellingOrder.get(choices[index].context.name)! < spellingOrder.get(choices[stream[at - 1]].context.name)!);
    if (stream.at(-1)! > firstUnresolved || reorders
        || stream.some((index) => choices[index].face?.roundTripName !== first.roundTripName)) {
      streams.delete(key);
    }
  }
  return streams;
}

function printingRows(choices: readonly PrintingChoice[]): CanonicalDeckPrinting[] {
  const allowed = new Set<number>();
  for (const stream of commanderStreams(choices).values()) {
    // A canonical nonfoil copy belongs only in the prefix needed to carry
    // an art selection or a resolved finish.
    let end = 0;
    for (const [position, index] of stream.entries()) {
      const { face, art, canonical, finish } = choices[index];
      const match = art ?? (finish ? canonical : undefined);
      if (!match || !face) break;
      // Match deck_loading::is_admissible_printing_row before advancing the
      // cursor. The section and count are already fixed by the submission.
      if ([face.roundTripName, match.set, match.collector_number]
        .some((part) => !part || /\p{Cc}/u.test(part))) break;
      if (art || finish !== "nonfoil") end = position + 1;
    }
    for (const index of stream.slice(0, end)) allowed.add(index);
  }

  const rows: CanonicalDeckPrinting[] = [];
  for (const [index, { context, face, art, canonical, finish }] of choices.entries()) {
    const match = art ?? canonical;
    if (!match) continue;
    if (context.section === "commander") {
      if (!allowed.has(index) || !face) continue;
      appendPrinting(rows, { ...context, name: face.roundTripName }, match, finish === "nonfoil" ? undefined : finish);
    } else if (art || (finish && finish !== "nonfoil")) {
      appendPrinting(rows, context, match, finish === "nonfoil" ? undefined : finish);
    }
  }
  return rows;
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
    const identities = new Map<string, Promise<unknown>>();
    const choices: PrintingChoice[] = contexts.map((context) => ({ context }));
    const ordinaryChoices = choices.filter(({ context }) => context.section !== "commander");
    const commanderChoices = choices.filter(({ context }) => context.section === "commander");
    const canonicalLookups = new Map<PrintingChoice, () => Promise<FinishPrintingEntry | undefined>>();
    const canResolveFinish = ({ section }: EntryContext) =>
      section === "main_deck" || section === "sideboard" || section === "commander";

    let ordinaryRows: DeckPrinting[] = [];
    let nextCombined = 0;
    let publishedCombined = 0;
    function publishValidated(rows: DeckPrinting[]) {
      // A face lookup can complete while bounds validation is in flight.
      // Discard any stream the new evidence invalidates. This subset still
      // fits the bounds of the validated rows.
      const names = new Set(Array.from(commanderStreams(commanderChoices).values(), (stream) =>
        commanderChoices[stream[0]].face!.roundTripName,
      ));
      const verified = rows.filter(({ section, name }) => section !== "commander" || names.has(name));
      validatedBase = verified.length ? { ...deck, printings: verified } : deck;
    }
    async function publishCombined(
      ordinary: DeckPrinting[],
      commanders = printingRows(commanderChoices),
      ordinaryCheck?: Promise<void>,
    ) {
      if (expired()) return;
      if (!commanders.length) return;
      const auxiliary = ordinary.findIndex(({ section }) => section !== "main_deck" && section !== "sideboard");
      const split = auxiliary === -1 ? ordinary.length : auxiliary;
      const rows = [...ordinary.slice(0, split), ...commanders, ...ordinary.slice(split)];
      if (JSON.stringify(rows) === JSON.stringify(validatedBase.printings)) return;
      const revision = ++nextCombined;
      await adapter.checkDeckPrintingsBounds(rows);
      await ordinaryCheck;
      if (!expired() && ordinary === ordinaryRows && revision > publishedCombined) {
        publishedCombined = revision;
        publishValidated(rows);
      }
    }

    const combinedWork: Promise<void>[] = [];
    async function publishOrdinary() {
      if (expired()) return;
      const rows = printingRows(ordinaryChoices);
      if (JSON.stringify(rows) === JSON.stringify(ordinaryRows)) return;
      const commanders = printingRows(commanderChoices);
      const check = adapter.checkDeckPrintingsBounds(rows).then(() => {
        if (expired()) return;
        ordinaryRows = rows;
        validatedBase = { ...deck, printings: rows };
      });
      // The ordinary snapshot has its own check and deadline. The combined
      // sidecar also needs validation because the row limit applies to the whole list.
      combinedWork.push(publishCombined(rows, commanders, check).catch(() => {}));
      await check;
      if (!expired()) {
        const currentCommanders = printingRows(commanderChoices);
        if (JSON.stringify(currentCommanders) !== JSON.stringify(commanders)) {
          combinedWork.push(publishCombined(rows, currentCommanders).catch(() => {}));
        }
      }
    }

    let commanderPublication = Promise.resolve();
    function queueCommanderPublication() {
      commanderPublication = commanderPublication.then(() => publishCombined(ordinaryRows)).catch(() => {});
      return commanderPublication;
    }
    const commanderWork: Promise<void>[] = [];
    const scheduledCommanderFinishes = new Set<PrintingChoice>();
    function takeReadyCommanderArt() {
      return commanderChoices.flatMap((choice) => {
        if (!choice.art || scheduledCommanderFinishes.has(choice)) return [];
        scheduledCommanderFinishes.add(choice);
        return [{ choice, printing: choice.art }];
      });
    }
    let commanderArtQueued = false;
    function queueCommanderArt() {
      if (commanderArtQueued) return;
      commanderArtQueued = true;
      // Batch selections already ready in this turn without waiting for any lookup.
      commanderWork.push(Promise.resolve().then(async () => {
        commanderArtQueued = false;
        const selected = takeReadyCommanderArt();
        await queueCommanderPublication();
        if (printingPolicy === "resolve-finishes") {
          await resolveFinishes(selected);
          await queueCommanderPublication();
        }
      }).catch(() => {}));
    }
    async function selectArt(choice: PrintingChoice) {
      const { context } = choice;
      const { name, count, source } = context;
      if (count <= 0) return;
      try {
        let lookup = identities.get(name);
        if (!lookup) {
          lookup = Promise.resolve(adapter.getCardFaceData(name));
          identities.set(name, lookup);
        }
        const face = await lookup;
        if (!face || typeof face !== "object" || expired()) return;
        if ("name" in face && typeof face.name === "string"
            && "round_trip_name" in face && typeof face.round_trip_name === "string") {
          choice.face = { name: face.name, roundTripName: face.round_trip_name };
          if (context.section === "commander") {
            if (validatedBase.printings) publishValidated(validatedBase.printings);
            void queueCommanderPublication();
          }
        }
        if (!("scryfall_oracle_id" in face) || typeof face.scryfall_oracle_id !== "string"
            || !face.scryfall_oracle_id) return;
        const oracleId = face.scryfall_oracle_id;
        let catalog = catalogs.get(oracleId);
        if (!catalog) {
          catalog = getCardPrintings(oracleId);
          catalogs.set(oracleId, catalog);
        }
        const printings = await catalog;
        if (expired()) return;
        choice.art = selectSubmissionPrinting(oracleId, printings, snapshot.artChain, snapshot.artOverrides, source);
        const lookupCanonical = () => getCanonicalFinishPrinting(oracleId, printings);
        const needsCanonical = !choice.art && printingPolicy === "resolve-finishes" && canResolveFinish(context)
          && (context.section === "commander" || !hasAutomaticBasicLandArt(oracleId));
        if (context.section === "commander") {
          if (choice.art) {
            queueCommanderArt();
          } else if (needsCanonical) {
            commanderWork.push(queueCommanderPublication().then(() =>
              resolveCanonical(choice, lookupPrinting(lookupCanonical), queueCommanderPublication),
            ).catch(() => {}));
          }
        } else if (needsCanonical) {
          // Canonical work starts after art publication.
          canonicalLookups.set(choice, lookupCanonical);
        }
      } catch {
        // Art metadata is optional. Retain any face identity already verified.
      }
    }

    async function resolveFinishes(batch: { choice: PrintingChoice; printing: FinishPrintingEntry; canonical?: true }[]) {
      const inputs: FinishInput[] = [];
      const pending: typeof batch = [];
      for (const item of batch) {
        const { choice: { context }, printing } = item;
        if (!canResolveFinish(context) || (context.finishIntent === undefined && printing.finishes === undefined)) continue;
        inputs.push({
          intent: context.finishIntent, games: printing.games, finishes: printing.finishes, promo_types: printing.promo_types,
        });
        pending.push(item);
      }
      if (!inputs.length || expired()) return;
      const finishes = decodeFinishes(await adapter.resolveDeckPrintingFinishes(inputs), inputs.length);
      if (!finishes || expired()) return;
      for (const [index, { choice, printing, canonical }] of pending.entries()) {
        choice.finish = finishes[index];
        if (canonical) choice.canonical = printing;
      }
    }

    async function lookupPrinting(lookup: () => Promise<FinishPrintingEntry | undefined>) {
      if (expired()) return;
      try {
        return await lookup();
      } catch {
        // Leave this occurrence unannotated when its canonical printing is unavailable.
      }
    }
    async function resolveCanonical(
      choice: PrintingChoice,
      pending: Promise<FinishPrintingEntry | undefined>,
      publish: () => Promise<void>,
    ) {
      const printing = await pending;
      if (!printing || expired()) return;
      await resolveFinishes([{ choice, printing, canonical: true }]);
      await publish();
    }

    async function prepareOrdinary() {
      await Promise.all(ordinaryChoices.map(selectArt));
      await publishOrdinary();
      if (printingPolicy === "art-only" || expired()) return;

      // Resolve ordinary finishes in one batch after publishing the art-only snapshot.
      const matches = await Promise.all(ordinaryChoices.map(async (choice) => {
        if (choice.art) return { choice, printing: choice.art };
        const lookup = canonicalLookups.get(choice);
        const printing = lookup && await lookupPrinting(lookup);
        return printing ? { choice, printing, canonical: true as const } : undefined;
      }));
      await resolveFinishes(matches.filter((match) => match !== undefined));
      await publishOrdinary();
    }

    const ordinaryWork = prepareOrdinary().catch(() => {});
    const prepareCommanders = Promise.all(commanderChoices.map(selectArt)).then(async () => {
      await Promise.all(commanderWork);
      await commanderPublication;
    });
    await Promise.all([ordinaryWork, prepareCommanders]);
    await Promise.all(combinedWork);
    return validatedBase;
  }

  try {
    // Late work owns only private rows, never a returned submission's arrays.
    return await Promise.race([prepare().catch(() => validatedBase), timeout]);
  } finally {
    clearTimeout(timer);
  }
}
