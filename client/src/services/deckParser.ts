import { BASIC_LAND_NAMES } from "../constants/game";
import type { SourcePrinting } from "../hooks/useCardImage";

export type FinishIntent = "foil" | "etched" | "surge";

export interface DeckSourcePrinting extends SourcePrinting {
  selection?: "explicit";
}

export interface DeckEntry {
  count: number;
  name: string;
  sourcePrinting?: DeckSourcePrinting;
  finishIntent?: FinishIntent;
}

export type CommanderEntry = string | Omit<DeckEntry, "count">;

export function commanderName(entry: CommanderEntry): string {
  return typeof entry === "string" ? entry : entry.name;
}

export function commanderNames(entries: CommanderEntry[] | undefined): string[] {
  return entries?.map(commanderName) ?? [];
}

export function commanderDeckEntry(entry: CommanderEntry): DeckEntry {
  return typeof entry === "string" ? { count: 1, name: entry } : { ...entry, count: 1 };
}

export function isCommanderEntryArray(value: unknown): value is CommanderEntry[] {
  return Array.isArray(value) && value.every((entry: unknown) => {
    if (typeof entry === "string") return true;
    if (!entry || typeof entry !== "object" || !("name" in entry) || typeof entry.name !== "string") return false;
    if ("sourcePrinting" in entry && entry.sourcePrinting !== undefined) {
      if (!hasUsablePrinting(entry.sourcePrinting)) return false;
    }
    return !("finishIntent" in entry) || entry.finishIntent === undefined
      || normalizedFinishIntent(entry.finishIntent) !== undefined;
  });
}

function normalizeCommanderEntry(entry: CommanderEntry): CommanderEntry {
  const [normalized] = normalizeEntries([commanderDeckEntry(entry)]);
  return toCommanderEntry(normalized);
}

export function toCommanderEntry({ name, sourcePrinting, finishIntent }: DeckEntry): CommanderEntry {
  return sourcePrinting || finishIntent
    ? { name, ...(sourcePrinting && { sourcePrinting }), ...(finishIntent && { finishIntent }) }
    : name;
}

export interface ParsedDeck {
  main: DeckEntry[];
  sideboard: DeckEntry[];
  commander?: CommanderEntry[];
  sticker_sheets?: string[];
  planar_deck?: string[];
  scheme_deck?: string[];
  attraction_deck?: string[];
  contraption_deck?: string[];
  /** Oathbreaker RC: the signature spell card name (0 or 1 entries). */
  signature_spell?: string[];
  companion?: string;
}

export interface DeckVisualIdentity {
  name: string;
  sourcePrinting?: SourcePrinting;
}

export function representativeDeckVisual(deck: ParsedDeck): DeckVisualIdentity | null {
  const commander = deck.commander?.[0];
  if (commander) {
    const { name, sourcePrinting } = commanderDeckEntry(commander);
    return { name, ...(sourcePrinting && { sourcePrinting: { ...sourcePrinting } }) };
  }
  const entry = deck.main.find((card) => !BASIC_LAND_NAMES.has(card.name));
  if (!entry) return null;
  return {
    name: entry.name,
    ...(entry.sourcePrinting ? { sourcePrinting: { ...entry.sourcePrinting } } : {}),
  };
}

const DECK_NAME_LINE_PATTERN = /^(?:deck\s+name|name|title)\s*(?::|=)?\s*(.+)$/i;

/**
 * Flat deck shape consumed by the engine (`PlayerDeckList` in Rust) and by
 * `evaluate_deck_compatibility_js`. The single authority for projecting a
 * `ParsedDeck` to this shape is `expandParsedDeck` below — all callers MUST
 * use it so the commander slot (and any future field) cannot be dropped on
 * one code path while preserved on another.
 */
export interface ExpandedDeck {
  main_deck: string[];
  sideboard: string[];
  commander: string[];
  planar_deck: string[];
  scheme_deck: string[];
  attraction_deck: string[];
  contraption_deck: string[];
  sticker_sheets: string[];
  /** Oathbreaker RC: signature spell card name (empty for non-Oathbreaker formats). */
  signature_spell: string[];
  /** Commander-family companion outside the 100-card deck. */
  companion: string[];
}

function expandEntries(entries: DeckEntry[]): string[] {
  const cards: string[] = [];
  for (const entry of entries) {
    for (let i = 0; i < entry.count; i++) {
      cards.push(entry.name);
    }
  }
  return cards;
}

/**
 * Project a `ParsedDeck` to the flat `{ main_deck, sideboard, commander }`
 * shape the engine validates and loads. This is the only supported bridge
 * between the client's structured deck model and the engine payload — used
 * by both the upfront format-legality check and the host adapter's
 * `initializeGame` call so their inputs can never diverge.
 */
export function expandParsedDeck(deck: ParsedDeck): ExpandedDeck {
  return {
    main_deck: expandEntries(deck.main),
    sideboard: expandEntries(deck.sideboard),
    commander: commanderNames(deck.commander),
    planar_deck: deck.planar_deck ?? [],
    scheme_deck: deck.scheme_deck ?? [],
    attraction_deck: deck.attraction_deck ?? [],
    contraption_deck: deck.contraption_deck ?? [],
    sticker_sheets: deck.sticker_sheets ?? [],
    signature_spell: deck.signature_spell ?? [],
    companion: deck.companion ? [deck.companion] : [],
  };
}

