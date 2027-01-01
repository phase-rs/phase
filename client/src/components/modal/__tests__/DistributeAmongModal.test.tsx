import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { InteractionChoiceId, InteractionId, ViewerInteraction } from "../../../adapter/generated/interaction";
import type { AmountAssignmentControls, DamageRow, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";
import { DistributeAmongModal } from "../DistributeAmongModal.tsx";

const { dispatchMock, submit, controls } = vi.hoisted(() => ({
  dispatchMock: vi.fn(),
  submit: vi.fn(),
  controls: vi.fn<(rows: [number, number][], total: number) => Promise<AmountAssignmentControls>>(),
}));

vi.mock("../../../services/engineRuntime.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/engineRuntime.ts")>(),
  getAmountAssignmentControls: controls,
}));

vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch.ts")>(),
  dispatchInteraction: submit,
}));

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

type DistributeAmong = Extract<WaitingFor, { type: "DistributeAmong" }>;

function distributeAmongData(
  unit: DistributeAmong["data"]["unit"],
  scope?: DistributeAmong["data"]["scope"],
): DistributeAmong["data"] {
  return {
    player: 0,
    total: 2,
    targets: [{ Object: 101 }, { Object: 102 }],
    unit,
    ...(scope ? { scope } : {}),
  };
}

afterEach(() => {
  cleanup();
  dispatchMock.mockReset();
});

const hits: DamageRow[] = [
  { occurrence: 4, source: 7, origin: { Object: 101 }, recipient: { Object: 101 }, via: [], incoming: 6, max: 2 },
  { occurrence: 5, source: 7, origin: { Object: 102 }, recipient: { Object: 102 }, via: [], incoming: 4, max: 2 },
  { occurrence: 8, source: 7, origin: { Object: 101 }, recipient: { Object: 102 }, via: [9], incoming: 2, max: 2 },
];

function allocation(id: string, rows = hits): ViewerInteraction {
  return {
    waitingForKind: { code: "assignAmounts", terminal: false, simultaneous: null },
    authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false,
    attachmentFans: {}, attachmentViews: {}, availability: { type: "inputRequired" },
    opportunities: [{
      interactionId: id as InteractionId, surfaces: [],
      progress: { selected: 0, minimum: 2, maximum: 2, aggregate: 0, confirmable: false },
      response: {
        type: "schema",
        data: {
          spec: { type: "assignAmounts", data: { minTotal: 2, maxTotal: 2, exactTotal: 2 } },
          candidates: rows.map(({ max, recipient }, index) => ({
            id: `${id}-${index}` as InteractionChoiceId,
            status: { type: "available" },
            surfaces: [
              "Object" in recipient
                ? { type: "object", data: {
                    role: "damageTarget", index: null, reference: String(recipient.Object),
                    name: "Serra Angel", controller: 0, tapped: false, zone: "battlefield", power: 4,
                  } }
                : { type: "player", data: { role: "damageTarget", index: null, seat: recipient.Player } },
              { type: "amount", data: { min: 0, max, total: 2 } },
            ],
          })),
        },
      },
    }],
  };
}

function seedAllocation(viewerInteraction: ViewerInteraction | null, player = 0, rows = hits) {
  const angel = gameObjectFactory.creature(4, 4).onBattlefield().ownedBy(player).named("Serra Angel");
  const gameState = gameStateFactory.withPlayers({ id: 0 }, { id: 1 })
    .withObjects(
      angel.withId(101).build(), angel.withId(102).build(),
      gameObjectFactory.instant().withId(7).params({ zone: "Stack" }).named("Homing Lightning").build(),
      gameObjectFactory.instant().withId(9).inGraveyard().named("Harm's Way").build(),
    )
    .waitingFor({
      type: "DistributeAmong",
      data: {
        player, total: 2, unit: { type: "Damage" }, targets: rows.map((hit) => hit.recipient),
        scope: { type: "DamageReplacement", data: { destination: { Player: 1 }, rows } },
      },
    }).build();
  setGameStoreForTest({ gameMode: "online", gameState, viewerInteraction });
}

