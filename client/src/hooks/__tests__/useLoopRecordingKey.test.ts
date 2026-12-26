import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameState, LoopDetectionMode, LoopRecordingKey, PhaseStopScope } from "../../adapter/types";
import { dispatchActionForGameSession } from "../../game/dispatch";
import { nextGameSessionGeneration, useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useLoopRecordingKey } from "../useLoopRecordingKey";

vi.mock("../../game/dispatch", () => ({ dispatchActionForGameSession: vi.fn() }));

const adapter = {} as EngineAdapter;

const HELD: LoopRecordingKey = { Held: { scope: "AllTurns" } };

function engineState(mode: LoopDetectionMode["type"], held: Record<number, PhaseStopScope> = {}): GameState {
  return { loop_detection: { type: mode }, loop_keys_held: held, players: [] } as unknown as GameState;
}

/** The keys sent, in order, as "Held" or "Released". */
const keySends = () =>
  vi.mocked(dispatchActionForGameSession).mock.calls.flatMap(([action]) =>
    action.type === "SetLoopRecordingKey" ? [action.data.key === "Released" ? "Released" : "Held"] : [],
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
      const held: Record<number, PhaseStopScope> = action.data.key === "Released" ? {} : { 0: "AllTurns" };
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

  it("reports Control edges while the log search has focus", async () => {
    engineTakesSends();
    useGameStore.setState({ gameState: engineState("Tournament") });
    renderHook(() => useLoopRecordingKey());

    const log = document.createElement("aside");
    log.dataset.gameLogPanel = "";
    const search = document.createElement("input");
    log.append(search);
    document.body.append(log);
    try {
      search.focus();
      for (const type of ["keydown", "keyup"] as const) {
        act(() => search.dispatchEvent(new KeyboardEvent(type, { key: "Control", bubbles: true })));
      }
      await waitFor(() => expect(keySends()).toEqual(["Held", "Released"]));
    } finally {
      log.remove();
    }
  });

  it("sends the engine's key shape: an all-turns hold, then a release", async () => {
    engineTakesSends();
    useGameStore.setState({ gameState: engineState("Tournament") });
    renderHook(() => useLoopRecordingKey());

    key("keydown", "Control");
    key("keyup", "Control");

    await waitFor(() => expect(vi.mocked(dispatchActionForGameSession).mock.calls.map(([action]) => action)).toEqual([
      { type: "SetLoopRecordingKey", data: { key: HELD } },
      { type: "SetLoopRecordingKey", data: { key: "Released" } },
    ]));
  });

  it("sends a release and a new press made while the first press is still in flight, in order", async () => {
    // Each reply lands the engine state its send produced.
    const replies: Array<() => void> = [];
    vi.mocked(dispatchActionForGameSession).mockImplementation((action) => new Promise<boolean>((resolve) => {
      replies.push(() => {
        const sent = action.type === "SetLoopRecordingKey" ? action.data.key : "Released";
        useGameStore.setState({ gameState: engineState("Tournament", sent === "Released" ? {} : { 0: "AllTurns" }) });
        resolve(true);
      });
    }));
    useGameStore.setState({ gameState: engineState("Tournament") });
    renderHook(() => useLoopRecordingKey());

    key("keydown", "Control");
    key("keyup", "Control");
    key("keydown", "Control");

    expect(keySends()).toEqual(["Held", "Released", "Held"]);
    await act(async () => {
      for (const reply of replies.splice(0)) reply();
    });
    expect(keySends()).toEqual(["Held", "Released", "Held"]);
  });

  it("releases a key the engine holds for the seat when no key is down", async () => {
    engineTakesSends();
    useGameStore.setState({ gameState: engineState("Tournament", { 0: "AllTurns" }) });
    renderHook(() => useLoopRecordingKey());

    await waitFor(() => expect(keySends()).toEqual(["Released"]));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(keySends()).toEqual(["Released"]);
  });

  it("sends a release once when the engine refuses it", async () => {
    useGameStore.setState({ gameState: engineState("Tournament", { 0: "AllTurns" }) });
    renderHook(() => useLoopRecordingKey());

    await waitFor(() => expect(keySends()).toEqual(["Released"]));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(keySends()).toEqual(["Released"]);
  });

  it("leaves no unhandled rejection when the engine refuses a key edge", async () => {
    const unhandled: unknown[] = [];
    const record = (reason: unknown) => unhandled.push(reason);
    process.on("unhandledRejection", record);
    try {
      vi.mocked(dispatchActionForGameSession).mockRejectedValue(new Error("refused"));
      useGameStore.setState({ gameState: engineState("Tournament") });
      renderHook(() => useLoopRecordingKey());

      key("keydown", "Control");
      key("keyup", "Control");
      await waitFor(() => expect(keySends()).toEqual(["Held", "Released"]));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(unhandled).toEqual([]);
    } finally {
      process.off("unhandledRejection", record);
    }
  });

  it("reads an own-turn engine entry as no key down", async () => {
    useGameStore.setState({ gameState: engineState("Tournament", { 0: "OwnTurn" }) });
    renderHook(() => useLoopRecordingKey());

    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(keySends()).toEqual([]);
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
