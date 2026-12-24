import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameEvent, LocalMutationResult, WaitingFor } from "../../adapter/types";
import { actionRejectionError } from "../../adapter/types";
import { director } from "../../animation/director";
import { audioManager } from "../../audio/AudioManager";
import { getLocalGameBinding, submitLocalMutation, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory";
import { buildGameState, buildPriorityWaitingFor, buildStackEntry } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, processRemoteUpdate } from "../dispatch";

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

const cast: GameEvent = { type: "SpellCast", data: { card_id: 1, controller: 0, object_id: 1 } };
const land: GameEvent = { type: "LandPlayed", data: { object_id: 1, player_id: 0, from_zone: "Hand" } };
const turn = { type: "TurnStarted", data: { player_id: 0, turn_number: 2 } } as GameEvent;
const PASS = { type: "PassPriority" } as GameAction;
const token = (object_id: number): GameEvent => ({ type: "TokenCreated", data: { object_id, name: "Bear", source_id: 9 } });

const PROMPTS: [string, GameAction, GameEvent[], string][] = [
  // A played shock land whose entry choice reports the play with the answer.
  ["a land play's entry choice", { type: "ChooseReplacement", data: { index: 0 } }, [land], "LandPlayed"],
  ["tokens from a choose-one branch", { type: "ChooseBranch", data: { index: 0 } }, [token(1), token(2)], "TokenCreated"],
  ["a choice clicked on the board", { type: "ChooseTarget", data: { target: { Object: 2 } } }, [token(1)], "TokenCreated"],
  ["cascade", { type: "CascadeChoice", data: { choice: { type: "Cast" } } } as GameAction, [cast], "SpellCast"],
  ["miracle", { type: "CastSpellAsMiracle", data: { object_id: 1, card_id: 1 } } as GameAction, [cast], "SpellCast"],
  ["a free-cast window", { type: "FreeCastWindowChoice", data: { selection: 1 } }, [cast], "SpellCast"],
];

const cues = () => vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
const originalFlash = useUiStore.getState().flashTurnBanner;

afterEach(() => {
  abandonPendingDispatches();
  vi.restoreAllMocks();
  useUiStore.setState({ flashTurnBanner: originalFlash });
  useGameStore.getState().reset();
});

/** A seat whose answer settles with the reply, as a network guest's or host's does. */
function seatAnswering(submitAction: EngineAdapter["submitAction"]) {
  useGameStore.setState({ gameMode: "online", gameState: buildGameState(), adapter: buildEngineAdapterMock(buildGameState(), { submitAction }) });
}

/** A game on this device, whose answer publishes the engine's receipt. */
async function localGame(events: GameEvent[]) {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  const initial = buildGameState({ turn_number: 1 });
  const advanced = buildGameState({ turn_number: 2 });
  const before = mockLocalPosition(initial);
  const after = mockLocalPosition(advanced);
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  const adapter = buildEngineAdapterMock(initial, {
    mutateLocal,
    captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: after, state: { state: advanced } }),
    resumeLocalGame: vi.fn().mockImplementation(async () => ({
      kind: "installed",
      result: {
        snapshot: await adapter.getSnapshot(),
        presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
        eligible: [], persistence: { kind: "skipped" },
      },
    })),
  });
  useGameStore.setState({ gameMode: "ai" });
  await useGameStore.getState().resumeGame("prompt-sounds", adapter, { state: initial });
  adapter.getState.mockResolvedValue(advanced);
  const receipt: LocalMutationResult = {
    kind: "completed", before, after,
    outcome: { status: "applied", result: { events, log_entries: [] } },
    pair: { kind: "read", snapshot: await adapter.getSnapshot() },
  };
  mutateLocal.mockImplementationOnce(async (_request, admission) => {
    admission.posted();
    admission.settled(receipt);
    return receipt;
  });
}

