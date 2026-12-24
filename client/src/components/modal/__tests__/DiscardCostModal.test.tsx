import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  InteractionId,
  ViewerInteraction,
} from "../../../adapter/generated/interaction/index.ts";
import type { GameObject, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPendingCast } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

type PayCostWaitingFor = Extract<WaitingFor, { type: "PayCost" }>;
type EffectZoneChoiceWaitingFor = Extract<WaitingFor, { type: "EffectZoneChoice" }>;

const buildPayCostWaitingFor = (
  data: PayCostWaitingFor["data"],
): PayCostWaitingFor => ({
  type: "PayCost",
  data,
});

const buildEffectZoneChoiceWaitingFor = (
  data: EffectZoneChoiceWaitingFor["data"],
): EffectZoneChoiceWaitingFor => ({
  type: "EffectZoneChoice",
  data,
});

const cancellablePrompts: Array<[string, WaitingFor]> = [
  [
    "PayCost ExileFromZone",
    buildPayCostWaitingFor({
      player: 0,
      kind: { type: "ExileFromZone", zone: "Graveyard" },
      choices: [],
      count: 1,
      min_count: 0,
      resume: { type: "Spell", Spell: buildPendingCast() },
    }),
  ],
  [
    "PayCost Reveal",
    buildPayCostWaitingFor({
      player: 0,
      kind: { type: "Reveal" },
      choices: [10],
      count: 1,
      min_count: 1,
      resume: { type: "Spell", Spell: buildPendingCast() },
    }),
  ],
  [
    "CollectEvidenceChoice",
    {
      type: "CollectEvidenceChoice",
      data: {
        player: 0,
        minimum_mana_value: 1,
        cards: [],
        resume: { type: "Casting", data: {} },
      },
    },
  ],
  [
    "CollectEvidenceChoice ManaAbility",
    {
      type: "CollectEvidenceChoice",
      data: {
        player: 0,
        minimum_mana_value: 3,
        cards: [],
        resume: { type: "ManaAbility", data: {} },
      },
    },
  ],
];

function makeObject(id: number, name: string, zone: GameObject["zone"] = "Hand"): GameObject {
  return buildGameObject({
    id,
    card_id: id,
    zone,
    name,
    timestamp: id,
  });
}

function setWaitingFor(
  waitingFor: WaitingFor,
  objects?: Record<string, GameObject>,
  viewerInteraction: ViewerInteraction | null = null,
  options: { allowsCancelCast?: boolean; manaValues?: Record<string, number> } = {},
) {
  const state = buildGameState({
    objects: objects ?? {},
    waiting_for: waitingFor,
    has_pending_cast: true,
    next_object_id: 100,
    ...(options.allowsCancelCast === undefined
      ? {}
      : { allows_cancel_cast: options.allowsCancelCast }),
    ...(options.manaValues === undefined
      ? {}
      : { derived: { mana_values: options.manaValues } }),
  });
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor,
    viewerInteraction,
  });
}

function effectZoneChoiceInteraction(interactionId: string): ViewerInteraction {
  return {
    waitingForKind: { simultaneous: null, terminal: false, code: "select" },
    authorizedSubmitters: [0],
    canSubmit: true,
    autoPassRecommended: false,
    opportunities: [
      {
        interactionId: interactionId as InteractionId,
        response: {
          type: "schema",
          data: {
            spec: {
              type: "select",
              data: {
                constraint: { type: "count", data: { min: 1, max: 1 } },
                confirm: "explicit",
              },
            },
            candidates: [],
          },
        },
        surfaces: [],
        progress: {
          selected: 0,
          minimum: 1,
          maximum: 1,
          aggregate: null,
          confirmable: false,
        },
      },
    ],
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
  };
}

