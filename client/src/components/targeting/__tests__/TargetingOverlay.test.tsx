import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

import type { CopyRetargetKeepControl, GameState } from "../../../adapter/types.ts";
import { buildGameObject, buildGameObjectWithCoreTypes, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildPendingCast,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
  buildTriggerTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { TARGET_NOUN_SLUG, TargetingOverlay } from "../TargetingOverlay.tsx";
import enGame from "../../../i18n/locales/en/game.json";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";

const cancelDispatch = vi.hoisted(() => vi.fn());

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => cancelDispatch,
}));

function mockDescriptionOverflow(overflowing: boolean): void {
  vi.spyOn(HTMLDivElement.prototype, "clientWidth", "get").mockReturnValue(100);
  vi.spyOn(HTMLDivElement.prototype, "scrollWidth", "get").mockReturnValue(overflowing ? 120 : 100);
}

function createGameState(overrides: Partial<GameState> = {}): GameState {
  return buildGameState({
    waiting_for: buildTriggerTargetSelectionWaitingFor({
      data: {
        player: 0,
        target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }] })],
        selection: buildTargetSelectionProgress({
          current_legal_targets: [{ Player: 1 }],
        }),
      },
    }),
    // The overlay names the offer from the engine's CR 115.1 classification and
    // infers nothing, so every fixture must supply one. This default matches the
    // player-only offer above; `...overrides` is a SHALLOW spread, so a test
    // passing its own `derived` replaces this wholly.
    derived: { current_target_kind: { type: "Players" } },
    ...overrides,
  });
}

