import { create } from "zustand";

import type { PlayerId } from "../adapter/types";
import { CUSTOM_SLEEVES_CHANGED_EVENT, resolveCustomSleeve } from "./customSleeves";
import { isCustomSleeve } from "./sleeves";

const BINDINGS_KEY = "phase-local-game-sleeves";
const MAX_RECENT_GAMES = 24;

export type GameSleeveBindings = Partial<Record<PlayerId, readonly string[]>>;
export type GameSleeveUrls = Partial<Record<PlayerId, string>>;
type StoredBinding = GameSleeveBindings | string[];

type GameSleeveImages = {
  gameId: string | null;
  urls: GameSleeveUrls;
  legacyViewerUrl?: string;
};

export const useGameSleeveImage = create<GameSleeveImages>(() => ({ gameId: null, urls: {} }));

export function gameSleeveUrlForSeat(
  images: GameSleeveImages, gameId: string | null, seat: PlayerId | undefined, viewer: PlayerId | null,
): string | undefined {
  if (viewer === null || seat === undefined || images.gameId !== gameId) return;
  return images.urls[seat] ?? (seat === viewer ? images.legacyViewerUrl : undefined);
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
  useGameSleeveImage.setState({ gameId, urls: {}, legacyViewerUrl: undefined });
  refreshGameSleeve();
}

/** Return the binding used by the active host board, including legacy owner bindings. */
export function activeHostedSleeveBindings(gameId: string): GameSleeveBindings | undefined {
  if (useGameSleeveImage.getState().gameId !== gameId) return undefined;
  return Array.isArray(activeBindings) ? { 0: activeBindings } : activeBindings;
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
