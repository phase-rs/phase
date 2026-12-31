import { useEffect, useRef, useState } from "react";

import type { CardPrinting, PrintedRef } from "../adapter/types.ts";
import { matchSourcePrinting } from "../services/artSelection.ts";
import { automaticArtCatalogVersion } from "../services/cardImageLookup.ts";
import { createOwnerArtCatalogReader, deriveImageUrl, imageUrlSize } from "../services/scryfall.ts";
import type { ImageSize, OwnerArtCatalogReader, OwnerArtAuthority, PrintingEntry } from "../services/scryfall.ts";
import { cardCandidateGroups } from "../services/visualPacks/candidateKeys.ts";
import { VisualPackRepository } from "../services/visualPacks/repository.ts";
import type { VisualCandidateGroup } from "../services/visualPacks/repository.ts";
import type { CardImageSource, ImageRungs } from "../services/visualPacks/types.ts";
import { getEffectiveOffline, useEffectiveOffline } from "../stores/connectivityStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import type { SourcePrinting } from "./useLegacyCardImage.ts";
import { nextImageSourceIndex } from "./imageSourceLadder.ts";
import {
  BoundedCache,
  holdFailedCardArt,
  useCardArtReload,
  useCardImage as useLegacyCardImage,
} from "./useLegacyCardImage.ts";

export { BoundedCache, useCardBackImage } from "./useLegacyCardImage.ts";
export type { SourcePrinting, UseCardBackImageResult } from "./useLegacyCardImage.ts";

type LegacyOptions = NonNullable<Parameters<typeof useLegacyCardImage>[1]>;
type ImageResult = ReturnType<typeof useLegacyCardImage>;
/** What `useCardImage` returns: the registry's oracle id stays internal. */
type CardImageResult = Omit<ImageResult, "failedArtOracleId"> & {
  ownerFace?: OwnerImageFace;
};

/** Provenance from the winning exact-image ladder, separate from its printing’s finish. */
export interface OwnerImageFace {
  generation: string;
  oracleId: string;
  printingId: string;
  faceIndex: number;
  source: Exclude<CardImageSource, { kind: "fallback" }>;
  printing: CardPrinting;
}

type UseCardImageOptions = LegacyOptions & {
  ownerPrinting?: CardPrinting | null;
  /** Object-owned Oracle and face; never changes the legacy lookup request. */
  ownerPrintedRef?: PrintedRef | null;
  showOwnerPrintings?: boolean;
  /** Printing of an opened copy on a Draft or Sealed surface. */
  openedPrinting?: CardPrinting;
};

interface OwnerInput {
  key: string;
  cardName: string;
  oracleId?: string;
  faceName?: string;
  faceIndex: number;
  setCode: string;
  collectorNumber: string;
  finishedPrinting?: Required<SourcePrinting>;
  size: ImageSize;
  language: string;
  offline: boolean;
}

interface OwnerPresentation {
  key: string;
  oracleId: string;
  printingId: string;
  faceIndex: number;
  faceVerified: boolean;
  hasRemoteFace: boolean;
  sources: CardImageSource[];
  index: number;
  failed: Set<string>;
  remoteDone: boolean;
  settled: boolean;
  isRotated: boolean;
  isFlip: boolean;
}

type OwnerOverlay = {
  image: ImageResult;
  failedSources: ReadonlySet<string>;
  face?: Omit<OwnerImageFace, "printing">;
};

// These instances never alias the normal hook's caches or repository.
const ownerPresentations = new BoundedCache<string, OwnerPresentation>(256);
let ownerRepository: VisualPackRepository | undefined;

function ownerExactGroups(id: string, faceIndex: number, language: string, size: ImageSize): VisualCandidateGroup[] {
  const build = (rung: ImageSize) => cardCandidateGroups({
    englishPrintingId: id,
    language: language === "en" ? undefined : language,
    faceIndex,
    variant: size === "art_crop" ? "art_crop" : "full_card",
    rung,
  });
  const requested = build(size);
  const small = size === "art_crop" ? [] : build("small");
  const normal = size === "art_crop" ? [] : build("normal");
  return requested.map((group, index) => ({
    requested: group.keys,
    ...(size === "art_crop" ? {} : { small: small[index]?.keys, normal: normal[index]?.keys }),
  }));
}