describe("damage redirection", () => {
  beforeEach(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    submit.mockReset().mockResolvedValue({ status: "applied" });
    controls.mockReset().mockImplementation(async (rows) => {
      const remaining = 2 - rows.reduce((sum, [, amount]) => sum + amount, 0);
      return {
        remaining, confirmable: true, exactConfirmable: remaining === 0,
        rows: rows.map(([max, amount]) => ({
          canIncrement: amount < max && remaining > 0,
          canDecrement: amount > 0,
        })),
      };
    });
  });

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null, gameMode: null });
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("submits only the selected hit on a repeated recipient after exact confirmation", async () => {
    seedAllocation(allocation("restored"));
    render(<CardChoiceModal />);
    await screen.findByText(/2 remaining/);
    expect(screen.getByText("Redirect to Opp 2")).toBeInTheDocument();
    expect(screen.getByText("Hit #4 on Serra Angel #101")).toBeInTheDocument();
    expect(screen.getByText("Hit #5 on Serra Angel #102")).toBeInTheDocument();
    expect(screen.getByText("2 damage from Homing Lightning #7 · Max 2")).toBeInTheDocument();
    expect(screen.getAllByText("Original recipient · Serra Angel #101")).toHaveLength(2);
    expect(screen.getByText("Redirected by Harm's Way #9")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Assign the remaining/ })).toBeNull();
    const plus = screen.getByRole("button", { name: "+ Hit #8 on Serra Angel #102" });
    const confirm = screen.getByRole("button", { name: "Confirm" });
    fireEvent.click(plus);
    await screen.findByText(/1 remaining/);
    expect(confirm).toBeDisabled();
    fireEvent.click(plus);
    await screen.findByText(/0 remaining/);
    expect(plus).toBeDisabled();
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(submit).toHaveBeenCalledExactlyOnceWith({
      interactionId: "restored",
      response: { type: "assignAmounts", data: { assignments: [{ choiceId: "restored-2", amount: 2 }] } },
    });
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("shows both original recipients of a merged hit with one redirect path and one stepper", async () => {
    const rows: DamageRow[] = [
      { ...hits[0], incoming: 3 },
      { ...hits[1], incoming: 3 },
      { ...hits[2], recipient: { Player: 0 }, additional_origins: [{ Object: 102 }] },
    ];
    seedAllocation(allocation("merged", rows), 0, rows);
    render(<CardChoiceModal />);
    await screen.findByText(/2 remaining/);
    expect(screen.getAllByText(/^Original recipient/).map((label) => label.textContent)).toEqual([
      "Original recipient · Serra Angel #101",
      "Original recipient · Serra Angel #102",
      "Original recipient · Serra Angel #101",
      "Original recipient · Serra Angel #102",
    ]);
    expect(screen.getByText("Redirected by Harm's Way #9")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^\+ Hit #8 / })).toBeEnabled();
  });

  it("uses row caps, decrement flags and the engine's exact gate even at zero remaining", async () => {
    const rows = [hits[0], hits[1], { ...hits[2], incoming: 1, max: 1 }];
    seedAllocation(allocation("limited", rows), 0, rows);
    render(<CardChoiceModal />);
    await screen.findByText(/2 remaining/);
    expect(controls).toHaveBeenCalledWith([[2, 0], [2, 0], [1, 0]], 2);
    const plus = screen.getByRole("button", { name: /^\+ Hit #8 / });
    const minus = screen.getByRole("button", { name: /^− Hit #8 / });
    fireEvent.click(plus);
    await screen.findByText(/1 remaining/);
    expect(plus).toBeDisabled();
    expect(minus).toBeEnabled();
    controls.mockResolvedValueOnce({
      remaining: 0, confirmable: false, exactConfirmable: false,
      rows: rows.map(() => ({ canIncrement: false, canDecrement: true })),
    });
    fireEvent.click(screen.getByRole("button", { name: /^\+ Hit #4 / }));
    await screen.findByText(/0 remaining/);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    fireEvent.click(minus);
    await screen.findByText(/1 remaining/);
    expect(controls).toHaveBeenLastCalledWith([[2, 1], [2, 0], [1, 0]], 2);
    expect(submit).not.toHaveBeenCalled();
  });

  it("resets identical rows on slot rotation and ignores a late exact result", async () => {
    seedAllocation(allocation("old"));
    render(<CardChoiceModal />);
    await screen.findByText(/2 remaining/);
    const plus = screen.getByRole("button", { name: /^\+ Hit #5 / });
    fireEvent.click(plus);
    await screen.findByText(/1 remaining/);
    let finish!: (value: AmountAssignmentControls) => void;
    controls.mockImplementationOnce(() => new Promise<AmountAssignmentControls>((resolve) => { finish = resolve; }));
    fireEvent.click(plus);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    seedAllocation(allocation("new"));
    await screen.findByText(/2 remaining/);
    expect(controls).toHaveBeenLastCalledWith([[2, 0], [2, 0], [2, 0]], 2);
    await act(async () => finish({
      remaining: 0, confirmable: true, exactConfirmable: true,
      rows: hits.map(() => ({ canDecrement: true, canIncrement: false })),
    }));
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^− Hit #5 / })).toBeDisabled();
    expect(submit).not.toHaveBeenCalled();
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("requires the acting viewer and a live allocation opportunity", async () => {
    seedAllocation(allocation("a"), 1);
    render(<CardChoiceModal />);
    expect(screen.queryByRole("dialog")).toBeNull();
    seedAllocation(null);
    expect(screen.queryByRole("dialog")).toBeNull();
    seedAllocation(allocation("mismatch", [hits[1], hits[0], hits[2]]));
    expect(screen.queryByRole("dialog")).toBeNull();
    seedAllocation({ ...allocation("a"), canSubmit: false });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(controls).not.toHaveBeenCalled();
    seedAllocation(allocation("a"));
    await screen.findByText(/2 remaining/);
    act(() => useMultiplayerStore.setState({ isSpectator: true }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(submit).not.toHaveBeenCalled();
    expect(dispatchMock).not.toHaveBeenCalled();
  });
});

describe("DistributeAmongModal", () => {
  it("formats canonical counter names for display", () => {
    const { rerender } = render(
      <DistributeAmongModal data={distributeAmongData({ type: "Counters", data: "P1P1" })} />,
    );

    expect(screen.getByText("Distribute 2 +1/+1 counter")).toBeInTheDocument();
    expect(
      screen.getByText("Assign at least 1 +1/+1 counter to each target. Remaining: 2"),
    ).toBeInTheDocument();

    rerender(
      <DistributeAmongModal data={distributeAmongData({ type: "Counters", data: "M1M1" })} />,
    );

    expect(screen.getByText("Distribute 2 -1/-1 counter")).toBeInTheDocument();
  });

  it("leaves generic counter names readable", () => {
    render(<DistributeAmongModal data={distributeAmongData({ type: "Counters", data: "lore" })} />);

    expect(screen.getByText("Distribute 2 lore counter")).toBeInTheDocument();
  });

  it("calls a divided prevention shield prevention, not damage", () => {
    render(<DistributeAmongModal data={distributeAmongData({ type: "Prevention" })} />);

    expect(screen.getByText("Distribute 2 damage prevention")).toBeInTheDocument();
    expect(
      screen.getByText("Assign at least 1 damage prevention to each target. Remaining: 2"),
    ).toBeInTheDocument();
  });

  it("allows a resolution-time division among any number of candidates", () => {
    render(
      <DistributeAmongModal
        data={distributeAmongData(
          { type: "Damage" },
          { type: "ResolutionCandidates", data: { pending_effect: {} } },
        )}
      />,
    );

    expect(
      screen.getByText(
        "Assign at least 1 damage to each one you choose, among any number of them. Remaining: 2",
      ),
    ).toBeInTheDocument();
    const confirm = screen.getByRole("button", { name: /confirm/i });
    expect(confirm).toBeDisabled();

    const [firstPlus] = screen.getAllByRole("button", { name: "+" });
    fireEvent.click(firstPlus);
    fireEvent.click(firstPlus);
    expect(confirm).toBeEnabled();

    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "DistributeAmong",
      data: { distribution: [[{ Object: 101 }, 2]] },
    });
  });

  it("still requires every announced target to receive a share", () => {
    render(<DistributeAmongModal data={distributeAmongData({ type: "Damage" })} />);

    const confirm = screen.getByRole("button", { name: /confirm/i });
    const [firstPlus] = screen.getAllByRole("button", { name: "+" });
    fireEvent.click(firstPlus);
    fireEvent.click(firstPlus);
    expect(confirm).toBeDisabled();
    fireEvent.click(confirm);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("assigns the remainder on resolution and omits untouched candidates", () => {
    render(
      <DistributeAmongModal
        data={distributeAmongData(
          { type: "Damage" },
          { type: "ResolutionCandidates", data: { pending_effect: {} } },
        )}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Assign the remaining 2 to Object 102" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "DistributeAmong",
      data: { distribution: [[{ Object: 102 }, 2]] },
    });
  });

  it("requires an announced life share on every target after assigning the remainder", () => {
    render(
      <DistributeAmongModal
        data={{
          ...distributeAmongData({ type: "Life" }),
          targets: [{ Player: 0 }, { Player: 1 }],
        }}
      />,
    );

    const confirm = screen.getByRole("button", { name: "Confirm" });
    const [firstMinus] = screen.getAllByRole("button", { name: "−" });
    fireEvent.click(screen.getByRole("button", { name: "Assign the remaining 2 to Opp 1" }));
    expect(confirm).toBeDisabled();
    fireEvent.click(firstMinus);
    fireEvent.click(screen.getByRole("button", { name: "Assign the remaining 1 to Opp 2" }));
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "DistributeAmong",
      data: { distribution: [[{ Player: 0 }, 1], [{ Player: 1 }, 1]] },
    });
  });

  it("clears a share and forwards object hover on the row", () => {
    const inspect = vi.spyOn(useUiStore.getState(), "inspectObject").mockImplementation(() => {});
    try {
      render(
        <DistributeAmongModal
          data={distributeAmongData({ type: "Counters", data: "P1P1" })}
        />,
      );

      const clear = screen.getByRole("button", { name: "Clear Object 101" });
      expect(clear.closest("[data-card-hover]")).not.toBeNull();
      fireEvent.pointerOver(clear);
      expect(inspect).toHaveBeenCalledWith(101, undefined, "hover", "side");

      expect(clear).toBeDisabled();
      fireEvent.click(screen.getByRole("button", { name: "Assign the remaining 2 to Object 101" }));
      fireEvent.click(clear);
      expect(clear).toBeDisabled();
      fireEvent.click(screen.getAllByRole("button", { name: "+" })[0]);
      fireEvent.click(screen.getByRole("button", { name: "Assign the remaining 1 to Object 102" }));
      fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
      expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
        type: "DistributeAmong",
        data: { distribution: [[{ Object: 101 }, 1], [{ Object: 102 }, 1]] },
      });
    } finally {
      inspect.mockRestore();
    }
  });
});
