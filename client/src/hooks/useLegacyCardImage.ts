import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  CARD_BACK_URL,
  fetchCardImageAsset,
  fetchCardImageAssetByOracleId,
  fetchTokenImageAssetByRef,
  fetchTokenImageUrl,
  deriveImageUrl,
  findPrintingById,
  getCardPrintings,
  isCardImageFlipLayoutSync,
  isCardImageRotatedSync,
  isLocaleArtReady,
  imageUrlSize,
  loadLocaleArt,
  loadScryfallData,
  resolveFaceIndexSync,
  resolveOracleIdSync,
  resolvePrintingImageUrl,
} from "../services/scryfall.ts";
import { ownTokenArt } from "../services/ownTokenArt.ts";
import type { ImageSize, PrintingEntry, TokenSearchFilters } from "../services/scryfall.ts";
import type { CardImageAsset } from "../services/scryfall.ts";
import { applyChain } from "../services/artSelection.ts";
import {
  decodeTokenFilterKeywords,
  encodeTokenFilterKeywords,
} from "../services/cardImageLookup.ts";
import type { TokenImageRef } from "../adapter/types.ts";
import {
  cardBackCandidate,
  cardCandidateGroups,
  exactTokenFaceGroups,
  semanticCardCandidateGroups,
  tokenCandidateGroups,
} from "../services/visualPacks/candidateKeys.ts";
import type { VisualVariant } from "../services/visualPacks/candidateKeys.ts";
import type { VisualCandidateGroup } from "../services/visualPacks/repository.ts";
import { visualPackRepository } from "../services/visualPacks/repository.ts";
import type {
  CandidateKey,
  CardImageSource,
  ImageRungs,
  VisualImageRung,
} from "../services/visualPacks/types.ts";
import { packId } from "../services/visualPacks/types.ts";
import { getEffectiveOffline, useEffectiveOffline } from "../stores/connectivityStore.ts";
import { usePreferencesStore, registerStrategyCacheClearFn } from "../stores/preferencesStore.ts";
import type { ArtChainEntry } from "../stores/preferencesStore.ts";
import { useFixedVisualImage } from "./useFixedVisualImage.ts";
import { nextImageSourceIndex } from "./imageSourceLadder.ts";

export interface SourcePrinting {
  setCode: string;
  collectorNumber: string;
}

interface UseCardImageOptions {
  size?: "small" | "normal" | "large" | "art_crop";
  faceIndex?: number;
  isToken?: boolean;
  /** A token whose picture reference is authoritative (the engine's log row):
   *  resolve only that reference, never a name or shape search. */
  exactTokenImage?: boolean;
  tokenFilters?: TokenSearchFilters;
  tokenImageRef?: TokenImageRef | null;
  /** Canonical lookup id from `printed_ref.oracle_id`. When provided, the
   * Scryfall service resolves the image by oracle id (preferred) and
   * `cardName`/`faceIndex` are used only as cache-key disambiguators and
   * `aria-label`/diagnostic context. Battlefield call sites should set this. */
  oracleId?: string;
  /** Companion to `oracleId` — the engine-reported face name selects which
   * Scryfall `card_faces` entry to render. */
  faceName?: string;
  /** When set, resolves the image from this specific Scryfall printing ID
   * instead of using the default/strategy resolution. Used by the printing
   * picker to preview a specific printing's art. Requires `oracleId` to
   * look up the printings list. */
  scryfallId?: string;
  /** Source printing context from a draft pack or imported deck list. When no
   * explicit art rule applies, this set+collector pair is matched against the
   * printings list before falling back to default Scryfall art. If the art
   * chain contains a `source_printing` entry, the chain controls priority. */
  sourcePrinting?: SourcePrinting;
}

interface UseCardImageResult {
  src: string | null;
  isLoading: boolean;
  isRotated: boolean;
  /** True for Kamigawa-style flip cards (`layout: "flip"`), whose alternate half
   *  is the same image rotated 180°. The preview uses this to enable Ctrl-spin. */
  isFlip: boolean;
  source?: CardImageSource | null;
  rungs?: ImageRungs;
  advanceFailedSource?(failedSrc: string): void;
  /**
   * Discards this card's cached art, failed sources included, and resolves it
   * again, for every surface showing the card. Nothing calls it but the
   * player's tap. Absent without an oracle id. Offline, present only when this
   * request recorded a failed source or `cardArtFailed` is set; owner art
   * (`useCardImage`'s owner-printing overlay) applies that rule online too.
   */
  reload?(): void;
  /**
   * True while some surface of this card shows no art because its art failed
   * to load. Surfaces ask for different image sizes, so a battlefield tile's
   * failure never reaches a preview's own request; this lets the preview offer
   * the reload anyway.
   */
  cardArtFailed?: boolean;
  /**
   * The card's oracle id while this result shows no art because its art failed
   * to load. `useCardImage` counts the surface toward `cardArtFailed` with it,
   * for the result it actually returns.
   */
  failedArtOracleId?: string;
}

export interface UseCardBackImageResult {
  src: string | null;
  isLoading: boolean;
  source?: CardImageSource | null;
  advanceFailedSource?(failedSrc: string): void;
}

interface MemoryCacheEntry {
  promise: Promise<CardImageAsset | null> | null;
  refCount: number;
  asset: CardImageAsset | null;
}

interface RemoteContinuation {
  generation: string;
  promise: Promise<void> | null;
  settled: boolean;
  start: (() => Promise<void>) | null;
}

interface ResolvedPresentationCacheEntry {
  readonly invalidationScope: string;
  readonly src: string | null;
  readonly sources: CardImageSource[];
  readonly sourceIndex: number;
  readonly failedSourceValues: readonly string[];
  readonly isRotated: boolean;
  readonly isFlip: boolean;
  readonly isLoading: boolean;
  readonly settled: boolean;
}

export class BoundedCache<K, V> {
  private readonly values = new Map<K, V>();

  constructor(private readonly limit: number) {}

  get(key: K): V | undefined {
    const value = this.values.get(key);
    if (value === undefined) return undefined;
    this.values.delete(key);
    this.values.set(key, value);
    return value;
  }

  set(key: K, value: V): void {
    this.values.delete(key);
    this.values.set(key, value);
    while (this.values.size > this.limit) {
      const oldest = this.values.keys().next();
      if (oldest.done) return;
      this.values.delete(oldest.value);
    }
  }

  delete(key: K): boolean {
    return this.values.delete(key);
  }

  clear(): void {
    this.values.clear();
  }

  entries(): IterableIterator<[K, V]> {
    return this.values.entries();
  }
}

const PRESENTATION_CACHE_LIMIT = 256;
const resolvedPresentationCache = new BoundedCache<string, ResolvedPresentationCacheEntry>(PRESENTATION_CACHE_LIMIT);
const stablePresentationCache = new BoundedCache<string, string>(PRESENTATION_CACHE_LIMIT);
let globalArtInvalidationGeneration = 0;
const cardArtInvalidationGenerations = new BoundedCache<string, number>(PRESENTATION_CACHE_LIMIT);
// The player's reloads per card (#11008). A printings fetch invalidates a card
// too, but never moves this count, so the owner overlay, which keys on it,
// restarts only for a reload. Unbounded on purpose: a count evicted back to 0
// could rebuild a key whose cached failure predates the reload. It holds one
// number per card the player has reloaded.
const cardArtReloadCounts = new Map<string, number>();
// How many mounted surfaces of each card show no art because their art failed
// to load (#11008). Each surface holds its count only while what it shows is in
// that state, so a reload, a re-key, owner art arriving or an unmount releases
// it.
const failedArtSurfaceCounts = new Map<string, number>();