/** The admitted printing's remote image, built synchronously from catalog data already in memory. */
function ownerRemoteImage(
  reader: OwnerArtCatalogReader,
  printing: PrintingEntry,
  authority: OwnerArtAuthority,
  oracleId: string,
  input: OwnerInput,
): { src: string; rungs?: ImageRungs } | null {
  const src = reader.imageUrl(printing, authority.faceIndex, input.size, input.language, oracleId);
  if (!src) return null;
  const rungs = input.size !== "art_crop" && imageUrlSize(src) !== null
    ? { small: deriveImageUrl(src, "small"), normal: deriveImageUrl(src, "normal") }
    : undefined;
  return { src, rungs };
}

/**
 * Whether the face shown is the one the owner named. The catalog can arrive before the name-to-face index; in that window `read()`
 * falls back to the renderer's index, which can be the front when the projected reference is the back. The owner's image ladder
 * still shows, but proof is withheld until the named face resolves.
 */
function ownerFaceVerified(
  reader: OwnerArtCatalogReader,
  input: OwnerInput,
  authority: OwnerArtAuthority,
  printing: PrintingEntry,
): boolean {
  return !input.faceName || printing.faces.length <= 1
    || reader.read({ ...input, faceIndex: -1 }).faceIndex === authority.faceIndex;
}

/** Keep a source failure for the session of `key`, which takes it when it starts. */
function holdFailure(held: Map<string, Set<string>>, key: string, src: string) {
  const srcs = held.get(key);
  if (srcs) srcs.add(src);
  else held.set(key, new Set([src]));
}

/** The sources still worth showing: every failed one left out, so the ladder starts at the first that has not failed. */
function withoutFailed<T extends { src: string | null }>(sources: readonly T[], failed: ReadonlySet<string>): T[] {
  return sources.filter((source) => !source.src || !failed.has(source.src));
}

function admittedPrinting(authority: OwnerArtAuthority, input: OwnerInput) {
  if (!authority.oracleId) return null;
  return matchSourcePrinting(authority.printings ?? [], input)
    ?? (authority.singleton ? matchSourcePrinting([authority.singleton], input) : null);
}

function presentationResult(
  presentation: OwnerPresentation,
  advanceFailedSource: (src: string) => void,
  reload: (() => void) | undefined,
  failedArtOracleId: string | undefined,
): ImageResult {
  const source = presentation.sources[presentation.index] ?? null;
  return {
    src: source?.src ?? null,
    source,
    rungs: source?.kind === "fallback" ? undefined : source?.rungs,
    isLoading: source?.kind === "fallback" && !presentation.remoteDone,
    isRotated: presentation.isRotated,
    isFlip: presentation.isFlip,
    advanceFailedSource,
    reload,
    failedArtOracleId,
  };
}

/**
 * Revalidate generation/admission immediately before each overlay-initiated repository API call. A repository call initiated while admitted may finish its internal initialization, subscription, resolution and revision retry after admission is lost; those operations are not cancellable through the existing API. The overlay must start no further calls and must discard stale results before presentation, caching or publication.
 */
