import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";

import type { GameState, PassDestination, StackRunPause, WaitingFor } from "../../../adapter/types";
import { canSubmitBlockDraft } from "../../../game/choiceDraft";
import { dispatchAction, dispatchResolveAll } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerDraftStore } from "../../../stores/multiplayerDraftStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { usePriorityAttentionStore } from "../../../stores/priorityAttentionStore";
import { useUiStore } from "../../../stores/uiStore";
import {
  buildGameState,
  buildPassOffer,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import {
  buildGameObject,
  buildObjectMap,
  gameObjectFactory,
} from "../../../test/factories/gameObjectFactory.ts";
import { seedBlockRooms } from "../../../test/helpers/gameStoreHelpers";
import { ActionButton } from "../ActionButton";
import { forgetPassPresses } from "../../../game/passPressState.ts";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(async () => undefined),
  dispatchResolveAll: vi.fn(),
}));

// The rooms ride in the prompt (`block_draft_rooms`), so the shared browser
// adapter is never asked for them: a query that never answers stands for the
// second runtime being cold, wedged or absent (an online or native game), and no
// real engine loads.
const queryMock = vi.hoisted(() => vi.fn((): Promise<unknown> => new Promise(() => {})));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: queryMock }),
}));

function blockerPrompt(): WaitingFor {
  return {
    type: "DeclareBlockers",
    data: {
      player: 0,
      valid_blocker_ids: [100],
      valid_block_targets: { "100": [200] },
      block_capacities: { "100": 1 },
      block_draft_rooms: { "100": [1] },
    },
  };
}

function attackerPrompt(): WaitingFor {
  const target = { type: "Player", data: 1 } as const;
  return {
    type: "DeclareAttackers",
    data: {
      player: 0,
      valid_attacker_ids: [100],
      valid_attack_targets: [target],
      valid_attack_targets_by_attacker: { "100": [target] },
    },
  };
}

function multiTargetAttackerPrompt(): WaitingFor {
  const one = { type: "Player", data: 1 } as const;
  const two = { type: "Player", data: 2 } as const;
  return {
    type: "DeclareAttackers",
    data: {
      player: 0,
      valid_attacker_ids: [100],
      valid_attack_targets: [one, two],
      valid_attack_targets_by_attacker: { "100": [one, two] },
    },
  };
}

function priorityPrompt(player = 0): WaitingFor {
  return buildPriorityWaitingFor({ data: { player } });
}

function spellStackEntry(controller = 0) {
  return buildStackEntry({
    id: 1,
    source_id: 1,
    controller,
    kind: { type: "Spell", data: { card_id: 1 } },
  });
}

function createGameState(waitingFor: WaitingFor): GameState {
  return buildGameState({
    turn_number: 4,
    active_player: 1,
    phase: "DeclareBlockers",
    players: buildPlayers([{ id: 0, turns_taken: 2 }, { id: 1, turns_taken: 2 }]),
    priority_player: 0,
    next_object_id: 201,
    rng_seed: 42,
    combat: {
      attackers: [{ object_id: 200, defending_player: 0, attack_target: { type: "Player", data: 0 } }],
      blocker_assignments: {},
      blocker_to_attacker: {},
      blockers_declared_by: [],
      pending_blocker_declaration_events: [],
      damage_assignments: {},
      first_strike_done: false,
      damage_step_index: null,
      pending_damage: [],
      regular_damage_done: false,
    },
    waiting_for: waitingFor,
    auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
  });
}

const initialVisualPreference = usePreferencesStore.getState().priorityAlertVisual;

