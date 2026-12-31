import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  InteractionChoiceId,
  InteractionId,
  InteractionPreview,
  InteractionPreviewRequest,
  ViewerInteraction,
} from "../../../adapter/generated/interaction";
import type { GameObject, WaitingFor } from "../../../adapter/types.ts";
import { previewInteractionResponse } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatchMock }));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../game/dispatch.ts")>()),
  previewInteractionResponse: vi.fn(),
}));

const previewMock = vi.mocked(previewInteractionResponse);

/** The engine choice id published for a hand card (deliberately not the object id). */
function choiceFor(objectId: number): InteractionChoiceId {
  return `choice-${objectId}` as InteractionChoiceId;
}

/** A viewer interaction carrying one `select` opportunity whose candidates are `cardIds`. */
function selectInteraction(interactionId: string, cardIds: number[]): ViewerInteraction {
  return {
    waitingForKind: { code: "select", simultaneous: null, terminal: false },
    authorizedSubmitters: [0],
    canSubmit: true,
    autoPassRecommended: false,
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
    opportunities: [{
      interactionId: interactionId as InteractionId,
      surfaces: [],
      progress: { selected: 0, minimum: 0, maximum: cardIds.length, aggregate: null, confirmable: false },
      response: {
        type: "schema",
        data: {
          spec: {
            type: "select",
            data: { constraint: { type: "count", data: { min: 0, max: cardIds.length } }, confirm: "explicit" },
          },
          candidates: cardIds.map((id) => ({
            id: choiceFor(id),
            status: { type: "available" },
            surfaces: [{
              type: "object",
              data: {
                role: "candidate",
                reference: String(id),
                name: null,
                index: null,
                zone: "hand",
                controller: 0,
                power: null,
                tapped: null,
              },
            }],
          })),
        },
      },
    }],
  } as unknown as ViewerInteraction;
}

/** The engine's answer to `request`: echoes its ids, confirmable or rejected. */
function engineAnswer(request: InteractionPreviewRequest, confirmable: boolean): InteractionPreview {
  return {
    requestId: request.requestId,
    interactionId: request.interactionId,
    status: confirmable ? { type: "confirmable" } : { type: "rejected", data: { reason: "constraintUnsatisfied" } },
    progress: { selected: 0, minimum: 0, maximum: null, aggregate: null, confirmable },
    outcome: confirmable ? "advanced" : "rejected",
    summaries: [],
  };
}

/** The preview seam answers by a predicate over the REQUESTED choice ids, never local counts. */
function engineAccepts(accepts: (choiceIds: string[]) => boolean) {
  previewMock.mockImplementation(async (request) => {
    const choiceIds = request.response.type === "select" ? request.response.data.choiceIds : [];
    return engineAnswer(request, accepts(choiceIds));
  });
}

function selectRequest(interactionId: string, choiceIds: string[]) {
  return expect.objectContaining({
    interactionId,
    response: { type: "select", data: { choiceIds } },
  });
}

/** Let in-flight preview answers settle. */
async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

const confirmButton = () => screen.getByRole("button", { name: /Discard \(/ });

function makeObject(id: number, name: string): GameObject {
  return buildGameObject({
    id,
    card_id: id,
    zone: "Hand",
    name,
    timestamp: id,
  });
}

function setWaitingFor(waitingFor: WaitingFor, objects?: Record<string, GameObject>) {
  const state = buildGameState({
    objects: objects ?? {},
    waiting_for: waitingFor,
    has_pending_cast: true,
    next_object_id: 100,
  });
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor,
  });
}

const hand = buildObjectMap(
  makeObject(1, "Alpha"),
  makeObject(2, "Bravo"),
  makeObject(3, "Cosmo"),
  makeObject(4, "Delta"),
);
const handIds = [1, 2, 3, 4];