describe("Discard cost modal", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    useMultiplayerStore.setState({ activePlayerId: 0 });
  });

  afterEach(() => {
    cleanup();
  });

  it("allows cancelling discard costs", () => {
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Discard" },
        choices: [],
        count: 1,
        min_count: 0,
        resume: { type: "Spell", Spell: buildPendingCast() },
      }),
    );

    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(dispatchMock).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it.each(cancellablePrompts)("allows cancelling %s", (_label, waitingFor) => {
    setWaitingFor(waitingFor);

    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(dispatchMock).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("shows cancel for a discard cost when engine allows_cancel_cast is true", () => {
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Discard" },
        choices: [],
        count: 1,
        min_count: 0,
        resume: { type: "Spell", Spell: buildPendingCast() },
      }),
      undefined,
      null,
      { allowsCancelCast: true },
    );

    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(dispatchMock).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it.each([
    [
      "PayCost Discard",
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Discard" },
        choices: [],
        count: 1,
        min_count: 0,
        resume: { type: "Spell", Spell: buildPendingCast() },
      }),
    ],
    ...cancellablePrompts,
  ] as Array<[string, WaitingFor]>)(
    "hides cancel for %s when engine allows_cancel_cast is false",
    (_label, waitingFor) => {
      setWaitingFor(waitingFor, undefined, null, { allowsCancelCast: false });

      render(<CardChoiceModal />);

      expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    },
  );

  it("shows cancel for a mana-ability collect-evidence cost when the engine allows it", () => {
    setWaitingFor(
      {
        type: "CollectEvidenceChoice",
        data: {
          player: 0,
          minimum_mana_value: 3,
          cards: [],
          resume: { type: "ManaAbility", data: {} },
        },
      },
      undefined,
      null,
      { allowsCancelCast: true },
    );

    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(dispatchMock).toHaveBeenCalledWith({ type: "CancelCast" });
  });

  // Surveillance Monitor ("you may collect evidence 4") with Fire // Ice in the graveyard.
  it("confirms a split card as evidence by the engine's combined mana value", () => {
    setWaitingFor(
      {
        type: "CollectEvidenceChoice",
        data: {
          player: 0,
          minimum_mana_value: 4,
          cards: [10],
          resume: { type: "Resolution", data: { source_id: 7 } },
        },
      },
      {
        10: {
          ...makeObject(10, "Fire", "Graveyard"),
          mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
        },
      },
      null,
      { manaValues: { 10: 4 } },
    );

    render(<CardChoiceModal />);
    expect(screen.getByRole("button", { name: "Collect (0/4)" })).toBeDisabled();
    fireEvent.click(screen.getByText("MV 4"));

    const confirm = screen.getByRole("button", { name: "Collect (4/4)" });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [10] } });
  });

  it("reads a card the engine publishes no mana value for as 0, never its mana cost", () => {
    setWaitingFor(
      {
        type: "CollectEvidenceChoice",
        data: {
          player: 0,
          minimum_mana_value: 4,
          cards: [10],
          resume: { type: "Resolution", data: { source_id: 7 } },
        },
      },
      {
        10: {
          ...makeObject(10, "Fire", "Graveyard"),
          mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
        },
      },
      null,
      { manaValues: {} },
    );

    render(<CardChoiceModal />);
    expect(screen.queryByText("MV 2")).toBeNull();
    fireEvent.click(screen.getByText("MV 0"));

    expect(screen.getByRole("button", { name: "Collect (0/4)" })).toBeDisabled();
  });

  it("offers no cancel for evidence collected by a resolving ability", () => {
    setWaitingFor({
      type: "CollectEvidenceChoice",
      data: {
        player: 0,
        minimum_mana_value: 1,
        cards: [],
        resume: { type: "Resolution", data: { source_id: 7 } },
      },
    });

    render(<CardChoiceModal />);

    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it.each([
    [
      "PayCost Sacrifice",
      {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "Sacrifice" },
          choices: [10],
          count: 1,
          min_count: 0,
          resume: { type: "Spell", Spell: buildPendingCast() },
        },
      } satisfies WaitingFor,
      { 10: makeObject(10, "Food Token", "Battlefield") },
    ],
    [
      "PayCost ReturnToHand",
      {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "ReturnToHand" },
          choices: [10],
          count: 1,
          min_count: 0,
          resume: { type: "Spell", Spell: buildPendingCast() },
        },
      } satisfies WaitingFor,
      { 10: makeObject(10, "Kor Skyfisher", "Battlefield") },
    ],
    [
      "BlightChoice",
      {
        type: "BlightChoice",
        data: {
          player: 0,
          counters: 1,
          creatures: [],
          pending_cast: buildPendingCast(),
        },
      } satisfies WaitingFor,
      {},
    ],
    [
      "HarmonizeTapChoice",
      {
        type: "HarmonizeTapChoice",
        data: {
          player: 0,
          eligible_creatures: [],
          pending_cast: buildPendingCast(),
        },
      } satisfies WaitingFor,
      {},
    ],
  ])("suppresses the modal for board-native %s", (_label, waitingFor, objects) => {
    setWaitingFor(waitingFor, objects);

    render(<CardChoiceModal />);

    expect(screen.queryByRole("button")).toBeNull();
  });

  it("handles discard prompts for mana ability costs", () => {
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Discard" },
        choices: [],
        count: 1,
        min_count: 0,
        resume: { type: "ManaAbility", ManaAbility: {} },
      }),
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Discard for mana ability")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it("defers battlefield untap selection to the native board layer", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
          player: 0,
          cards: [10, 11],
          count: 5,
          min_count: 0,
          up_to: true,
          source_id: 1,
          effect_kind: "Untap",
          zone: "Battlefield",
      }),
      {
        10: { ...makeObject(10, "Island"), zone: "Battlefield" },
        11: { ...makeObject(11, "Forest"), zone: "Battlefield" },
      },
    );

    render(<CardChoiceModal />);

    expect(screen.queryByRole("heading")).toBeNull();
  });

  it("describes optional attach selection without saying sacrifice and allows decline", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
          player: 0,
          cards: [10, 11],
          count: 2,
          min_count: 0,
          up_to: true,
          source_id: 19,
          effect_kind: "Attach",
          zone: "Battlefield",
      }),
      {
        10: { ...makeObject(10, "S.H.I.E.L.D. Spy Kit"), zone: "Battlefield" },
        11: { ...makeObject(11, "Vibranium Energy Daggers"), zone: "Battlefield" },
      },
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Attach")).toBeInTheDocument();
    expect(screen.getByText("Choose up to 2 Equipment to attach")).toBeInTheDocument();
    expect(screen.queryByText(/sacrifice/i)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Decline" }));

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [] },
    });
  });

  it("names a resolution-time cast pick as a cast, not a battlefield move", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
        player: 0,
        cards: [10, 11],
        count: 1,
        min_count: 0,
        up_to: true,
        source_id: 19,
        effect_kind: "CastFromZone",
        zone: "Exile",
      }),
      {
        10: { ...makeObject(10, "Opt"), zone: "Exile" },
        11: { ...makeObject(11, "Lightning Bolt"), zone: "Exile" },
      },
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Cast")).toBeInTheDocument();
    expect(screen.getByText("Choose up to 1 card to cast")).toBeInTheDocument();
    expect(screen.queryByText(/battlefield/i)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Loading Lightning Bolt" }));
    fireEvent.click(screen.getByRole("button", { name: "Cast (1/1)" }));

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [11] },
    });
  });

  it("describes library placement without saying battlefield", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
        player: 0,
        cards: [],
        count: 2,
        min_count: 0,
        up_to: false,
        source_id: 1,
        effect_kind: "PutAtLibraryPosition",
        zone: "Hand",
      }),
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Put on Library")).toBeInTheDocument();
    expect(screen.getByText("Choose 2 cards to put on top of your library")).toBeInTheDocument();
    expect(screen.queryByText(/battlefield/i)).not.toBeInTheDocument();
  });

  it("describes library bottom placement without saying top of your library", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
        player: 0,
        cards: [],
        count: 1,
        min_count: 0,
        up_to: false,
        source_id: 1,
        effect_kind: "PutAtLibraryPosition",
        zone: "Hand",
        library_position: { type: "Bottom" },
      }),
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Put on Library")).toBeInTheDocument();
    expect(
      screen.getByText("Choose 1 card to put on the bottom of your library"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/top of your library/i)).not.toBeInTheDocument();
  });

  it("describes exile selection without falling back to battlefield", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
        player: 0,
        cards: [10],
        count: 1,
        min_count: 0,
        up_to: false,
        source_id: 1,
        effect_kind: "Exile",
        zone: "Hand",
        destination: "Exile",
      }),
      { 10: makeObject(10, "Exile Target") },
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Exile")).toBeInTheDocument();
    expect(screen.getByText("Choose 1 card to exile")).toBeInTheDocument();
    expect(screen.queryByText(/battlefield/i)).not.toBeInTheDocument();
  });

  it("clears a prior zone-choice pick before confirming the next prompt", () => {
    const firstPrompt = buildEffectZoneChoiceWaitingFor({
      player: 0,
      cards: [10],
      count: 1,
      min_count: 0,
      up_to: false,
      source_id: 1,
      effect_kind: "ChangeZone",
      zone: "Graveyard",
      destination: "Battlefield",
    });
    const secondPrompt = buildEffectZoneChoiceWaitingFor({
      player: 0,
      cards: [11],
      count: 1,
      min_count: 0,
      up_to: false,
      source_id: 1,
      effect_kind: "ChangeZone",
      zone: "Graveyard",
      destination: "Battlefield",
    });
    const objects: Record<string, GameObject> = {
      10: { ...makeObject(10, "Midnight Reaper"), zone: "Graveyard" },
      11: { ...makeObject(11, "Verdant Sun's Avatar"), zone: "Graveyard" },
    };

    setWaitingFor(firstPrompt, objects);
    render(<CardChoiceModal />);

    fireEvent.click(screen.getByRole("button", { name: "Loading Midnight Reaper" }));

    act(() => {
      setWaitingFor(secondPrompt, objects);
    });

    const confirm = screen.getByRole("button", { name: "Put (0/1)" });
    expect(confirm).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Loading Verdant Sun's Avatar" }));
    fireEvent.click(confirm);

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [11] },
    });
  });

  it("retains a zone-choice pick when the same prompt is refreshed", () => {
    const prompt = buildEffectZoneChoiceWaitingFor({
      player: 0,
      cards: [10],
      count: 1,
      min_count: 0,
      up_to: false,
      source_id: 1,
      effect_kind: "ChangeZone",
      zone: "Graveyard",
      destination: "Battlefield",
    });
    const objects: Record<string, GameObject> = {
      10: { ...makeObject(10, "Midnight Reaper"), zone: "Graveyard" },
    };
    const interaction = effectZoneChoiceInteraction("zone-choice-1");

    setWaitingFor(prompt, objects, interaction);
    render(<CardChoiceModal />);

    fireEvent.click(screen.getByRole("button", { name: "Loading Midnight Reaper" }));

    act(() => {
      setWaitingFor(
        { ...prompt, data: { ...prompt.data } },
        objects,
        interaction,
      );
    });

    const confirm = screen.getByRole("button", { name: "Put (1/1)" });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [10] },
    });
  });

  it("clears a pick for a distinct zone-choice interaction with identical data", () => {
    const prompt = buildEffectZoneChoiceWaitingFor({
      player: 0,
      cards: [10],
      count: 1,
      min_count: 0,
      up_to: false,
      source_id: 1,
      effect_kind: "ChangeZone",
      zone: "Graveyard",
      destination: "Battlefield",
    });
    const objects: Record<string, GameObject> = {
      10: { ...makeObject(10, "Midnight Reaper"), zone: "Graveyard" },
    };

    setWaitingFor(prompt, objects, effectZoneChoiceInteraction("zone-choice-1"));
    render(<CardChoiceModal />);

    fireEvent.click(screen.getByRole("button", { name: "Loading Midnight Reaper" }));

    act(() => {
      setWaitingFor(
        { ...prompt, data: { ...prompt.data } },
        objects,
        effectZoneChoiceInteraction("zone-choice-2"),
      );
    });

    expect(screen.getByRole("button", { name: "Put (0/1)" })).toBeDisabled();
  });

  it("allocates any-combination mana with color steppers", () => {
    setWaitingFor({
      type: "ChooseManaColor",
      data: {
        player: 0,
        choice: {
          type: "AnyCombination",
          data: { count: 3, options: ["White", "Blue"] },
        },
        context: { type: "ManaAbility", data: {} },
      },
    });

    render(<CardChoiceModal />);

    const confirm = screen.getByRole("button", { name: "Confirm" });
    expect(confirm).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Add White mana" }));
    fireEvent.click(screen.getByRole("button", { name: "Add White mana" }));
    fireEvent.click(screen.getByRole("button", { name: "Add Blue mana" }));

    expect(screen.getByText("3 / 3 mana selected")).toBeInTheDocument();
    expect(confirm).toBeEnabled();
    expect(screen.getByRole("button", { name: "Add White mana" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Remove Blue mana" }));
    expect(screen.getByText("2 / 3 mana selected")).toBeInTheDocument();
    expect(confirm).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Add Blue mana" }));

    fireEvent.click(confirm);

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseManaColor",
      data: {
        choice: { type: "Combination", data: ["White", "White", "Blue"] },
      },
    });
  });

  it("does not duplicate a mana color when the prompt contains it more than once", () => {
    setWaitingFor({
      type: "ChooseManaColor",
      data: {
        player: 0,
        choice: {
          type: "AnyCombination",
          data: { count: 2, options: ["White", "White", "Blue"] },
        },
        context: { type: "ManaAbility", data: {} },
      },
    });

    render(<CardChoiceModal />);

    expect(screen.getAllByRole("button", { name: "Add White mana" })).toHaveLength(1);
    const confirm = screen.getByRole("button", { name: "Confirm" });

    fireEvent.click(screen.getByRole("button", { name: "Add White mana" }));
    fireEvent.click(screen.getByRole("button", { name: "Add White mana" }));

    expect(screen.getByText("2 / 2 mana selected")).toBeInTheDocument();
    expect(confirm).toBeEnabled();

    fireEvent.click(confirm);

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseManaColor",
      data: {
        choice: { type: "Combination", data: ["White", "White"] },
      },
    });
  });

  it("uses available width for single-color choices and dispatches the selected color", () => {
    setWaitingFor({
      type: "ChooseManaColor",
      data: {
        player: 0,
        choice: {
          type: "SingleColor",
          data: { options: ["White", "Blue", "Black", "Red", "Green", "Colorless"] },
        },
        context: { type: "ManaAbility", data: {} },
      },
    });

    render(<CardChoiceModal />);

    const dialog = screen
      .getByRole("heading", { name: "Choose Mana Color" })
      .closest(".card-scale-reset")?.parentElement;
    expect(dialog).toHaveClass("w-full", "lg:w-fit", "max-w-md");

    const colorless = screen.getByRole("button", { name: "Colorless" });
    expect(colorless.parentElement).toHaveClass(
      "w-full",
      "flex-wrap",
      "lg:w-fit",
    );

    fireEvent.click(colorless);
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseManaColor",
      data: { choice: { type: "SingleColor", data: "Colorless" }, count: 1 },
    });
  });

  it("suppresses battlefield return choices for board-native selection", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
          player: 0,
          cards: [10],
          count: 1,
          min_count: 0,
          up_to: false,
          source_id: 1,
          effect_kind: "ReturnToHand",
          zone: "Battlefield",
          destination: "Hand",
      }),
      {
        10: { ...makeObject(10, "Kor Skyfisher"), zone: "Battlefield" },
      },
    );

    render(<CardChoiceModal />);

    expect(screen.queryByRole("button")).toBeNull();
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("shows topdeck order and dispatches selected cards in click order", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
          player: 0,
          cards: [10, 11],
          count: 2,
          min_count: 0,
          up_to: false,
          source_id: 1,
          effect_kind: "PutAtLibraryPosition",
          zone: "Hand",
      }),
      {
        10: makeObject(10, "First Card"),
        11: makeObject(11, "Second Card"),
      },
    );

    render(<CardChoiceModal />);

    fireEvent.click(screen.getByRole("button", { name: /Second Card/i }));
    fireEvent.click(screen.getByRole("button", { name: /First Card/i }));

    expect(screen.getByText("2nd")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Put on top (Top -> 2nd)" }));

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [11, 10] },
    });
  });

  it("shows bottomdeck order and dispatches selected cards for bottom placement", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
        player: 0,
        cards: [10],
        count: 1,
        min_count: 0,
        up_to: false,
        source_id: 1,
        effect_kind: "PutAtLibraryPosition",
        zone: "Hand",
        library_position: { type: "Bottom" },
      }),
      {
        10: makeObject(10, "Component Card"),
      },
    );

    render(<CardChoiceModal />);

    fireEvent.click(screen.getByRole("button", { name: /Component Card/i }));

    expect(screen.getByText("Bottom")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Put on bottom (Bottom)" }));

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [10] },
    });
  });

  it("shows bottomdeck order for multi-card choices and dispatches in click order", () => {
    setWaitingFor(
      buildEffectZoneChoiceWaitingFor({
        player: 0,
        cards: [10, 11],
        count: 2,
        min_count: 0,
        up_to: false,
        source_id: 1,
        effect_kind: "PutAtLibraryPosition",
        zone: "Hand",
        library_position: { type: "Bottom" },
      }),
      {
        10: makeObject(10, "First Card"),
        11: makeObject(11, "Second Card"),
      },
    );

    render(<CardChoiceModal />);

    // Click Card A (10) first, then Card B (11)
    fireEvent.click(screen.getByRole("button", { name: /First Card/i }));
    expect(screen.getByText("Bottom")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Second Card/i }));
    // In engine submission order [10, 11], 10 is placed first and 11 is placed last,
    // so 11 ends at the very bottom and 10 is 2nd from the bottom.
    expect(screen.getByText("2nd")).toBeInTheDocument();
    expect(screen.getByText("Bottom")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Put on bottom (2nd -> Bottom)" }));

    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [10, 11] },
    });
  });

  it("renders reveal cost modal and dispatches selected card on confirm", () => {
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Reveal" },
        choices: [10, 11],
        count: 1,
        min_count: 1,
        resume: { type: "Spell", Spell: buildPendingCast() },
      }),
      {
        10: makeObject(10, "Llanowar Elves", "Hand"),
        11: makeObject(11, "Elvish Mystic", "Hand"),
      },
    );

    render(<CardChoiceModal />);

    expect(screen.getByText("Reveal from Hand")).toBeInTheDocument();
    expect(screen.getByText("Choose a card")).toBeInTheDocument();

    const confirmButton = screen.getByRole("button", { name: /^Reveal/i });
    expect(confirmButton).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: /Llanowar Elves/i }));
    expect(screen.getByRole("button", { name: "Reveal (1/1)" })).not.toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Reveal (1/1)" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [10] },
    });
  });

  it("resets Reveal selection across consecutive prompts with different eligible choices", () => {
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Reveal" },
        choices: [10],
        count: 1,
        min_count: 1,
        resume: { type: "Spell", Spell: buildPendingCast() },
      }),
      {
        10: makeObject(10, "Llanowar Elves", "Hand"),
        20: makeObject(20, "Elvish Mystic", "Hand"),
      },
    );

    const { rerender } = render(<CardChoiceModal />);

    // Select card 10 in the first prompt
    fireEvent.click(screen.getByRole("button", { name: /Llanowar Elves/i }));
    expect(screen.getByRole("button", { name: "Reveal (1/1)" })).not.toBeDisabled();

    // Rerender with a subsequent Reveal prompt offering only card 20
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Reveal" },
        choices: [20],
        count: 1,
        min_count: 1,
        resume: { type: "Spell", Spell: buildPendingCast() },
      }),
      {
        10: makeObject(10, "Llanowar Elves", "Hand"),
        20: makeObject(20, "Elvish Mystic", "Hand"),
      },
    );

    rerender(<CardChoiceModal />);

    // The selection must have reset: button is disabled at (0/1)
    const confirmButton = screen.getByRole("button", { name: "Reveal (0/1)" });
    expect(confirmButton).toBeDisabled();

    // Selecting card 20 now confirms with [20], not the stale [10]
    fireEvent.click(screen.getByRole("button", { name: /Elvish Mystic/i }));
    expect(screen.getByRole("button", { name: "Reveal (1/1)" })).not.toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Reveal (1/1)" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [20] },
    });
  });

  it("resets Reveal selection across consecutive prompts with the same eligible choices", () => {
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Reveal" },
        choices: [10],
        count: 1,
        min_count: 1,
        resume: {
          type: "Spell",
          Spell: buildPendingCast({
            pinned_pool_units: [1],
          }),
        },
      }),
      {
        10: makeObject(10, "Llanowar Elves", "Hand"),
      },
    );

    const { rerender } = render(<CardChoiceModal />);

    // Select card 10 in the first prompt
    fireEvent.click(screen.getByRole("button", { name: /Llanowar Elves/i }));
    expect(screen.getByRole("button", { name: "Reveal (1/1)" })).not.toBeDisabled();

    // Rerender with a second sequential Reveal prompt offering the same [10] choices list
    setWaitingFor(
      buildPayCostWaitingFor({
        player: 0,
        kind: { type: "Reveal" },
        choices: [10],
        count: 1,
        min_count: 1,
        resume: {
          type: "Spell",
          Spell: buildPendingCast({
            pinned_pool_units: [1, 2],
          }),
        },
      }),
      {
        10: makeObject(10, "Llanowar Elves", "Hand"),
      },
    );

    rerender(<CardChoiceModal />);

    // The second prompt must start unselected at (0/1) with confirm disabled even though choices is [10]
    const confirmButton = screen.getByRole("button", { name: "Reveal (0/1)" });
    expect(confirmButton).toBeDisabled();

    // Selecting card 10 enables confirm for the second prompt
    fireEvent.click(screen.getByRole("button", { name: /Llanowar Elves/i }));
    expect(screen.getByRole("button", { name: "Reveal (1/1)" })).not.toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Reveal (1/1)" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [10] },
    });
  });
});
