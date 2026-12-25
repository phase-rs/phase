import { useEffect, useState } from "react";

import type {
  ChallengeDeck,
  GameFormat,
  MatchType,
  UniversesBeyondPolicy,
} from "../adapter/types";
import { estimateDeckBracket } from "./bracketEstimate";
import { evaluateDeckCompatibility } from "./deckCompatibility";
import {
  buildDeckCatalog,
  savedDeckCatalogId,
  type DeckCatalogSource,
} from "./deckCatalog";
import type { DeckArchetype } from "./engineRuntime";
import { expandParsedDeck, type ExpandedDeck, type ParsedDeck } from "./deckParser";
import { captureAiDeckSleeve, submitParsedDeck, type SubmissionArtSnapshot, type SubmittedDeck } from "./deckSubmission";
import type { ComboDeclaration, CommanderBracket } from "../types/bracket";
import { effectiveBracket, isCommanderFamilyFormat, sameComboDeclaration } from "../types/bracket";
import { bracketToEngineTier, type CommanderBracketTier } from "../types/bracketEstimate";
import { formatMetadata } from "../data/formatRegistry";
import {
  DECKS_CHANGED_EVENT,
  FEED_DECK_ORIGINS_KEY,
  FEED_SUBSCRIPTIONS_KEY,
  STORAGE_KEY_PREFIX,
  onSavedDeckRewritten,
} from "../constants/storage";
import { PROFILE_REPLACED_EVENT } from "../stores/cloudSyncStore";

export type AiDeckSource = DeckCatalogSource;

export interface AiDeckCandidate {
  id: string;
  name: string;
  source: AiDeckSource;
  deck: ParsedDeck;
  knownFormat?: GameFormat;
  coveragePct: number | null;
  archetype: DeckArchetype | null;
  /** Bracket the pool filters on: the declared tag, else the engine's estimate. */
  bracket: CommanderBracket | null;
  /**
   * The tag a curator or the deck's owner declared, or `null`. Seats send this,
   * never `bracket`, so an untagged deck reaches the engine undeclared and plays
   * at the engine's own estimate.
   */
  declaredBracket: CommanderBracket | null;
  /**
   * The owner's two-card-combo answer. Sent with `declaredBracket` so a seat
   * plays the same floor the pool filtered on.
   */
  comboDeclaration: ComboDeclaration;
}

export interface AiDeckCatalogOptions {
  selectedFormat?: GameFormat | null;
  selectedMatchType?: MatchType | null;
  /**
   * The Horde challenge deck AI survivors build against. Passed WITHOUT a
   * format tag: the engine answers the picked challenge's survivor verdict
   * per candidate (Commander shape for EDH hordes, unrestricted for
   * constructed-block hordes).
   */
  selectedChallengeDeck?: ChallengeDeck | null;
  /** Issue #12701: when "banned", candidates must pass the gate under the ban,
   *  so a Universes Beyond deck is never dealt to an AI seat. */
  universesBeyond?: UniversesBeyondPolicy | null;
  /**
   * Set false when the caller receives the catalog from a hoisted call
   * instead (e.g. `AiOpponentConfig` under `GameSetupPage`, which shares one
   * analysis with the human pool): the hook stays idle and returns empty.
   */
  enabled?: boolean;
}

export interface AiDeckCatalogResult {
  candidates: AiDeckCandidate[];
  /**
   * Complete raw universe the legal candidates were filtered from: every
   * saved, feed, and precon deck regardless of format or legality. Pool
   * group toggles clear overrides against this membership (an override on a
   * currently-unlisted deck must not survive a folder-wide unselect), while
   * display, counts, and draws use the legal `candidates`.
   */
  allCandidates: AiDeckCandidate[];
}

export interface UseAiDeckCatalogResult extends AiDeckCatalogResult {
  loading: boolean;
  error: string | null;
  /**
   * Key of the format/match request that produced `candidates`
   * (`catalogRequestKey`), or null before the first scan settles. Survives
   * loading transitions: while a new request scans, the previous production
   * (and its key) is still the visible value, so retained-snapshot consumers
   * must compare this against the key they are currently showing.
   */
  requestKey: string | null;
}

