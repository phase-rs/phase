import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import init, {
  clear_game_state, clear_replay_playback, export_game_state_json, export_replay_log,
  get_game_state, get_legal_actions_for_viewer_js, initialize_game, load_card_database, submit_action,
} from "@wasm/engine";
import { App } from "../../App";
import type { GameAction, GameState } from "../../adapter/types";
import { displayFinish } from "../../services/cardImageLookup";
import { printingsFixtureResponse } from "../../services/__tests__/printingsFixture";
import { useGameStore } from "../../stores/gameStore";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useReplayStore } from "../../stores/replayStore";
import { groupByName } from "../../viewmodel/battlefieldProps";

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../hooks/useHostingSession", () => ({ useHostingSession: () => undefined }));
vi.mock("../../hooks/useFeedInitialization", () => ({ useFeedInitialization: () => true }));
vi.mock("../../services/visualPacks/deckLibraryAutoSync", () => ({ useDeckLibraryAutoSync: () => undefined }));
vi.mock("../../startup/preloadAssets", () => ({ ensurePreload: vi.fn(), subscribePreload: () => () => {} }));
vi.mock("../../components/splash/SplashScreen", () => ({ SplashScreen: () => null }));
vi.mock("../../components/chrome/AppShell", async () => {
  const { Outlet } = await import("react-router");
  return { AppShell: Outlet };
});
vi.mock("../MenuPage", () => ({ MenuPage: () => <p>Replay left</p> }));

const island = {
  name: "Island", oracle: "b2c6aa39-2d2a-459c-a555-fb48ba993373",
  id: "95ef40f4-7d88-4fb6-bfdd-8d07c96e4ff8", path: "9/5", set: "fic", collector: "479", query: "1783904644",
};
const pearl = {
  name: "Pearl Medallion", oracle: "19015380-1332-4960-8cc6-0732009525a2",
  id: "33eec8c7-0391-4d9d-a388-d4bbd11abf03", path: "3/3", set: "cmm", collector: "612", query: "1783915522",
};
const plains = {
  name: "Plains", oracle: "bc71ebf6-2056-41f7-be35-b2e5c34afa99",
  id: "4be96696-aff8-4ef9-97dc-8221ef745de9", path: "4/b", set: "m21", collector: "260", query: "1783930647",
};
const url = (card: typeof island) =>
  `https://cards.scryfall.io/normal/front/${card.path}/${card.id}.jpg?${card.query}`;

let initialized = false;