describe("the sound for the player who answers a prompt", () => {
  it.each(PROMPTS)("sounds each event once for %s in a network game", async (_, action, events, sound) => {
    seatAnswering(vi.fn().mockResolvedValue({ events }));
    const playSfx = cues();

    await dispatchAction(action, 0);

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it.each(PROMPTS)("sounds each event once for %s in a game on this device", async (_, action, events, sound) => {
    await localGame(events);
    const playSfx = cues();

    await dispatchAction(action, 0);

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it.each(PROMPTS)("still sounds for the other seat after %s", async (_, _action, events, sound) => {
    useGameStore.setState({ gameMode: "online" });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    const playSfx = cues();

    const state = buildGameState();
    await processRemoteUpdate(
      { state, legalResult: await buildEngineAdapterMock(state).getLegalActions(), seq: Number.MAX_SAFE_INTEGER - PROMPTS.length },
      [...events],
    );

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(events.map(() => sound));
  });

  it("plays nothing for an answer the engine rejects", async () => {
    seatAnswering(vi.fn().mockRejectedValue(actionRejectionError({ code: "invalid_action", message: "no" } as never)));
    const playSfx = cues();

    await dispatchAction(PROMPTS[0][1], 0).catch(() => undefined);

    expect(playSfx).not.toHaveBeenCalled();
  });
});

/** A game on this device that takes two answers, one after the other. */
async function twoAnswers(boards = [1, 2, 3].map((turn_number) => buildGameState({ turn_number }))) {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  const positions = boards.map((board) => mockLocalPosition(board));
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  const adapter = buildEngineAdapterMock(boards[0], {
    mutateLocal,
    captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: positions[1], state: { state: boards[1] } }),
    resumeLocalGame: vi.fn().mockImplementation(async () => ({
      kind: "installed",
      result: {
        snapshot: await adapter.getSnapshot(),
        presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
        eligible: [], persistence: { kind: "skipped" },
      },
    })),
  });
  useGameStore.setState({ gameMode: "ai" });
  await useGameStore.getState().resumeGame("prompt-sounds", adapter, { state: boards[0] });

  /** The engine's next reply takes board `from` to the one after it; `read: false` fails its board read. */
  const reply = async (from: number, events: GameEvent[], read: boolean) => {
    adapter.getState.mockResolvedValue(boards[from + 1]);
    const receipt: LocalMutationResult = {
      kind: "completed", before: positions[from], after: positions[from + 1],
      outcome: { status: "applied", result: { events, log_entries: [] } },
      pair: read ? { kind: "read", snapshot: await adapter.getSnapshot() } : { kind: "failed", message: "pair unreadable" },
    };
    mutateLocal.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      admission.settled(receipt);
      return receipt;
    });
  };
  /** The next answer takes board `from` to the one after it. */
  const answer = async (from: number, events: GameEvent[],
    { read = true, action = { type: "ChooseBranch", data: { index: 0 } } }: { read?: boolean; action?: GameAction } = {}) => {
    await reply(from, events, read);
    return dispatchAction(action, 0);
  };
  /** A mutation outside the action queue (as `ContestOverlay` submits) taking board `from` onward. */
  const submitOutOfQueue = async (from: number, events: GameEvent[], read: boolean) => {
    await reply(from, events, read);
    return submitLocalMutation(getLocalGameBinding()!, { kind: "action", actor: 0, action: PASS });
  };

  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  const read = adapter.getSnapshot.getMockImplementation()!;
  /** The next board read (the store's retry) waits for `release`. */
  const holdRetry = () => adapter.getSnapshot.mockImplementationOnce(async () => { await held; return read(); });
  const shown = () => useGameStore.getState().localPosition?.position;
  const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
  return { answer, submitOutOfQueue, holdRetry, release: () => release(), shown, positions, settle };
}

/** Bloodbraid Elf (2RG) on the stack, its cascade offering Dark Ritual (B), then the board after the free cast. */
function cascadeIntoDarkRitual() {
  const creature = { supertypes: [], core_types: ["Creature"], subtypes: ["Elf", "Berserker"] };
  const instant = { supertypes: [], core_types: ["Instant"], subtypes: [] };
  const elf = buildGameObject({ id: 10, card_id: 10, name: "Bloodbraid Elf", zone: "Stack", card_types: creature,
    mana_cost: { type: "Cost", shards: ["Red", "Green"], generic: 2 } });
  const ritual = (zone: "Exile" | "Stack") => buildGameObject({ id: 11, card_id: 11, name: "Dark Ritual", zone,
    card_types: instant, mana_cost: { type: "Cost", shards: ["Black"], generic: 0 } });
  const spell = (id: number) => buildStackEntry({ id, source_id: id, kind: { type: "Spell", data: { card_id: id, ability: { targets: [] } } } });
  const offer: WaitingFor = { type: "CastOffer", data: { player: 0, kind: { type: "Cascade", hit_card: 11, exiled_misses: [], source_mv: 4 } } };
  return [
    buildGameState({ objects: buildObjectMap(elf, ritual("Exile")), exile: [11], stack: [spell(10)], waiting_for: offer, derived: { state_revision: 1 } }),
    buildGameState({ objects: buildObjectMap(elf, ritual("Stack")), stack: [spell(10), spell(11)], waiting_for: buildPriorityWaitingFor(), derived: { state_revision: 2 } }),
    buildGameState({ derived: { state_revision: 3 } }),
  ];
}

describe("answers on this device", () => {
  it("plays each of two answers in quick succession once", async () => {
    const game = await twoAnswers();
    const playSfx = cues();

    await game.answer(0, [cast]);
    await game.answer(1, [land]);
    await game.settle();

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast", "LandPlayed"]);
  });

  it.each([true, false])("flashes the turn banner once and plays no sound in a hidden tab (read succeeds: %s)", async (read) => {
    const game = await twoAnswers();
    const playSfx = cues();
    const flash = vi.fn();
    useUiStore.setState({ flashTurnBanner: flash });
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);

    await game.answer(0, [turn, cast], { read, action: PASS });
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();

    expect(flash).toHaveBeenCalledTimes(1);
    expect(playSfx).not.toHaveBeenCalled();
  });

  it("is silent in a hidden tab", async () => {
    const game = await twoAnswers();
    const playSfx = cues();
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);

    await game.answer(0, [cast]);
    await game.settle();

    expect(playSfx).not.toHaveBeenCalled();
  });
});