function dispatchArtCacheEvent(detail?: string): void {
  if (detail === undefined) {
    globalArtInvalidationGeneration += 1;
    resolvedPresentationCache.clear();
  } else {
    cardArtInvalidationGenerations.set(detail, (cardArtInvalidationGenerations.get(detail) ?? 0) + 1);
    for (const [key, presentation] of resolvedPresentationCache.entries()) {
      if (presentation.invalidationScope === detail) resolvedPresentationCache.delete(key);
    }
  }
  artCacheEvents.dispatchEvent(detail === undefined
    ? new Event("update")
    : new CustomEvent("update", { detail }));
}

/**
 * The player's tap to reload one card's art. It counts the reload for the owner
 * overlay, then sends the per-card invalidation a finished printings fetch
 * sends, which moves the card's request keys and drops its cached
 * presentations, failed sources included.
 */
function reloadCardArt(oracleId: string): void {
  cardArtReloadCounts.set(oracleId, (cardArtReloadCounts.get(oracleId) ?? 0) + 1);
  dispatchArtCacheEvent(oracleId);
}

/**
 * Counts one surface of `oracleId` as showing no art after its art failed to
 * load, until the returned release is called. Listeners hear a "failure" event
 * when the card's first surface fails and when its last one is released.
 */
export function holdFailedCardArt(oracleId: string): () => void {
  const held = failedArtSurfaceCounts.get(oracleId) ?? 0;
  failedArtSurfaceCounts.set(oracleId, held + 1);
  if (held === 0) artCacheEvents.dispatchEvent(new CustomEvent("failure", { detail: oracleId }));
  return () => {
    const remaining = (failedArtSurfaceCounts.get(oracleId) ?? 1) - 1;
    if (remaining > 0) {
      failedArtSurfaceCounts.set(oracleId, remaining);
      return;
    }
    failedArtSurfaceCounts.delete(oracleId);
    artCacheEvents.dispatchEvent(new CustomEvent("failure", { detail: oracleId }));
  };
}

function cacheResolvedPresentation(
  requestKey: string,
  presentation: ResolvedPresentationCacheEntry,
): void {
  resolvedPresentationCache.set(requestKey, presentation);
}

function cacheStablePresentation(presentationKey: string, src: string | null): void {
  if (src !== null) stablePresentationCache.set(presentationKey, src);
}

function remoteRungs(src: string, size: ImageSize): ImageRungs | undefined {
  return size === "art_crop" || imageUrlSize(src) === null
    ? undefined
    : { small: deriveImageUrl(src, "small"), normal: deriveImageUrl(src, "normal") };
}

function remoteAsset(
  src: string,
  size: ImageSize,
  semantic: CardImageAsset["semantic"],
  isRotated: boolean,
): CardImageAsset {
  const rungs = remoteRungs(src, size);
  return { src, isRotated, rungs, source: { kind: "remote", src, rungs }, semantic };
}

function metadataRepositoryGroups(
  asset: CardImageAsset,
  size: ImageSize,
  cardName: string,
  faceName: string,
  language: string,
  isToken: boolean,
  tokenImageRef: TokenImageRef | null,
) {
  if (isToken && size === "art_crop") return [];
  const requestedRung: VisualImageRung | "large" = size;
  try {
    const build = (rung: VisualImageRung | "large") => isToken
      ? tokenCandidateGroups({
          scryfallId: tokenImageRef?.scryfall_id || undefined,
          oracleId: tokenImageRef?.scryfall_oracle_id || undefined,
          faceName: tokenImageRef?.face_name || undefined,
          presetId: tokenImageRef?.preset_id || undefined,
          faceIndex: asset.semantic.faceIndex,
          rung: rung === "art_crop" ? "normal" : rung,
        })
      : cardCandidateGroups({
          language: language === "en" ? undefined : language,
          englishPrintingId: asset.semantic.englishPrintingId,
          oracleId: asset.semantic.oracleId,
          localizedAliases: [cardName, faceName].filter(Boolean),
          englishAliases: [cardName, faceName].filter(Boolean),
          oracleAliases: [cardName, faceName].filter(Boolean),
          faceIndex: asset.semantic.faceIndex,
          variant: size === "art_crop" ? "art_crop" : "full_card",
          rung,
        });
    const requested = build(requestedRung);
    if (size === "art_crop") {
      return requested.map((group) => ({ requested: group.keys }));
    }
    const small = build("small");
    const normal = build("normal");
    return requested.map((group, index) => ({
      requested: group.keys,
      small: small[index]?.keys,
      normal: normal[index]?.keys,
    }));
  } catch {
    return [];
  }
}