/**
 * Identity of one legal-catalog scan: the format/match/challenge request it
 * answers. The challenge leg keeps Horde survivor scans (same match type,
 * different picked deck) from sharing a key.
 */
export function catalogRequestKey(
  selectedFormat?: GameFormat | null,
  selectedMatchType?: MatchType | null,
  selectedChallengeDeck?: ChallengeDeck | null,
  universesBeyond?: UniversesBeyondPolicy | null,
): string {
  return `${selectedFormat ?? ""}::${selectedMatchType ?? ""}::${selectedChallengeDeck ?? ""}::${universesBeyond ?? ""}`;
}

/**
 * Resolve a candidate's bracket tier for the AI random-pool filter.
 *
 * Applies `effectiveBracket`: prefers an explicit human-declared tag (a
 * curated precon entry, a bundled cEDH deck, or a user-saved bracket) when
 * one exists, and otherwise falls back to the engine's computed bracket
 * estimate — the same `estimate_bracket_for_deck` path the deck-builder
 * audit panel and MyDecks chips use — so the filter has data for the decks
 * that carry no manual tag (feed decks, untagged precons, most saved
 * decks), which would otherwise all surface as `null` and be excluded by
 * every bracket selection. The estimate is a floor (B2–B5; B1 is
 * self-declared), so a manual tag above it is expected, not a conflict.
 *
 * Pre-game metadata only: the value filters the candidate pool and never
 * reaches the Rust game loop (seats send `declaredBracket`). The estimate is meaningful only for the
 * Commander family (CR 903), so non-Commander formats and decks with no
 * commander short-circuit to `null`.
 */
async function resolveBracket(
  deck: ParsedDeck,
  staticBracket: CommanderBracket | null,
  comboDeclaration: ComboDeclaration,
  format: GameFormat | undefined,
): Promise<CommanderBracket | null> {
  if (staticBracket !== null) return staticBracket;
  if (!isCommanderFamilyFormat(format)) return null;
  const request = expandParsedDeck(deck);
  if (request.commander.length === 0) return null;
  const outcome = await estimateDeckBracket({
    deck: { ...request, combo_declaration: comboDeclaration },
    declared_tier: null,
  });
  switch (outcome.kind) {
    case "estimate":
      return effectiveBracket(staticBracket, outcome.estimate.tier);
    case "no-commander":
    case "card-data-unavailable":
      // Without an engine reading, leave the candidate untagged so the filter
      // does not constrain it to an invented bracket.
      return null;
  }
}

/**
 * Whether a deck built for `known` is worth routing through the engine
 * compatibility check for a `selected` game. The engine is the legality
 * authority (ban lists included); this pre-filter only skips the WASM call
 * for decks whose construction rules cannot match — a different size rule,
 * singleton policy, or commander slot. Composed Commander formats
 * (Archenemy, Two-Headed Giant, Planechase) share Commander's exact
 * construction, so Commander-tagged decks must reach the engine instead of
 * being dropped on the format string — dropping them emptied the AI pool
 * and aborted Archenemy Commander setup with noLegalAiDecks.
 */
function sharesDeckConstruction(known: GameFormat, selected: GameFormat): boolean {
  if (known === selected) return true;
  const knownConfig = formatMetadata(known)?.default_config;
  const selectedConfig = formatMetadata(selected)?.default_config;
  if (!knownConfig || !selectedConfig) return false;
  return (
    knownConfig.singleton === selectedConfig.singleton &&
    knownConfig.command_zone === selectedConfig.command_zone &&
    knownConfig.uses_commander === selectedConfig.uses_commander &&
    knownConfig.deck_size.type === selectedConfig.deck_size.type &&
    knownConfig.deck_size.data === selectedConfig.deck_size.data
  );
}

