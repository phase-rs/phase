import { act } from "react";
import i18n from "i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import { ManaPaymentUI, ManaSourceSelectionUI } from "../ManaPaymentUI";
import { useGameStore } from "../../../stores/gameStore";
import type { GameAction, GameObject, GameState, ManaSourceSelection } from "../../../adapter/types";
import deGame from "../../../i18n/locales/de/game.json";
import { buildGameObjectWithCoreTypes, buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildStackEntry,
  gameStateFactory,
  manaSourceOptionFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const dispatch = vi.hoisted(() => vi.fn());
const dispatchActionRun = vi.hoisted(() => vi.fn((_next: () => GameAction | undefined) => Promise.resolve()));

vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../game/dispatch.ts")>()),
  dispatchActionRun,
}));

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatch,
}));

function createGameState(overrides: Partial<GameState> = {}): GameState {
  return buildGameState({
    waiting_for: buildManaPaymentWaitingFor(),
    ...overrides,
  });
}

function stackSpellObject(
  id: number,
  name: string,
  manaCost: GameState["objects"][number]["mana_cost"],
  coreTypes: string[] = ["Instant"],
) {
  return buildGameObjectWithCoreTypes(coreTypes, {
    id,
    card_id: id,
    name,
    mana_cost: manaCost,
    zone: "Stack",
  });
}

function spellStackEntry(objectId: number) {
  return buildStackEntry({
    id: objectId,
    source_id: objectId,
    controller: 0,
    kind: {
      type: "Spell",
      data: {
        card_id: objectId,
        ability: undefined,
        actual_mana_spent: 0,
      },
    },
  });
}

