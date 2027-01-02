import { URL as NodeURL } from "node:url";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, expectTypeOf, it, vi } from "vitest";

import type * as EngineWasm from "@wasm/engine";

import { EngineWorkerClient, type AcceptedLimitedRegistrations } from "../engine-worker-client";
import type { LocalGamePosition } from "../types";

/** True when some overload of `F` accepts the card data as a string. */
type AcceptsString<F> = F extends (cardData: string) => unknown ? true : false;

// The worker module's top level only assigns `self.onmessage` and declares
// `cardDbLoaded`; `canonicalCardNames` and `get_card_face_data` are stubbed
// here. `default` stands in for the wasm-bindgen `init` the worker's own
// `init()` request case invokes.
const wasm = vi.hoisted(() => ({
  canonicalCardNames: vi.fn(),
  get_card_face_data: vi.fn(),
  get_game_state: vi.fn(),
  get_legal_actions_js: vi.fn(),
  get_legal_actions_for_viewer_js: vi.fn(),
  local_game_position: vi.fn(),
  capture_local_checkpoint: vi.fn(),
  eligible_local_checkpoints: vi.fn(),
  resume_restored_game_state: vi.fn(),
  resume_multiplayer_host_state: vi.fn(),
  restore_game_state: vi.fn(),
  import_game_state: vi.fn(),
  clear_game_state: vi.fn(),
  is_multiplayer_mode: vi.fn(),
  set_multiplayer_mode: vi.fn(),
  load_card_database: vi.fn(),
  initialize_draft_match_game: vi.fn(),
  initialize_draft_match_host_game: vi.fn(),
  classify_deck_js: vi.fn(),
  commanderCandidates: vi.fn(),
  inferCommander: vi.fn(),
  deckSupplyForFormat: vi.fn(),
  submit_action: vi.fn(),
  request_takeback_js: vi.fn(),
  respond_takeback_js: vi.fn(),
  cancel_takeback_js: vi.fn(),
  pending_takeback_js: vi.fn(),
  // The decoder binding the worker's real `StateCodecRuntime` wraps.
  state_codec_decode: vi.fn(),
  buildLlmDecisionRequest: vi.fn(),
  getAiActionProposalFromLlmResponse: vi.fn(),
  submit_interaction_js: vi.fn(),
}));
vi.mock("@wasm/engine", () => ({ default: vi.fn(), ...wasm }));