function useOwnerCardImageOverlay(input: OwnerInput | null, reload: (() => void) | undefined): OwnerOverlay | null {
  const readerRef = useRef<OwnerArtCatalogReader | null>(null);
  const latest = useRef(input);
  latest.current = input;
  const [presentation, setPresentation] = useState<OwnerPresentation | null>(null);
  // The provisional remote image shows from the first render, before its session can take a failure (or after the session
  // it was handed to went stale): such a failure is held for the session of its key, so the ladder still moves past it.
  const heldFailures = useRef(new Map<string, Set<string>>());
  const advanceRef = useRef<(key: string, src: string) => void>((key, src) => holdFailure(heldFailures.current, key, src));
  const inputKey = input?.key ?? "";

  // Read current authority on every eligible render; no backend access before membership.
  let currentKey = "";
  let warm: OwnerPresentation | undefined;
  if (input) {
    readerRef.current ??= createOwnerArtCatalogReader(() => latest.current !== null && !getEffectiveOffline());
    const authority = readerRef.current.read(input);
    const printing = admittedPrinting(authority, input);
    if (printing) {
      const revision = ownerRepository?.currentRevision() ?? "0";
      currentKey = JSON.stringify([input.key, authority.key, printing.id, revision]);
      const cached = ownerPresentations.get(currentKey);
      if (cached?.settled) {
        warm = cached;
      } else if (!input.offline && authority.oracleId) {
        // A first sight of this printing at this size (a fresh hover preview of a basic land with varied art) shows
        // its remote image at once, rather than the ordinary art until the visual-pack repository has answered
        // twice. It carries the same face proof the effect gives it, so the foil surface keeps its image element when the effect
        // settles; only an installed copy from a pack replaces it.
        const remote = ownerRemoteImage(readerRef.current, printing, authority, authority.oracleId, input);
        if (remote) {
          warm = {
            key: currentKey, oracleId: authority.oracleId, printingId: printing.id, faceIndex: authority.faceIndex,
            faceVerified: ownerFaceVerified(readerRef.current, input, authority, printing), hasRemoteFace: printing.faces[authority.faceIndex] !== undefined,
            sources: [{ kind: "remote", ...remote }, { kind: "fallback", src: null }],
            index: 0, failed: new Set(), remoteDone: false, settled: false,
            isRotated: authority.isRotated, isFlip: authority.isFlip,
          };
        }
      }
    }
  }

  useEffect(() => {
    if (!inputKey) return;
    const reader = readerRef.current!;
    const heldByKey = heldFailures.current;
    let disposed = false;
    let generation = 0;
    let sessionKey = "";
    let unlistenRepository: (() => void) | undefined;
    let selected = false;

    const reconcile = () => {
      const activeInput = latest.current;
      if (disposed || !activeInput || activeInput.key !== inputKey) return;
      const authority = reader.read(activeInput);
      const printing = admittedPrinting(authority, activeInput);
      const oracleId = authority.oracleId;
      if (!printing || !oracleId) {
        if (sessionKey) reader.release();
        generation += 1;
        sessionKey = "";
        unlistenRepository?.();
        unlistenRepository = undefined;
        advanceRef.current = (failedKey, failedSrc) => holdFailure(heldByKey, failedKey, failedSrc);
        if (selected) {
          selected = false;
          setPresentation(null);
        }
        return;
      }
      const admitted = () => {
        const current = latest.current;
        if (disposed || !current || current.key !== inputKey) return false;
        const snapshot = reader.read(current);
        return snapshot.key === authority.key && admittedPrinting(snapshot, current)?.id === printing.id;
      };
      if (!admitted()) return;
      ownerRepository ??= new VisualPackRepository();
      const repository = ownerRepository;
      if (!admitted()) return;
      const key = JSON.stringify([activeInput.key, authority.key, printing.id, repository.currentRevision()]);
      if (sessionKey === key) return;
      sessionKey = key;
      const captured = ++generation;
      unlistenRepository?.();
      unlistenRepository = undefined;
      const current = () => captured === generation && admitted();
      if (!current()) return;
      unlistenRepository = repository.subscribe(reconcile);
      const cached = ownerPresentations.get(key);
      const faceVerified = ownerFaceVerified(reader, activeInput, authority, printing);
      const held = heldByKey.get(key);
      heldByKey.delete(key);
      const failed = new Set([...(cached?.failed ?? []), ...(held ?? [])]);
      let state: OwnerPresentation = cached ? {
        ...cached, failed,
        // A held failure can be the source the cache shows: it starts again from the first source that has not failed.
        ...(held ? { sources: withoutFailed(cached.sources, failed), index: 0 } : {}),
      } : {
        key, oracleId, printingId: printing.id, faceIndex: authority.faceIndex,
        faceVerified, hasRemoteFace: printing.faces[authority.faceIndex] !== undefined,
        sources: [], index: 0, failed, remoteDone: activeInput.offline, settled: false,
        isRotated: authority.isRotated, isFlip: authority.isFlip,
      };
      let remoteStarted = false;
      const publish = (settled: boolean) => {
        if (!current()) return;
        state = { ...state, settled };
        ownerPresentations.set(key, { ...state, failed: new Set(state.failed) });
        selected = true;
        setPresentation(state);
      };
      const groups = ownerExactGroups(printing.id, authority.faceIndex, activeInput.language, activeInput.size);
      const continueRemote = async () => {
        if (remoteStarted || state.remoteDone || !current()) return;
        remoteStarted = true;
        const remote = ownerRemoteImage(reader, printing, authority, oracleId, activeInput);
        if (!current()) return;
        const result = await repository.resolve({
          groups, rung: activeInput.size, allowRemote: true, remote,
        });
        if (!current()) return;
        state.sources = withoutFailed(result.sources, state.failed);
        state.index = 0;
        state.remoteDone = true;
        publish(true);
      };
      advanceRef.current = (failedKey, failedSrc) => {
        if (!current() || failedKey !== key) {
          holdFailure(heldByKey, failedKey, failedSrc);
          return;
        }
        const next = nextImageSourceIndex(state.sources, state.index, state.failed, failedSrc);
        if (next === null) {
          // Not the source this session shows: the provisional remote image, failed while the repository answers. The remote
          // result leaves it out.
          state.failed.add(failedSrc);
          return;
        }
        state.index = next;
        if (state.sources[next]?.kind === "fallback" && !state.remoteDone) {
          publish(false);
          void continueRemote();
        } else {
          publish(true);
        }
      };
      if (cached) {
        // Held failures can leave a settled cache on its fallback before any remote lookup: that waits for the remote
        // answer, as a failure in the session does.
        const awaitingRemote = state.sources[state.index]?.kind === "fallback" && !state.remoteDone;
        publish(cached.settled && !awaitingRemote);
        if (!cached.settled || awaitingRemote) void continueRemote();
      } else {
        if (selected) {
          selected = false;
          setPresentation(null);
        }
        void (async () => {
          if (!current()) return;
          const result = await repository.resolve({ groups, rung: activeInput.size, allowRemote: false });
          if (!current()) return;
          state.sources = withoutFailed(result.sources, state.failed);
          state.index = 0;
          if (state.sources[0]?.kind === "installed" || activeInput.offline) {
            publish(true);
          } else {
            await continueRemote();
          }
        })();
      }
      // Locale preparation is isolated too, and starts only after membership.
      if (current()) void reader.prepareLocale(activeInput.language, oracleId, activeInput.offline);
    };

    const unlistenReadiness = reader.subscribe(reconcile);
    reconcile();
    const activeInput = latest.current;
    if (activeInput) void reader.prepare(activeInput);
    return () => {
      disposed = true;
      generation += 1;
      unlistenReadiness();
      reader.release();
      unlistenRepository?.();
      advanceRef.current = (failedKey, failedSrc) => holdFailure(heldByKey, failedKey, failedSrc);
    };
  }, [inputKey]);

  const selected = presentation?.key === currentKey ? presentation : warm;
  if (!selected || !input) return null;
  // An admitted printing's image URL is built from catalog data already in
  // memory, so a ladder that ends with no art and no failed source has no image
  // to load: terminal, and a reload could only land there again. Only a failed
  // source makes owner art failed art, online or offline.
  const recordedFailure = selected.failed.size > 0;
  const showsFailedArt = recordedFailure && selected.remoteDone && !selected.sources[selected.index]?.src;
  const source = selected.sources[selected.index];
  const exactFace = selected.faceVerified && (source?.kind === "installed"
    || (source?.kind === "remote" && selected.hasRemoteFace));
  return {
    face: exactFace ? {
      generation: selected.key, oracleId: selected.oracleId,
      printingId: selected.printingId, faceIndex: selected.faceIndex, source,
    } : undefined,
    image: presentationResult(
      selected,
      (src) => advanceRef.current(selected.key, src),
      recordedFailure ? reload : undefined,
      showsFailedArt ? input.oracleId : undefined,
    ),
    failedSources: selected.failed,
  };
}

