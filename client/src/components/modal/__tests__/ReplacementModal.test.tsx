import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Reorder } from "framer-motion";

import type {
  InteractionChoice, InteractionChoiceId, InteractionId, ViewerInteraction,
} from "../../../adapter/generated/interaction";
import type { DamageRow, ReplacementChoiceKind, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore, type GameStore } from "../../../stores/gameStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { ReplacementModal } from "../ReplacementModal.tsx";

const dispatchMock = vi.fn<GameStore["dispatch"]>().mockResolvedValue([]);
const submit = vi.hoisted(() => vi.fn());

vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch.ts")>(),
  dispatchInteraction: submit,
}));

function prompt(kind: ReplacementChoiceKind = { type: "Order" }, available = true): WaitingFor {
  return {
    type: "ReplacementChoice",
    data: {
      player: 0,
      candidate_count: 3,
      candidates: [
        { source_id: 10, source_name: "First source", description: "Double" },
        { source_id: 11, source_name: "Second source", description: "Add one" },
        { source_id: 12, source_name: "Third source", description: "Add three" },
      ],
      kind,
      ...(available ? {
        remember_identity: { player: 0, event: "GainLife", kind, candidates: [{ incarnation: 1 }] },
      } : {}),
    },
  };
}

function seed(waitingFor: WaitingFor) {
  act(() => useGameStore.setState({ waitingFor, dispatch: dispatchMock }));
}

beforeEach(() => {
  useGameStore.getState().reset();
  dispatchMock.mockClear();
  submit.mockReset().mockResolvedValue({ status: "applied" });
});
afterEach(cleanup);

function batchOffer(id: string): ViewerInteraction {
  function choice(index: number, token: string): InteractionChoice {
    return {
      id: token as InteractionChoiceId,
      status: { type: "available" },
      surfaces: [
        { type: "value", data: { role: "optionIndex", index: null, value: String(index) } },
        { type: "action", data: { code: "chooseReplacement", actionId: null } },
      ],
    };
  }
  return {
    waitingForKind: { code: "choose", terminal: false, simultaneous: null },
    authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false,
    attachmentFans: {}, attachmentViews: {}, availability: { type: "inputRequired" },
    opportunities: [{
      interactionId: id as InteractionId, surfaces: [],
      progress: { selected: 0, minimum: 1, maximum: 1, aggregate: null, confirmable: true },
      response: { type: "exactChoices", data: { choices: [
        choice(1, `${id}-next`),
        { ...choice(0, "rejected"), status: { type: "rejected", data: { reason: "unknownChoice" } } },
        { ...choice(0, "other"), surfaces: [
          { type: "action", data: { code: "chooseBranch", actionId: null } },
          { type: "value", data: { role: "optionIndex", index: null, value: "0" } },
        ] },
        choice(0, `${id}-shield`),
      ] } },
    }],
  };
}

function seedBatch(viewerInteraction: ViewerInteraction | null) {
  const angel = gameObjectFactory.creature(4, 4).onBattlefield().named("Serra Angel");
  const hits: DamageRow[] = [
    { occurrence: 4, source: 7, origin: { Object: 101 }, recipient: { Object: 101 }, via: [], incoming: 6, max: 2 },
    { occurrence: 5, source: 7, origin: { Object: 102 }, recipient: { Object: 102 }, via: [], incoming: 4, max: 2 },
    { occurrence: 8, source: 7, origin: { Object: 101 }, recipient: { Object: 102 }, via: [9], incoming: 2, max: 2 },
  ];
  const gameState = gameStateFactory.withPlayers({ id: 0 }, { id: 1 })
    .withObjects(
      angel.withId(101).build(), angel.withId(102).build(),
      gameObjectFactory.instant().withId(7).params({ zone: "Stack" }).named("Homing Lightning").build(),
      gameObjectFactory.instant().withId(9).inGraveyard().named("Harm's Way").build(),
    )
    .replacementChoice({
      player: 0, kind: { type: "DamageBatch" },
      candidates: [
        {
          source_id: 10, source_name: "Harm's Way", description: "Redirect damage",
          damage: { destination: { Player: 1 }, rows: hits },
        },
        {
          source_id: 11, source_name: "Furnace of Rath", description: "Double damage",
          damage: { rows: [{ ...hits[1], max: 4 }] },
        },
      ],
    }).build();
  setGameStoreForTest({ gameState, viewerInteraction, dispatch: dispatchMock });
}