describe("Discard bulk-select grid", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    previewMock.mockReset();
    // The seam's own no-capability answer, so an unexpected call cannot throw.
    previewMock.mockResolvedValue(null);
    useMultiplayerStore.setState({ activePlayerId: 0 });
    useGameStore.setState({ viewerInteraction: null });
  });
  afterEach(cleanup);

  it("DiscardToHandSize: select all (capped) then confirm dispatches exactly count ids", () => {
    setWaitingFor({ type: "DiscardToHandSize", data: { player: 0, count: 2, cards: handIds } }, hand);
    useGameStore.setState({ viewerInteraction: selectInteraction("i-x", handIds) });
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Select all" }));
    fireEvent.click(screen.getByRole("button", { name: /Discard \(2\/2\)/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [1, 2] } });
    // An exact discard keeps its own count rule: it never asks the ranged preview.
    expect(previewMock).not.toHaveBeenCalled();
  });

  it("Keep instead: keeping 2 of 4 dispatches the complementary 2 to discard", () => {
    setWaitingFor({ type: "DiscardToHandSize", data: { player: 0, count: 2, cards: handIds } }, hand);
    useGameStore.setState({ viewerInteraction: selectInteraction("i-x", handIds) });
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Keep instead" }));
    fireEvent.click(screen.getByRole("button", { name: /Alpha/i })); // keep 1
    fireEvent.click(screen.getByRole("button", { name: /Bravo/i })); // keep 2 -> keepCap reached
    fireEvent.click(screen.getByRole("button", { name: /Discard \(/ })); // confirm (avoids "Discard instead" toggle)
    const call = dispatchMock.mock.calls.find((c) => c[0].type === "SelectCards");
    expect(call?.[0].data.cards.slice().sort((a: number, b: number) => a - b)).toEqual([3, 4]); // complement of {1,2}
    expect(call?.[0].data.cards).toHaveLength(2);
    expect(previewMock).not.toHaveBeenCalled();
  });

  it("WardDiscardChoice (count 1): no Keep-instead toggle, confirm dispatches one id", () => {
    setWaitingFor({ type: "WardDiscardChoice", data: { player: 0, cards: handIds, pending_effect: {}, remaining: 1 } }, hand);
    useGameStore.setState({ viewerInteraction: selectInteraction("i-x", handIds) });
    render(<CardChoiceModal />);
    expect(screen.queryByRole("button", { name: "Keep instead" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Cosmo/i }));
    fireEvent.click(screen.getByRole("button", { name: /Discard \(/ })); // confirm button (avoids card badge "Discard")
    expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [3] } });
    expect(previewMock).not.toHaveBeenCalled();
  });

  it("DiscardChoice up_to: confirm with zero selected dispatches empty array", async () => {
    setWaitingFor({ type: "DiscardChoice", data: { player: 0, count: 3, cards: handIds, source_id: 9, effect_kind: "x", up_to: true } }, hand);
    useGameStore.setState({ viewerInteraction: selectInteraction("i-upto", handIds) });
    engineAccepts(() => true);
    render(<CardChoiceModal />);
    expect(screen.queryByRole("button", { name: "Keep instead" })).toBeNull(); // up-to: no keep framing
    await waitFor(() => expect(confirmButton()).toBeEnabled());
    fireEvent.click(confirmButton());
    expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [] } });
  });

  it("DiscardChoice up_to with min_count (\"discard one or more\"): confirm waits for the floor", async () => {
    setWaitingFor(
      { type: "DiscardChoice", data: { player: 0, count: 3, cards: handIds, source_id: 9, effect_kind: "x", up_to: true, min_count: 1 } },
      hand,
    );
    useGameStore.setState({ viewerInteraction: selectInteraction("i-floor", handIds) });
    engineAccepts((choiceIds) => choiceIds.length > 0);
    render(<CardChoiceModal />);
    expect(screen.getAllByText("Discard at least 1 card").length).toBeGreaterThan(0);
    expect(screen.getAllByText("Choose at least 1 card to discard").length).toBeGreaterThan(0);
    await settle();
    expect(previewMock).toHaveBeenCalledWith(selectRequest("i-floor", []));
    expect(confirmButton()).toBeDisabled();
    fireEvent.click(confirmButton());
    expect(dispatchMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Bravo/i }));
    await waitFor(() => expect(confirmButton()).toBeEnabled());
    fireEvent.click(confirmButton());
    expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [2] } });
  });

  it("DiscardChoice up_to without min_count keeps the up-to title and an enabled empty confirm", async () => {
    setWaitingFor({ type: "DiscardChoice", data: { player: 0, count: 3, cards: handIds, source_id: 9, effect_kind: "x", up_to: true } }, hand);
    useGameStore.setState({ viewerInteraction: selectInteraction("i-upto", handIds) });
    engineAccepts(() => true);
    render(<CardChoiceModal />);
    expect(screen.getAllByText("Discard up to 3 cards").length).toBeGreaterThan(0);
    expect(screen.queryByText(/at least/)).toBeNull();
    await waitFor(() => expect(confirmButton()).toBeEnabled());
  });

  describe("ranged discard readiness follows the engine's selection preview", () => {
    // Loamcrafter Faun: "you may discard one or more land cards" -> up_to with a floor of 1.
    const faunPrompt: WaitingFor = {
      type: "DiscardChoice",
      data: { player: 0, count: 3, cards: handIds, source_id: 9, effect_kind: "x", up_to: true, min_count: 1 },
    };
    // Miasma Demon: "you may discard any number of cards" -> up_to with no floor.
    const anyNumberPrompt: WaitingFor = {
      type: "DiscardChoice",
      data: { player: 0, count: 4, cards: handIds, source_id: 9, effect_kind: "x", up_to: true },
    };

    it("asks the engine about an empty floor-1 selection and keeps Confirm off when it rejects", async () => {
      setWaitingFor(faunPrompt, hand);
      useGameStore.setState({ viewerInteraction: selectInteraction("i-faun", handIds) });
      engineAccepts((choiceIds) => choiceIds.length > 0);
      render(<CardChoiceModal />);
      await settle();
      expect(previewMock).toHaveBeenCalledWith(selectRequest("i-faun", []));
      expect(confirmButton()).toBeDisabled();
      fireEvent.click(confirmButton());
      expect(dispatchMock).not.toHaveBeenCalled();
    });

    it("enables Confirm for a selection only when the engine accepts that selection", async () => {
      setWaitingFor(faunPrompt, hand);
      useGameStore.setState({ viewerInteraction: selectInteraction("i-faun", handIds) });
      // The engine refuses Alpha and accepts Bravo; both are one card, inside the printed range.
      engineAccepts((choiceIds) => choiceIds.join(",") === choiceFor(2));
      render(<CardChoiceModal />);

      fireEvent.click(screen.getByRole("button", { name: /Alpha/i }));
      await settle();
      expect(previewMock).toHaveBeenCalledWith(selectRequest("i-faun", [choiceFor(1)]));
      expect(confirmButton()).toBeDisabled();

      fireEvent.click(screen.getByRole("button", { name: /Alpha/i }));
      fireEvent.click(screen.getByRole("button", { name: /Bravo/i }));
      await waitFor(() => expect(confirmButton()).toBeEnabled());
      expect(previewMock).toHaveBeenCalledWith(selectRequest("i-faun", [choiceFor(2)]));
      fireEvent.click(confirmButton());
      expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [2] } });
    });

    it("enables an empty floor-0 Confirm when the engine accepts the empty answer", async () => {
      setWaitingFor(anyNumberPrompt, hand);
      useGameStore.setState({ viewerInteraction: selectInteraction("i-miasma", handIds) });
      engineAccepts(() => true);
      render(<CardChoiceModal />);
      await waitFor(() => expect(confirmButton()).toBeEnabled());
      expect(previewMock).toHaveBeenCalledWith(selectRequest("i-miasma", []));
      fireEvent.click(confirmButton());
      expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [] } });
    });

    it("keeps an empty floor-0 Confirm off when the engine rejects the empty answer", async () => {
      setWaitingFor(anyNumberPrompt, hand);
      useGameStore.setState({ viewerInteraction: selectInteraction("i-miasma", handIds) });
      engineAccepts(() => false);
      render(<CardChoiceModal />);
      await settle();
      expect(previewMock).toHaveBeenCalledWith(selectRequest("i-miasma", []));
      expect(confirmButton()).toBeDisabled();
    });

    it("keeps Confirm off while the engine's answer is pending, then follows it", async () => {
      setWaitingFor(anyNumberPrompt, hand);
      useGameStore.setState({ viewerInteraction: selectInteraction("i-miasma", handIds) });
      let answer: (preview: InteractionPreview | null) => void = () => {};
      let pending: InteractionPreviewRequest | undefined;
      previewMock.mockImplementation((request) => {
        pending = request;
        return new Promise((resolve) => {
          answer = resolve;
        });
      });
      render(<CardChoiceModal />);
      await settle();
      expect(pending).toBeDefined();
      expect(confirmButton()).toBeDisabled();
      await act(async () => {
        answer(engineAnswer(pending!, true));
      });
      await waitFor(() => expect(confirmButton()).toBeEnabled());
    });

    it("keeps Confirm off when the preview seam has no answer to give", async () => {
      setWaitingFor(anyNumberPrompt, hand);
      useGameStore.setState({ viewerInteraction: selectInteraction("i-miasma", handIds) });
      previewMock.mockResolvedValue(null);
      render(<CardChoiceModal />);
      await settle();
      expect(previewMock).toHaveBeenCalledWith(selectRequest("i-miasma", []));
      expect(confirmButton()).toBeDisabled();
    });
  });

  it("resets selection + keep-mode when a new prompt with a different card set arrives", () => {
    // Prompt 1: enable keep-mode and select a card.
    setWaitingFor({ type: "DiscardToHandSize", data: { player: 0, count: 2, cards: handIds } }, hand);
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Keep instead" }));
    fireEvent.click(screen.getByRole("button", { name: /Alpha/i }));
    expect(screen.getByRole("button", { name: "Discard instead" })).toBeInTheDocument(); // keep-mode on
    expect(screen.getByRole("status")).toHaveTextContent("Keep 1 of 2");

    // A fresh prompt whose eligible set differs (the hand shrank after discarding)
    // changes the content key, so React remounts the modal with clean state.
    act(() => {
      setWaitingFor({ type: "DiscardToHandSize", data: { player: 0, count: 2, cards: [2, 3, 4] } }, hand);
    });

    // Keep-mode off (toggle back to "Keep instead") and nothing selected.
    expect(screen.getByRole("button", { name: "Keep instead" })).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Discard 0 of 2");
  });

  it("preserves an in-progress selection across an unrelated re-render (no per-render wipe)", () => {
    // WardDiscardChoice passes a freshly-spread `data` literal, so the modal must
    // NOT reset on every parent re-render — e.g. an engine push that replaces
    // gameState without changing the eligible set (multiplayer/opponent action).
    setWaitingFor({ type: "WardDiscardChoice", data: { player: 0, cards: handIds, pending_effect: {}, remaining: 1 } }, hand);
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: /Cosmo/i })); // select 1 of 1
    expect(screen.getByRole("status")).toHaveTextContent("Discard 1 of 1");

    // Same eligible cards, new gameState reference -> parent re-renders and the
    // spread `data` literal is rebuilt, but the content key is unchanged so the
    // instance is reused and the selection survives.
    act(() => {
      setWaitingFor({ type: "WardDiscardChoice", data: { player: 0, cards: handIds, pending_effect: {}, remaining: 1 } }, hand);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Discard 1 of 1");
  });
});