function localCandidateGroups(
  size: ImageSize,
  language: string,
  cardName: string,
  faceName: string,
  resolvedOracleId: string,
  resolvedFaceIndex: number,
  isToken: boolean,
  tokenImageRef: TokenImageRef | null,
  explicitPrintingId: string,
  sourcePrinting: SourcePrinting | undefined,
  exactTokenImage: boolean,
): VisualCandidateGroup[] {
  if (isToken && size === "art_crop" && !exactTokenImage) return [];
  const requestedRung: VisualImageRung | "large" = size;
  const variant: VisualVariant = size === "art_crop" ? "art_crop" : "full_card";
  const groupsWithRungs = (
    build: (rung: VisualImageRung | "large") => Array<{ keys: CandidateKey[] }>,
    options?: Pick<VisualCandidateGroup, "packId" | "requireUnambiguousAsset">,
  ): VisualCandidateGroup[] => {
    try {
      const requested = build(requestedRung);
      if (size === "art_crop") {
        return requested.map((group) => ({ requested: group.keys, ...options }));
      }
      const small = build("small");
      const normal = build("normal");
      return requested.map((group, index) => ({
        requested: group.keys,
        small: small[index]?.keys,
        normal: normal[index]?.keys,
        ...options,
      }));
    } catch {
      return [];
    }
  };
  const exactCardGroups = (printingId: string, includeLocalized = true) => groupsWithRungs((rung) =>
    cardCandidateGroups({
      language: includeLocalized && language !== "en" ? language : undefined,
      englishPrintingId: printingId,
      faceIndex: resolvedFaceIndex,
      variant,
      rung,
    }));
  if (isToken) {
    const exact = tokenImageRef?.scryfall_id ? exactCardGroups(tokenImageRef.scryfall_id, false) : [];
    if (exactTokenImage) {
      return tokenImageRef ? [...exact, ...exactTokenFaceGroups(tokenImageRef, cardName, resolvedFaceIndex)] : [];
    }
    const reference = groupsWithRungs((rung) => tokenCandidateGroups({
      scryfallId: tokenImageRef?.scryfall_id || undefined,
      oracleId: tokenImageRef?.scryfall_oracle_id || undefined,
      faceName: tokenImageRef?.face_name || undefined,
      faceIndex: resolvedFaceIndex,
      rung: rung === "art_crop" ? "normal" : rung,
    }).slice(0, 1));
    const preset = tokenImageRef?.preset_id
      ? groupsWithRungs((rung) => tokenCandidateGroups({
          presetId: tokenImageRef.preset_id,
          faceIndex: resolvedFaceIndex,
          rung: rung === "art_crop" ? "normal" : rung,
        }).slice(-1))
      : [];
    const tokenFaceName = tokenImageRef?.face_name || faceName || cardName;
    const tokenOracleId = tokenImageRef?.scryfall_oracle_id;
    const oracle = tokenOracleId
      ? groupsWithRungs((rung) => semanticCardCandidateGroups({
          cardName: tokenFaceName,
          faceName: tokenFaceName,
          variant: "full_card",
          oracleId: tokenOracleId.toLowerCase(),
        rung,
      }).slice(0, 1), { requireUnambiguousAsset: true })
      : [];
    const name = tokenFaceName
      ? groupsWithRungs((rung) => semanticCardCandidateGroups({
          cardName: tokenFaceName,
          faceName: tokenFaceName,
          variant: "full_card",
          rung,
        }).slice(-1), { requireUnambiguousAsset: true })
      : [];
    return [...exact, ...reference, ...preset, ...oracle, ...name];
  }

  const exact = explicitPrintingId ? exactCardGroups(explicitPrintingId) : [];
  const semanticIntent = { cardName, faceName: faceName || cardName, variant };
  const source = sourcePrinting?.setCode && sourcePrinting.collectorNumber
    ? groupsWithRungs((rung) => semanticCardCandidateGroups({
        ...semanticIntent,
        sourceSetCode: sourcePrinting.setCode,
        sourceCollectorNumber: sourcePrinting.collectorNumber,
        rung,
      }).slice(0, 1), { packId: packId("deck_library") })
    : [];
  const oracle = resolvedOracleId
    ? groupsWithRungs((rung) => semanticCardCandidateGroups({
        ...semanticIntent,
        oracleId: resolvedOracleId.toLowerCase(),
        rung,
      }).slice(0, 1), { packId: packId("deck_library") })
    : [];
  const name = groupsWithRungs((rung) => semanticCardCandidateGroups({
    ...semanticIntent,
    rung,
  }).slice(-1), { packId: packId("deck_library") });
  return [...exact, ...source, ...oracle, ...name];
}

const imageRequestCache = new Map<string, MemoryCacheEntry>();

const strategyCacheMap = new Map<string, PrintingEntry>();
const printingsCacheMap = new Map<string, PrintingEntry[]>();
const strategyInflight = new Set<string>();
const artCacheEvents = new EventTarget();
/**
 * Oracle IDs we've already checked and found to have no printings in
 * `scryfall-printings.json`. Without this negative cache, every render of a
 * deck tile whose representative card is missing from the printings catalog
 * (tokens, name mismatches, newly-released cards not yet in the cached JSON)
 * spin-loops: cache miss → background fetch returns [] → dispatch update
 * event → tile re-renders → cache still missing → fetch again, forever. The
 * empty-result case must short-circuit subsequent calls just like a positive
 * cache hit does. Profile recording confirmed 30+ tiles updating per commit
 * across 670 commits — one missing oracleId per tile is enough to stall the
 * deck-select screen.
 */
const printingsNegativeCache = new Set<string>();

/**
 * Oracle IDs where `printings.length > 0` but `applyChain` returned `null` —
 * the card has printings, but none match the user's current art-chain
 * preferences (e.g., user prefers borderless but no borderless exists).
 * Without this set, render-time misses on `strategyCacheMap` re-trigger
 * `resolveStrategyInBackground` → cached fetch returns instantly → dispatch
 * `update` event → `setArtCacheTick(+1)` → re-render → re-fetch loop at
 * ~70 Hz. Distinct from `printingsNegativeCache` which covers
 * `printings.length === 0` (no printings at all). Cleared together when art
 * preferences change.
 */
const strategyNoWinnerCache = new Set<string>();

registerStrategyCacheClearFn(() => {
  strategyCacheMap.clear();
  strategyInflight.clear();
  printingsNegativeCache.clear();
  strategyNoWinnerCache.clear();
});

/**
 * (language, oracle) pairs whose locale art is being read. Same anti-spin-loop
 * discipline as `strategyInflight`: without it, every render before the shard
 * lands would start another read. A failed read cannot loop either: nothing is
 * dispatched unless the oracle's art became ready, so a failure leaves the
 * request key pending without a re-render, and the card's next request asks
 * again.
 */
const localeArtInflight = new Set<string>();

/**
 * Read the active language's art for one oracle, then send that oracle's
 * art-cache event, the per-card invalidation a printings fetch sends.
 * `oracleId` is the hook's resolved oracle id as given. An unresolved card
 * (`""`) still moves the service's language latch but dispatches nothing,
 * because the subscription treats an empty detail as a global invalidation.
 *
 * A pair already in flight still calls `loadLocaleArt`, for its synchronous
 * language latch: after de → fr → de with the de read still in flight, the
 * latch must move back to de now, or the shared read is discarded as
 * superseded and fr art renders under a de UI. That call joins the shared read
 * (single-flight per shard) and chains nothing; the in-flight request's
 * completion sends the oracle's event.
 */
function loadLocaleArtInBackground(lang: string, oracleId: string): void {
  if (isLocaleArtReady(lang, oracleId)) return;
  const key = JSON.stringify([lang, oracleId]);
  if (localeArtInflight.has(key)) {
    void loadLocaleArt(lang, oracleId);
    return;
  }
  localeArtInflight.add(key);
  loadLocaleArt(lang, oracleId)
    .then(() => {
      localeArtInflight.delete(key);
      if (oracleId && isLocaleArtReady(lang, oracleId)) dispatchArtCacheEvent(oracleId);
    })
    .catch(() => {
      localeArtInflight.delete(key);
    });
}

/**
 * Request-key component for a resolved image URL: whether the oracle's art in
 * `lang` was resident when the URL was produced. Before the oracle's shard
 * arrives the card legitimately resolves without its art (English on the
 * synchronous paths), and caching that under a ready key would let a later
 * request reuse it. It belongs to the request key only: the presentation key
 * carries the language, so the shard's arrival (which also bumps the oracle's
 * invalidation generation through its art-cache event) moves the request key
 * but never the presentation, and the surface keeps its last good art while it
 * re-resolves.
 */
function localeArtCacheKey(lang: string, oracleId: string): string {
  return isLocaleArtReady(lang, oracleId) ? lang : `${lang}:pending`;
}

/**
 * One card's art reloads, for art resolved outside `useCardImage`'s own caches
 * (the owner-printing overlay). `count` moves only when the player reloads the
 * card, so a key built on it drops that cache's failed sources then and at no
 * other time. `failed` is the card's `cardArtFailed`, read under this oracle
 * id. The caller re-renders when the card is invalidated or its `failed`
 * changes. `reload` reloads the card for every surface showing it. An empty
 * oracle id subscribes to nothing and has no reload.
 */
