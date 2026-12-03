import { create } from "zustand";

import type { PlayerId } from "../adapter/types";
import { CUSTOM_SLEEVES_CHANGED_EVENT, resolveCustomSleeve } from "./customSleeves";
import { usePreferencesStore } from "../stores/preferencesStore";
import { createSharedSleeveDecoder, projectSleeveImage, type SleeveImageWire } from "./sharedSleeveImage";
import { isCustomSleeve } from "./sleeves";

const BINDINGS_KEY = "phase-local-game-sleeves";
const MAX_RECENT_GAMES = 24;

export type GameSleeveBindings = Partial<Record<PlayerId, readonly string[]>>;
export type GameSleeveUrls = Partial<Record<PlayerId, string>>;
type StoredBinding = GameSleeveBindings | string[];

type GameSleeveImages = {
  gameId: string | null;
  urls: GameSleeveUrls;
  shared: GameSleeveUrls;
  legacyViewerUrl?: string;
};

export type GameSleeveImage = { url: string; source: "local" | "shared" };

export const useGameSleeveImage = create<GameSleeveImages>(() => ({ gameId: null, urls: {}, shared: {} }));

export function gameSleeveImageForSeat(
  images: GameSleeveImages, gameId: string | null, seat: PlayerId | undefined, viewer: PlayerId | null,
): GameSleeveImage | undefined {
  if (viewer === null || seat === undefined || images.gameId !== gameId) return;
  const local = images.urls[seat] ?? (seat === viewer ? images.legacyViewerUrl : undefined);
  if (local) return { url: local, source: "local" };
  const shared = images.shared[seat];
  if (seat !== viewer && shared) return { url: shared, source: "shared" };
}

/** Owner consent is shared by the host and guest adapters. */
export const gameSleeveSharing = {
  sharing: () => usePreferencesStore.getState().shareOwnSleeves,
  onSharingChange(listener: (sharing: boolean) => void): () => void {
    return usePreferencesStore.subscribe((current, previous) => {
      if (current.shareOwnSleeves !== previous.shareOwnSleeves) listener(current.shareOwnSleeves);
    });
  },
};

let gameGeneration = 0;

/** Owns the asynchronous display work and URLs for one adapter. */
export function createGameSleeveReceiver() {
  const decoder = createSharedSleeveDecoder();
  const revisions = new Map<PlayerId, number>();
  const published = new Map<PlayerId, string>();
  let sessionGen = 0;

  function remove(seat: PlayerId) {
    const url = published.get(seat);
    published.delete(seat);
    if (url === undefined || useGameSleeveImage.getState().shared[seat] !== url) return;
    useGameSleeveImage.setState(({ shared }) => {
      const next = { ...shared };
      delete next[seat];
      return { shared: next };
    });
    URL.revokeObjectURL(url);
  }

  function update(gameId: string, seat: PlayerId, image: SleeveImageWire | null) {
    const generation = sessionGen;
    const game = gameGeneration;
    const revision = (revisions.get(seat) ?? 0) + 1;
    revisions.set(seat, revision);
    decoder.drop(seat);
    if (!image) {
      remove(seat);
      return;
    }
    if (!usePreferencesStore.getState().receiveSharedSleeves || useGameSleeveImage.getState().gameId !== gameId) return;
    void decoder.decode(seat, projectSleeveImage(image)).then((blob) => {
      if (generation !== sessionGen || revision !== revisions.get(seat) || game !== gameGeneration
        || !usePreferencesStore.getState().receiveSharedSleeves || useGameSleeveImage.getState().gameId !== gameId) return;
      if (!blob) {
        remove(seat);
        return;
      }
      const url = URL.createObjectURL(blob);
      const { shared } = useGameSleeveImage.getState();
      const previous = shared[seat];
      published.set(seat, url);
      useGameSleeveImage.setState({ shared: { ...shared, [seat]: url } });
      if (previous) URL.revokeObjectURL(previous);
    }).catch(() => {});
  }

  return {
    update,
    /** The viewer's opt-in, read here so adapters stay free of store imports. */
    receiving: () => usePreferencesStore.getState().receiveSharedSleeves,
    onReceivingChange(listener: (receiving: boolean) => void): () => void {
      return usePreferencesStore.subscribe((current, previous) => {
        if (current.receiveSharedSleeves !== previous.receiveSharedSleeves) listener(current.receiveSharedSleeves);
      });
    },
    replace(gameId: string, images: readonly { seat: PlayerId; image: SleeveImageWire }[]) {
      const present = new Set(images.map(({ seat }) => seat));
      for (const seat of revisions.keys()) {
        if (!present.has(seat)) update(gameId, seat, null);
      }
      for (const { seat, image } of images) update(gameId, seat, image);
    },
    clear() {
      sessionGen++;
      decoder.clear();
      revisions.clear();
      for (const seat of published.keys()) remove(seat);
    },
  };
}

