import { create } from "zustand";

import type { PlayerId } from "../adapter/types";
import { readCustomSleeve } from "./customSleeves";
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

  const previous = useGameSleeveImage.getState();
  if (previous.gameId === gameId && selection === undefined) return;
  const request = {};
  activeRequest = request;
  for (const url of [...Object.values(previous.urls), previous.legacyViewerUrl]) {
    if (url) URL.revokeObjectURL(url);
  }
  useGameSleeveImage.setState({ gameId, urls: {}, legacyViewerUrl: undefined });

  const load = (hashes: readonly string[], seat?: PlayerId) => {
    if (!hashes.length) return;
    void readCustomSleeve(hashes).then((image) => {
      if (!image || activeRequest !== request) return;
      const url = URL.createObjectURL(image);
      if (seat === undefined) useGameSleeveImage.setState({ legacyViewerUrl: url });
      else useGameSleeveImage.setState((state) => ({ urls: { ...state.urls, [seat]: url } }));
    }).catch(() => {});
  };
  if (Array.isArray(bindings)) load(bindings);
  else if (bindings) {
    for (const [seat, hashes] of Object.entries(bindings)) {
      if (hashes) load(hashes, Number(seat));
    }
  }
}
