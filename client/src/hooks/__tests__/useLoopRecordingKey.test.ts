import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameState, LoopDetectionMode } from "../../adapter/types";
import { dispatchActionForGameSession } from "../../game/dispatch";
import { nextGameSessionGeneration, useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useLoopRecordingKey } from "../useLoopRecordingKey";

vi.mock("../../game/dispatch", () => ({ dispatchActionForGameSession: vi.fn() }));

const adapter = {} as EngineAdapter;

function engineState(mode: LoopDetectionMode["type"], held: number[] = []): GameState {
  return { loop_detection: { type: mode }, loop_keys_held: held, players: [] } as unknown as GameState;
}

/** The keys sent, in order. */
const keySends = () =>
  vi.mocked(dispatchActionForGameSession).mock.calls.flatMap(([action]) =>
    action.type === "SetLoopRecordingKey" ? [action.data.key] : [],
  );

function key(type: "keydown" | "keyup", name: string, repeat = false) {
  act(() => {
    window.dispatchEvent(new KeyboardEvent(type, { key: name, repeat }));
  });
}

/** The engine takes each send: its state then holds the seat's key as sent. */
function engineTakesSends() {
  vi.mocked(dispatchActionForGameSession).mockImplementation(async (action) => {
    if (action.type === "SetLoopRecordingKey") {
      const held = action.data.key === "Held" ? [0] : [];
      act(() => useGameStore.setState({ gameState: engineState("Tournament", held) }));
    }
    return true;
  });
}

describe("useLoopRecordingKey", () => {
  const platform = navigator.platform;

  beforeEach(() => {
    vi.mocked(dispatchActionForGameSession).mockReset().mockResolvedValue(true);
    useMultiplayerStore.setState({ isSpectator: false });
    useGameStore.setState({
      adapter,
      gameState: null,
      gameMode: null,
      pendingUndoId: null,
      gameSessionGeneration: nextGameSessionGeneration(),
    });
    Object.defineProperty(navigator, "platform", { value: "Linux x86_64", configurable: true });
  });

  afterEach(() => {
    cleanup();
    Object.defineProperty(navigator, "platform", { value: platform, configurable: true });
  });

  it("reports a Control press once and its release, on keyup and on blur", async () => {
    engineTakesSends();
    useGameStore.setState({ gameState: engineState("Tournament") });
    renderHook(() => useLoopRecordingKey());

    key("keydown", "Control");
    await waitFor(() => expect(keySends()).toEqual(["Held"]));
    key("keydown", "Control", true);
    key("keydown", "Control");
    key("keyup", "Control");
    await waitFor(() => expect(keySends()).toEqual(["Held", "Released"]));

    key("keydown", "Control");
    await waitFor(() => expect(keySends()).toEqual(["Held", "Released", "Held"]));
    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    await waitFor(() => expect(keySends()).toEqual(["Held", "Released", "Held", "Released"]));
  });

  it("uses the Meta key on macOS", async () => {
    Object.defineProperty(navigator, "platform", { value: "MacIntel", configurable: true });
    useGameStore.setState({ gameState: engineState("Tournament") });
    renderHook(() => useLoopRecordingKey());

    key("keydown", "Control");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(keySends()).toEqual([]);
    key("keydown", "Meta");
    await waitFor(() => expect(keySends()).toEqual(["Held"]));
  });

  it("sends nothing under Interactive or for a spectator", async () => {
    useGameStore.setState({ gameState: engineState("Interactive") });
    const interactive = renderHook(() => useLoopRecordingKey());
    key("keydown", "Control");
    interactive.unmount();

    useMultiplayerStore.setState({ isSpectator: true });
    useGameStore.setState({ gameState: engineState("Tournament") });
    renderHook(() => useLoopRecordingKey());
    key("keydown", "Control");

    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(keySends()).toEqual([]);
  });
});