describe("simultaneous damage replacements", () => {
  it("matches reordered choices by option index and displays distinct public hit histories", () => {
    seedBatch(batchOffer("first"));
    render(<ReplacementModal />);
    expect(screen.getByText("Choose which effect to apply next.")).toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.queryByRole("button", { name: "Confirm Order" })).toBeNull();
    const shield = screen.getByRole("button", { name: /Redirect damage/ });
    expect(shield).toHaveTextContent("Harm's Way #10");
    expect(shield).toHaveTextContent("Redirect to Opp 2");
    expect(shield).toHaveTextContent("Hit #4 on Serra Angel #101");
    expect(shield).toHaveTextContent("Hit #5 on Serra Angel #102");
    expect(shield).toHaveTextContent("Hit #8 on Serra Angel #102");
    expect(shield).toHaveTextContent("2 damage from Homing Lightning #7 · Max 2");
    expect(shield).toHaveTextContent("Original recipient · Serra Angel #101");
    expect(shield).toHaveTextContent("Redirected by Harm's Way #9");
    fireEvent.click(shield);
    expect(submit).toHaveBeenCalledExactlyOnceWith({
      interactionId: "first", response: { type: "choose", data: { choiceId: "first-shield" } },
    });
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("drops stale buttons and never substitutes a raw index for a missing choice", () => {
    seedBatch(batchOffer("old"));
    render(<ReplacementModal />);
    const old = screen.getByRole("button", { name: /Double damage/ });
    const current = batchOffer("current");
    const { response } = current.opportunities[0];
    if (response.type !== "exactChoices") throw new Error("fixture");
    response.data.choices.pop();
    seedBatch(current);
    expect(old).not.toBeInTheDocument();
    fireEvent.click(old);
    expect(screen.getByRole("button", { name: /Redirect damage/ })).toBeDisabled();
    expect(submit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Double damage/ }));
    expect(submit).toHaveBeenCalledExactlyOnceWith({
      interactionId: "current", response: { type: "choose", data: { choiceId: "current-next" } },
    });
    seedBatch(null);
    expect(screen.queryByRole("button")).toBeNull();
    seedBatch({ ...batchOffer("spectator"), canSubmit: false, authorizedSubmitters: [1] });
    expect(screen.queryByRole("button")).toBeNull();
    expect(dispatchMock).not.toHaveBeenCalled();
  });
});

