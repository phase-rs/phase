import { beforeEach, describe, expect, it, vi } from "vitest";

const wasm = vi.hoisted(() => ({
  init: vi.fn(),
  loadComboTable: vi.fn(),
  initializeGame: vi.fn(),
  initializeMultiplayerHostGame: vi.fn(),
  estimateBracketForDeck: vi.fn(),
  loadReplayForPlayback: vi.fn(),
  importGameState: vi.fn(),
  restoreGameState: vi.fn(),
  undoToCheckpoint: vi.fn(),
  restoreTurnCheckpoint: vi.fn(),
  isLocalUndoStep: vi.fn(),
  submitAction: vi.fn(),
  driveContest: vi.fn(),
  resumeRestoredGameState: vi.fn(),
  gameState: vi.fn(),
  legalActions: vi.fn(),
  localPosition: vi.fn(),
  eligibleCheckpoints: vi.fn(),
  captureCheckpoint: vi.fn(),
  clearGameState: vi.fn(),
}));

vi.mock("@wasm/engine", () => {
  const unusedExport = vi.fn();
  const unusedNames = [
    "ping",
    "is_multiplayer_mode",
    "take_last_panic_message",
    "submit_interaction_js",
    "get_filtered_game_state",
    "get_ai_action_proposal",
    "get_ai_action_proposal_with_diagnostics",
    "get_ai_tactical_action_proposal",
    "get_ai_tactical_action_proposal_with_diagnostics",
    "get_ai_action_proposal_from_scores",
    "get_ai_action_proposal_from_scores_with_diagnostics",
    "get_ai_scored_candidates",
    "submit_ai_action_proposal",
    "get_legal_actions_js",
    "get_viewer_snapshot_js",
    "resume_multiplayer_host_state",
    "load_card_database",
    "build_ai_card_subset",
    "evaluate_deck_compatibility_js",
    "evaluateDeckFormatGate",
    "customFormatFromLobbyConfig",
    "formatConfigForCustomRules",
    "apply_seat_mutation",
    "project_seat_view",
    "export_game_state_json",
    "set_multiplayer_mode",
    "deck_signals_for_deck",
    "has_replay_recording",
    "export_replay_log",
    "replay_length_js",
    "replay_header_js",
    "replay_seek_js",
    "clear_replay_playback",
    "preview_mana_payment_js",
    "preview_interaction_js",
    "get_card_face_data",
    "get_card_parse_details",
    "get_card_rulings",
  ];
  return {
    ...Object.fromEntries(unusedNames.map((name) => [name, unusedExport])),
    default: wasm.init,
    load_combo_table: wasm.loadComboTable,
    initialize_game: wasm.initializeGame,
    initialize_multiplayer_host_game: wasm.initializeMultiplayerHostGame,
    estimate_bracket_for_deck: wasm.estimateBracketForDeck,
    load_replay_for_playback: wasm.loadReplayForPlayback,
    import_game_state: wasm.importGameState,
    restore_game_state: wasm.restoreGameState,
    undo_to_checkpoint: wasm.undoToCheckpoint,
    restore_turn_checkpoint: wasm.restoreTurnCheckpoint,
    is_local_undo_step: wasm.isLocalUndoStep,
    submit_action: wasm.submitAction,
    drive_contest_js: wasm.driveContest,
    resume_restored_game_state: wasm.resumeRestoredGameState,
    get_game_state: wasm.gameState,
    get_legal_actions_for_viewer_js: wasm.legalActions,
    local_game_position: wasm.localPosition,
    eligible_local_checkpoints: wasm.eligibleCheckpoints,
    capture_local_checkpoint: wasm.captureCheckpoint,
    clear_game_state: wasm.clearGameState,
  };
});