/**
 * Normal rendering runs unchanged, including while owner art is pending or displayed.
 * A usable exact image takes precedence. Automatic art and opened printings
 * can show the normal result while exact art is pending or exhausted. Other
 * admitted owner art retains its exact overlay
 * through exhaustion. Admission uses the carrier's identity
 * (`ownerPrintedRef`, or the caller's `oracleId`).
 */
export function useCardImage(cardName: string, options?: UseCardImageOptions): CardImageResult {
  let legacyOptions: Parameters<typeof useLegacyCardImage>[1] = options;
  if (options && ("ownerPrinting" in options || "ownerPrintedRef" in options
    || "showOwnerPrintings" in options || "openedPrinting" in options)) {
    const {
      ownerPrinting: _owner, ownerPrintedRef: _ref, showOwnerPrintings: _show,
      openedPrinting: _opened, ...ordinary
    } = options;
    legacyOptions = ordinary;
  }
  const normal = useLegacyCardImage(cardName, legacyOptions);
  const opened = options?.openedPrinting;
  const owner = opened ?? options?.ownerPrinting;
  const catalogVersion = automaticArtCatalogVersion(owner);
  const useOrdinaryFallback = catalogVersion !== null || opened !== undefined;
  const lookupSingleton = opened !== undefined || owner?.finish !== undefined;
  const eligible = typeof owner?.set_code === "string" && owner.set_code.length > 0
    && typeof owner.collector_number === "string" && owner.collector_number.length > 0;
  const enabled = usePreferencesStore((state) =>
    eligible && (opened !== undefined || (options?.showOwnerPrintings ?? state.showOwnerPrintings)));
  const offline = useEffectiveOffline();
  const language = usePreferencesStore((state) => eligible && enabled ? state.language : "en");
  const oracleId = options?.ownerPrintedRef?.oracle_id ?? options?.oracleId;
  // The owner art's cache keeps its own failed sources, so its key carries the
  // card's reload count: a reload of this card, from any surface, starts a fresh
  // owner session instead of replaying the cached failure.
  const ownerArt = useCardArtReload(eligible && enabled ? oracleId ?? "" : "");
  let input: OwnerInput | null = null;
  if (eligible && enabled && oracleId) {
    const setCode = owner.set_code.toLowerCase();
    const collectorNumber = owner.collector_number;
    const faceName = options?.ownerPrintedRef?.face_name ?? options?.faceName;
    const faceIndex = options?.faceIndex ?? 0;
    const size = options?.size ?? "normal";
    input = {
      key: JSON.stringify([
        cardName,
        oracleId,
        faceName,
        faceIndex,
        setCode,
        collectorNumber,
        catalogVersion,
        lookupSingleton,
        size,
        language,
        offline,
        ownerArt.count,
      ]),
      cardName, oracleId, faceName,
      faceIndex, setCode, collectorNumber, size, language, offline,
      finishedPrinting: lookupSingleton ? { setCode, collectorNumber } : undefined,
    };
  }
  const overlay = useOwnerCardImageOverlay(input, ownerArt.reload);
  const failedOrdinarySrc = useOrdinaryFallback && overlay
    && !overlay.image.src && !overlay.image.isLoading
    && normal.src && overlay.failedSources.has(normal.src)
    ? normal.src
    : null;
  const advanceOrdinarySource = normal.advanceFailedSource;
  useEffect(() => {
    // A shared URL can stay on the same <img> across the handoff. The ordinary
    // ladder records the failure even when the browser emits no further error.
    if (failedOrdinarySrc) advanceOrdinarySource?.(failedOrdinarySrc);
  }, [failedOrdinarySrc, advanceOrdinarySource]);

  // Whether some surface of the card failed is the card's, read under the owner
  // art's own oracle id, and another surface's failure is worth a reload too.
  const result = overlay && (!useOrdinaryFallback || overlay.image.src)
    ? {
        ...overlay.image,
        cardArtFailed: ownerArt.failed,
        reload: overlay.image.reload ?? (ownerArt.failed ? ownerArt.reload : undefined),
      }
    : normal;
  // A surface counts toward `cardArtFailed` by what it shows: owner art that
  // arrives over a failed default printing releases that failure. The oracle id
  // only coordinates that count, so it stays out of the returned result.
  const { failedArtOracleId, ...shown } = result;
  useEffect(() => (failedArtOracleId ? holdFailedCardArt(failedArtOracleId) : undefined), [failedArtOracleId]);
  return overlay?.face && result !== normal && owner
    ? { ...shown, ownerFace: { ...overlay.face, printing: owner } }
    : shown;
}