async function legalCandidate(
  candidate: AiDeckCandidate,
  options: AiDeckCatalogOptions,
): Promise<AiDeckCandidate | null> {
  const { knownFormat } = candidate;
  if (
    knownFormat &&
    options.selectedFormat &&
    !sharesDeckConstruction(knownFormat, options.selectedFormat)
  )
    return null;

  // Precon decks MUST still pass the legality check (CR 903 + the Commander
  // Rules Committee ban list). WotC ships precons with cards that later get
  // banned (Jeweled Lotus, Mana Crypt, Dockside Extortionist in 2024+) and
  // never retroactively curates the precon lists. The previous short-circuit
  // "if precon, skip compat" let AI opponents auto-pick decks containing
  // banned cards — the engine is the rules authority, no catalog bypass.
  const result = await evaluateDeckCompatibility(candidate.deck, {
    selectedFormat: options.selectedFormat,
    selectedMatchType: options.selectedMatchType,
    // Horde survivor scans pass the picked challenge WITHOUT a format tag;
    // the engine answers the challenge's survivor verdict per candidate.
    selectedChallengeDeck: options.selectedChallengeDeck,
    universesBeyond: options.universesBeyond ?? null,
    summaryOnly: true,
  });
  if (result.selected_format_compatible !== true) return null;
  return {
    ...candidate,
    bracket: await resolveBracket(
      candidate.deck,
      candidate.declaredBracket,
      candidate.comboDeclaration,
      options.selectedFormat ?? undefined,
    ),
    coveragePct: result.coverage && result.coverage.total_unique > 0
      ? Math.round((result.coverage.supported_unique / result.coverage.total_unique) * 100)
      : candidate.coveragePct,
  };
}

/** A seat's owner-declared bracket tag and two-card-combo answer, as the engine receives them. */
export interface SeatDeclarations {
  bracket_tier: CommanderBracketTier | null;
  combo_declaration: ComboDeclaration;
}

/**
 * The declarations a seat submits for a picked candidate: always the candidate's
 * own tag and combo answer, never `bracket` (the pool-filter value) and never
 * another deck's. Every seat built from the catalog goes through here, so none
 * can pair a deck with another deck's answers.
 */
export function candidateDeclarations(candidate: AiDeckCandidate): SeatDeclarations {
  return {
    bracket_tier: bracketToEngineTier(candidate.declaredBracket),
    combo_declaration: candidate.comboDeclaration,
  };
}

/** A candidate's already-submitted deck list, paired with that same candidate's declarations. */
export function candidateSeatDeck<T extends object>(
  candidate: AiDeckCandidate,
  submitted: T,
): T & SeatDeclarations {
  return { ...submitted, ...candidateDeclarations(candidate) };
}

/** `candidateSeatDeck` for a seat whose list is submitted (printings bound) here. */
export async function submitCandidateSeatDeck(
  candidate: AiDeckCandidate,
  snapshot?: SubmissionArtSnapshot,
  requestedDeckId?: string | null,
  captureLocalSleeve?: (hashes: string[]) => void,
): Promise<SubmittedDeck<ExpandedDeck> & SeatDeclarations> {
  const { presentation, localSleeve } = candidate.id === requestedDeckId
    && candidate.source.type === "saved" && candidate.source.feedId === undefined
    ? captureAiDeckSleeve(candidate.name)
    : { presentation: {} };
  if (localSleeve) captureLocalSleeve?.(localSleeve);
  return candidateSeatDeck(candidate, await submitParsedDeck(candidate.deck, snapshot, presentation));
}

export function legacyAiDeckNameToId(name: string): string {
  return savedDeckCatalogId(name);
}

/**
 * Pure bracket filter for AI deck candidates.
 *
 * - `tier === null` — no constraint; returns all candidates unchanged.
 * - `tier !== null` — returns only candidates whose `bracket` equals `tier`.
 *   Untagged candidates (`bracket === null`) are excluded.
 */
export function filterByBracket(
  decks: AiDeckCandidate[],
  tier: CommanderBracket | null,
): AiDeckCandidate[] {
  if (tier === null) return decks;
  return decks.filter((d) => d.bracket === tier);
}