it("routes external imports to the import binding and preserves its refusal", async () => {
  const scope = installWorkerScope();
  await loadWorker(scope);
  const stateJson = "{}";
  const reason = "state.players[0].companion.printing.finish must be at most 256 compact JSON bytes";
  wasm.importGameState.mockImplementationOnce(() => { throw reason; });
  await dispatch(scope, { type: "restoreState", id: 1, stateJson, source: "external" });
  expect(wasm.importGameState).toHaveBeenCalledExactlyOnceWith(stateJson);
  expect(wasm.restoreGameState).not.toHaveBeenCalled();
  expect(scope.postMessage).toHaveBeenCalledWith(expect.objectContaining({ type: "error", id: 1, message: reason }));

  await dispatch(scope, { type: "restoreState", id: 2, stateJson });
  expect(wasm.restoreGameState).toHaveBeenCalledExactlyOnceWith(stateJson);
  expect(wasm.importGameState).toHaveBeenCalledOnce();
});

interface WorkerScopeStub {
  onmessage: ((event: MessageEvent<Record<string, unknown>>) => Promise<void>) | null;
  postMessage: ReturnType<typeof vi.fn>;
}

function installWorkerScope(): WorkerScopeStub {
  const scope: WorkerScopeStub = { onmessage: null, postMessage: vi.fn() };
  vi.stubGlobal("self", scope);
  return scope;
}

async function loadWorker(scope: WorkerScopeStub): Promise<void> {
  await import("../engine-worker");
  expect(scope.onmessage).not.toBeNull();
}

async function dispatch(
  scope: WorkerScopeStub,
  message: Record<string, unknown>,
): Promise<void> {
  if (!scope.onmessage) throw new Error("worker handler not installed");
  await scope.onmessage(new MessageEvent("message", { data: message }));
}

beforeEach(() => {
  vi.resetModules();
  vi.clearAllMocks();
  vi.stubGlobal("__ENGINE_WASM_URL__", undefined);
  vi.stubGlobal("__CARD_DATA_URL__", "/card-data.json");
  vi.stubGlobal("__COMBO_TABLE_URL__", "/combo-table.json");
  vi.stubGlobal(
    "fetch",
    vi.fn().mockResolvedValue(new Response("{\"entries\":[]}", { status: 200 })),
  );
  wasm.loadComboTable.mockResolvedValue(0);
  wasm.initializeGame.mockReturnValue({ events: [], log_entries: [] });
  wasm.initializeMultiplayerHostGame.mockReturnValue({ events: [], log_entries: [] });
  wasm.estimateBracketForDeck.mockReturnValue(null);
  wasm.loadReplayForPlayback.mockReturnValue(0);
  wasm.resumeRestoredGameState.mockReturnValue({ outcome: "noop" });
  wasm.gameState.mockReturnValue({ turn_number: 4 });
  wasm.legalActions.mockReturnValue({ actions: [] });
  wasm.localPosition.mockReturnValue(null);
  wasm.eligibleCheckpoints.mockReturnValue([1]);
});

