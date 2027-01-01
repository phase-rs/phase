import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { nextSnapshotSeq, type EngineSnapshot } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { GameBoard } from "../../board/GameBoard.tsx";
import { TargetingOverlay } from "../TargetingOverlay.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
}));

function secondSacrificeSnapshot(): EngineSnapshot {
  const selectedByP0 = [
    gameObjectFactory.land().onBattlefield().ownedBy(0).withId(10).named("Mountain").build(),
    gameObjectFactory.land().onBattlefield().ownedBy(0).withId(12).named("Forest").build(),
    gameObjectFactory.land().onBattlefield().ownedBy(0).withId(11).named("Swamp").build(),
    gameObjectFactory.land().onBattlefield().ownedBy(0).withId(13).named("Island").build(),
  ];
  const p0Dralnu = gameObjectFactory.creature(3, 3).legendary().onBattlefield().ownedBy(0)
    .withId(14).named("Dralnu, Lich Lord").build();
  const p1Dralnu = gameObjectFactory.creature(3, 3).legendary().onBattlefield().ownedBy(1)
    .withId(24).named("Dralnu, Lich Lord").build();
  const p1Lands = ["Island", "Plains", "Forest", "Swamp"].map((name, index) =>
    gameObjectFactory.land().onBattlefield().ownedBy(1).withId(20 + index).named(name).build(),
  );
  return {
    seq: nextSnapshotSeq(),
    legalResult: buildLegalActionsResult(),
    state: gameStateFactory.withPlayers(0, 1)
      .withObjects(...selectedByP0, p0Dralnu, ...p1Lands, p1Dralnu)
      .effectZoneChoice({
        player: 1,
        cards: [...p1Lands.map(({ id }) => id), p1Dralnu.id],
        count: 4,
        source_id: p1Dralnu.id,
        effect_kind: "Sacrifice",
        zone: "Battlefield",
        destination: null,
        prior_choices: selectedByP0.map(({ id, name }) => ({
          player: 0,
          chosen: { id, public_name: name },
        })),
      })
      .build(),
  };
}

function renderSnapshot(snapshot: EngineSnapshot, viewer: number) {
  const dispatch = dispatchActionMock.mockClear();
  act(() => {
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: viewer, playerNames: new Map([[0, "Alice"], [1, "Bob"]]) });
    expect(useGameStore.getState().commitEngineSnapshot(snapshot)).toBe(true);
  });
  return {
    dispatch,
    ...render(<>
      <GameBoard effectiveMultiplayerBoardLayout="focused" />
      <TargetingOverlay />
    </>),
  };
}

describe("battlefield sacrifice history", () => {
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, playerNames: new Map() });
  });

  it.each(["fresh", "reconnected"] as const)("shows four P0 selections and accepts P1's answer from a %s snapshot", (delivery) => {
    const snapshot = secondSacrificeSnapshot();
    // Rejoin directly at the second prompt, with no first answer or events in the client stores.
    const { container, dispatch } = renderSnapshot(
      delivery === "reconnected" ? JSON.parse(JSON.stringify(snapshot)) : snapshot,
      1,
    );
    const prompt = within(screen.getByRole("dialog", { name: "Sacrifice 4 permanents" }));
    const history = prompt.getByRole("list", { name: "Previous choices" });
    expect(within(history).getAllByRole("listitem").map((row) => row.textContent)).toEqual([
      "Alice — Mountain · Object #10",
      "Alice — Forest · Object #12",
      "Alice — Swamp · Object #11",
      "Alice — Island · Object #13",
    ]);
    expect(within(history).queryByRole("button")).toBeNull();
    expect(prompt.getByRole("button", { name: "Sacrifice (0/4)" })).toBeDisabled();

    for (const id of [10, 12, 11, 13]) {
      expect(container.querySelector(`[data-permanent-card="${id}"]`)).toBeInTheDocument();
    }
    for (const id of [20, 21, 22, 23]) {
      const card = container.querySelector(`[data-permanent-card="${id}"]`);
      expect(card).toBeInTheDocument();
      fireEvent.click(card!);
    }

    const confirm = prompt.getByRole("button", { name: "Sacrifice (4/4)" });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCards",
      data: { cards: [20, 21, 22, 23] },
    });
  });

  it("keeps the prompt and history out of the non-acting player's view", () => {
    renderSnapshot(secondSacrificeSnapshot(), 0);

    expect(screen.queryByRole("dialog", { name: "Sacrifice 4 permanents" })).toBeNull();
    expect(screen.queryByRole("list", { name: "Previous choices" })).toBeNull();
  });
});