describe("ReplacementModal", () => {
  it("submits a complete remembered permutation after keyboard reordering", async () => {
    const user = userEvent.setup();
    seed(prompt());
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox", { name: "Remember this choice this game" }));
    screen.getByRole("button", { name: "Move Add one at position 2 earlier" }).focus();
    await user.keyboard("{Enter}");
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacementAndRemember", data: { choice: { type: "Order", data: { order: [1, 0, 2] } } } });
  });

  it("remembers a singleton ordering with the engine's Order kind", () => {
    const singleton = prompt();
    if (singleton.type !== "ReplacementChoice") throw new Error("fixture");
    singleton.data.candidate_count = 1;
    singleton.data.candidates = singleton.data.candidates!.slice(0, 1);
    seed(singleton);
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: /Double/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacementAndRemember", data: { choice: { type: "Order", data: { order: [0] } } } });
  });

  it("keeps the ordinary choose-first action when unchecked", () => {
    seed(prompt());
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("button", { name: "Move Add one at position 2 earlier" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacement", data: { index: 1 } });
  });

  it.each([0, 1])("remembers optional branch %i as a branch, not an ordering", (index) => {
    const optional = prompt({ type: "OptionalBranch" });
    if (optional.type !== "ReplacementChoice") throw new Error("fixture");
    optional.data.candidate_count = 2;
    optional.data.candidates = [
      { source_id: 10, source_name: "Source", description: "Accept" },
      { source_id: 10, source_name: "Source", description: "Decline" },
    ];
    seed(optional);
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: index === 0 ? /Accept/ : /Decline/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacementAndRemember", data: { choice: { type: "Optional", data: { index } } } });
  });

  it("resets the checkbox for a new source incarnation with unchanged labels", () => {
    seed(prompt());
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("checkbox")).toBeChecked();
    const next = prompt();
    if (next.type !== "ReplacementChoice") throw new Error("fixture");
    next.data.remember_identity = { player: 0, event: "GainLife", kind: { type: "Order" }, candidates: [{ incarnation: 2 }] };
    seed(next);
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacement", data: { index: 0 } });
  });

  // #11007: framer writes an inline `touch-action` on a reorder item that
  // listens for its own drags, and that claims every vertical swipe starting
  // on it.
  it("leaves no inline touch-action on the ordering rows, so a swipe on a row scrolls", () => {
    // Reach guard: under happy-dom, an item that listens for its own drags
    // does carry framer's inline value, so its absence below is a real check.
    const { unmount } = render(
      <Reorder.Group axis="y" values={[0]} onReorder={vi.fn()}>
        <Reorder.Item value={0}>Row</Reorder.Item>
      </Reorder.Group>,
    );
    expect(screen.getByRole("listitem").style.getPropertyValue("touch-action")).toBe("pan-x");
    unmount();

    seed(prompt());
    render(<ReplacementModal />);
    const rows = screen.getAllByRole("listitem");
    expect(rows).toHaveLength(3);
    for (const row of rows) {
      expect(row.style.getPropertyValue("touch-action")).toBe("");
    }
  });

  it.each(["OptionalBranch", "SearchFoundDestination"] as const)("hides remember for ineligible %s", (type) => {
    seed(prompt({ type }, false));
    render(<ReplacementModal />);
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Double/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacement", data: { index: 0 } });
  });

  it("substitutes each ordering candidate's own source name", () => {
    // CR 616.1 + CR 616.1e: Rest in Peace and Nexus of Fate each redirect the
    // same graveyard move, so the affected object's controller chooses which to
    // apply first.
    const order: WaitingFor = {
      type: "ReplacementChoice",
      data: {
        player: 0,
        candidate_count: 2,
        candidates: [
          {
            source_id: 10,
            source_name: "Rest in Peace",
            description: "If a card or token would be put into a graveyard from anywhere, exile it instead.",
          },
          {
            source_id: 11,
            source_name: "Nexus of Fate",
            description: "If ~ would be put into a graveyard from anywhere, reveal ~ and shuffle it into its owner's library instead.",
          },
        ],
        kind: { type: "Order" },
      },
    };
    seed(order);
    render(<ReplacementModal />);

    expect(
      screen.getByText(
        "If Nexus of Fate would be put into a graveyard from anywhere, reveal Nexus of Fate and shuffle it into its owner's library instead.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/If a card or token would be put into a graveyard from anywhere/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/~/)).not.toBeInTheDocument();
  });

  it("keeps a same-source accept/decline pair on one replacement source", () => {
    // Clone's optional enter-as-a-copy replacement is one source shown as two
    // branches; its accept label is the card's replacement description.
    const optional: WaitingFor = {
      type: "ReplacementChoice",
      data: {
        player: 0,
        candidate_count: 2,
        candidates: [
          {
            source_id: 10,
            source_name: "Clone",
            description: "You may have ~ enter as a copy of any creature on the battlefield.",
          },
          {
            source_id: 10,
            source_name: "Clone",
            description: "Decline",
          },
        ],
        kind: { type: "OptionalBranch" },
      },
    };
    seed(optional);
    render(<ReplacementModal />);

    expect(
      screen.getByRole("button", {
        name: /You may have Clone enter as a copy of any creature on the battlefield\./,
      }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Decline/ })).toBeInTheDocument();
    expect(screen.queryByText(/~/)).not.toBeInTheDocument();
    expect(screen.getAllByText("Clone")).toHaveLength(2);
  });
});