describe("engine worker — requests", () => {
  let fakeSelf: { postMessage: ReturnType<typeof vi.fn>; onmessage: unknown };

  beforeAll(async () => {
    fakeSelf = { postMessage: vi.fn(), onmessage: null };
    vi.stubGlobal("self", fakeSelf);
    await import("../engine-worker");
  });

  afterAll(() => {
    vi.unstubAllGlobals();
  });

  it("answers a canonical-name request with the engine's list", async () => {
    wasm.canonicalCardNames.mockReturnValue(["Revival // Revenge", null]);

    await (fakeSelf.onmessage as (e: unknown) => unknown)({
      data: { type: "canonicalCardNames", id: 1, names: ["Revival/Revenge", "Not A Card"] },
    });

    expect(wasm.canonicalCardNames).toHaveBeenCalledWith(["Revival/Revenge", "Not A Card"]);
    expect(wasm.get_card_face_data).not.toHaveBeenCalled();
    expect(fakeSelf.postMessage).toHaveBeenCalledWith({
      type: "result",
      id: 1,
      data: ["Revival // Revenge", null],
    });
  });

  describe("local-seat legal actions come from the viewer-scoped entry", () => {
    const send = async (data: Record<string, unknown>) =>
      (fakeSelf.onmessage as (e: unknown) => unknown)({ data });
    const state = { turn: 1 };
    const localPosition: LocalGamePosition = {
      installation: "installation-1", position: "position-5", scope: "scope-1",
      resumable: true, gameNumber: 1, turnNumber: 1, undoWindow: 0,
    };
    const presentation = { restored: true };
    const legalResult = { viewer: 3 };

    beforeEach(() => {
      wasm.get_game_state.mockReturnValue(state);
      wasm.get_legal_actions_for_viewer_js.mockImplementation((viewer: number) => ({ viewer }));
      wasm.local_game_position.mockReturnValue(localPosition);
      wasm.resume_restored_game_state.mockReturnValue(presentation);
      wasm.resume_multiplayer_host_state.mockReturnValue(presentation);
    });

    afterEach(() => {
      Object.values(wasm).forEach((fn) => fn.mockReset());
    });

    it.each([
      [901, "getLegalActions", {}, legalResult],
      [902, "getSnapshot", {}, { state, legalResult, localPosition }],
      [903, "resumeRestoredGameState", {}, { presentation, snapshot: { state, legalResult, localPosition } }],
      [
        904,
        "resumeMultiplayerHostState",
        { stateJson: "{}" },
        { presentation, snapshot: { state, legalResult } },
      ],
    ])("%#: %s answers with the list for the requested viewer", async (id, type, extra, expected) => {
      await send({ type, id, viewerId: 3, ...extra });

      expect(wasm.get_legal_actions_for_viewer_js).toHaveBeenCalledWith(3);
      expect(wasm.get_legal_actions_js).not.toHaveBeenCalled();
      expect(fakeSelf.postMessage).toHaveBeenCalledWith({ type: "result", id, data: expected });
    });
  });

  describe("a failed restore", () => {
    const message = "Failed to restore GameState: RESTORE_INCOMPATIBLE_TAP_HISTORY: made by an earlier version";

    afterEach(() => {
      Object.values(wasm).forEach((fn) => fn.mockReset());
    });

    it.each([
      [941, "resumeLocalGame", { stateJson: "{}", checkpoints: [], viewerId: 0 }, wasm.restore_game_state],
      [942, "restoreState", { stateJson: "{}" }, wasm.restore_game_state],
      [943, "resumeMultiplayerHostState", { stateJson: "{}", viewerId: 0 }, wasm.resume_multiplayer_host_state],
    ])("%#: %s answers with the engine's code, never one read from its message", async (id, type, extra, restore) => {
      const send = async (requestId: number) =>
        (fakeSelf.onmessage as (e: unknown) => unknown)({ data: { type, id: requestId, ...extra } });

      restore.mockImplementationOnce(() => { throw Object.assign(new Error(message), { code: "RESTORE_INCOMPATIBLE" }); });
      await send(id);
      expect(fakeSelf.postMessage).toHaveBeenLastCalledWith({ type: "error", id, message, restoreIncompatible: true });

      restore.mockImplementationOnce(() => { throw message; });
      await send(id + 1000);
      expect(fakeSelf.postMessage).toHaveBeenLastCalledWith({
        type: "error", id: id + 1000, message,
        ...(type === "resumeLocalGame" && { restoreRefused: true }),
      });
      // Only a local resume clears, once per refused send: see resumeLocalGameInline.
      expect(wasm.clear_game_state).toHaveBeenCalledTimes(type === "resumeLocalGame" ? 2 : 0);
    });

    it.each([
      ["keeps nothing of an accepted admission", false, 1],
      ["clears nothing when the engine refuses an admission", true, 0],
    ] as const)("%s", async (_, refused, clears) => {
      if (refused) wasm.import_game_state.mockImplementationOnce(() => { throw "restore_game_state refused: undo is disabled in multiplayer sessions"; });

      await (fakeSelf.onmessage as (e: unknown) => unknown)({
        data: { type: "restoreState", id: 946, stateJson: "{}", source: "admission" },
      });

      expect(wasm.import_game_state).toHaveBeenCalledExactlyOnceWith("{}");
      expect(wasm.clear_game_state).toHaveBeenCalledTimes(clears);
      expect(fakeSelf.postMessage).toHaveBeenLastCalledWith(
        expect.objectContaining({ type: refused ? "error" : "result", id: 946 }));
    });

    it("keeps a hosted game when the engine refuses a local resume", async () => {
      wasm.is_multiplayer_mode.mockReturnValue(true);
      wasm.restore_game_state.mockImplementationOnce(() => {
        throw "restore_game_state refused: undo is disabled in multiplayer sessions";
      });

      await (fakeSelf.onmessage as (e: unknown) => unknown)({
        data: { type: "resumeLocalGame", id: 945, stateJson: "{}", checkpoints: [], viewerId: 0 },
      });

      expect(fakeSelf.postMessage).toHaveBeenLastCalledWith({
        type: "error", id: 945, restoreRefused: true,
        message: "restore_game_state refused: undo is disabled in multiplayer sessions",
      });
      expect(wasm.clear_game_state).not.toHaveBeenCalled();
    });

    it("spares a hosted game from an unowned reset, and lets the host's release clear it", async () => {
      let hosted = false;
      wasm.set_multiplayer_mode.mockImplementation((enabled: boolean) => { hosted = enabled; });
      wasm.is_multiplayer_mode.mockImplementation(() => hosted);
      const send = async (data: Record<string, unknown>) =>
        (fakeSelf.onmessage as (e: unknown) => unknown)({ data });

      await send({ type: "setMultiplayerMode", id: 947, enabled: true });
      await send({ type: "resetGame", id: 948 });
      expect(wasm.clear_game_state).not.toHaveBeenCalled();

      // The release order: the flag goes off, then the reset.
      await send({ type: "setMultiplayerMode", id: 949, enabled: false });
      await send({ type: "resetGame", id: 950 });
      expect(wasm.clear_game_state).toHaveBeenCalledOnce();
    });

    it("tags a continuation refusal after restore_game_state installed the save", async () => {
      const send = async (data: Record<string, unknown>) =>
        (fakeSelf.onmessage as (e: unknown) => unknown)({ data });
      const continuationMessage = "Player-resource change is not representable for player PlayerId(0)";
      wasm.restore_game_state.mockReturnValueOnce(undefined);
      wasm.resume_restored_game_state.mockImplementationOnce(() => { throw continuationMessage; });

      await send({ type: "resumeLocalGame", id: 944, stateJson: "{\"turn\":1}", checkpoints: [], viewerId: 0 });

      expect(wasm.restore_game_state).toHaveBeenCalledWith("{\"turn\":1}");
      expect(wasm.resume_restored_game_state).toHaveBeenCalledOnce();
      expect(wasm.capture_local_checkpoint).not.toHaveBeenCalled();
      expect(wasm.eligible_local_checkpoints).not.toHaveBeenCalled();
      expect(wasm.clear_game_state).toHaveBeenCalledOnce();
      expect(fakeSelf.postMessage).toHaveBeenLastCalledWith({
        type: "error", id: 944, message: continuationMessage, restoreRefused: true,
      });
    });
  });

  describe("browser-hosted takeback", () => {
    const send = async (data: Record<string, unknown>) =>
      (fakeSelf.onmessage as (e: unknown) => unknown)({ data });
    const responseTo = (id: number) =>
      fakeSelf.postMessage.mock.calls.map(([m]) => m).find((m) => m.id === id);

    afterEach(() => {
      Object.values(wasm).forEach((fn) => fn.mockReset());
    });

    it("answers an applied action that ended a vote with its notice", async () => {
      wasm.submit_action.mockReturnValue({
        status: "applied",
        result: { events: [], log_entries: [] },
        takeback: { resolution: "withdrawn", resolvedBy: 1 },
      });

      await send({ type: "submitAction", id: 951, actor: 1, action: { type: "Concede", data: { player_id: 1 } } });

      expect(responseTo(951)).toEqual({
        type: "result",
        id: 951,
        data: { events: [], log_entries: [], takeback: { resolution: "withdrawn", resolvedBy: 1 } },
      });
    });

    it("refuses an applied outcome whose notice names no resolution", async () => {
      wasm.submit_action.mockReturnValue({
        status: "applied",
        result: { events: [], log_entries: [] },
        takeback: { resolution: "maybe", resolvedBy: 1 },
      });

      await send({ type: "submitAction", id: 952, actor: 1, action: { type: "PassPriority" } });

      expect(responseTo(952)).toMatchObject({ type: "error", id: 952, message: "The engine rejected that action." });
    });

    it("answers an applied saying action with its events and is_saying marker", async () => {
      const events = [{ type: "PhraseSaid", phrase: "Toy Boat" }];
      wasm.submit_action.mockReturnValue({
        status: "applied",
        result: { events, log_entries: [] },
        is_saying: true,
      });

      await send({ type: "submitAction", id: 953, actor: 1, action: { type: "SayPhrase", data: { payment: 7, seq: 1, at_ms: 100, report: "Saying" } } });

      expect(responseTo(953)).toEqual({
        type: "result",
        id: 953,
        data: { events, log_entries: [], is_saying: true },
      });
    });

    it("answers a saying interaction with its events and is_saying marker", async () => {
      const events = [{ type: "PhraseSaid", data: { player: 1, phrase: "Toy Boat" } }];
      const log_entries = [{ seq: 4, text: "Player 2 says \"Toy Boat\"" }];
      wasm.submit_interaction_js.mockReturnValue({
        status: "applied",
        result: { events, log_entries },
        is_saying: true,
      });

      await send({
        type: "submitInteraction",
        id: 954,
        actor: 1,
        submission: { interaction_id: "say-1", response: { type: "Choose", choice_id: "say" } },
      });

      expect(responseTo(954)).toEqual({
        type: "result",
        id: 954,
        data: { events, log_entries, is_saying: true },
      });
    });

    it("answers an ordinary event-bearing choice with its events and the engine's false marker", async () => {
      const events = [
        { type: "ZoneChanged", data: { object_id: 9, from: "Battlefield", to: "Graveyard" } },
        { type: "PermanentSacrificed", data: { object_id: 9, player_id: 1 } },
      ];
      wasm.submit_interaction_js.mockReturnValue({
        status: "applied",
        result: { events, log_entries: [] },
        is_saying: false,
      });

      await send({
        type: "submitInteraction",
        id: 955,
        actor: 1,
        submission: { interaction_id: "say-1", response: { type: "Choose", choice_id: "decline" } },
      });

      expect(responseTo(955)).toEqual({
        type: "result",
        id: 955,
        data: { events, log_entries: [], is_saying: false },
      });
    });

    it("routes each takeback request to its export", async () => {
      wasm.request_takeback_js.mockReturnValue({ status: "requested", requester: 1, voters: [0, 2] });
      wasm.respond_takeback_js.mockReturnValue({ status: "recorded" });
      wasm.cancel_takeback_js.mockReturnValue({ status: "resolved", resolution: "cancelled", resolvedBy: 1 });
      wasm.pending_takeback_js.mockReturnValueOnce(null).mockReturnValueOnce({ requester: 1, voters: [0, 2] });

      await send({ type: "requestTakeback", id: 961, actor: 1, aiPlayers: [3] });
      await send({ type: "respondTakeback", id: 962, actor: 2, approve: true, aiPlayers: [3] });
      await send({ type: "cancelTakeback", id: 963, actor: 1 });
      await send({ type: "pendingTakeback", id: 964 });
      await send({ type: "pendingTakeback", id: 965 });

      expect(wasm.request_takeback_js).toHaveBeenCalledWith(1, Uint8Array.from([3]));
      expect(wasm.respond_takeback_js).toHaveBeenCalledWith(2, true, Uint8Array.from([3]));
      expect(wasm.cancel_takeback_js).toHaveBeenCalledWith(1);
      expect(responseTo(961)).toEqual({ type: "result", id: 961, data: { status: "requested", requester: 1, voters: [0, 2] } });
      expect(responseTo(962)).toEqual({ type: "result", id: 962, data: { status: "recorded" } });
      expect(responseTo(963)).toEqual({
        type: "result",
        id: 963,
        data: { status: "resolved", resolution: "cancelled", resolvedBy: 1 },
      });
      expect(responseTo(964)).toEqual({ type: "result", id: 964, data: null });
      expect(responseTo(965)).toEqual({ type: "result", id: 965, data: { requester: 1, voters: [0, 2] } });
    });
  });

  describe("land mana taps keep their payment mode", () => {
    const send = async (data: Record<string, unknown>) =>
      (fakeSelf.onmessage as (e: unknown) => unknown)({ data });

    /** An engine-offered Overflowing Basin tap ("{1}, {T}: Add {G}{U}."). */
    const autoLandTap = {
      type: "TapLandForMana",
      data: {
        selection: {
          source: { object_id: 9, incarnation: 0 },
          ability_index: 0,
          mana_type: "Green",
          output: { type: "Concrete", data: "Green" },
          atomic_combination: ["Green", "Blue"],
          restrictions: [],
          penalty: "None",
          taps_for_mana: [],
        },
      },
    };
    const manualLandTap = {
      ...autoLandTap,
      data: { ...autoLandTap.data, payment_mode: { type: "Manual" } },
    };

    afterEach(() => {
      Object.values(wasm).forEach((fn) => fn.mockReset());
    });

    it("hands the engine a Manual land tap with its payment mode", async () => {
      wasm.submit_action.mockReturnValue({
        status: "applied",
        result: { events: [], log_entries: [] },
      });

      await send({ type: "submitAction", id: 981, actor: 0, action: manualLandTap });

      expect(wasm.submit_action).toHaveBeenCalledExactlyOnceWith(0, manualLandTap);
      expect(wasm.submit_action.mock.calls[0][1].data.payment_mode).toEqual({ type: "Manual" });
    });

    it("hands the engine an Auto land tap without a payment mode", async () => {
      wasm.submit_action.mockReturnValue({
        status: "applied",
        result: { events: [], log_entries: [] },
      });

      await send({ type: "submitAction", id: 982, actor: 0, action: autoLandTap });

      expect(wasm.submit_action).toHaveBeenCalledExactlyOnceWith(0, autoLandTap);
      expect(wasm.submit_action.mock.calls[0][1].data).not.toHaveProperty("payment_mode");
    });
  });

  describe("LLM decisions", () => {
    const send = async (data: Record<string, unknown>) =>
      (fakeSelf.onmessage as (e: unknown) => unknown)({ data });
    const clock = { wallMs: 1_700_000_000_000, monotonicMs: 4_321 };

    it("hands the engine the settings revision and each clock in order", async () => {
      wasm.buildLlmDecisionRequest.mockReturnValue({ fingerprint: "fp" });
      wasm.getAiActionProposalFromLlmResponse.mockReturnValue({ proposal: null });

      await send({
        type: "buildLlmDecisionRequest",
        id: 971,
        difficulty: "Medium",
        playerId: 1,
        endpointJson: "{}",
        historyJson: "[]",
        settingsRevision: 3,
        clock,
      });
      await send({
        type: "getAiActionProposalFromLlmResponse",
        id: 972,
        playerId: 1,
        fingerprint: "fp",
        threadTurn: 7,
        provider: "Anthropic",
        status: 200,
        responseBody: "{}",
        clock,
      });

      expect(wasm.buildLlmDecisionRequest).toHaveBeenCalledExactlyOnceWith(
        "Medium", 1, "{}", "[]", 3, clock.wallMs, clock.monotonicMs,
      );
      expect(wasm.getAiActionProposalFromLlmResponse).toHaveBeenCalledExactlyOnceWith(
        1, "fp", 7, "Anthropic", 200, "{}", clock.wallMs, clock.monotonicMs,
      );
    });
  });

  // Runs last: a successful load leaves the module-level database flag set.
  describe("stateless queries", () => {
    const send = async (data: Record<string, unknown>) =>
      (fakeSelf.onmessage as (e: unknown) => unknown)({ data });
    const responseTo = (id: number) =>
      fakeSelf.postMessage.mock.calls.map(([m]) => m).find((m) => m.id === id);

    afterEach(() => {
      Object.values(wasm).forEach((fn) => fn.mockReset());
    });

    it("answers a query that reads no card database without one loaded", async () => {
      wasm.deckSupplyForFormat.mockReturnValue({ kind: "PlayerDecks" });

      await send({ type: "query", id: 1001, name: "deckSupplyForFormat", args: ["Standard"] });

      expect(wasm.deckSupplyForFormat).toHaveBeenCalledWith("Standard");
      expect(responseTo(1001)).toEqual({ type: "result", id: 1001, data: { kind: "PlayerDecks" } });
    });

    it("refuses a card-database query until a load returns cards", async () => {
      vi.stubGlobal("fetch", vi.fn(async () => new Response("{}")));
      const classify = { type: "query", name: "classifyDeck", args: [["Forest"]] };

      const request = {
        main_deck: ["Rograkh, Son of Rohgahh", "Rograkh, Son of Rohgahh", "Isamaru, Hound of Konda"],
        commander: ["Rograkh, Son of Rohgahh"],
        sideboard: [],
        selected_format: "CommanderDraft",
        draft_set_codes: ["CMM"],
      };
      const candidates = { type: "query", name: "commanderCandidates", args: [request, "commanders-inside"] };
      const name = "Isamaru, Hound of Konda";
      const rows = [{ name, count: 1 }, { name: "Plains", count: 99 }];
      const inference = { type: "query", name: "inferCommander", args: [rows] };
      await send({ ...inference, id: 1015 });
      expect(responseTo(1015)).toMatchObject({ type: "error", message: expect.stringMatching(/card database/i) });
      expect(wasm.inferCommander).not.toHaveBeenCalled();
      await send({ ...candidates, id: 1010 });
      await send({ ...classify, id: 1002 });
      wasm.load_card_database.mockReturnValueOnce(0);
      await send({ type: "loadCardDbFromUrl", id: 1003 });
      await send({ ...classify, id: 1004 });

      await send({ ...candidates, id: 1011 });
      expect(responseTo(1010)?.type).toBe("error");
      expect(responseTo(1011)?.type).toBe("error");
      expect(wasm.commanderCandidates).not.toHaveBeenCalled();
      expect(responseTo(1002)?.type).toBe("error");
      expect(responseTo(1003)).toMatchObject({ type: "error", message: expect.stringContaining("no cards loaded") });
      expect(responseTo(1004)?.type).toBe("error");
      expect(wasm.classify_deck_js).not.toHaveBeenCalled();

      wasm.load_card_database.mockReturnValueOnce(5);
      wasm.classify_deck_js.mockReturnValue({ archetype: "Ramp" });
      await send({ type: "loadCardDbFromUrl", id: 1005 });
      await send({ ...classify, id: 1006 });

      const ordered = ["Rograkh, Son of Rohgahh", "Isamaru, Hound of Konda"];
      wasm.commanderCandidates.mockReturnValueOnce(ordered).mockReturnValueOnce([])
        .mockImplementationOnce(() => { throw new Error("invalid composition"); });
      await send({ ...candidates, id: 1012 });
      await send({ ...candidates, id: 1013 });
      await send({ ...candidates, id: 1014 });
      expect(wasm.commanderCandidates).toHaveBeenCalledTimes(3);
      expect(wasm.commanderCandidates).toHaveBeenNthCalledWith(1, request, "commanders-inside");
      expect(responseTo(1012)).toEqual({ type: "result", id: 1012, data: ordered });
      expect(responseTo(1013)).toEqual({ type: "result", id: 1013, data: [] });
      expect(responseTo(1014)).toMatchObject({ type: "error", message: "invalid composition" });

      wasm.inferCommander.mockReturnValueOnce(null).mockReturnValueOnce(name)
        .mockImplementationOnce(() => { throw new Error("invalid inference request"); });
      await send({ ...inference, id: 1016 });
      await send({ ...inference, id: 1017 });
      await send({ ...inference, id: 1018 });
      expect(wasm.inferCommander.mock.calls).toEqual([[rows], [rows], [rows]]);
      expect(responseTo(1016)).toEqual({ type: "result", id: 1016, data: null });
      expect(responseTo(1017)).toEqual({ type: "result", id: 1017, data: name });
      expect(responseTo(1018)).toMatchObject({ type: "error", message: "invalid inference request" });

      const pauperRows = [
        { name: "Gollum, Silent Slinker", count: 1 },
        { name: "Sengir Vampire", count: 1 },
        { name: "Relentless Rats", count: 58 },
        { name: "Swamp", count: 40 },
      ];
      wasm.inferCommander.mockReturnValueOnce("Sengir Vampire");
      await send({ ...inference, id: 1019, args: [pauperRows, "PauperCommander"] });
      expect(wasm.inferCommander).toHaveBeenNthCalledWith(4, pauperRows, "PauperCommander");
      expect(responseTo(1019)).toEqual({ type: "result", id: 1019, data: "Sengir Vampire" });

      expect(responseTo(1005)).toEqual({ type: "result", id: 1005, data: 5 });
      expect(wasm.classify_deck_js).toHaveBeenCalledWith(["Forest"]);
      expect(responseTo(1006)).toEqual({ type: "result", id: 1006, data: { archetype: "Ramp" } });
    });

    it("forwards atMs to submit_interaction_js", async () => {
      wasm.submit_interaction_js.mockReturnValue({ status: "applied", result: { events: [], log_entries: [] } });

      await send({
        type: "submitInteraction",
        id: 1007,
        actor: 1,
        submission: { interaction_id: "int-1", response: { type: "Choose", choice_id: "c-1" } },
        atMs: 12345,
      });

      expect(wasm.submit_interaction_js).toHaveBeenCalledWith(
        1,
        { interaction_id: "int-1", response: { type: "Choose", choice_id: "c-1" } },
        12345,
      );
      expect(responseTo(1007)).toEqual({
        type: "result",
        id: 1007,
        data: { events: [], log_entries: [] },
      });
    });
  });
  it.each([
    ["initializeGame", wasm.initialize_draft_match_game],
    ["initializeMultiplayerHostGame", wasm.initialize_draft_match_host_game],
  ] as const)("draft_worker_dispatch_preserves_registration_for_both_initializers (%s)", async (method, initialize) => {
    const previousPost = fakeSelf.postMessage;
    class LoopbackWorker {
      onmessage?: (event: { data: unknown }) => void;
      constructor() {
        fakeSelf.postMessage = vi.fn((data: unknown) => this.onmessage?.({ data }));
      }
      postMessage(data: unknown) {
        void (fakeSelf.onmessage as (message: { data: unknown }) => Promise<void>)({ data });
      }
      terminate() {}
    }
    // Vite's test transform does not use a browser URL for import.meta.url.
    vi.stubGlobal("URL", class extends NodeURL {
      constructor(input: string) { super(input, "file:///"); }
    });
    vi.stubGlobal("Worker", LoopbackWorker);
    const client = new EngineWorkerClient();
    const stamp = { set_code: "isd", collector_number: "120", finish: { foil: "standard" } };
    const registration: AcceptedLimitedRegistrations = [{
      main_slots: [{ kind: "physical", name: "Typhoid Rats", printing: stamp }],
      sideboard: [{ name: "Typhoid Rats", printing: { ...stamp, finish: "nonfoil" } }],
    }, null];
    initialize.mockReturnValue({ events: [], log_entries: [] });
    try {
      await client.initialize();
      await (fakeSelf.onmessage as (message: { data: unknown }) => Promise<void>)({
        data: { type: "loadCardDb", id: 700, cardData: new TextEncoder().encode("{}") },
      });
      const deck = { player: { main_deck: ["Typhoid Rats"] } };
      const result = method === "initializeGame"
        ? await client.initializeGame(deck, 42, null, null, 2, 0, 40, registration)
        : await client.initializeMultiplayerHostGame(deck, 42, null, null, 2, 0, 40, undefined, registration);
      expect(result).toEqual({ events: [], log_entries: [] });
      expect(initialize).toHaveBeenCalledExactlyOnceWith(deck, 42, null, null, 2, 0, {
        session_min_deck_size: 40, accepted_registrations: registration,
      });
      initialize.mockClear();
      const defaultMinimumResult = method === "initializeGame"
        ? await client.initializeGame(deck, 42, null, null, 2, 0, undefined, registration)
        : await client.initializeMultiplayerHostGame(deck, 42, null, null, 2, 0, undefined, undefined, registration);
      expect(defaultMinimumResult).toEqual(result);
      expect(initialize).toHaveBeenCalledExactlyOnceWith(deck, 42, null, null, 2, 0, {
        session_min_deck_size: undefined, accepted_registrations: registration,
      });
    } finally {
      client.dispose();
      fakeSelf.postMessage = previousPost;
      vi.unstubAllGlobals();
      vi.stubGlobal("self", fakeSelf);
      initialize.mockReset();
    }
  });
});