export function useCardArtReload(oracleId: string) {
  const [, rerenderForReload] = useState(0);

  useEffect(() => {
    if (!oracleId) return undefined;
    const handler = (event: Event) => {
      if ((event as CustomEvent<string>).detail !== oracleId) return;
      rerenderForReload((tick) => tick + 1);
    };
    // "failure" events keep `failed` current for this card.
    artCacheEvents.addEventListener("update", handler);
    artCacheEvents.addEventListener("failure", handler);
    return () => {
      artCacheEvents.removeEventListener("update", handler);
      artCacheEvents.removeEventListener("failure", handler);
    };
  }, [oracleId]);

  const reload = useMemo(
    () => (oracleId ? () => reloadCardArt(oracleId) : undefined),
    [oracleId],
  );

  return {
    count: cardArtReloadCounts.get(oracleId) ?? 0,
    failed: oracleId !== "" && failedArtSurfaceCounts.has(oracleId),
    reload,
  } as const;
}

function resolveStrategyInBackground(oracleId: string, chain: ArtChainEntry[]): void {
  if (strategyInflight.has(oracleId)) return;
  if (printingsNegativeCache.has(oracleId)) return;
  // Already determined the chain produces no winner for this oracleId; refetching
  // would land back here and dispatch another update event, looping the consumer.
  if (strategyNoWinnerCache.has(oracleId)) return;
  strategyInflight.add(oracleId);

  getCardPrintings(oracleId).then((printings) => {
    if (printings.length > 0) {
      printingsCacheMap.set(oracleId, printings);
      const winner = applyChain(chain, printings);
      if (winner) {
        strategyCacheMap.set(oracleId, winner);
      } else {
        // Printings exist but the chain matched nothing — remember that so the
        // next render's strategyCacheMap miss does not re-enter the fetch loop.
        strategyNoWinnerCache.add(oracleId);
      }
    } else {
      printingsNegativeCache.add(oracleId);
    }
    strategyInflight.delete(oracleId);
    dispatchArtCacheEvent(oracleId);
  }).catch(() => {
    strategyInflight.delete(oracleId);
  });
}

function loadPrintingsInBackground(oracleId: string): void {
  if (strategyInflight.has(oracleId)) return;
  if (printingsNegativeCache.has(oracleId)) return;
  strategyInflight.add(oracleId);

  getCardPrintings(oracleId).then((printings) => {
    if (printings.length > 0) {
      printingsCacheMap.set(oracleId, printings);
    } else {
      printingsNegativeCache.add(oracleId);
    }
    strategyInflight.delete(oracleId);
    dispatchArtCacheEvent(oracleId);
  }).catch(() => {
    strategyInflight.delete(oracleId);
  });
}

function resolveOverrideUrl(
  oracleId: string,
  scryfallId: string,
  faceIndex: number,
  size: ImageSize,
): string | null {
  const cached = printingsCacheMap.get(oracleId);
  if (cached) {
    const entry = findPrintingById(cached, scryfallId);
    return entry ? resolvePrintingImageUrl(entry, faceIndex, size, oracleId) : null;
  }
  if (printingsNegativeCache.has(oracleId)) return null;

  getCardPrintings(oracleId).then((printings) => {
    if (printings.length > 0) {
      printingsCacheMap.set(oracleId, printings);
      dispatchArtCacheEvent(oracleId);
    } else {
      printingsNegativeCache.add(oracleId);
    }
  }).catch(() => {});

  return null;
}

function resolveSourcePrintingUrl(
  oracleId: string,
  source: SourcePrinting,
  faceIndex: number,
  size: ImageSize,
): string | null {
  const cached = printingsCacheMap.get(oracleId);
  if (cached) {
    const setLower = source.setCode.toLowerCase();
    const entry = cached.find((p) => p.set === setLower && p.collector_number === source.collectorNumber);
    return entry ? resolvePrintingImageUrl(entry, faceIndex, size, oracleId) : null;
  }

  loadPrintingsInBackground(oracleId);
  return null;
}

function imagePresentationKey(
  cardName: string,
  size: string,
  faceIndex: number,
  isToken: boolean,
  filterPower: number | null,
  filterToughness: number | null,
  filterColors: string,
  filterSubtypes: string,
  filterHasAbilities: boolean | null,
  filterKeywords: string,
  tokenImageRefKey: string,
  oracleId: string,
  faceName: string,
  resolvedOracleId: string,
  resolvedFaceIndex: number,
  // `imageRequestCache` stores the FINAL resolved URL, which differs per
  // language once localized art is applied — so the language belongs in the
  // key. The printing-selection caches (`strategyCacheMap`, `printingsCacheMap`)
  // stay language-neutral on purpose: which printing wins is a function of the
  // user's art preferences, not of their language.
  language: string,
  sourcePrinting: SourcePrinting | undefined,
  explicitPrintingId: string,
  artChainKey: string,
  effectiveOffline: boolean,
  exactTokenImage: boolean,
): string {
  return [
    oracleId || cardName,
    cardName,
    oracleId ? faceName : String(faceIndex),
    resolvedOracleId,
    String(resolvedFaceIndex),
    size,
    isToken ? "token" : "card",
    exactTokenImage ? "exact-token" : "",
    filterPower ?? "",
    filterToughness ?? "",
    filterColors,
    filterSubtypes,
    String(filterHasAbilities),
    filterKeywords,
    tokenImageRefKey,
    language,
    sourcePrinting ? `${sourcePrinting.setCode.toLowerCase()}:${sourcePrinting.collectorNumber}` : "",
    explicitPrintingId,
    artChainKey,
    String(effectiveOffline),
  ].join("|");
}

function imageRequestKey(
  cardName: string,
  size: string,
  faceIndex: number,
  isToken: boolean,
  filterPower: number | null,
  filterToughness: number | null,
  filterColors: string,
  filterSubtypes: string,
  filterHasAbilities: boolean | null,
  filterKeywords: string,
  tokenImageRefKey: string,
  oracleId: string,
  faceName: string,
  resolvedOracleId: string,
  resolvedFaceIndex: number,
  language: string,
  repositoryRevision: string,
  sourcePrinting: SourcePrinting | undefined,
  explicitPrintingId: string,
  artChainKey: string,
  effectiveOffline: boolean,
  artLocaleKey: string,
  invalidationGeneration: string,
  exactTokenImage: boolean,
): string {
  return `${imagePresentationKey(
    cardName,
    size,
    faceIndex,
    isToken,
    filterPower,
    filterToughness,
    filterColors,
    filterSubtypes,
    filterHasAbilities,
    filterKeywords,
    tokenImageRefKey,
    oracleId,
    faceName,
    resolvedOracleId,
    resolvedFaceIndex,
    language,
    sourcePrinting,
    explicitPrintingId,
    artChainKey,
    effectiveOffline,
    exactTokenImage,
  )}|${repositoryRevision}|${artLocaleKey}|${invalidationGeneration}`;
}

function releaseCachedImageSrc(key: string): void {
  const entry = imageRequestCache.get(key);
  if (!entry) return;
  entry.refCount = Math.max(0, entry.refCount - 1);
  if (entry.refCount === 0 && !entry.promise) {
    imageRequestCache.delete(key);
  }
}

