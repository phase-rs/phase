import { readFileSync } from "node:fs";

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AutoPassMode, DerivedViews, GameState, TurnOwner, ViewerInteraction, WaitingFor } from "../../../adapter/types";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import {
  buildGameState,
  buildPassOffer,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import { ActionButton } from "../ActionButton";
import { forgetPassPresses } from "../../../game/passPressState.ts";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(async () => undefined),
  dispatchResolveAll: vi.fn(),
}));

const PASS_REST: AutoPassMode = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" };
const toCombat = buildPassOffer({ type: "Step", data: "BeginCombat" });
const toNextTurn = buildPassOffer({ type: "NextTurn" });
const toResolve = buildPassOffer({ type: "Resolve" });

interface Scene {
  seats?: number;
  /** The engine's published turn owner; `undefined` publishes no turn view. */
  owner?: TurnOwner | null;
  active?: number;
  holder?: number;
  viewer?: number;
  stack?: boolean;
  derived?: Partial<DerivedViews>;
  waitingFor?: WaitingFor;
  extra?: Partial<GameState>;
  interaction?: Partial<ViewerInteraction> | null;
}

const seat = (data: number): TurnOwner => ({ type: "Individual", data });

function mount({
  seats = 2, owner, active = owner?.type === "Individual" ? owner.data : 0, holder = 0, viewer = 0,
  stack = false, derived = stack ? toResolve : toCombat, waitingFor, extra = {}, interaction = null,
}: Scene) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  const waiting = waitingFor ?? buildPriorityWaitingFor({ data: { player: holder } });
  const state = buildGameState({
    players: buildPlayers(ids),
    seat_order: ids,
    active_player: active,
    priority_player: holder,
    phase: "PreCombatMain",
    waiting_for: waiting,
    auto_pass: {},
    stack: stack ? [buildStackEntry({ id: 1, source_id: 1, controller: active })] : [],
    derived: { ...(owner === undefined ? {} : { turn: { owner } }), ...derived },
    ...extra,
  } as Partial<GameState>);
  useMultiplayerStore.setState({ activePlayerId: viewer, isSpectator: false, actionPending: false });
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor: waiting,
    legalActions: [],
    viewerInteraction: interaction as ViewerInteraction | null,
  });
  return render(<ActionButton />);
}

/** Every button's visible words, tooltips left out, in DOM order. */
const labels = () => screen.getAllByRole("button").map((button) => {
  const copy = button.cloneNode(true) as HTMLElement;
  copy.querySelectorAll('[role="tooltip"], [aria-hidden]').forEach((node) => node.remove());
  return (copy.textContent ?? "").trim();
});

/** What each row of the panel reads, top to bottom. */
const rows = (container: HTMLElement) =>
  Array.from(container.querySelector("[data-action-button-panel]")!.children, (row) => {
    const parts = row.classList.contains("corner-action-secondary") ? Array.from(row.children) : [row];
    return parts.map((part) => part.textContent?.trim());
  });

/** The crossfade's fade-in on a button's new words, as the browser runs it (jsdom has no animations): the old words show until half time. */
const fadeIn = (name: string, progress: number) => {
  const face = screen.getByRole("button", { name }).querySelector<HTMLElement>("[data-corner-label]")!;
  return Object.assign(face, { getAnimations: () => [{
    playState: "running",
    effect: { getComputedTiming: () => ({ progress }), getKeyframes: () => [{ opacity: 0 }, { opacity: 0, offset: 0.5 }, { opacity: 1 }] },
  }] });
};

beforeEach(() => {
  vi.mocked(dispatchAction).mockClear();
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ viewerInteraction: null });
});