describe("engine worker local checkpoints", () => {
  const context = { installation: "epoch", position: "position", scope: "scope", gameNumber: 2, turnNumber: 4, resumable: true };

  it("rejects malformed checkpoints before returning trusted bytes", async () => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    for (const [id, json] of ["{", "{}", '{"state":{}}'].entries()) {
      wasm.captureCheckpoint.mockReturnValueOnce({ kind: "captured", context, json });
      await dispatch(scope, { type: "captureLocalCheckpoint", id, expectedPosition: context.position });
      expect(scope.postMessage).toHaveBeenLastCalledWith({ type: "error", id, message: expect.any(String) });
    }
    const valid = { kind: "captured", context, json: '{"state":{"waiting_for":{"type":"Priority"}}}' };
    wasm.captureCheckpoint.mockReturnValueOnce(valid);
    await dispatch(scope, { type: "captureLocalCheckpoint", id: 3, expectedPosition: context.position });
    expect(scope.postMessage).toHaveBeenLastCalledWith({ type: "result", id: 3, data: valid });
  });

  it("clears only a matching local installation and keeps the original reset RPC", async () => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    const expectedInstallation = context.installation;
    wasm.localPosition.mockReturnValueOnce({ ...context, installation: "successor" })
      .mockImplementationOnce(() => { throw new Error("NOT_INITIALIZED: no game state"); })
      .mockReturnValueOnce(null)
      .mockReturnValueOnce(context);

    for (const id of [30, 31, 32]) {
      await dispatch(scope, { type: "resetGame", id, expectedInstallation });
      expect(scope.postMessage).toHaveBeenLastCalledWith({ type: "result", id, data: false });
      expect(wasm.clearGameState).not.toHaveBeenCalled();
    }
    await dispatch(scope, { type: "resetGame", id: 33, expectedInstallation });
    expect(scope.postMessage).toHaveBeenLastCalledWith({ type: "result", id: 33, data: true });
    expect(wasm.clearGameState).toHaveBeenCalledOnce();
    expect(wasm.localPosition).toHaveBeenCalledTimes(4);

    await dispatch(scope, { type: "resetGame", id: 34 });
    expect(scope.postMessage).toHaveBeenLastCalledWith({ type: "result", id: 34, data: null });
    expect(wasm.clearGameState).toHaveBeenCalledTimes(2);
    expect(wasm.localPosition).toHaveBeenCalledTimes(4);
  });

  it("returns the installed snapshot and exact trusted capture in the same request", async () => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    wasm.localPosition.mockReturnValue(context);
    const captured = { kind: "captured", context, json: '{"state":{"turn_number":4}}' };
    wasm.captureCheckpoint.mockReturnValueOnce(captured);
    await dispatch(scope, { type: "resumeLocalGame", id: 9, viewerId: 0, stateJson: "{}", checkpoints: ["{}", "{}"] });
    expect(wasm.restoreGameState).toHaveBeenCalledExactlyOnceWith("{}");
    expect(wasm.eligibleCheckpoints).toHaveBeenCalledExactlyOnceWith(["{}", "{}"]);
    expect(wasm.captureCheckpoint).toHaveBeenCalledExactlyOnceWith("position");
    const orderedCalls = [wasm.restoreGameState, wasm.resumeRestoredGameState, wasm.gameState,
      wasm.legalActions, wasm.localPosition, wasm.eligibleCheckpoints, wasm.captureCheckpoint];
    expect(orderedCalls.map((call) => call.mock.invocationCallOrder[0])).toEqual(
      orderedCalls.map((call) => call.mock.invocationCallOrder[0]).sort((left, right) => left - right),
    );
    expect(scope.postMessage).toHaveBeenCalledWith({
      type: "result", id: 9,
      data: {
        snapshot: { state: { turn_number: 4 }, legalResult: { actions: [] }, localPosition: context },
        eligible: [1], presentation: { outcome: "noop" }, persistence: { kind: "captured", captured },
      },
    });
  });

  it.each(["changed", "cleared", "already matches", "offer open", "refused"] as const)("resumes with %s saved preferences", async (scenario) => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    const viewerId = 1;
    const stops = [{ phase: "End", scope: "OwnTurn" }];
    const clearing = scenario === "cleared";
    const preferences = clearing
      ? { priorityPassingMode: "Standard", phaseStops: [] }
      : { priorityPassingMode: "FullControl", phaseStops: stops };
    const changesPreferences = scenario === "changed" || scenario === "offer open" || clearing;
    const writes = changesPreferences || scenario === "refused";
    const restored = { ...context, installation: "restored" };
    const after = changesPreferences ? { ...restored, position: "advanced" } : restored;
    const startsWithPreferences = scenario === "already matches" || clearing;
    let mode = startsWithPreferences ? "FullControl" : "Standard";
    let currentStops = startsWithPreferences ? stops.map((stop) => ({ ...stop })) : [];
    const trace: string[] = [];
    const rejection = {
      code: "action_not_allowed", disposition: "unavailable", message: "Preference unavailable", related_object_ids: [],
    };
    const installed = () => ({
      state: { turn_number: 4, priority_passing_modes: { 0: "SkipLowUseWindows", [viewerId]: mode },
        phase_stops: { [viewerId]: currentStops } },
      derived: {},
    });
    const legalResult = scenario === "offer open"
      ? { actions: [], viewerInteraction: { waitingForKind: { simultaneous: null, terminal: false, code: "shortcut" } } }
      : { actions: [] };
    const captured = { kind: "captured", context: after, json: '{"state":{"turn_number":4}}' };
    wasm.localPosition.mockImplementationOnce(() => { throw "NOT_INITIALIZED: no state"; })
      .mockReturnValueOnce(restored).mockReturnValueOnce(after);
    wasm.restoreGameState.mockImplementationOnce(() => { trace.push("restore"); });
    wasm.gameState.mockImplementationOnce(() => { trace.push("read"); return installed(); })
      .mockImplementationOnce(() => { trace.push("pair"); return installed(); });
    wasm.legalActions.mockReturnValueOnce(legalResult).mockReturnValueOnce(legalResult);
    const apply = { status: "applied", result: { events: [], log_entries: [] } };
    if (writes) {
      wasm.submitAction.mockImplementationOnce(() => {
        trace.push("mode");
        if (scenario === "refused") return { status: "rejected", rejection };
        mode = preferences.priorityPassingMode;
        return apply;
      }).mockImplementationOnce(() => {
        trace.push("stops");
        if (scenario === "refused") return { status: "rejected", rejection };
        currentStops = preferences.phaseStops;
        return apply;
      });
    }
    wasm.resumeRestoredGameState.mockImplementationOnce(() => {
      trace.push("resume");
      const usesCurrentPreferences = changesPreferences || scenario === "already matches";
      expect(mode).toBe(usesCurrentPreferences ? preferences.priorityPassingMode : "Standard");
      expect(currentStops).toEqual(usesCurrentPreferences ? preferences.phaseStops : []);
      return { outcome: "noop" };
    });
    wasm.eligibleCheckpoints.mockImplementationOnce(() => { trace.push("scope"); return [1]; });
    wasm.captureCheckpoint.mockImplementationOnce(() => { trace.push("capture"); return captured; });

    await dispatch(scope, { type: "resumeLocalGame", id: 16, viewerId, stateJson: "{}", checkpoints: ["{}", "{}"],
      recovery: { installation: context.installation }, preferences });

    expect(trace).toEqual(["restore", "read", ...(writes ? ["mode", "stops"] : []), "resume", "pair", "scope", "capture"]);
    expect(wasm.submitAction.mock.calls).toEqual(writes ? [
      [viewerId, { type: "SetPriorityPassingMode", data: { mode: preferences.priorityPassingMode } }],
      [viewerId, { type: "SetPhaseStops", data: { stops: preferences.phaseStops } }],
    ] : []);
    expect(wasm.legalActions.mock.calls).toEqual([[viewerId], [viewerId]]);
    expect(wasm.captureCheckpoint).toHaveBeenCalledExactlyOnceWith(after.position);
    expect(scope.postMessage).toHaveBeenCalledExactlyOnceWith({
      type: "result", id: 16,
      data: {
        snapshot: { state: installed(), legalResult, localPosition: after }, eligible: [1],
        presentation: { outcome: "noop" }, positionUnchanged: scenario === "already matches",
        persistence: { kind: "captured", captured },
      },
    });
  });

  it.each(["lost preference action", "unreadable installed board"] as const)("surfaces a %s before saved automation", async (failure) => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    if (failure === "unreadable installed board") {
      wasm.gameState.mockReturnValueOnce(null);
    } else {
      wasm.localPosition.mockReturnValueOnce(context);
      wasm.submitAction.mockReturnValueOnce("NOT_INITIALIZED: no state");
    }

    await dispatch(scope, { type: "resumeLocalGame", id: 17, viewerId: 0, stateJson: "{}", checkpoints: [],
      preferences: { priorityPassingMode: "FullControl", phaseStops: [] } });

    expect(wasm.restoreGameState).toHaveBeenCalledExactlyOnceWith("{}");
    expect(wasm.gameState).toHaveBeenCalledOnce();
    expect(wasm.submitAction).toHaveBeenCalledTimes(failure === "lost preference action" ? 1 : 0);
    expect(wasm.resumeRestoredGameState).not.toHaveBeenCalled();
    expect(wasm.captureCheckpoint).not.toHaveBeenCalled();
    expect(wasm.clearGameState).toHaveBeenCalledOnce();
    expect(scope.postMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      type: "error", id: 17, message: expect.stringContaining("NOT_INITIALIZED:"),
    }));
  });

  it("forwards typed checkpoint restore and preserves a stale capture", async () => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    wasm.captureCheckpoint.mockReturnValueOnce({ kind: "stale" });
    wasm.undoToCheckpoint.mockReturnValueOnce({ status: "gameEnded" });
    await dispatch(scope, { type: "undoToCheckpoint", id: 10, stateJson: "{}", scope: "scope" });
    await dispatch(scope, { type: "captureLocalCheckpoint", id: 11, expectedPosition: "finished" });
    expect(wasm.undoToCheckpoint).toHaveBeenCalledExactlyOnceWith("{}", "scope");
    expect(scope.postMessage).toHaveBeenCalledWith({ type: "result", id: 10, data: { status: "gameEnded" } });
    expect(wasm.captureCheckpoint).toHaveBeenCalledExactlyOnceWith("finished");
    expect(scope.postMessage).toHaveBeenCalledWith({ type: "result", id: 11, data: { kind: "stale" } });
  });
  it.each(["changed", "equal", "unavailable"] as const)("preserves the rejection and its actual %s after-position", async (disposition) => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    const rejection = { code: "invalid_interaction_response", disposition: "invalid", message: "No priority", related_object_ids: [] };
    const after = disposition === "changed" ? { ...context, position: "repaired" } : context;
    wasm.localPosition.mockReturnValueOnce(context).mockImplementationOnce(() => {
      if (disposition === "unavailable") throw new Error("position stopped answering");
      return after;
    });
    wasm.submitAction.mockReturnValueOnce({ status: "rejected", rejection });
    await dispatch(scope, {
      type: "mutateLocal", id: 12, viewerId: 0,
      request: { command: { kind: "action", actor: 0, action: { type: "PassPriority" } }, installation: context.installation, captureBefore: false },
    });
    expect(wasm.submitAction).toHaveBeenCalledExactlyOnceWith(0, { type: "PassPriority" });
    expect(wasm.localPosition).toHaveBeenCalledTimes(2);
    expect(wasm.gameState).not.toHaveBeenCalled();
    expect(scope.postMessage).toHaveBeenCalledWith(expect.objectContaining({
      type: "result", id: 12,
      data: expect.objectContaining({
        kind: "completed", before: context, after: disposition === "unavailable" ? null : after,
        outcome: { status: "rejected", rejection },
      }),
    }));
  });

  it("reads the actual contest position without a full pair on an Unchanged tick", async () => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    const after = { ...context, position: "advanced-clock" };
    wasm.localPosition.mockReturnValueOnce(context).mockReturnValueOnce(after);
    const tick = { step: "Unchanged", events: [], log_entries: [], contest: { id: 1, players: [0, 1] } };
    wasm.driveContest.mockReturnValueOnce(tick);
    await dispatch(scope, {
      type: "mutateLocal", id: 15, viewerId: 0,
      request: {
        command: { kind: "contest", nowMs: 100, aiPlayers: [1], awayPlayers: [], clicks: [] },
        installation: context.installation, captureBefore: false,
      },
    });
    expect(wasm.driveContest).toHaveBeenCalledExactlyOnceWith(100, Uint8Array.of(1), Uint8Array.of(), []);
    expect(wasm.gameState).not.toHaveBeenCalled();
    expect(scope.postMessage).toHaveBeenCalledWith(expect.objectContaining({
      id: 15, data: expect.objectContaining({ before: context, after, outcome: { status: "contest", result: tick } }),
    }));
  });

  it("recovery distinguishes a healthy installation from a missing engine and pairs the installed version", async () => {
    const scope = installWorkerScope();
    await loadWorker(scope);
    const message = { type: "resumeLocalGame", id: 13, viewerId: 0, stateJson: "{}", checkpoints: [],
      recovery: { installation: context.installation }, preferences: { priorityPassingMode: "Standard", phaseStops: [] } };
    wasm.localPosition.mockReturnValueOnce(context);
    await dispatch(scope, message);
    expect(scope.postMessage).toHaveBeenCalledWith(expect.objectContaining({
      id: 13, data: expect.objectContaining({ kind: "current" }),
    }));
    expect(wasm.restoreGameState).not.toHaveBeenCalled();
    expect(wasm.resumeRestoredGameState).not.toHaveBeenCalled();
    expect(wasm.submitAction).not.toHaveBeenCalled();

    wasm.localPosition.mockReturnValueOnce({ ...context, installation: "replacement" });
    await dispatch(scope, { ...message, id: 18 });
    expect(scope.postMessage).toHaveBeenCalledWith({ type: "result", id: 18, data: { kind: "superseded" } });
    expect(wasm.restoreGameState).not.toHaveBeenCalled();
    expect(wasm.resumeRestoredGameState).not.toHaveBeenCalled();
    expect(wasm.submitAction).not.toHaveBeenCalled();

    const restored = { ...context, installation: "new-install" };
    const advanced = { ...restored, position: "advanced" };
    wasm.localPosition.mockImplementationOnce(() => { throw "NOT_INITIALIZED: no state"; })
      .mockReturnValueOnce(restored).mockReturnValueOnce(advanced);
    wasm.captureCheckpoint.mockReturnValueOnce({ kind: "captured", context: advanced, json: "{}" });
    await dispatch(scope, { ...message, id: 14 });
    expect(wasm.restoreGameState).toHaveBeenCalledOnce();
    expect(wasm.resumeRestoredGameState).toHaveBeenCalledOnce();
    expect(wasm.submitAction).not.toHaveBeenCalled();
    expect(wasm.captureCheckpoint).toHaveBeenCalledExactlyOnceWith(advanced.position);
    expect(scope.postMessage).toHaveBeenCalledWith(expect.objectContaining({
      id: 14, data: expect.objectContaining({ positionUnchanged: false, snapshot: expect.objectContaining({ localPosition: advanced }) }),
    }));
  });

});