export async function buildLegalAiDeckCatalog(
  options: AiDeckCatalogOptions,
): Promise<AiDeckCatalogResult> {
  const rawCandidates = (await buildDeckCatalog()).map((candidate) => ({
    id: candidate.id,
    name: candidate.name,
    source: candidate.source,
    deck: candidate.deck,
    coveragePct: candidate.coveragePct ?? null,
    archetype: null,
    bracket: candidate.bracket ?? null,
    declaredBracket: candidate.bracket ?? null,
    comboDeclaration: candidate.comboDeclaration,
    knownFormat: candidate.knownFormat,
  }));

  // The shared engine worker owns a full card database. Issuing the complete
  // catalog at once fills its message queue with cloned deck lists before the
  // worker can service any of them, which can exhaust WebKit's process budget
  // while the setup page opens. Keep only one compatibility request in flight.
  const candidates: AiDeckCandidate[] = [];
  for (const candidate of rawCandidates) {
    const legalCandidateResult = await legalCandidate(candidate, options);
    if (legalCandidateResult !== null) candidates.push(legalCandidateResult);
  }
  return { candidates, allCandidates: rawCandidates };
}

/**
 * Trailing debounce for library-inventory rescan triggers. Mutations arrive
 * in bursts (migrations rewrite every deck at startup; feed refresh writes
 * each mirror), and each trigger would otherwise start a full sequential
 * analysis; the existing cancellation only drops their results, not their
 * engine work. One trailing run per burst keeps previews fresh without it.
 */
const LIBRARY_RESCAN_DEBOUNCE_MS = 500;

/** Deck-inventory localStorage keys: a cross-tab write to one of these changes the candidate universe. */
function isInventoryStorageKey(key: string | null | undefined): boolean {
  // Same-tab writers broadcast a plain `Event("storage")` with no `key` at all
  // (see activeGameChange.ts): it signals an active-game change, not a storage
  // mutation, so it must not trigger an inventory rescan.
  if (key === undefined) return false;
  return (
    // `clear()` reports a null key: re-read everything.
    key === null ||
    key.startsWith(STORAGE_KEY_PREFIX) ||
    key === FEED_SUBSCRIPTIONS_KEY ||
    key === FEED_DECK_ORIGINS_KEY
  );
}

