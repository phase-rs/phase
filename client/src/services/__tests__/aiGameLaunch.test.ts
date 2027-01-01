import { beforeEach, describe, expect, it, vi } from "vitest";

import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { loadActiveGame, saveActiveGame, useGameStore } from "../../stores/gameStore";
import { launchAiGame } from "../aiGameLaunch";
import { captureLaunchDeck } from "../deckSubmission";

const QUERY = "difficulty=Hard&format=Standard&players=2&match=bo1";

function launchedGameId(navigate: ReturnType<typeof vi.fn>): string {
  const [url] = navigate.mock.calls[0] as [string, unknown];
  return url.slice("/game/".length, url.indexOf("?"));
}

describe("launchAiGame", () => {
  beforeEach(() => {
    localStorage.clear();
    useGameStore.setState({ gameId: null });
  });

  it("writes the resume pointer and navigates with one fresh id", () => {
    const navigate = vi.fn();
    const formatConfig = FORMAT_DEFAULTS.Standard;
    const aiSeats = [{ difficulty: "Hard", deckId: null }];

    launchAiGame(navigate, {
      formatConfig,
      resume: { difficulty: "Hard", aiSeats, pile: "Pile A" },
      query: QUERY,
    });

    expect(navigate).toHaveBeenCalledOnce();
    const id = launchedGameId(navigate);
    expect(loadActiveGame()).toEqual({
      id,
      mode: "ai",
      formatConfig,
      difficulty: "Hard",
      aiSeats,
      pile: "Pile A",
    });
    expect(navigate).toHaveBeenCalledWith(`/game/${id}?mode=ai&${QUERY}`, expect.anything());
    expect(navigate.mock.calls[0][1]).toStrictEqual({ state: { formatConfig, freshAiGameId: id, aiSeats } });
    expect(useGameStore.getState().gameId).toBe(id);
  });

  it("leaves an existing pointer untouched when the route keeps none", () => {
    const seed = { id: "older-game", mode: "ai" as const, difficulty: "Medium" };
    saveActiveGame(seed);
    const navigate = vi.fn();

    launchAiGame(navigate, { formatConfig: FORMAT_DEFAULTS.Standard, resume: null, query: QUERY });

    expect(navigate).toHaveBeenCalledOnce();
    expect(useGameStore.getState().gameId).toBe(launchedGameId(navigate));
    expect(loadActiveGame()).toEqual(seed);
  });

  it("carries the launch deck in router state", () => {
    const navigate = vi.fn();
    const launchDeck = captureLaunchDeck(null);

    launchAiGame(navigate, {
      formatConfig: FORMAT_DEFAULTS.Standard,
      resume: { difficulty: "Medium" },
      query: QUERY,
      launchDeck,
    });

    expect(navigate.mock.calls[0][1].state.launchDeck).toBe(launchDeck);
  });
});