describe.each([2, 4])("the pass buttons with %i seats", (seats) => {
  describe("on your own turn", () => {
    it("goes to the step the pass leads to, and offers End turn", () => {
      mount({ seats, owner: seat(0) });
      expect(labels()).toEqual(["Go to Combat", "End turn"]);
    });

    it("keeps a one-time pass beside End turn in the last step, as main does", async () => {
      const { container } = mount({ seats, owner: seat(0), derived: toNextTurn });
      expect(rows(container)).toHaveLength(2);
      expect(labels()).toEqual(["Go to Next Turn", "End turn"]);
      fireEvent.click(screen.getByRole("button", { name: "Go to Next Turn" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
      vi.mocked(dispatchAction).mockClear();
      // While that pass is on its way End turn takes nothing; it is answered here, and the window is still this one.
      await act(async () => {});
      fireEvent.click(screen.getByRole("button", { name: "End turn" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "SetAutoPass", data: { mode: PASS_REST } });
    });

    it.each([
      ["the engine cannot say where the pass leads", buildPassOffer({ type: "Unknown" }), "Pass Priority"],
      ["cleanup needs a choice", buildPassOffer({ type: "Step", data: "Cleanup" }), "Go to Cleanup"],
    ])("keeps the plain pass over End turn when %s", (_name, derived, main) => {
      mount({ seats, owner: seat(0), derived });
      expect(labels()).toEqual([main, "End turn"]);
      fireEvent.click(screen.getByRole("button", { name: main }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
    });

    it("keeps the plain pass when the engine refuses a turn pass", () => {
      mount({ seats, owner: seat(0), derived: { ...toNextTurn, auto_pass_refusal: "NoDecision" } as never });
      expect(labels()).toEqual(["Go to Next Turn", "End turn"]);
      fireEvent.click(screen.getByRole("button", { name: "Go to Next Turn" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
    });

    it("says Resolve with a stack", () => {
      mount({ seats, owner: seat(0), stack: true });
      expect(labels()).toEqual(["Resolve", "End turn", "Resolve all"]);
    });

    it("says Passing… over Stop passing while End turn is armed", () => {
      const { container } = mount({ seats, owner: seat(0), holder: 1, extra: { auto_pass: { 0: PASS_REST } } });
      expect(rows(container)).toEqual([["Passing…"], ["Stop passing"]]);
      expect(labels()).toEqual(["Stop passing"]);
    });
  });

  // Every other seat's turn reads the same, not just the next seat's.
  describe.each(Array.from({ length: seats - 1 }, (_, i) => i + 1))("on seat %i's turn", (other) => {
    it.each([
      ["a step", toCombat],
      ["the next turn", toNextTurn],
      ["an unknown place", buildPassOffer({ type: "Unknown" })],
    ])("says Pass Priority when the pass leads to %s, and passes priority", (_name, derived) => {
      mount({ seats, owner: seat(other), derived });
      expect(labels()).toEqual(["Pass Priority", "Pass All"]);

      fireEvent.click(screen.getByRole("button", { name: "Pass Priority" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
    });

    it("says Pass Priority with a stack too, and still passes priority", () => {
      mount({ seats, owner: seat(other), stack: true });
      expect(labels()).toEqual(["Pass Priority", "Pass All", "Resolve all"]);

      fireEvent.click(screen.getByRole("button", { name: "Pass Priority" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
    });

    it("Pass All on another player's turn sends the same request it does on yours: the end of the current turn", () => {
      mount({ seats, owner: seat(other) });
      fireEvent.click(screen.getByRole("button", { name: "Pass All" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "SetAutoPass", data: { mode: PASS_REST } });
    });

    it("an armed pass reads Passing… over Stop passing, which cancels it", () => {
      const { container } = mount({ seats, owner: seat(other), holder: other, extra: { auto_pass: { 0: PASS_REST } } });
      expect(rows(container)).toEqual([["Passing…"], ["Stop passing"]]);
      expect(labels()).toEqual(["Stop passing"]);
      fireEvent.click(screen.getByRole("button", { name: "Stop passing" }));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "CancelAutoPass" });
    });

    it("a held response offers the pass, the stop and Resolve all", () => {
      mount({
        seats, owner: seat(other), stack: true, extra: { auto_pass: { 0: PASS_REST } },
        interaction: { canSubmit: true, authorizedSubmitters: [0], opportunities: [], passTurnResponseTo: 1, passTurnCancelSeats: [0] } as never,
      });
      expect(labels()).toEqual(["Pass Priority", "Stop passing", "Resolve all"]);
    });

    it("a refused pass keeps its honest label, disabled, and sends nothing", () => {
      mount({ seats, owner: seat(other), derived: { pass_destination: null, pass_submission: null, auto_pass_refusal: "ShortenedShortcut" } as never });
      for (const name of ["Pass Priority", "Pass All"]) {
        const button = screen.getByRole("button", { name });
        expect(button).toBeDisabled();
        fireEvent.click(button);
      }
      expect(dispatchAction).not.toHaveBeenCalled();
    });

    it("idle reads Waiting, with nothing to press", () => {
      mount({ seats, owner: seat(other), holder: other });
      expect(labels()).toEqual(["Waiting", "Pass All"]);
      for (const button of screen.getAllByRole("button")) expect(button.matches(':disabled, [aria-disabled="true"]')).toBe(true);
    });

    it("a press while Waiting still fades out is dropped when priority arrives; a press after it passes", () => {
      mount({ seats, owner: seat(other), holder: other });
      const mine = buildPriorityWaitingFor({ data: { player: 0 } });
      act(() => useGameStore.setState({
        waitingFor: mine,
        gameState: { ...useGameStore.getState().gameState!, priority_player: 0, waiting_for: mine },
      }));
      expect(labels()[0]).toBe("Pass Priority");
      const press = (progress: number) => {
        const face = fadeIn("Pass Priority", progress);
        fireEvent.pointerDown(face);
        fireEvent.click(face, { detail: 1 });
      };
      press(0.49);
      expect(dispatchAction).not.toHaveBeenCalled();
      press(0.5);
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });
    });

    it("the viewer's own paused Resolve All run says Pass Priority beside its cancel", () => {
      mount({
        seats, owner: seat(other), stack: true,
        derived: { ...toResolve, stack_run_pause: "FullControl" },
        extra: { auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1, policy: "Committed" } } } as Partial<GameState>,
      });
      expect(labels()).toEqual(["Pass Priority", "Pass All", "Resolving Stack..."]);
    });

    it("blocking is named as before", () => {
      mount({
        seats, owner: seat(other),
        waitingFor: {
          type: "DeclareBlockers",
          data: { player: 0, valid_blocker_ids: [100], valid_block_targets: { 100: [200] }, block_capacities: { 100: 1 }, block_draft_rooms: { 100: [1] } },
        } as WaitingFor,
      });
      expect(labels()).toEqual(["Block with None"]);
      // A lone Block with None fills the panel, as on main: there is no empty smaller row under it.
      expect(document.querySelector(".corner-action-secondary")).toBeNull();
    });
  });
});

describe("whose turn it is comes from the engine's turn view", () => {
  it.each([
    ["the viewer's partner is the active player", 1],
    ["the viewer is the active player", 0],
  ])("a shared team's turn is yours when %s", (_name, active) => {
    mount({ seats: 4, owner: { type: "Team", data: [0, 1] }, active });
    expect(labels()).toEqual(["Go to Combat", "End turn"]);
  });

  it.each([2, 3])("the other team's turn is not yours when seat %i is active", (active) => {
    mount({ seats: 4, owner: { type: "Team", data: [2, 3] }, active });
    expect(labels()).toEqual(["Pass Priority", "Pass All"]);
  });

  it("a turn you control reads as yours: you are playing that seat's turn", () => {
    mount({
      seats: 4, owner: seat(2), holder: 2,
      extra: { turn_decision_controller: 0 },
      derived: { ...toCombat, unique_authorized_submitter: 0 },
    });
    expect(labels()).toEqual(["Go to Combat", "End turn"]);
  });

  it("the seat whose turn another player controls only waits", () => {
    mount({
      seats: 4, owner: seat(2), holder: 2, viewer: 2,
      extra: { turn_decision_controller: 0 },
      derived: { ...toCombat, unique_authorized_submitter: 0 },
    });
    expect(labels()).toEqual(["Waiting", "End turn"]);
    for (const button of screen.getAllByRole("button")) expect(button.matches(':disabled, [aria-disabled="true"]')).toBe(true);
  });

  it("a turn whose player left the game is nobody's: a pass is only a pass", () => {
    mount({ seats: 4, owner: null, active: 2 });
    expect(labels()).toEqual(["Pass Priority", "Pass All"]);
  });

  it("follows the engine when the turn changes hands", () => {
    mount({ seats: 4, owner: seat(0) });
    act(() => {
      const state = useGameStore.getState().gameState!;
      useGameStore.setState({ gameState: { ...state, active_player: 1, derived: { ...state.derived, turn: { owner: seat(1) } } } as GameState });
    });
    expect(labels()).toEqual(["Pass Priority", "Pass All"]);
  });
});

it("a press that began on End turn, or while its words still show, does not pass the next player's turn; a press on Pass All does", () => {
  mount({ seats: 4, owner: seat(0) });
  fireEvent.pointerDown(screen.getByRole("button", { name: "End turn" }));
  act(() => {
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({ gameState: { ...state, active_player: 1, derived: { ...state.derived, turn: { owner: seat(1) } } } as GameState });
  });
  fireEvent.click(screen.getByRole("button", { name: "Pass All" }), { detail: 1 });
  expect(dispatchAction).not.toHaveBeenCalled();
  for (const [progress, sent] of [[0.49, 0], [0.5, 1]]) {
    const face = fadeIn("Pass All", progress);
    vi.mocked(dispatchAction).mockClear();
    fireEvent.pointerDown(face);
    fireEvent.click(face, { detail: 1 });
    expect(dispatchAction).toHaveBeenCalledTimes(sent);
    // A focused button's own Enter or Space clicks without a pointer.
    fireEvent.click(face, { detail: 0 });
    expect(dispatchAction).toHaveBeenCalledTimes(sent * 2);
  }
  expect(dispatchAction).toHaveBeenCalledWith({ type: "SetAutoPass", data: { mode: PASS_REST } });
});

describe("what goes with the label", () => {
  /** The tone class carried by the primary button. */
  const tone = (name: string) => {
    const { className } = screen.getByRole("button", { name });
    return ["bg-blue-600", "bg-[#006b48]", "bg-[#934a00]"].filter((fill) => className.split(" ").includes(fill));
  };

  it("Pass Priority has one colour, whatever the pass leads to", () => {
    for (const scene of [{ derived: toCombat }, { derived: toNextTurn }, { stack: true }]) {
      const view = mount({ owner: seat(1), ...scene });
      expect(tone("Pass Priority")).toEqual(["bg-blue-600"]);
      view.unmount();
    }
  });

  it("your own turn keeps green for Resolve and amber for the next turn", () => {
    const stack = mount({ owner: seat(0), stack: true });
    expect(tone("Resolve")).toEqual(["bg-[#006b48]"]);
    stack.unmount();
    mount({ owner: seat(0), derived: toNextTurn });
    expect(tone("Go to Next Turn")).toEqual(["bg-[#934a00]"]);
  });

  it.each([
    ["your turn", 0, false, "Go to Combat"], ["your turn with a stack", 0, true, "Resolve"],
    ["an opponent's turn", 1, false, "Pass Priority"], ["an opponent's turn with a stack", 1, true, "Pass Priority"],
  ] as const)("the main button has no second line on %s, and its description names the shortcut", (_name, owner, stack, name) => {
    const { container } = mount({ owner: seat(owner), stack });
    const main = screen.getByRole("button", { name });
    expect(main).toHaveAccessibleDescription(/Shortcut: Space\.$/);
    expect(container.querySelector(".corner-action-hint")).toBeNull();
    expect(labels()[0]).toBe(name);
  });

  it("the tooltips describe the press: what a pass does, and that Pass All runs to the turn's end", () => {
    const otherTurn = mount({ owner: seat(1), stack: true });
    expect(screen.getByRole("button", { name: "Pass Priority" })).toHaveAccessibleDescription(/^Pass priority so the top stack item can resolve if every player also passes/);
    const passAll = screen.getByRole("button", { name: "Pass All" });
    expect(passAll).toHaveAccessibleDescription(/^Keep passing priority until this turn ends/);
    const description = document.getElementById(passAll.getAttribute("aria-describedby") ?? "")?.textContent ?? "";
    otherTurn.unmount();
    mount({ owner: seat(0), stack: true });
    const endTurn = screen.getByRole("button", { name: "End turn" });
    expect(endTurn).toHaveAccessibleDescription(/^Keep passing priority until this turn ends/);
    expect(document.getElementById(endTurn.getAttribute("aria-describedby") ?? "")?.textContent ?? "").toBe(description);
  });

  it.each(["de", "en", "es", "fr", "it", "ja", "pl", "pt", "zh"])("%s has its own words for each button", (locale) => {
    const { actionButton, advance } = JSON.parse(readFileSync(`src/i18n/locales/${locale}/game.json`, "utf8"));
    const words = [
      advance.passPriority, advance.toNextTurn, ...Object.values<string>(advance.goTo),
      actionButton.endTurn, actionButton.passAll, actionButton.resolveAll, actionButton.stopPassing, actionButton.passing,
    ];
    expect(Object.keys(advance.goTo)).toHaveLength(12);
    expect(words.every((word) => typeof word === "string" && word.length > 0)).toBe(true);
    expect(new Set(words).size).toBe(words.length);
  });
});

// Howard, 2026-12-18: "Turn labels need to be clear and concise. We need to stop changing these constantly." The set below
// is frozen: a change to any of these words, or to which button shows them, needs his word first. This test fails loudly on
// any such change, so it is the place to update once he has given it. On 2026-12-22 he chose Pass All for another player's turn.
describe("the frozen label table", () => {
  const STEPS = [
    ["Untap", "Go to Untap"], ["Upkeep", "Go to Upkeep"], ["Draw", "Go to Draw"], ["PreCombatMain", "Go to Main Phase 1"],
    ["BeginCombat", "Go to Combat"], ["DeclareAttackers", "Go to Attackers"], ["DeclareBlockers", "Go to Blockers"],
    ["CombatDamage", "Go to Damage"], ["EndCombat", "Go to End of Combat"], ["PostCombatMain", "Go to Main Phase 2"],
    ["End", "Go to End Step"], ["Cleanup", "Go to Cleanup"],
  ] as const;

  it("keeps the English words", () => {
    const { actionButton, advance } = JSON.parse(readFileSync("src/i18n/locales/en/game.json", "utf8"));
    expect({
      passPriority: advance.passPriority, endTurn: actionButton.endTurn, passAll: actionButton.passAll, resolve: actionButton.resolve, resolveAll: actionButton.resolveAll,
      goTo: advance.goTo, toNextTurn: advance.toNextTurn, passing: actionButton.passing, stopPassing: actionButton.stopPassing,
      resolvingStack: actionButton.resolvingStack,
    }).toEqual({
      passPriority: "Pass Priority", endTurn: "End turn", passAll: "Pass All", resolve: "Resolve", resolveAll: "Resolve all",
      goTo: Object.fromEntries(STEPS), toNextTurn: "Go to Next Turn", passing: "Passing…", stopPassing: "Stop passing",
      resolvingStack: "Resolving Stack...",
    });
  });

  describe.each([2, 4])("with %i seats", (seats) => {
    it("another player's turn: Pass Priority, then Pass All", () => {
      mount({ seats, owner: seat(1) });
      expect(labels()).toEqual(["Pass Priority", "Pass All"]);
    });

    it("another player's turn with a stack: Pass Priority, then Pass All and Resolve all", () => {
      mount({ seats, owner: seat(1), stack: true });
      expect(labels()).toEqual(["Pass Priority", "Pass All", "Resolve all"]);
    });

    it.each(STEPS)("your turn, passing to %s: the step's name, then End turn", (step, main) => {
      mount({ seats, owner: seat(0), derived: buildPassOffer({ type: "Step", data: step }) });
      expect(labels()).toEqual([main, "End turn"]);
    });

    it("your turn's last step: Go to Next Turn, then End turn", () => {
      mount({ seats, owner: seat(0), derived: toNextTurn });
      expect(labels()).toEqual(["Go to Next Turn", "End turn"]);
    });

    it("your turn with a stack: Resolve, then End turn and Resolve all", () => {
      mount({ seats, owner: seat(0), stack: true });
      expect(labels()).toEqual(["Resolve", "End turn", "Resolve all"]);
    });

    // The rest of what the buttons can say: main's words or ones Howard already approved, frozen with the table.
    it("your turn when the engine refuses a turn pass: Go to Next Turn, then End turn", () => {
      mount({ seats, owner: seat(0), derived: { ...toNextTurn, auto_pass_refusal: "NoDecision" } as never });
      expect(labels()).toEqual(["Go to Next Turn", "End turn"]);
    });

    it("your turn when the engine cannot say where the pass leads: Pass Priority, then End turn", () => {
      mount({ seats, owner: seat(0), derived: buildPassOffer({ type: "Unknown" }) });
      expect(labels()).toEqual(["Pass Priority", "End turn"]);
    });

    it("without priority: Waiting, then Pass All", () => {
      mount({ seats, owner: seat(1), holder: 1 });
      expect(labels()).toEqual(["Waiting", "Pass All"]);
    });

    it("while End turn is armed: Passing… over Stop passing", () => {
      const { container } = mount({ seats, owner: seat(0), holder: 1, extra: { auto_pass: { 0: PASS_REST } } });
      expect(rows(container)).toEqual([["Passing…"], ["Stop passing"]]);
    });

    it("a held response: Pass Priority, then Stop passing and Resolve all", () => {
      mount({
        seats, owner: seat(1), stack: true, extra: { auto_pass: { 0: PASS_REST } },
        interaction: { canSubmit: true, authorizedSubmitters: [0], opportunities: [], passTurnResponseTo: 1, passTurnCancelSeats: [0] } as never,
      });
      expect(labels()).toEqual(["Pass Priority", "Stop passing", "Resolve all"]);
    });

    it("a paused Resolve all run: Pass Priority, then Pass All and Resolving Stack...", () => {
      mount({
        seats, owner: seat(1), stack: true,
        derived: { ...toResolve, stack_run_pause: "FullControl" },
        extra: { auto_pass: { 0: { type: "UntilStackEmpty", initial_stack_len: 1, policy: "Committed" } } } as Partial<GameState>,
      });
      expect(labels()).toEqual(["Pass Priority", "Pass All", "Resolving Stack..."]);
    });
  });
});