export function useAiDeckCatalog({
  selectedFormat,
  selectedMatchType,
  selectedChallengeDeck,
  universesBeyond,
  enabled = true,
}: AiDeckCatalogOptions): UseAiDeckCatalogResult {
  const [result, setResult] = useState<UseAiDeckCatalogResult>({
    candidates: [],
    allCandidates: [],
    loading: enabled,
    error: null,
    requestKey: null,
  });
  // Library inventory revision: importing, deleting, adopting, or refreshing
  // decks (here, in another tab, or via cloud sync) rescans the catalog so
  // mounted previews never serve decks game start can no longer draw, or
  // hide decks it can. Folder-only changes need no rescan — grouping reacts
  // through the folder index instead.
  const [libraryRevision, setLibraryRevision] = useState(0);

  useEffect(() => {
    if (!enabled) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const scheduleRescan = () => {
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        setLibraryRevision((revision) => revision + 1);
      }, LIBRARY_RESCAN_DEBOUNCE_MS);
    };
    const onStorage = (event: StorageEvent) => {
      if (isInventoryStorageKey(event.key)) scheduleRescan();
    };
    window.addEventListener(DECKS_CHANGED_EVENT, scheduleRescan);
    window.addEventListener(PROFILE_REPLACED_EVENT, scheduleRescan);
    window.addEventListener("storage", onStorage);
    const unsubscribeRewritten = onSavedDeckRewritten(() => scheduleRescan());
    return () => {
      if (timer !== null) clearTimeout(timer);
      window.removeEventListener(DECKS_CHANGED_EVENT, scheduleRescan);
      window.removeEventListener(PROFILE_REPLACED_EVENT, scheduleRescan);
      window.removeEventListener("storage", onStorage);
      unsubscribeRewritten();
    };
  }, [enabled]);

  useEffect(() => {
    if (!enabled) return;
    const key = catalogRequestKey(
      selectedFormat,
      selectedMatchType,
      selectedChallengeDeck,
      universesBeyond,
    );
    let cancelled = false;
    setResult((current) => ({ ...current, loading: true, error: null }));
    buildLegalAiDeckCatalog({
      selectedFormat,
      selectedMatchType,
      selectedChallengeDeck,
      universesBeyond,
    })
      .then((catalog) => {
        if (!cancelled) setResult({ ...catalog, loading: false, error: null, requestKey: key });
      })
      .catch((error) => {
        if (!cancelled) {
          setResult({
            candidates: [],
            allCandidates: [],
            loading: false,
            error: error instanceof Error ? error.message : String(error),
            requestKey: key,
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedFormat, selectedMatchType, selectedChallengeDeck, universesBeyond, enabled, libraryRevision]);

  return result;
}

/**
 * Grouping-relevant source equality: `poolGroupForCandidate` routes saved
 * feed mirrors by `feedId` and feed decks by `feedId`, so a provenance-only
 * refresh (adopt a mirror, same id/bracket) must compare as changed.
 * Precon `releaseDate` is display metadata, not grouping, and is ignored.
 */
function sameCatalogSource(a: AiDeckSource, b: AiDeckSource): boolean {
  switch (a.type) {
    case "saved":
      return b.type === "saved" && (a.feedId ?? null) === (b.feedId ?? null);
    case "feed":
      return b.type === "feed" && a.feedId === b.feedId;
    case "precon":
      return b.type === "precon" && a.deckId === b.deckId && a.code === b.code;
  }
}

/**
 * Semantic equality for settled legal candidates: every preview/draw-visible
 * field. The settle bailout must be sensitive, not just stable — dropping a
 * refresh whose ids repeat but whose bracket or provenance changed serves a
 * stale legal universe, while a false "changed" only rebuilds one snapshot.
 */
function sameCatalogCandidates(a: readonly AiDeckCandidate[], b: readonly AiDeckCandidate[]): boolean {
  return (
    a.length === b.length
    && a.every(
      (candidate, index) =>
        candidate.id === b[index].id
        && candidate.bracket === b[index].bracket
        && sameComboDeclaration(candidate.comboDeclaration, b[index].comboDeclaration)
        && (candidate.knownFormat ?? null) === (b[index].knownFormat ?? null)
        && (candidate.coveragePct ?? null) === (b[index].coveragePct ?? null)
        && sameCatalogSource(candidate.source, b[index].source),
    )
  );
}

/** Semantic equality for the raw toggle universe: membership plus grouping. */
function sameRawCandidates(a: readonly AiDeckCandidate[], b: readonly AiDeckCandidate[]): boolean {
  return (
    a.length === b.length
    && a.every(
      (candidate, index) =>
        candidate.id === b[index].id
        && candidate.bracket === b[index].bracket
        && sameCatalogSource(candidate.source, b[index].source),
    )
  );
}

/**
 * Last settled catalog for the human pool, bound to the request that produced
 * it. A library-inventory rescan flips `loading` back on, and the deferred
 * preview must keep showing the previous legal universe until the fresh one
 * lands (not flash back to the display universe) — but only within the same
 * format/match request. After the parameters change, the previous production
 * (or a failed new request) must never surface as the current legal snapshot,
 * so the settled value is exposed only while its producing key matches
 * `currentRequestKey`. Updates bail out on equal content rather than identity:
 * callers may pass a freshly-built result object every render, and an
 * unconditional set would loop against that.
 */
export function useSettledAiCatalog(
  catalog: UseAiDeckCatalogResult,
  currentRequestKey: string,
): AiDeckCatalogResult | undefined {
  const [settled, setSettled] = useState<{ key: string; result: AiDeckCatalogResult } | undefined>(
    undefined,
  );
  useEffect(() => {
    if (catalog.loading || catalog.error !== null || catalog.requestKey == null) return;
    const producedKey = catalog.requestKey;
    const produced: AiDeckCatalogResult = {
      candidates: catalog.candidates,
      allCandidates: catalog.allCandidates,
    };
    setSettled((prev) => {
      if (
        prev !== undefined
        && prev.key === producedKey
        && sameCatalogCandidates(prev.result.candidates, produced.candidates)
        && sameRawCandidates(prev.result.allCandidates, produced.allCandidates)
      ) {
        return prev;
      }
      return { key: producedKey, result: produced };
    });
  }, [catalog]);
  return settled !== undefined && settled.key === currentRequestKey ? settled.result : undefined;
}
