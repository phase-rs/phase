import type { ShuffleMode } from "../adapter/types";

/**
 * The local-game URL is a user-controlled serialization boundary. Keep the
 * query representation beside its parser so every ShuffleMode round-trips
 * through GameSetupPage -> GamePage.
 */
export function shuffleModeFromQuery(value: string | null): ShuffleMode {
  switch (value?.toLowerCase()) {
    case "balanced":
      return "Balanced";
    default:
      return "Random";
  }
}

export function shuffleModeToQuery(mode: ShuffleMode): string | null {
  switch (mode) {
    case "Random":
      return null;
    case "Balanced":
      return "balanced";
  }

  const unreachable: never = mode;
  return unreachable;
}
