import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import init, { clear_game_state, export_game_state_json, initialize_game, set_multiplayer_mode } from "@wasm/engine";

import { getSharedAdapter } from "../../adapter/wasm-adapter";
import type { TrustedGameStateEnvelope } from "../../adapter/types";
import { loadGameStrict } from "../../services/gamePersistence";
import { clearActiveGame, clearGame, loadActiveGame, useGameStore } from "../../stores/gameStore";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { installFifoWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";
import { MenuPage } from "../MenuPage";

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: vi.fn() }));
vi.mock("../../components/menu/home/HomeDashboard", () => ({ HomeDashboard: () => null }));
vi.mock("../../services/aiDeckCatalog", () => ({ buildLegalAiDeckCatalog: vi.fn(async () => []) }));

const forest = {
  name: "Forest",
  scryfall_oracle_id: "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6",
  mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [],
};

const gameId = "e412b754-f3a9-48ac-8b96-037fc882a172";

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  const module = await WebAssembly.compile(bytes);
  expect((await init({ module_or_path: module })).memory).toBeInstanceOf(WebAssembly.Memory);
  // Exercise the production adapter with real WASM in the test DOM.
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({ forest })));
  const adapter = getSharedAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 60_000);

afterEach(async () => {
  cleanup();
  await clearGame(gameId);
  clearActiveGame();
  uninstallWebLocks();
  clear_game_state();
  vi.restoreAllMocks();
});

it("leaves a hosted game alone when a save is put up for admission", async () => {
  const seat = { main_deck: Array<string>(7).fill("Forest"), sideboard: [] };
  expect(initialize_game({ player: seat, opponent: seat }, 7, FORMAT_DEFAULTS.Freeform, null, 2, 0).error).toBeUndefined();
  const hosted = export_game_state_json();
  set_multiplayer_mode(true);
  try {
    await expect(getSharedAdapter().restoreState(JSON.parse(hosted), "admission")).rejects.toThrow("multiplayer");
  } finally {
    set_multiplayer_mode(false);
  }
  expect(export_game_state_json()).toBe(hosted);
});

function Destination() {
  const { pathname, search } = useLocation();
  return <output>{pathname}{search}</output>;
}

it.each(["paste", "file"] as const)(
  "checks %s imports before persistence and preserves opaque finishes on resume",
  async (source) => {
    installFifoWebLocks();
    vi.spyOn(crypto, "randomUUID").mockReturnValue(gameId);
    const oldStore = useGameStore.getState();
    const adapter = getSharedAdapter();
    const seat = { main_deck: Array<string>(7).fill("Forest"), sideboard: [] };
    const result = initialize_game({
      player: {
        ...seat,
        printings: [{
          section: "main_deck", name: "Forest", count: 1,
          printing: { set_code: "m21", collector_number: "272" },
        }],
      },
      opponent: seat,
    }, 42, FORMAT_DEFAULTS.Freeform, null, 2, 0);
    expect(result.error).toBeUndefined();
    const before = export_game_state_json();
    const candidate = JSON.parse(before) as TrustedGameStateEnvelope;
    const [objectId, object] = Object.entries(candidate.state.objects).find(
      ([, entry]) => entry.printing?.set_code === "m21",
    )!;
    expect(object.printing?.collector_number).toBe("272");
    const printing = object.printing!;
    const oversized = "a".repeat(255);
    const bounded = { foil: 7, extension: [null, "opaque"] };
    const path = `/game/${gameId}?mode=ai&difficulty=Medium`;

    const { unmount } = render(
      <MemoryRouter>
        <Routes>
          <Route path="/" element={<MenuPage />} />
          <Route path="/game/:gameId" element={<Destination />} />
        </Routes>
      </MemoryRouter>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Load Game State" }));
    if (source === "file") fireEvent.click(screen.getByRole("button", { name: "From File" }));

    const submit = () => {
      const text = JSON.stringify(candidate);
      if (source === "paste") {
        fireEvent.change(screen.getByPlaceholderText("Paste GameState JSON…"), { target: { value: text } });
        fireEvent.click(screen.getByRole("button", { name: "Load" }));
      } else {
        const input = document.querySelector('input[type="file"]')!;
        fireEvent.change(input, { target: { files: [new File([text], "game.json")] } });
      }
    };
    const installedFinish = () => JSON.parse(export_game_state_json()).state.objects[objectId].printing.finish;

    try {
      printing.finish = oversized;
      submit();
      expect(await screen.findByRole("alert")).toHaveTextContent(
        `objects.${objectId}.printing.finish must be at most 256 compact JSON bytes`,
      );
      expect(await loadGameStrict(gameId)).toBeNull();
      expect(loadActiveGame()).toBeNull();
      expect(useGameStore.getState().gameId).toBe(oldStore.gameId);
      expect(screen.queryByText(path)).not.toBeInTheDocument();
      expect(export_game_state_json()).toBe(before);

      printing.finish = bounded;
      submit();
      expect(await screen.findByText(path)).toBeInTheDocument();
      expect(loadActiveGame()?.id).toBe(gameId);
      const saved = await loadGameStrict(gameId);
      expect(saved).toEqual(candidate);
      // The import only admits the save; the engine holds no game until the resume.
      expect(() => installedFinish()).toThrow();

      clear_game_state();
      await useGameStore.getState().resumeGame(gameId, adapter, saved!);
      expect(installedFinish()).toEqual(bounded);

      // A pre-existing local save still takes the lossless trusted resume path.
      printing.finish = oversized;
      await useGameStore.getState().resumeGame(gameId, adapter, candidate);
      expect(installedFinish()).toBe(oversized);
    } finally {
      unmount();
      useGameStore.setState(oldStore);
    }
  },
);