describe("engine worker combo-table ordering", () => {
  it.each([
    [
      "single-player initialization",
      { type: "initializeGame", id: 1, deckData: null, seed: 1, formatConfig: null, matchConfig: null },
      wasm.initializeGame,
    ],
    [
      "multiplayer host initialization",
      {
        type: "initializeMultiplayerHostGame",
        id: 1,
        deckData: null,
        seed: 1,
        formatConfig: null,
        matchConfig: null,
      },
      wasm.initializeMultiplayerHostGame,
    ],
    [
      "bracket estimation",
      {
        type: "estimateBracketForDeck",
        id: 1,
        request: {
          deck: {
            commander: [],
            main_deck: [],
            sideboard: [],
            companion: [],
            signature_spell: [],
            combo_declaration: { kind: "undeclared" },
          },
          declared_tier: null,
        },
      },
      wasm.estimateBracketForDeck,
    ],
    [
      "replay loading",
      { type: "loadReplayForPlayback", id: 1, replayJson: "{}" },
      wasm.loadReplayForPlayback,
    ],
  ])("loads the combo table before %s", async (_name, message, operation) => {
    const scope = installWorkerScope();
    await loadWorker(scope);

    await dispatch(scope, message);

    expect(wasm.loadComboTable).toHaveBeenCalledOnce();
    expect(operation).toHaveBeenCalledOnce();
    expect(wasm.loadComboTable.mock.invocationCallOrder[0]).toBeLessThan(
      operation.mock.invocationCallOrder[0],
    );
  });

  it("retries a transient combo-table failure on the next resolving operation", async () => {
    const fetchMock = vi
      .fn()
      .mockRejectedValueOnce(new Error("network unavailable"))
      .mockResolvedValueOnce(new Response("{\"entries\":[]}", { status: 200 }));
    vi.stubGlobal("fetch", fetchMock);
    const scope = installWorkerScope();
    await loadWorker(scope);

    const message = {
      type: "initializeGame",
      id: 1,
      deckData: null,
      seed: 1,
      formatConfig: null,
      matchConfig: null,
    };
    await dispatch(scope, message);
    await dispatch(scope, { ...message, id: 2 });

    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(wasm.loadComboTable).toHaveBeenCalledOnce();
    expect(wasm.initializeGame).toHaveBeenCalledTimes(2);
  });
});
