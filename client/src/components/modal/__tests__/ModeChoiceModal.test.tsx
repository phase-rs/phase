import { act, cleanup, fireEvent, render, screen, waitForElementToBeRemoved } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ModalChoice, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, buildPendingCast } from "../../../test/factories/gameStateFactory.ts";
import { ModeChoiceModal } from "../ModeChoiceModal.tsx";

const dispatchMock = vi.hoisted(() => vi.fn());

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

function singleChoiceModal(): ModalChoice {
  return {
    min_choices: 1,
    max_choices: 1,
    mode_count: 2,
    mode_descriptions: ["You gain 2 life.", "You lose 2 life."],
    allow_repeat_modes: false,
  };
}

function setWaitingFor(waitingFor: WaitingFor) {
  const gameState = buildGameState({
    objects: {},
    priority_player: 0,
    waiting_for: waitingFor,
  });

  useGameStore.setState({
    gameState,
    waitingFor,
  });
}

describe("ModeChoiceModal", () => {
  beforeEach(() => {
    dispatchMock.mockReset();
    dispatchMock.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
  });

  it("shows a Cancel affordance for an activated modal ability (CR 602.2b) and dispatches CancelCast", () => {
    setWaitingFor({
      type: "AbilityModeChoice",
      data: {
        player: 0,
        modal: singleChoiceModal(),
        source_id: 90,
        mode_abilities: [],
        is_activated: true,
      },
    });

    render(<ModeChoiceModal />);

    // Both mode rows render; single-choice modes auto-dispatch on click.
    expect(screen.getByText("You gain 2 life.")).toBeInTheDocument();
    const cancel = screen.getByRole("button", { name: "Cancel" });
    fireEvent.click(cancel);
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  it("hides the Cancel affordance for a triggered modal ability (CR 603.3c)", () => {
    setWaitingFor({
      type: "AbilityModeChoice",
      data: {
        player: 0,
        modal: singleChoiceModal(),
        source_id: 90,
        mode_abilities: [],
        is_activated: false,
      },
    });

    render(<ModeChoiceModal />);

    expect(screen.getByText("You gain 2 life.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();
  });

  it("keeps the Cancel affordance for a modal spell (regression guard)", () => {
    setWaitingFor({
      type: "ModeChoice",
      data: {
        player: 0,
        modal: singleChoiceModal(),
        pending_cast: buildPendingCast({ object_id: 50 }),
      },
    });

    render(<ModeChoiceModal />);

    const cancel = screen.getByRole("button", { name: "Cancel" });
    fireEvent.click(cancel);
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  it("keeps the dialog mounted through its exit animation when the prompt closes", async () => {
    setWaitingFor({
      type: "ModeChoice",
      data: {
        player: 0,
        modal: singleChoiceModal(),
        pending_cast: buildPendingCast({ object_id: 50 }),
      },
    });

    render(<ModeChoiceModal />);
    const dialog = screen.getByRole("dialog");
    expect(dialog).toBeInTheDocument();

    act(() => {
      useGameStore.setState({
        waitingFor: null,
        gameState: buildGameState({ objects: {}, priority_player: 0, waiting_for: undefined }),
      });
    });

    // Still in the DOM while it fades (role query would miss it: aria-hidden
    // retires it from the accessibility tree the instant the exit starts).
    expect(dialog).toBeInTheDocument();
    await waitForElementToBeRemoved(dialog);
  });

  it("retires the departing dialog's buttons the instant its exit starts", async () => {
    setWaitingFor({
      type: "ModeChoice",
      data: {
        player: 0,
        modal: singleChoiceModal(),
        pending_cast: buildPendingCast({ object_id: 50 }),
      },
    });

    render(<ModeChoiceModal />);
    const cancel = screen.getByRole("button", { name: "Cancel" });
    dispatchMock.mockClear();

    act(() => {
      useGameStore.setState({
        waitingFor: null,
        gameState: buildGameState({ objects: {}, priority_player: 0, waiting_for: undefined }),
      });
    });

    const overlay = cancel.closest('[aria-hidden="true"]');
    expect(overlay).toHaveAttribute("inert");
    expect(overlay).toHaveClass("pointer-events-none");

    await waitForElementToBeRemoved(cancel);
    // A stale click, had it reached the handler, would dispatch against
    // whatever prompt replaces this one; confirm nothing was dispatched.
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("labels Cryptic Command's targetless Counter mode as (no legal targets), never (already chosen), and enforces a 2-mode cap", () => {
    const crypticModal: ModalChoice = {
      min_choices: 2,
      max_choices: 2,
      mode_count: 4,
      mode_descriptions: [
        "Counter target spell.",
        "Return target permanent to its owner's hand.",
        "Tap all creatures your opponents control.",
        "Draw a card.",
      ],
      allow_repeat_modes: false,
    };
    setWaitingFor({
      type: "ModeChoice",
      data: {
        player: 0,
        modal: crypticModal,
        pending_cast: buildPendingCast({ object_id: 50 }),
        unavailable_modes: [{ index: 0, reason: "NoLegalTarget" }],
      },
    });

    render(<ModeChoiceModal />);

    const counterButton = screen.getByRole("button", { name: /Counter target spell\./ });
    expect(counterButton).toBeDisabled();
    expect(counterButton).toHaveTextContent("(no legal targets)");
    expect(screen.queryByText("(already chosen)")).not.toBeInTheDocument();

    const confirm = screen.getByRole("button", { name: "Confirm (0/2)" });
    expect(confirm).toBeDisabled();

    // Clicking the disabled mode has no effect.
    fireEvent.click(counterButton);
    expect(screen.getByRole("button", { name: "Confirm (0/2)" })).toBeDisabled();

    // Select 2 legal modes; attempting to add a 3rd stays capped at 2/2.
    fireEvent.click(screen.getByRole("button", { name: /Return target permanent/ }));
    expect(screen.getByRole("button", { name: "Confirm (1/2)" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: /Draw a card\./ }));
    expect(screen.getByRole("button", { name: "Confirm (2/2)" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: /Tap all creatures/ }));
    expect(screen.getByRole("button", { name: "Confirm (2/2)" })).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: "Confirm (2/2)" }));
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectModes",
      data: { indices: [1, 3] },
    });
  });

  it("renders distinct reason labels side-by-side when one mode has no legal targets and another was already chosen", () => {
    const parapetModal: ModalChoice = {
      min_choices: 1,
      max_choices: 1,
      mode_count: 3,
      mode_descriptions: [
        "Destroy target artifact that opponent controls.",
        "This creature deals 4 damage to each other opponent.",
        "Exile the top card of your library. You may play it this turn.",
      ],
      allow_repeat_modes: false,
    };
    setWaitingFor({
      type: "AbilityModeChoice",
      data: {
        player: 0,
        modal: parapetModal,
        source_id: 90,
        mode_abilities: [],
        is_activated: false,
        unavailable_modes: [
          { index: 0, reason: "NoLegalTarget" },
          { index: 1, reason: "AlreadyChosen" },
        ],
      },
    });

    render(<ModeChoiceModal />);

    const destroyButton = screen.getByRole("button", { name: /Destroy target artifact/ });
    const burnButton = screen.getByRole("button", { name: /deals 4 damage/ });
    const exileButton = screen.getByRole("button", { name: /Exile the top card/ });

    expect(destroyButton).toBeDisabled();
    expect(destroyButton).toHaveTextContent("(no legal targets)");
    expect(burnButton).toBeDisabled();
    expect(burnButton).toHaveTextContent("(already chosen)");
    expect(exileButton).toBeEnabled();
    expect(exileButton).not.toHaveTextContent("(already chosen)");
    expect(exileButton).not.toHaveTextContent("(no legal targets)");

    fireEvent.click(exileButton);
    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectModes",
      data: { indices: [2] },
    });
  });

  it("preserves partial picks across snapshot refreshes for the same prompt and resets on a new prompt", () => {
    const makePrompt = (unavailableIndex?: number): WaitingFor => ({
      type: "ModeChoice",
      data: {
        player: 0,
        modal: {
          min_choices: 2,
          max_choices: 2,
          mode_count: 3,
          mode_descriptions: ["Mode A", "Mode B", "Mode C"],
          allow_repeat_modes: false,
        },
        pending_cast: buildPendingCast({ object_id: 50 }),
        unavailable_modes:
          unavailableIndex === undefined
            ? []
            : [{ index: unavailableIndex, reason: "Unavailable" }],
      },
    });

    const firstPrompt = makePrompt();
    useGameStore.setState({
      gameState: buildGameState({
        objects: {},
        priority_player: 0,
        waiting_for: firstPrompt,
        derived: { waiting_for_identity: "prompt-1" },
      }),
      waitingFor: firstPrompt,
      viewerInteraction: null,
    });

    render(<ModeChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Mode A" }));
    expect(screen.getByRole("button", { name: "Confirm (1/2)" })).toBeDisabled();

    // Unrelated snapshot refresh: new waitingFor reference, same prompt identity.
    const refreshedSamePrompt = makePrompt();
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          objects: {},
          priority_player: 0,
          waiting_for: refreshedSamePrompt,
          derived: { waiting_for_identity: "prompt-1" },
        }),
        waitingFor: refreshedSamePrompt,
      });
    });
    expect(screen.getByRole("button", { name: "Confirm (1/2)" })).toBeDisabled();

    // New prompt identity (where Mode A is now unavailable): selection resets synchronously.
    const nextPrompt = makePrompt(0);
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          objects: {},
          priority_player: 0,
          waiting_for: nextPrompt,
          derived: { waiting_for_identity: "prompt-2" },
        }),
        waitingFor: nextPrompt,
      });
    });
    expect(screen.getByRole("button", { name: "Confirm (0/2)" })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Mode A/ })).toHaveTextContent("(unavailable)");
  });

  it("clears picks across close/reopen (A -> null -> A) and prefers viewerInteraction.interactionIds when opportunities are omitted", () => {
    const makePrompt = (): WaitingFor => ({
      type: "ModeChoice",
      data: {
        player: 0,
        modal: {
          min_choices: 2,
          max_choices: 2,
          mode_count: 3,
          mode_descriptions: ["Mode A", "Mode B", "Mode C"],
          allow_repeat_modes: false,
        },
        pending_cast: buildPendingCast({ object_id: 50 }),
        unavailable_modes: [],
      },
    });

    const firstPrompt = makePrompt();
    useGameStore.setState({
      gameState: buildGameState({
        objects: {},
        priority_player: 0,
        waiting_for: firstPrompt,
        derived: { waiting_for_identity: "same-content" },
      }),
      waitingFor: firstPrompt,
      viewerInteraction: {
        interactionIds: ["ix-1"],
        opportunities: [],
        canSubmit: true,
        authorizedSubmitters: [0],
      } as never,
    });

    render(<ModeChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Mode A" }));
    expect(screen.getByRole("button", { name: "Confirm (1/2)" })).toBeDisabled();

    // External dismissal (e.g. takeback/rewind without clicking Cancel): waitingFor -> null.
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ objects: {}, priority_player: 0, waiting_for: undefined }),
        waitingFor: null,
        viewerInteraction: null,
      });
    });

    // Reopen an identical content-hashed prompt without viewerInteraction: must NOT resurrect Mode A.
    const reopenedSameContent = makePrompt();
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          objects: {},
          priority_player: 0,
          waiting_for: reopenedSameContent,
          derived: { waiting_for_identity: "same-content" },
        }),
        waitingFor: reopenedSameContent,
        viewerInteraction: null,
      });
    });
    expect(screen.getByRole("button", { name: "Confirm (0/2)" })).toBeDisabled();

    // Select Mode B, then rotate viewerInteraction.interactionIds (with empty opportunities
    // and identical waiting_for_identity): must reset synchronously.
    fireEvent.click(screen.getByRole("button", { name: "Mode B" }));
    expect(screen.getByRole("button", { name: "Confirm (1/2)" })).toBeDisabled();

    const rotatedPrompt = makePrompt();
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          objects: {},
          priority_player: 0,
          waiting_for: rotatedPrompt,
          derived: { waiting_for_identity: "same-content" },
        }),
        waitingFor: rotatedPrompt,
        viewerInteraction: {
          interactionIds: ["ix-2"],
          opportunities: [],
          canSubmit: true,
          authorizedSubmitters: [0],
        } as never,
      });
    });
    expect(screen.getByRole("button", { name: "Confirm (0/2)" })).toBeDisabled();
  });
});