async function acquireCachedImageSrc(
  key: string,
  cardName: string,
  size: "small" | "normal" | "large" | "art_crop",
  faceIndex: number,
  isToken: boolean,
  filterPower: number | null,
  filterToughness: number | null,
  filterColors: string,
  filterSubtypes: string,
  filterHasAbilities: boolean | null,
  filterKeywords: string,
  tokenImageRef: TokenImageRef | null,
  oracleId: string,
  faceName: string,
  sourcePrinting: SourcePrinting | undefined,
  exactTokenImage: boolean,
): Promise<CardImageAsset | null> {
  const existing = imageRequestCache.get(key);
  if (existing) {
    existing.refCount += 1;
    if (existing.asset !== null) return existing.asset;
    if (existing.promise) return existing.promise;
  }

  const entry: MemoryCacheEntry = {
    promise: null,
    refCount: 1,
    asset: null,
  };
  imageRequestCache.set(key, entry);

  entry.promise = (async () => {
    let asset: CardImageAsset;
    if (isToken) {
      let remoteSrc: string | null = null;
      let resolvedFaceIndex = faceIndex;
      if (tokenImageRef) {
        try {
          const tokenAsset = await fetchTokenImageAssetByRef(tokenImageRef, size, exactTokenImage ? cardName : undefined);
          if (tokenAsset && (!exactTokenImage || tokenAsset.faceIndex === faceIndex)) {
            remoteSrc = tokenAsset.src;
            resolvedFaceIndex = tokenAsset.faceIndex;
          }
        } catch {
          remoteSrc = null;
        }
      }
      if (!remoteSrc) {
        if (exactTokenImage) {
          imageRequestCache.delete(key);
          return null;
        }
        remoteSrc = await fetchTokenImageUrl(cardName, size, {
          power: filterPower,
          toughness: filterToughness,
          colors: filterColors ? filterColors.split(",") : undefined,
          subtypes: filterSubtypes ? filterSubtypes.split(",") : undefined,
          hasAbilities: filterHasAbilities ?? undefined,
          keywords: filterKeywords
            ? decodeTokenFilterKeywords(filterKeywords)
            : undefined,
        }).catch((error: unknown) => {
          const own = ownTokenArt(cardName, filterPower, filterHasAbilities);
          if (!own) throw error;
          return own;
        });
      }
      asset = remoteAsset(
        remoteSrc,
        size,
        {
          oracleId: tokenImageRef?.scryfall_oracle_id?.toLowerCase() || undefined,
          faceIndex: resolvedFaceIndex,
          alias: cardName.toLowerCase().normalize("NFC"),
        },
        false,
      );
    } else if (oracleId) {
      asset = await fetchCardImageAssetByOracleId(oracleId, faceName, size);
    } else {
      asset = await fetchCardImageAsset(cardName, faceIndex, size);
    }
    if (sourcePrinting && asset.semantic.oracleId) {
      const printings = await getCardPrintings(asset.semantic.oracleId);
      printingsCacheMap.set(asset.semantic.oracleId, printings);
      const source = printings.find((printing) =>
        printing.set === sourcePrinting.setCode.toLowerCase()
        && printing.collector_number === sourcePrinting.collectorNumber);
      const sourceUrl = source && resolvePrintingImageUrl(source, asset.semantic.faceIndex, size, asset.semantic.oracleId);
      if (sourceUrl) {
        asset = remoteAsset(sourceUrl, size, {
          ...asset.semantic,
          englishPrintingId: source.id.toLowerCase(),
        }, asset.isRotated);
      }
    }
    entry.asset = asset;
    entry.promise = null;
    if (entry.refCount === 0) {
      imageRequestCache.delete(key);
    }
    return asset;
  })().catch(() => {
    imageRequestCache.delete(key);
    return null;
  });

  return entry.promise;
}