// The worker keeps `wasmInitialized` and `stateCodecRuntime` at module level,
// so every test evaluates a fresh copy of the module against a fresh `self`.
// The real `StateCodecRuntime` runs; only the wasm decoder binding is stubbed.
describe("engine worker — state-codec sessions", () => {
  const NOT_INITIALIZED = "Engine is not initialized.";
  const NEVER_OPENED = "State codec session was never opened.";
  const POISONED = "State-codec runtime is poisoned by a WebAssembly trap";
  const TRAPPED = "State-codec decoder trapped";

  let fakeSelf: { postMessage: ReturnType<typeof vi.fn>; onmessage: unknown };
  let nextId: number;

  const send = async (data: Record<string, unknown>): Promise<number> => {
    const id = nextId++;
    await (fakeSelf.onmessage as (e: unknown) => unknown)({ data: { ...data, id } });
    return id;
  };
  const repliesTo = (id: number) =>
    fakeSelf.postMessage.mock.calls.map(([m]) => m).filter((m) => m.id === id);
  const initialize = async () => {
    const id = await send({ type: "init" });
    expect(repliesTo(id)).toEqual([{ type: "result", id, data: null }]);
  };
  const open = async () => send({ type: "openStateCodec" });
  const decode = async (sessionId: number) =>
    send({ type: "decodeStateCodec", sessionId, frame: Uint8Array.from([1, 2, 3]) });
  const close = async (sessionId: number) => send({ type: "closeStateCodec", sessionId });
  /** The `StateCodecHandle` surface the runtime reads. */
  const handle = (json: string) => ({
    json: vi.fn(() => json),
    free: vi.fn(),
    clone_handle: vi.fn(() => handle(json)),
  });

  beforeEach(async () => {
    vi.resetModules();
    nextId = 1;
    fakeSelf = { postMessage: vi.fn(), onmessage: null };
    vi.stubGlobal("self", fakeSelf);
    await import("../engine-worker");
    expect(fakeSelf.onmessage).toEqual(expect.any(Function));
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    Object.values(wasm).forEach((fn) => fn.mockReset());
  });

  it("refuses to open a session before the engine is initialized and creates no runtime", async () => {
    const opened = await open();
    expect(repliesTo(opened)).toEqual([{ type: "error", id: opened, message: NOT_INITIALIZED }]);

    // Reach guard: initialization alone must not have created a runtime either, so
    // a decode still finds no runtime and never reaches the decoder binding.
    await initialize();
    const decoded = await decode(1);
    expect(repliesTo(decoded)).toEqual([{ type: "error", id: decoded, message: NEVER_OPENED }]);
    expect(wasm.state_codec_decode).not.toHaveBeenCalled();
  });

  it("opens distinct sessions on one runtime after initialization", async () => {
    await initialize();

    const first = await open();
    const second = await open();

    expect(repliesTo(first)).toEqual([{ type: "result", id: first, data: 1 }]);
    expect(repliesTo(second)).toEqual([{ type: "result", id: second, data: 2 }]);
  });

  it("decodes a frame to the runtime's decoded result and reports a rejection as resyncRequired", async () => {
    await initialize();
    const opened = await open();
    const session = (repliesTo(opened)[0] as { data: number }).data;
    const baseline = handle('{"turn":1}');
    wasm.state_codec_decode.mockReturnValueOnce(baseline);

    const decoded = await decode(session);

    expect(repliesTo(decoded)).toEqual([
      { type: "result", id: decoded, data: { kind: "decoded", json: '{"turn":1}' } },
    ]);
    expect(wasm.state_codec_decode).toHaveBeenCalledTimes(1);

    // Reach guard for the rejection: the retained baseline is cloned and handed
    // to the decoder, which then rejects the frame.
    wasm.state_codec_decode.mockImplementationOnce(() => {
      throw new Error("result hash mismatch");
    });
    const rejected = await decode(session);

    expect(repliesTo(rejected)).toEqual([{ type: "result", id: rejected, data: { kind: "resyncRequired" } }]);
    expect(wasm.state_codec_decode).toHaveBeenCalledTimes(2);
    expect(baseline.clone_handle).toHaveBeenCalledTimes(1);
    expect(baseline.free).toHaveBeenCalledTimes(1);
  });

  it("answers a decode before any session was opened with the never-opened error", async () => {
    await initialize();

    const decoded = await decode(1);

    expect(repliesTo(decoded)).toEqual([{ type: "error", id: decoded, message: NEVER_OPENED }]);
    expect(wasm.state_codec_decode).not.toHaveBeenCalled();
  });

  it("poisons the runtime on a real wasm trap and refuses every later open and decode", async () => {
    await initialize();
    const opened = await open();
    const session = (repliesTo(opened)[0] as { data: number }).data;
    const bystander = (repliesTo(await open())[0] as { data: number }).data;
    wasm.state_codec_decode.mockImplementationOnce(() => {
      throw new WebAssembly.RuntimeError("unreachable");
    });

    const trapped = await decode(session);

    expect(repliesTo(trapped)).toEqual([{ type: "error", id: trapped, message: TRAPPED }]);
    expect(wasm.state_codec_decode).toHaveBeenCalledTimes(1);

    const reopened = await open();
    const redecoded = await decode(session);
    const bystanderDecoded = await decode(bystander);

    expect(repliesTo(reopened)).toEqual([{ type: "error", id: reopened, message: POISONED }]);
    expect(repliesTo(redecoded)).toEqual([{ type: "error", id: redecoded, message: POISONED }]);
    // A session opened before the trap is refused too, and the decoder binding
    // is never re-entered.
    expect(repliesTo(bystanderDecoded)).toEqual([{ type: "error", id: bystanderDecoded, message: POISONED }]);
    expect(wasm.state_codec_decode).toHaveBeenCalledTimes(1);
  });

  it("does not poison the runtime on an ordinary decoder rejection", async () => {
    await initialize();
    const session = (repliesTo(await open())[0] as { data: number }).data;
    wasm.state_codec_decode.mockImplementationOnce(() => {
      throw new Error("malformed frame");
    });

    const rejected = await decode(session);
    const reopened = await open();

    expect(repliesTo(rejected)).toEqual([{ type: "result", id: rejected, data: { kind: "resyncRequired" } }]);
    expect(repliesTo(reopened)).toEqual([{ type: "result", id: reopened, data: session + 1 }]);
  });

  it("answers null when closing an unknown session, a closed session, or with no runtime", async () => {
    // No runtime yet, and not even initialized.
    const beforeAnyOpen = await close(7);
    expect(repliesTo(beforeAnyOpen)).toEqual([{ type: "result", id: beforeAnyOpen, data: null }]);

    await initialize();
    const session = (repliesTo(await open())[0] as { data: number }).data;

    const unknown = await close(session + 100);
    const closed = await close(session);
    const closedAgain = await close(session);

    expect(repliesTo(unknown)).toEqual([{ type: "result", id: unknown, data: null }]);
    expect(repliesTo(closed)).toEqual([{ type: "result", id: closed, data: null }]);
    expect(repliesTo(closedAgain)).toEqual([{ type: "result", id: closedAgain, data: null }]);

    // Reach guard: the close really released the session, so decoding it errors
    // and never reaches the decoder binding.
    const decoded = await decode(session);
    expect(repliesTo(decoded)).toEqual([
      { type: "error", id: decoded, message: `Unknown state-codec session ${session}` },
    ]);
    expect(wasm.state_codec_decode).not.toHaveBeenCalled();
  });
});