/** Keldon Firebombers: P0 (five lands) has kept three; P1 (four lands) chooses next. */
function secondKeeperSnapshot(): EngineSnapshot {
  const land = (id: number, player: number, name: string) =>
    gameObjectFactory.land().onBattlefield().ownedBy(player).withId(id).named(name).build();
  const p0Lands = ["Mountain", "Forest", "Swamp", "Island", "Plains"].map((name, i) => land(10 + i, 0, name));
  const p1Lands = ["Island", "Plains", "Forest", "Swamp"].map((name, i) => land(20 + i, 1, name));
  const firebombers = gameObjectFactory.creature(3, 3).onBattlefield().ownedBy(0)
    .withId(30).named("Keldon Firebombers").build();
  return {
    seq: nextSnapshotSeq(),
    legalResult: buildLegalActionsResult(),
    state: gameStateFactory.withPlayers(0, 1)
      .withObjects(...p0Lands, ...p1Lands, firebombers)
      .waitingFor({
        type: "KeepExactPermanentsChoice",
        data: {
          player: 1,
          target_player: 1,
          eligible: p1Lands.map(({ id }) => id),
          required_count: 3,
          chooser_scope: "EachPlayerSelf",
          source_id: firebombers.id,
          source_controller: 0,
          remaining_players: [],
          all_kept: [10, 12, 14],
          prior_choices: [p0Lands[0], p0Lands[2], p0Lands[4]].map(({ id, name }) => ({
            player: 0,
            chosen: { id, public_name: name },
          })),
          scoped_players: [0, 1],
        },
      })
      .build(),
  };
}

// CR 101.4b: a player knows the choices made by the previous players.
describe("battlefield keeper history", () => {
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, playerNames: new Map() });
  });

  it("shows P1 the three lands P0 kept before P1 confirms", () => {
    const { container, dispatch } = renderSnapshot(secondKeeperSnapshot(), 1);
    const history = screen.getByRole("list", { name: "Previous choices" });
    expect(within(history).getAllByRole("listitem").map((row) => row.textContent)).toEqual([
      "Alice — Mountain · Object #10",
      "Alice — Swamp · Object #12",
      "Alice — Plains · Object #14",
    ]);
    expect(dispatch).not.toHaveBeenCalled();

    for (const id of [20, 21, 22]) {
      fireEvent.click(container.querySelector(`[data-permanent-card="${id}"]`)!);
    }
    fireEvent.click(screen.getByRole("button", { name: "Confirm (3/3)" }));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({
      type: "ChooseKeptPermanents",
      data: { kept: [20, 21, 22] },
    });
  });

  // CR 800.4a: P1 kept P0's Mountain through Annex, then conceded. P0 controls
  // it again, but the engine's history still names P1.
  it("credits the player who chose, not the kept land's current controller", () => {
    const snapshot = secondKeeperSnapshot();
    const { waiting_for: prompt } = snapshot.state;
    if (prompt.type !== "KeepExactPermanentsChoice") throw new Error("Expected a keep prompt");
    prompt.data = {
      ...prompt.data,
      player: 2,
      target_player: 2,
      scoped_players: [0, 1, 2],
      all_kept: [10],
      prior_choices: [{ player: 1, chosen: { id: 10, public_name: "Mountain" } }],
    };
    renderSnapshot(snapshot, 2);

    const history = screen.getByRole("list", { name: "Previous choices" });
    expect(within(history).getAllByRole("listitem").map((row) => row.textContent)).toEqual([
      "Bob — Mountain · Object #10",
    ]);
  });

  it("keeps the history out of the non-acting player's view", () => {
    renderSnapshot(secondKeeperSnapshot(), 0);

    expect(screen.queryByRole("list", { name: "Previous choices" })).toBeNull();
  });
});