afterEach(() => {
  cleanup();
  useReplayStore.getState().unload();
  if (initialized) {
    clear_replay_playback();
    clear_game_state();
  }
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("preserves retained finishes through the replay worker and shares the route clock", async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  const module = await WebAssembly.compile(bytes);
  expect((await init({ module_or_path: module })).memory).toBeInstanceOf(WebAssembly.Memory);
  initialized = true;
  const exported = JSON.parse(await readFile(resolve(__dirname, "../../../public/card-data.json"), "utf8"));
  const database = Object.fromEntries(["island", "plains", "pearl medallion", "eternal witness"].map((name) => [name, exported[name]]));
  expect(load_card_database(new TextEncoder().encode(JSON.stringify(database)))).toBe(4);
  expect(exported["pearl medallion"].oracle_text).toContain("White spells you cast cost");
  const name = "Eternal Witness";
  const rows = [
    ...[island, pearl].map((card) => ({ name: card.name, count: 1, section: "main_deck" as const,
      printing: { set_code: card.set, collector_number: card.collector } })),
    ...[["cmm", "286"], ["cmr", "425"], ["uma", "163"], ["2x2", "145"]].map(([set_code, collector_number]) => ({ name, count: 1, section: "main_deck" as const,
      printing: { set_code, collector_number } })),
  ];
  const decks = {
    player: {
      main_deck: [island.name, pearl.name, name, name, name, name, ...Array<string>(5).fill("Plains")],
      sideboard: [], printings: rows,
    },
    opponent: { main_deck: Array<string>(16).fill("Plains"), sideboard: [] },
  };
  const initial = initialize_game(decks, 98, FORMAT_DEFAULTS.Freeform, null, 2, 0);
  expect(initial.error).toBeUndefined();
  const opening: GameState = get_game_state().state;
  const printedOpening = opening.players[0].hand.map((id) => opening.objects[id]);
  // Use distinct input art to identify each copy before replay gives the witnesses identical art.
  const rowIds = rows.map((row) => {
    const copies = printedOpening.filter((card) => card.name === row.name
      && card.printing?.set_code === row.printing.set_code
      && card.printing?.collector_number === row.printing.collector_number);
    expect(copies).toHaveLength(1);
    return copies[0].id;
  });
  const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
  for (const seat of [0, 1]) {
    expect(get_legal_actions_for_viewer_js(seat).actions).toContainEqual(keep);
    expect(submit_action(seat, keep).error).toBeUndefined();
  }

  const battlefield = () => {
    const state: GameState = get_game_state().state;
    return state.battlefield.map((id) => state.objects[id]).filter((obj) => obj.controller === 0);
  };
  for (let i = 0; i < 60; i++) {
    const state: GameState = get_game_state().state;
    if (battlefield().some((obj) => obj.name === pearl.name)) break;
    const waiting = state.waiting_for;
    if (waiting.type === "DiscardToHandSize") {
      expect(waiting.data.player).toBe(1);
      expect(submit_action(1, { type: "SelectCards", data: { cards: waiting.data.cards.slice(0, waiting.data.count) } }).error).toBeUndefined();
      continue;
    }
    expect(waiting.type, JSON.stringify(waiting)).toBe("Priority");
    if (waiting.type !== "Priority") throw new Error(JSON.stringify(waiting));
    const player = waiting.data.player;
    const legal: GameAction[] = get_legal_actions_for_viewer_js(player).actions;
    const lands = player === 0 ? legal.filter((action) => action.type === "PlayLand") : [];
    const play = lands.find((action) => state.objects[action.data.object_id]?.name === island.name) ?? lands[0];
    const cast = player === 0 ? legal.find((action: GameAction) => action.type === "CastSpell"
      && state.objects[action.data.object_id]?.name === pearl.name) : undefined;
    const action = cast ?? play ?? legal.find((move) => move.type === "PassPriority");
    expect(action).toBeDefined();
    expect(submit_action(player, action).error).toBeUndefined();
  }
  const reached = battlefield();
  const islandId = reached.find((obj) => obj.name === island.name)?.id;
  const pearlId = reached.find((obj) => obj.name === pearl.name)?.id;
  const controlId = reached.find((obj) => obj.name === "Plains")?.id;
  expect([islandId, pearlId, controlId].every((id) => id !== undefined)).toBe(true);

  const recorded = JSON.parse(export_replay_log());
  const live = export_game_state_json();
  const finishes = [{ foil: "chocobo_track" }, "etched", { foil: "standard" },
    { foil: "future-witness-treatment" }, { foil: 7 }, undefined] as const;
  const resolved = [{ foil: "chocobo_track" }, "etched", { foil: "standard" },
    { foil: "standard" }, "nonfoil", undefined] as const;
  expect(recorded.header.deck_data.player.printings).toEqual(rows);
  rows.forEach((row, index) => {
    const input = recorded.header.deck_data.player.printings[index];
    expect(input.name).toBe(row.name);
    if (row.name === name) input.printing = { set_code: "cmm", collector_number: "286" };
    if (finishes[index] !== undefined) input.printing.finish = finishes[index];
  });

  const retainedRows = structuredClone(recorded.header.deck_data.player.printings);
  recorded.header.deck_data.player.printings[0].printing.resolved_finish = "etched";
  recorded.header.deck_data.player.printings[3].printing.resolved_finish = { foil: "chocobo_track" };

  const originalPost = self.postMessage;
  const originalHandler = self.onmessage;
  const originalPrefs = usePreferencesStore.getState();
  const originalUrl = window.location.href;
  await import("../../adapter/engine-worker");
  const handler = self.onmessage;
  expect(handler).not.toBe(originalHandler);
  const requests: string[] = [];
  vi.stubGlobal("Worker", class {
    onmessage?: (event: { data: unknown }) => void;
    constructor() {
      self.postMessage = ((data: unknown) => queueMicrotask(() => this.onmessage?.({ data }))) as typeof self.postMessage;
    }
    postMessage(data: { type: string }) {
      requests.push(data.type);
      queueMicrotask(() => { handler?.call(self, { data } as MessageEvent); });
    }
    terminate() {}
  });

  const art = [island, pearl, plains];
  const faces = (card: typeof island) => [{ normal: url(card) }];
  const printings = Object.fromEntries(art.map((card) => [card.oracle, [{
    id: card.id, set: card.set, set_name: card.set, collector_number: card.collector,
    released_at: "2020-01-01", border_color: "black", frame_effects: [], full_art: false, faces: faces(card),
  }]]));
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
    const path = String(input);
    if (path.includes("card-data.json")) return Response.json(database);
    if (path.includes("scryfall-printings-singletons")) return Response.json({});
    const printingsFile = printingsFixtureResponse(printings, path);
    if (printingsFile) return printingsFile;
    if (path.includes("scryfall-data")) return Response.json(Object.fromEntries(art.map((card) => [card.oracle, {
      oracle_id: card.oracle, name: card.name, face_names: [card.name.toLowerCase()], layout: "normal",
      mana_cost: "", cmc: 2, type_line: "", colors: [], color_identity: [], keywords: [], faces: faces(card),
    }])));
    return new Response(null, { status: 404 });
  }));
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);

  try {
    // Keep the file-picker wait independent of the runner's lazy-module transform time.
    await import("../ReplayPage");
    usePreferencesStore.setState({ showOwnerPrintings: true, battlefieldCardDisplay: "full_card", language: "en" });
    window.history.replaceState(null, "", "/replay");
    const { container } = render(<App />);
    const picker = await waitFor(() => {
      const input = container.querySelector<HTMLInputElement>('input[type="file"]');
      expect(input).toBeInTheDocument();
      return input!;
    }, { timeout: 5000 });
    expect(picker).toBeInTheDocument();
    fireEvent.change(picker, { target: { files: [new File([JSON.stringify(recorded)], "foil.json")] } });
    await waitFor(() => {
      expect(useReplayStore.getState().error).toBeNull();
      expect(useReplayStore.getState().totalActions).toBeGreaterThan(2);
    });
    expect(requests).toEqual(expect.arrayContaining(["loadReplayForPlayback", "replayHeader", "replaySeek"]));
    expect(useReplayStore.getState().header?.deck_data?.player.printings).toEqual(retainedRows);
    const seek = useReplayStore.getState().totalActions;
    fireEvent.change(screen.getByRole("slider"), { target: { value: String(seek) } });
    await waitFor(() => expect(useReplayStore.getState().currentIndex).toBe(seek));
    const state = useGameStore.getState().gameState!;
    expect(state.battlefield).toEqual(expect.arrayContaining([islandId, pearlId, controlId]));
    rows.forEach((row, index) => {
      const object = state.objects[rowIds[index]];
      const input = retainedRows[index].printing;
      expect(object).toMatchObject({ id: rowIds[index], owner: 0, name: row.name, printing: input });
      expect(Object.hasOwn(object.printing!, "finish")).toBe(finishes[index] !== undefined);
      expect(Object.hasOwn(object.printing!, "resolved_finish")).toBe(resolved[index] !== undefined);
      expect(object.printing?.resolved_finish).toEqual(resolved[index]);
      expect(displayFinish(object.printing)).toBe(["chocobo_track", "etched", "standard", "standard", undefined, undefined][index]);
    });
    const witnessIds = rowIds.slice(2);
    const witnesses = witnessIds.map((id) => state.objects[id]);
    const groups = (showOwnerPrintings: boolean) =>
      groupByName(witnesses, undefined, undefined, undefined, showOwnerPrintings).map((group) => group.ids);
    expect(groups(true)).toEqual([witnessIds.slice(0, 2), witnessIds.slice(2)]);
    expect(groups(false)).toEqual([witnessIds]);

    const smallUrl = (card: typeof island) => url(card).replace("/normal/", "/small/");
    const node = (id: number | undefined) => container.querySelector<HTMLImageElement>(`[data-object-id="${id}"] img`);
    await waitFor(() => {
      expect(node(islandId)).toHaveAttribute("src", smallUrl(island));
      expect(node(pearlId)).toHaveAttribute("src", smallUrl(pearl));
      expect(node(controlId)).toHaveAttribute("src", smallUrl(plains));
    }, { timeout: 5000 });
    expect(node(islandId)).not.toBe(node(pearlId));
    expect(container.querySelector("[data-card-foil]")).toBeNull();
    const complete = async (id: number | undefined, card: typeof island) => {
      const image = node(id)!;
      Object.defineProperties(image, {
        currentSrc: { value: url(card) }, complete: { value: true },
        naturalWidth: { value: 488 }, naturalHeight: { value: 680 },
      });
      await act(async () => { fireEvent.load(image); });
    };
    await complete(islandId, island);
    expect(node(islandId)?.nextElementSibling).toHaveAttribute("data-card-foil", "chocobo_track");
    expect(node(pearlId)?.nextElementSibling?.hasAttribute("data-card-foil") ?? false).toBe(false);
    await complete(pearlId, pearl);
    expect(node(pearlId)?.nextElementSibling).toHaveAttribute("data-card-foil", "etched");
    await complete(controlId, plains);
    expect(node(controlId)).toBeVisible();
    const plain = container.querySelector(`[data-object-id="${controlId}"]`);
    expect(plain?.querySelector("[data-card-foil]")).toBeNull();
    const foil = node(islandId)?.nextElementSibling as HTMLElement;
    const clock = () => foil.style.getPropertyValue("--card-foil-time");
    await waitFor(() => expect(Number(clock())).toBeGreaterThan(0));
    const time = Number(clock());
    await waitFor(() => expect(Number(clock())).toBeGreaterThan(time));
    fireEvent.click(screen.getByRole("button", { name: /back to menu/i }));
    expect(await screen.findByText("Replay left")).toBeInTheDocument();
    expect(clock()).toBe("");
    expect(export_game_state_json()).toBe(live);
  } finally {
    cleanup();
    usePreferencesStore.setState(originalPrefs);
    window.history.replaceState(null, "", originalUrl);
    self.onmessage = originalHandler;
    self.postMessage = originalPost;
  }
}, 60_000);