describe("ActionButton", () => {
  beforeEach(() => {
    queryMock.mockClear();
    const waitingFor = blockerPrompt();
    useGameStore.setState({
      gameState: createGameState(waitingFor),
      waitingFor,
      legalActions: [],
      viewerInteraction: null,
    });
    useUiStore.setState({
      combatMode: null,
      selectedAttackers: [],
      pendingBlocker: null,
      blockerAssignments: new Map(),
      blockOffer: null,
      combatClickHandler: null,
    });
    seedBlockRooms({ 100: [1] });
    useMultiplayerStore.setState({ actionPending: false });
    useMultiplayerDraftStore.setState({ matchPairing: null });
  });

  afterEach(() => {
    cleanup();
  });

  it("keeps blocker controls available while pass-until-end-of-turn is armed", () => {
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Block with None" })).toBeInTheDocument();
    expect(screen.queryByText("Passing…")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop passing" })).not.toBeInTheDocument();
  });

  it("keeps attacker controls available while pass-until-end-of-turn is armed", () => {
    const waitingFor = attackerPrompt();
    useGameStore.setState({
      gameState: {
        ...createGameState(waitingFor),
        phase: "DeclareAttackers",
        active_player: 0,
      },
      waitingFor,
    });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Attack with All" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Attack with None" })).toBeInTheDocument();
    expect(screen.queryByText("Passing…")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop passing" })).not.toBeInTheDocument();
  });

  // The confirmation is its own action: a fast second click of a double click lands on words the player has not read and
  // sends nothing, while a new press on the confirmation sends the empty declaration.
  it("a double click on Attack with None arms it and sends nothing; the next press declares no attackers", () => {
    const waitingFor = attackerPrompt();
    useGameStore.setState({ gameState: { ...createGameState(waitingFor), phase: "DeclareAttackers", active_player: 0 }, waitingFor });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    render(<ActionButton />);
    const press = (name: string, detail: number) => {
      const button = screen.getByRole("button", { name });
      fireEvent.pointerDown(button);
      fireEvent.click(button, { detail });
    };
    press("Attack with None", 1);
    press("Tap Again: Attack with None", 2);
    expect(dispatchAction).not.toHaveBeenCalled();
    press("Tap Again: Attack with None", 1);
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareAttackers", data: { attacks: [] } });
  });

  it("a double click on Block with None arms it and sends nothing; the next press declares no blockers", () => {
    const waitingFor = blockerPrompt();
    useGameStore.setState({ gameState: { ...createGameState(waitingFor), phase: "DeclareBlockers", active_player: 1 }, waitingFor });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    render(<ActionButton />);
    const press = (name: string, detail: number) => {
      const button = screen.getByRole("button", { name });
      fireEvent.pointerDown(button);
      fireEvent.click(button, { detail });
    };
    press("Block with None", 1);
    press("Tap Again: Block with None", 2);
    expect(dispatchAction).not.toHaveBeenCalled();
    press("Tap Again: Block with None", 1);
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: [] } });
  });

  it.each([
    {
      name: "Attack with None", prompt: attackerPrompt, phase: "DeclareAttackers" as const, active: 0,
      declaration: { type: "DeclareAttackers", data: { attacks: [] } },
    },
    {
      name: "Block with None", prompt: blockerPrompt, phase: "DeclareBlockers" as const, active: 1,
      declaration: { type: "DeclareBlockers", data: { assignments: [] } },
    },
  ])("three quick clicks on $name declare none, and a fourth does nothing more", async ({ name, prompt, phase, active, declaration }) => {
    const waitingFor = prompt();
    useGameStore.setState({ gameState: { ...createGameState(waitingFor), phase, active_player: active }, waitingFor });
    render(<ActionButton />);
    const user = userEvent.setup();
    const button = screen.getByRole("button", { name });
    for (const run of ["[MouseLeft][MouseLeft][MouseLeft]", "[MouseLeft][MouseLeft][MouseLeft][MouseLeft]"]) {
      vi.mocked(dispatchAction).mockClear();
      // One call is one run of fast clicks (`detail` counts up); the next call starts a new run.
      await user.pointer([{ target: button }, run]);
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(declaration);
      expect(button).toHaveAccessibleName(name);
    }
  });

  it("drops keyboard presses on Attack with None while its confirmation is still fading in", () => {
    const waitingFor = attackerPrompt();
    useGameStore.setState({ gameState: { ...createGameState(waitingFor), phase: "DeclareAttackers", active_player: 0 }, waitingFor, legalActions: [] });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    vi.mocked(dispatchAction).mockClear();
    render(<ActionButton />);
    const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }), { detail: 0 });
    const fade = (progress: number) => {
      const label = screen.getByRole("button", { name: "Tap Again: Attack with None" })
        .querySelector<HTMLElement>("[data-corner-label]")!;
      Object.assign(label, { getAnimations: () => [{
        playState: "running",
        effect: {
          getComputedTiming: () => ({ progress }),
          getKeyframes: () => [{ opacity: 0 }, { opacity: 0, offset: 0.5 }, { opacity: 1 }],
        },
      }] });
    };
    press("Attack with None");
    expect(screen.getByRole("button", { name: "Tap Again: Attack with None" })).toBeInTheDocument();
    fade(0.25);
    press("Tap Again: Attack with None");
    press("Tap Again: Attack with None");
    expect(dispatchAction).not.toHaveBeenCalled();
    fade(0.5);
    press("Tap Again: Attack with None");
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareAttackers", data: { attacks: [] } });
  });

  it("drops keyboard presses on Block with None while its confirmation is still fading in", () => {
    const waitingFor = blockerPrompt();
    useGameStore.setState({ gameState: { ...createGameState(waitingFor), phase: "DeclareBlockers", active_player: 1 }, waitingFor, legalActions: [] });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    vi.mocked(dispatchAction).mockClear();
    render(<ActionButton />);
    const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }), { detail: 0 });
    const fade = (progress: number) => {
      const label = screen.getByRole("button", { name: "Tap Again: Block with None" })
        .querySelector<HTMLElement>("[data-corner-label]")!;
      Object.assign(label, { getAnimations: () => [{
        playState: "running",
        effect: {
          getComputedTiming: () => ({ progress }),
          getKeyframes: () => [{ opacity: 0 }, { opacity: 0, offset: 0.5 }, { opacity: 1 }],
        },
      }] });
    };
    press("Block with None");
    expect(screen.getByRole("button", { name: "Tap Again: Block with None" })).toBeInTheDocument();
    fade(0.25);
    press("Tap Again: Block with None");
    press("Tap Again: Block with None");
    expect(dispatchAction).not.toHaveBeenCalled();
    fade(0.5);
    press("Tap Again: Block with None");
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: [] } });
  });

  it("Attack with All stages only the declaring player's creatures on a shared team turn", () => {
    const target = { type: "Player", data: 1 } as const;
    const teamWindow: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 0,
        valid_attacker_ids: [100, 101],
        declarer_valid_attacker_ids: [100],
        valid_attacker_ids_by_owner: { "0": [100], "1": [101] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "100": [target], "101": [target] },
      },
    };
    useGameStore.setState({
      gameState: {
        ...createGameState(teamWindow),
        phase: "DeclareAttackers",
        active_player: 0,
        objects: buildObjectMap(
          buildGameObject({ id: 100, controller: 0 }),
          buildGameObject({ id: 101, controller: 1 }),
        ),
        derived: {
          declare_attackers_decision_bindings: [
            { semantic_owner: 0, authorized_actor: 0 },
            { semantic_owner: 1, authorized_actor: 1 },
          ],
        },
      },
      waitingFor: teamWindow,
    });

    render(<ActionButton />);

    // The engine's valid set covers the whole attacking team (CR 805.10a),
    // so the button follows this viewer's owner-scoped list instead of
    // selecting the ally's creature with ours.
    fireEvent.click(screen.getByRole("button", { name: "Attack with All" }));
    expect(useUiStore.getState().selectedAttackers).toEqual([100]);
  });

  // The prompt parks on the first head, but the second head answers for
  // itself: both the bulk button and single clicks must offer the teammate
  // their own creatures, not the prompt holder's.
  it("Attack with All offers the teammate their own creatures before either submits", () => {
    const target = { type: "Player", data: 2 } as const;
    const teamWindow: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 0,
        valid_attacker_ids: [100, 101],
        declarer_valid_attacker_ids: [100],
        valid_attacker_ids_by_owner: { "0": [100], "1": [101] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "100": [target], "101": [target] },
      },
    };
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...createGameState(teamWindow),
        phase: "DeclareAttackers",
        active_player: 0,
        objects: buildObjectMap(
          buildGameObject({ id: 100, controller: 0 }),
          buildGameObject({ id: 101, controller: 1 }),
        ),
        derived: {
          declare_attackers_decision_bindings: [
            { semantic_owner: 0, authorized_actor: 0 },
            { semantic_owner: 1, authorized_actor: 1 },
          ],
        },
      },
      waitingFor: teamWindow,
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 1, actionPending: false });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });

    render(<ActionButton />);
    fireEvent.click(screen.getByRole("button", { name: "Attack with All" }));
    const confirm = screen.getByRole("button", { name: "Confirm Attackers (1)" });
    fireEvent.click(confirm);
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({
      type: "DeclareAttackers",
      data: { attacks: [[101, target]] },
    });
  });

  it("shows resolve when turn decision controller differs from priority player (issue #1218)", () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...createGameState(priorityPrompt()),
        turn_decision_controller: 1,
        active_player: 0,
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 1, actionPending: false });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeInTheDocument();
  });

  it("keeps priority actions available when end-of-turn auto-pass pauses for an opponent's stack object", () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        active_player: 0,
        stack: [spellStackEntry(1)],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: "Resolve" }));
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "PassPriority" });
    expect(screen.getByRole("button", { name: "Stop passing" })).toBeInTheDocument();
  });

  it("does not block Resolve All behind client-side drain state", () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {},
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Resolve all" })).toBeEnabled();
  });

  it("starts the same engine consent transaction for local hotseat", () => {
    useGameStore.setState({
      gameMode: "local",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {},
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });

    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: /^Resolve all/ }));
    expect(vi.mocked(dispatchResolveAll)).toHaveBeenLastCalledWith(0);
  });

  it("starts the same engine consent transaction for AI games", () => {
    useGameStore.setState({
      gameMode: "ai",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {},
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });

    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: /^Resolve all/ }));
    expect(vi.mocked(dispatchResolveAll)).toHaveBeenLastCalledWith(0);
  });

  it("leaves native AI Resolve All seat ownership to the server", () => {
    useGameStore.setState({
      gameMode: "native-ai",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {},
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });

    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: /^Resolve all/ }));
    expect(vi.mocked(dispatchResolveAll)).toHaveBeenLastCalledWith(0);
  });

  it("uses the live controller's bot seat binding for a Bot draft match", () => {
    useGameStore.setState({
      gameMode: "draft-match",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {},
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });
    useMultiplayerDraftStore.setState({ matchPairing: { type: "Bot" } as never });

    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: /^Resolve all/ }));
    expect(vi.mocked(dispatchResolveAll)).toHaveBeenLastCalledWith(0);
  });

  it("claims no AI seats for a vs-human draft match", () => {
    useGameStore.setState({
      gameMode: "draft-match",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {},
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });
    useMultiplayerDraftStore.setState({ matchPairing: { type: "HumanHost" } as never });

    render(<ActionButton />);

    fireEvent.click(screen.getByRole("button", { name: /^Resolve all/ }));
    expect(vi.mocked(dispatchResolveAll)).toHaveBeenLastCalledWith(0);
  });

  it("surfaces an armed UntilStackEmpty session with a cancel affordance while an opponent holds priority", () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...createGameState(priorityPrompt(1)),
        phase: "PostCombatMain",
        auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1 } },
        stack: [spellStackEntry(1)],
      },
      waitingFor: priorityPrompt(1),
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    const cancel = screen.getByRole("button", { name: "Resolving Stack..." });
    expect(cancel).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Resolve" })).not.toBeInTheDocument();
    fireEvent.click(cancel);
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({ type: "CancelAutoPass" });
  });

  it("keeps UntilStackEmpty cancel-only when the local player holds priority", () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        active_player: 0,
        auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1 } },
        stack: [spellStackEntry(1)],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Resolve" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Resolve all" })).not.toBeInTheDocument();
  });

  // The viewer's own Resolve All overlay with priority on `priorityHolder`.
  // `stack_run_pause` and `pass_destination` are the engine's projection.
  function ownStackRunState(
    priorityHolder: number,
    passDestination: PassDestination | null,
    stackRunPause?: StackRunPause,
  ) {
    const gameState = createGameState(priorityPrompt(priorityHolder));
    return {
      gameMode: "online" as const,
      gameState: {
        ...gameState,
        phase: "PostCombatMain",
        active_player: 0,
        auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 3, policy: "Committed" } },
        stack: [spellStackEntry()],
        derived: {
          ...gameState.derived,
          pass_destination: passDestination,
          ...(stackRunPause ? { stack_run_pause: stackRunPause } : {}),
        },
      } as GameState,
      waitingFor: priorityPrompt(priorityHolder),
      legalActions: [],
    };
  }

  it("renders Resolve beside the cancel when the engine publishes the viewer's own run pause", () => {
    useGameStore.setState(ownStackRunState(0, { type: "Resolve" }, "FullControl"));
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    const resolve = screen.queryByRole("button", { name: "Resolve" });
    expect(resolve).not.toBeNull();
    expect(resolve).toBeEnabled();
    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /^Resolve all/ })).toBeNull();
    fireEvent.click(resolve as HTMLElement);
    expect(vi.mocked(dispatchAction)).toHaveBeenLastCalledWith({ type: "PassPriority" });
  });

  it("keeps the run-pause Resolve disabled when the engine withholds the pass", () => {
    useGameStore.setState(ownStackRunState(0, null, "FullControl"));
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    const resolve = screen.queryByRole("button", { name: "Resolve" });
    expect(resolve).not.toBeNull();
    expect(resolve).toBeDisabled();
    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
  });

  it("does not infer a run pause from the viewer's Full Control preference", () => {
    const state = ownStackRunState(0, { type: "Resolve" });
    useGameStore.setState({
      ...state,
      gameState: { ...state.gameState, priority_passing_modes: { 0: "FullControl" } } as GameState,
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Resolve" })).toBeNull();
  });

  it("shows only Resolving Stack... while the viewer's run waits on another seat", () => {
    useGameStore.setState(ownStackRunState(1, null));
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Resolve" })).toBeNull();
  });

  // CR 723.5: the viewer (seat 1) controls seat 0's turn, and its own run waits
  // at seat 0's window, which the viewer answers for seat 0.
  it("renders the run-pause Resolve at a controlled seat's window inside the controller's own run", () => {
    const state = ownStackRunState(0, { type: "Resolve" }, "FullControl");
    useGameStore.setState({
      ...state,
      gameState: {
        ...state.gameState,
        turn_decision_controller: 1,
        auto_pass: { 1: { type: "UntilStackEmpty", initial_stack_len: 2, policy: "Committed" } },
      } as GameState,
    });
    useMultiplayerStore.setState({ activePlayerId: 1, actionPending: false });

    render(<ActionButton />);

    const resolve = screen.queryByRole("button", { name: "Resolve" });
    expect(resolve).not.toBeNull();
    expect(resolve).toBeEnabled();
    expect(screen.getByRole("button", { name: "Resolving Stack..." })).toBeEnabled();
    fireEvent.click(resolve as HTMLElement);
    expect(vi.mocked(dispatchAction)).toHaveBeenLastCalledWith({ type: "PassPriority" });
  });

  it("does not surface an AI recheck session as a human Resolving Stack control", () => {
    useGameStore.setState({
      gameMode: "ai",
      gameState: {
        ...createGameState(priorityPrompt()),
        phase: "PostCombatMain",
        auto_pass: {
          0: {
            type: "UntilStackEmpty",
            initial_stack_len: 1,
            policy: "RecheckNoMeaningfulPriorityAction",
          },
        },
        stack: [spellStackEntry()],
      },
      waitingFor: priorityPrompt(),
      legalActions: [],
    });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Resolve" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Resolving Stack..." })).not.toBeInTheDocument();
  });

  it("no longer client-gates Confirm/Skip on a must-attack creature (engine is the authority)", () => {
    const target = { type: "Player", data: 1 } as const;
    const wf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 0,
        valid_attacker_ids: [100],
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "100": [target] },
        attacker_constraints: { "100": { kind: "MustAttack", defenders: [] } },
      },
    };
    useGameStore.setState({
      gameState: { ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {} },
      waitingFor: wf,
      legalActions: [],
    });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });

    render(<ActionButton />);
    // Discriminating: the old build DISABLED "Attack with None" whenever a
    // must-attack creature was unselected. The engine now rejects illegal
    // submissions, so the client must NOT veto — the button stays enabled.
    expect(screen.getByRole("button", { name: "Attack with None" })).toBeEnabled();

    // Selecting the creature enables Confirm, which dispatches the exact engine
    // action shape with the engine-provided target (no client default target).
    act(() => {
      useUiStore.setState({ selectedAttackers: [100] });
    });
    const confirm = screen.getByRole("button", { name: "Confirm Attackers (1)" });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({
      type: "DeclareAttackers",
      data: { attacks: [[100, target]] },
    });
  });

  // CR 805.10b + CR 723.5: "Attack with All" selects the engine's
  // declarer-scoped list unchanged — never a local controller filter. On a
  // controlled turn the viewer (seat 0) controls none of the declarable
  // creatures, so the old filter selected nothing; the declarer (seat 1)
  // owns creature 101 and that is what gets selected and dispatched.
  it("Attack with All selects each controlled head's creatures across a Mindslaver handoff", () => {
    const target = { type: "Player", data: 0 } as const;
    const firstWf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 1,
        valid_attacker_ids: [101, 102],
        declarer_valid_attacker_ids: [101],
        valid_attacker_ids_by_owner: { "1": [101], "2": [102] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "101": [target], "102": [target] },
      },
    };
    const objects = buildObjectMap(
      buildGameObject({ id: 100, controller: 0 }),
      buildGameObject({ id: 101, controller: 1 }),
      buildGameObject({ id: 102, controller: 2 }),
    );
    useGameStore.setState({
      gameState: {
        ...createGameState(firstWf),
        phase: "DeclareAttackers",
        active_player: 1,
        turn_decision_controller: 0,
        auto_pass: {},
        objects,
        derived: {
          declare_attackers_decision_bindings: [
            { semantic_owner: 1, authorized_actor: 0 },
            { semantic_owner: 2, authorized_actor: 0 },
          ],
        },
      },
      waitingFor: firstWf,
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });

    const { rerender } = render(<ActionButton />);
    fireEvent.click(screen.getByRole("button", { name: "Attack with All" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Attackers (1)" }));
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({
      type: "DeclareAttackers",
      data: { attacks: [[101, target]] },
    });

    vi.mocked(dispatchAction).mockClear();
    const secondWf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 2,
        valid_attacker_ids: [102],
        declarer_valid_attacker_ids: [102],
        valid_attacker_ids_by_owner: { "1": [], "2": [102] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "102": [target] },
      },
    };
    act(() => {
      useGameStore.setState({
        gameState: {
          ...createGameState(secondWf),
          phase: "DeclareAttackers",
          active_player: 1,
          turn_decision_controller: 0,
          auto_pass: {},
          objects,
          derived: {
            declare_attackers_decision_bindings: [{ semantic_owner: 2, authorized_actor: 0 }],
          },
        },
        waitingFor: secondWf,
        legalActions: [],
      });
      useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    });
    rerender(<ActionButton />);
    fireEvent.click(screen.getByRole("button", { name: "Attack with All" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Attackers (1)" }));
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({
      type: "DeclareAttackers",
      data: { attacks: [[102, target]] },
    });
  });

  // CR 805.8 + CR 723.5: arming "Attack with None" on the first controlled head
  // must not carry over when the second head's same-mode prompt arrives within
  // the 1.2s confirmation window — only two fresh presses submit the second
  // head's empty share.
  it("disarms Attack with None across a same-controller Mindslaver handoff", () => {
    const target = { type: "Player", data: 0 } as const;
    const firstWf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 1,
        valid_attacker_ids: [101, 102],
        declarer_valid_attacker_ids: [101],
        valid_attacker_ids_by_owner: { "1": [101], "2": [102] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "101": [target], "102": [target] },
      },
    };
    const objects = buildObjectMap(
      buildGameObject({ id: 100, controller: 0 }),
      buildGameObject({ id: 101, controller: 1 }),
      buildGameObject({ id: 102, controller: 2 }),
    );
    useGameStore.setState({
      gameState: {
        ...createGameState(firstWf),
        phase: "DeclareAttackers",
        active_player: 1,
        turn_decision_controller: 0,
        auto_pass: {},
        objects,
        derived: {
          declare_attackers_decision_bindings: [
            { semantic_owner: 1, authorized_actor: 0 },
            { semantic_owner: 2, authorized_actor: 0 },
          ],
        },
      },
      waitingFor: firstWf,
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });

    const { rerender } = render(<ActionButton />);
    // Arm empty attack on head 1 (within the 1.2s window).
    fireEvent.click(screen.getByRole("button", { name: "Attack with None" }));
    expect(screen.getByRole("button", { name: "Tap Again: Attack with None" })).toBeInTheDocument();
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();

    // Head 2's prompt arrives immediately within the confirmation window.
    const secondWf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 2,
        valid_attacker_ids: [102],
        declarer_valid_attacker_ids: [102],
        valid_attacker_ids_by_owner: { "1": [], "2": [102] },
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "102": [target] },
      },
    };
    act(() => {
      useGameStore.setState({
        gameState: {
          ...createGameState(secondWf),
          phase: "DeclareAttackers",
          active_player: 1,
          turn_decision_controller: 0,
          auto_pass: {},
          objects,
          derived: {
            declare_attackers_decision_bindings: [{ semantic_owner: 2, authorized_actor: 0 }],
          },
        },
        waitingFor: secondWf,
        legalActions: [],
      });
    });
    rerender(<ActionButton />);

    // Head 2 must start unarmed; one fresh press only arms, two submit.
    const headTwoNone = screen.getByRole("button", { name: "Attack with None" });
    fireEvent.click(headTwoNone);
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Tap Again: Attack with None" }));
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({
      type: "DeclareAttackers",
      data: { attacks: [] },
    });
  });

  // A failed multi-share completion re-parks with the merged failure reason
  // attached; the attackers panel surfaces it verbatim so the team knows
  // what to rebuild differently.
  it("shows the reopen reason on a re-parked declaration", () => {
    const reason = "Declaration obeys 0 attack requirement(s) but 1 are obtainable";
    const wf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 0,
        valid_attacker_ids: [100],
        declarer_valid_attacker_ids: [100],
        reopened_reason: reason,
        valid_attack_targets: [{ type: "Player", data: 1 }],
      },
    };
    useGameStore.setState({
      gameState: {
        ...createGameState(wf),
        phase: "DeclareAttackers",
        objects: buildObjectMap(buildGameObject({ id: 100, controller: 0 })),
      },
      waitingFor: wf,
      legalActions: [],
    });
    useMultiplayerStore.setState({ activePlayerId: 0, actionPending: false });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });

    render(<ActionButton />);
    expect(screen.getByRole("status")).toHaveTextContent(reason);
  });

  it("keeps Confirm Attackers away from the spot Attack with All was in, so a double click cannot submit", () => {
    const wf = attackerPrompt();
    useGameStore.setState({
      gameState: { ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {}, objects: buildObjectMap(buildGameObject({ id: 100, controller: 0 })) },
      waitingFor: wf,
      legalActions: [],
    });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    vi.mocked(dispatchAction).mockClear();
    render(<ActionButton />);
    const all = screen.getByRole("button", { name: "Attack with All" });
    // Attack with All is a secondary control; Attack with None keeps the primary place.
    expect(all.closest(".corner-action-secondary")).not.toBeNull();
    expect(screen.getByRole("button", { name: "Attack with None" }).closest(".corner-action-secondary")).toBeNull();
    fireEvent.click(all, { detail: 1 });
    // The same spot now holds Clear Attackers: the second click neither declares nor undoes the first.
    const clear = screen.getByRole("button", { name: "Clear Attackers" });
    expect(clear.closest(".corner-action-secondary")).not.toBeNull();
    fireEvent.click(clear, { detail: 2 });
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /^Confirm Attackers/ }).closest(".corner-action-secondary")).toBeNull();
    // A separate click there does clear them.
    fireEvent.click(clear, { detail: 1 });
    expect(screen.queryByRole("button", { name: /^Confirm Attackers/ })).toBeNull();
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
  });

  it("puts the primary control first in tab order, then every secondary one, whatever the layout draws", () => {
    const wf = attackerPrompt();
    useGameStore.setState({
      gameState: { ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {}, objects: buildObjectMap(buildGameObject({ id: 100, controller: 0 })) },
      waitingFor: wf,
      legalActions: [],
    });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });
    render(<ActionButton />);
    // The panel draws the primary left of (or below) the secondary lane with flex direction,
    // so the DOM order is what keyboard and screen-reader users get: primary first, as on main.
    const names = () => screen.getAllByRole("button").map((button) => button.getAttribute("aria-label") ?? button.textContent?.trim());
    expect(names()).toEqual(["Attack with None", "Attack with All"]);
    fireEvent.click(screen.getByRole("button", { name: "Attack with All" }), { detail: 1 });
    expect(names()).toEqual([expect.stringMatching(/^Confirm Attackers/), "Clear Attackers"]);
  });

  it("Cancel returns focus to a Confirm Attackers opener its activation never focused", () => {
    const wf = multiTargetAttackerPrompt();
    useGameStore.setState({
      gameState: { ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {} },
      waitingFor: wf,
      legalActions: [],
    });
    useUiStore.setState({ selectedAttackers: [100], blockerAssignments: new Map() });

    render(<ActionButton />);
    const confirm = screen.getByRole("button", { name: "Confirm Attackers (1)" });
    screen.getByRole("button", { name: "Clear Attackers" }).focus();
    expect(confirm).not.toHaveFocus();

    // fireEvent moves no focus, so this is Safari's unfocused pointer activation
    // (the button opens the picker but activeElement never reaches it).
    fireEvent.click(confirm);
    const dialog = screen.getByRole("dialog", { name: "Choose Attack Target" });
    expect(dialog).toHaveFocus();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog", { name: "Choose Attack Target" })).not.toBeInTheDocument();
    expect(confirm).toHaveFocus();
  });

  it("Cancel keeps focus where the player moved it", () => {
    const wf = multiTargetAttackerPrompt();
    useGameStore.setState({
      gameState: { ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {} },
      waitingFor: wf,
      legalActions: [],
    });
    useUiStore.setState({ selectedAttackers: [100], blockerAssignments: new Map() });

    render(<ActionButton />);
    fireEvent.click(screen.getByRole("button", { name: "Confirm Attackers (1)" }));
    const dialog = screen.getByRole("dialog", { name: "Choose Attack Target" });
    expect(dialog).toHaveFocus();

    const elsewhere = screen.getByRole("button", { name: "Clear Attackers" });
    elsewhere.focus();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    expect(elsewhere).toHaveFocus();
  });

  describe("the attack window keeps its targets when it closes", () => {
    const player = (data: number) => ({ type: "Player", data }) as const;
    const prompt = (over: Partial<Extract<WaitingFor, { type: "DeclareAttackers" }>["data"]> = {}): WaitingFor => ({
      type: "DeclareAttackers",
      data: { player: 0, valid_attacker_ids: [100, 101, 102], valid_attack_targets: [player(1), player(2)], ...over },
    });
    const setPrompt = (wf: WaitingFor, over: Partial<ReturnType<typeof useGameStore.getState>> = {}) =>
      act(() => useGameStore.setState({
        gameState: {
          ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {},
          players: buildPlayers([0, 1, 2]), seat_order: [0, 1, 2],
          objects: buildObjectMap(
            gameObjectFactory.creature().withId(100).named("Serra Angel").build(),
            gameObjectFactory.creature().withId(101).named("Grizzly Bears").build(),
            gameObjectFactory.creature().withId(102).named("Hill Giant").build(),
          ),
        },
        waitingFor: wf,
        legalActions: [],
        ...over,
      }));
    const click = (name: string | RegExp, nth = 0) => fireEvent.click(screen.getAllByRole("button", { name })[nth]);
    const open = () => click(/^Confirm Attackers/);
    /** Whether the named button can be pressed; undefined while it is not shown. */
    const enabled = (name: string) => {
      const button = screen.queryByRole<HTMLButtonElement>("button", { name });
      return button === null ? undefined : !button.disabled;
    };
    const isOpen = () => screen.queryByRole("dialog", { name: "Choose Attack Target" }) !== null;

    /** Attackers 100 and 101 sent to opponents 1 and 2, then Cancel. */
    const chooseAndCancel = () => {
      vi.mocked(dispatchAction).mockClear();
      setPrompt(prompt());
      render(<ActionButton />);
      act(() => useUiStore.getState().selectAllAttackers([100, 101]));
      open();
      click("Distribute");
      click("Even Split All");
      click("Cancel");
      expect(isOpen()).toBe(false);
    };

    it("opens again with them, and with a new attacker still to place", () => {
      chooseAndCancel();
      expect(useUiStore.getState().attackTargetAssignments.size).toBe(0);
      act(() => useUiStore.getState().toggleAttacker(102));
      open();
      expect(enabled("Assign 1 more")).toBe(false);
      click(/^Assign one to/, screen.getAllByRole("button", { name: /^Assign one to/ })
        .findIndex((button) => !(button as HTMLButtonElement).disabled));
      click("Declare 3 Attackers");
      const [action] = vi.mocked(dispatchAction).mock.calls[0];
      expect(action).toMatchObject({ type: "DeclareAttackers" });
      const attacks = new Map((action as { data: { attacks: [number, unknown][] } }).data.attacks);
      expect(attacks.get(100)).toEqual(player(1));
      expect(attacks.get(101)).toEqual(player(2));
      expect(attacks.has(102)).toBe(true);
    });

    it("keeps them when an attack is sent and the prompt stays up", () => {
      chooseAndCancel();
      open();
      expect(enabled("Declare 2 Attackers")).toBe(true);
      click("Declare 2 Attackers");
      expect(isOpen()).toBe(false);
      vi.mocked(dispatchAction).mockClear();
      open();
      click("Declare 2 Attackers");
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({
        type: "DeclareAttackers", data: { attacks: [[100, player(1)], [101, player(2)]] },
      });
    });

    it("keeps them across an equal copy of the same prompt", () => {
      chooseAndCancel();
      setPrompt(prompt());
      open();
      expect(enabled("Declare 2 Attackers")).toBe(true);
    });

    it("comes back on the tab it was closed on", () => {
      chooseAndCancel();
      open();
      click("Attack All");
      click("Cancel");
      open();
      expect(screen.queryByRole("button", { name: "Declare 2 Attackers" })).toBeNull();
      click("Distribute");
      expect(enabled("Declare 2 Attackers")).toBe(true);
    });

    it("opens as new after Reset, after Clear Attackers and for a creature that left the attack", () => {
      chooseAndCancel();
      act(() => { useUiStore.getState().toggleAttacker(101); useUiStore.getState().toggleAttacker(101); });
      open();
      expect(enabled("Assign 1 more")).toBe(false);
      click("Reset");
      click("Cancel");
      open();
      // Reset clears the targets, not the tab.
      expect(enabled("Assign 2 more")).toBe(false);
      click("Even Split All");
      click("Cancel");
      click("Clear Attackers");
      act(() => useUiStore.getState().selectAllAttackers([100, 101]));
      open();
      expect(screen.queryByRole("button", { name: "Declare 2 Attackers" })).toBeNull();
      click("Distribute");
      expect(enabled("Assign 2 more")).toBe(false);
    });

    it("drops the target of a creature taken out while the window is moved aside", () => {
      chooseAndCancel();
      open();
      click("Move dialog out of the way");
      act(() => useUiStore.getState().toggleAttacker(101));
      act(() => useUiStore.getState().toggleAttacker(101));
      expect(useUiStore.getState().attackTargetAssignments.get(100)).toEqual(player(1));
      expect(useUiStore.getState().attackTargetAssignments.get(101) ?? null).toBeNull();
    });

    it("stays open, and still keeps its targets, when only the decision's identity is renewed", () => {
      chooseAndCancel();
      open();
      const { rewindCount } = useGameStore.getState();
      try {
        setPrompt(prompt(), { rewindCount: rewindCount + 1 });
        expect(isOpen()).toBe(true);
        click("Cancel");
        open();
        expect(enabled("Declare 2 Attackers")).toBe(true);
      } finally {
        act(() => useGameStore.setState({ rewindCount }));
      }
    });

    it("goes with Clear Attackers when it was moved aside, and opens as new after it", () => {
      chooseAndCancel();
      open();
      click("Move dialog out of the way");
      click("Clear Attackers");
      expect(isOpen()).toBe(false);
      act(() => useUiStore.getState().selectAllAttackers([100, 101]));
      open();
      expect(screen.queryByRole("button", { name: /^Assign \d+ more$/ })).toBeNull();
    });

    it("drops only the target that is gone when an opponent leaves while it is open", () => {
      chooseAndCancel();
      open();
      setPrompt(prompt({ valid_attack_targets: [player(1), player(3)] }));
      expect(isOpen()).toBe(true);
      expect(enabled("Declare 2 Attackers")).toBeUndefined();
      expect(enabled("Assign 1 more")).toBe(false);
      expect(useUiStore.getState().attackTargetAssignments.get(100)).toEqual(player(1));
      expect(dispatchAction).not.toHaveBeenCalled();
    });

    it("takes out a chosen creature the engine no longer lists, and keeps the others with their targets", () => {
      chooseAndCancel();
      open();
      setPrompt(prompt({ valid_attacker_ids: [100, 102] }));
      expect(useUiStore.getState().selectedAttackers).toEqual([100]);
      expect(isOpen()).toBe(true);
      click("Declare 1 Attacker");
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareAttackers", data: { attacks: [[100, player(1)]] } });
    });

    it("drops an attacked planeswalker or battle that is gone, and keeps the other targets", () => {
      const walker = { type: "Planeswalker", data: 200 } as const, battle = { type: "Battle", data: 201 } as const;
      chooseAndCancel();
      setPrompt(prompt({ valid_attack_targets: [walker, battle, player(1)] }));
      act(() => useUiStore.getState().selectAllAttackers([100, 101, 102]));
      open();
      click("Distribute");
      click("Even Split All");
      const targets = () => [100, 101, 102].map((id) => useUiStore.getState().attackTargetAssignments.get(id) ?? null);
      const chosen = targets();
      expect(chosen).toEqual(expect.arrayContaining([walker, battle, player(1)]));
      setPrompt(prompt({ valid_attack_targets: [battle, player(1)] }));
      expect(targets()).toEqual(chosen.map((target) => (target?.type === "Planeswalker" ? null : target)));
      setPrompt(prompt({ valid_attack_targets: [player(1)] }));
      expect(targets()).toEqual(chosen.map((target) => (target?.type === "Player" ? target : null)));
      expect(isOpen()).toBe(true);
      expect(enabled("Assign 2 more")).toBe(false);
    });

    it("handles one departure that takes both a chosen creature and another one's target", () => {
      chooseAndCancel();
      open();
      // Opponent 1 owned creature 101 and was the target of creature 100.
      setPrompt(prompt({ valid_attacker_ids: [100, 102], valid_attack_targets: [player(2), player(3)] }));
      expect(useUiStore.getState().selectedAttackers).toEqual([100]);
      expect(enabled("Assign 1 more")).toBe(false);
      expect(isOpen()).toBe(true);
    });

    it("takes it out while the window is closed too, and closes when no chosen creature is left", () => {
      chooseAndCancel();
      setPrompt(prompt({ valid_attacker_ids: [100, 102] }));
      expect(screen.getByRole("button", { name: "Confirm Attackers (1)" })).toBeInTheDocument();
      open();
      expect(isOpen()).toBe(true);
      setPrompt(prompt({ valid_attacker_ids: [102] }));
      expect(useUiStore.getState().selectedAttackers).toEqual([]);
      expect(isOpen()).toBe(false);
      expect(dispatchAction).not.toHaveBeenCalled();
    });

    it("stays open with every target when another creature becomes able to attack", () => {
      chooseAndCancel();
      open();
      setPrompt(prompt({ valid_attacker_ids: [100, 101, 102, 103] }));
      expect(isOpen()).toBe(true);
      expect(enabled("Declare 2 Attackers")).toBe(true);
    });

    it("stays open with every target while the viewer's interaction comes and goes", () => {
      chooseAndCancel();
      open();
      const viewer = { canSubmit: true, authorizedSubmitters: [0], interactionIds: ["s.0.1"], opportunities: [] } as never;
      for (const viewerInteraction of [viewer, null, viewer]) {
        setPrompt(prompt(), { viewerInteraction });
        expect(isOpen()).toBe(true);
        expect(enabled("Declare 2 Attackers")).toBe(true);
      }
    });

    it("keeps the other target across Cancel after one attacker's own target is gone", () => {
      const both = [player(1), player(2)];
      chooseAndCancel();
      setPrompt(prompt({ valid_attack_targets_by_attacker: { 100: both, 101: both, 102: both } }));
      open();
      click("Distribute");
      click("Even Split All");
      setPrompt(prompt({ valid_attack_targets_by_attacker: { 100: both, 101: [player(1)], 102: both } }));
      expect(enabled("Assign 1 more")).toBe(false);
      click("Cancel");
      open();
      expect(enabled("Assign 1 more")).toBe(false);
      const kept = useUiStore.getState().attackTargetAssignments;
      expect(kept.get(100)).toEqual(player(1));
      expect(kept.get(101) ?? null).toBeNull();
    });

    it("stays open with every target when a teammate takes over the same declaration", () => {
      chooseAndCancel();
      // The team's attack, declared by a teammate's seat; this player may submit it too.
      const team = (seat: number, owners: number[]) => {
        const wf = prompt({ player: seat });
        act(() => useGameStore.setState(({ gameState }) => ({
          waitingFor: wf,
          gameState: {
            ...gameState!, waiting_for: wf, active_player: seat,
            derived: {
              ...gameState!.derived, unique_authorized_submitter: null,
              declare_attackers_decision_bindings: owners.map((owner) => ({ semantic_owner: owner, authorized_actor: owner })),
            },
          } as never,
        })));
      };
      team(3, [3, 4, 0]);
      act(() => useUiStore.getState().selectAllAttackers([100, 101]));
      open();
      click("Distribute");
      click("Even Split All");
      team(4, [4, 0]);
      expect(isOpen()).toBe(true);
      expect(enabled("Declare 2 Attackers")).toBe(true);
    });

    it("closes when the next declaration is another turn's", () => {
      chooseAndCancel();
      open();
      act(() => useGameStore.setState(({ gameState }) => ({ gameState: { ...gameState!, turn_number: gameState!.turn_number + 1 } })));
      expect(isOpen()).toBe(false);
    });

    it.each([
      { change: "a seat this player can't act for declares", wf: prompt({ player: 1 }), over: {} },
      { change: "another game starts", wf: prompt(), over: { gameSessionGeneration: 99 } },
    ])("closes when $change", ({ wf, over }) => {
      chooseAndCancel();
      open();
      const { gameSessionGeneration } = useGameStore.getState();
      try {
        setPrompt(wf, over);
        expect(isOpen()).toBe(false);
      } finally {
        act(() => useGameStore.setState({ gameSessionGeneration }));
      }
    });

    it("closes when the attack is no longer up", () => {
      chooseAndCancel();
      open();
      setPrompt(priorityPrompt());
      expect(isOpen()).toBe(false);
      setPrompt(prompt());
      expect(isOpen()).toBe(false);
      expect(dispatchAction).not.toHaveBeenCalled();
    });

    it.each([
      { change: "an undo", over: { rewindCount: 1 }, wf: prompt() },
      { change: "another game", over: { gameSessionGeneration: 99 }, wf: prompt() },
      { change: "a target that is gone", over: {}, wf: prompt({ valid_attack_targets: [player(1), player(3)] }) },
    ])("forgets them after $change", ({ over, wf }) => {
      chooseAndCancel();
      const { rewindCount, gameSessionGeneration } = useGameStore.getState();
      try {
        setPrompt(wf, over);
        open();
        expect(screen.queryByRole("button", { name: "Declare 2 Attackers" })).toBeNull();
        click("Distribute");
        expect(enabled("Assign 2 more")).toBe(false);
      } finally {
        act(() => useGameStore.setState({ rewindCount, gameSessionGeneration }));
      }
    });
  });

  it("keeps a selected attacker with empty engine support unsubmitted", () => {
    const target = { type: "Player", data: 1 } as const;
    const wf: WaitingFor = {
      type: "DeclareAttackers",
      data: {
        player: 0,
        valid_attacker_ids: [100, 101],
        valid_attack_targets: [target],
        valid_attack_targets_by_attacker: { "100": [target], "101": [] },
      },
    };
    useGameStore.setState({
      gameState: { ...createGameState(wf), phase: "DeclareAttackers", active_player: 0, auto_pass: {} },
      waitingFor: wf,
      legalActions: [],
    });
    useUiStore.setState({ selectedAttackers: [100, 101], blockerAssignments: new Map() });
    vi.mocked(dispatchAction).mockClear();

    render(<ActionButton />);
    fireEvent.click(screen.getByRole("button", { name: "Confirm Attackers (2)" }));

    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
    expect(screen.getByText("No shared target — switch to Distribute to aim each attacker.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Distribute" }));
    expect(screen.getByRole("button", { name: "Assign 2 more" })).toBeDisabled();
  });

  it("does not client-gate Block with None on an unassigned must-block creature", () => {
    const wf: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [100],
        valid_block_targets: { "100": [200] },
        blocker_constraints: { "100": { kind: "MustBlock" } },
      },
    };
    useGameStore.setState({ gameState: createGameState(wf), waitingFor: wf, legalActions: [] });
    useUiStore.setState({ selectedAttackers: [], blockerAssignments: new Map() });

    render(<ActionButton />);
    expect(screen.getByRole("button", { name: "Block with None" })).toBeEnabled();
  });

  it("submits every selected blocker pair without client-side requirement gating", () => {
    const wf: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [100],
        valid_block_targets: { "100": [200, 201] },
        block_capacities: { "100": 2 },
        blocker_constraints: { "100": { kind: "MustBlock" } },
      },
    };
    useGameStore.setState({ gameState: createGameState(wf), waitingFor: wf, legalActions: [] });
    useUiStore.setState({
      selectedAttackers: [],
      blockerAssignments: new Map([[100, new Set([200, 201])]]),
    });
    seedBlockRooms({ 100: [2, 1] });

    render(<ActionButton />);
    const confirm = screen.getByRole("button", { name: "Confirm Blockers (2)" });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledWith({
      type: "DeclareBlockers",
      data: { assignments: [[100, 200], [100, 201]] },
    });
  });

  // The engine's own identity for a blocker decision is its interaction id, bound
  // in the same snapshot as the prompt (the server rotates it on an approved
  // takeback). Two byte-equal prompts with different ids are different decisions.
  function viewAt(interactionId: string) {
    return {
      canSubmit: true,
      authorizedSubmitters: [0],
      opportunities: [],
      interactionIds: [interactionId],
    } as never;
  }

  function installPrompt(interactionId: string) {
    const next = blockerPrompt();
    act(() => {
      useGameStore.setState({
        gameState: createGameState(next),
        waitingFor: next,
        viewerInteraction: viewAt(interactionId),
      });
    });
  }

  it("keeps the picked blocker and every staged edge across an equal re-issue of the same decision", () => {
    useGameStore.setState({ viewerInteraction: viewAt("s.1.1") });
    seedBlockRooms({ 100: [1] });
    render(<ActionButton />);

    act(() => useUiStore.getState().combatClickHandler?.(100));
    act(() => useUiStore.getState().combatClickHandler?.(200));
    expect(useUiStore.getState().pendingBlocker).toBe(100);
    expect(screen.getByRole("button", { name: "Confirm Blockers (1)" })).toBeEnabled();

    // A new, equal prompt object with the same engine interaction id: the same
    // decision, so nothing the player picked is lost.
    installPrompt("s.1.1");

    expect(useUiStore.getState().pendingBlocker).toBe(100);
    expect(screen.getByText("Select the attacker this blocker should defend against")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Confirm Blockers (1)" })).toBeEnabled();
  });

  it("places the block prompt again while the rail is dragged, before the drop", async () => {
    let railTop = 0;
    const rect = vi.spyOn(Element.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: Element) {
        return this.matches("[data-block-prompt]") ? new DOMRect(10, 0, 200, 40) : new DOMRect(10, railTop, 200, 100);
      });
    try {
      render(<div data-flex-zone="actionRail"><ActionButton /></div>);
      act(() => useUiStore.getState().combatClickHandler?.(100));
      const prompt = document.querySelector<HTMLElement>("[data-block-prompt]")!;
      Object.defineProperties(prompt, { offsetParent: { value: prompt.parentElement }, offsetWidth: { value: 200 } });
      // The frame after the render places it; from there on only the drag can.
      await waitFor(() => expect(prompt.style.top).toBe("100%"));

      railTop = 600;
      prompt.closest<HTMLElement>("[data-flex-zone]")!.style.transform = "translateY(600px)";
      await waitFor(() => expect(prompt.style.top).toBe(""));
    } finally {
      rect.mockRestore();
    }
  });

  it("drops the old draft and refuses its Confirm the moment an equal restored decision arrives, before any takeback notice", () => {
    vi.mocked(dispatchAction).mockClear();
    useGameStore.setState({ viewerInteraction: viewAt("s.1.1") });
    const oldOffer = seedBlockRooms({ 100: [1] });
    render(<ActionButton />);

    act(() => useUiStore.getState().combatClickHandler?.(100));
    act(() => useUiStore.getState().combatClickHandler?.(200));
    const staged = useUiStore.getState().blockerAssignments;
    expect(screen.getByRole("button", { name: "Confirm Blockers (1)" })).toBeEnabled();
    expect(canSubmitBlockDraft(oldOffer, staged)).toBe(true);

    // The restored StateUpdate: byte-equal prompt, a rotated interaction id, and
    // the takeback notice (which bumps `rewindCount`) still withheld.
    const rewindBefore = useGameStore.getState().rewindCount;
    installPrompt("t.9.1");
    expect(useGameStore.getState().rewindCount).toBe(rewindBefore);

    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
    expect(screen.queryByText("Select the attacker this blocker should defend against")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Confirm Blockers (1)" })).not.toBeInTheDocument();
    expect(canSubmitBlockDraft(oldOffer, staged)).toBe(false);
    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
  });

  // The engine's own decision identity decides what is "the same decision"
  // (`rebind_interaction_slots_after_action`). A 3+-seat concede keeps the prompt byte-equal but
  // is a new decision to the engine, so its ids rotate (a hand reorder and arming Pass turn do
  // not at a declaration: the engine's
  // `a_hand_reorder_at_the_blocker_prompt_keeps_the_decision_id_for_either_seat` and
  // `arming_pass_turn_at_the_blocker_prompt_keeps_the_decision_id`). This pins that the draft
  // restarts under a rotated id and that the restarted draft works.
  it("restarts the draft, and the new draft works, when the engine rotates the id over an equal prompt", () => {
    useGameStore.setState({ viewerInteraction: viewAt("s.1.1") });
    seedBlockRooms({ 100: [1] });
    render(<ActionButton />);

    act(() => useUiStore.getState().combatClickHandler?.(100));
    act(() => useUiStore.getState().combatClickHandler?.(200));
    expect(screen.queryByRole("button", { name: "Confirm Blockers (1)" })).toBeEnabled();

    installPrompt("s.1.2");

    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
    expect(screen.queryByRole("button", { name: "Confirm Blockers (1)" })).not.toBeInTheDocument();

    // The same blocker can be picked and staged again under the new id.
    act(() => useUiStore.getState().combatClickHandler?.(100));
    act(() => useUiStore.getState().combatClickHandler?.(200));
    expect(screen.queryByRole("button", { name: "Confirm Blockers (1)" })).toBeEnabled();
  });

  it("does not carry an armed Block with None across to the restored decision", () => {
    vi.mocked(dispatchAction).mockClear();
    useGameStore.setState({ viewerInteraction: viewAt("s.1.1") });
    seedBlockRooms({ 100: [1] });
    render(<ActionButton />);

    // First tap arms the skip on the old decision.
    fireEvent.click(screen.getByRole("button", { name: "Block with None" }));
    expect(screen.queryByRole("button", { name: "Block with None" })).not.toBeInTheDocument();

    // An equal restored decision under a new id replaces it: the arm is dropped, so the first tap
    // on the restored board arms again instead of sending an empty declaration.
    installPrompt("t.9.1");
    expect(screen.queryByRole("button", { name: "Block with None" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Block with None" }));

    expect(vi.mocked(dispatchAction)).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Block with None" })).not.toBeInTheDocument();
  });

  it("clears a pending blocker when the engine supplies a different declaration prompt", () => {
    render(<ActionButton />);

    act(() => useUiStore.getState().combatClickHandler?.(100));
    expect(useUiStore.getState().pendingBlocker).toBe(100);

    const nextPrompt: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [100],
        valid_block_targets: { "100": [200, 201] },
        block_capacities: { "100": 1 },
        block_draft_rooms: { "100": [2, 1] },
      },
    };
    act(() => {
      useGameStore.setState({
        gameState: createGameState(nextPrompt),
        waitingFor: nextPrompt,
      });
    });

    expect(screen.queryByText("Select the attacker this blocker should defend against")).not.toBeInTheDocument();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("Reset Blocks also drops a pending blocker", () => {
    render(<ActionButton />);

    act(() => useUiStore.getState().combatClickHandler?.(100));
    act(() => useUiStore.getState().combatClickHandler?.(200));
    expect(screen.getByText("Select the attacker this blocker should defend against")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reset Blocks" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Reset Blocks" }));

    expect(screen.queryByText("Select the attacker this blocker should defend against")).not.toBeInTheDocument();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
  });

  it("stages a second block only where the engine's rooms allow it, by click", () => {
    // Grizzly Bears (100) blocks one creature; Foriysian Brigade (101) blocks two.
    // Three Grizzly Bears (200-202) attack.
    const wf: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [100, 101],
        valid_block_targets: { "100": [200, 201, 202], "101": [200, 201, 202] },
        block_capacities: { "100": 1, "101": 2 },
      },
    };
    useGameStore.setState({ gameState: createGameState(wf), waitingFor: wf, legalActions: [] });
    seedBlockRooms({ 100: [1], 101: [2, 1] });
    render(<ActionButton />);
    const click = (id: number) => act(() => useUiStore.getState().combatClickHandler?.(id));
    const staged = () => [...useUiStore.getState().blockerAssignments.entries()]
      .map(([blocker, attackers]) => [blocker, [...attackers].sort()]);

    click(100);
    click(200);
    click(201);
    expect(staged()).toEqual([[100, [200]]]);
    expect(screen.getByRole("button", { name: "Confirm Blockers (1)" })).toBeInTheDocument();

    // Removing the held edge frees the slot for another attacker.
    click(200);
    click(201);
    expect(staged()).toEqual([[100, [201]]]);

    click(101);
    click(200);
    click(202);
    click(201);
    expect(staged()).toEqual([[100, [201]], [101, [200, 202]]]);
    expect(screen.getByRole("button", { name: "Confirm Blockers (3)" })).toBeInTheDocument();
  });

  it("stages and completes the required Taunting Elf block from the prompt's own rooms while the second engine never answers", () => {
    // Taunting Elf (200: "All creatures able to block this creature do so.") and Savannah Lions (201)
    // attack; the only blocker is Grizzly Bears (100), who may block one creature.
    const wf: WaitingFor = {
      type: "DeclareBlockers",
      data: {
        player: 0,
        valid_blocker_ids: [100],
        valid_block_targets: { "100": [200, 201] },
        block_capacities: { "100": 1 },
        block_draft_rooms: { "100": [1] },
        must_be_blocked_targets: { "100": [200] },
      },
    };
    useUiStore.setState({ blockOffer: null, blockerAssignments: new Map() });
    useGameStore.setState({ gameState: createGameState(wf), waitingFor: wf, legalActions: [] });
    render(<ActionButton />);
    const click = (id: number) => act(() => useUiStore.getState().combatClickHandler?.(id));

    // The very first click lands: there is nothing to wait for.
    click(100);
    click(200);
    click(201);

    expect(queryMock).not.toHaveBeenCalled();
    expect([...(useUiStore.getState().blockerAssignments.get(100) ?? [])]).toEqual([200]);
    vi.mocked(dispatchAction).mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));
    expect(dispatchAction).toHaveBeenCalledWith({ type: "DeclareBlockers", data: { assignments: [[100, 200]] } });
  });

  it("never submits a staged set that exceeds the engine's rooms, whoever wrote it", () => {
    const wf: WaitingFor = {
      type: "DeclareBlockers",
      data: { player: 0, valid_blocker_ids: [100], valid_block_targets: { "100": [200, 201] }, block_capacities: { "100": 1 } },
    };
    useGameStore.setState({ gameState: createGameState(wf), waitingFor: wf, legalActions: [] });
    seedBlockRooms({ 100: [1] });
    // A writer that bypasses the guarded mutators: Grizzly Bears (100) can block one creature.
    useUiStore.setState({ blockerAssignments: new Map([[100, new Set([200, 201])]]) });
    render(<ActionButton />);
    vi.mocked(dispatchAction).mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (2)" }));
    expect(dispatchAction).not.toHaveBeenCalled();

    act(() => useUiStore.setState({ blockerAssignments: new Map([[100, new Set([200])]]) }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }));
    expect(dispatchAction).toHaveBeenCalledWith({ type: "DeclareBlockers", data: { assignments: [[100, 200]] } });
  });

  it("opens no draft for a prompt that publishes no rooms, and Block with None still submits", () => {
    const wf = blockerPrompt();
    delete (wf as { data: { block_draft_rooms?: unknown } }).data.block_draft_rooms;
    useUiStore.setState({ blockOffer: null, blockerAssignments: new Map() });
    useGameStore.setState({ gameState: createGameState(wf), waitingFor: wf, legalActions: [] });
    render(<ActionButton />);

    act(() => useUiStore.getState().combatClickHandler?.(100));
    act(() => useUiStore.getState().combatClickHandler?.(200));

    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(useUiStore.getState().blockerAssignments.size).toBe(0);
    expect(screen.queryByRole("button", { name: /Confirm Blockers/ })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Block with None" })).toBeEnabled();
  });

  it("shows blocker controls when turn decision controller differs from blocking player (issue #1199)", () => {
    useGameStore.setState({
      gameMode: "online",
      gameState: createGameState(blockerPrompt()),
      waitingFor: blockerPrompt(),
      legalActions: [],
    });
    useGameStore.setState((state) => ({
      gameState: state.gameState
        ? {
            ...state.gameState,
            turn_decision_controller: 1,
            active_player: 0,
          }
        : state.gameState,
    }));
    useMultiplayerStore.setState({ activePlayerId: 1, actionPending: false });

    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Block with None" })).toBeInTheDocument();
  });

  describe("priority attention", () => {
    beforeEach(() => {
      usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 0 });
      usePreferencesStore.setState({ priorityAlertVisual: true });
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
      useGameStore.setState({
        gameMode: "online",
        gameState: {
          ...createGameState(priorityPrompt()),
          phase: "PreCombatMain",
          active_player: 0,
          turn_decision_controller: 0,
          auto_pass: {},
        },
        waitingFor: priorityPrompt(),
      });
    });

    afterEach(() => {
      usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 0 });
      usePreferencesStore.setState({ priorityAlertVisual: initialVisualPreference });
    });

    it.each(["empty", "stack"] as const)("cues only the primary %s-stack action and tracks alert state", (stackMode) => {
      if (stackMode === "stack") {
        useGameStore.setState((state) => ({
          gameState: { ...state.gameState!, stack: [spellStackEntry()] },
        }));
      } else {
        // The engine names where an empty-stack pass leads; the button only renders it.
        useGameStore.setState((state) => ({
          gameState: {
            ...state.gameState!,
            derived: {
              ...state.gameState!.derived,
              pass_destination: { type: "Step", data: "BeginCombat" },
            },
          },
        }));
      }
      render(<ActionButton />);
      const primary = screen.getByRole("button", { name: stackMode === "stack" ? "Resolve" : "Go to Combat" });
      const secondary = screen.getByRole("button", { name: stackMode === "stack" ? "Resolve all" : "End turn" });
      expect(primary).not.toHaveClass("priority-attention-glow");

      act(() => usePriorityAttentionStore.getState().publish({ cue: "announced", chimeCount: 1 }));
      expect(primary).toHaveClass("priority-attention-glow");
      expect(primary).not.toHaveClass("priority-attention-glow-escalated");
      expect(secondary).not.toHaveClass("priority-attention-glow");

      act(() => usePriorityAttentionStore.getState().publish({ cue: "reminded", chimeCount: 1 }));
      expect(primary).toHaveClass("priority-attention-glow", "priority-attention-glow-escalated");
      expect(secondary).not.toHaveClass("priority-attention-glow");

      act(() => usePreferencesStore.getState().setPriorityAlertVisual(false));
      expect(primary).not.toHaveClass("priority-attention-glow");
      expect(primary).not.toHaveClass("priority-attention-glow-escalated");

      act(() => usePreferencesStore.getState().setPriorityAlertVisual(true));
      expect(primary).toHaveClass("priority-attention-glow", "priority-attention-glow-escalated");

      act(() => usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 1 }));
      expect(primary).not.toHaveClass("priority-attention-glow");
      expect(primary).not.toHaveClass("priority-attention-glow-escalated");
    });
  });

  describe("the stack's pass control follows the engine's pass offer", () => {
    function stackWindow(derived: Record<string, unknown>) {
      vi.mocked(dispatchAction).mockClear();
      useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
      useGameStore.setState({
        gameMode: "online",
        gameState: {
          ...createGameState(priorityPrompt()),
          phase: "PreCombatMain",
          active_player: 0,
          turn_decision_controller: 0,
          auto_pass: {},
          stack: [spellStackEntry(1)],
          derived,
        } as GameState,
        waitingFor: priorityPrompt(),
      });
    }

    it("disables Resolve while the engine withholds the pass", () => {
      stackWindow({ pass_destination: null, pass_submission: null });
      render(<ActionButton />);

      const resolve = screen.getByRole("button", { name: "Resolve" });
      expect(resolve).toBeDisabled();
      fireEvent.click(resolve);
      expect(dispatchAction).not.toHaveBeenCalled();
    });

    it("enables Resolve for a live engine offer and sends the pass", () => {
      stackWindow({ ...buildPassOffer({ type: "Resolve" }) });
      render(<ActionButton />);

      const resolve = screen.getByRole("button", { name: "Resolve" });
      expect(resolve).toBeEnabled();
      fireEvent.click(resolve);
      expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
    });
  });

  describe("turning corner motion off", () => {
    function fakeAnimations() {
      const created: { cancel: Mock }[] = [];
      const animate = vi.spyOn(Element.prototype, "animate").mockImplementation(() => {
        const cancel = vi.fn();
        created.push({ cancel });
        return {
          playState: "running",
          cancel,
          finished: new Promise<Animation>(() => {}),
          effect: {
            getComputedTiming: () => ({ progress: 0.75 }),
            getKeyframes: () => [{ opacity: 0 }, { opacity: 1 }],
          },
        } as unknown as Animation;
      });
      return { animate, created };
    }

    it("cancels running entries and reveals when speed turns off without a button change", () => {
      const speed = usePreferencesStore.getState().animationSpeedMultiplier;
      const pace = useAnimationStore.getState().pace;
      const { animate, created } = fakeAnimations();
      try {
        useAnimationStore.setState({ pace: null });
        usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
        const waitingFor = priorityPrompt();
        const base = createGameState(waitingFor);
        useGameStore.setState({
          gameState: { ...base, phase: "PreCombatMain", active_player: 0, auto_pass: {}, stack: [] },
          waitingFor,
          legalActions: [],
        });
        render(<ActionButton />);
        created.length = 0;
        act(() => {
          useGameStore.setState((state) => ({
            gameState: { ...state.gameState!, stack: [spellStackEntry()] },
          }));
        });
        expect(created.length).toBeGreaterThan(0);
        expect(created.every(({ cancel }) => cancel.mock.calls.length === 0)).toBe(true);
        act(() => {
          usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
        });
        expect(created.every(({ cancel }) => cancel.mock.calls.length > 0)).toBe(true);
      } finally {
        animate.mockRestore();
        usePreferencesStore.setState({ animationSpeedMultiplier: speed });
        useAnimationStore.setState({ pace });
      }
    });

    it("drops fading pictures and stops their motion when speed turns off without a button change", () => {
      const speed = usePreferencesStore.getState().animationSpeedMultiplier;
      const pace = useAnimationStore.getState().pace;
      const { animate, created } = fakeAnimations();
      try {
        useAnimationStore.setState({ pace: null });
        usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
        const waitingFor = priorityPrompt();
        const base = createGameState(waitingFor);
        useGameStore.setState({
          gameState: { ...base, phase: "PreCombatMain", active_player: 0, auto_pass: {}, stack: [spellStackEntry()] },
          waitingFor,
          legalActions: [],
        });
        render(<ActionButton />);
        created.length = 0;
        act(() => {
          useGameStore.setState((state) => ({
            gameState: { ...state.gameState!, stack: [] },
          }));
        });
        expect(created.length).toBeGreaterThan(0);
        expect(document.querySelector(".corner-action-fading")).not.toBeNull();
        expect(created.every(({ cancel }) => cancel.mock.calls.length === 0)).toBe(true);
        act(() => {
          usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
        });
        expect(document.querySelector(".corner-action-fading")).toBeNull();
        expect(created.every(({ cancel }) => cancel.mock.calls.length > 0)).toBe(true);
      } finally {
        animate.mockRestore();
        usePreferencesStore.setState({ animationSpeedMultiplier: speed });
        useAnimationStore.setState({ pace });
      }
    });

    it("drops fading pictures and stops their motion when the system turns on reduced motion", () => {
      const speed = usePreferencesStore.getState().animationSpeedMultiplier;
      const pace = useAnimationStore.getState().pace;
      const { animate, created } = fakeAnimations();
      const original = window.matchMedia;
      let reduced = false;
      const listeners = new Set<() => void>();
      window.matchMedia = ((query: string) => ({
        get matches() { return reduced && query.includes("reduce"); },
        media: query,
        addEventListener: (_: string, listener: () => void) => listeners.add(listener),
        removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
      })) as unknown as typeof window.matchMedia;
      try {
        useAnimationStore.setState({ pace: null });
        usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
        const waitingFor = priorityPrompt();
        const base = createGameState(waitingFor);
        useGameStore.setState({
          gameState: { ...base, phase: "PreCombatMain", active_player: 0, auto_pass: {}, stack: [spellStackEntry()] },
          waitingFor,
          legalActions: [],
        });
        render(<ActionButton />);
        created.length = 0;
        act(() => {
          useGameStore.setState((state) => ({
            gameState: { ...state.gameState!, stack: [] },
          }));
        });
        expect(document.querySelector(".corner-action-fading")).not.toBeNull();
        expect(created.every(({ cancel }) => cancel.mock.calls.length === 0)).toBe(true);
        act(() => {
          reduced = true;
          for (const listener of listeners) listener();
        });
        expect(document.querySelector(".corner-action-fading")).toBeNull();
        expect(created.every(({ cancel }) => cancel.mock.calls.length > 0)).toBe(true);
      } finally {
        window.matchMedia = original;
        animate.mockRestore();
        usePreferencesStore.setState({ animationSpeedMultiplier: speed });
        useAnimationStore.setState({ pace });
      }
    });
  });
});