describe("TargetingOverlay", () => {
  beforeEach(() => {
    cancelDispatch.mockClear();
    cancelDispatch.mockResolvedValue(undefined);
    act(() => {
      // `playerNames` is reset too: the overlay's player-target controls label
      // themselves from it, so a name left behind by another suite would change
      // the button text under these tests.
      useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map() });
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  // This inverts a shipped decision. The overlay used to render NO player target
  // controls, leaving the PlayerHud/OpponentHud seat glow as the only way to
  // commit one — so a player asked for a player target had nothing to click
  // inside the overlay and no statement of where to click. The seat glow stays
  // as an equivalent second path; this asserts the overlay path exists.
  it("commits a legal player target in one click from the overlay", () => {
    const dispatch = vi.fn().mockResolvedValue([]);

    act(() => {
      useGameStore.setState({
        gameState: createGameState(),
        waitingFor: createGameState().waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("a player")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Choose: Opp 2" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Player: 1 } },
    });
  });

  it("keeps Ward's blight instruction and names the spell the payment protects", () => {
    const creature = buildGameObjectWithCoreTypes(["Creature"], { id: 10, zone: "Battlefield" });
    const bolt = buildGameObjectWithCoreTypes(["Instant"], { id: 20, zone: "Stack", name: "Lightning Bolt" });
    const auntie = buildGameObjectWithCoreTypes(["Creature"], {
      id: 30,
      zone: "Battlefield",
      name: "Auntie Ool, Cursewretch",
    });
    const gameState = createGameState({
      objects: buildObjectMap(creature, bolt, auntie),
      battlefield: [10, 30],
      waiting_for: {
        type: "UnlessBlightChoice",
        data: {
          player: 0,
          counters: 2,
          creatures: [10],
          cost: { type: "Blight", count: 2 },
          pending_effect: { source_id: 30, targets: [] },
          trigger_event: { type: "BecomesTarget", data: { target: { Object: 30 }, source_id: 20 } },
          remaining: [],
          affected_object: 20,
        },
      },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("Put 2 -1/-1 counters on a creature you control")).toBeInTheDocument();
    expect(screen.getByText("Pay to protect Lightning Bolt")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Don’t Pay" })).toBeInTheDocument();
  });

  it("uses the native keep-tapped skip action for an untap decision", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const permanent = buildGameObject({ id: 10, zone: "Battlefield", tapped: true });
    const gameState = createGameState({
      objects: buildObjectMap(permanent),
      battlefield: [10],
      waiting_for: { type: "UntapChoice", data: { player: 0, candidates: [10] } },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Keep tapped" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseUntap",
      data: { object_id: 10, untap: false },
    });
  });

  it("labels an 'of an opponent's choice' slot for the announcing viewer", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    // CR 601.2c: the engine routes the prompt to the slot's announcer, who is the
    // local viewer of this overlay — so `chooser` equals the local player. The
    // hint must still render (the prior `chooser !== localPlayerId` guard hid it).
    const gameState = createGameState({
      waiting_for: {
        type: "TargetSelection",
        data: {
          player: 0,
          pending_cast: {
            object_id: 5,
            card_id: 10,
            ability: { targets: [] },
            cost: { type: "NoCost" },
          },
          target_slots: [
            { legal_targets: [{ Player: 1 }], optional: false, chooser: 0 },
          ],
          selection: {
            current_slot: 0,
            current_legal_targets: [{ Player: 1 }],
          },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("(opponent's choice)")).toBeInTheDocument();
  });

  it("dispatches null target when the active engine slot is optional and skipped", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "TargetSelection",
        data: {
          player: 0,
          pending_cast: buildPendingCast({ object_id: 5, card_id: 10 }),
          target_slots: [buildTargetSelectionSlot({ optional: true })],
          selection: buildTargetSelectionProgress(),
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Skip" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: null },
    });
  });

  it("allows cancelling tap-creatures spell costs", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 7,
          name: "Memnite",
        }),
      ),
      waiting_for: {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "TapCreatures", mode: "VariableX" },
          choices: [7],
          count: 1,
          min_count: 0,
          resume: {
            type: "Spell",
            Spell: {
              object_id: 5,
              card_id: 10,
              ability: { targets: [] },
              cost: { type: "NoCost" },
            },
          },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("confirms selected creatures for mana ability costs", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Land"], {
          id: 4,
          name: "Holdout Settlement",
        }),
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 7,
          name: "Memnite",
        }),
      ),
      waiting_for: {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "TapCreatures", mode: "VariableX" },
          choices: [7],
          count: 1,
          min_count: 0,
          resume: {
            type: "ManaAbility",
            ManaAbility: {
              player: 0,
              source_id: 4,
              ability_index: 1,
              resume: "Priority",
            },
          },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    act(() => {
      useUiStore.setState({ selectedCardIds: [7] });
    });

    // min_count: 0 makes this a legal [0,1] range, not an exact-1 requirement
    // (the same min_count-honoring fix this file's other new test covers) —
    // the generic range-count confirm label renders here, not "Confirm Tap".
    fireEvent.click(screen.getByRole("button", { name: "Confirm (1/1)" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [7] },
    });
  });

  it("confirms an X-style tap cost paid below the maximum eligible count", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], { id: 7, name: "Memnite" }),
        buildGameObjectWithCoreTypes(["Creature"], { id: 8, name: "Ornithopter" }),
        buildGameObjectWithCoreTypes(["Creature"], { id: 9, name: "Phyrexian Walker" }),
      ),
      waiting_for: {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "TapCreatures", mode: "VariableX" },
          choices: [7, 8, 9],
          // The engine offers X = 1..3 here; paying X = 1 must be confirmable.
          count: 3,
          min_count: 1,
          resume: { type: "Resolution" },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    act(() => {
      useUiStore.setState({ selectedCardIds: [7] });
    });

    const confirm = screen.getByRole("button", { name: "Confirm (1/3)" });
    expect(confirm).not.toBeDisabled();

    fireEvent.click(confirm);

    expect(dispatch).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [7] },
    });
  });

  it("gates an aggregate TapCreatures PayCost and submits SelectCards on a qualifying subset", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], { id: 7, name: "Memnite", power: 1 }),
        buildGameObjectWithCoreTypes(["Creature"], { id: 8, name: "Ornithopter", power: 1 }),
      ),
      waiting_for: {
        type: "PayCost",
        data: {
          player: 0,
          kind: {
            type: "TapCreatures",
            mode: { Aggregate: { stat: "TotalPower", comparator: "GE", value: 2 } },
          },
          choices: [7, 8],
          count: 2,
          min_count: 0,
          resume: { type: "Resolution" },
        },
      },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch });
    });

    render(<TargetingOverlay />);

    // Below threshold: one 1-power creature selected, but the cost needs 2.
    act(() => {
      useUiStore.setState({ selectedCardIds: [7] });
    });
    expect(screen.getByRole("button", { name: "Confirm (1/2 power)" })).toBeDisabled();

    // Qualifying subset: both creatures selected, total power 2.
    act(() => {
      useUiStore.setState({ selectedCardIds: [7, 8] });
    });
    const aggregateConfirm = screen.getByRole("button", { name: "Confirm (2/2 power)" });
    expect(aggregateConfirm).not.toBeDisabled();

    fireEvent.click(aggregateConfirm);

    expect(dispatch).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [7, 8] },
    });
  });

  it("confirms aggregate-power board choices when the selected power is high enough", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Artifact"], {
          id: 20,
          name: "Vehicle",
        }),
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Pilot One",
          power: 2,
        }),
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 22,
          name: "Pilot Two",
          power: 3,
        }),
      ),
      waiting_for: {
        type: "CrewVehicle",
        data: {
          player: 0,
          vehicle_id: 20,
          crew_power: 4,
          eligible_creatures: [21, 22],
          contributions: [2, 3],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    act(() => {
      useUiStore.setState({ selectedCardIds: [21, 22] });
    });

    fireEvent.click(screen.getByRole("button", { name: "Confirm (5/4 power)" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "CrewVehicle",
      data: { vehicle_id: 20, creature_ids: [21, 22] },
    });
  });

  it("labels an up-to keep with nothing selected as a confirm, not a skip", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Keeper One",
        }),
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 22,
          name: "Keeper Two",
        }),
      ),
      waiting_for: {
        type: "KeepExactPermanentsChoice",
        data: {
          player: 0,
          target_player: 0,
          eligible: [21, 22],
          required_count: 2,
          minimum_count: 0,
          source_id: 50,
          remaining_players: [],
          all_kept: [],
          scoped_players: [0],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByRole("button", { name: "Confirm (0/2)" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Skip" })).toBeNull();
  });

  it("still labels a non-keep optional range with nothing selected as a skip", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Land"], {
          id: 21,
          name: "Tapped Land",
          tapped: true,
        }),
      ),
      waiting_for: {
        type: "ChooseUntapSubset",
        data: { player: 0, group: [21], max: 1 },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByRole("button", { name: "Skip" })).toBeTruthy();
  });

  it("cancels crew selection back to priority", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Artifact"], {
          id: 20,
          name: "Vehicle",
        }),
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Pilot One",
          power: 2,
        }),
      ),
      waiting_for: {
        type: "CrewVehicle",
        data: {
          player: 0,
          vehicle_id: 20,
          crew_power: 2,
          eligible_creatures: [21],
          contributions: [2],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" as const }],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("informs the player when the target slot is a spell on the stack", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const stackSpellTarget = buildGameObjectWithCoreTypes(["Instant"], {
      id: 8,
      card_id: 8,
      name: "Lightning Bolt",
      zone: "Stack",
    });

    const counterspell = buildGameObjectWithCoreTypes(["Instant"], {
      id: 9,
      card_id: 9,
      name: "Counterspell",
      zone: "Stack",
    });

    const gameState = createGameState({
      objects: buildObjectMap(stackSpellTarget, counterspell),
      waiting_for: buildTargetSelectionWaitingFor({
        data: {
          player: 0,
          pending_cast: buildPendingCast({ object_id: 9, card_id: 9 }),
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: 8 }] })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 8 }] }),
        },
      }),
      // CR 112.1: a card on the stack is a spell, not a permanent. The engine
      // classifies it; the overlay only names what it was told.
      derived: { current_target_kind: { type: "Objects", data: { category: "Spell" } } },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("a spell")).toBeInTheDocument();
  });

  it("informs the player when the target slot is up to one nonland permanent", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const nonLandTarget = buildGameObject({
      id: 7,
      card_id: 7,
      name: "Nonland Artifact",
    });

    const sourceObject = buildGameObject({
      id: 9,
      name: "Deceit",
    });

    const gameState = createGameState({
      objects: buildObjectMap(nonLandTarget, sourceObject),
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: 7 }], optional: true })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 7 }] }),
          source_id: 9,
        },
      }),
      // "up to one" comes from the slot being optional, not from the kind.
      derived: {
        current_target_kind: { type: "Objects", data: { category: "NonlandPermanent" } },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("up to one nonland permanent")).toBeInTheDocument();
  });

  it.each([
    { targetCount: 1, action: { type: "ChooseTarget", data: { target: null } } },
    { targetCount: 2, action: { type: "ChooseTarget", data: { target: null } } },
    { targetCount: 1, action: { type: "KeepAllCopyTargets" } },
  ] satisfies { targetCount: number; action: CopyRetargetKeepControl["action"] }[])(
    "renders the supplied final-slot keep ($targetCount total, $action.type)",
    ({ targetCount, action }) => {
      const dispatch = vi.fn().mockResolvedValue([]);
      const gameState = createGameState({
        waiting_for: {
          type: "CopyRetarget",
          data: {
            player: 0,
            copy_id: 233,
            target_slots: Array.from({ length: targetCount }, (_, index) => ({
              current: { Object: 61 + index },
              legal_alternatives: [{ Object: 91 }],
              can_keep: false,
            })),
            current_slot: targetCount - 1,
            can_keep_rest: false,
          },
        },
        derived: { copy_retarget_keep_controls: [{ label: "Current", action }] },
      });

      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          dispatch,
        });
      });

      render(<TargetingOverlay />);

      expect(screen.getAllByRole("button", { name: /^Keep / })).toHaveLength(1);
      fireEvent.click(screen.getByRole("button", { name: "Keep This Target" }));
      expect(dispatch).toHaveBeenCalledTimes(1);
      expect(dispatch.mock.calls[0]?.[0]).toBe(action);
    },
  );

  it("renders and dispatches the supplied keep rows in order after the first slot was decided", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const controls: CopyRetargetKeepControl[] = [
      { label: "Remaining", action: { type: "KeepAllCopyTargets" } },
      { label: "CurrentAndContinue", action: { type: "ChooseTarget", data: { target: null } } },
    ];
    const gameState = createGameState({
      waiting_for: {
        type: "CopyRetarget",
        data: {
          player: 0,
          copy_id: 233,
          target_slots: [
            { current: { Object: 61 }, legal_alternatives: [{ Object: 91 }] },
            { current: { Object: 62 }, legal_alternatives: [{ Object: 92 }], can_keep: false },
            { current: { Object: 63 }, legal_alternatives: [{ Object: 93 }] },
          ],
          current_slot: 1,
          can_keep_rest: false,
        },
      },
      derived: { copy_retarget_keep_controls: controls },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    const keepButtons = screen.getAllByRole("button", { name: /^Keep / });
    expect(keepButtons.map((button) => button.textContent)).toEqual([
      "Keep All Remaining Targets",
      "Keep This Target and Continue",
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Keep All Remaining Targets" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep This Target and Continue" }));
    expect(dispatch).toHaveBeenCalledTimes(2);
    expect(dispatch.mock.calls[0]?.[0]).toBe(controls[0]?.action);
    expect(dispatch.mock.calls[1]?.[0]).toBe(controls[1]?.action);
  });

  it("hides keep buttons when the engine supplies no rows", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "CopyRetarget",
        data: {
          player: 0,
          copy_id: 234,
          target_slots: [
            { current: { Object: 61 }, legal_alternatives: [{ Object: 91 }], can_keep: true },
          ],
          current_slot: 0,
          can_keep_rest: true,
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("Choose new target for copy")).toBeInTheDocument();
    expect(screen.queryAllByRole("button", { name: /^Keep / })).toHaveLength(0);
    expect(screen.queryByRole("button", { name: "Skip" })).toBeNull();
  });

  it("shows Skip for a copy announcement slot the engine lets the player decline", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    // CR 115.6: an optional announcement slot ("up to two target creatures")
    // may be declined; the engine reports it as `can_decline`, not as a keep.
    const gameState = createGameState({
      waiting_for: {
        type: "CopyRetarget",
        data: {
          player: 0,
          copy_id: 235,
          target_slots: [
            { legal_alternatives: [{ Object: 61 }, { Object: 91 }], can_decline: true },
            { legal_alternatives: [{ Object: 61 }, { Object: 91 }] },
          ],
          current_slot: 0,
          mode: "Announce",
          can_keep_rest: false,
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.queryAllByRole("button", { name: /^Keep / })).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "Skip" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: null },
    });
  });

  it("hides keep actions when the copy has no current target", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "CopyRetarget",
        data: {
          player: 0,
          copy_id: 231,
          target_slots: [
            {
              legal_alternatives: [{ Object: 61 }, { Object: 91 }],
            },
          ],
          current_slot: 0,
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("Choose target for copy")).toBeInTheDocument();
    expect(screen.queryAllByRole("button", { name: /^Keep / })).toHaveLength(0);
  });

  it("renders mana symbols in trigger descriptions", () => {
    mockDescriptionOverflow(true);
    const dispatch = vi.fn().mockResolvedValue([]);
    const sourceObject = buildGameObjectWithCoreTypes(["Instant"], {
      id: 9,
      card_id: 9,
      name: "Deceit",
      color: ["Blue"],
      base_color: ["Blue"],
    });

    const gameState = createGameState({
      objects: buildObjectMap(sourceObject),
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }], optional: true })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Player: 1 }] }),
          source_id: 9,
          description: "~ costs {U}{U}",
        },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("up to one player")).toBeInTheDocument();
    expect(screen.getAllByAltText("U")).toHaveLength(2);
    // The disclosure's accessible name has to say what the visible line says.
    // `RichLabel` renders {U} as a glyph whose alt text is the bare shard, so a
    // raw label would announce brace notation where the player sees a symbol.
    expect(
      screen.getByRole("button", { name: "Show the full description: Deceit costs UU" }),
    ).toBeInTheDocument();
  });

  it("does not show a disclosure for a description that fits in the caption", () => {
    mockDescriptionOverflow(false);
    const description = "A short description.";
    const gameState = createGameState({
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }] })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Player: 1 }] }),
          description,
        },
      }),
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch: vi.fn() });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText(description)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: `Show the full description: ${description}` })).toBeNull();
  });

  it("measures the description when the local player becomes the chooser", async () => {
    mockDescriptionOverflow(true);
    const description = "A description that overflows the caption.";
    const waitingFor = buildTriggerTargetSelectionWaitingFor({
      data: {
        player: 1,
        target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }] })],
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Player: 1 }] }),
        description,
      },
    });
    const gameState = createGameState({ waiting_for: waitingFor });
    act(() => {
      useGameStore.setState({ gameState, waitingFor, dispatch: vi.fn() });
    });
    render(<TargetingOverlay />);
    await waitFor(() => expect(screen.queryByText(description)).not.toBeInTheDocument());

    const localWaitingFor = buildTriggerTargetSelectionWaitingFor({
      data: { ...waitingFor.data, player: 0 },
    });
    act(() => {
      useGameStore.setState({
        gameState: { ...gameState, waiting_for: localWaitingFor },
        waitingFor: localWaitingFor,
      });
    });
    expect(await screen.findByRole("button", {
      name: `Show the full description: ${description}`,
    })).toBeInTheDocument();
  });

  it("keeps the expanded description collapsible when the caption stops overflowing", async () => {
    mockDescriptionOverflow(true);
    const resizeObservers: { callback: ResizeObserverCallback; targets: Element[] }[] = [];
    class ControlledResizeObserver {
      private readonly targets: Element[] = [];
      constructor(callback: ResizeObserverCallback) { resizeObservers.push({ callback, targets: this.targets }); }
      observe = vi.fn((target: Element) => { this.targets.push(target); });
      unobserve = vi.fn();
      disconnect = vi.fn();
    }
    vi.stubGlobal("ResizeObserver", ControlledResizeObserver);
    const description = "A description that overflows the caption.";
    const gameState = createGameState({
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }] })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Player: 1 }] }),
          description,
        },
      }),
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch: vi.fn() });
    });
    render(<TargetingOverlay />);
    fireEvent.click(screen.getByRole("button", {
      name: `Show the full description: ${description}`,
    }));
    expect(screen.getAllByText(description)).toHaveLength(2);
    // The caption line's own observer, not the prompt block's (which publishes
    // the block's top and bottom edges for the stack panel).
    const captionObservers = resizeObservers.filter(({ targets }) =>
      targets.some((target) => !target.hasAttribute("data-targeting-prompt")),
    );
    expect(captionObservers.length).toBeGreaterThan(0);

    mockDescriptionOverflow(false);
    act(() => captionObservers.forEach(({ callback }) => callback([], {} as ResizeObserver)));
    fireEvent.click(screen.getByRole("button", { name: `Show less: ${description}` }));
    expect(screen.getAllByText(description)).toHaveLength(1);
    await waitFor(() => expect(screen.queryByRole("button", {
      name: `Show the full description: ${description}`,
    })).not.toBeInTheDocument());
  });

  it("shows the active trigger damage amount during target selection", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          trigger_controller: 0,
          trigger_event: {
            type: "DamageDealt",
            data: { source_id: 9, target: { Object: 7 }, amount: 3, is_combat: true },
          },
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: 7 }] })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 7 }] }),
        },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("This trigger: 3 damage")).toBeInTheDocument();
  });

  it("shows the active slot's mode label beside the instruction, not inside it", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "TriggerTargetSelection",
        data: {
          player: 0,
          target_slots: [{ legal_targets: [{ Player: 1 }], optional: false }],
          mode_labels: ["Deal 2 damage to any target."],
          selection: { current_slot: 0, current_legal_targets: [{ Player: 1 }] },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    // Two elements, not one string: the instruction names only what to click,
    // and the mode label qualifies it from the caption line below.
    expect(screen.getByText("a player")).toBeInTheDocument();
    expect(screen.getByText("Deal 2 damage to any target.")).toBeInTheDocument();
  });

  it("renders mana symbols and source names in active mode labels", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const sourceObject = buildGameObjectWithCoreTypes(["Instant"], {
      id: 9,
      card_id: 9,
      name: "Kozilek's Command",
      color: [],
      base_color: [],
    });
    const gameState = createGameState({
      objects: {
        "9": sourceObject,
      },
      waiting_for: {
        type: "TargetSelection",
        data: {
          player: 0,
          pending_cast: {
            object_id: 9,
            card_id: 9,
            ability: { targets: [] },
            cost: { type: "NoCost" },
          },
          target_slots: [{ legal_targets: [{ Player: 1 }], optional: false }],
          mode_labels: ["Target player creates a token with \"Sacrifice ~: Add {C}.\""],
          selection: { current_slot: 0, current_legal_targets: [{ Player: 1 }] },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText(/Sacrifice Kozilek's Command: Add/)).toBeInTheDocument();
    expect(screen.getByAltText("C")).toBeInTheDocument();
    expect(screen.queryByText(/Sacrifice ~:/)).toBeNull();
  });

  // Regression for the Diluvian Primordial report. `mode_labels` carries raw
  // engine oracle text — full sentences — and while that text shared the
  // instruction's line, every modal prompt rendered two lines and the block
  // grew down over the opponent-HUD tab rail. What this pins is that the
  // instruction line holds the localized noun and slot counter ALONE, so no
  // mode label, however long, can change how tall the instruction is. The
  // label keeps its place on the caption line, ahead of the engine
  // description: that line elides from the tail, and the description is the
  // one entry the disclosure beside it opens in full anyway.
  //
  // The height bound itself is NOT asserted here. jsdom has no layout engine,
  // so it is verified by browser measurement instead (see the block's comment
  // in TargetingOverlay.tsx for the measured figures per viewport).
  it("keeps a long mode label off the instruction line", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const modeLabel =
      "Target player creates X 0/1 colorless Eldrazi Spawn creature tokens with "
      + "\"Sacrifice this token: Add {C}.\"";
    const legal = [{ Player: 0 }, { Player: 1 }];
    const sourceObject = buildGameObjectWithCoreTypes(["Instant"], {
      id: 9,
      card_id: 9,
      name: "Kozilek's Command",
      color: [],
      base_color: [],
    });

    const gameState = createGameState({
      objects: { "9": sourceObject },
      waiting_for: {
        type: "TargetSelection",
        data: {
          player: 0,
          pending_cast: {
            object_id: 9,
            card_id: 9,
            ability: {
              targets: [],
              description: "Choose two — this spell does several things at once.",
            },
            cost: { type: "NoCost" },
          },
          target_slots: [
            { legal_targets: legal, optional: false },
            { legal_targets: legal, optional: false },
          ],
          mode_labels: [modeLabel, null],
          selection: { current_slot: 0, current_legal_targets: legal },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    // An exact match, so it fails if any mode prose rejoins this line.
    expect(screen.getByText("a player")).toBeInTheDocument();
    const label = screen.getByText(/^Target player creates X 0\/1 colorless Eldrazi Spawn/);
    expect(label).toBeInTheDocument();
    // Ahead of the description on the caption line, because that line elides
    // from the tail and only the description has a disclosure that restores it.
    expect(label.parentElement?.textContent).toMatch(
      /Target player creates[\s\S]*Choose two — this spell does several things/,
    );
  });

  it("renders the populate creature-token prompt", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "PopulateChoice",
        data: { player: 0, source_id: 1, valid_tokens: [10, 11] },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(
      screen.getByText("Choose a creature token to populate"),
    ).toBeInTheDocument();
  });

  it("renders the token-host prompt", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "ChooseTokenHost",
        data: { player: 0, source_id: 1, legal_targets: [{ Object: 7 }, { Object: 8 }], pending_ability: null },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(
      screen.getByText("Choose a host for the token"),
    ).toBeInTheDocument();
  });

  it("renders the entry-blocking attacker prompt", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "EntryBlockingAttackerChoice",
        data: { player: 0, object_id: 42, valid_attackers: [10, 11] },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(
      screen.getByText("Choose which attacker it blocks"),
    ).toBeInTheDocument();
  });

  // Fails if TargetingOverlay.tsx:404 stops reading objects[waitingFor.data.object_id].
  it("names the blocking token in the entry-blocking attacker prompt", () => {
    const soldier = buildGameObjectWithCoreTypes(["Creature"], {
      id: 42,
      name: "Soldier",
      zone: "Battlefield",
      display_visible_to_viewer: true,
    });
    const thopter = buildGameObjectWithCoreTypes(["Creature"], {
      id: 43,
      name: "Thopter",
      zone: "Battlefield",
      display_visible_to_viewer: true,
    });
    const objects = buildObjectMap(soldier, thopter);

    for (const [objectId, prompt] of [
      [42, "Choose which attacker Soldier blocks"],
      [43, "Choose which attacker Thopter blocks"],
    ] as const) {
      const dispatch = vi.fn().mockResolvedValue([]);
      const gameState = createGameState({
        objects,
        waiting_for: {
          type: "EntryBlockingAttackerChoice",
          data: { player: 0, object_id: objectId, valid_attackers: [10, 11] },
        },
      });

      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          dispatch,
        });
      });

      render(<TargetingOverlay />);

      expect(screen.getByText(prompt)).toBeInTheDocument();
      cleanup();
    }
  });

  // Fails if TargetingOverlay.tsx:407 stops falling back when the token's name is hidden or blank.
  it("keeps the unnamed entry-blocking attacker prompt when the token has no visible name", () => {
    const hidden = buildGameObjectWithCoreTypes(["Creature"], {
      id: 42,
      name: "Soldier",
      zone: "Battlefield",
      face_down: true,
      display_visible_to_viewer: false,
    });
    const unnamed = buildGameObjectWithCoreTypes(["Creature"], {
      id: 42,
      name: "",
      zone: "Battlefield",
      display_visible_to_viewer: true,
    });
    const redacted = buildGameObjectWithCoreTypes(["Creature"], {
      id: 42,
      name: "Hidden Card",
      zone: "Battlefield",
    });

    for (const token of [hidden, unnamed, redacted]) {
      const dispatch = vi.fn().mockResolvedValue([]);
      const gameState = createGameState({
        objects: buildObjectMap(token),
        waiting_for: {
          type: "EntryBlockingAttackerChoice",
          data: { player: 0, object_id: 42, valid_attackers: [10, 11] },
        },
      });

      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          dispatch,
        });
      });

      render(<TargetingOverlay />);

      expect(screen.getByText("Choose which attacker it blocks")).toBeInTheDocument();
      expect(screen.queryByText(/Soldier|Hidden Card/)).toBeNull();
      cleanup();
    }
  });

  it("renders the plain prompt when no mode label is present", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: {
        type: "TriggerTargetSelection",
        data: {
          player: 0,
          target_slots: [{ legal_targets: [{ Player: 1 }], optional: false }],
          selection: { current_slot: 0, current_legal_targets: [{ Player: 1 }] },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("a player")).toBeInTheDocument();
    expect(screen.queryByText(/—/)).toBeNull();
  });

  // Regression for issue #3681 (Inferno Titan): a trigger that divides an effect
  // among "one, two, or three targets" surfaces multiple slots. The prompt must
  // report progress ("1 of 3") instead of naming only the kind, which misled
  // players into selecting only one target. The kind stays primary — dropping it
  // left the player told how many picks remain but not what to pick.
  //
  // The two live on different lines now (the counter appended to the longest
  // localized nouns forced a second instruction line at phone widths), so both
  // are asserted separately. Neither may be dropped: the kind says what to
  // pick, the progress says that picking one is not finishing.
  it("names the target kind and the slot progress for a multi-slot trigger", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const bear = buildGameObjectWithCoreTypes(["Creature"], { id: 7, name: "Bear" });
    const elf = buildGameObjectWithCoreTypes(["Creature"], { id: 8, name: "Elf" });
    const titan = buildGameObjectWithCoreTypes(["Creature"], { id: 9, name: "Inferno Titan" });
    const legal = [{ Object: 7 }, { Object: 8 }, { Object: 9 }, { Player: 1 }];

    const gameState = createGameState({
      objects: { "7": bear, "8": elf, "9": titan },
      waiting_for: {
        type: "TriggerTargetSelection",
        data: {
          player: 0,
          target_slots: [
            { legal_targets: legal, optional: false },
            { legal_targets: legal, optional: true },
            { legal_targets: legal, optional: true },
          ],
          selection: { current_slot: 0, current_legal_targets: legal },
          source_id: 9,
        },
      },
      // CR 115.4: the offer is three creatures AND a player — the "any target"
      // shape. The engine classifies it as mixed; the overlay must name both
      // halves rather than dropping the player.
      derived: {
        current_target_kind: { type: "ObjectsAndPlayers", data: { category: "Creature" } },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("a creature or player")).toBeInTheDocument();
    expect(screen.getByText("Target 1 of 3")).toBeInTheDocument();
    // Re-pointed from "a creature", which after the fix is null either way and
    // so had stopped discriminating: RTL matches the full normalized text, and
    // "a creature or player" is not the string "a creature". "a nonland
    // permanent" is exactly what a revert to the client-side inference renders.
    expect(screen.queryByText("a nonland permanent")).toBeNull();
  });

  // The active slot accepts only players, so the prompt has to say so. Before
  // the multi-slot arm carried the noun it read "Choose target 1 of 2" — a
  // player asked for a player target was told how many picks remained but never
  // what kind of thing to pick.
  it("names the player kind for a multi-slot trigger whose slot takes only players", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const legal = [{ Player: 0 }, { Player: 1 }];

    const gameState = createGameState({
      waiting_for: {
        type: "TriggerTargetSelection",
        data: {
          player: 0,
          target_slots: [
            { legal_targets: legal, optional: false },
            { legal_targets: legal, optional: false },
          ],
          selection: { current_slot: 0, current_legal_targets: legal },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("a player")).toBeInTheDocument();
    expect(screen.getByText("Target 1 of 2")).toBeInTheDocument();
  });

  it("collapses a long engine description until the player expands it", () => {
    mockDescriptionOverflow(true);
    const dispatch = vi.fn().mockResolvedValue([]);
    const description =
      "Whenever this creature attacks, choose target player. That player loses "
      + "2 life unless they sacrifice a nonland permanent or discard a card, and "
      + "if they do neither you draw a card at the beginning of the next end step.";

    const gameState = createGameState({
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }] })],
          selection: buildTargetSelectionProgress({ current_legal_targets: [{ Player: 1 }] }),
          description,
        },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    // Named by the action it performs, not by the ability prose. Without the
    // explicit label the button's text content wins the accessible-name
    // computation and a screen reader announces the whole description where
    // the action belongs.
    const disclosure = screen.getByRole("button", {
      name: `Show the full description: ${description}`,
    });
    // Collapsed, the description exists once: as the tail of the caption line,
    // where it is elided rather than readable.
    expect(screen.getAllByText(description)).toHaveLength(1);

    fireEvent.click(disclosure);
    expect(screen.getByRole("button", { name: `Show less: ${description}` })).toBe(disclosure);
    // TWO, not one: the caption-line copy stays put and the expanded panel adds
    // a second, readable copy. This count is what makes the test able to fail —
    // asserting only `aria-expanded` passes unchanged if the panel is deleted,
    // which is exactly the "the disclosure reveals nothing" defect this
    // affordance already regressed into once.
    expect(screen.getAllByText(description)).toHaveLength(2);

    fireEvent.click(disclosure);
    expect(screen.getByRole("button", { expanded: false })).toBe(disclosure);
    expect(screen.getAllByText(description)).toHaveLength(1);
  });

  it("advances the slot progress as each target is chosen for a multi-slot trigger", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const legal = [{ Object: 7 }, { Object: 8 }, { Player: 1 }];

    const gameState = createGameState({
      objects: {
        "7": buildGameObjectWithCoreTypes(["Creature"], { id: 7, name: "Bear" }),
        "8": buildGameObjectWithCoreTypes(["Creature"], { id: 8, name: "Elf" }),
      },
      waiting_for: {
        type: "TriggerTargetSelection",
        data: {
          player: 0,
          target_slots: [
            { legal_targets: legal, optional: false },
            { legal_targets: legal, optional: true },
            { legal_targets: legal, optional: true },
          ],
          selection: { current_slot: 1, current_legal_targets: legal },
        },
      },
      // CR 115.4: two creatures AND a player in the live offer — the mixed shape.
      derived: {
        current_target_kind: { type: "ObjectsAndPlayers", data: { category: "Creature" } },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    // FIXED (issue #7692). The slot's legal targets are two creatures AND a
    // player, and the prompt now names both halves per CR 115.4. The noun is
    // supplied by `DerivedViews.current_target_kind` — the engine classifies the
    // offer and the overlay renders that classification, so the prompt can no
    // longer name a kind that excludes a legal target the same render offers.
    expect(screen.getByText("a creature or player")).toBeInTheDocument();
    // Not part of that defect. The slot progress is correct; it is asserted on
    // its own only because it lives on the caption line now rather than inside
    // the instruction string.
    expect(screen.getByText("Target 2 of 3")).toBeInTheDocument();
  });

  // T1 — THE LOAD-BEARING TEST OF THE PHASE. Two authorities are constructed to
  // DISAGREE: the objects map holds Lands, the engine's kind says Creature. Only
  // the engine's answer may win. Every other test in this suite would still pass
  // if a client-side inference were reinstated that happened to agree with the
  // engine; this one reds, because agreement is impossible by construction.
  it("renders the engine's category even when the objects contradict it", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const legal = [{ Object: 7 }, { Object: 8 }];

    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Land"], { id: 7, name: "Forest" }),
        buildGameObjectWithCoreTypes(["Land"], { id: 8, name: "Island" }),
      ),
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
          selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
        },
      }),
      derived: {
        current_target_kind: { type: "Objects", data: { category: "Creature" } },
      },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch });
    });

    render(<TargetingOverlay />);

    // `getByText` throws on absence, so this is its own reach-guard.
    expect(screen.getByText("a creature")).toBeInTheDocument();
  });

  // T2 — CR 115.4: the "any target" shape names both halves. A dedicated minimal
  // fixture, as opposed to T1's contradiction fixture and the two multi-slot pins
  // which carry other concerns as well.
  it("names both halves of a mixed offer", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const legal = [{ Object: 7 }, { Player: 1 }];

    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], { id: 7, name: "Bear" }),
      ),
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ legal_targets: legal })],
          selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
        },
      }),
      derived: {
        current_target_kind: { type: "ObjectsAndPlayers", data: { category: "Creature" } },
      },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("a creature or player")).toBeInTheDocument();
    // Meaningful, not vacuous: it proves the mixed arm did not silently degrade
    // to the objects-only noun, which is a string this render could have shown.
    expect(screen.queryByText("a creature")).toBeNull();
  });

  // T3 — an absent kind falls back to the generic caption rather than re-inferring.
  // The engine omits the field when no announcement is live (Option +
  // skip_serializing_if), so the client must treat absence as ordinary.
  it("falls back to the generic prompt when the engine supplied no kind", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const legal = [{ Object: 7 }, { Object: 8 }, { Player: 1 }];

    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], { id: 7, name: "Bear" }),
        buildGameObjectWithCoreTypes(["Creature"], { id: 8, name: "Elf" }),
      ),
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [
            buildTargetSelectionSlot({ legal_targets: legal }),
            buildTargetSelectionSlot({ legal_targets: legal, optional: true }),
            buildTargetSelectionSlot({ legal_targets: legal, optional: true }),
          ],
          selection: buildTargetSelectionProgress({ current_legal_targets: legal }),
        },
      }),
      // Set explicitly. Omitting `derived` would leave createGameState's
      // `{ type: "Players" }` default in place — the spread is shallow.
      derived: { current_target_kind: undefined },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch });
    });

    render(<TargetingOverlay />);

    // MANDATORY POSITIVE REACH-GUARD, asserted first: without it, the two
    // negatives below are also satisfied by a component that crashed or
    // rendered nothing at all.
    expect(screen.getByText("Choose target 1 of 3")).toBeInTheDocument();
    expect(screen.queryByText("a creature")).toBeNull();
    expect(screen.queryByText("a nonland permanent")).toBeNull();
  });

  // A slot that offers nothing is a STATUS message, not a prompt — so the
  // `!targetKind` guard must sit BELOW the empty-arm. Placed above, it silently
  // replaces a specific, useful message with a generic caption.
  //
  // The fixture is hand-seeded and this is the state where BOTH guards are live.
  // An engine-produced progress cannot present it: an empty narrowed offer also
  // puts `current_slot` past the end of `target_slots`, so the `!activeSlot`
  // guard above both fires instead. The production-reachable neighbour is a slot
  // whose DECLARED set is empty while the kind is present, which renders this
  // same message through this same arm. What this test pins is the GUARD ORDER,
  // and that is a client-side contract.
  it("keeps the no-legal-targets message when the engine published no kind", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot()],        // legal_targets: []
          selection: buildTargetSelectionProgress(),         // current_slot 0, narrowed []
        },
      }),
      derived: { current_target_kind: undefined },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("No legal targets available")).toBeInTheDocument();
  });

  it("cancels saddle selection back to priority when the engine offers it", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Rider",
          power: 3,
        }),
      ),
      waiting_for: {
        type: "SaddleMount",
        data: {
          player: 0,
          mount_id: 40,
          saddle_power: 2,
          eligible_creatures: [21],
          contributions: [3],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" as const }],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("cancels station selection back to priority when the engine offers it", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Station Crew",
          power: 3,
        }),
      ),
      waiting_for: {
        type: "StationTarget",
        data: {
          player: 0,
          spacecraft_id: 30,
          eligible_creatures: [21],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" as const }],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("cancels equip target selection when the engine offers it", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Artifact"], {
          id: 10,
          name: "Test Equipment",
        }),
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Grizzly Bears",
        }),
      ),
      waiting_for: {
        type: "EquipTarget",
        data: {
          player: 0,
          equipment_id: 10,
          valid_targets: [21],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" as const }],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.getByText("Choose a creature to equip")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("hides Cancel in every in-scope flow without an engine offer", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const objects = buildObjectMap(
      buildGameObjectWithCoreTypes(["Artifact"], {
        id: 20,
        name: "Vehicle",
      }),
      buildGameObjectWithCoreTypes(["Creature"], {
        id: 21,
        name: "Pilot One",
        power: 2,
      }),
    );
    const cases: Array<[string, GameState["waiting_for"]]> = [
      ["crew", {
        type: "CrewVehicle",
        data: {
          player: 0,
          vehicle_id: 20,
          crew_power: 2,
          eligible_creatures: [21],
          contributions: [2],
        },
      }],
      ["saddle", {
        type: "SaddleMount",
        data: {
          player: 0,
          mount_id: 40,
          saddle_power: 2,
          eligible_creatures: [21],
          contributions: [2],
        },
      }],
      ["station", {
        type: "StationTarget",
        data: {
          player: 0,
          spacecraft_id: 30,
          eligible_creatures: [21],
        },
      }],
      ["equip", {
        type: "EquipTarget",
        data: {
          player: 0,
          equipment_id: 20,
          valid_targets: [21],
        },
      }],
      ["spell targeting", {
        type: "TargetSelection",
        data: {
          player: 0,
          pending_cast: buildPendingCast({ object_id: 5, card_id: 10 }),
          target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Object: 21 }] })],
          selection: buildTargetSelectionProgress({
            current_legal_targets: [{ Object: 21 }],
          }),
        },
      }],
    ];

    for (const [name, waiting_for] of cases) {
      const gameState = createGameState({ objects, waiting_for });
      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          legalActions: [],
          dispatch,
        });
      });

      const { unmount } = render(<TargetingOverlay />);

      expect(
        screen.queryByRole("button", { name: "Cancel" }),
        `${name} must hide Cancel without an engine offer`,
      ).not.toBeInTheDocument();
      unmount();
    }
  });

  it("renders nothing for another player's keyword prompt", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 21,
          name: "Rider",
          power: 3,
        }),
      ),
      waiting_for: {
        type: "SaddleMount",
        data: {
          player: 1,
          mount_id: 40,
          saddle_power: 2,
          eligible_creatures: [21],
          contributions: [3],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" as const }],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();
  });

  it("keeps PayCost sacrifice-spell cancel without an engine offer", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 7,
          name: "Memnite",
        }),
      ),
      waiting_for: {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "Sacrifice" },
          choices: [7],
          count: 1,
          min_count: 0,
          resume: {
            type: "Spell",
            Spell: {
              object_id: 5,
              card_id: 10,
              ability: { targets: [] },
              cost: { type: "NoCost" },
            },
          },
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("keeps BlightChoice cancel without an engine offer", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = createGameState({
      objects: buildObjectMap(
        buildGameObjectWithCoreTypes(["Creature"], {
          id: 7,
          name: "Memnite",
        }),
      ),
      waiting_for: {
        type: "BlightChoice",
        data: {
          player: 0,
          counters: 1,
          creatures: [7],
          pending_cast: buildPendingCast({ object_id: 5, card_id: 10 }),
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [],
        dispatch,
      });
    });

    render(<TargetingOverlay />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(cancelDispatch).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("shows the Ward Blight amount and lets only the payer decline", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const choice = {
      counters: 2,
      creatures: [7],
      pending_effect: {},
      cost: { type: "Blight", count: 2 },
      remaining: [],
    };
    const gameState = createGameState({
      waiting_for: {
        type: "UnlessBlightChoice",
        data: { ...choice, player: 1 },
      },
    });
    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [],
        dispatch,
      });
    });

    render(<TargetingOverlay />);
    expect(screen.queryByRole("button", { name: "Don’t Pay" })).not.toBeInTheDocument();
    act(() => {
      const payerPrompt = {
        type: "UnlessBlightChoice",
        data: { ...choice, player: 0 },
      } satisfies GameState["waiting_for"];
      useGameStore.setState({
        gameState: { ...gameState, waiting_for: payerPrompt },
        waitingFor: payerPrompt,
      });
    });
    expect(screen.getByText("Put 2 -1/-1 counters on a creature you control"))
      .toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Don’t Pay" }));
    expect(dispatch).toHaveBeenCalledWith({ type: "PayUnlessCost", data: { pay: false } });
  });

  // CR 608.2d + CR 115.10a: a single-pick `ChooseObjectsSelection` (`max: 1`) is a
  // choice made while the effect resolves, not a target. The overlay must not call
  // it one, must offer no Cancel (the spell or ability is already resolving, so
  // there is nothing to back out of — CR 733.1), and offers Skip only when the
  // engine's `min` admits choosing nothing.
  describe("single-pick object selection", () => {
    function mountSelection(data: { min: number; max?: number }) {
      const dispatch = vi.fn().mockResolvedValue([]);
      const gameState = createGameState({
        waiting_for: {
          type: "ChooseObjectsSelection",
          data: {
            player: 0,
            eligible: [{ Object: 7 }, { Player: 0 }, { Player: 1 }],
            ...data,
          },
        },
      });
      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          dispatch,
          legalActions: [],
        });
      });
      return { dispatch, ...render(<TargetingOverlay />) };
    }

    it("names the pick as a choice, offers no Cancel or Skip, and commits a player in one click", () => {
      const { container, dispatch } = mountSelection({ min: 1, max: 1 });

      expect(screen.getByText("Choose one of the highlighted options")).toBeInTheDocument();
      expect(container.textContent ?? "").not.toMatch(/target/i);
      expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Skip" })).toBeNull();
      expect(screen.getByRole("button", { name: "Choose: Opp 2" })).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Choose: You" }));

      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    it("offers Skip for an up-to-one pick and dispatches an empty choice", () => {
      const { dispatch } = mountSelection({ min: 0, max: 1 });

      expect(screen.getByText("Choose up to one of the highlighted options")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "Skip" }));

      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: null },
      });
    });

    it("renders nothing for a multi-pick selection, which keeps its modal", () => {
      const { container } = mountSelection({ min: 1, max: 2 });

      expect(container).toBeEmptyDOMElement();
    });
  });
});

