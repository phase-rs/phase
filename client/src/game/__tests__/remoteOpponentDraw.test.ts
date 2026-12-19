/**
 * An online opponent's draw, replayed from what the engine really sends them.
 *
 * `opponent-draw-wire.json` is written by the engine's own projection test
 * (`cr121_opponent_draw_projection.rs`): the viewer's snapshots before and after one resolving
 * action and the viewer's filtered events. Here each update goes through the client's remote
 * update path, so a lost count, a reordered event or a missing presentation fails the test
 * rather than a hand-built fixture standing in for them.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineSnapshot, GameEvent } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { director } from "../../animation/director";
import type { AnimationStep } from "../../animation/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import { buildGameState, buildLegalActionsResult, buildPlayers } from "../../test/factories/gameStateFactory";
import wire from "../../test/fixtures/opponent-draw-wire.json";
import { processRemoteUpdate } from "../dispatch";

/** What the engine's projection test records of a viewer's snapshot: the hands and the objects in them. */
interface Seen {
  active_player: number;
  players: { id: number; hand: number[] }[];
  objects: Record<string, {
    id: number; owner: number; controller: number; zone: "Hand"; name?: string | null;
    face_down: boolean; display_visible_to_viewer: boolean;
  }>;
}
type Update = { before: Seen; after: Seen; events: unknown };
type Wire = Record<"divination" | "tutor" | "timetwister", Record<"opponent" | "spectator", Update>>;
const golden = wire as unknown as Wire;

const snapshotOf = (seen: Seen): EngineSnapshot => ({
  state: buildGameState({
    active_player: seen.active_player,
    players: buildPlayers(seen.players),
    objects: buildObjectMap(...Object.values(seen.objects).map(({ name, ...object }) =>
      buildGameObject({ ...object, name: name ?? "" }))),
  }),
  legalResult: buildLegalActionsResult({ actions: [] }),
  seq: nextSnapshotSeq(),
});

/** Present one update the way the client does and return the draw flights it asked for. */
async function flightsFor(update: Update, viewer: "opponent" | "spectator") {
  useGameStore.setState({ gameMode: viewer === "opponent" ? "online" : "spectate" });
  useMultiplayerStore.setState({ activePlayerId: viewer === "opponent" ? 1 : null, isSpectator: viewer === "spectator" });
  useGameStore.getState().commitEngineSnapshot(snapshotOf(update.before), { events: [] });
  const played: AnimationStep[][] = [];
  vi.spyOn(director, "play").mockImplementation(async ({ steps }) => {
    played.push([...steps]);
  });
  await processRemoteUpdate(snapshotOf(update.after), update.events as GameEvent[]);
  return played.flat().flatMap(({ effects }) => effects).filter(({ drawFlight }) => drawFlight);
}

describe("an online opponent's draw, from the engine's own projection", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("carries two counts and no card for Divination", () => {
    const events = golden.divination.opponent.events as GameEvent[];
    expect(events.filter((event) => event.type === "CardsDrawn")).toHaveLength(2);
    expect(events.some((event) => event.type === "CardDrawn")).toBe(false);
    // The spell leaves the stack last (CR 608.2n), after both counts.
    const counts = events.map((event, index) => (event.type === "CardsDrawn" ? index : -1)).filter((i) => i >= 0);
    const graveyard = events.findIndex((event) => event.type === "ZoneChanged" && event.data.to === "Graveyard");
    expect(graveyard).toBeGreaterThan(Math.max(...counts));
  });

  it("flies two cards into the opponent's hand for the seat across the table", async () => {
    const flights = await flightsFor(golden.divination.opponent, "opponent");
    expect(flights.map(({ drawFlight }) => [drawFlight!.ownerId, drawFlight!.slotIndex, drawFlight!.drawCount]))
      .toEqual([[0, 0, 2], [0, 1, 2]]);
  });

  it("flies seat 0's two cards into the bottom hand for a spectator", async () => {
    const flights = await flightsFor(golden.divination.spectator, "spectator");
    expect(flights.map(({ drawFlight }) => [drawFlight!.ownerId, drawFlight!.slotIndex, drawFlight!.drawCount]))
      .toEqual([[0, 0, 2], [0, 1, 2]]);
  });

  it("tells the viewer which hand slot each of Timetwister's seven draws filled, and names no card", () => {
    for (const viewer of ["opponent", "spectator"] as const) {
      const { events } = golden.timetwister[viewer];
      const slots = (events as GameEvent[])
        .flatMap((event) => (event.type === "CardsDrawn" && event.data.player_id === 0 ? [event.data.hand_slot] : []));
      expect(slots.slice().sort(), viewer).toEqual([0, 1, 2, 3, 4, 5, 6]);
      expect((events as GameEvent[]).some((event) => event.type === "CardDrawn" && event.data.player_id === 0)).toBe(false);
    }
  });

  it("flies all seven of the seat's Timetwister draws, the two cards drawn again included", async () => {
    // Two of the seven were already in that hand before the update, so the hands alone show five new ids.
    const { before, after } = golden.timetwister.opponent;
    const kept = before.players[0].hand.filter((id) => after.players[0].hand.includes(id));
    expect(kept).toHaveLength(2);
    for (const viewer of ["opponent", "spectator"] as const) {
      const flights = await flightsFor(golden.timetwister[viewer], viewer);
      expect(flights.filter(({ drawFlight }) => drawFlight!.ownerId === 0), viewer).toHaveLength(7);
    }
  });

  it("flies nothing for a search (Demonic Tutor)", async () => {
    expect(await flightsFor(golden.tutor.opponent, "opponent")).toHaveLength(0);
    expect(await flightsFor(golden.tutor.spectator, "spectator")).toHaveLength(0);
  });
});