const supplementarySections = [
  ["planar_deck", "Planar Deck"],
  ["scheme_deck", "Scheme Deck"],
  ["attraction_deck", "Attraction Deck"],
  ["contraption_deck", "Contraption Deck"],
  ["sticker_sheets", "Sticker Sheets"],
] as const;

type SupplementarySection = (typeof supplementarySections)[number][0];

/** `ignored` holds cards a list names without playing them, such as a maybeboard. */
type DeckSection =
  | "main" | "sideboard" | "commander" | "companion" | "signature_spell" | "ignored" | SupplementarySection;

// Mirrors the per-section name-list ceilings in lobby-broker/src/inbound_guard.rs.
const MAX_SUPPLEMENTARY_SECTION_ENTRIES = 200;

/**
 * Most main-deck and sideboard cards an imported list may hold. The engine takes one name per
 * copy, so a short line such as `1000000000 Plains` would hang the tab before the engine could
 * reject it. This bounds that work; deck size rules stay with the engine.
 */
const MAX_IMPORTED_CARDS = 2000;

const SIMPLE_DECK_LINE_PATTERN = /^\d+x?\s+.+$/;
const COLON_SECTION_RE = /:$/;
/** Headings may be written as a comment and may carry a card count: "// Sideboard", "Sideboard (15)". */
const SECTION_COMMENT_RE = /^\/\/\s*/;
const SECTION_COUNT_RE = /\s*\(\d+\)$/;
/** `.dec` files mark each sideboard card on its own line: "SB: 3 Pyroblast". */
const SIDEBOARD_LINE_RE = /^SB:\s*(?=\d)/i;
/** Main-deck headings that are not sections of their own: "//Main", "Main Deck". */
const MAIN_DECK_RE = /^main( ?deck)?$/;
/** Headings that group a deck by card type: "Creatures (24)", "// Lands". */
const CARD_TYPE_GROUP_RE =
  /^(creature|instant|sorcery|sorceries|artifact|enchantment|planeswalker|battle|land|spell|kindred)s?$/;

// Archidekt / Moxfield category annotations on an individual card line:
//   "1 Zimone (SOC) 10 [Commander {top}]"  /  "1x Zimone *CMDR*"  /  "[Companion]"
const COMMANDER_ANNOTATION_RE = /\s*(?:\[Commander(?:\s*\{[^}]*\})?\]|\*CMDR\*|\*Commander\*)\s*$/i;
const COMPANION_ANNOTATION_RE = /\s*(?:\[Companion(?:\s*\{[^}]*\})?\]|\*Companion\*)\s*$/i;

// Foil / finish indicators appended by various deck exporters. Moxfield uses
// asterisk-wrapped finish codes — "*F*" (foil) and "*E*" (etched) — while
// others use words or bracketed/parenthesized forms:
//   "1 Bolt (FDN) 123 *F*"  /  "... *E*"  /  "[Foil]"  /  "(Etched)"  /  "*Foil*"  /  "F"
const FOIL_INDICATOR_RE =
  /\s+(?:(\*E\*|\*Etched\*|\[Etched\]|\(Etched\))|\*F\*|\*Foil\*|\[Foil\]|\(Foil\)|F)\s*$/i;
const IGNORED_FINISH_RE = /(?:^|\s)(foil|etched|<surge foil>)\s*$/i;

