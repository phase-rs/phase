/**
 * Hosting with no deck chosen opens the online deck picker for the submitted game, whose
 * match type decides which published decks it offers. Runs the real grid (`MyDecks`); the
 * engine's compatibility check is stubbed with its best-of-three sideboard rule.
 */
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { MatchType } from "../../adapter/types";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { MultiplayerPage } from "../MultiplayerPage";

const harness = vi.hoisted(() => ({ hostSetup: null as Record<string, unknown> | null }));

vi.mock("../../components/lobby/HostSetup", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../components/lobby/HostSetup")>(),
  HostSetup: (props: Record<string, unknown>) => {
    harness.hostSetup = props;
    return <div data-testid="host-setup" />;
  },
}));
vi.mock("../../components/lobby/LobbyView", () => ({ LobbyView: () => null }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../hooks/useCardImage", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ warmCardDatabase: () => Promise.resolve() }),
}));
vi.mock("../../services/engineRuntime", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/engineRuntime")>(),
  deckSupplyForFormat: vi.fn(async () => "PlayerBuilt"),
}));
vi.mock("../../services/deckCompatibility", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/deckCompatibility")>(),
  ...await import("../../test/helpers/sideboardRuleEngine"),
}));
vi.mock("../../hooks/useDecks", async (importOriginal) => {
  const deck = { name: "Elspeth", code: "DDF", type: "Duel Deck", coveragePct: 100, mainBoard: [{ name: "Plains", count: 60 }] };
  const decks = {
    Elspeth_DDF: deck,
    // No published Duel Deck has a sideboard; this one shows what the engine accepts is listed.
    Sideboarded_XXX: { ...deck, name: "Sideboarded", code: "XXX", sideBoard: [{ name: "Swamp", count: 15 }] },
  };
  return {
    ...await importOriginal<typeof import("../../hooks/useDecks")>(),
    loadPreconDeckMap: vi.fn(async () => decks),
  };
});

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", vi.fn(async () => new Response("", { status: 404 })));
  useMultiplayerStore.setState({
    hostingServer: "wss://host.example/ws",
    ensureSubscriptionSocket: vi.fn(async () => null),
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it.each<[MatchType, boolean]>([["Bo1", true], ["Bo3", false]])(
  "hosting Freeform %s offers a published deck without a sideboard: %s",
  async (matchType, offered) => {
    render(<MemoryRouter initialEntries={["/multiplayer?view=host-setup"]}><MultiplayerPage /></MemoryRouter>);
    await screen.findByTestId("host-setup");
    await act(async () => {
      await (harness.hostSetup!.onHost as (settings: unknown, serverUrl: string) => Promise<boolean>)({
        formatConfig: { format: "Freeform", min_players: 2, max_players: 2 },
        matchType,
        aiSeats: [],
      }, "wss://host.example/ws");
    });

    await waitFor(() => expect(screen.getByText("Sideboarded (XXX)")).toBeInTheDocument());
    expect(screen.queryAllByText("Elspeth (DDF)")).toHaveLength(offered ? 1 : 0);
  },
);
