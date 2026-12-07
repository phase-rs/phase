import { act, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../StackTargetArcs.tsx", () => ({
  StackTargetArcs: () => null,
}));

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

describe("StackDisplay revealed cards", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("renders each entry's engine-authored revealed card when the engine keeps them ungrouped", () => {
    // CR 701.20a: two reflexives with the same target but different revealed
    // cards arrive as two engine groups; each renders its own public reveal.
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [reflexive(6), reflexive(7)],
      derived: {
        stack_display_groups: [
          { representative: 6, count: 1, member_ids: [6] },
          { representative: 7, count: 1, member_ids: [7] },
        ],
        stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });

    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    // An ability's details sit in the callout beside the panel: the entry that resolves
    // next shows its own, and hovering the other entry shows that one's instead.
    // The open bubble's chips; one that is fading out no longer counts.
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    fireEvent.mouseEnter(covered);
    // A covered entry takes the hover once the pointer rests on it.
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    act(() => vi.advanceTimersByTime(200));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    fireEvent.mouseLeave(covered);
    // The callout is held for a moment so the pointer can reach it, then the top entry's returns.
    act(() => vi.advanceTimersByTime(300));
    expect(shown()).toEqual(["Revealed: Three Drop"]);
  });

  // Sol, 2026-12-06 (fourth round): a covered card that leaves the stack while the pointer
  // rests on it takes no hover once the rest is over, and so takes no claim away.
  it("keeps a bolt tab's claim when the covered card the pointer rests on leaves first", () => {
    const ability = (id: number, name: string) =>
      buildStackEntry({
        id,
        source_id: id,
        controller: 0,
        kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: name } },
      });
    const entries = [ability(5, "Mossborn Hydra"), ability(6, "Sazh's Chocobo"), ability(7, "Genemorph Imago")];
    const state = (stack: typeof entries) => buildGameState({
      objects: {},
      stack,
      derived: { stack_revealed_cards: { "5": ["One Drop"], "6": ["Two Drop"], "7": ["Three Drop"] } },
    });
    act(() => {
      const gameState = state(entries);
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const row = (id: number) => document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;

    // Focus on the front card; the middle card's bolt tab claims its bubble ahead of it.
    act(() => row(7).focus());
    fireEvent.click(within(row(6)).getByTestId("stack-callout-toggle"));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    // The pointer comes to rest on the bottom card, which resolves before the rest is over.
    fireEvent.mouseEnter(row(5));
    act(() => vi.advanceTimersByTime(60));
    act(() => {
      const gameState = state(entries.slice(1));
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    act(() => vi.advanceTimersByTime(1000));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
  });

  // Review, 2026-12-06: the pointer resting on a covered card's closed bolt tab does not select
  // that card, so its bubble stays closed and the tab's first click opens it. The card's own
  // surface still opens it after the rest.
  it("leaves a covered card's bubble closed while the pointer rests on its bolt tab, and opens it on the first click", () => {
    const ability = (id: number, name: string) =>
      buildStackEntry({
        id,
        source_id: id,
        controller: 0,
        kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: name } },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [ability(6, "Sazh's Chocobo"), ability(7, "Genemorph Imago")],
      derived: { stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] } },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    const tab = within(covered).getByTestId("stack-callout-toggle");
    // Reach guard: the front card's bubble is the default, the covered card's tab is closed.
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    expect(tab).toHaveAttribute("aria-expanded", "false");

    // The pointer comes straight onto the covered card's tab and rests there.
    fireEvent.mouseEnter(tab);
    act(() => vi.advanceTimersByTime(1000));
    expect(tab).toHaveAttribute("aria-expanded", "false");
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    // Its first click opens that card's bubble.
    fireEvent.pointerDown(tab, { pointerType: "mouse" });
    fireEvent.mouseDown(tab);
    fireEvent.click(tab);
    expect(tab).toHaveAttribute("aria-expanded", "true");
    expect(shown()).toEqual(["Revealed: Two Drop"]);

    // Control: on the card's own surface, after the rest, the bubble opens.
    fireEvent.click(tab);
    expect(tab).toHaveAttribute("aria-expanded", "false");
    fireEvent.mouseLeave(covered);
    act(() => vi.advanceTimersByTime(1000));
    fireEvent.mouseEnter(covered);
    act(() => vi.advanceTimersByTime(200));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
  });

  // Review, 2026-12-07 (F3): the pointer entering a covered card's strip and moving onto its own
  // closed bolt tab before the rest ends (the bolt is inside the card, so the card is never
  // left) stops the rest: the bubble stays closed and the tab's first click opens it. Back on the
  // strip, resting there opens it again.
  it("leaves a covered card's bubble closed when the pointer moves from its strip onto its bolt tab before the rest ends", () => {
    const ability = (id: number, name: string) =>
      buildStackEntry({
        id,
        source_id: id,
        controller: 0,
        kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: name } },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [ability(6, "Sazh's Chocobo"), ability(7, "Genemorph Imago")],
      derived: { stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] } },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    const tab = within(covered).getByTestId("stack-callout-toggle");
    expect(shown()).toEqual(["Revealed: Three Drop"]);

    // On the strip, then onto the tab 60ms later (before the rest), and resting there.
    fireEvent.mouseOver(covered);
    act(() => vi.advanceTimersByTime(60));
    fireEvent.mouseOver(tab);
    act(() => vi.advanceTimersByTime(1000));
    expect(tab).toHaveAttribute("aria-expanded", "false");
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    // Its first click opens that card's bubble.
    fireEvent.pointerDown(tab, { pointerType: "mouse" });
    fireEvent.mouseDown(tab);
    fireEvent.click(tab);
    expect(tab).toHaveAttribute("aria-expanded", "true");
    expect(shown()).toEqual(["Revealed: Two Drop"]);

    // Shut again; back on the strip, the rest opens it.
    fireEvent.click(tab);
    expect(tab).toHaveAttribute("aria-expanded", "false");
    fireEvent.mouseOver(covered);
    act(() => vi.advanceTimersByTime(200));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
  });

  // Sol, 2026-12-06: the pointer crossing from a covered card to its open bubble keeps the hover
  // there, as on the card; leaving through the bolt tab and off to the board ends it.
  it("keeps a covered card's bubble open while the pointer rests on it, reached across the gap", () => {
    const ability = (id: number, name: string) =>
      buildStackEntry({
        id,
        source_id: id,
        controller: 0,
        kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: name } },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [ability(6, "Sazh's Chocobo"), ability(7, "Genemorph Imago")],
      derived: { stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] } },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;

    // On the covered card until its bubble opens.
    fireEvent.mouseEnter(covered);
    act(() => vi.advanceTimersByTime(200));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    // Off the card, across the gap, into its bubble within the leave grace, and resting there.
    fireEvent.mouseLeave(covered);
    act(() => vi.advanceTimersByTime(100));
    const bubble = screen.getByTestId("stack-callout");
    fireEvent.mouseEnter(bubble);
    act(() => vi.advanceTimersByTime(1000));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    // Out of the bubble, over the card's bolt tab only, then off to the board: the hover ends.
    fireEvent.mouseLeave(bubble);
    fireEvent.mouseEnter(within(covered).getByTestId("stack-callout-toggle"));
    fireEvent.mouseLeave(covered);
    act(() => vi.advanceTimersByTime(1000));
    expect(shown()).toEqual(["Revealed: Three Drop"]);
  });

  // Howard, 2026-12-06: crossing the covered card's strip to reach the front card's bolt tab
  // took the hover, and raised the covered card whole over that tab.
  it("lets the pointer cross a covered card's strip to the front card's bolt tab", () => {
    const ability = (id: number, name: string) =>
      buildStackEntry({
        id,
        source_id: id,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: id, ability: { targets: [] }, source_name: name },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [ability(6, "Sazh's Chocobo"), ability(7, "Genemorph Imago")],
      derived: { stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] } },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    const front = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    const zOf = (element: HTMLElement) => Number(element.style.zIndex);

    // On the front card, across the covered one's strip, onto the front card's tab.
    fireEvent.mouseEnter(front);
    fireEvent.mouseLeave(front);
    fireEvent.mouseEnter(covered);
    act(() => vi.advanceTimersByTime(60));
    expect(zOf(front)).toBeGreaterThan(zOf(covered));
    fireEvent.mouseLeave(covered);
    fireEvent.mouseEnter(front);
    act(() => vi.advanceTimersByTime(1000));
    expect(zOf(front)).toBeGreaterThan(zOf(covered));
    expect(shown()).toEqual(["Revealed: Three Drop"]);

    // From the board, straight across the strip to the tab, the same.
    fireEvent.mouseLeave(front);
    act(() => vi.advanceTimersByTime(1000));
    fireEvent.mouseEnter(covered);
    act(() => vi.advanceTimersByTime(60));
    fireEvent.mouseLeave(covered);
    fireEvent.mouseEnter(front);
    expect(zOf(front)).toBeGreaterThan(zOf(covered));
    expect(shown()).toEqual(["Revealed: Three Drop"]);

    // Resting on the strip raises the covered card, cut out where the front card's tab is, so
    // that tab still shows and takes the pointer (the e2e hit-tests it in Chromium).
    fireEvent.mouseLeave(front);
    act(() => vi.advanceTimersByTime(1000));
    expect(covered.style.clipPath).toBe("");
    fireEvent.mouseEnter(covered);
    act(() => vi.advanceTimersByTime(200));
    expect(zOf(covered)).toBeGreaterThan(zOf(front));
    // The drawn tab sits inside the bolt's touch target; the hole is the drawn tab's shape.
    const button = within(front).getByTestId("stack-callout-toggle");
    const tab = within(front).getByTestId("stack-callout-toggle-tab");
    const fanStep = Number.parseFloat(front.style.top) - Number.parseFloat(covered.style.top);
    const stagger = Number.parseFloat(front.style.left) - Number.parseFloat(covered.style.left);
    const holeTop = Number.parseFloat(button.style.top) + Number.parseFloat(tab.style.top) + fanStep;
    const holeLeft = Number.parseFloat(button.style.left) + Number.parseFloat(tab.style.left) + stagger;
    expect(covered.style.clipPath).toContain("evenodd");
    expect(covered.style.clipPath).toContain(` H ${holeLeft + Number.parseFloat(tab.style.width)} V ${holeTop + Number.parseFloat(tab.style.height)} `);
    expect(front.style.clipPath).toBe("");
  });

  // A narrow phone with large cards: no room beside the panel, so a callout opened unasked
  // would cover other rows. It waits until an entry is focused, hovered or tapped.
  it("opens no callout unasked when none fits beside the panel", () => {
    const width = window.innerWidth;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 320 });
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "stack-panel" ? new DOMRect(12, 60, 296, 500) : originalRect.call(this);
    });
    try {
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 0,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

      expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      act(() => covered.focus());
      expect(within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent)).toEqual(["Revealed: Two Drop"]);
      act(() => covered.blur());
      expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
    } finally {
      rect.mockRestore();
      Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
    }
  });

  // A spectator acts on nothing, but reads every ability the same way: the next one's
  // bubble beside the panel, another's on hover or focus, and Escape shuts it.
  it("shows a spectator the same bubbles, and Escape shuts the focused one", () => {
    const { isSpectator, activePlayerId } = useMultiplayerStore.getState();
    try {
      useMultiplayerStore.setState({ isSpectator: true, activePlayerId: null });
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 1,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

      const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      expect(shown()).toEqual(["Revealed: Three Drop"]);
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      act(() => covered.focus());
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      fireEvent.keyDown(covered, { key: "Escape" });
      expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
      expect(covered).toHaveFocus();
    } finally {
      useMultiplayerStore.setState({ isSpectator, activePlayerId });
    }
  });

  // Escape shuts the bubble that opened unasked, and it stays shut when focus leaves or
  // another entry is asked for; asking for that entry again (focus arriving at it, or a
  // click on it while it already has focus) reopens it.
  it("keeps an Escaped bubble shut until its own entry is asked for again", () => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [reflexive(6), reflexive(7)],
      derived: {
        stack_display_groups: [
          { representative: 6, count: 1, member_ids: [6] },
          { representative: 7, count: 1, member_ids: [7] },
        ],
        stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(
      <>
        <button type="button">Elsewhere</button>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      </>,
    );

    const shown = () => screen.queryByTestId("stack-callout") === null
      ? []
      : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    act(() => top.focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    fireEvent.keyDown(top, { key: "Escape" });
    expect(shown()).toEqual([]);

    // Focus leaves for a control outside the stack: the default bubble stays shut.
    act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
    expect(shown()).toEqual([]);
    // Another entry asked for shows its own; when it lets go, the shut one stays shut.
    fireEvent.mouseEnter(covered);
    act(() => vi.advanceTimersByTime(200));
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    fireEvent.mouseLeave(covered);
    act(() => vi.advanceTimersByTime(300));
    expect(shown()).toEqual([]);

    // Asking for it again (focus arriving at it) reopens it.
    act(() => top.focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
  });

  // Every bubble Escape shut stays shut, not only the latest: shut one, then another, and when the
  // first becomes the one that resolves next, it does not reopen unasked.
  it("keeps each Escaped bubble shut, not only the last one", () => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const state = (ids: number[]) => buildGameState({
      objects: {},
      stack: ids.map(reflexive),
      derived: {
        stack_display_groups: ids.map((id) => ({ representative: id, count: 1, member_ids: [id] })),
        stack_revealed_cards: { "5": ["One Drop"], "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });
    const show = (ids: number[]) => {
      const gameState = state(ids);
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
    };
    show([5, 6, 7]);
    render(
      <>
        <button type="button">Elsewhere</button>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      </>,
    );
    const shown = () => screen.queryByTestId("stack-callout") === null
      ? []
      : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const entry = (id: number) => document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;
    const elsewhere = screen.getByRole("button", { name: "Elsewhere" });

    // Reach guard: the entry that resolves next shows its bubble unasked.
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    act(() => entry(6).focus());
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    fireEvent.keyDown(entry(6), { key: "Escape" });
    expect(shown()).toEqual([]);
    act(() => entry(7).focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    fireEvent.keyDown(entry(7), { key: "Escape" });
    act(() => elsewhere.focus());
    expect(shown()).toEqual([]);

    // The top one resolves: the first shut one now resolves next, and stays shut.
    show([5, 6]);
    act(() => vi.advanceTimersByTime(2000));
    expect(shown()).toEqual([]);
    // Asked for again, it opens.
    act(() => entry(6).focus());
    expect(shown()).toEqual(["Revealed: Two Drop"]);
  });

  // Sol, 2026-12-06: a shut bubble is remembered only while its card is on the stack. The panel
  // stays mounted through a whole game, so a departed card's dismissal is dropped when it leaves.
  // Seen here by a later stack entry given the same id (an id the test reuses on purpose): it
  // opens as the default bubble, round after round.
  it("forgets a shut bubble once its card leaves the stack", () => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const show = (ids: number[]) => {
      const gameState = buildGameState({
        objects: {},
        stack: ids.map(reflexive),
        derived: {
          stack_display_groups: ids.map((id) => ({ representative: id, count: 1, member_ids: [id] })),
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
    };
    show([6, 7]);
    render(
      <>
        <button type="button">Elsewhere</button>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      </>,
    );
    const shown = () => screen.queryByTestId("stack-callout") === null
      ? []
      : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const entry = (id: number) => document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;
    const elsewhere = screen.getByRole("button", { name: "Elsewhere" });

    for (let round = 0; round < 3; round++) {
      // Reach guard: the entry that resolves next shows its bubble unasked; Escape shuts it.
      expect(shown()).toEqual(["Revealed: Three Drop"]);
      act(() => entry(7).focus());
      fireEvent.keyDown(entry(7), { key: "Escape" });
      act(() => elsewhere.focus());
      expect(shown()).toEqual([]);
      // While the card is still on the stack, its bubble stays shut.
      show([6, 7]);
      act(() => vi.advanceTimersByTime(2000));
      expect(shown()).toEqual([]);
      // It resolves and the stack empties; the panel stays mounted.
      show([]);
      act(() => vi.advanceTimersByTime(2000));
      // A later entry with that id opens as the default bubble.
      show([6, 7]);
      act(() => vi.advanceTimersByTime(2000));
      expect(shown()).toEqual(["Revealed: Three Drop"]);
    }
  });

  // The bolt tab leaves focus where it was, but not inside the bubble it shuts: focus there
  // goes to the tab, so the keyboard keeps its place in the stack.
  it("moves focus from inside a bubble to its bolt tab when the tab shuts it", () => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [reflexive(6), reflexive(7)],
      derived: {
        stack_display_groups: [
          { representative: 6, count: 1, member_ids: [6] },
          { representative: 7, count: 1, member_ids: [7] },
        ],
        stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    useUiStore.setState({ inspectedObjectId: null });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    const tab = within(top).getByTestId("stack-callout-toggle");
    const control = within(screen.getByTestId("stack-callout")).getByRole("button", { name: /auto-pass/i });
    act(() => control.focus());
    // Reach guard: focus is inside the open bubble.
    expect(control).toHaveFocus();

    fireEvent.pointerDown(tab, { pointerType: "mouse" });
    expect(fireEvent.mouseDown(tab)).toBe(false);
    fireEvent.click(tab);
    expect(screen.queryByTestId("stack-callout")).toBeNull();
    expect(tab).toHaveFocus();
    // Focus moving to the tab is not focus arriving at the entry: the bubble stays shut, and
    // no preview opens.
    act(() => vi.advanceTimersByTime(600));
    expect(screen.queryByTestId("stack-callout")).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  // Escape leaves focus on the card, so a click on it fires no focus or hover: the click
  // itself, by any pointer, asks for the bubble again.
  for (const pointerType of ["mouse", "touch", "pen"] as const) {
    it(`reopens an Escaped bubble on a ${pointerType} click on its already-focused card`, () => {
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 0,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

      const shown = () => screen.queryByTestId("stack-callout") === null
        ? []
        : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
      act(() => top.focus());
      fireEvent.keyDown(top, { key: "Escape" });
      expect(shown()).toEqual([]);
      expect(top).toHaveFocus();
      fireEvent.pointerDown(top, { pointerType });
      fireEvent.click(top);
      expect(shown()).toEqual(["Revealed: Three Drop"]);
    });
  }

  // The bolt tab on an ability card (Howard, 2026-12-06): it shrinks the card's open bubble
  // back into the card, so what is behind it can be clicked, and opens it again. A press on
  // it is its own: it never inspects or chooses the card, and leaves focus where it was.
  for (const pointerType of ["mouse", "touch", "pen"] as const) {
    it(`shuts and reopens a bubble from its card's bolt tab by ${pointerType}`, () => {
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 0,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      useUiStore.setState({ inspectedObjectId: null });
      render(
        <>
          <button type="button">Elsewhere</button>
          <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        </>,
      );
      const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
      act(() => elsewhere.focus());

      const shown = () => screen.queryByTestId("stack-callout") === null
        ? []
        : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      const tab = (row: HTMLElement) => within(row).getByTestId("stack-callout-toggle");
      const press = (button: HTMLElement) => {
        fireEvent.pointerDown(button, { pointerType });
        // A mouse press, or a tap's emulated one, would move focus: the tab keeps it where it was.
        expect(fireEvent.mouseDown(button)).toBe(false);
        fireEvent.click(button);
      };

      // The default bubble is open: its card's tab shuts it.
      expect(shown()).toEqual(["Revealed: Three Drop"]);
      expect(tab(top)).toHaveAccessibleName("Hide ability text");
      expect(tab(top)).toHaveAttribute("aria-expanded", "true");
      press(tab(top));
      expect(shown()).toEqual([]);
      expect(tab(top)).toHaveAccessibleName("Show ability text");
      expect(tab(top)).toHaveAttribute("aria-expanded", "false");
      expect(elsewhere).toHaveFocus();

      // Pressed again, it opens again.
      press(tab(top));
      expect(shown()).toEqual(["Revealed: Three Drop"]);

      // A covered row's tab opens that row's own bubble.
      press(tab(covered));
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      expect(tab(covered)).toHaveAttribute("aria-expanded", "true");

      // None of it inspected a card or chose one.
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().previewSticky).toBe(false);
    });
  }

  // A bubble held open only by its bolt tab (or a tap) keeps holding while its own portaled menu is
  // used. Safari and iOS do not focus a button on a click or tap, so nothing else holds it.
  for (const pointerType of ["mouse", "touch", "pen"] as const) {
    it(`keeps a bolt tab's bubble open while its menu is pressed by ${pointerType}, with focus elsewhere`, () => {
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 0,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      useUiStore.setState({ inspectedObjectId: null });
      render(
        <>
          <button type="button">Elsewhere</button>
          <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        </>,
      );
      const elsewhere = screen.getByRole("button", { name: "Elsewhere" });
      act(() => elsewhere.focus());
      const shown = () => screen.queryByTestId("stack-callout") === null
        ? []
        : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      // A press that moves no focus, as Safari's click and iOS's tap on a button.
      const press = (button: HTMLElement) => {
        fireEvent.pointerDown(button, { pointerType });
        fireEvent.click(button);
      };

      press(within(covered).getByTestId("stack-callout-toggle"));
      // Reach guard: the covered row's bubble is the one shown, held by its tab alone.
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      expect(elsewhere).toHaveFocus();
      press(within(screen.getByTestId("stack-callout")).getByRole("button", { name: /auto-pass/i }));
      const menu = screen.getByRole("menu");
      const option = within(menu).getAllByRole("menuitem")[0];

      fireEvent.pointerDown(option, { pointerType });
      act(() => vi.advanceTimersByTime(600));
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      expect(screen.getByRole("menu")).toBe(menu);
      expect(option.closest("[inert]")).toBeNull();
    });
  }

  // Sol, 2026-12-06: the tab leaves focus where it was, so with focus in another entry (its name
  // tag, which a tap focuses) the tab's own bubble must still be the one that opens.
  for (const pointerType of ["mouse", "touch", "pen"] as const) {
    it(`opens its own bubble from a bolt tab by ${pointerType} while another entry has focus`, () => {
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 0,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

      const shown = () => screen.queryByTestId("stack-callout") === null
        ? []
        : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      const nameTag = within(top).getByTestId("stack-controller-name");
      act(() => nameTag.focus());
      expect(shown()).toEqual(["Revealed: Three Drop"]);

      const tab = within(covered).getByTestId("stack-callout-toggle");
      fireEvent.pointerDown(tab, { pointerType });
      fireEvent.mouseDown(tab);
      fireEvent.click(tab);
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      expect(tab).toHaveAttribute("aria-expanded", "true");
      expect(nameTag).toHaveFocus();

      // Shut again from its tab, the focused entry's bubble returns.
      fireEvent.pointerDown(tab, { pointerType });
      fireEvent.click(tab);
      expect(shown()).toEqual(["Revealed: Three Drop"]);
    });
  }

  // Review, 2026-12-07 (F4): with focus inside one entry's bubble (its Auto-pass button, menu
  // shut), opening another entry's bubble from its bolt tab takes focus to that tab: the first
  // bubble goes, and focus must not be left in it. The new bubble stays open.
  for (const pointerType of ["mouse", "touch", "pen"] as const) {
    it(`moves focus out of a bubble that another entry's bolt tab replaces, by ${pointerType}`, () => {
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 0,
          kind: {
            type: "TriggeredAbility",
            data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
          },
        });
      const gameState = buildGameState({
        objects: {},
        stack: [reflexive(6), reflexive(7)],
        derived: {
          stack_display_groups: [
            { representative: 6, count: 1, member_ids: [6] },
            { representative: 7, count: 1, member_ids: [7] },
          ],
          stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
        },
      });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      const shown = () => screen.queryAllByTestId("stack-callout")
        .filter((callout) => callout.closest("[inert]") === null)
        .flatMap((callout) => within(callout).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent));
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      const autoPass = within(screen.getByTestId("stack-callout")).getByRole("button", { name: /auto-pass/i });
      act(() => autoPass.focus());
      // Reach guard: focus is inside the front entry's bubble.
      expect(shown()).toEqual(["Revealed: Three Drop"]);
      expect(autoPass).toHaveFocus();

      const tab = within(covered).getByTestId("stack-callout-toggle");
      fireEvent.pointerDown(tab, { pointerType });
      fireEvent.mouseDown(tab);
      fireEvent.click(tab);
      expect(tab).toHaveFocus();
      act(() => vi.advanceTimersByTime(600));
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      expect(tab).toHaveAttribute("aria-expanded", "true");
      expect(tab).toHaveFocus();
      expect(tab.closest("[inert]")).toBeNull();
    });
  }

  // Sol, 2026-12-06 (second round): back to the keyboard after the tab's claim, focus moving
  // within the focused entry takes the selection back, so its own bubble and controls return.
  it("gives the selection back to the focused entry when focus moves within it after a tab's claim", () => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [reflexive(6), reflexive(7)],
      derived: {
        stack_display_groups: [
          { representative: 6, count: 1, member_ids: [6] },
          { representative: 7, count: 1, member_ids: [7] },
        ],
        stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    const shown = () => screen.queryByTestId("stack-callout") === null
      ? []
      : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    act(() => top.focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    const coveredTab = within(covered).getByTestId("stack-callout-toggle");
    fireEvent.pointerDown(coveredTab, { pointerType: "mouse" });
    fireEvent.mouseDown(coveredTab);
    fireEvent.click(coveredTab);
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    expect(top).toHaveFocus();

    // Tab on to the focused entry's own controls.
    const ownTab = within(top).getByTestId("stack-callout-toggle");
    act(() => ownTab.focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    expect(ownTab).toHaveAttribute("aria-expanded", "true");
    expect(within(covered).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "false");
  });

  // Sol, 2026-12-06: shut by its tab, then the pointer goes to the board and comes back onto
  // the tab to reopen it. Reaching the tab is not asking for the bubble, so the click opens it
  // rather than finding it already open and shutting it.
  it("reopens a bubble shut by its tab when the mouse comes back onto the tab and clicks", () => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [reflexive(6), reflexive(7)],
      derived: {
        stack_display_groups: [
          { representative: 6, count: 1, member_ids: [6] },
          { representative: 7, count: 1, member_ids: [7] },
        ],
        stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);

    const shown = () => screen.queryByTestId("stack-callout") === null
      ? []
      : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    const tab = within(top).getByTestId("stack-callout-toggle");
    const click = () => {
      fireEvent.pointerDown(tab, { pointerType: "mouse" });
      fireEvent.mouseDown(tab);
      fireEvent.click(tab);
    };

    fireEvent.mouseEnter(tab);
    click();
    expect(shown()).toEqual([]);
    // Off to the board, then back onto the tab.
    fireEvent.mouseLeave(top);
    act(() => vi.advanceTimersByTime(300));
    fireEvent.mouseEnter(tab);
    expect(shown()).toEqual([]);
    click();
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    expect(tab).toHaveAttribute("aria-expanded", "true");

    // The card itself still asks for it: shut again, then the pointer on the card reopens it.
    click();
    expect(shown()).toEqual([]);
    fireEvent.mouseOver(top);
    expect(shown()).toEqual(["Revealed: Three Drop"]);
  });
});