export function useCardImage(
  cardName: string,
  options?: UseCardImageOptions,
): UseCardImageResult {
  const size = options?.size ?? "normal";
  const faceIndex = options?.faceIndex ?? 0;
  const isToken = options?.isToken ?? false;
  const exactTokenImage = options?.exactTokenImage ?? false;
  const tokenFilters = options?.tokenFilters;
  const tokenImageRef = options?.tokenImageRef ?? null;
  const tokenImageRefKey = tokenImageRef
    ? [
        tokenImageRef.scryfall_id,
        tokenImageRef.scryfall_oracle_id ?? "",
        tokenImageRef.face_name ?? "",
        tokenImageRef.preset_id ?? "",
      ].join(":")
    : "";
  // Stabilize the token ref's identity to tokenImageRefKey. fetchTokenImageAssetByRef
  // reads the Scryfall identity while the visual-pack candidate also reads the
  // preset identity. All four axes are captured by the key, so a caller passing
  // a fresh inline {scryfall_id,...} object on every render
  // would otherwise re-fire the image-load effect (release + refetch the cached
  // src) for an unchanged image. exhaustive-deps can't see that the key fully
  // captures the object, so the disable is scoped to this one line rather than
  // blinding the dependency check on the large effect below.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const stableTokenImageRef = useMemo(() => tokenImageRef, [tokenImageRefKey]);
  // A token ref is only a pointer when it names a printing: with BOTH ids
  // empty there is nothing to resolve, so such a ref must not hold the
  // empty-name guards open — the request would fall through to a
  // `fetchTokenImageUrl("")` junk search. Our face-down markers carry only an
  // oracle id (empty `scryfall_id`), so either id keeps the guard open.
  const resolvableTokenImageRef =
    stableTokenImageRef &&
    (stableTokenImageRef.scryfall_id || stableTokenImageRef.scryfall_oracle_id)
      ? stableTokenImageRef
      : null;
  const oracleId = options?.oracleId ?? "";
  const faceName = options?.faceName ?? "";
  const scryfallId = options?.scryfallId ?? "";
  const sourcePrinting = options?.sourcePrinting;
  const sourcePrintingKey = sourcePrinting
    ? `${sourcePrinting.setCode.toLowerCase()}:${sourcePrinting.collectorNumber}`
    : "";
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const stableSourcePrinting = useMemo(() => sourcePrinting, [sourcePrintingKey]);
  const filterPower = tokenFilters?.power ?? null;
  const filterToughness = tokenFilters?.toughness ?? null;
  const filterSubtypes = tokenFilters?.subtypes?.join(",") ?? "";
  const filterColors = tokenFilters?.colors?.join(",") ?? "";
  const filterHasAbilities = tokenFilters?.hasAbilities ?? null;
  // JSON codec (not comma-joined): an `Unknown` keyword payload is an
  // arbitrary string that may itself contain commas.
  const filterKeywords = tokenFilters?.keywords
    ? encodeTokenFilterKeywords(tokenFilters.keywords)
    : "";

  const artOverrides = usePreferencesStore((s) => s.artOverrides);
  const artChain = usePreferencesStore((s) => s.artChain);
  const effectiveOffline = useEffectiveOffline();
  // Card art follows the UI language: the printing the user chose is kept, and
  // only its image is swapped for the same printing in their language. Cards
  // with no localized sibling keep their English art.
  const language = usePreferencesStore((s) => s.language);

  const [src, setSrc] = useState<string | null>(null);
  const [isRotated, setIsRotated] = useState(false);
  const [isFlip, setIsFlip] = useState(false);
  const [isLoading, setIsLoading] = useState(true);
  const [stateRequestKey, setStateRequestKey] = useState<string | null>(null);
  const [sources, setSources] = useState<CardImageSource[]>([]);
  const [sourceIndex, setSourceIndex] = useState(0);
  const [repositoryRevision, setRepositoryRevision] = useState(
    visualPackRepository.currentRevision(),
  );
  const failedSources = useRef<{ generation: string; values: Set<string> }>({
    generation: "",
    values: new Set(),
  });
  const [, rerenderForMetadata] = useState(0);
  const remoteContinuation = useRef<RemoteContinuation>({
    generation: "",
    promise: null,
    settled: true,
    start: null,
  });

  const resolvedOracleId = oracleId || resolveOracleIdSync(cardName) || "";
  const artLocaleKey = localeArtCacheKey(language, resolvedOracleId);

  // Scope the cache subscription to this hook's oracleId so a background
  // printings fetch for card A doesn't force re-renders on every other deck
  // tile mounted with `useCardImage`. With ~100 deck tiles on the deck-select
  // screen and ~200 lazy printings fetches, an unscoped bus produced ~20,000
  // re-renders (heap snapshot Heap-20260526T075828 — the sawtooth that peaked
  // the tab at 500 MB). The ref keeps the subscription stable (mounted once
  // like the original) so we don't race a re-subscribe against the first
  // dispatch; the per-oracleId filter happens inside the handler.
  const oracleIdRef = useRef(resolvedOracleId);
  oracleIdRef.current = resolvedOracleId;
  useEffect(() => {
    const handler = (e: Event) => {
      const target = oracleIdRef.current;
      if (!target) return;
      const detail = (e as CustomEvent<string>).detail;
      // Be tolerant of any plain `Event` dispatch (no detail) — treat as a
      // global invalidation match. All in-tree dispatchers send a CustomEvent
      // with detail; this is defensive against future callers.
      if (detail && detail !== target) return;
      rerenderForMetadata((generation) => generation + 1);
    };
    // "failure" events keep `cardArtFailed` current for this card.
    artCacheEvents.addEventListener("update", handler);
    artCacheEvents.addEventListener("failure", handler);
    return () => {
      artCacheEvents.removeEventListener("update", handler);
      artCacheEvents.removeEventListener("failure", handler);
    };
  }, []);

  // A reload moves this oracle id's invalidation generation, so the request key
  // changes and the new request starts with no failed sources. It is scoped by
  // oracle id, so a token or a name without one offers no reload.
  const reload = useMemo(
    () => (resolvedOracleId ? () => reloadCardArt(resolvedOracleId) : undefined),
    [resolvedOracleId],
  );

  useEffect(() => visualPackRepository.subscribe(() => {
    setRepositoryRevision(visualPackRepository.currentRevision());
  }), []);

  // The printings/art-strategy path indexes faces numerically, but for a
  // DFC/MDFC the reliable signal is the engine's `faceName` (an MDFC cast as its
  // back face reports `transformed: false`, so the caller's `faceIndex` is 0 —
  // the front). Resolve the real index from `faceName` here so every override
  // path renders the active face; fall back to the caller's `faceIndex`.
  const resolvedFaceIndex = exactTokenImage ? faceIndex : resolveFaceIndexSync(resolvedOracleId, faceName) ?? faceIndex;

  const explicitPrintingId = !isToken
    ? scryfallId || (resolvedOracleId ? artOverrides[resolvedOracleId]?.scryfallId ?? "" : "")
    : "";
  const artChainKey = JSON.stringify(artChain);
  const currentArtInvalidationGeneration = `${globalArtInvalidationGeneration}:${resolvedOracleId ? cardArtInvalidationGenerations.get(resolvedOracleId) ?? 0 : 0}`;

  const presentationKey = imagePresentationKey(
    cardName,
    size,
    faceIndex,
    isToken,
    filterPower,
    filterToughness,
    filterColors,
    filterSubtypes,
    filterHasAbilities,
    filterKeywords,
    tokenImageRefKey,
    oracleId,
    faceName,
    resolvedOracleId,
    resolvedFaceIndex,
    language,
    stableSourcePrinting,
    explicitPrintingId,
    artChainKey,
    effectiveOffline,
    exactTokenImage,
  );

  const requestKey = imageRequestKey(
    cardName,
    size,
    faceIndex,
    isToken,
    filterPower,
    filterToughness,
    filterColors,
    filterSubtypes,
    filterHasAbilities,
    filterKeywords,
    tokenImageRefKey,
    oracleId,
    faceName,
    resolvedOracleId,
    resolvedFaceIndex,
    language,
    repositoryRevision,
    stableSourcePrinting,
    explicitPrintingId,
    artChainKey,
    effectiveOffline,
    artLocaleKey,
    currentArtInvalidationGeneration,
    exactTokenImage,
  );
  const previousPresentationKeyRef = useRef(presentationKey);
  const presentationChanged = previousPresentationKeyRef.current !== presentationKey;
  previousPresentationKeyRef.current = presentationKey;
  const effectRequestKeyRef = useRef<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    let acquiredRemoteCache = false;
    const effectRequestChanged = effectRequestKeyRef.current !== null
      && effectRequestKeyRef.current !== requestKey;
    effectRequestKeyRef.current = requestKey;
    const cachedPresentation = effectRequestChanged
      ? undefined
      : resolvedPresentationCache.get(requestKey);
    failedSources.current = {
      generation: requestKey,
      values: new Set(cachedPresentation?.failedSourceValues ?? []),
    };
    setStateRequestKey(requestKey);
    if (cachedPresentation) {
      setSrc(cachedPresentation.src);
      setSources(cachedPresentation.sources);
      setSourceIndex(cachedPresentation.sourceIndex);
      setIsRotated(cachedPresentation.isRotated);
      setIsFlip(cachedPresentation.isFlip);
      setIsLoading(cachedPresentation.isLoading);
    } else {
      const seed = stablePresentationCache.get(presentationKey) ?? null;
      setSrc(seed);
      setSources([]);
      setSourceIndex(0);
      setIsRotated(seed !== null && isCardImageRotatedSync(resolvedOracleId, cardName, resolvedFaceIndex));
      setIsFlip(seed !== null && isCardImageFlipLayoutSync(resolvedOracleId, cardName));
      setIsLoading(true);
    }

    const fallback: CardImageSource[] = [{ kind: "fallback", src: null }];
    const canResolveRemotely = Boolean(cardName || oracleId || resolvableTokenImageRef);
    const publish = (
      nextSources: CardImageSource[],
      imageAsset?: CardImageAsset,
      settled = true,
    ) => {
      if (cancelled) return;
      const nextSrc = nextSources[0]?.src ?? null;
      const displayedSrc = nextSrc ?? (
        !settled ? stablePresentationCache.get(presentationKey) ?? null : null
      );
      setSources(nextSources);
      setSourceIndex(0);
      setSrc(displayedSrc);
      const nextIsRotated = imageAsset?.isRotated
        ?? isCardImageRotatedSync(resolvedOracleId, cardName, resolvedFaceIndex);
      const nextIsFlip = isCardImageFlipLayoutSync(resolvedOracleId, cardName);
      setIsRotated(nextIsRotated);
      setIsFlip(nextIsFlip);
      setIsLoading(!settled);
      if (settled && nextSrc === null) stablePresentationCache.delete(presentationKey);
      cacheStablePresentation(presentationKey, nextSrc);
      cacheResolvedPresentation(requestKey, {
        invalidationScope: resolvedOracleId,
        src: displayedSrc,
        sources: nextSources,
        sourceIndex: 0,
        failedSourceValues: [...failedSources.current.values],
        isRotated: nextIsRotated,
        isFlip: nextIsFlip,
        isLoading: !settled,
        settled,
      });
    };

    const continuation: RemoteContinuation = {
      generation: requestKey,
      promise: null,
      settled: effectiveOffline,
      start: null,
    };
    remoteContinuation.current = continuation;

    const selectedRemoteOverride = (): CardImageAsset | null => {
      if (isToken || !resolvedOracleId) return null;
      let overrideUrl: string | null = null;
      let overridePrintingId = "";
      if (scryfallId) {
        overrideUrl = resolveOverrideUrl(resolvedOracleId, scryfallId, resolvedFaceIndex, size);
        overridePrintingId = scryfallId;
      } else if (explicitPrintingId) {
        overrideUrl = resolveOverrideUrl(
          resolvedOracleId,
          explicitPrintingId,
          resolvedFaceIndex,
          size,
        );
        overridePrintingId = explicitPrintingId;
      } else if (artChain.length > 0) {
        if (stableSourcePrinting && artChain.some((entry) => entry.type === "source_printing")) {
          const printings = printingsCacheMap.get(resolvedOracleId);
          if (printings) {
            const winner = applyChain(artChain, printings, stableSourcePrinting);
            if (winner) {
              overrideUrl = resolvePrintingImageUrl(winner, resolvedFaceIndex, size, resolvedOracleId);
              overridePrintingId = winner.id;
            }
          } else {
            resolveStrategyInBackground(resolvedOracleId, artChain);
          }
        } else {
          const cached = strategyCacheMap.get(resolvedOracleId);
          if (cached) {
            overrideUrl = resolvePrintingImageUrl(cached, resolvedFaceIndex, size, resolvedOracleId);
            overridePrintingId = cached.id;
          } else {
            resolveStrategyInBackground(resolvedOracleId, artChain);
          }
        }
      } else if (stableSourcePrinting) {
        overrideUrl = resolveSourcePrintingUrl(resolvedOracleId, stableSourcePrinting, resolvedFaceIndex, size);
        const source = printingsCacheMap.get(resolvedOracleId)?.find((printing) =>
          printing.set === stableSourcePrinting.setCode.toLowerCase()
          && printing.collector_number === stableSourcePrinting.collectorNumber);
        overridePrintingId = source?.id ?? "";
      }
      return overrideUrl
        ? remoteAsset(
            overrideUrl,
            size,
            {
              oracleId: resolvedOracleId.toLowerCase(),
              englishPrintingId: overridePrintingId.toLowerCase() || undefined,
              faceIndex: resolvedFaceIndex,
              alias: cardName.toLowerCase().normalize("NFC"),
            },
            isCardImageRotatedSync(resolvedOracleId, cardName, resolvedFaceIndex),
          )
        : null;
    };

    continuation.start = () => {
      if (continuation.promise) return continuation.promise;
      if (!cancelled) setIsLoading(true);
      continuation.promise = (async () => {
        if (cancelled || effectiveOffline || getEffectiveOffline() || !canResolveRemotely) {
          continuation.settled = true;
          return;
        }
        loadLocaleArtInBackground(language, resolvedOracleId);
        try {
          let imageAsset = selectedRemoteOverride();
          if (!isToken) {
            const metadata = await loadScryfallData();
            if (cancelled || getEffectiveOffline()) return;
            if (metadata) {
              const nextOracleId = oracleId || resolveOracleIdSync(cardName) || "";
              const nextFaceIndex = resolveFaceIndexSync(nextOracleId, faceName) ?? faceIndex;
              if (nextOracleId !== resolvedOracleId || nextFaceIndex !== resolvedFaceIndex) {
                rerenderForMetadata((generation) => generation + 1);
                return;
              }
            }
            // Printings can finish first and invalidate an awaiting request.
            // Every active override binds its face and orientation after this load.
            imageAsset = selectedRemoteOverride();
          }
          if (!imageAsset) {
            acquiredRemoteCache = true;
            imageAsset = await acquireCachedImageSrc(
              requestKey,
              cardName,
              size,
              faceIndex,
              isToken,
              filterPower,
              filterToughness,
              filterColors,
              filterSubtypes,
              filterHasAbilities,
              filterKeywords,
              stableTokenImageRef,
              oracleId,
              faceName,
              artChain.length === 0 ? stableSourcePrinting : undefined,
              exactTokenImage,
            );
          }
          if (cancelled || getEffectiveOffline()) return;
          if (!imageAsset) {
            publish(fallback);
            return;
          }
          const result = await visualPackRepository.resolve({
            groups: metadataRepositoryGroups(
              imageAsset,
              size,
              cardName,
              faceName,
              language,
              isToken,
              stableTokenImageRef,
            ),
            rung: size,
            allowRemote: true,
            remote: { src: imageAsset.src, rungs: imageAsset.rungs },
          });
          const viable = result.sources.filter((source) =>
            source.src === null || !failedSources.current.values.has(source.src));
          publish(viable.length > 0 ? viable : fallback, imageAsset);
        } catch {
          publish(fallback);
        } finally {
          continuation.settled = true;
        }
      })();
      return continuation.promise;
    };

    async function resolveLocal(): Promise<void> {
      const groups = localCandidateGroups(
        size,
        language,
        cardName,
        faceName,
        resolvedOracleId,
        resolvedFaceIndex,
        isToken,
        stableTokenImageRef,
        explicitPrintingId,
        stableSourcePrinting,
        exactTokenImage,
      );
      const result = await visualPackRepository.resolve({
        groups,
        rung: size,
        allowRemote: false,
      }).catch(() => ({ sources: fallback }));
      if (cancelled) return;
      const offline = effectiveOffline || getEffectiveOffline();
      const viable = result.sources.filter((source) => (
        source.src === null || !failedSources.current.values.has(source.src)
      ));
      const nextSources = viable.length > 0 ? viable : fallback;
      const installed = nextSources.some((source) => source.kind === "installed");
      // Offline, no lookup runs, and our own picture ships with the app.
      const own = !installed && !exactTokenImage && offline && isToken ? ownTokenArt(cardName, filterPower, filterHasAbilities) : null;
      if (own && !failedSources.current.values.has(own)) {
        const asset = remoteAsset(own, size, { faceIndex: resolvedFaceIndex, alias: cardName.toLowerCase() }, false);
        publish([asset.source, ...fallback], asset);
        return;
      }
      const settled = installed || offline || !canResolveRemotely;
      publish(nextSources, undefined, settled);
      if (installed && !isToken && !offline) {
        // Metadata readiness does not change the availability of installed art
        // or take ownership of its installed-to-remote continuation.
        const metadata = await loadScryfallData();
        if (cancelled || !metadata) return;
        const nextOracleId = oracleId || resolveOracleIdSync(cardName) || "";
        const nextFaceIndex = resolveFaceIndexSync(nextOracleId, faceName) ?? faceIndex;
        if (nextOracleId !== resolvedOracleId || nextFaceIndex !== resolvedFaceIndex) {
          rerenderForMetadata((generation) => generation + 1);
          return;
        }
        const survivingSources = nextSources.filter((source) =>
          source.src === null || !failedSources.current.values.has(source.src));
        if (!continuation.promise && survivingSources.some((source) => source.kind === "installed")) {
          publish(survivingSources);
        }
        return;
      }
      if (settled) return;
      void continuation.start?.();
    }

    void resolveLocal();

    return () => {
      cancelled = true;
      if (acquiredRemoteCache) releaseCachedImageSrc(requestKey);
    };
  }, [
    cardName,
    faceIndex,
    faceName,
    filterColors,
    filterHasAbilities,
    filterPower,
    filterSubtypes,
    filterToughness,
    resolvableTokenImageRef,
    stableTokenImageRef,
    tokenImageRefKey,
    isToken,
    exactTokenImage,
    language,
    oracleId,
    explicitPrintingId,
    effectiveOffline,
    requestKey,
    resolvedOracleId,
    resolvedFaceIndex,
    size,
    scryfallId,
    stableSourcePrinting,
    artChain,
  ]);

  const activeSource = sources[sourceIndex] ?? null;
  const advanceFailedSource = useCallback((failedSrc: string) => {
    const presentationSeed = stablePresentationCache.get(presentationKey);
    const freshSourcesIncludeSeed = stateRequestKey === requestKey
      && sources.some((source) => source.src === failedSrc);
    if (presentationSeed === failedSrc && !freshSourcesIncludeSeed) {
      stablePresentationCache.delete(presentationKey);
      if (failedSources.current.generation !== requestKey) {
        failedSources.current = { generation: requestKey, values: new Set([failedSrc]) };
      } else {
        failedSources.current.values.add(failedSrc);
      }
      setSrc(null);
      setSourceIndex(0);
      setIsLoading(true);
      cacheResolvedPresentation(requestKey, {
        invalidationScope: resolvedOracleId,
        src: null,
        sources,
        sourceIndex: 0,
        failedSourceValues: [...failedSources.current.values],
        isRotated,
        isFlip,
        isLoading: true,
        settled: false,
      });
      return;
    }
    if (failedSources.current.generation !== requestKey) return;
    const nextIndex = nextImageSourceIndex(
      sources,
      sourceIndex,
      failedSources.current.values,
      failedSrc,
    );
    if (nextIndex === null) return;
    if (stablePresentationCache.get(presentationKey) === failedSrc) {
      stablePresentationCache.delete(presentationKey);
    }
    const next = sources[nextIndex];
    const continuation = remoteContinuation.current;
    if (
      next?.kind === "fallback"
      && continuation.generation === requestKey
      && !continuation.settled
    ) {
      setSourceIndex(nextIndex);
      setSrc(null);
      cacheResolvedPresentation(requestKey, {
        invalidationScope: resolvedOracleId,
        src: null,
        sources,
        sourceIndex: nextIndex,
        failedSourceValues: [...failedSources.current.values],
        isRotated,
        isFlip,
        isLoading: true,
        settled: false,
      });
      void continuation.start?.();
      return;
    }
    setSourceIndex(nextIndex);
    setSrc(next?.src ?? null);
    cacheStablePresentation(presentationKey, next?.src ?? null);
    cacheResolvedPresentation(requestKey, {
      invalidationScope: resolvedOracleId,
      src: next?.src ?? null,
      sources,
      sourceIndex: nextIndex,
      failedSourceValues: [...failedSources.current.values],
      isRotated,
      isFlip,
      isLoading,
      settled: continuation.settled,
    });
  }, [
    isFlip,
    isLoading,
    isRotated,
    presentationKey,
    requestKey,
    resolvedOracleId,
    sourceIndex,
    sources,
    stateRequestKey,
  ]);

  const recordedFailure = failedSources.current.generation === requestKey
    && failedSources.current.values.size > 0;
  // This request settled with no art because its art failed to load. Online a
  // card's art always resolves, so a settled empty request means its lookup or
  // its image failed; offline the lookup never goes remote, so only a recorded
  // failed source counts.
  const showsFailedArt = stateRequestKey === requestKey
    && src === null
    && !isLoading
    && (recordedFailure || !effectiveOffline);
  const cardArtFailed = resolvedOracleId !== "" && failedArtSurfaceCounts.has(resolvedOracleId);
  // Offline, the lookup never goes remote, so a reload can only help a failed
  // source: an installed image that failed to load, here or on another surface.
  const offeredReload = effectiveOffline && !recordedFailure && !cardArtFailed ? undefined : reload;

  // Effects reset the state after render, so a component reused for a new card
  // would otherwise expose the previous card's src for one frame. Hand previews
  // intentionally keep one mounted component while scrubbing; gate the result
  // by request identity until the new generation's local or remote stage
  // publishes its own source. A new request for the same presentation can only
  // be an invalidation (the card reloaded, a printings fetch, a visual-pack revision); it falls through
  // to that presentation's last good art, so a surface showing art keeps it.
  if (stateRequestKey !== requestKey) {
    if (presentationChanged) {
      return {
        src: null, isLoading: true, isRotated: false, isFlip: false,
        source: null, advanceFailedSource, reload: offeredReload, cardArtFailed,
      };
    }
    const cachedPresentation = resolvedPresentationCache.get(requestKey);
    if (cachedPresentation) {
      const cachedSource = cachedPresentation.sources[cachedPresentation.sourceIndex] ?? null;
      // The effect has not yet loaded this presentation's failed sources into
      // `failedSources`, so the offline rule reads them off the presentation.
      const cachedFailure = cachedPresentation.failedSourceValues.length > 0;
      return {
        src: cachedPresentation.src,
        isLoading: cachedPresentation.isLoading,
        isRotated: cachedPresentation.isRotated,
        isFlip: cachedPresentation.isFlip,
        source: cachedSource,
        rungs: cachedSource?.kind === "fallback" ? undefined : cachedSource?.rungs,
        advanceFailedSource,
        reload: effectiveOffline && !cachedFailure && !cardArtFailed ? undefined : reload,
        cardArtFailed,
      };
    }
    const presentationSeed = stablePresentationCache.get(presentationKey) ?? null;
    return {
      src: presentationSeed, isLoading: true,
      isRotated: presentationSeed !== null && isCardImageRotatedSync(resolvedOracleId, cardName, resolvedFaceIndex),
      isFlip: presentationSeed !== null && isCardImageFlipLayoutSync(resolvedOracleId, cardName),
      source: null, advanceFailedSource, reload: offeredReload, cardArtFailed,
    };
  }

  return {
    src,
    isLoading,
    isRotated,
    isFlip,
    source: activeSource,
    rungs: activeSource?.kind === "fallback" ? undefined : activeSource?.rungs,
    advanceFailedSource,
    reload: offeredReload,
    cardArtFailed,
    failedArtOracleId: showsFailedArt && resolvedOracleId ? resolvedOracleId : undefined,
  };
}

/**
 * Resolve the one public fixed card-back identity without accepting any card
 * or object identity from the caller. Hidden-information surfaces use this
 * closed hook instead of submitting a blank or private face to useCardImage.
 */
export function useCardBackImage(): UseCardBackImageResult {
  return useFixedVisualImage(cardBackCandidate(), CARD_BACK_URL);
}
