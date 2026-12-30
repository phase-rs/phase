import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { InteractionId } from "../../../adapter/generated/interaction";
import type { SubmitResult } from "../../../adapter/types.ts";
import { useArrowDraftStore } from "../../../arrows/arrowEntries.ts";
import { useBoardAimStore } from "../../../game/boardAim.ts";
import { applyBlockClick } from "../../../game/choiceDraft.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { cardsInMotion } from "../../../hooks/useLiveElementRects.ts";
import { useAppNotificationStore } from "../../../stores/appToastStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { isCardGestureHeld, useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { declareBlockersWaitingForFactory, gameStateFactory, recommendedPassView } from "../../../test/factories/gameStateFactory.ts";
import { seedBlockRooms, setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { groupByName } from "../../../viewmodel/battlefieldProps.ts";
import { ActionButton } from "../ActionButton.tsx";
import { BoardInputGatedContext } from "../BoardInteractionContext.tsx";
import { PermanentCountBadge } from "../PermanentCountBadge.tsx";
import { markSeatReplay } from "../seatActivation.ts";
import { useBoardAim } from "../useBoardAim.ts";
import { useHeldGroupOrder } from "../useHeldGroupOrder.ts";

const ROOMS = { 100: [1], 101: [2, 1], 110: [1], 111: [1] };
const ATTACKERS = [200, 201, 202, 203, 204];
const BLOCKERS = [100, 101, 110, 111];
const clicked = vi.fn();
let under: Element | null;

function Board({ drawer }: { drawer?: "source" | "target" }) {
  const onPointerDown = useBoardAim();
  const card = (id: number, children?: React.ReactNode) => (
    <div data-testid={`card-${id}`} data-permanent-card={id} onClick={() => clicked(id)}>{children}</div>
  );
  return (
    <div onPointerDown={onPointerDown}>
      {drawer === "source" ? <div data-battlefield-drawer="right" role="dialog">{card(100)}</div>
        : card(100, <button type="button">Pick</button>)}
      {card(101, card(300))}
      <div className="permanent-count-slot">
        <div data-permanent-count-anchor="pile" data-testid="card-110" data-permanent-card={110} data-grouped-ids="110 111" />
        <PermanentCountBadge kind="pile" value={2} action={{ label: "Expand blockers", run: () => clicked("expand blockers") }} />
      </div>
      {drawer === "target" ? <div data-battlefield-drawer="right">{card(200, card(301))}</div>
        : card(200, card(301))}
      {card(201)}
      {card(204)}
      {card(205)}
      <div className="permanent-count-slot">
        <div data-permanent-count-anchor="pile" data-testid="card-202" data-permanent-card={202} data-grouped-ids="202 203" />
        <PermanentCountBadge kind="pile" value={2} action={{ label: "Expand attackers", run: () => clicked("expand attackers") }} />
      </div>
      <div data-testid="table" />
    </div>
  );
}

const at = (id: number) => screen.getByTestId(`card-${id}`);
const point = (x: number) => ({ pointerId: 1, isPrimary: true, button: 0, pointerType: "mouse", clientX: x, clientY: 100 });
const blocks = () => Object.fromEntries([...useUiStore.getState().blockerAssignments].map(([id, held]) => [id, [...held].sort()]));

function press(source: Element) {
  fireEvent.pointerDown(source, point(100));
}
function drag(source: Element, over: Element) {
  under = over;
  fireEvent.pointerMove(source, { ...point(300), buttons: 1 });
}
/** The lift and the click a browser sends to the element the press began on. */
function lift(source: Element, x = 300) {
  fireEvent.pointerUp(source, point(x));
  fireEvent.click(source, { detail: 1 });
}
function dragTo(source: Element, over: Element) {
  press(source);
  drag(source, over);
  lift(source);
}

function ask() {
  const waitingFor = declareBlockersWaitingForFactory.forPlayer(0).withData({
    valid_blocker_ids: BLOCKERS,
    valid_block_targets: Object.fromEntries(BLOCKERS.map((id) => [id, ATTACKERS])),
    block_capacities: { 100: 1, 101: 2, 110: 1, 111: 1 },
    block_draft_rooms: ROOMS,
  }).build();
  const gameState = gameStateFactory.commander().withPlayers(0, 1, 2).activePlayer(1).onTurn(7).inPhase("DeclareBlockers")
    .withObjects(
      ...BLOCKERS.map((id, i) => gameObjectFactory.creature(2, 2).onBattlefield().withId(id).ownedBy(0)
        .named(["Grizzly Bears", "Foriysian Brigade", "Runeclaw Bear", "Runeclaw Bear"][i]).build()),
      ...ATTACKERS.map((id, i) => gameObjectFactory.creature(2, 2).onBattlefield().withId(id).ownedBy(1).tapped()
        .named(["Savannah Lions", "Goblin Guide", "Silvercoat Lion", "Silvercoat Lion", "Walking Corpse"][i]).build()),
      gameObjectFactory.creature(2, 2).onBattlefield().withId(205).ownedBy(1).tapped().named("Raging Goblin").build(),
    ).params({ combat: {
      attackers: [
        ...ATTACKERS.map((object_id) => ({ object_id, defending_player: 0, attack_target: { type: "Player" as const, data: 0 } })),
        { object_id: 205, defending_player: 2, attack_target: { type: "Player", data: 2 } },
      ],
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
      damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    } }).waitingFor(waitingFor).build();
  setGameStoreForTest({ gameState, gameMode: "local", viewerInteraction: null, pendingUndoId: null });
}

function blockAdapter() {
  const next = gameStateFactory.commander().withPlayers(0, 1, 2).activePlayer(1).onTurn(7)
    .inPhase("CombatDamage").priority(1).build();
  const adapter = buildEngineAdapterMock(next);
  act(() => useGameStore.setState({ adapter }));
  return adapter;
}

beforeEach(() => {
  vi.clearAllMocks();
  under = null;
  vi.spyOn(document, "elementFromPoint").mockImplementation(() => under);
  useUiStore.setState({ ...useUiStore.getInitialState(), combatMode: "blockers" });
  useArrowDraftStore.setState(useArrowDraftStore.getInitialState());
  ask();
  seedBlockRooms(ROOMS);
});

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  useGameStore.setState(useGameStore.getInitialState());
  useAppNotificationStore.getState().clearNotification();
  useUiStore.setState(useUiStore.getInitialState());
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("mouse blocks", () => {
  it("stages the same block that two clicks stage, and only Confirm submits", async () => {
    const { submitAction } = blockAdapter();
    render(<><Board /><ActionButton /></>);
    const { blockOffer } = useUiStore.getState();
    act(() => {
      applyBlockClick(blockOffer, 100);
      applyBlockClick(blockOffer, 200);
    });
    const byClick = blocks();
    act(() => useUiStore.setState({ blockerAssignments: new Map(), pendingBlocker: null }));

    dragTo(at(100), at(200));
    expect(byClick).toEqual({ 100: [200] });
    expect(blocks()).toEqual(byClick);
    expect(clicked).not.toHaveBeenCalled();
    expect(submitAction).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }), { detail: 0 }); });
    expect(submitAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: [[100, 200]] } }, 0);
  });

  it("rejects a drop on the attacker headed for the other defender", async () => {
    const { submitAction } = blockAdapter();
    render(<><Board /><ActionButton /></>);
    press(at(100));
    drag(at(100), at(205));
    expect(useArrowDraftStore.getState().aim?.state).toBe("free");
    lift(at(100));
    expect(blocks()).toEqual({});
    dragTo(at(100), at(200));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" })); });
    expect(submitAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: [[100, 200]] } }, 0);
  });

  it.each([
    { name: "Confirm Blockers (1)", stage: true },
    { name: "Tap Again: Block with None", stage: false },
  ])("fences a held aim on keyboard $name and lets a failed declaration be retried", async ({ name, stage }) => {
    const { submitAction } = blockAdapter();
    // The client's ES2020 lib does not include Promise.withResolvers.
    let reject!: (error: Error) => void;
    submitAction.mockReturnValueOnce(new Promise<SubmitResult>((_, fail) => { reject = fail; }));
    const user = userEvent.setup();
    render(<><Board /><ActionButton /></>);
    const pairs = stage ? [[100, 200]] : [];
    const draft = stage ? { 100: [200] } : {};
    if (stage) dragTo(at(100), at(200));
    else fireEvent.click(screen.getByRole("button", { name: "Block with None" }), { detail: 0 });

    press(at(101));
    drag(at(101), at(201));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    screen.getByRole("button", { name: "Expand attackers" }).focus();
    await user.tab();
    expect(screen.getByRole("button", { name })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(submitAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: pairs } }, 0);
    expect(useMultiplayerStore.getState().actionPending).toBe(false);
    const aimAtConfirm = useArrowDraftStore.getState().aim;
    const heldAtConfirm = isCardGestureHeld(useUiStore.getState());

    lift(at(101));
    expect(blocks()).toEqual(draft);
    expect(clicked).not.toHaveBeenCalled();
    expect(aimAtConfirm).toBeNull();
    expect(heldAtConfirm).toBe(false);

    press(at(101));
    drag(at(101), at(201));
    expect(useArrowDraftStore.getState().aim).toBeNull();
    fireEvent.pointerUp(at(101), point(300));
    expect(blocks()).toEqual(draft);

    await act(async () => { reject(new Error("Worker refused the declaration")); });
    expect(blocks()).toEqual(draft);
    dragTo(at(101), at(201));
    expect(blocks()).toEqual({ ...draft, 101: [201] });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: `Confirm Blockers (${pairs.length + 1})` }), { detail: 0 });
    });
    expect(submitAction).toHaveBeenCalledTimes(2);
    expect(submitAction).toHaveBeenLastCalledWith({
      type: "DeclareBlockers", data: { assignments: [...pairs, [101, 201]] },
    }, 0);
  });

  it("adds while there is room but offers no aim to a full blocker", () => {
    render(<Board />);
    dragTo(at(100), at(200));
    dragTo(at(101), at(200));
    dragTo(at(101), at(201));
    for (const [blocker, attacker] of [[100, 201], [101, 204]]) {
      press(at(blocker));
      drag(at(blocker), at(attacker));
      expect(useArrowDraftStore.getState().aim).toBeNull();
      lift(at(blocker));
    }
    expect(blocks()).toEqual({ 100: [200], 101: [200, 201] });
  });

  it("goes free over the table, an ally, itself and an unoffered attachment", () => {
    render(<Board />);
    for (const over of [screen.getByTestId("table"), at(101), at(100), at(301)]) {
      press(at(100));
      drag(at(100), over);
      expect(useArrowDraftStore.getState().aim?.state).toBe("free");
      lift(at(100));
      expect(useArrowDraftStore.getState().continues).toBeNull();
      expect(blocks()).toEqual({});
    }
    expect(clicked).not.toHaveBeenCalled();
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({ 100: [200] });
  });

  it("checks the actual lift instead of the last legal sample", () => {
    render(<Board />);
    press(at(100));
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    under = at(201);
    lift(at(100), 310);
    expect(useArrowDraftStore.getState()).toMatchObject({
      aim: null, continues: { key: "100:201", lift: { x: 310, y: 100 } },
    });
    expect(blocks()).toEqual({ 100: [201] });
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("leaves an unsteady press and Escape before a drag to the usual click handling", () => {
    render(<Board />);
    const behind = vi.fn();
    window.addEventListener("keydown", behind);
    try {
      press(at(100));
      fireEvent.pointerMove(at(100), { ...point(107), buttons: 1 });
      fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
      lift(at(100), 107);
      expect(behind).toHaveBeenCalledTimes(1);
      expect(clicked).toHaveBeenCalledExactlyOnceWith(100);
    } finally {
      window.removeEventListener("keydown", behind);
    }
  });

  it("keeps the picked blocker on Escape and drops the click however late the lift is", () => {
    render(<Board />);
    vi.useFakeTimers();
    act(() => applyBlockClick(useUiStore.getState().blockOffer, 101));
    press(at(100));
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    expect(useBoardAimStore.getState().aim).toBeNull();
    vi.advanceTimersByTime(5000);
    lift(at(100));
    expect(clicked).not.toHaveBeenCalled();
    expect(blocks()).toEqual({});
    expect(useUiStore.getState().pendingBlocker).toBe(101);
    press(at(101));
    lift(at(101), 100);
    expect(clicked).toHaveBeenCalledExactlyOnceWith(101);
  });

  it("does not consume the next click after the browser cancels the pointer", () => {
    render(<Board />);
    press(at(100));
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    fireEvent.pointerCancel(at(100), point(300));
    fireEvent.click(at(101), { detail: 1 });
    expect(clicked).toHaveBeenCalledExactlyOnceWith(101);
    expect(blocks()).toEqual({});
  });

  it("cancels a held aim when the board is gated and ignores its lift after the gate reopens", () => {
    const { rerender } = render(<BoardInputGatedContext.Provider value={false}><Board /></BoardInputGatedContext.Provider>);
    press(at(100));
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    rerender(<BoardInputGatedContext.Provider value><Board /></BoardInputGatedContext.Provider>);
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    expect(useArrowDraftStore.getState().aim).toBeNull();
    rerender(<BoardInputGatedContext.Provider value={false}><Board /></BoardInputGatedContext.Provider>);
    lift(at(100));
    expect(blocks()).toEqual({});
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({ 100: [200] });
  });

  it("continues through an equal offer but does not let a pending undo drop", () => {
    render(<Board />);
    press(at(100));
    drag(at(100), at(200));
    ask();
    lift(at(100));
    expect(blocks()).toEqual({ 100: [200] });

    press(at(101));
    drag(at(101), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    act(() => useGameStore.setState({ pendingUndoId: 1 }));
    expect(useArrowDraftStore.getState().aim).toBeNull();
    lift(at(101));
    expect(blocks()).toEqual({ 100: [200] });
  });

  it("ignores an old lift after the engine replaces a held decision with the same prompt", () => {
    const viewer = { ...recommendedPassView("block"), autoPassRecommended: false, opportunities: [] };
    const decision = (id: string) => act(() => useGameStore.setState({
      viewerInteraction: { ...viewer, interactionIds: [id as InteractionId] },
    }));
    decision("s.1.1");
    render(<><Board /><ActionButton /></>);
    press(at(100));
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");

    decision("s.2.1");
    expect(useArrowDraftStore.getState().aim).toBeNull();
    lift(at(100));
    expect(blocks()).toEqual({});
    expect(clicked).not.toHaveBeenCalled();
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({ 100: [200] });
  });

  it("leaves controls, collapse counts and drawer faces to ordinary clicks", () => {
    const { rerender } = render(<Board />);
    const badge = screen.getByRole("button", { name: "Expand blockers" });
    for (const source of [screen.getByRole("button", { name: "Pick" }), at(300), at(110), badge]) {
      press(source);
      drag(source, at(200));
      expect(useArrowDraftStore.getState().aim).toBeNull();
      fireEvent.pointerUp(source, point(300));
    }
    fireEvent.click(badge);
    expect(clicked.mock.calls).toEqual([["expand blockers"]]);
    rerender(<Board drawer="source" />);
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({});
    rerender(<Board drawer="target" />);
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({});
    rerender(<Board />);
    dragTo(at(100), at(202));
    dragTo(at(100), screen.getByRole("button", { name: "Expand attackers" }));
    expect(blocks()).toEqual({});
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({ 100: [200] });
  });

  it.each(["row-total", "pile"])("rejects an otherwise legal face with a %s count", (kind) => {
    render(<Board />);
    const face = at(200);
    face.setAttribute("data-permanent-count-anchor", kind);
    press(at(100));
    drag(at(100), face);
    expect(useArrowDraftStore.getState().aim?.state).toBe("free");
    lift(at(100));
    expect(blocks()).toEqual({});
    face.removeAttribute("data-permanent-count-anchor");
    dragTo(at(100), face);
    expect(blocks()).toEqual({ 100: [200] });
  });

  it("leaves a replayed press to the picture's ordinary click handling", () => {
    render(<Board />);
    const down = new PointerEvent("pointerdown", { ...point(100), bubbles: true });
    markSeatReplay(down, new PointerEvent("pointerdown"));
    fireEvent(at(100), down);
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim).toBeNull();
    lift(at(100));
    expect(clicked).toHaveBeenCalledExactlyOnceWith(100);
    dragTo(at(100), at(200));
    expect(blocks()).toEqual({ 100: [200] });
  });

  it("frees a stationary pointer when the target scrolls away and stages nothing", () => {
    render(<Board />);
    press(at(100));
    drag(at(100), at(200));
    expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
    under = screen.getByTestId("table");
    fireEvent.scroll(window);
    expect(useArrowDraftStore.getState().aim?.state).toBe("free");
    lift(at(100));
    expect(blocks()).toEqual({});
  });

  it.each(["drop", "cancel"])("keeps the current row order through Reset Blocks until %s", (end) => {
    const { gameState } = useGameStore.getState();
    const groups = groupByName([gameState!.objects[100], gameState!.objects[101]], undefined, undefined, undefined, false);
    function DragRow() {
      const staged = useUiStore((state) => state.blockerAssignments.has(101));
      const onPointerDown = useBoardAim();
      const ordered = useHeldGroupOrder(staged ? [groups[1], groups[0]] : groups);
      return (
        <div onPointerDown={onPointerDown} data-testid="blocker-row">
          {ordered.map(({ ids: [id] }) => <div key={id} data-testid={`card-${id}`} data-permanent-card={id}>{id}</div>)}
        </div>
      );
    }
    render(<><DragRow /><div data-testid="card-200" data-permanent-card="200" />
      <div data-testid="card-201" data-permanent-card="201" /><ActionButton /></>);
    const row = screen.getByTestId("blocker-row");
    expect(row).toHaveTextContent("100101");
    dragTo(at(101), at(200));
    expect(row).toHaveTextContent("101100");
    press(at(101));
    drag(at(101), at(201));
    expect(useBoardAimStore.getState().aim?.objects.has(200)).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Reset Blocks" }), { detail: 0 });
    expect(blocks()).toEqual({});
    expect(useBoardAimStore.getState().aim?.objects.has(200)).toBe(true);
    expect(row).toHaveTextContent("101100");
    if (end === "drop") lift(at(101));
    else fireEvent.pointerCancel(at(101), point(300));
    expect(row).toHaveTextContent(end === "drop" ? "101100" : "100101");
    expect(blocks()).toEqual(end === "drop" ? { 101: [201] } : {});
    if (end === "drop") {
      fireEvent.click(screen.getByRole("button", { name: "Reset Blocks" }), { detail: 0 });
      expect(row).toHaveTextContent("100101");
    }
  });

  it("re-hits a native-animated control after an idle sample in the same timeline frame", async () => {
    render(<Board />);
    const control = screen.getByRole("button", { name: "Pick" });
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 1;
    let clock = -1_000_000;
    const timeline = Object.getOwnPropertyDescriptor(document, "timeline");
    Object.defineProperty(document, "timeline", { configurable: true, value: { get currentTime() { return clock; } } });
    const frame = (advance = true) => act(() => {
      if (advance) clock += 16;
      const pending = [...frames.values()];
      frames.clear();
      for (const callback of pending) callback(clock);
    });
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      const id = nextFrame++;
      frames.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => { frames.delete(id); });
    const animations = Object.getOwnPropertyDescriptor(document, "getAnimations");
    let playing: AnimationPlayState = "idle";
    const animation = {
      get playState() { return playing; },
      get pending() { return playing === "idle"; },
      effect: { target: control, getComputedTiming: () => ({ endTime: 600 }) },
    } as unknown as Animation;
    let animating = false;
    Object.defineProperty(document, "getAnimations", { configurable: true, value: () => (animating ? [animation] : []) });

    try {
      press(at(100));
      drag(at(100), at(200));
      expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
      expect(frames.size).toBe(0);
      expect(cardsInMotion()).toBe(false);
      animating = true;
      await act(async () => {
        control.style.opacity = "0.5";
        const { promise, resolve } = Promise.withResolvers<void>();
        setTimeout(resolve, 0);
        await promise;
      });
      expect(cardsInMotion()).toBe(false);
      frame(false);
      expect(useArrowDraftStore.getState().aim?.state).toBe("legal");
      playing = "running";
      under = control;
      frame();
      expect(useArrowDraftStore.getState().aim?.state).toBe("free");
      animating = false;
      frame();
      expect(frames.size).toBe(0);
      lift(at(100));
      expect(blocks()).toEqual({});
    } finally {
      if (animations) Object.defineProperty(document, "getAnimations", animations);
      else Reflect.deleteProperty(document, "getAnimations");
      if (timeline) Object.defineProperty(document, "timeline", timeline);
      else Reflect.deleteProperty(document, "timeline");
    }
  });
});
