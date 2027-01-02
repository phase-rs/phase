import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, GameState, SubmitResult, WaitingFor } from "../../../adapter/types.ts";
import * as choiceDraft from "../../../game/choiceDraft.ts";
import { toggleBlock, type BlockRooms } from "../../../game/choiceDraft.ts";
import * as dispatch from "../../../game/dispatch.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { ATTACHMENT_CONTROL_ATTRIBUTE } from "../../../game/unTouch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, declareBlockersWaitingForFactory } from "../../../test/factories/gameStateFactory.ts";
import { seedBlockRooms, setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { HelpSheet } from "../../help/HelpSheet.tsx";
import { ActionButton } from "../ActionButton.tsx";
import { PermanentCard } from "../PermanentCard.tsx";
import { markSeatReplay } from "../seatActivation.ts";

const queryMock = vi.hoisted(() => vi.fn((): Promise<unknown> => new Promise(() => {})));
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ query: queryMock }),
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({
    src: null, isLoading: false, isRotated: false, isFlip: false, advanceFailedSource: vi.fn(),
  }),
  useCardBackImage: () => ({ src: null, isLoading: false, advanceFailedSource: vi.fn() }),
}));

vi.mock("../../card/CardImage.tsx", () => ({
  CardImage: (props: { cardName?: string; faceDown?: boolean }) => (
    <div
      aria-label={props.faceDown ? "Face-down card" : props.cardName}
      data-face-down={props.faceDown ? "true" : "false"}
    />
  ),
}));

const BLOCKER = 100;
const ATTACKER_A = 200;
const ATTACKER_B = 201;
const ATTACHMENT = 101;

const mouse = { button: 0, isPrimary: true, pointerId: 1, pointerType: "mouse" };
type PointerInit = typeof mouse;
const ESCAPE = { key: "Escape", code: "Escape" };

function blockObjects(): GameObject[] {
  return [
    gameObjectFactory.creature(2, 2).onBattlefield().withId(BLOCKER).named("Foriysian Brigade").ownedBy(0).build(),
    gameObjectFactory.creature(2, 2).onBattlefield().withId(ATTACKER_A).named("Savannah Lions").ownedBy(1).build(),
    gameObjectFactory.creature(2, 2).onBattlefield().withId(ATTACKER_B).named("Isamaru, Hound of Konda").ownedBy(1).build(),
  ];
}

function blockerPrompt(
  overrides: Partial<Extract<WaitingFor, { type: "DeclareBlockers" }>["data"]> = {},
): WaitingFor {
  return declareBlockersWaitingForFactory.build({
    data: {
      player: 0,
      valid_blocker_ids: [BLOCKER],
      valid_block_targets: { [BLOCKER]: [ATTACKER_A, ATTACKER_B] },
      block_capacities: { [BLOCKER]: 2 },
      block_draft_rooms: { [BLOCKER]: [2, 1] },
      ...overrides,
    },
  });
}

function setupBoard(options: {
  prompt?: WaitingFor;
  rooms?: BlockRooms;
  objects?: GameObject[];
} = {}) {
  const prompt = options.prompt ?? blockerPrompt();
  const objects = options.objects ?? blockObjects();
  const gameState: GameState = buildGameState({
    turn_number: 4,
    active_player: 1,
    phase: "DeclareBlockers",
    players: buildPlayers([{ id: 0 }, { id: 1 }]),
    priority_player: 0,
    objects: buildObjectMap(...objects),
    battlefield: objects.map((object) => object.id),
    waiting_for: prompt,
  });
  setGameStoreForTest({
    gameState,
    waitingFor: prompt,
    legalActions: [],
    viewerInteraction: null,
    pendingUndoId: null,
  });
  useUiStore.setState({
    combatMode: "blockers",
    pendingBlocker: null,
    selectedAttackers: [],
    blockerAssignments: new Map(),
    blockOffer: null,
    blockSubmissionOffer: null,
    combatClickHandler: null,
    flexEditMode: false,
    helpSheetOpen: false,
  });
  seedBlockRooms(options.rooms ?? { [BLOCKER]: [2, 1] });
}

function renderCards(ids: number[] = [BLOCKER, ATTACKER_A, ATTACKER_B]) {
  return render(<>{ids.map((id) => <PermanentCard key={id} objectId={id} />)}</>);
}

function renderBoard(ids: number[] = [BLOCKER, ATTACKER_A, ATTACKER_B]) {
  return render(
    <>
      <ActionButton />
      {ids.map((id) => <PermanentCard key={id} objectId={id} />)}
    </>,
  );
}