// Forge serializes a selected printing as `count Card Name+|SET|[collector]`.
const FORGE_LINE_PATTERN = /^(\d+)x?\s+(.+?)\|([A-Za-z0-9]+)\|\[([^\]]+)\](?:\|#(.*))?$/;

function normalizedFinishIntent(intent: unknown, source?: SourcePrinting): FinishIntent | undefined {
  switch (intent) {
    case "surge": return source ? "surge" : "foil";
    case "foil":
    case "etched": return intent;
    default: return undefined;
  }
}

function ignoredFinishIntent(annotation: string | undefined): FinishIntent | undefined {
  const token = annotation?.match(IGNORED_FINISH_RE)?.[1]?.toLowerCase();
  return token === "<surge foil>" ? "surge" : normalizedFinishIntent(token);
}

function normalizeHeading(line: string): string {
  return line.trim().toLowerCase()
    .replace(SECTION_COMMENT_RE, "")
    .replace(COLON_SECTION_RE, "")
    .replace(SECTION_COUNT_RE, "")
    .replace(COLON_SECTION_RE, "");
}

/**
 * Whether a line that is neither a card nor a named section returns the list to
 * the main deck. A main-deck heading does, and so does a card type, except in a
 * sideboard with a heading of its own. Any other heading ends a commander section or a maybeboard, and a
 * comment ends one only when the section's own heading is a comment.
 */
function returnsToMain(
  line: string, section: DeckSection, sectionHeading: string, explicitSideboard: boolean,
): boolean {
  const heading = normalizeHeading(line);
  if (MAIN_DECK_RE.test(heading)) return true;
  if (CARD_TYPE_GROUP_RE.test(heading)) return section !== "sideboard" || !explicitSideboard;
  return (section === "commander" || section === "ignored")
    && (!SECTION_COMMENT_RE.test(line) || SECTION_COMMENT_RE.test(sectionHeading));
}

// "Commanders" is the section label Archidekt uses when exporting with categories.
function getNamedSection(line: string): DeckSection | null {
  const normalized = normalizeHeading(line);
  if (normalized === "deck" || normalized === "[main]" || normalized === "mainboard") return "main";
  if (normalized === "sideboard" || normalized === "[sideboard]") return "sideboard";
  const heading = normalized.replace(/^\[(.*)\]$/, "$1");
  switch (heading) {
    case "planar":
    case "planar deck":
    case "planes": return "planar_deck";
    case "scheme":
    case "scheme deck":
    case "schemes": return "scheme_deck";
    case "attraction":
    case "attraction deck":
    case "attractions": return "attraction_deck";
    case "contraption":
    case "contraption deck":
    case "contraptions": return "contraption_deck";
    case "stickers":
    case "sticker sheet":
    case "sticker sheets": return "sticker_sheets";
    case "commander":
    case "commanders": return "commander";
    case "companion": return "companion";
    case "signature spell":
    case "signature spells": return "signature_spell";
    case "maybeboard":
    case "considering": return "ignored";
  }
  return null;
}

interface LineParseResult {
  entry: DeckEntry;
  annotation: "commander" | "companion" | null;
}

// MTGA set-code parens are now permissive: empty `()` appears in some exports
// (e.g. Archidekt's "Three Visits () 315" when the printing has no set code).
function parseDeckEntryLine(line: string): LineParseResult | null {
  let remainder = line;
  let annotation: LineParseResult["annotation"] = null;
  if (COMMANDER_ANNOTATION_RE.test(remainder)) {
    remainder = remainder.replace(COMMANDER_ANNOTATION_RE, "");
    annotation = "commander";
  } else if (COMPANION_ANNOTATION_RE.test(remainder)) {
    remainder = remainder.replace(COMPANION_ANNOTATION_RE, "");
    annotation = "companion";
  }

  const marker = remainder.match(FOIL_INDICATOR_RE);
  const strippedFinish = marker ? (marker[1] ? "etched" : "foil") : undefined;
  remainder = remainder.replace(FOIL_INDICATOR_RE, "");

  function result(count: string, name: string, source?: SourcePrinting, intent?: FinishIntent): LineParseResult {
    const finishIntent = name ? normalizedFinishIntent(strippedFinish ?? intent, source) : undefined;
    return {
      entry: {
        count: parseInt(count, 10),
        name,
        ...(source ? { sourcePrinting: source } : {}),
        ...(finishIntent ? { finishIntent } : {}),
      },
      annotation,
    };
  }

  const forgeMatch = remainder.match(FORGE_LINE_PATTERN);
  if (forgeMatch) {
    const name = forgeMatch[2].replace(/\+$/, "").trim();
    return result(forgeMatch[1], name, {
      setCode: forgeMatch[3].toLowerCase(),
      collectorNumber: forgeMatch[4],
    }, ignoredFinishIntent(forgeMatch[5]) ?? (forgeMatch[2].endsWith("+") ? "foil" : undefined));
  }

  // The collector number is the token after the set parens, and may not start
  // with "(": a card name can end in a parenthesized word ("Hazmat Suit
  // (Used)"), and without that exclusion the lazy name group stops there and
  // hands the word over as the set code. Preserve the existing trailing
  // annotation span (which can contain an unrecognized
  // finish code or a language tag — so the set/number is still extracted rather
  // than the line falling through to the simple matcher, which would swallow
  // them into the card name.
  // The set code may be lowercase (Scryfall-style, e.g. `(2xm) 123`); several
  // exporters emit it that way. `setCode.toLowerCase()` below already normalizes
  // case, so widening the char class only keeps the line from being demoted to
  // the simple matcher (which would swallow the set/number into the card name).
  const mtgaMatch = remainder.match(/^(\d+)x?\s+(.+?)\s+\(([A-Za-z0-9]*)\)\s+([^\s(]\S*)(?:\s+(.*))?$/);
  if (mtgaMatch) {
    const setCode = mtgaMatch[3];
    const collectorNumber = mtgaMatch[4];
    const sourcePrinting: SourcePrinting | undefined = setCode
      ? { setCode: setCode.toLowerCase(), collectorNumber }
      : undefined;
    return result(mtgaMatch[1], mtgaMatch[2].trim(), sourcePrinting, ignoredFinishIntent(mtgaMatch[5]));
  }

  const simpleMatch = remainder.match(/^(\d+)x?\s+(.+)$/);
  if (simpleMatch) {
    return result(simpleMatch[1], simpleMatch[2].trim());
  }

  return null;
}

function normalizeCardName(name: string): string {
  const trimmed = name.trim();

  // The canonical MTG split/DFC separator is " // " (double slash, spaced).
  // Whitespace adjacent to a "//" is the tell that it's a separator: normalize
  // irregular spacing ("Fire// Ice", "Wear //Tear") to the canonical " // ".
  // A "//" with NO adjacent whitespace is part of a printed name — e.g.
  // "SP//dr, Piloted by Peni" — and must be left verbatim, or the engine's
  // exact-name lookup (keyed on the real "//"-glued name) fails to resolve it.
  if (trimmed.includes("//")) {
    return /\s\/\/|\/\/\s/.test(trimmed)
      ? trimmed.replace(/\s*\/\/+\s*/g, " // ")
      : trimmed;
  }

  // A bare "/" is left verbatim: it can be part of a printed name
  // ("Summon: Choco/Mog"), and the engine resolves a single-slash split-card
  // name ("Revival/Revenge") to its front face itself.
  return trimmed;
}

function hasUsablePrinting(printing: unknown): printing is SourcePrinting {
  const isFilled = (field: unknown) => typeof field === "string" && field.trim() !== "";
  if (!printing || typeof printing !== "object" || !("setCode" in printing) || !isFilled(printing.setCode)) return false;
  return !("collectorNumber" in printing) || printing.collectorNumber === undefined || isFilled(printing.collectorNumber);
}

function normalizeEntries(entries: DeckEntry[]): DeckEntry[] {
  return entries.map(({ sourcePrinting, finishIntent, ...entry }) => {
    const source = hasUsablePrinting(sourcePrinting) ? sourcePrinting : undefined;
    const intent = normalizedFinishIntent(finishIntent, source);
    return {
      ...entry,
      name: normalizeCardName(entry.name),
      ...(source ? { sourcePrinting: source } : {}),
      ...(intent ? { finishIntent: intent } : {}),
    };
  });
}

function normalizeNames(names: string[] | undefined): string[] | undefined {
  return names?.map(normalizeCardName);
}

export function totalCards(entries: DeckEntry[]): number {
  return entries.reduce((sum, entry) => sum + entry.count, 0);
}

/** True when a parsed deck contains at least one importable card slot. */
export function parsedDeckHasCards(deck: ParsedDeck): boolean {
  return (
    totalCards(deck.main) > 0
    || totalCards(deck.sideboard) > 0
    || (deck.commander?.length ?? 0) > 0
    || supplementarySections.some(([section]) => (deck[section]?.length ?? 0) > 0)
    || (deck.signature_spell?.length ?? 0) > 0
    || deck.companion !== undefined
  );
}

function cleanDeckName(value: string): string {
  return value
    .trim()
    .replace(/^["']|["']$/g, "")
    .trim();
}

export function deriveImportedDeckName(content: string, deck: ParsedDeck): string {
  for (const raw of content.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;

    const match = line.match(DECK_NAME_LINE_PATTERN);
    if (!match) continue;

    const name = cleanDeckName(match[1]);
    if (name) return name;
  }

  if (deck.commander?.length === 1) {
    return `${commanderName(deck.commander[0])} Deck`;
  }

  if (deck.commander?.length === 2) {
    return `${commanderName(deck.commander[0])} & ${commanderName(deck.commander[1])} Deck`;
  }

  if (
    totalCards(deck.main) > 0
    || totalCards(deck.sideboard) > 0
    || supplementarySections.some(([section]) => (deck[section]?.length ?? 0) > 0)
  ) {
    return "Imported Deck";
  }

  return "Untitled Deck";
}

export function countDeckEntriesByName(entries: DeckEntry[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const { name, count } of entries) {
    counts.set(name, (counts.get(name) ?? 0) + count);
  }
  return counts;
}

export function looksCommanderSingleton(entries: DeckEntry[]): boolean {
  return [...countDeckEntriesByName(entries)].every(([name, count]) => count === 1 || BASIC_LAND_NAMES.has(name));
}

export function removeOneCopy(entries: DeckEntry[], card: string | DeckEntry): DeckEntry[] {
  return takeOneCopy(entries, card).remainder;
}

export function takeOneCopy(
  entries: DeckEntry[],
  card: string | DeckEntry,
): { selected?: DeckEntry; remainder: DeckEntry[] } {
  const key = typeof card === "string" ? undefined : deckEntryKey(card);
  const name = typeof card === "string" ? card.toLowerCase() : undefined;
  const index = entries.findIndex((entry) =>
    entry.count > 0 && (key === undefined ? entry.name.toLowerCase() === name : deckEntryKey(entry) === key),
  );
  if (index === -1) return { remainder: entries };
  return {
    selected: entries[index],
    remainder: entries.flatMap((entry, i) =>
      i !== index ? [entry] : entry.count > 1 ? [{ ...entry, count: entry.count - 1 }] : [],
    ),
  };
}

export function addOneCopy(entries: DeckEntry[], card: CommanderEntry): DeckEntry[] {
  const name = commanderName(card);
  const copy: DeckEntry = { name, count: 1 };
  if (typeof card === "string" || (!card.sourcePrinting && !card.finishIntent)) {
    const first = entries.find((entry) => entry.name === name);
    if (!first) return [...entries, copy];
    if (first.sourcePrinting) copy.sourcePrinting = first.sourcePrinting;
  } else {
    if (card.sourcePrinting) copy.sourcePrinting = card.sourcePrinting;
    if (card.finishIntent) copy.finishIntent = card.finishIntent;
  }

  const key = deckEntryKey(copy);
  const index = entries.findIndex((entry) => deckEntryKey(entry) === key);
  if (index !== -1) {
    return entries.map((entry, i) => i === index ? { ...entry, count: entry.count + 1 } : entry);
  }

  const printingKey = deckEntryPrintingKey(copy);
  const groupStart = entries.findIndex((entry) => deckEntryPrintingKey(entry) === printingKey);
  if (groupStart === -1) return [...entries, copy];
  let groupEnd = groupStart + 1;
  while (groupEnd < entries.length && deckEntryPrintingKey(entries[groupEnd]) === printingKey) {
    groupEnd += 1;
  }
  return [...entries.slice(0, groupEnd), copy, ...entries.slice(groupEnd)];
}

function bindCommander(entry: CommanderEntry, selected: DeckEntry | undefined): CommanderEntry {
  if (!selected) return entry;
  const declaration = commanderDeckEntry(entry);
  if (declaration.sourcePrinting) return entry;
  return toCommanderEntry({
    ...declaration,
    sourcePrinting: selected.sourcePrinting,
    finishIntent: declaration.finishIntent ?? selected.finishIntent,
  });
}

export function removeCommandersFromMain(deck: ParsedDeck): ParsedDeck {
  if (!deck.commander?.length) return deck;

  let main = deck.main;
  const commander = deck.commander.map((entry) => {
    const { remainder, selected } = takeOneCopy(main, commanderName(entry));
    main = remainder;
    return bindCommander(entry, selected);
  });

  return { ...deck, main, commander };
}

/**
 * Moves the user-selected Oathbreaker and signature spell out of the main
 * deck and into their dedicated command-zone slots. Candidate legality comes
 * from the engine; this helper only preserves the parsed deck partition.
 */
export function assignOathbreakerSlots(
  deck: ParsedDeck,
  oathbreaker: string,
  signatureSpell: string,
): ParsedDeck {
  const normalized = repairParsedDeck(deck);
  const declaration = normalized.commander?.find((entry) =>
    commanderName(entry).toLowerCase() === oathbreaker.toLowerCase(),
  ) ?? oathbreaker;
  const { remainder, selected } = takeOneCopy(normalized.main, oathbreaker);
  return {
    ...normalized,
    main: removeOneCopy(remainder, signatureSpell),
    commander: [bindCommander(declaration, selected)],
    signature_spell: [signatureSpell],
  };
}

function normalizeParsedDeck(
  deck: ParsedDeck,
  options: { explicitCommander: boolean; explicitSideboard: boolean },
): ParsedDeck {
  const normalized: ParsedDeck = {
    main: deduplicateEntries(normalizeEntries(deck.main)),
    sideboard: deduplicateEntries(normalizeEntries(deck.sideboard)),
    planar_deck: normalizeNames(deck.planar_deck),
    scheme_deck: normalizeNames(deck.scheme_deck),
    attraction_deck: normalizeNames(deck.attraction_deck),
    contraption_deck: normalizeNames(deck.contraption_deck),
    sticker_sheets: deck.sticker_sheets ? [...deck.sticker_sheets] : undefined,
    signature_spell: normalizeNames(deck.signature_spell),
  };

  if (deck.commander?.length) {
    normalized.commander = deck.commander.map(normalizeCommanderEntry);
  }

  if (deck.companion) {
    normalized.companion = normalizeCardName(deck.companion);
  }

  const canonical = removeCommandersFromMain(normalized);

  if (options.explicitCommander || options.explicitSideboard || canonical.commander?.length) {
    return canonical;
  }

  const mainCount = totalCards(canonical.main);
  const sideboardCount = totalCards(canonical.sideboard);
  if (
    sideboardCount >= 1
    && sideboardCount <= 2
    && mainCount + sideboardCount === 100
    && looksCommanderSingleton(canonical.main)
    && [...countDeckEntriesByName(canonical.sideboard).values()].every((count) => count === 1)
  ) {
    canonical.commander = canonical.sideboard.map(toCommanderEntry);
    canonical.sideboard = [];
  }

  return removeCommandersFromMain(canonical);
}

export function repairParsedDeck(deck: ParsedDeck): ParsedDeck {
  return normalizeParsedDeck(deck, {
    explicitCommander: false,
    explicitSideboard: false,
  });
}

export function deckEntryPrintingKey({ name, sourcePrinting }: DeckEntry): string {
  const printing = hasUsablePrinting(sourcePrinting) ? sourcePrinting : undefined;
  return JSON.stringify([name, printing?.setCode.toLowerCase(), printing?.collectorNumber]);
}

export function deckEntryKey(entry: DeckEntry): string {
  const source = hasUsablePrinting(entry.sourcePrinting) ? entry.sourcePrinting : undefined;
  return JSON.stringify([deckEntryPrintingKey(entry), source?.selection, normalizedFinishIntent(entry.finishIntent, source)]);
}

export function deduplicateEntries(entries: DeckEntry[]): DeckEntry[] {
  const groups = new Map<string, Map<string, DeckEntry>>();
  for (const entry of entries) {
    const printingKey = deckEntryPrintingKey(entry);
    let group = groups.get(printingKey);
    if (!group) {
      group = new Map();
      groups.set(printingKey, group);
    }
    const key = deckEntryKey(entry);
    const existing = group.get(key);
    if (existing) {
      existing.count += entry.count;
    } else {
      group.set(key, { ...entry });
    }
  }
  return [...groups.values()].flatMap((group) => [...group.values()]);
}

function pushSupplementaryEntry(deck: ParsedDeck, section: SupplementarySection, entry: DeckEntry): void {
  if (entry.count > MAX_SUPPLEMENTARY_SECTION_ENTRIES - (deck[section]?.length ?? 0)) {
    throw new RangeError(`A supplementary section may contain at most ${MAX_SUPPLEMENTARY_SECTION_ENTRIES} entries.`);
  }
  const names = (deck[section] ??= []);
  for (let i = 0; i < entry.count; i++) {
    names.push(entry.name);
  }
}

/**
 * Parse a .dck/.dec format deck file.
 * Format: "count CardName" per line (or "countx CardName").
 * Section headings are case-insensitive.
 * Lines starting with # are comments, empty lines are skipped.
 *
 * Commander auto-detection: cards in [Commander] or [Sideboard] sections
 * of 100-card singleton decks are treated as potential commanders.
 */
export function parseDeckFile(content: string): ParsedDeck {
  const lines = content.split(/\r?\n/);
  const deck: ParsedDeck = { main: [], sideboard: [] };
  const commanderEntries: DeckEntry[] = [];
  let currentSection: DeckSection = "main";
  let sectionHeading = "";
  let explicitCommander = false;
  let explicitSideboard = false;
  let mtgoSideboardBlock = false;
  let sideboardSeparated = false;

  for (const raw of lines) {
    const line = raw.trim();
    if (!line) {
      if (mtgoSideboardBlock && deck.sideboard.length > 0) {
        sideboardSeparated = true;
      }
      continue;
    }
    if (line.startsWith("#")) continue;

    const namedSection = getNamedSection(line);
    if (namedSection) {
      currentSection = namedSection;
      sectionHeading = line;
      if (namedSection === "commander") explicitCommander = true;
      if (namedSection === "sideboard") explicitSideboard = true;
      mtgoSideboardBlock = namedSection === "sideboard" && COLON_SECTION_RE.test(line);
      sideboardSeparated = false;
      continue;
    }

    const cardLine = line.replace(SIDEBOARD_LINE_RE, "");
    const parsed = parseDeckEntryLine(cardLine);
    if (parsed) {
      const { entry, annotation } = parsed;
      if (cardLine !== line) {
        deck.sideboard.push(entry);
        explicitSideboard = true;
      } else if (currentSection === "ignored") {
        continue;
      } else if (annotation === "commander" || currentSection === "commander" || sideboardSeparated) {
        commanderEntries.push(entry);
        if (annotation === "commander") explicitCommander = true;
      } else if (annotation === "companion" || currentSection === "companion") {
        // Preserve the companion declaration. The format-aware migration and
        // engine projection decide whether it is a dedicated Commander-family
        // slot or a traditional sideboard companion.
        deck.companion = entry.name;
      } else if (currentSection === "signature_spell") {
        deck.signature_spell = [entry.name];
      } else if (currentSection === "main" || currentSection === "sideboard") {
        deck[currentSection].push(entry);
      } else {
        pushSupplementaryEntry(deck, currentSection, entry);
      }
    } else if (returnsToMain(line, currentSection, sectionHeading, explicitSideboard)) {
      currentSection = "main";
    }
  }

  if (commanderEntries.length > 0) {
    deck.commander = commanderEntries.map(toCommanderEntry);
  }

  return normalizeParsedDeck(deck, {
    explicitCommander,
    explicitSideboard,
  });
}

// MTGA format detection: count + name + (set) + collector#, with optional
// trailing Archidekt category annotation (e.g. "[Commander {top}]").
const MTGA_LINE_PATTERN = /^\d+x?\s+.+\s+\([A-Za-z0-9]*\)\s+\S+(\s+\S.*)?$/;

/**
 * Parse an MTGA text format deck.
 * Format: "count CardName (SET) CollectorNumber" per line.
 * A "Sideboard" header switches to sideboard section. Without one, a blank line after main-deck
 * cards usually does too, until a card-type header ("Lands") returns to the main deck.
 * "Commander" header switches to commander section.
 * Named supplementary sections hold one name per registered copy.
 * Header labels like "Deck", "Companion" are skipped.
 */
export function parseMtgaDeck(content: string): ParsedDeck {
  const lines = content.split(/\r?\n/);
  const deck: ParsedDeck = { main: [], sideboard: [] };
  const commanderEntries: DeckEntry[] = [];
  let currentSection: DeckSection = "main";
  let sectionHeading = "";
  let sectionAfterCompanion: DeckSection = "main";
  let seenCards = false;
  let explicitCommander = false;
  let explicitSideboard = false;
  let mtgoSideboardBlock = false;
  let sideboardSeparated = false;
  // Blank lines only separate groups in a list that names its sideboard, and in one
  // without printings whose section headings all carry a count or are comments.
  const namesSideboard = lines.some((line) =>
    getNamedSection(line) === "sideboard" || SIDEBOARD_LINE_RE.test(line.trim()));
  const headings = lines.map((line) => line.trim()).filter((line) => {
    const section = getNamedSection(line);
    return section !== null && section !== "ignored";
  });
  const blankLineStartsSideboard = !namesSideboard && (
    headings.length === 0
    || headings.some((line) => !SECTION_COMMENT_RE.test(line) && !SECTION_COUNT_RE.test(line))
    || lines.some((line) => MTGA_LINE_PATTERN.test(line.trim()))
  );

  for (const raw of lines) {
    const line = raw.trim();

    if (line.startsWith("#")) continue;

    const namedSection = getNamedSection(line);
    if (namedSection) {
      sectionAfterCompanion = currentSection === "sideboard" ? "sideboard" : "main";
      currentSection = namedSection;
      sectionHeading = line;
      if (namedSection === "commander") explicitCommander = true;
      if (namedSection === "sideboard") explicitSideboard = true;
      mtgoSideboardBlock = namedSection === "sideboard" && COLON_SECTION_RE.test(line);
      sideboardSeparated = false;
      continue;
    }

    if (line.toLowerCase() === "companion") {
      currentSection = "companion";
      continue;
    }

    if (!line) {
      if (mtgoSideboardBlock && deck.sideboard.length > 0) {
        sideboardSeparated = true;
        continue;
      }
      if (
        seenCards && currentSection !== "ignored" && currentSection !== "attraction_deck"
        && currentSection !== "contraption_deck" && currentSection !== "sticker_sheets"
      ) {
        // A blank line ends the main deck, or a section that came before it.
        if (currentSection !== "sideboard") {
          currentSection = deck.main.length > 0 && blankLineStartsSideboard ? "sideboard" : "main";
        }
      }
      continue;
    }

    const cardLine = line.replace(SIDEBOARD_LINE_RE, "");
    const parsed = parseDeckEntryLine(cardLine);
    if (parsed) {
      const { entry, annotation } = parsed;
      if (cardLine !== line) {
        deck.sideboard.push(entry);
        explicitSideboard = true;
      } else if (currentSection === "ignored") {
        continue;
      } else if (annotation === "commander" || currentSection === "commander" || sideboardSeparated) {
        commanderEntries.push(entry);
        if (annotation === "commander") explicitCommander = true;
      } else if (annotation === "companion" || currentSection === "companion") {
        // Preserve the declaration for format-aware migration/projection.
        deck.companion = entry.name;
        if (currentSection === "companion") currentSection = sectionAfterCompanion;
      } else if (currentSection === "signature_spell") {
        deck.signature_spell = [entry.name];
        currentSection = "main";
      } else if (currentSection === "main" || currentSection === "sideboard") {
        deck[currentSection].push(entry);
      } else {
        pushSupplementaryEntry(deck, currentSection, entry);
      }
      seenCards = true;
    } else if (returnsToMain(line, currentSection, sectionHeading, explicitSideboard)) {
      currentSection = "main";
    }
  }

  if (commanderEntries.length > 0) {
    deck.commander = commanderEntries.map(toCommanderEntry);
  }

  return normalizeParsedDeck(deck, {
    explicitCommander,
    explicitSideboard,
  });
}

/**
 * Auto-detect deck format and parse accordingly.
 * Detects MTGA format by checking for `(SET) NUM` pattern in card lines.
 * Falls back to .dck format parsing.
 * Throws a `RangeError` for a list of more than `MAX_IMPORTED_CARDS` cards.
 */
export function detectAndParseDeck(content: string): ParsedDeck {
  const lines = content.split(/\r?\n/);
  const isMtga = lines.some((line) => {
    const trimmed = line.trim();
    return trimmed && !trimmed.startsWith("#") && MTGA_LINE_PATTERN.test(trimmed);
  });

  const hasNamedSections = lines.some((line) => {
    const trimmed = line.trim();
    const section = getNamedSection(trimmed);
    return section !== null && section !== "ignored";
  });

  const hasSimpleDeckLines = lines.some((line) => {
    const trimmed = line.trim();
    return trimmed && !trimmed.startsWith("#") && SIMPLE_DECK_LINE_PATTERN.test(trimmed);
  });

  const deck = isMtga || (hasNamedSections && hasSimpleDeckLines)
    ? parseMtgaDeck(content)
    : parseDeckFile(content);
  if (totalCards(deck.main) + totalCards(deck.sideboard) > MAX_IMPORTED_CARDS) {
    throw new RangeError(`An imported list may contain at most ${MAX_IMPORTED_CARDS} cards.`);
  }
  return deck;
}

function formatPrintedEntry(
  { count, name, sourcePrinting, finishIntent }: DeckEntry,
  format: ExportFormat,
): string {
  const card = `${count} ${name}`;
  const source = hasUsablePrinting(sourcePrinting) ? sourcePrinting : undefined;
  const intent = normalizedFinishIntent(finishIntent, source);
  const suffix = intent === "etched" ? " *E*" : intent === "foil" ? " *F*" : "";
  const matches = (line: string, printing: SourcePrinting | undefined, expected: FinishIntent | undefined) => {
    const parsed = parseDeckEntryLine(line.trim());
    return parsed?.annotation === null && parsed.entry.count === count
      && parsed.entry.name === name && parsed.entry.finishIntent === expected
      && parsed.entry.sourcePrinting?.setCode === printing?.setCode.toLowerCase()
      && parsed.entry.sourcePrinting?.collectorNumber === printing?.collectorNumber;
  };
  const collector = source?.collectorNumber;
  if (source && collector !== undefined && /^[A-Za-z0-9]+$/.test(source.setCode) && !/[\r\n]/.test(collector)) {
    const set = source.setCode.toUpperCase();
    const mtga = `${card} (${set}) ${collector}${intent === "surge" ? " <surge foil>" : suffix}`;
    const forge = `${card}${intent === "foil" ? "+" : ""}|${set}|[${collector}]${intent === "surge" ? "|# <surge foil>" : intent === "etched" ? suffix : ""}`;
    const candidates = format === "dck" ? [forge, mtga] : [mtga, forge];
    const printed = candidates.find((line) => matches(line, source, intent));
    if (printed !== undefined) return printed;
  }
  const fallbackIntent = normalizedFinishIntent(intent);
  const fallbackSuffix = fallbackIntent === "foil" ? " *F*" : suffix;
  const bare = card + fallbackSuffix;
  if (matches(bare, undefined, fallbackIntent)) return bare;
  const emptySet = `${card} () 0${fallbackSuffix}`;
  return matches(emptySet, undefined, fallbackIntent) ? emptySet : bare;
}

/**
 * Export a ParsedDeck to .dck format string.
 */
export function exportDeckFile(deck: ParsedDeck): string {
  const lines: string[] = [];
  const formatEntry = (entry: DeckEntry) =>
    formatPrintedEntry(entry, "dck");

  if (deck.commander && deck.commander.length > 0) {
    lines.push("[Commander]");
    for (const entry of deck.commander) {
      lines.push(formatPrintedEntry(commanderDeckEntry(entry), "mtga"));
    }
  }

  if (deck.signature_spell && deck.signature_spell.length > 0) {
    lines.push("[Signature Spell]");
    for (const name of deck.signature_spell) {
      lines.push(`1 ${name}`);
    }
  }

  if (deck.companion) {
    lines.push("[Companion]");
    lines.push(`1 ${deck.companion}`);
  }

  if (deck.main.length > 0) {
    lines.push("[Main]");
    for (const entry of deck.main) {
      lines.push(formatEntry(entry));
    }
  }

  if (deck.sideboard.length > 0) {
    lines.push("[Sideboard]");
    for (const entry of deck.sideboard) {
      lines.push(formatEntry(entry));
    }
  }

  for (const [section, heading] of supplementarySections) {
    const names = deck[section];
    if (!names?.length) continue;
    lines.push(`[${heading}]`);
    for (const name of names) lines.push(`1 ${name}`);
  }

  return lines.join("\n") + "\n";
}

export type ExportFormat = "dck" | "mtga";

/**
 * Export a ParsedDeck to MTGA text format.
 */
export function exportMtgaDeck(deck: ParsedDeck): string {
  const lines: string[] = [];
  const formatEntry = (entry: DeckEntry) =>
    formatPrintedEntry(entry, "mtga");

  if (deck.commander && deck.commander.length > 0) {
    lines.push("Commander");
    for (const entry of deck.commander) {
      lines.push(formatPrintedEntry(commanderDeckEntry(entry), "mtga"));
    }
    lines.push("");
  }

  if (deck.signature_spell && deck.signature_spell.length > 0) {
    lines.push("Signature Spell");
    for (const name of deck.signature_spell) {
      lines.push(`1 ${name}`);
    }
    lines.push("");
  }

  if (deck.companion) {
    lines.push("Companion");
    lines.push(`1 ${deck.companion}`);
    lines.push("");
  }

  lines.push("Deck");
  for (const entry of deck.main) {
    lines.push(formatEntry(entry));
  }

  if (deck.sideboard.length > 0) {
    lines.push("");
    lines.push("Sideboard");
    for (const entry of deck.sideboard) {
      lines.push(formatEntry(entry));
    }
  }

  for (const [section, heading] of supplementarySections) {
    const names = deck[section];
    if (!names?.length) continue;
    lines.push("", heading);
    for (const name of names) lines.push(`1 ${name}`);
  }

  return lines.join("\n") + "\n";
}

/**
 * Export a ParsedDeck in the specified format.
 */
export function exportDeck(deck: ParsedDeck, format: ExportFormat): string {
  return format === "mtga" ? exportMtgaDeck(deck) : exportDeckFile(deck);
}
