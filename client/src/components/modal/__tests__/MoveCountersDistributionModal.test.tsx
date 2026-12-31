import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ViewerInteraction } from "../../../adapter/generated/interaction";
import { HIDDEN_CARD_NAME, type AmountAssignmentControls, type WaitingFor } from "../../../adapter/types.ts";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  counterRemovalInteraction,
  counterRemovalInteractionId,
  declineCounterChoice,
  firstCounterChoice,
  secondCounterChoice,
} from "../../../test/factories/counterRemovalInteractionFixture.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { BoardInteractionContext, useBoardInteractionState } from "../../board/BoardInteractionContext.tsx";
import { PermanentCard } from "../../board/PermanentCard.tsx";
import { CardChoiceModal } from "../CardChoiceModal.tsx";
import { DialogHost } from "../DialogHost.tsx";

const dispatchMock = vi.fn();
const dispatchInteractionMock = vi.fn();
const controlsMock = vi.fn<(rows: [number, number][], cap?: number, min?: number) => Promise<AmountAssignmentControls>>();

vi.mock("../../../services/engineRuntime.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/engineRuntime.ts")>(),
  getAmountAssignmentControls: (rows: [number, number][], cap?: number, min?: number) => controlsMock(rows, cap, min),
}));

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch.ts")>(),
  dispatchInteraction: (...args: unknown[]) => dispatchInteractionMock(...args),
}));

function CommittedAttackers({ ids }: { ids: number[] }) {
  const board = useBoardInteractionState();
  return (
    <BoardInteractionContext.Provider value={{ ...board, committedAttackerIds: new Set(ids) }}>
      {ids.map((id) => <PermanentCard key={id} objectId={id} />)}
    </BoardInteractionContext.Provider>
  );
}

function renderRemoval(
  maxTotal?: number,
  viewerInteraction: ViewerInteraction | null = null,
  player = 0,
  optionality?: Extract<WaitingFor, { type: "RemoveCountersChoice" }>["data"]["optionality"],
  faceDown = false,
  firstTapped = faceDown,
  attacking = false,
  minTotal?: number,
) {
  const controller = faceDown ? 1 : 0;
  const first = gameObjectFactory.creature(2, 2).onBattlefield().withId(7)
    .ownedBy(controller).controlledBy(controller)
    .named(faceDown ? HIDDEN_CARD_NAME : "Grizzly Bears")
    .params({ face_down: faceDown, tapped: firstTapped, counters: { P1P1: 1 } }).build();
  const second = gameObjectFactory.creature(2, 2).onBattlefield().withId(9)
    .ownedBy(controller).controlledBy(controller)
    .named(faceDown ? HIDDEN_CARD_NAME : "Runeclaw Bear")
    .params({ face_down: faceDown, tapped: attacking, counters: { P1P1: 1 } }).build();
  const gameState = gameStateFactory.withPlayers({ id: 0 }, { id: 1 })
    .withObjects(first, second)
    .removeCounters({
      player,
      available: [
        { object_id: first.id, counters: [["P1P1", 1]] },
        { object_id: second.id, counters: [["P1P1", faceDown ? 1 : 2]] },
      ],
      max_total: maxTotal,
      min_total: minTotal,
      optionality,
    })
    .build();
  setGameStoreForTest({ gameMode: "online", gameState, viewerInteraction });
  return render(
    <>
      {attacking ? <CommittedAttackers ids={[first.id, second.id]} /> : faceDown && (
        <>
          <PermanentCard objectId={first.id} />
          <PermanentCard objectId={second.id} />
        </>
      )}
      <DialogHost><CardChoiceModal /></DialogHost>
    </>,
  );
}