// Every row evaluates a fresh copy of the module, so the module-level
// `cardDbLoaded` starts false in each: the requests block above leaves it set
// once its own load returns cards.
describe("engine worker — card-data loading", () => {
  let fakeSelf: { postMessage: ReturnType<typeof vi.fn>; onmessage: unknown };

  const send = async (data: Record<string, unknown>) =>
    (fakeSelf.onmessage as (e: unknown) => unknown)({ data });
  const responseTo = (id: number) =>
    fakeSelf.postMessage.mock.calls.map(([m]) => m).find((m) => m.id === id);

  beforeEach(async () => {
    vi.resetModules();
    fakeSelf = { postMessage: vi.fn(), onmessage: null };
    vi.stubGlobal("self", fakeSelf);
    await import("../engine-worker");
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    Object.values(wasm).forEach((fn) => fn.mockReset());
  });

  it("types the card-database export as bytes only", () => {
    expectTypeOf<Parameters<typeof EngineWasm.load_card_database>[0]>().toEqualTypeOf<Uint8Array>();
    expectTypeOf<AcceptsString<typeof EngineWasm.load_card_database>>().toEqualTypeOf<false>();
  });

  it("reads the fetched card data as bytes and hands the engine a view of them", async () => {
    const buffer = new TextEncoder().encode('{"forest":{}}').buffer;
    vi.stubGlobal("fetch", vi.fn(async () => ({
      ok: true,
      status: 200,
      arrayBuffer: async () => buffer,
    })));
    wasm.load_card_database.mockReturnValue(1);

    await send({ type: "loadCardDbFromUrl", id: 2001 });

    expect(responseTo(2001)).toEqual({ type: "result", id: 2001, data: 1 });
    const [cardData] = wasm.load_card_database.mock.calls[0]!;
    expect(ArrayBuffer.isView(cardData)).toBe(true);
    expect((cardData as Uint8Array).buffer).toBe(buffer);

    wasm.load_card_database.mockClear();
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: false, status: 503 })));

    await send({ type: "loadCardDbFromUrl", id: 2002 });

    expect(responseTo(2002)).toEqual({
      type: "error",
      id: 2002,
      message: expect.stringContaining("(503)"),
    });
    expect(wasm.load_card_database).not.toHaveBeenCalled();
  });

  it("loads the bytes a loadCardDb request carries", async () => {
    const view = new TextEncoder().encode('{"forest":{}}');
    wasm.load_card_database.mockReturnValue(3);

    await send({ type: "loadCardDb", id: 2003, cardData: view });

    expect(wasm.load_card_database).toHaveBeenCalledOnce();
    expect(wasm.load_card_database.mock.calls[0]![0]).toBe(view);
    expect(responseTo(2003)).toEqual({ type: "result", id: 2003, data: 3 });
  });

  it("returns a thrown load error unchanged and keeps refusing card-database queries", async () => {
    const message =
      "Failed to parse card database: card-data record `lightning bolt` does not deserialize: invalid type";
    vi.stubGlobal("fetch", vi.fn(async () => new Response('{"forest":{}}')));
    wasm.load_card_database.mockImplementationOnce(() => {
      throw message;
    });
    const classify = { type: "query", name: "classifyDeck", args: [["Forest"]] };

    await send({ type: "loadCardDbFromUrl", id: 2004 });
    await send({ ...classify, id: 2005 });

    expect(responseTo(2004)).toEqual({ type: "error", id: 2004, message });
    expect(responseTo(2005)).toEqual({
      type: "error",
      id: 2005,
      message: expect.stringMatching(/card database/i),
    });
    expect(wasm.classify_deck_js).not.toHaveBeenCalled();

    // Reach guard: once a load returns cards, the same query reaches the engine.
    wasm.load_card_database.mockReturnValueOnce(5);
    wasm.classify_deck_js.mockReturnValue({ archetype: "Ramp" });

    await send({ type: "loadCardDbFromUrl", id: 2006 });
    await send({ ...classify, id: 2007 });

    expect(responseTo(2006)).toEqual({ type: "result", id: 2006, data: 5 });
    expect(responseTo(2007)).toEqual({ type: "result", id: 2007, data: { archetype: "Ramp" } });
    expect(wasm.classify_deck_js).toHaveBeenCalledWith(["Forest"]);
  });
});