describe("answers on this device whose board read fails", () => {
  it("sounds a cascade cast once when the retried read publishes the board it leads to", async () => {
    const game = await twoAnswers(cascadeIntoDarkRitual());
    const playSfx = cues();
    const offer = useGameStore.getState().gameState?.waiting_for;
    expect(offer?.type === "CastOffer" && offer.data.kind).toEqual({ type: "Cascade", hit_card: 11, exiled_misses: [], source_mv: 4 });

    const ritualCast: GameEvent = { type: "SpellCast", data: { card_id: 11, controller: 0, object_id: 11 } };
    await game.answer(0, [ritualCast], { read: false, action: { type: "CascadeChoice", data: { choice: { type: "Cast" } } } });
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();

    const board = useGameStore.getState().gameState;
    expect(board?.stack.map((entry) => entry.id)).toEqual([10, 11]);
    expect(board?.objects[11].zone).toBe("Stack");
    expect(board?.waiting_for.type).toBe("Priority");
    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast"]);
  });

  it("sounds a board action once when the retried read publishes its board", async () => {
    const game = await twoAnswers();
    const playSfx = cues();

    await game.answer(0, [land], { read: false, action: { type: "PlayLand", data: { object_id: 1, card_id: 1 } } as GameAction });
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();

    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["LandPlayed"]);
  });

  it.each([[true, 1], [false, 0]])("shows a trailing all-targets-illegal report only for a board not yet shown (read succeeds: %s)", async (read, shows) => {
    const game = await twoAnswers();
    const present = vi.spyOn(director, "presentImmediately").mockImplementation(() => {});
    // Flametongue Kavu's enter trigger, whose target creature left before it resolved.
    const fizzle: GameEvent = { type: "StackResolved", data: { object_id: 20, outcome: "AllTargetsIllegal" } };

    await game.answer(0, [fizzle], { read, action: PASS });
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();

    const reported = present.mock.calls.flatMap(([{ steps }]) => steps.flatMap((step) => step.effects.map((effect) => effect.event)));
    expect(reported).toEqual(shows ? [fizzle] : []);
  });

  it.each([false, true])("flashes the turn banner once (read succeeds: %s)", async (read) => {
    const game = await twoAnswers();
    const flash = vi.fn();
    useUiStore.setState({ flashTurnBanner: flash });

    await game.answer(0, [turn], { read, action: PASS });
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();

    expect(flash).toHaveBeenCalledTimes(1);
  });

  it.each([[false, []], [true, [1]]])("hands a cast, a bounce and a draw to the director, at the pace the normalizer stamps, only for a board not yet shown (read succeeds: %s)", async (read, paces) => {
    const game = await twoAnswers();
    const playSfx = cues();
    const play = vi.spyOn(director, "play");
    const bounce = { type: "ZoneChanged", data: { object_id: 5, from: "Battlefield", to: "Hand", record: { owner: 0 } } } as GameEvent;
    const draw = [
      { type: "ZoneChanged", data: { object_id: 7, from: "Library", to: "Hand", record: { owner: 0 } } },
      { type: "CardDrawn", data: { object_id: 7, player_id: 0, nth_in_turn: 1, nth_in_step: 1 } },
    ] as GameEvent[];

    await game.answer(0, [cast, bounce, ...draw], { read, action: PASS });
    await vi.waitFor(() => expect(game.shown()).toBe(game.positions[1].position));
    await game.settle();

    const effects = play.mock.calls.flatMap(([{ steps }]) => steps.flatMap((step) => step.effects));
    expect(effects.flatMap((effect) => effect.boardFlightPacing ?? [])).toEqual(paces);
    expect(effects.flatMap((effect) => effect.drawFlight ? [effect.drawFlight.pace] : [])).toEqual(paces);
    expect(effects.filter((effect) => effect.event === bounce).map(() => 1)).toEqual(paces);
    expect(playSfx.mock.calls.map(([type]) => type)).toEqual(["SpellCast", "CardDrawn"]);
  });

  it("is silent when an undo starts as the retried board is published", async () => {
    const game = await twoAnswers();
    const playSfx = cues();
    const unsubscribe = useGameStore.subscribe((state) => {
      if (state.localPosition?.position !== game.positions[1].position) return;
      unsubscribe();
      useGameStore.setState({ pendingUndoId: 1 });
    });

    await game.answer(0, [cast], { read: false });
    await game.settle();

    expect(game.shown()).toBe(game.positions[1].position);
    expect(playSfx).not.toHaveBeenCalled();
  });

  it("is silent when a later mutation's board is the one published", async () => {
    const game = await twoAnswers();
    const playSfx = cues();
    game.holdRetry();

    const answered = game.answer(0, [cast], { read: false });
    await game.settle();
    await game.submitOutOfQueue(1, [land], false);
    game.release();
    await answered;
    await game.settle();

    expect(game.shown()).toBe(game.positions[2].position);
    expect(playSfx).not.toHaveBeenCalled();
  });
});