/** `interaction` with its amount-assignment spec requiring `minTotal`. */
function withMinimum(interaction: ViewerInteraction, minTotal: number): ViewerInteraction {
  return {
    ...interaction,
    opportunities: interaction.opportunities.map((opportunity) => {
      const { response } = opportunity;
      if (response.type !== "schema" || response.data.spec.type !== "assignAmounts") return opportunity;
      const spec = { ...response.data.spec, data: { ...response.data.spec.data, minTotal } };
      return { ...opportunity, response: { ...response, data: { ...response.data, spec } } };
    }),
  };
}

function plusButtons(): HTMLElement[] {
  return screen.getAllByRole("button", { name: /^\+ / });
}

async function increment(index: number) {
  await waitFor(() => expect(plusButtons()[index]).toHaveAttribute("aria-disabled", "false"));
  fireEvent.click(plusButtons()[index]);
}

async function remove() {
  const button = screen.getByRole("button", { name: "Remove" });
  await waitFor(() => expect(button).toBeEnabled());
  fireEvent.click(button);
}

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null });
});

describe("RemoveCountersModal", () => {
  beforeEach(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    controlsMock.mockReset().mockImplementation(async (rows, cap, min = 0) => {
      const selectedTotal = rows.reduce((total, [, amount]) => total + amount, 0);
      return {
        remaining: cap == null ? null : cap - selectedTotal,
        confirmable: selectedTotal >= min,
        exactConfirmable: cap != null && selectedTotal === cap,
        rows: rows.map(([max, amount]) => ({
          canIncrement: amount < max && (cap == null || selectedTotal < cap),
          canDecrement: amount > 0,
        })),
      };
    });
    dispatchMock.mockReset().mockResolvedValue(undefined);
    dispatchInteractionMock.mockReset().mockResolvedValue({ status: "applied" });
  });

  it("does not open the removal dialog for another player's prompt", () => {
    renderRemoval(2, null, 1);

    expect(screen.queryByRole("dialog", { name: "Remove counters" })).not.toBeInTheDocument();
  });

  it("applies the shared max_total across objects", async () => {
    renderRemoval(1);

    expect(await screen.findByText(/Remaining: 1/)).toBeInTheDocument();
    await increment(0);

    expect(await screen.findByText(/Remaining: 0/)).toBeInTheDocument();
    for (const button of plusButtons()) expect(button).toHaveAttribute("aria-disabled", "true");

    await remove();
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseCountersToRemove",
      data: { response: { type: "Remove", rows: [{ object_id: 7, counter_type: "P1P1", count: 1 }] } },
    });
  });

  it.each([null, counterRemovalInteraction()])("renders engine control state for the current draft", async (interaction) => {
    controlsMock.mockResolvedValue({
      remaining: 42,
      confirmable: false,
      exactConfirmable: false,
      rows: [
        { canIncrement: false, canDecrement: false },
        { canIncrement: true, canDecrement: false },
      ],
    });
    renderRemoval(2, interaction);

    expect(await screen.findByText(/Remaining: 42/)).toBeInTheDocument();
    expect(controlsMock).toHaveBeenCalledWith([[1, 0], [2, 0]], 2, 0);
    expect(plusButtons()[0]).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("button", { name: "Remove" })).toBeDisabled();
    await increment(1);
    await waitFor(() => expect(controlsMock).toHaveBeenLastCalledWith([[1, 0], [2, 1]], 2, 0));
  });

  it.each([null, withMinimum(counterRemovalInteraction(), 1)])(
    "keeps Remove disabled until the engine-published minimum is chosen",
    async (interaction) => {
      renderRemoval(1, interaction, 0, "Mandatory", false, false, false, 1);

      await waitFor(() => expect(controlsMock).toHaveBeenCalledWith(
        [[1, 0], [2, 0]],
        interaction ? 2 : 1,
        1,
      ));
      expect(screen.getByRole("button", { name: "Remove" })).toBeDisabled();
      await increment(0);
      await waitFor(() => expect(screen.getByRole("button", { name: "Remove" })).toBeEnabled());
    },
  );

  it("applies each object's uncapped budget and submits both +1/+1 rows", async () => {
    renderRemoval();

    expect(screen.getByText("Grizzly Bears")).toBeInTheDocument();
    expect(screen.getByText("Runeclaw Bear")).toBeInTheDocument();
    expect(screen.getAllByText("+1/+1")).toHaveLength(2);
    expect(screen.queryByText(/Remaining:/)).not.toBeInTheDocument();
    await increment(0);
    expect(plusButtons()[0]).toHaveAttribute("aria-disabled", "true");
    await increment(1);
    await increment(1);

    await waitFor(() => expect(screen.getByRole("button", { name: "Remove" })).toBeEnabled());
    expect(plusButtons()[1]).toHaveAttribute("aria-disabled", "true");
    await remove();
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseCountersToRemove",
      data: {
        response: {
          type: "Remove",
          rows: [
            { object_id: 7, counter_type: "P1P1", count: 1 },
            { object_id: 9, counter_type: "P1P1", count: 2 },
          ],
        },
      },
    });
  });

  it("retries a rejected controls query for a mandatory prompt", async () => {
    controlsMock.mockRejectedValueOnce(new Error("engine unavailable"));
    renderRemoval(2, null, 0, "Mandatory");

    const retry = await screen.findByRole("button", { name: "Retry" });
    expect(screen.queryByRole("button", { name: "Decline" })).not.toBeInTheDocument();
    expect(plusButtons()[0]).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(retry);

    await increment(0);
    expect(controlsMock.mock.calls.slice(0, 2)).toEqual([
      [[[1, 0], [2, 0]], 2, 0],
      [[[1, 0], [2, 0]], 2, 0],
    ]);
    await remove();
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "ChooseCountersToRemove",
      data: { response: { type: "Remove", rows: [{ object_id: 7, counter_type: "P1P1", count: 1 }] } },
    });
  });

  it("submits an empty elected removal", async () => {
    renderRemoval();

    expect(screen.queryByRole("button", { name: "Decline" })).not.toBeInTheDocument();
    await remove();
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseCountersToRemove",
      data: { response: { type: "Remove", rows: [] } },
    });
  });

  it("dispatches Decline for an optional raw removal prompt", async () => {
    renderRemoval(undefined, null, 0, "Optional");

    await increment(0);
    fireEvent.click(screen.getByRole("button", { name: "Decline" }));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "ChooseCountersToRemove",
      data: { response: { type: "Decline" } },
    });
    expect(dispatchInteractionMock).not.toHaveBeenCalled();
  });

  it("submits both +1/+1 rows using their distinct interaction choice IDs", async () => {
    renderRemoval(2, counterRemovalInteraction());

    expect(screen.queryByRole("button", { name: "Decline" })).not.toBeInTheDocument();
    await increment(0);
    await increment(1);
    await remove();

    expect(dispatchInteractionMock).toHaveBeenCalledWith({
      interactionId: counterRemovalInteractionId,
      response: {
        type: "assignAmounts",
        data: { assignments: [
          { choiceId: firstCounterChoice, amount: 1 },
          { choiceId: secondCounterChoice, amount: 1 },
        ] },
      },
    });
  });

  it.each([
    { firstTapped: true, attacking: false },
    { firstTapped: false, attacking: false },
    { firstTapped: true, attacking: true },
  ])("links masked rows by hover and focus ($attacking attacking, first tapped: $firstTapped)", async ({ firstTapped, attacking }) => {
    const { cardPreviewMode, cardPreviewHoverDelayMs } = usePreferencesStore.getState();
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
    try {
      const interaction = counterRemovalInteraction(false, true, firstTapped, attacking);
      const { container } = renderRemoval(2, interaction, 0, undefined, true, firstTapped, attacking);

      const dialog = within(screen.getByRole("dialog", { name: "Remove counters" }));
      const tapped = dialog.getByText("Object #7");
      const untapped = dialog.getByText("Object #9");
      const tappedPermanent = container.querySelector('[data-permanent-card="7"]');
      const untappedPermanent = container.querySelector('[data-permanent-card="9"]');
      expect(dialog.queryAllByText("Tapped")).toHaveLength(attacking ? 2 : Number(firstTapped));
      expect(screen.getAllByRole("img", { name: "Card back" })).toHaveLength(2);
      if (attacking) {
        expect(tappedPermanent?.querySelector(".ring-orange-400")).toBeInTheDocument();
        expect(untappedPermanent?.querySelector(".ring-orange-400")).toBeInTheDocument();
      }
      expect(screen.queryByText(HIDDEN_CARD_NAME)).not.toBeInTheDocument();

      fireEvent.pointerEnter(tapped, { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(7);
      expect(tappedPermanent?.querySelector("[data-removal-highlight]")).toHaveTextContent("Object #7");
      if (attacking) expect(tappedPermanent?.querySelector(".ring-orange-400")).toBeInTheDocument();
      expect(untappedPermanent?.querySelector("[data-removal-highlight]")).not.toBeInTheDocument();
      fireEvent.pointerLeave(tapped, { pointerType: "mouse" });
      fireEvent.pointerEnter(untapped, { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(9);
      expect(untappedPermanent?.querySelector("[data-removal-highlight]")).toHaveTextContent("Object #9");
      if (attacking) expect(untappedPermanent?.querySelector(".ring-orange-400")).toBeInTheDocument();
      expect(tappedPermanent?.querySelector("[data-removal-highlight]")).not.toBeInTheDocument();

      const firstIncrement = await screen.findByRole("button", { name: "+ Object #7 +1/+1" });
      const secondIncrement = screen.getByRole("button", { name: "+ Object #9 +1/+1" });
      await waitFor(() => expect(firstIncrement).toHaveAttribute("aria-disabled", "false"));
      act(() => firstIncrement.focus());
      expect(firstIncrement).toHaveFocus();
      expect(tappedPermanent?.querySelector("[data-removal-highlight]")).toBeInTheDocument();
      expect(untappedPermanent?.querySelector("[data-removal-highlight]")).not.toBeInTheDocument();
      fireEvent.pointerLeave(untapped, { pointerType: "mouse" });
      act(() => secondIncrement.focus());
      expect(secondIncrement).toHaveFocus();
      expect(untappedPermanent?.querySelector("[data-removal-highlight]")).toBeInTheDocument();
      expect(tappedPermanent?.querySelector("[data-removal-highlight]")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "- Object #9 +1/+1" })).toHaveAttribute("aria-disabled", "true");

      fireEvent.click(secondIncrement);
      await remove();
      expect(dispatchInteractionMock).toHaveBeenCalledWith({
        interactionId: counterRemovalInteractionId,
        response: { type: "assignAmounts", data: { assignments: [{ choiceId: secondCounterChoice, amount: 1 }] } },
      });
    } finally {
      useUiStore.getState().dismissPreview();
      usePreferencesStore.setState({ cardPreviewMode, cardPreviewHoverDelayMs });
    }
  });

  it.each([
    { input: "mouse", objectId: 7, choiceId: firstCounterChoice },
    { input: "mouse", objectId: 9, choiceId: secondCounterChoice },
    { input: "keyboard", objectId: 7, choiceId: firstCounterChoice },
    { input: "keyboard", objectId: 9, choiceId: secondCounterChoice },
  ])("keeps both attackers identifiable during narrow Peek with $input on Object #$objectId", async ({ input, objectId, choiceId }) => {
    vi.stubGlobal("innerWidth", 480);
    try {
      const user = userEvent.setup();
      const interaction = counterRemovalInteraction(false, true, true, true);
      const { container } = renderRemoval(2, interaction, 0, undefined, true, true, true);
      const dialog = screen.getByRole("dialog", { name: "Remove counters" });
      const chooser = within(dialog);
      const selectedRow = chooser.getByRole("button", { name: `+ Object #${objectId} +1/+1` });
      const peek = chooser.getByRole("button", { name: "Move dialog out of the way" });
      const host = dialog.closest<HTMLElement>(".fixed.inset-0.z-40")!;
      expect(dialog).toHaveClass("h-full", "lg:h-auto");
      await waitFor(() => expect(selectedRow).toHaveAttribute("aria-disabled", "false"));

      async function activate(button: HTMLElement) {
        if (input === "mouse") {
          await user.click(button);
        } else {
          for (let tabs = 0; document.activeElement !== button && tabs < 16; tabs++) {
            await user.tab();
          }
          expect(button).toHaveFocus();
          await user.keyboard("{Enter}");
        }
      }

      await activate(selectedRow);
      await chooser.findByText("Remaining: 1");
      expect(container.querySelector(`[data-permanent-card="${objectId}"] [data-removal-highlight]`))
        .toBeVisible();
      await activate(peek);
      const restore = screen.getByRole("button", { name: "Restore dialog" });
      expect(restore).toHaveClass("left-3");
      expect(host).toHaveStyle({ pointerEvents: "none" });
      expect(container.querySelector("[data-removal-highlight]")).not.toBeInTheDocument();

      for (const id of [7, 9]) {
        const label = chooser.getByText(`Object #${id}`).textContent!;
        const permanent = container.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
        expect(within(permanent).getByText(label)).toBeVisible();
        expect(within(permanent).getByRole("img", { name: "Card back" })).toBeVisible();
        expect(within(permanent).getAllByRole("img")).toHaveLength(1);
        expect(permanent.querySelector(".ring-orange-400")).toBeVisible();
      }

      await activate(restore);
      expect(restore).not.toBeInTheDocument();
      expect(host).not.toHaveStyle({ pointerEvents: "none" });
      await activate(chooser.getByRole("button", { name: "Remove" }));
      expect(dispatchInteractionMock).toHaveBeenCalledExactlyOnceWith({
        interactionId: counterRemovalInteractionId,
        response: { type: "assignAmounts", data: { assignments: [{ choiceId, amount: 1 }] } },
      });

      act(() => useGameStore.setState({ waitingFor: null }));
      expect(container.querySelector('[data-permanent-card="7"]')).not.toHaveTextContent("Object #7");
      expect(container.querySelector('[data-permanent-card="9"]')).not.toHaveTextContent("Object #9");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it.each([
    { objectId: 7, otherId: 9, choiceId: firstCounterChoice },
    { objectId: 9, otherId: 7, choiceId: secondCounterChoice },
  ])("links a long press to masked Object #$objectId and submits its choice", async ({ objectId, otherId, choiceId }) => {
    const interaction = counterRemovalInteraction(false, true, false);
    const { container } = renderRemoval(2, interaction, 0, undefined, true, false);
    const incrementButton = screen.getByRole("button", { name: `+ Object #${objectId} +1/+1` });
    await waitFor(() => expect(incrementButton).toHaveAttribute("aria-disabled", "false"));

    const pointer = { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 };
    const inspectedBeforePress = useUiStore.getState().inspectedObjectId;
    const requestsBeforePress = controlsMock.mock.calls.length;
    vi.useFakeTimers();
    try {
      fireEvent.pointerEnter(incrementButton, pointer);
      fireEvent.pointerDown(incrementButton, pointer);
      expect(container.querySelector("[data-removal-highlight]")).not.toBeInTheDocument();
      act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
      fireEvent.pointerUp(incrementButton, pointer);
      fireEvent.pointerLeave(incrementButton, pointer);
      fireEvent.click(incrementButton);
    } finally {
      vi.useRealTimers();
    }

    expect(container.querySelector(`[data-permanent-card="${objectId}"] [data-removal-highlight]`))
      .toHaveTextContent(`Object #${objectId}`);
    expect(container.querySelector(`[data-permanent-card="${otherId}"] [data-removal-highlight]`))
      .not.toBeInTheDocument();
    expect(screen.getAllByRole("img", { name: "Card back" })).toHaveLength(2);
    expect(useUiStore.getState().inspectedObjectId).toBe(inspectedBeforePress);
    expect(controlsMock).toHaveBeenCalledTimes(requestsBeforePress);

    fireEvent.pointerDown(incrementButton, pointer);
    fireEvent.pointerUp(incrementButton, pointer);
    fireEvent.click(incrementButton);
    await remove();
    expect(dispatchInteractionMock).toHaveBeenCalledExactlyOnceWith({
      interactionId: counterRemovalInteractionId,
      response: { type: "assignAmounts", data: { assignments: [{ choiceId, amount: 1 }] } },
    });
  });

  it("keeps keyboard focus and the board highlight during a controls refresh", async () => {
    const user = userEvent.setup();
    renderRemoval(2, counterRemovalInteraction());
    const { container } = render(<PermanentCard objectId={9} />);
    const permanent = container.querySelector('[data-permanent-card="9"]');
    const incrementButton = screen.getByRole("button", { name: /^\+ Runeclaw Bear/ });
    const decrementButton = screen.getByRole("button", { name: /^- Runeclaw Bear/ });

    await screen.findByText(/Remaining: 2/);
    let resolveRefresh!: (controls: AmountAssignmentControls) => void;
    controlsMock.mockReturnValueOnce(new Promise((resolve) => { resolveRefresh = resolve; }));

    act(() => incrementButton.focus());
    expect(incrementButton).toHaveFocus();
    expect(permanent?.querySelector("[data-removal-highlight]")).toBeInTheDocument();
    await user.keyboard("{Enter}");

    expect(controlsMock).toHaveBeenLastCalledWith([[1, 0], [2, 1]], 2, 0);
    expect(incrementButton).toHaveFocus();
    expect(permanent?.querySelector("[data-removal-highlight]")).toBeInTheDocument();
    expect(incrementButton).toBeEnabled();
    expect(incrementButton).toHaveAttribute("aria-disabled", "true");
    expect(decrementButton).toHaveAttribute("aria-disabled", "true");

    const requestCount = controlsMock.mock.calls.length;
    fireEvent.click(incrementButton);
    fireEvent.click(decrementButton);
    expect(controlsMock).toHaveBeenCalledTimes(requestCount);

    await act(async () => resolveRefresh({
      remaining: 1,
      confirmable: true,
      exactConfirmable: false,
      rows: [
        { canIncrement: true, canDecrement: false },
        { canIncrement: true, canDecrement: true },
      ],
    }));
    expect(incrementButton).toHaveAttribute("aria-disabled", "false");
    expect(incrementButton).toHaveFocus();
    await user.keyboard("{Enter}");
    await remove();

    expect(dispatchInteractionMock).toHaveBeenCalledExactlyOnceWith({
      interactionId: counterRemovalInteractionId,
      response: { type: "assignAmounts", data: { assignments: [{ choiceId: secondCounterChoice, amount: 2 }] } },
    });
  });

  it("elects zero through the schema even when decline is offered", async () => {
    renderRemoval(2, counterRemovalInteraction(true));

    await remove();
    expect(dispatchInteractionMock).toHaveBeenCalledWith({
      interactionId: counterRemovalInteractionId,
      response: { type: "assignAmounts", data: { assignments: [] } },
    });
  });

  it("submits the provided decline choice even with an amount selected", async () => {
    renderRemoval(2, counterRemovalInteraction(true));

    await increment(0);
    fireEvent.click(screen.getByRole("button", { name: "Decline" }));
    expect(dispatchInteractionMock).toHaveBeenCalledExactlyOnceWith({
      interactionId: counterRemovalInteractionId,
      response: { type: "choose", data: { choiceId: declineCounterChoice } },
    });
    expect(dispatchMock).not.toHaveBeenCalled();
  });
});