// `TargetNounSlug` is a hand-written union, so it is checked against ITSELF — a
// typo duplicated into both the union and TARGET_NOUN_SLUG compiles, and `t()`
// accepts a plain `string` here, so it would render a raw i18n key to the user
// where a phrase belongs. That is the same class of defect #7692 was filed
// about. This is the only gate that reds on it, BECAUSE IT IS DRIVEN BY THE
// SHIPPED MAP rather than by a hand-written list of key names: a third list
// would agree with the catalog while the map disagreed with both.
//
// Whole-phrase keys made the product two-dimensional: 2 frames x 8 slugs = 16
// keys, where the pre-change design had 6. Twelve of the sixteen are derived
// from the map. The other four cannot be: `TargetChoiceKind::Players` carries
// no category, so `player` is named by `targetPhrase` directly, and `orPlayer`
// is a conjunction rather than a noun. Those four are the ONLY hand-written
// rows here — writing a third list covering all sixteen is exactly what the
// paragraph above says not to do.
const TARGET_FRAMES = ["one", "upToOne"] as const;

describe("TARGET_NOUN_SLUG", () => {
  it("names only phrase keys the en catalog carries, in both frames", () => {
    // Reach-guards: an empty map or a single frame would satisfy the loops
    // below vacuously. The Record is total over TargetObjectCategory so tsc
    // already forbids the first, but a loop with no iterations is exactly the
    // shape this gate exists to catch.
    expect(Object.keys(TARGET_NOUN_SLUG).length).toBeGreaterThan(0);
    expect(TARGET_FRAMES).toHaveLength(2);

    const slugs = [...new Set<string>([...Object.values(TARGET_NOUN_SLUG), "player", "orPlayer"])];
    expect(slugs).toHaveLength(8);

    const checked = new Set<string>();
    for (const frame of TARGET_FRAMES) {
      for (const slug of slugs) {
        const key = `targeting.${frame}.${slug}`;
        // `toHaveProperty` reads a dotted string as a key PATH, so
        // "targeting.one.spell" resolves against the catalog without string
        // surgery.
        expect(enGame).toHaveProperty(key, expect.any(String));
        checked.add(key);
      }
    }
    // Redundant with the two length guards above: 2 frames x 8 slugs is 16 by
    // construction, so this cannot fail while those hold. Kept as a shape
    // assertion, because 16 is the count every comment in this change cites and
    // it is worth stating at the gate that produces it.
    //
    // It does NOT catch a slug collision standing in for a missing key, which
    // this comment previously claimed. Collapsing two map rows (Permanent ->
    // "target") leaves `slugs` 7 long and reds at `toHaveLength(8)` above —
    // verified by mutation, which failed at that line and never reached this
    // one.
    expect(checked.size).toBe(16);
  });
});