describe("ManaPaymentUI", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    dispatch.mockClear();
    dispatchActionRun.mockClear();
  });

  afterEach(() => {
    cleanup();
  });

  it("renders cancel during mana payment when no top-stack spell cost can be inferred", () => {
    const gameState = createGameState();

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByText("Payment is still pending. Tap permanents or cancel this action.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  it("renders the mana ability payment window without a Pay button and cancels it", () => {
    const gameState = createGameState({
      waiting_for: {
        type: "ManaAbilityManaPayment",
        data: { player: 0, pending_mana_ability: {} },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByText("Payment is still pending. Tap permanents or cancel this action.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pay" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  // CR 601.2g + CR 605.3a: a manual Rakdos Signet ("{1}, {T}: Add {B}{R}.")
  // activated to pay an outer spell. The panel renders the engine's view of the
  // Signet's own window, not the outer spell's still-pending cost.
  function manualSignetWindowState(pinnedPoolUnits: number[] = []): GameState {
    const signet = buildGameObjectWithCoreTypes(["Artifact"], {
      id: 7,
      card_id: 7,
      name: "Rakdos Signet",
      zone: "Battlefield",
    });
    const swamp = buildGameObjectWithCoreTypes(["Land"], {
      id: 21,
      card_id: 21,
      name: "Swamp",
      zone: "Battlefield",
    });
    const mountain = buildGameObjectWithCoreTypes(["Land"], {
      id: 22,
      card_id: 22,
      name: "Mountain",
      zone: "Battlefield",
    });
    return createGameState({
      objects: buildObjectMap(signet, swamp, mountain),
      players: buildPlayers([
        {
          id: 0,
          mana_pool: {
            mana: [
              { color: "Black", source_id: 21, pip_id: 11, snow: false, restrictions: [] },
              { color: "Red", source_id: 22, pip_id: 12, snow: false, restrictions: [] },
            ],
          },
        },
        1,
      ]),
      pending_cast: buildPendingCast({
        cost: { type: "Cost", shards: ["Red", "Red"], generic: 2 },
      }),
      waiting_for: {
        type: "ManaAbilityManaPayment",
        data: { player: 0, pending_mana_ability: {} },
      },
      derived: {
        mana_ability_payment: {
          source_id: 7,
          cost: { type: "Cost", shards: [], generic: 1 },
          pinned_pool_units: pinnedPoolUnits,
        },
      },
    });
  }

  it("renders a manual mana ability's own cost and source from the engine view", () => {
    const gameState = manualSignetWindowState();

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByText(/Rakdos Signet/)).toBeInTheDocument();
    expect(screen.getByAltText("1")).toBeInTheDocument();
    // The outer spell's {2}{R}{R} is not this window's cost.
    expect(screen.queryByAltText("2")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pay" })).toBeInTheDocument();
  });

  it("pins a pool unit and confirms a manual mana ability's payment", () => {
    const gameState = manualSignetWindowState();

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    fireEvent.click(screen.getByRole("button", { name: /Mountain/ }));
    expect(dispatch).toHaveBeenCalledWith({ type: "SpendPoolMana", data: { pip_id: 12 } });

    fireEvent.click(screen.getByRole("button", { name: "Pay" }));
    expect(dispatch).toHaveBeenCalledWith({ type: "PassPriority" });
  });

  function show(gameState: GameState) {
    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });
  }

  /** The state with one more mana source on the battlefield, whose colorless units are the whole pool. */
  function withColorlessPool(state: GameState, name: string, coreType: string, pipIds: number[]): GameState {
    const source = buildGameObjectWithCoreTypes([coreType], { id: 23, card_id: 23, name, zone: "Battlefield" });
    return {
      ...state,
      objects: { ...state.objects, 23: source },
      players: buildPlayers([
        { id: 0, mana_pool: { mana: pipIds.map((pip_id) => ({ color: "Colorless", source_id: 23, pip_id, snow: false, restrictions: [] })) } },
        1,
      ]),
    };
  }

  it("leaves out of a waiting fill the mana that an undone tap took back", () => {
    const withPool = (pipIds: number[]) =>
      withColorlessPool(createGameState({ pending_cast: buildPendingCast({ object_id: 300 }) }), "Wastes", "Land", pipIds);
    show(withPool([41, 42]));
    render(<ManaPaymentUI />);
    fireEvent.click(screen.getByRole("button", { name: /Wastes/ }), { shiftKey: true });
    const next = dispatchActionRun.mock.calls[0][0];

    show(withPool([42]));

    expect(next()).toEqual({ type: "SpendPoolMana", data: { pip_id: 42 } });
    expect(next()).toBeUndefined();
  });

  it("reads a waiting fill's pins from the mana ability's own payment, not the outer spell's", () => {
    const withPins = (own: number[]) => {
      const state = withColorlessPool(manualSignetWindowState(own), "Sol Ring", "Artifact", [31, 32]);
      return { ...state, pending_cast: buildPendingCast({ ...state.pending_cast, object_id: 300, pinned_pool_units: [32] }) };
    };
    show(withPins([]));
    render(<ManaPaymentUI />);
    fireEvent.click(screen.getByRole("button", { name: /Sol Ring/ }), { shiftKey: true });
    const next = dispatchActionRun.mock.calls[0][0];

    // The reply to an earlier click on the same chip arrives first.
    show(withPins([31]));

    expect(next()).toEqual({ type: "SpendPoolMana", data: { pip_id: 32 } });
    expect(next()).toBeUndefined();
  });

  it("shows the convoke payment hint during convoke mana payment", () => {
    const spellObj = stackSpellObject(
      300,
      "Venerated Loxodon",
      { type: "Cost", shards: ["White"], generic: 4 },
      ["Creature"],
    );
    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(300)],
      waiting_for: buildManaPaymentWaitingFor({
        data: { player: 0, convoke_mode: "Convoke" },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    const { container } = render(<ManaPaymentUI />);

    expect(screen.getByText("Tap creatures to help pay.")).toBeInTheDocument();
    const outerShell = container.querySelector(".pointer-events-none.fixed");
    expect(outerShell).not.toBeNull();
    expect(outerShell?.querySelector(".pointer-events-auto")).not.toBeNull();
  });

  it("shows the delve payment hint during delve mana payment", () => {
    const spellObj = stackSpellObject(
      301,
      "Dig Through Time",
      { type: "Cost", shards: ["Blue", "Blue"], generic: 6 },
    );
    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(301)],
      waiting_for: buildManaPaymentWaitingFor({
        data: { player: 0, convoke_mode: "Delve" },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(
      screen.getByText("Exile cards from your graveyard to help pay."),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("Tap creatures or artifacts to help pay."),
    ).not.toBeInTheDocument();
  });

  it("localizes both the Phyrexian toggle and its life-cost total in ManaPayment", async () => {
    const oldLanguage = i18n.language;
    i18n.addResourceBundle("de", "game", deGame, true, true);
    await i18n.changeLanguage("de");
    try {
      const spell = stackSpellObject(100, "Gitaxian Probe", {
        type: "Cost", shards: ["PhyrexianBlue"], generic: 0,
      }, ["Sorcery"]);
      setGameStoreForTest({
        gameState: createGameState({ objects: buildObjectMap(spell), stack: [spellStackEntry(100)] }),
      });

      render(<ManaPaymentUI />);
      const toggle = screen.getByRole("button", { name: "U/P" });
      fireEvent.click(toggle);

      expect(toggle).toHaveTextContent("2 Leben");
      expect(screen.getByText("(2 Leben)")).toBeInTheDocument();
    } finally {
      cleanup();
      await i18n.changeLanguage(oldLanguage);
    }
  });

  // CR 107.4f + CR 601.2f: When the engine reports PhyrexianPayment, clicking Pay
  // dispatches SubmitPhyrexianChoices with one choice per shard (default: PayMana).
  it("dispatches SubmitPhyrexianChoices with defaults for PhyrexianPayment", () => {
    const spellObj = stackSpellObject(
      100,
      "Gitaxian Probe",
      { type: "Cost", shards: ["PhyrexianBlue"], generic: 0 },
    );

    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(100)],
      waiting_for: {
        type: "PhyrexianPayment",
        data: {
          player: 0,
          spell_object: 100,
          shards: [
            {
              shard_index: 0,
              color: "Blue",
              options: { type: "ManaOrLife" },
            },
          ],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [
          { type: "CancelCast" },
          {
            type: "SubmitPhyrexianChoices",
            data: { choices: [{ type: "PayMana" }] },
          },
        ],
      });
    });

    render(<ManaPaymentUI />);
    fireEvent.click(screen.getByRole("button", { name: "Pay" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "SubmitPhyrexianChoices",
      data: { choices: [{ type: "PayMana" }] },
    });
  });

  it("hides Cancel for a committed Solphim PhyrexianPayment activation while keeping Pay", () => {
    const solphim = buildGameObjectWithCoreTypes(["Creature"], {
      id: 101,
      card_id: 101,
      name: "Solphim, Mayhem Dominus",
      zone: "Battlefield",
      // Printed Solphim is {2}{R}{R}; the activation's locked cost below is
      // {1}{R/P}{R/P}, so rendering the printed fallback is distinguishable.
      mana_cost: {
        type: "Cost",
        shards: ["Red", "Red"],
        generic: 2,
      },
    });
    const solphimCost = {
      type: "Cost" as const,
      shards: ["PhyrexianRed", "PhyrexianRed"],
      generic: 1,
    };

    const gameState = createGameState({
      allows_cancel_cast: false,
      objects: buildObjectMap(solphim),
      pending_cast: buildPendingCast({
        object_id: 101,
        card_id: 101,
        activation_ability_index: 0,
        activation_residual: "ManaLeg",
        cost: solphimCost,
        activation_cost_snapshot: {
          base_cost: {
            type: "Composite",
            costs: [
              { type: "Mana", cost: solphimCost },
              {
                type: "Discard",
                count: { type: "Fixed", value: 2 },
                selection: "Chosen",
                self_scope: "FromHand",
              },
            ],
          },
          lock: { type: "Locked", data: { point: "Announcement" } },
        },
      }),
      waiting_for: {
        type: "PhyrexianPayment",
        data: {
          player: 0,
          spell_object: 101,
          shards: [
            {
              shard_index: 0,
              color: "Red",
              options: { type: "ManaOrLife" },
            },
            {
              shard_index: 1,
              color: "Red",
              options: { type: "ManaOrLife" },
            },
          ],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [
          {
            type: "SubmitPhyrexianChoices",
            data: {
              choices: [{ type: "PayMana" }, { type: "PayMana" }],
            },
          },
        ],
      });
    });

    render(<ManaPaymentUI />);

    // Activation branch: the locked activation cost and Solphim name are shown,
    // not the printed {2}{R}{R} stack-spell fallback.
    expect(screen.getByText(/Solphim, Mayhem Dominus/)).toBeInTheDocument();
    expect(screen.getByAltText("1")).toBeInTheDocument();
    expect(screen.getAllByAltText("R/P").length).toBeGreaterThanOrEqual(2);
    expect(screen.queryByAltText("2")).not.toBeInTheDocument();
    expect(screen.queryByAltText("R")).not.toBeInTheDocument();
    expect(screen.queryByAltText("U/P")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pay" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Pay" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "SubmitPhyrexianChoices",
      data: { choices: [{ type: "PayMana" }, { type: "PayMana" }] },
    });
  });

  it("hides Cancel for a committed ManaPayment while keeping Pay", () => {
    const gameState = createGameState({ allows_cancel_cast: false });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByRole("button", { name: "Pay" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();
  });

  it("hides Cancel for a ManaAbilityManaPayment with allows_cancel_cast false while keeping Pay", () => {
    const gameState = {
      ...manualSignetWindowState(),
      allows_cancel_cast: false,
    };

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByRole("button", { name: "Pay" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();
  });

  it("shows Cancel for a ManaAbilityManaPayment with allows_cancel_cast true while keeping Pay", () => {
    const gameState = {
      ...manualSignetWindowState(),
      allows_cancel_cast: true,
    };

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByRole("button", { name: "Pay" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  it("hides Cancel for an automatic ManaAbilityManaPayment with allows_cancel_cast false", () => {
    const gameState = createGameState({
      allows_cancel_cast: false,
      waiting_for: {
        type: "ManaAbilityManaPayment",
        data: { player: 0, pending_mana_ability: {} },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();
  });

  it("shows Cancel for an automatic ManaAbilityManaPayment with allows_cancel_cast true", () => {
    const gameState = createGameState({
      allows_cancel_cast: true,
      waiting_for: {
        type: "ManaAbilityManaPayment",
        data: { player: 0, pending_mana_ability: {} },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }],
      });
    });

    render(<ManaPaymentUI />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  // Issue #457 — CR 601.2f: ManaPaymentUI must display the engine-resolved
  // locked-in cost (`pending_cast.cost`), not the printed base `mana_cost`.
  // Call the Coppercoats is a Strive spell; with multiple target opponents the
  // engine inflates {2}{W} to {4}{W}{W}{W}. The panel must show the inflated total.
  it("displays the Strive-inflated pending_cast cost, not the printed mana_cost", () => {
    const spellObj = stackSpellObject(
      400,
      "Call the Coppercoats",
      { type: "Cost", shards: ["White"], generic: 2 },
    );
    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(400)],
      // Engine-resolved locked-in total: {2}{W} + 2 × {1}{W} Strive surcharge.
      pending_cast: buildPendingCast({
        object_id: 400,
        cost: { type: "Cost", shards: ["White", "White", "White"], generic: 4 },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    // ManaSymbol renders each shard as an <img> with alt={shard}. The inflated
    // total {4}{W}{W}{W} → generic shard "4" plus three "W" shards.
    expect(screen.getByAltText("4")).toBeInTheDocument();
    expect(screen.getAllByAltText("W")).toHaveLength(3);
    // The base printed cost generic of 2 must NOT appear.
    expect(screen.queryByAltText("2")).not.toBeInTheDocument();
  });

  // Regression guard — no Strive, no statics: pending_cast.cost equals the
  // printed mana_cost, so the panel renders the unchanged base cost.
  it("renders the base cost when pending_cast.cost equals the printed mana_cost", () => {
    const spellObj = stackSpellObject(
      500,
      "Plain Spell",
      { type: "Cost", shards: ["White"], generic: 2 },
    );
    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(500)],
      pending_cast: buildPendingCast({
        object_id: 500,
        cost: { type: "Cost", shards: ["White"], generic: 2 },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByAltText("2")).toBeInTheDocument();
    expect(screen.getByAltText("W")).toBeInTheDocument();
  });

  it("displays activated-ability mana cost from pending_cast.activation_cost when present", () => {
    const sourceObj = buildGameObjectWithCoreTypes(["Artifact"], {
      id: 700,
      name: "The Reality Chip",
      card_id: 7,
      mana_cost: { type: "Cost", shards: ["Blue"], generic: 2 },
      zone: "Battlefield",
      card_types: { core_types: ["Artifact"], subtypes: ["Equipment"], supertypes: [] },
    });

    const gameState = createGameState({
      objects: buildObjectMap(sourceObj),
      pending_cast: buildPendingCast({
        object_id: 700,
        // Spells use `cost`; activated abilities use `activation_cost`.
        cost: { type: "NoCost" },
        activation_cost: {
          type: "Mana",
          cost: { type: "Cost", shards: ["Blue"], generic: 2 },
        },
        activation_ability_index: 0,
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    // Should display activation cost {2}{U}.
    expect(screen.getByAltText("2")).toBeInTheDocument();
    expect(screen.getByAltText("U")).toBeInTheDocument();
  });

  it("shows the locked Suspend mana when activation_cost holds the exile tail", () => {
    const gargadon = buildGameObjectWithCoreTypes(["Creature"], {
      id: 701,
      card_id: 701,
      name: "Greater Gargadon",
      mana_cost: { type: "Cost", shards: ["Red"], generic: 9 },
      zone: "Hand",
    });
    const gameState = createGameState({
      objects: buildObjectMap(gargadon),
      pending_cast: buildPendingCast({
        object_id: 701,
        activation_ability_index: 1,
        activation_residual: "ManaLeg",
        cost: { type: "Cost", shards: ["Red"], generic: 0 },
        activation_cost: { type: "Exile", count: 1, zone: "Hand", filter: { type: "SelfRef" } },
      }),
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<ManaPaymentUI />);

    expect(screen.getByAltText("R")).toBeInTheDocument();
    expect(screen.queryByAltText("9")).not.toBeInTheDocument();
  });

  // pending_cast absent — fall back to the stack spell object's mana_cost.
  it("falls back to the stack spell object mana_cost when pending_cast is absent", () => {
    const spellObj = stackSpellObject(
      600,
      "Fallback Spell",
      { type: "Cost", shards: ["Blue"], generic: 3 },
    );
    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(600)],
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "CancelCast" }, { type: "PassPriority" }],
      });
    });

    render(<ManaPaymentUI />);

    expect(screen.getByAltText("3")).toBeInTheDocument();
    expect(screen.getByAltText("U")).toBeInTheDocument();
  });

  // CR 107.4f: With PayLife toggled on a ManaOrLife shard, dispatch carries PayLife.
  it("dispatches PayLife when the shard toggle is flipped", () => {
    const spellObj = stackSpellObject(
      200,
      "Dismember",
      {
        type: "Cost",
        shards: ["PhyrexianBlack", "PhyrexianBlack", "PhyrexianBlack"],
        generic: 1,
      },
    );

    const gameState = createGameState({
      objects: buildObjectMap(spellObj),
      stack: [spellStackEntry(200)],
      waiting_for: {
        type: "PhyrexianPayment",
        data: {
          player: 0,
          spell_object: 200,
          shards: [
            {
              shard_index: 0,
              color: "Black",
              options: { type: "ManaOrLife" },
            },
            {
              shard_index: 1,
              color: "Black",
              options: { type: "ManaOrLife" },
            },
            {
              shard_index: 2,
              color: "Black",
              options: { type: "ManaOrLife" },
            },
          ],
        },
      },
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [],
      });
    });

    render(<ManaPaymentUI />);

    // Three Phyrexian toggle buttons plus Pay and Cancel. Pick the first toggle
    // by matching the gray-800 background (unselected mana state).
    const allButtons = screen.getAllByRole("button");
    const toggles = allButtons.filter((b) =>
      b.className.includes("bg-gray-800"),
    );
    expect(toggles.length).toBe(3);
    // Click the first Phyrexian toggle (defaults to mana); flips to PayLife.
    fireEvent.click(toggles[0]);

    fireEvent.click(screen.getByRole("button", { name: "Pay" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "SubmitPhyrexianChoices",
      data: {
        choices: [
          { type: "PayLife" },
          { type: "PayMana" },
          { type: "PayMana" },
        ],
      },
    });
  });
});

describe("ManaSourceSelectionUI", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    dispatch.mockClear();
  });

  afterEach(() => {
    cleanup();
  });

  function seedManaSourceSelection(
    options: ManaSourceSelection[],
    {
      player = 0,
      objects = [],
    }: { player?: number; objects?: GameObject[] } = {},
  ) {
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(...objects)
      .params({ active_player: 0, turn_decision_controller: 0 })
      .manaSourceSelection({ player, options })
      .build();
    return setGameStoreForTest({ gameState });
  }

  function lastActivateSelection(): ManaSourceSelection {
    const calls = dispatch.mock.calls;
    const action = calls[calls.length - 1]?.[0];
    expect(action?.type).toBe("ActivateManaSource");
    if (action?.type !== "ActivateManaSource") {
      throw new Error("expected ActivateManaSource");
    }
    return action.data.selection;
  }

  it("renders Concrete Black pip, dispatches the engine-issued option, and Back returns to payment", () => {
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Basal Sliver")
      .withId(91)
      .build();
    const option = manaSourceOptionFactory.forSource(91).concrete("Black").build();
    seedManaSourceSelection([option], { objects: [source] });

    render(<ManaSourceSelectionUI />);

    expect(screen.getByAltText("B")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /basal sliver/i }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "ActivateManaSource",
      data: { selection: option },
    });
    expect(lastActivateSelection()).toBe(option);

    fireEvent.click(screen.getByRole("button", { name: /back to mana payment/i }));
    expect(dispatch).toHaveBeenCalledWith({ type: "BackToManaPayment" });
  });

  it("renders Colorless Concrete as C, not B", () => {
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Sol Ring")
      .withId(92)
      .build();
    const option = manaSourceOptionFactory.forSource(92).concrete("Colorless").build();
    seedManaSourceSelection([option], { objects: [source] });

    render(<ManaSourceSelectionUI />);

    expect(screen.getByAltText("C")).toBeInTheDocument();
    expect(screen.queryByAltText("B")).not.toBeInTheDocument();
  });

  it("Black Lotus shows three nominal mana with no selected-color pip", () => {
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Black Lotus")
      .withId(93)
      .build();
    const option = manaSourceOptionFactory.forSource(93).deferred(3).build();
    seedManaSourceSelection([option], { objects: [source] });

    render(<ManaSourceSelectionUI />);

    expect(screen.getByText("Black Lotus")).toBeInTheDocument();
    expect(screen.getByText("Base output: 3 mana")).toBeInTheDocument();
    expect(screen.getByText("Sacrifice")).toBeInTheDocument();
    expect(screen.queryByAltText("C")).not.toBeInTheDocument();
    expect(screen.queryByAltText("W")).not.toBeInTheDocument();
    expect(screen.queryByText(/^Any color$/i)).not.toBeInTheDocument();
  });

  it("a variable deferred source paints no WUBRG/C pips, even with leftover combination", () => {
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Variable Mana Witness")
      .withId(94)
      .build();
    const option = manaSourceOptionFactory.forSource(94).deferred("Variable").build();
    seedManaSourceSelection([option], { objects: [source] });

    render(<ManaSourceSelectionUI />);

    expect(screen.getByText("Variable Mana Witness")).toBeInTheDocument();
    expect(screen.getByText("Base amount determined on activation")).toBeInTheDocument();
    expect(screen.getByText("Sacrifice")).toBeInTheDocument();
    for (const pip of ["W", "U", "B", "R", "G", "C"]) {
      expect(screen.queryByAltText(pip)).not.toBeInTheDocument();
    }

    cleanup();
    useGameStore.getState().reset();

    const leftover = manaSourceOptionFactory
      .forSource(94)
      .deferred("Variable")
      .withCombination(["Red", "Green"])
      .build();
    seedManaSourceSelection([leftover], { objects: [source] });
    render(<ManaSourceSelectionUI />);

    expect(screen.getByText("Variable Mana Witness")).toBeInTheDocument();
    expect(screen.getByText("Sacrifice")).toBeInTheDocument();
    expect(screen.queryByAltText("R")).not.toBeInTheDocument();
    expect(screen.queryByAltText("G")).not.toBeInTheDocument();
  });

  it("a synthetic fixed combination paints two Black pips; sibling Concrete Black paints one", () => {
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Fixed Combination Witness")
      .withId(95)
      .build();
    const combination = manaSourceOptionFactory
      .forSource(95)
      .concrete("Black")
      .withCombination(["Black", "Black"])
      .build();
    seedManaSourceSelection([combination], { objects: [source] });

    render(<ManaSourceSelectionUI />);

    expect(screen.getAllByAltText("B")).toHaveLength(2);

    cleanup();
    useGameStore.getState().reset();

    const single = manaSourceOptionFactory.forSource(95).concrete("Black").build();
    seedManaSourceSelection([single], { objects: [source] });
    render(<ManaSourceSelectionUI />);

    expect(screen.getAllByAltText("B")).toHaveLength(1);
  });

  it("Lotus Petal shows one nominal mana and dispatches the exact option", () => {
    const source = gameObjectFactory.artifact().onBattlefield().named("Lotus Petal").withId(96).build();
    const option = manaSourceOptionFactory.forSource(96).deferred(1).build();
    seedManaSourceSelection([option], { objects: [source] });

    render(<ManaSourceSelectionUI />);

    expect(screen.getByText("Base output: 1 mana")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /lotus petal/i }));
    expect(lastActivateSelection()).toBe(option);
  });

  it("two identically named Petals dispatch the selected incarnation", () => {
    const firstSource = gameObjectFactory.artifact().onBattlefield().named("Lotus Petal").withId(101).build();
    const secondSource = gameObjectFactory.artifact().onBattlefield().named("Lotus Petal").withId(102).build();
    const first = manaSourceOptionFactory.forSource(101, 1).deferred(1).build();
    const second = manaSourceOptionFactory.forSource(102, 2).deferred(1).build();
    seedManaSourceSelection([first, second], {
      objects: [firstSource, secondSource],
    });

    render(<ManaSourceSelectionUI />);

    const buttons = screen.getAllByRole("button", { name: /lotus petal/i });
    expect(buttons).toHaveLength(2);
    expect(screen.getAllByText("Base output: 1 mana")).toHaveLength(2);
    fireEvent.click(buttons[1]);
    expect(lastActivateSelection()).toBe(second);
  });

  it("two abilities on one source dispatch the matching engine-issued option", () => {
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Fellwar Stone")
      .withId(97)
      .build();
    const white = manaSourceOptionFactory
      .forSource(97)
      .abilityIndex(0)
      .concrete("White")
      .build();
    const blue = manaSourceOptionFactory
      .forSource(97)
      .abilityIndex(1)
      .concrete("Blue")
      .build();
    seedManaSourceSelection([white, blue], {
      objects: [source],
    });

    render(<ManaSourceSelectionUI />);

    const buttons = screen.getAllByRole("button", { name: /fellwar stone/i });
    expect(buttons).toHaveLength(2);

    fireEvent.click(buttons[0]);
    expect(dispatch).toHaveBeenCalledWith({
      type: "ActivateManaSource",
      data: { selection: white },
    });
    expect(lastActivateSelection()).toBe(white);

    fireEvent.click(buttons[1]);
    expect(dispatch).toHaveBeenCalledWith({
      type: "ActivateManaSource",
      data: { selection: blue },
    });
    expect(lastActivateSelection()).toBe(blue);
  });

  it("T8/seat-gate: the prompt renders only for the seat the engine addressed", () => {
    // Rendering the component directly bypasses GamePage's outer gate, so the component's
    // own `waitingFor?.type !== "ManaSourceSelection" || !canAct` guard is genuinely the
    // expression under test. Emptiness here must not be a vacuous `return null`.
    const source = gameObjectFactory
      .artifact()
      .onBattlefield()
      .named("Basal Sliver")
      .withId(98)
      .build();
    const option = manaSourceOptionFactory.forSource(98).concrete("Black").build();
    seedManaSourceSelection([option], { player: 1, objects: [source] });
    const { container } = render(<ManaSourceSelectionUI />);
    expect(container).toBeEmptyDOMElement();

    // PINNED POSITIVE, same test: the emptiness above is satisfiable by a constant
    // `return null`, so the identical prompt on the LOCAL seat must render the dialog.
    cleanup();
    useGameStore.getState().reset();
    seedManaSourceSelection([option], { player: 0, objects: [source] });
    render(<ManaSourceSelectionUI />);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });
});
