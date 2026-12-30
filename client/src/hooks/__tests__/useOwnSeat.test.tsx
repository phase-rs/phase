import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useOwnSeat } from "../useOwnSeat";
import { usePlayerId } from "../usePlayerId";

describe("useOwnSeat", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("is undefined for a watcher, who has no seat, while the board still draws from seat 0", () => {
    useGameStore.setState({ gameMode: "spectate" });
    const { result } = renderHook(() => ({ ownSeat: useOwnSeat(), seat: usePlayerId() }));

    expect(result.current.ownSeat).toBeUndefined();
    expect(result.current.seat).toBe(0);
  });

  it("is seat 0 for a seated solo viewer", () => {
    useGameStore.setState({ gameMode: "ai" });
    const { result } = renderHook(() => useOwnSeat());

    expect(result.current).toBe(0);
  });

  it("keeps the seat of a knocked-out player in an online game", () => {
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: true });
    const { result } = renderHook(() => useOwnSeat());

    expect(result.current).toBe(1);
  });
});
