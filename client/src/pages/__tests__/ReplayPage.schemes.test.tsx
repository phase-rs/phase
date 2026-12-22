import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";

import { ReplayPage } from "../ReplayPage";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import { buildGameState, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";

const { replayState } = vi.hoisted(() => ({
  replayState: {
    adapter: {} as object | null,
    isLoading: false,
    error: null as string | null,
    loadReplay: vi.fn(),
    unload: vi.fn(),
  },
}));

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));
vi.mock("../../stores/replayStore", () => ({
  useReplayStore: (selector: (state: typeof replayState) => unknown) => selector(replayState),
}));
// The real board mounts the Archenemy panel; the rest of it is not under test.
vi.mock("../../components/board/GameBoard", async () => {
  const { ArchenemyPanel } = await import("../../components/board/ArchenemyPanel");
  return { GameBoard: () => <ArchenemyPanel /> };
});
vi.mock("../../components/replay/ReplayControls", () => ({ ReplayControls: () => null }));

describe("ReplayPage scheme viewer", () => {
  beforeEach(() => {
    const gameState = buildGameState({
      objects: buildObjectMap(
        buildGameObject({
          id: 77,
          card_id: 177,
          zone: "Command",
          name: "Feed the Machine",
          card_types: { supertypes: [], core_types: ["Scheme"], subtypes: [] },
          entered_battlefield_turn: null,
        }),
      ),
      next_object_id: 78,
      waiting_for: buildPriorityWaitingFor(),
      derived: {
        archenemy: {
          archenemy: 0,
          scheme_deck_count: 19,
          active_scheme_ids: [77],
          hero_player_ids: [1],
          scheme_history: [{ name: "Feed the Machine", turn_number: 2 }],
        },
      },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode: "spectate" });
    useUiStore.setState({ schemesDialogOpen: false });
  });

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameState: null, waitingFor: null, gameMode: null });
    useUiStore.setState({ schemesDialogOpen: false });
  });

  it("opens the viewer from the board's scheme controls during playback", async () => {
    render(
      <MemoryRouter>
        <ReplayPage />
      </MemoryRouter>,
    );
    expect(screen.queryByRole("dialog")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "View Feed the Machine" }));

    const dialog = screen.getByRole("dialog");
    // The active card and its one recorded entry.
    expect(within(dialog).getAllByRole("img", { name: "Feed the Machine" })).toHaveLength(2);
    expect(within(dialog).getAllByRole("listitem")).toHaveLength(1);
  });
});