/** Host display can replay received relay entries when the host opts in. */
export function createHostedSleeveDisplay(gameId: string) {
  const receiver = createGameSleeveReceiver();
  const images = new Map<PlayerId, SleeveImageWire>();
  let stopPreferenceWatch: (() => void) | undefined;
  let stopGameWatch: (() => void) | undefined;
  const replay = () => {
    for (const [seat, wire] of images) receiver.update(gameId, seat, wire);
  };
  return {
    onSharedSleeveImage(seat: PlayerId, image: SleeveImageWire | null) {
      stopPreferenceWatch ??= usePreferencesStore.subscribe((current, previous) => {
        if (current.receiveSharedSleeves === previous.receiveSharedSleeves) return;
        if (!current.receiveSharedSleeves) receiver.clear();
        else replay();
      });
      stopGameWatch ??= useGameSleeveImage.subscribe((current, previous) => {
        if (current.gameId === previous.gameId) return;
        if (current.gameId === gameId) replay();
        else receiver.clear();
      });
      if (image) images.set(seat, projectSleeveImage(image));
      else images.delete(seat);
      receiver.update(gameId, seat, image);
    },
    clearSharedSleeveDisplay() {
      stopPreferenceWatch?.();
      stopGameWatch?.();
      stopPreferenceWatch = undefined;
      stopGameWatch = undefined;
      images.clear();
      receiver.clear();
    },
  };
}

let activeRequest: object | undefined;
let activeBindings: StoredBinding | undefined;
const activeImages = new Map<PlayerId | undefined, { hash: string; url: string }>();

function isHashes(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((custom: unknown) => isCustomSleeve({ custom }));
}

function readBindings(): [string, StoredBinding][] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(BINDINGS_KEY) ?? "null");
    if (!Array.isArray(saved)) return [];
    return saved.flatMap((entry: unknown) => {
      if (!Array.isArray(entry) || typeof entry[0] !== "string") return [];
      const value: unknown = entry[1];
      if (isHashes(value)) return [[entry[0], value]];
      if (!value || typeof value !== "object" || Array.isArray(value)) return [];
      const seats = Object.entries(value).filter(([seat, hashes]) => /^(0|[1-9]\d*)$/.test(seat) && isHashes(hashes));
      return [[entry[0], Object.fromEntries(seats)]];
    });
  } catch {
    return [];
  }
}

export function activateOwnGameSleeve(gameId: string, seat: PlayerId, hashes?: readonly string[]): void {
  if (hashes?.length) activateGameSleeve(gameId, { [seat]: hashes });
}

/** Bind a fresh launch's local images or reopen its stored binding. */
export function activateGameSleeve(gameId: string, selection?: GameSleeveBindings): void {
  const recent = readBindings();
  const stored = recent.find(([id]) => id === gameId)?.[1];
  const bindings = stored ?? selection;
  if (!stored && selection && Object.values(selection).some((hashes) => hashes?.length)) {
    try {
      localStorage.setItem(BINDINGS_KEY, JSON.stringify([
        [gameId, selection], ...recent.filter(([id]) => id !== gameId).slice(0, MAX_RECENT_GAMES - 1),
      ]));
    } catch {
      // The stored binding is optional for the live game.
    }
  }

  if (useGameSleeveImage.getState().gameId === gameId && selection === undefined) return;
  activeBindings = bindings;

  const previous = useGameSleeveImage.getState();
  for (const url of [...Object.values(previous.urls), previous.legacyViewerUrl]) {
    if (url) URL.revokeObjectURL(url);
  }
  activeImages.clear();
  const gameChanged = previous.gameId !== gameId;
  if (gameChanged) gameGeneration++;
  useGameSleeveImage.setState({ gameId, urls: {}, legacyViewerUrl: undefined, ...(gameChanged && { shared: {} }) });
  if (gameChanged) {
    for (const url of Object.values(previous.shared)) {
      if (url) URL.revokeObjectURL(url);
    }
  }
  refreshGameSleeve();
}

/** Return the binding used by the active host board, including legacy owner bindings. */
export function activeHostedSleeveBindings(gameId: string): GameSleeveBindings | undefined {
  if (useGameSleeveImage.getState().gameId !== gameId) return undefined;
  return Array.isArray(activeBindings) ? { 0: activeBindings } : activeBindings;
}

export function activeOwnSleeveBinding(gameId: string, seat: PlayerId): readonly string[] | undefined {
  if (useGameSleeveImage.getState().gameId !== gameId) return undefined;
  return Array.isArray(activeBindings) ? activeBindings : activeBindings?.[seat];
}

function refreshGameSleeve(): void {
  const bindings = activeBindings;
  const request = {};
  activeRequest = request;

  const load = (hashes: readonly string[], seat?: PlayerId) => {
    if (!hashes.length) return;
    void resolveCustomSleeve(hashes).then((resolved) => {
      if (activeRequest !== request) return;
      const previous = activeImages.get(seat);
      if (previous?.hash === resolved?.hash) return;

      const url = resolved ? URL.createObjectURL(resolved.image) : undefined;
      if (resolved && url) activeImages.set(seat, { hash: resolved.hash, url });
      else activeImages.delete(seat);
      if (previous) URL.revokeObjectURL(previous.url);

      if (seat === undefined) useGameSleeveImage.setState({ legacyViewerUrl: url });
      else useGameSleeveImage.setState((state) => {
        const urls = { ...state.urls };
        if (url) urls[seat] = url;
        else delete urls[seat];
        return { urls };
      });
    }).catch(() => {});
  };
  if (Array.isArray(bindings)) load(bindings);
  else if (bindings) {
    for (const [seat, hashes] of Object.entries(bindings)) {
      if (hashes) load(hashes, Number(seat));
    }
  }
}

if (typeof window !== "undefined") {
  const refreshActiveBindings = () => {
    const { gameId } = useGameSleeveImage.getState();
    if (gameId !== null && activeBindings) refreshGameSleeve();
  };
  window.addEventListener(CUSTOM_SLEEVES_CHANGED_EVENT, refreshActiveBindings);
  window.addEventListener("focus", refreshActiveBindings);
}