function cardEl(id: number): HTMLElement {
  const element = document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`);
  if (!element) throw new Error(`card ${id} is not rendered`);
  return element;
}

function stubUnder(under: (x: number, y: number) => Element | null) {
  Object.defineProperty(document, "elementFromPoint", { value: vi.fn(under), configurable: true });
}

function press(target: Element, pointer: PointerInit = mouse, x = 10, y = 10) {
  fireEvent.pointerDown(target, { ...pointer, clientX: x, clientY: y });
}

type EventNode = Element | Window;

function move(target: EventNode, x: number, y = 10, pointer: PointerInit = mouse) {
  fireEvent.pointerMove(target, { ...pointer, clientX: x, clientY: y, buttons: 1 });
}

function release(target: EventNode, x: number, y = 10, pointer: PointerInit = mouse) {
  fireEvent.pointerUp(target, { ...pointer, clientX: x, clientY: y });
}

function mainLine(): SVGLineElement | null {
  return document.querySelector<SVGLineElement>("body > svg line[stroke-width='6']");
}

function edgeLine(): SVGLineElement | null {
  return document.querySelector<SVGLineElement>("body > svg line[stroke='#0b1220']");
}

function held(blocker: number): number[] {
  return [...(useUiStore.getState().blockerAssignments.get(blocker) ?? [])].sort();
}

beforeEach(() => {
  window.matchMedia = ((query: string) => ({
    matches: query === "(hover: hover)" || query === "(any-hover: hover)",
    media: query,
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })) as unknown as typeof window.matchMedia;
  usePreferencesStore.setState({
    battlefieldCardDisplay: "full_card",
    showKeywordStrip: false,
    tapRotation: "classic",
  });
  useUiStore.setState({
    selectedObjectId: null,
    hoveredObjectId: null,
    inspectedObjectId: null,
    inspectedCardName: null,
    combatMode: null,
    pendingBlocker: null,
    selectedAttackers: [],
    blockerAssignments: new Map(),
    blockOffer: null,
    blockSubmissionOffer: null,
    combatClickHandler: null,
    selectedCardIds: [],
    pendingAbilityChoice: null,
    cardGestureHoldOwners: new Set(),
    draggingGestureOwners: new Set(),
    isDragging: false,
  });
  useMultiplayerStore.setState({ actionPending: false });
});

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  useGameStore.setState(useGameStore.getInitialState());
  delete (document as { elementFromPoint?: unknown }).elementFromPoint;
  vi.useRealTimers();
});

describe("dragging a blocker onto an attacker", () => {
  it("picks the blocker, draws the line, then stages the pair and puts the blocker down", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    const attacker = cardEl(ATTACKER_A);
    stubUnder((x) => (x >= 150 ? attacker : null));
    vi.spyOn(blocker, "getBoundingClientRect").mockReturnValue(new DOMRect(200, 300, 100, 140));

    press(blocker);
    // Crossing the threshold starts the drag: pendingBlocker is picked and a
    // dashed free-state arrow with an unbroken dark edge is drawn.
    move(blocker, 40);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
    const freeLine = mainLine();
    expect(freeLine).not.toBeNull();
    expect(freeLine?.getAttribute("stroke")).toBe("#e2e8f0");
    expect(freeLine?.getAttribute("stroke-dasharray")).toBe("10 8");
    // From the card's center, not from the press at (10, 10).
    expect(freeLine?.getAttribute("x1")).toBe("250");
    expect(freeLine?.getAttribute("y1")).toBe("370");
    const edge = edgeLine();
    expect(edge?.getAttribute("stroke-width")).toBe("10");
    expect(edge?.getAttribute("opacity")).toBe("0.72");
    expect(edge?.getAttribute("stroke-dasharray")).toBeNull();
    // Marked as an arrow overlay, so drawing it wakes no measuring of the board.
    expect(edge?.closest("[data-arrow-overlay]")).not.toBeNull();

    // Moving over an offered attacker turns the line valid (solid sky blue).
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");
    expect(mainLine()?.getAttribute("stroke-dasharray")).toBeNull();
    expect(edgeLine()?.getAttribute("opacity")).toBe("0.5");

    // Red if BlockDrag's drop (toggleBlock(offer, objectId, target)) or onEnd
    // (setPendingBlocker(null)) is removed.
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
    // The start, one move and the release. Red if the drop or a render looks the
    // target up again.
    expect(document.elementFromPoint).toHaveBeenCalledTimes(3);
  });
});

describe("a drag never removes a block and ends wherever it is released", () => {
  it("leaves the draft alone when released on nothing", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => null);

    press(blocker);
    move(blocker, 40);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);

    // Red if blockTargetAt's null-target refusal or onEnd's pendingBlocker
    // clear is removed.
    act(() => { release(window, 40); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("leaves a held pair in place when released over the same attacker", () => {
    setupBoard();
    const offer = useUiStore.getState().blockOffer;
    if (!offer) throw new Error("offer not seeded");
    toggleBlock(offer, BLOCKER, ATTACKER_A);
    renderCards();
    const blocker = cardEl(BLOCKER);
    const attacker = cardEl(ATTACKER_A);
    stubUnder(() => attacker);

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()).not.toBeNull();

    // Red if blockTargetAt's held check (blockerAssignments has attacker ->
    // refuse) is removed: toggleBlock would remove the held pair.
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("Escape ends the drag with the draft unchanged", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);

    // Red if the Escape branch of useAimDrag's key handler stops calling cancel().
    act(() => { fireEvent.keyDown(window, ESCAPE); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
    fireEvent.keyUp(window, ESCAPE);
  });
});

describe("the same-as-shown rule", () => {
  it("drops nothing when the shown attacker slid away before release", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");

    // Red if the release trusted the value behind the shown line instead of
    // re-running accepts at the release point.
    stubUnder(() => null);
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("drops nothing when a different valid attacker slid under before release", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");

    // Red if releaseOn's `value === shown` comparison is removed: the release
    // would drop on ATTACKER_B, which the line never showed.
    stubUnder(() => cardEl(ATTACKER_B));
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });
});

describe("a button pressed while the pointer is still", () => {
  it("does not show a card that slid under, and a real movement does", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => null);

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#e2e8f0");
    stubUnder(() => cardEl(ATTACKER_A));
    const middleToo = { ...mouse, clientX: 200, clientY: 10, buttons: 5 };
    act(() => { fireEvent.pointerMove(window, middleToo); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#e2e8f0");
    act(() => { fireEvent.pointerMove(window, { ...middleToo, clientX: 201 }); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");
    act(() => { release(window, 201); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
  });
});

describe("a drag only adds, and only what is offered", () => {
  function dragOnto(attacker: number, stroke: string) {
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(attacker));
    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe(stroke);
    act(() => { release(window, 200); });
  }

  it("stages nothing on an attacker shown in the battlefield drawer, and the one on the board as ever", () => {
    setupBoard();
    // As the drawer stands in the page: a panel around its cards.
    render(
      <>
        <PermanentCard objectId={BLOCKER} />
        <PermanentCard objectId={ATTACKER_A} />
        <div data-battlefield-drawer="1"><PermanentCard objectId={ATTACKER_B} /></div>
      </>,
    );
    dragOnto(ATTACKER_B, "#e2e8f0");
    expect(held(BLOCKER)).toEqual([]);
    dragOnto(ATTACKER_A, "#38bdf8");
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
  });

  it.each([
    { name: "keeps the block it holds and adds the second", capacity: 2, rooms: [2, 1], after: [ATTACKER_A, ATTACKER_B], stroke: "#38bdf8" },
    { name: "leaves a full blocker's block where it is", capacity: 1, rooms: [1], after: [ATTACKER_A], stroke: "#e2e8f0" },
  ])("$name", ({ capacity, rooms, after, stroke }) => {
    setupBoard({
      prompt: blockerPrompt({ block_capacities: { [BLOCKER]: capacity }, block_draft_rooms: { [BLOCKER]: rooms } }),
      rooms: { [BLOCKER]: rooms },
    });
    renderCards();
    act(() => { toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);

    dragOnto(ATTACKER_B, stroke);
    expect(held(BLOCKER)).toEqual(after);
  });

  it("stages nothing on an attacker the engine does not offer this blocker", () => {
    setupBoard({ prompt: blockerPrompt({ valid_block_targets: { [BLOCKER]: [ATTACKER_A] } }) });
    renderCards();
    dragOnto(ATTACKER_B, "#e2e8f0");
    expect(held(BLOCKER)).toEqual([]);
  });

  it("stages nothing when the lift is off the shown attacker, without a move", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder((x) => (x < 250 ? cardEl(ATTACKER_A) : null));
    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");

    act(() => { release(window, 300); });
    expect(held(BLOCKER)).toEqual([]);
  });

  it("stages nothing on an attacker that came under the pointer after the line showed none", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => null);
    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#e2e8f0");

    stubUnder(() => cardEl(ATTACKER_A));
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
  });
});

describe("the long-press timer and the drag", () => {
  it("positive control: a still mouse press still opens inspection after 500 ms", () => {
    vi.useFakeTimers();
    setupBoard();
    renderCards();
    press(cardEl(BLOCKER));
    // Red if useLongPress's setTimeout(fire, ...) no longer arms the hold.
    act(() => { vi.advanceTimersByTime(500); });
    expect(useUiStore.getState().inspectedObjectId).toBe(BLOCKER);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });

  it("starts a drag on a move before the timer and never opens inspection", () => {
    vi.useFakeTimers();
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    act(() => { move(blocker, 40); });
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
    expect(mainLine()).not.toBeNull();

    // Red if useLongPress's onPointerMove stops clearing its live timer when
    // a drag starts.
    act(() => { vi.advanceTimersByTime(600); });
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
  });

  it("does not start a drag from a move after the hold has fired", () => {
    vi.useFakeTimers();
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    act(() => { vi.advanceTimersByTime(500); });
    expect(useUiStore.getState().inspectedObjectId).toBe(BLOCKER);

    // Red if useLongPress's onPointerMove loses its `holdRef.current` guard and
    // starts the drag after inspection already fired.
    act(() => { move(blocker, 200); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
  });
});

describe("the drag uses up only its own click", () => {
  function cards() {
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    stubUnder(() => null);
    return { clickHandler, blocker: cardEl(BLOCKER) };
  }
  /** A click as a browser that names no pointer sends it. */
  const click = (target: Element, clientX: number, detail = 1, clientY = 10) =>
    act(() => { fireEvent.click(target, { detail, clientX, clientY }); });
  function drag(blocker: Element, pointer: PointerInit = mouse) {
    press(blocker, pointer);
    move(blocker, 40, 10, pointer);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
  }
  const loseCapture = () => act(() => {
    window.dispatchEvent(new PointerEvent("lostpointercapture", { pointerId: 1, pointerType: "mouse" }));
  });

  it("swallows the click after lostpointercapture, then an ordinary click reaches the card", () => {
    const { clickHandler, blocker } = cards();
    drag(blocker);
    loseCapture();
    expect(useUiStore.getState().pendingBlocker).toBeNull();

    // The button lifts on the source card and the browser's click lands there.
    // Red if useLongPress stops taking the drag's click.
    release(window, 40);
    click(blocker, 40);
    expect(clickHandler).not.toHaveBeenCalled();

    click(blocker, 40);
    expect(clickHandler).toHaveBeenCalledExactlyOnceWith(BLOCKER);
  });

  it.each([
    { name: "a click less than 1 px off the lift is the drag's", at: 40, taken: true },
    { name: "a click more than 1 px off the lift is not", at: 42, taken: false },
  ])("$name", ({ at, taken }) => {
    const { clickHandler, blocker } = cards();
    drag(blocker);
    // A lift's point can be fractional where its click's is whole.
    act(() => { release(window, 40.9, 10.9); });
    click(blocker, at);
    expect(clickHandler).toHaveBeenCalledTimes(taken ? 0 : 1);
  });

  it("the next mouse press ends the wait for a lift that never came", () => {
    const { clickHandler, blocker } = cards();
    drag(blocker);
    loseCapture();
    press(blocker);
    release(blocker, 10);
    click(blocker, 10);
    expect(clickHandler).toHaveBeenCalledExactlyOnceWith(BLOCKER);
  });

  it("a finger that shares the mouse's pointer id neither drops the block nor takes the drag's click", () => {
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    // Firefox can give the mouse and the first finger id 0 both.
    const zero = { ...mouse, pointerId: 0 };
    const finger = { ...zero, pointerType: "touch" };
    drag(blocker, zero);
    act(() => { move(window, 200, 10, zero); });

    act(() => { press(cardEl(ATTACKER_A), finger, 200); });
    act(() => { release(window, 200, 10, finger); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    click(blocker, 200);
    expect(clickHandler).toHaveBeenCalledTimes(1);

    // The mouse's own lift and click, still to come.
    act(() => { release(window, 300, 10, zero); });
    click(blocker, 300);
    expect(clickHandler).toHaveBeenCalledTimes(1);
  });

  it("takes the drag's click that names no pointer, after a finger whose click a marker stopped", () => {
    const { clickHandler, blocker } = cards();
    const finger = { ...mouse, pointerId: 2, pointerType: "touch" };
    press(blocker, finger);
    fireEvent.pointerUp(blocker, { ...finger, clientX: 10, clientY: 10 });
    drag(blocker);
    // The left button lifts under the held middle one: a move, then the click on the card.
    act(() => { fireEvent.pointerMove(window, { ...mouse, clientX: 10, clientY: 10, buttons: 4 }); });
    click(blocker, 10);
    expect(clickHandler).not.toHaveBeenCalled();
  });

  it("leaves the context menu alone while a drag is held", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => null);

    press(blocker);
    move(blocker, 40);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
    expect(fireEvent.contextMenu(blocker)).toBe(true);
  });

  it("another pointer's tap and the keyboard pass while the drag's own click is still to come", () => {
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const click = (pointerId: number, detail: number) =>
      fireEvent(blocker, new PointerEvent("click", { pointerId, detail, clientX: pointerId === 1 ? 40 : 10, clientY: 10, bubbles: true }));

    press(blocker);
    move(blocker, 40);
    // A finger on the card ends the drag and takes its own tap.
    const touch = { ...mouse, pointerId: 2, pointerType: "touch" };
    act(() => { press(blocker, touch); });
    act(() => { release(blocker, 10, 10, touch); });
    act(() => { click(2, 1); });
    expect(clickHandler).toHaveBeenCalledTimes(1);
    act(() => { click(-1, 0); });
    expect(clickHandler).toHaveBeenCalledTimes(2);
    // Red if another pointer's press gives up the drag's click.
    act(() => { release(window, 40); });
    act(() => { click(1, 1); });
    expect(clickHandler).toHaveBeenCalledTimes(2);
  });
});

// Every way a drag ends, from every pick there can be before it. A drag that stages nothing leaves that pick; one that
// stages, outlives its offer or is reset, leaves none. Where no lift is seen, the next click is main's: it toggles the pick.
describe("the pick after a drag", () => {
  const OTHER = 150;
  const STARTS = { "nothing picked": null, "this picked": BLOCKER, "another picked": OTHER } as const;
  const key = (type: "keydown" | "keyup") =>
    window.dispatchEvent(new KeyboardEvent(type, { key: "Escape", code: "Escape", bubbles: true }));
  const ENDS: Record<string, { end: () => void; staged?: true; gone?: true; unseen?: true }> = {
    "Escape": { end: () => { key("keydown"); key("keyup"); }, unseen: true },
    "a finger": { end: () => press(document.body, { ...mouse, pointerType: "touch", pointerId: 5 }), unseen: true },
    "lost capture": {
      end: () => window.dispatchEvent(new PointerEvent("lostpointercapture", { pointerId: 1, pointerType: "mouse" })),
      unseen: true,
    },
    "a release on nothing": { end: () => { stubUnder(() => null); move(window, 300); release(window, 300); } },
    "a new offer": { end: () => useGameStore.setState({ rewindCount: 1 }), gone: true },
    "an Undo request": { end: () => useGameStore.setState({ pendingUndoId: 1 }) },
    "layout edit": { end: () => useUiStore.setState({ flexEditMode: true }) },
    "the help sheet": { end: () => useUiStore.getState().setHelpSheetOpen(true) },
    "Reset Blocks": { end: () => useUiStore.setState({ blockerAssignments: new Map(), pendingBlocker: null }), gone: true },
    "a staged block": { end: () => release(window, 200), staged: true },
  };

  it.each(Object.keys(STARTS).flatMap((start) => Object.keys(ENDS).map((end) => ({ start, end }))))(
    "with $start, after $end",
    ({ start, end }) => {
      setupBoard();
      renderBoard();
      if (end === "the help sheet") render(<HelpSheet />);
      const picked = STARTS[start as keyof typeof STARTS];
      act(() => { useUiStore.setState({ pendingBlocker: picked }); });
      const blocker = cardEl(BLOCKER);
      stubUnder(() => cardEl(ATTACKER_A));
      press(blocker);
      act(() => { move(blocker, 40); });
      act(() => { move(window, 200); });
      expect(mainLine()).not.toBeNull();

      const how = ENDS[end];
      act(() => { how.end(); });
      expect(mainLine()).toBeNull();
      const after = how.staged || how.gone ? null : picked;
      expect(useUiStore.getState().pendingBlocker).toBe(after);
      expect(held(BLOCKER)).toEqual(how.staged ? [ATTACKER_A] : []);
      if (end === "the help sheet") {
        // The drag left no key listener: the first Escape is the sheet's.
        fireEvent.keyDown(window, { key: "Escape" });
        expect(useUiStore.getState().helpSheetOpen).toBe(false);
      }

      if (!how.unseen) return;
      act(() => { fireEvent.click(blocker, { detail: 1, clientX: 500, clientY: 10 }); });
      expect(useUiStore.getState().pendingBlocker).toBe(picked === BLOCKER ? null : BLOCKER);
    },
  );
});

describe("a card that moves under a still pointer", () => {
  const frames = () => act(async () => {
    for (let frame = 0; frame < 4; frame++) await new Promise((next) => requestAnimationFrame(next));
  });
  const BLUE = "#38bdf8";
  const GREY = "#e2e8f0";
  let under: Element | null = null;
  const popup = document.createElement("div");
  // Marked as the real marker popup is: its arrival wakes no measuring of the board.
  popup.setAttribute("data-arrow-overlay", "");
  afterEach(() => popup.remove());

  /** A drag from the blocker, held still on the first attacker with its line blue. */
  async function aim() {
    setupBoard();
    renderCards();
    under = cardEl(ATTACKER_A);
    stubUnder(() => under);
    const blocker = cardEl(BLOCKER);
    press(blocker);
    act(() => { move(blocker, 40); });
    act(() => { move(window, 200); });
    await frames();
    expect(mainLine()?.getAttribute("stroke")).toBe(BLUE);
  }

  it.each([
    // Nothing tells the drag: each frame asks what is under the pointer.
    { name: "the card scrolled, laid out or animated away", takes: () => null },
    { name: "a popup opened over the point", takes: () => document.body.appendChild(popup) },
  ])("greys the line after $name, and the release stages nothing", async ({ takes }) => {
    await aim();
    under = takes();
    await frames();
    expect(mainLine()?.getAttribute("stroke")).toBe(GREY);
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
  });

  it("does not take the attacker that slid under until the pointer moves", async () => {
    await aim();
    under = cardEl(ATTACKER_B);
    await frames();
    expect(mainLine()?.getAttribute("stroke")).toBe(GREY);
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);

    press(cardEl(BLOCKER));
    act(() => { move(cardEl(BLOCKER), 40); });
    under = cardEl(ATTACKER_A);
    act(() => { move(window, 200); });
    under = cardEl(ATTACKER_B);
    await frames();
    act(() => { move(window, 201); });
    expect(mainLine()?.getAttribute("stroke")).toBe(BLUE);
    act(() => { release(window, 201); });
    expect(held(BLOCKER)).toEqual([ATTACKER_B]);
  });

  it("greys the line when the drag started on the card and it left before any further move", async () => {
    setupBoard();
    renderCards();
    under = cardEl(ATTACKER_A);
    stubUnder(() => under);
    press(cardEl(BLOCKER));
    act(() => { move(cardEl(BLOCKER), 40); });
    expect(mainLine()?.getAttribute("stroke")).toBe(BLUE);
    under = null;
    await frames();
    expect(mainLine()?.getAttribute("stroke")).toBe(GREY);
  });

  it("asks at most once a frame while the line is blue, and nothing while it is grey or after the drag", async () => {
    // Frames run by hand. Only the drag asks the page what is under a point.
    const planned = new Map<number, FrameRequestCallback>();
    let id = 0;
    const request = vi.spyOn(window, "requestAnimationFrame").mockImplementation((run) => { planned.set(++id, run); return id; });
    const cancel = vi.spyOn(window, "cancelAnimationFrame").mockImplementation((n) => { planned.delete(n); });
    const step = () => {
      const run = [...planned.values()];
      planned.clear();
      const before = vi.mocked(document.elementFromPoint).mock.calls.length;
      act(() => { run.forEach((frame) => frame(0)); });
      return vi.mocked(document.elementFromPoint).mock.calls.length - before;
    };
    try {
      setupBoard();
      renderCards();
      under = cardEl(ATTACKER_A);
      stubUnder(() => under);
      press(cardEl(BLOCKER));
      act(() => { move(cardEl(BLOCKER), 40); });
      act(() => { move(window, 200); });
      act(() => { move(window, 201); });
      expect([step(), step()]).toEqual([1, 1]);
      under = null;
      expect([step(), step()]).toEqual([1, 0]);
      under = cardEl(ATTACKER_A);
      act(() => { move(window, 202); });
      expect(step()).toBe(1);
      // A move greys the line while a frame is planned: that frame asks nothing.
      under = null;
      act(() => { move(window, 203); });
      expect(step()).toBe(0);
      under = cardEl(ATTACKER_A);
      act(() => { move(window, 202); });
      act(() => { release(window, 202); });
      expect(step()).toBe(0);
    } finally {
      request.mockRestore();
      cancel.mockRestore();
    }
  });
});

describe("declaring blockers while a drag is held", () => {
  function adapter() {
    const next = buildGameState({
      active_player: 1, phase: "CombatDamage", players: buildPlayers([{ id: 0 }, { id: 1 }]), priority_player: 1,
    });
    const mock = buildEngineAdapterMock(next);
    act(() => { useGameStore.setState({ adapter: mock, gameMode: "local" }); });
    return mock;
  }

  it.each([
    { button: "Confirm Blockers (1)", staged: true },
    { button: "Tap Again: Block with None", staged: false },
  ].flatMap((row) => [
    { ...row, pick: "nothing", picked: null },
    { ...row, pick: "the dragged blocker", picked: BLOCKER },
    { ...row, pick: "another blocker", picked: 150 },
  ]))("ends a held drag on keyboard $button with $pick picked before, and the failed declaration can be sent again", async ({ button, staged, picked }) => {
    setupBoard({ rooms: { [BLOCKER]: [2, 1] } });
    const { submitAction } = adapter();
    let reject!: (error: Error) => void;
    submitAction.mockReturnValueOnce(new Promise<SubmitResult>((_, fail) => { reject = fail; }));
    const user = userEvent.setup();
    if (staged) toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
    renderBoard();
    act(() => { useUiStore.setState({ pendingBlocker: picked }); });
    const blocker = cardEl(BLOCKER);
    stubUnder((x) => (x >= 150 ? cardEl(ATTACKER_B) : null));
    const pairs = staged ? [[BLOCKER, ATTACKER_A]] : [];
    const draft = staged ? [ATTACKER_A] : [];
    const tabTo = async (name: string) => {
      const target = screen.getByRole("button", { name });
      for (let step = 0; step < 20 && document.activeElement !== target; step++) await user.tab();
      expect(document.activeElement).toBe(target);
    };
    const armBlockWithNone = async () => {
      if (staged) return;
      await tabTo("Block with None");
      await user.keyboard("{Enter}");
    };
    await armBlockWithNone();

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");
    await tabTo(button);
    // Only Escape ends a drag: tabbing leaves it held.
    expect(mainLine()).not.toBeNull();
    await user.keyboard("{Enter}");
    expect(submitAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: pairs } }, 0);
    // Red if dispatchBlockers does not mark the offer before it dispatches.
    expect(mainLine()).toBeNull();
    // The send's fence ends the drag and keeps the pick.
    expect(useUiStore.getState().pendingBlocker).toBe(picked);
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual(draft);

    // Red if a press made while the declaration is being sent is judged open.
    press(blocker);
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    act(() => { release(window, 40); });

    // Red if dispatchBlockers' finally does not clear the mark.
    await act(async () => { reject(new Error("Worker refused the declaration")); });
    expect(held(BLOCKER)).toEqual(draft);
    await armBlockWithNone();
    await tabTo(button);
    await user.keyboard("{Enter}");
    expect(submitAction).toHaveBeenCalledTimes(2);
    expect(submitAction).toHaveBeenLastCalledWith({ type: "DeclareBlockers", data: { assignments: pairs } }, 0);
    // The second send is accepted: the game moves on from the declaration.
    await waitFor(() => expect(useGameStore.getState().gameState?.phase).toBe("CombatDamage"));
  });

  it("a press made during a send never drags, even once the send has failed", async () => {
    setupBoard();
    const { submitAction } = adapter();
    let reject!: (error: Error) => void;
    submitAction.mockReturnValueOnce(new Promise<SubmitResult>((_, fail) => { reject = fail; }));
    renderBoard();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    fireEvent.click(screen.getByRole("button", { name: "Block with None" }), { detail: 0 });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Tap Again: Block with None" }), { detail: 0 }); });
    press(blocker);
    await act(async () => { reject(new Error("Worker refused the declaration")); });
    // Red if BlockDrag's press() stops asking boardOpen as the button goes down.
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { release(window, 40); });

    // A fresh press drags.
    press(blocker);
    act(() => { move(blocker, 40); });
    expect(mainLine()).not.toBeNull();
  });

  // Every order of an Undo, begun and refused, and the two taps of Block with None, while a Confirm is out. The mark is
  // set by a send and cleared only when that send ends.
  const UNDO = ["undo", "undo refused"];
  const NONE = ["Block with None", "Tap Again: Block with None"];
  const orders = (a: string[], b: string[]): string[][] => (!a.length ? [b] : !b.length ? [a] : [
    ...orders(a.slice(1), b).map((rest) => [a[0], ...rest]),
    ...orders(a, b.slice(1)).map((rest) => [b[0], ...rest]),
  ]);

  it.each(orders(UNDO, NONE).map((order) => ({ order, name: order.join(", ") })))(
    "keeps the declaration that is out through $name",
    async ({ order }) => {
      setupBoard();
      const { submitAction } = adapter();
      let refuse!: (error: Error) => void;
      submitAction.mockReturnValueOnce(new Promise<SubmitResult>((_, fail) => { refuse = fail; }));
      submitAction.mockReturnValue(new Promise<SubmitResult>(() => {}));
      toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
      renderBoard();
      const offer = useUiStore.getState().blockOffer;
      await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }), { detail: 0 }); });

      for (const step of order) {
        await act(async () => {
          if (step === "undo") useGameStore.setState({ pendingUndoId: 1 });
          else if (step === "undo refused") useGameStore.setState({ pendingUndoId: null });
          else {
            // The button is only there while the Undo hides the staged block.
            const button = screen.queryByRole("button", { name: step });
            if (button) fireEvent.click(button, { detail: 0 });
          }
        });
        expect(useUiStore.getState().blockSubmissionOffer).toBe(offer);
      }

      // A second send would have waited its turn and gone out now.
      await act(async () => {
        useGameStore.setState({ pendingUndoId: null });
        refuse(new Error("Worker refused the declaration"));
      });
      expect(submitAction).toHaveBeenCalledTimes(1);
      expect(useUiStore.getState().blockSubmissionOffer).toBeNull();
      await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }), { detail: 0 }); });
      expect(submitAction).toHaveBeenCalledTimes(2);
    },
  );

  it("does not hold a new offer for the declaration of the old one", async () => {
    setupBoard();
    const { submitAction } = adapter();
    submitAction.mockReturnValue(new Promise<SubmitResult>(() => {}));
    toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
    renderBoard();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }), { detail: 0 }); });
    act(() => { useGameStore.setState({ rewindCount: 1 }); });

    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    press(blocker);
    act(() => { move(blocker, 40); });
    expect(mainLine()).not.toBeNull();
  });

  it("keeps the new offer marked when the old one's send is answered", async () => {
    setupBoard();
    // The sends themselves are held: dispatch's own queue would not let the second be out while the first is answered.
    const refusals: Array<(reason: Error) => void> = [];
    const sent = vi.spyOn(dispatch, "dispatchAction")
      .mockImplementation(() => new Promise<never>((_resolve, reject) => { refusals.push(reject); }));
    try {
      toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
      renderBoard();
      const confirm = () => act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (1)" }), { detail: 0 });
      });
      await confirm();
      act(() => { useGameStore.setState({ rewindCount: 1 }); });
      act(() => { toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A); });
      await confirm();
      const second = useUiStore.getState().blockOffer;

      await act(async () => { refusals[0](new Error("Worker refused the declaration")); });

      expect(useUiStore.getState().blockSubmissionOffer).toBe(second);
      const blocker = cardEl(BLOCKER);
      stubUnder(() => cardEl(ATTACKER_B));
      press(blocker);
      act(() => { move(blocker, 40); });
      expect(mainLine()).toBeNull();
      act(() => { release(window, 40); });

      // The new offer's own send is answered in turn, and the drag is back.
      await act(async () => { refusals[1](new Error("Worker refused the declaration")); });
      expect(useUiStore.getState().blockSubmissionOffer).toBeNull();
      press(blocker);
      act(() => { move(blocker, 40); });
      expect(mainLine()).not.toBeNull();
    } finally {
      sent.mockRestore();
    }
  });

  it("refuses a second send of the same offer while the first is out", async () => {
    setupBoard({ rooms: { [BLOCKER]: [2, 1] } });
    const { submitAction } = adapter();
    submitAction.mockReturnValue(new Promise<SubmitResult>(() => {}));
    toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
    renderBoard();
    const confirm = screen.getByRole("button", { name: "Confirm Blockers (1)" });
    let refuse!: (error: Error) => void;
    submitAction.mockReturnValueOnce(new Promise<SubmitResult>((_, fail) => { refuse = fail; }));

    await act(async () => { fireEvent.click(confirm); });
    // Red if dispatchBlockers stops returning early for the offer it is sending: the second send would wait its
    // turn and go out once the first is over.
    act(() => { toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_B); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Confirm Blockers (2)" })); });
    await act(async () => { refuse(new Error("Worker refused the declaration")); });
    expect(submitAction).toHaveBeenCalledTimes(1);
  });
});

describe("presses and pointers that never drag", () => {
  it("a press that starts on an attached card does not start the host's drag", () => {
    const host = gameObjectFactory.creature(2, 2).onBattlefield().withId(BLOCKER).named("Host").ownedBy(0)
      .params({ attachments: [ATTACHMENT] }).build();
    const attachment = gameObjectFactory.artifact().onBattlefield().withId(ATTACHMENT).named("Bonesplitter").ownedBy(0)
      .params({ attached_to: { type: "Object", data: BLOCKER } }).build();
    setupBoard({
      prompt: blockerPrompt({
        valid_blocker_ids: [BLOCKER],
        valid_block_targets: { [BLOCKER]: [ATTACKER_A] },
        block_capacities: { [BLOCKER]: 1 },
        block_draft_rooms: { [BLOCKER]: [1] },
      }),
      rooms: { [BLOCKER]: [1] },
      objects: [host, attachment, gameObjectFactory.creature(2, 2).onBattlefield().withId(ATTACKER_A).ownedBy(1).build()],
    });
    renderCards([BLOCKER, ATTACKER_A]);
    const attached = cardEl(ATTACHMENT);
    stubUnder(() => cardEl(ATTACKER_A));

    press(attached);
    // Red if BlockDrag's press() stops checking that the press's closest
    // [data-permanent-card] is its own currentTarget.
    act(() => { move(attached, 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
    act(() => { release(window, 40); });
    expect(held(BLOCKER)).toEqual([]);
  });

  it.each(["touch", "pen"])("%s pointers never drag", (pointerType) => {
    setupBoard();
    renderBoard();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const pointer = { ...mouse, pointerId: 7, pointerType };

    press(blocker, pointer);
    // Red if BlockDrag's press() stops requiring pointerType === "mouse".
    move(blocker, 60, 10, pointer);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
    act(() => { release(window, 60, 10, pointer); });
    expect(held(BLOCKER)).toEqual([]);

    // A tap still picks the blocker.
    press(blocker, pointer);
    fireEvent.pointerUp(blocker, { ...pointer, clientX: 10, clientY: 10 });
    fireEvent.click(blocker, { detail: 1 });
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
  });

  it.each([{ name: "right", button: 2 }, { name: "middle", button: 1 }])("the $name button never drags", ({ button }) => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    expect(useUiStore.getState().blockOffer).not.toBeNull();

    press(blocker, { ...mouse, button });
    move(blocker, 40);
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("a creature that can't block is not a drag source", () => {
    setupBoard();
    renderCards();
    const attacker = cardEl(ATTACKER_A);
    stubUnder(() => cardEl(ATTACKER_B));
    expect(useUiStore.getState().blockOffer).not.toBeNull();

    press(attacker);
    move(attacker, 40);
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("does not start when the left button is already up at the threshold", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    // Red if useLongPress stops ending a press whose primary button is gone.
    fireEvent.pointerMove(blocker, { ...mouse, clientX: 40, clientY: 10, buttons: 2 });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it.each([
    { name: "another button's release", end: () => fireEvent.pointerUp(window, { ...mouse, button: 2, clientX: 200, clientY: 10 }) },
    { name: "the left button lifting under another", end: () => fireEvent.pointerMove(window, { ...mouse, clientX: 200, clientY: 10, buttons: 2 }) },
  ])("ends with nothing staged on $name", ({ end }) => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");
    // Red if useAimDrag stops checking the primary button, on the lift or on a move.
    act(() => { end(); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(held(BLOCKER)).toEqual([]);
  });

  it("a press made before the offer was live never drags", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const offer = useUiStore.getState().blockOffer;
    act(() => { useUiStore.setState({ blockOffer: null }); });

    press(blocker);
    act(() => { useUiStore.setState({ blockOffer: offer }); });
    // Red if a drag can start from a press BlockDrag did not judge.
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("debug mode takes the press, and ends a drag already held", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    expect(mainLine()).not.toBeNull();
    // Red if BlockDrag's live() stops watching debug mode.
    act(() => { useUiStore.setState({ debugInteractionMode: true }); });
    expect(mainLine()).toBeNull();
    press(blocker);
    // Red if a press taken in debug mode gets past BlockDrag's live().
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { useUiStore.setState({ debugInteractionMode: false }); });
  });

  it.each([
    { name: "Escape", close: () => fireEvent.keyDown(window, { key: "Escape" }), reopen: () => {} },
    { name: "a window blur", close: () => fireEvent.blur(window), reopen: () => {} },
    { name: "a hidden tab", close: () => fireEvent(document, new Event("visibilitychange")), reopen: () => {} },
    {
      name: "debug mode on and off",
      close: () => useUiStore.setState({ debugInteractionMode: true }),
      reopen: () => useUiStore.setState({ debugInteractionMode: false }),
    },
    {
      name: "layout edit on and off",
      close: () => useUiStore.setState({ flexEditMode: true }),
      reopen: () => useUiStore.setState({ flexEditMode: false }),
    },
    {
      name: "the help sheet opened and shut",
      close: () => useUiStore.getState().setHelpSheetOpen(true),
      reopen: () => fireEvent.keyDown(window, { key: "Escape" }),
    },
    {
      name: "a lost capture",
      close: () => window.dispatchEvent(new PointerEvent("lostpointercapture", { pointerId: 1, pointerType: "mouse" })),
      reopen: () => {},
    },
  ])("$name while the button is down ends the press's chance to drag", ({ close, reopen }) => {
    setupBoard();
    renderCards();
    render(<HelpSheet />);
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    // Red if the press stops watching for it until the threshold.
    act(() => { close(); });
    act(() => { reopen(); });
    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("a finger's lost capture under the mouse's pointer id leaves the press to become a drag", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    // Firefox can give the first finger the mouse's id: its lift is not the mouse's.
    fireEvent.lostPointerCapture(blocker, { pointerId: 1, pointerType: "touch" });
    act(() => { move(blocker, 40); });
    expect(mainLine()).not.toBeNull();
  });

  it("a drag does not ask the offer again on a move, and a changed offer still ends it", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    press(blocker);
    act(() => { move(blocker, 40); });
    const asked = vi.spyOn(choiceDraft, "isLiveBlockOffer");
    try {
      act(() => { move(blocker, 60); });
      expect(asked).not.toHaveBeenCalled();

      act(() => { useGameStore.setState({ rewindCount: 1 }); });
      expect(mainLine()).toBeNull();
    } finally {
      asked.mockRestore();
    }
  });

  it.each([
    { name: "what holds the blocker ends the drag", holds: true },
    { name: "something else leaves the drag", holds: false },
  ])("scrolling $name", ({ holds }) => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    press(blocker);
    act(() => { move(blocker, 40); });
    expect(mainLine()).not.toBeNull();

    act(() => { fireEvent.scroll(holds ? blocker.parentElement! : cardEl(ATTACKER_A)); });

    expect(mainLine() === null).toBe(holds);
    expect(useUiStore.getState().pendingBlocker).toBe(holds ? null : BLOCKER);
  });

  it("a left lift under a held right button ends the press, also when the left goes down again", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const chord = (buttons: number, clientX: number) =>
      fireEvent.pointerMove(blocker, { ...mouse, clientX, clientY: 10, buttons });

    press(blocker);
    // Right down, left up, left down again: moves only, none past the threshold.
    act(() => { chord(3, 12); chord(2, 12); chord(3, 12); });
    // Red if useLongPress stops ending the press when the primary button is gone.
    act(() => { chord(3, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("a finger's click with no pointer id passes while the mouse drag's click is still to come", () => {
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const touch = { ...mouse, pointerId: 2, pointerType: "touch" };

    press(blocker);
    move(blocker, 40);
    act(() => { press(blocker, touch); });
    act(() => { fireEvent.pointerUp(blocker, { ...touch, clientX: 10, clientY: 10 }); });
    // The mouse button is still down: the finger's tap is its own.
    act(() => { fireEvent.click(blocker, { detail: 1, clientX: 10, clientY: 10 }); });
    expect(clickHandler).toHaveBeenCalledTimes(1);
    act(() => { fireEvent.pointerUp(blocker, { ...mouse, clientX: 40, clientY: 10 }); });
    act(() => { fireEvent.click(blocker, { detail: 1, clientX: 40, clientY: 10 }); });
    expect(clickHandler).toHaveBeenCalledTimes(1);
  });

  it("a card in the battlefield drawer is not dragged", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    blocker.parentElement!.setAttribute("data-battlefield-drawer", "0");

    press(blocker, mouse);
    act(() => { move(blocker, 40, 10); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });

  it("a finger's move does not start the waiting mouse drag, and the mouse's own move does", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const zero = { ...mouse, pointerId: 0 };
    press(blocker, { ...zero, pointerType: "touch" });
    press(blocker, zero);

    act(() => { move(blocker, 40, 10, { ...zero, pointerType: "touch" }); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();

    act(() => { move(blocker, 40, 10, zero); });
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
  });

  it("a press waiting when an undo goes out never drags, also after the undo has settled", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    act(() => { useGameStore.setState({ pendingUndoId: 1 }); });
    act(() => { useGameStore.setState({ pendingUndoId: null }); });
    // Red if BlockDrag stops ending its waiting press when it unmounts.
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it.each(["cancelled", "held until it inspects"])("a finger's press %s leaves the mouse drag's click used up", (finger) => {
    vi.useFakeTimers();
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const touch = { ...mouse, pointerId: 2, pointerType: "touch" };

    press(blocker);
    move(blocker, 40);
    act(() => { press(blocker, touch); });
    if (finger === "cancelled") act(() => { fireEvent.pointerCancel(blocker, touch); });
    else {
      act(() => { vi.advanceTimersByTime(600); });
      act(() => { fireEvent.pointerUp(blocker, { ...touch, clientX: 10, clientY: 10 }); });
    }
    act(() => { fireEvent.pointerUp(blocker, { ...mouse, clientX: 40, clientY: 10 }); });
    // Red if the drag's click goes back to sharing the hold's bit.
    act(() => { fireEvent(blocker, new PointerEvent("click", { pointerId: 1, detail: 1, clientX: 40, clientY: 10, bubbles: true })); });
    // The hold's own click comes after: the mouse's click must not have spent its guard.
    if (finger !== "cancelled") {
      act(() => { fireEvent(blocker, new PointerEvent("click", { pointerId: 2, pointerType: "touch", detail: 1, clientX: 10, clientY: 10, bubbles: true })); });
    }
    expect(clickHandler).not.toHaveBeenCalled();
  });

  it("plain clicks still pick a blocker, stage a block, and remove it", () => {
    setupBoard({ rooms: { [BLOCKER]: [2, 1] } });
    renderBoard();
    const blocker = cardEl(BLOCKER);
    const attacker = cardEl(ATTACKER_A);

    fireEvent.click(blocker, { detail: 1 });
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);

    fireEvent.click(attacker, { detail: 1 });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);

    // Red if PermanentCard's click branch stops dispatching to combatClickHandler
    // or applyBlockClick/toggleBlock stops removing the held edge.
    fireEvent.click(attacker, { detail: 1 });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
  });
});

describe("what ends a held drag from outside", () => {
  function startDrag(ids?: number[]) {
    setupBoard();
    const view = renderCards(ids);
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()).not.toBeNull();
    return view;
  }

  function expectEndedWithNothingStaged() {
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
  }

  // Red if useAimDrag stops listening for the event.
  it.each([
    { name: "a window blur", interrupt: () => window.dispatchEvent(new Event("blur")) },
    {
      name: "a hidden tab",
      interrupt: () => {
        const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
        document.dispatchEvent(new Event("visibilitychange"));
        hidden.mockRestore();
      },
    },
    {
      name: "a cancelled pointer",
      interrupt: () => window.dispatchEvent(new PointerEvent("pointercancel", { pointerId: 1, pointerType: "mouse" })),
    },
  ])("$name", ({ interrupt }) => {
    startDrag();
    act(() => { interrupt(); });
    expectEndedWithNothingStaged();
  });

  // Red if useAimDrag's fresh() stops watching the pending undo.
  it("layout edit turned on", () => {
    startDrag();
    act(() => { useUiStore.setState({ flexEditMode: true }); });
    expectEndedWithNothingStaged();
    act(() => { useUiStore.setState({ flexEditMode: false }); });
  });

  it("a pending undo", () => {
    startDrag();
    act(() => { useGameStore.setState({ pendingUndoId: 1 }); });
    expectEndedWithNothingStaged();
  });

  // Red if BlockDrag's live() stops asking whether the offer is still the decision's.
  it("a new decision", () => {
    startDrag();
    act(() => {
      useGameStore.setState({ waitingFor: blockerPrompt({ valid_block_targets: { [BLOCKER]: [ATTACKER_B] } }) });
    });
    expectEndedWithNothingStaged();
  });

  // Red if a begun arrow goes back to comparing the prompt by reference.
  it("an equal re-issue of the prompt keeps the drag", () => {
    startDrag();
    act(() => { useGameStore.setState({ waitingFor: blockerPrompt() }); });
    expect(mainLine()).not.toBeNull();
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
  });

  // Red if useAimDrag no longer cancels its gesture on unmount.
  it("the blocker leaving the board", () => {
    const view = startDrag();
    act(() => {
      view.rerender(<>{[ATTACKER_A, ATTACKER_B].map((id) => <PermanentCard key={id} objectId={id} />)}</>);
    });
    expectEndedWithNothingStaged();
  });
});

describe("piles, exile ghosts and replayed presses", () => {
  // A collapsed pile with a picker: its click only opens the picker.
  it("a pile whose click opens its picker is not a drag source", () => {
    setupBoard();
    const openPicker = vi.fn();
    render(<PermanentCard objectId={BLOCKER} coveredIds={[BLOCKER, 102]} onPrimaryClickOverride={openPicker} />);
    const pile = cardEl(BLOCKER);
    stubUnder(() => null);

    press(pile);
    // Red if PermanentCard mounts BlockDrag under onPrimaryClickOverride.
    act(() => { move(pile, 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();

    // Its click still opens the picker.
    press(pile);
    release(pile, 10);
    fireEvent.click(pile, { detail: 1 });
    expect(openPicker).toHaveBeenCalledTimes(1);
  });

  it("a pile whose click opens its picker is not a drop target", () => {
    setupBoard();
    render(<>
      <PermanentCard objectId={BLOCKER} />
      <PermanentCard objectId={ATTACKER_A} coveredIds={[ATTACKER_A, 203]} onPrimaryClickOverride={() => {}} />
    </>);
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    expect(mainLine()).not.toBeNull();
    // Red if blockTargetAt stops refusing [data-click-opens].
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("a press on an exile ghost does not drag its host", () => {
    setupBoard({ objects: [...blockObjects(), gameObjectFactory.creature(2, 2).withId(500).named("Grizzly Bears").ownedBy(1).build()] });
    const gameState = useGameStore.getState().gameState;
    if (!gameState) throw new Error("no game state");
    useGameStore.setState({
      gameState: { ...gameState, derived: { ...gameState.derived, linked_exile_ids: { [String(BLOCKER)]: [500] } } },
    });
    renderCards();
    const ghost = cardEl(BLOCKER).querySelector("[data-exile-ghost]");
    if (!ghost) throw new Error("no exile ghost on the blocker");
    stubUnder(() => cardEl(ATTACKER_A));

    press(ghost);
    // The host captured the pointer, so the move is the host's own.
    // Red if BlockDrag's press() stops refusing a press inside [data-exile-ghost].
    act(() => { move(cardEl(BLOCKER), 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });

  it("a press replayed from a seat's still picture does not drag", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const replayed = new PointerEvent("pointerdown", { ...mouse, clientX: 10, clientY: 10, bubbles: true });
    markSeatReplay(replayed, replayed);

    // Red if BlockDrag's press() stops refusing a seat replay.
    act(() => { fireEvent(blocker, replayed); });
    act(() => { move(blocker, 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });

  // A counted face with no picker (a folded row, an unbounded pile): a click acts on its creature.
  it.each(["pile", "row-total"] as const)("a counted %s face drags and takes a drop, as its click does", (kind) => {
    setupBoard();
    render(<>
      <PermanentCard objectId={BLOCKER} countBadge={{ kind, value: 2 }} />
      <PermanentCard objectId={ATTACKER_A} countBadge={{ kind, value: 2 }} />
    </>);
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
  });

  it("a drop on an attacker's exile ghost is a drop on the attacker, as its click is", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    const ghost = document.createElement("div");
    ghost.setAttribute("data-exile-ghost", "");
    cardEl(ATTACKER_A).append(ghost);
    stubUnder(() => ghost);

    press(blocker);
    move(blocker, 40);
    // Red if blockTargetAt refuses exile ghosts again.
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
  });

  it("a drop on a card's own control stages nothing", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    const fan = document.createElement("button");
    fan.setAttribute(ATTACHMENT_CONTROL_ATTRIBUTE, "true");
    cardEl(ATTACKER_A).append(fan);
    stubUnder(() => fan);

    press(blocker);
    move(blocker, 40);
    expect(mainLine()).not.toBeNull();
    // Red if blockTargetAt stops refusing a card's controls.
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });
});
