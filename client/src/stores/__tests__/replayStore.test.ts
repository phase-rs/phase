import { afterEach, describe, expect, it, vi } from "vitest";
import type { ReplayHeader } from "../../adapter/types";
import { formatConfigFactory, gameStateFactory } from "../../test/factories/gameStateFactory";

type Step = "initialize" | "loadReplay" | "header" | "seek";
const STEPS: Step[] = ["initialize", "loadReplay", "header", "seek"];

const h = vi.hoisted(() => ({
  parkFirstAt: null as string | null,
  release: null as null | (() => void),
  built: [] as Array<Record<string, ReturnType<typeof vi.fn>>>,
}));

vi.mock("../../adapter/replay-adapter", () => ({
  ReplayAdapter: vi.fn().mockImplementation(function () {
    const index = h.built.length;
    const step = <T,>(name: string, value: T) =>
      vi.fn(() =>
        index === 0 && h.parkFirstAt === name
          ? new Promise<T>((resolve) => { h.release = () => resolve(value); })
          : Promise.resolve(value),
      );
    const formatConfig = formatConfigFactory.build();
    const state = gameStateFactory.build({ format_config: formatConfig });
    const header: ReplayHeader = {
      format_config: formatConfig,
      match_config: { match_type: "Bo1" },
      player_count: state.players.length,
      first_player: 0,
      seed: 1,
      deck_data: null,
    };
    const adapter = {
      initialize: step("initialize", undefined),
      loadReplay: step("loadReplay", 3),
      header: step("header", header),
      seek: step("seek", state),
      dispose: vi.fn(),
    };
    h.built.push(adapter);
    return adapter;
  }),
}));

import { useReplayStore } from "../replayStore";
import { useGameStore } from "../gameStore";
import { useMultiplayerStore } from "../multiplayerStore";
import { useUiStore } from "../uiStore";

const flush = async () => {
  for (let i = 0; i < 20; i++) await Promise.resolve();
};

describe("replayStore.loadReplay currency", () => {
  afterEach(() => {
    useReplayStore.getState().unload();
    h.built.length = 0;
    h.parkFirstAt = null;
    h.release = null;
    useMultiplayerStore.setState({
      playerNames: new Map(),
      opponentDisplayName: null,
      playerAvatars: new Map(),
      disconnectedPlayers: new Set(),
      playerLatencies: {},
      connectionStatus: "disconnected",
    });
  });

  it.each(STEPS)("unload() while the load is parked in %s disposes the adapter and publishes nothing", async (parked) => {
    h.parkFirstAt = parked;
    const load = useReplayStore.getState().loadReplay("{}");
    await flush();
    const adapter = h.built[0];
    expect(adapter[parked]).toHaveBeenCalledOnce();

    useReplayStore.getState().unload();
    h.release!();
    await expect(load).resolves.toBeUndefined();
    await flush();

    expect(adapter.dispose).toHaveBeenCalledOnce();
    for (const later of STEPS.slice(STEPS.indexOf(parked) + 1)) expect(adapter[later]).not.toHaveBeenCalled();
    expect(useReplayStore.getState()).toMatchObject({ adapter: null, isLoading: false, error: null });
    expect(useGameStore.getState().adapter).toBeNull();
    expect(useGameStore.getState().gameId).not.toBe("replay");
  });

  it("a second loadReplay supersedes a parked one and alone publishes", async () => {
    h.parkFirstAt = "initialize";
    const first = useReplayStore.getState().loadReplay("{}");
    await flush();
    await useReplayStore.getState().loadReplay("{}");
    h.release!();
    await expect(first).resolves.toBeUndefined();
    await flush();

    const [stale, current] = h.built;
    expect(stale.dispose).toHaveBeenCalledOnce();
    expect(stale.loadReplay).not.toHaveBeenCalled();
    expect(current.dispose).not.toHaveBeenCalled();
    expect(useReplayStore.getState().adapter).toBe(current);
    expect(useGameStore.getState().adapter).toBe(current);
    expect(useGameStore.getState().gameId).toBe("replay");
  });

  it("publishes a replay without the previous game's player names", async () => {
    useMultiplayerStore.setState({
      playerNames: new Map([[0, "Ada"], [1, "Grace"]]),
      opponentDisplayName: "Grace",
    });

    await useReplayStore.getState().loadReplay("{}");

    expect(useGameStore.getState()).toMatchObject({ gameId: "replay", gameMode: "spectate" });
    expect(useMultiplayerStore.getState()).toMatchObject({
      playerNames: new Map(),
      opponentDisplayName: null,
    });
  });

  it("publishes a replay without the previous game's avatars", async () => {
    useMultiplayerStore.setState({
      playerAvatars: new Map([
        [0, { kind: "card" as const, cardName: "Jace, the Mind Sculptor" }],
        [1, { kind: "card" as const, cardName: "Liliana of the Veil" }],
      ]),
    });

    await useReplayStore.getState().loadReplay("{}");

    expect(useMultiplayerStore.getState().playerAvatars.size).toBe(0);
  });

  it("publishes a replay without the previous game's connection marks", async () => {
    useMultiplayerStore.setState({
      connectionStatus: "connected",
      disconnectedPlayers: new Set([1]),
      playerLatencies: { 0: 0, 1: 42 },
    });

    await useReplayStore.getState().loadReplay("{}");

    expect(useMultiplayerStore.getState()).toMatchObject({
      connectionStatus: "disconnected",
      disconnectedPlayers: new Set(),
      playerLatencies: {},
    });
  });
});

describe("replayStore.unload viewer state", () => {
  it("closes an open scheme viewer when playback is left", async () => {
    await useReplayStore.getState().loadReplay("{}");
    useUiStore.getState().setSchemesDialogOpen(true);

    useReplayStore.getState().unload();

    expect(useUiStore.getState().schemesDialogOpen).toBe(false);
    h.built.length = 0;
  });
});
