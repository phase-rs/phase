import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, GameState, SubmitResult, WaitingFor } from "../../../adapter/types.ts";
import { toggleBlock, type BlockRooms } from "../../../game/choiceDraft.ts";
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
  return document.querySelector<SVGLineElement>("body > svg line[stroke-width='3.5']");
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
    expect(freeLine?.getAttribute("stroke-dasharray")).toBe("6 5");
    // From the card's center, not from the press at (10, 10).
    expect(freeLine?.getAttribute("x1")).toBe("250");
    expect(freeLine?.getAttribute("y1")).toBe("370");
    const edge = edgeLine();
    expect(edge?.getAttribute("stroke-width")).toBe("7");
    expect(edge?.getAttribute("opacity")).toBe("0.72");
    expect(edge?.getAttribute("stroke-dasharray")).toBeNull();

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

    // Red if sameAsShown's `value === shown` comparison is removed: the release
    // would drop on ATTACKER_B, which the line never showed.
    stubUnder(() => cardEl(ATTACKER_B));
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
    expect(useUiStore.getState().pendingBlocker).toBeNull();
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
    // onDrag starts a drag.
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
    // calls onDrag after inspection already fired.
    act(() => { move(blocker, 200); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
  });
});

describe("the drag swallows only its own click", () => {
  it("swallows the click after lostpointercapture, then an ordinary click reaches the card", () => {
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);
    act(() => {
      window.dispatchEvent(new PointerEvent("lostpointercapture", { pointerId: 1 }));
    });
    expect(useUiStore.getState().pendingBlocker).toBeNull();

    // The browser's click after pointerup lands on the source card.
    // Red if BlockDrag stops swallowing it.
    fireEvent.click(blocker, { detail: 1 });
    expect(clickHandler).not.toHaveBeenCalled();

    // The same mouse's next press ends the watch: an ordinary click works.
    press(blocker);
    fireEvent.pointerUp(blocker, { ...mouse, clientX: 10, clientY: 10 });
    fireEvent.click(blocker, { detail: 1 });
    expect(clickHandler).toHaveBeenCalledExactlyOnceWith(BLOCKER);
  });

  it("another pointer's tap and the keyboard pass while the drag's own click is still to come", () => {
    setupBoard();
    const clickHandler = vi.fn();
    useUiStore.setState({ combatClickHandler: clickHandler });
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const click = (pointerId: number, detail: number) =>
      fireEvent(blocker, new PointerEvent("click", { pointerId, detail, bubbles: true }));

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
    // Red if the swallow is a card-wide bit: the finger's press would have cleared it.
    act(() => { click(1, 1); });
    expect(clickHandler).toHaveBeenCalledTimes(2);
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
  ])("ends a held drag on keyboard $button, and the failed declaration can be sent again", async ({ button, staged }) => {
    setupBoard({ rooms: { [BLOCKER]: [2, 1] } });
    const { submitAction } = adapter();
    let reject!: (error: Error) => void;
    submitAction.mockReturnValueOnce(new Promise<SubmitResult>((_, fail) => { reject = fail; }));
    const user = userEvent.setup();
    if (staged) toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
    renderBoard();
    const blocker = cardEl(BLOCKER);
    stubUnder((x) => (x >= 150 ? cardEl(ATTACKER_B) : null));
    const pairs = staged ? [[BLOCKER, ATTACKER_A]] : [];
    const draft = staged ? [ATTACKER_A] : [];
    if (!staged) fireEvent.click(screen.getByRole("button", { name: "Block with None" }), { detail: 0 });

    press(blocker);
    move(blocker, 40);
    act(() => { move(window, 200); });
    expect(mainLine()?.getAttribute("stroke")).toBe("#38bdf8");
    screen.getByRole("button", { name: button }).focus();
    await user.keyboard("{Enter}");
    expect(submitAction).toHaveBeenCalledExactlyOnceWith({ type: "DeclareBlockers", data: { assignments: pairs } }, 0);
    // Red if dispatchBlockers does not mark the offer before it dispatches.
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual(draft);

    // Red if a press is armed while the declaration is being sent.
    press(blocker);
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    act(() => { release(window, 40); });

    // Red if dispatchBlockers' finally does not clear the mark.
    await act(async () => { reject(new Error("Worker refused the declaration")); });
    expect(held(BLOCKER)).toEqual(draft);
    if (!staged) fireEvent.click(screen.getByRole("button", { name: "Block with None" }), { detail: 0 });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: button }), { detail: 0 }); });
    expect(submitAction).toHaveBeenCalledTimes(2);
    expect(submitAction).toHaveBeenLastCalledWith({ type: "DeclareBlockers", data: { assignments: pairs } }, 0);
  });

  it("refuses a second send of the same offer while the first is out", async () => {
    setupBoard({ rooms: { [BLOCKER]: [2, 1] } });
    const { submitAction } = adapter();
    submitAction.mockReturnValue(new Promise<SubmitResult>(() => {}));
    toggleBlock(useUiStore.getState().blockOffer, BLOCKER, ATTACKER_A);
    renderBoard();
    const confirm = screen.getByRole("button", { name: "Confirm Blockers (1)" });

    await act(async () => { fireEvent.click(confirm); });
    // Red if dispatchBlockers stops returning early for the offer it is sending.
    await act(async () => { fireEvent.click(confirm); });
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
    // Red if BlockDrag.begin stops checking that the press's closest
    // [data-permanent-card] is its own currentTarget.
    act(() => { move(attached, 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
    act(() => { release(window, 40); });
    expect(held(BLOCKER)).toEqual([]);
  });

  it.each(["touch", "pen"])("%s pointers never drag", (pointerType) => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));
    const pointer = { ...mouse, pointerId: 7, pointerType };

    press(blocker, pointer);
    // Red if useLongPress stops gating onDrag on pointerType === "mouse".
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

  it("does not start when the left button is already up at the threshold", () => {
    setupBoard();
    renderCards();
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    // Red if BlockDrag.begin stops requiring the primary button.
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
    // Red if useAimDrag stops checking the primary button, on the lift or on a move.
    act(() => { end(); });
    expect(mainLine()).toBeNull();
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
    // Red if BlockDrag.begin accepts a press it did not arm.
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
    // Red if BlockDrag.arm stops refusing in debug mode.
    act(() => { move(blocker, 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    act(() => { useUiStore.setState({ debugInteractionMode: false }); });
  });

  it("plain clicks still pick a blocker, stage a block, and remove it", () => {
    setupBoard({ rooms: { [BLOCKER]: [2, 1] } });
    renderBoard();
    const blocker = cardEl(BLOCKER);
    const attacker = cardEl(ATTACKER_A);

    fireEvent.click(blocker);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);

    fireEvent.click(attacker);
    expect(held(BLOCKER)).toEqual([ATTACKER_A]);
    expect(useUiStore.getState().pendingBlocker).toBe(BLOCKER);

    // Red if PermanentCard's click branch stops dispatching to combatClickHandler
    // or applyBlockClick/toggleBlock stops removing the held edge.
    fireEvent.click(attacker);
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

  // Red if useAimDrag's fresh() stops watching the pending undo.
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
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });
});

describe("piles, exile ghosts and replayed presses", () => {
  it("a pile is not a drag source", () => {
    setupBoard();
    render(<PermanentCard objectId={BLOCKER} coveredIds={[BLOCKER, 102]} />);
    const pile = cardEl(BLOCKER);
    stubUnder(() => null);

    press(pile);
    // Red if PermanentCard mounts BlockDrag for a card that covers others.
    act(() => { move(pile, 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });

  it("a pile is not a drop target", () => {
    setupBoard();
    render(<>
      <PermanentCard objectId={BLOCKER} />
      <PermanentCard objectId={ATTACKER_A} coveredIds={[ATTACKER_A, 203]} />
    </>);
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    // Red if blockTargetAt stops refusing [data-grouped-ids].
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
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
    // Red if BlockDrag.arm stops refusing a press inside [data-exile-ghost].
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

    // Red if BlockDrag.arm stops refusing a seat replay.
    act(() => { fireEvent(blocker, replayed); });
    act(() => { move(blocker, 40); });
    expect(useUiStore.getState().pendingBlocker).toBeNull();
    expect(mainLine()).toBeNull();
  });

  it.each(["pile", "row-total"] as const)("a counted %s face is neither a source nor a target", (kind) => {
    setupBoard();
    render(<>
      <PermanentCard objectId={BLOCKER} />
      <PermanentCard objectId={ATTACKER_A} countBadge={{ kind, value: 2 }} />
    </>);
    const blocker = cardEl(BLOCKER);
    stubUnder(() => cardEl(ATTACKER_A));

    press(blocker);
    move(blocker, 40);
    // Red if blockTargetAt stops refusing [data-packed].
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);

    cleanup();
    render(<PermanentCard objectId={BLOCKER} countBadge={{ kind, value: 2 }} />);
    press(cardEl(BLOCKER));
    // Red if PermanentCard mounts BlockDrag on a packed face.
    act(() => { move(cardEl(BLOCKER), 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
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
    // Red if blockTargetAt stops refusing a card's controls.
    act(() => { release(window, 200); });
    expect(held(BLOCKER)).toEqual([]);
  });

  it("a card whose click is someone else's does not drag", () => {
    setupBoard();
    render(<PermanentCard objectId={BLOCKER} onPrimaryClickOverride={() => {}} />);
    stubUnder(() => null);

    press(cardEl(BLOCKER));
    // Red if PermanentCard mounts BlockDrag under onPrimaryClickOverride.
    act(() => { move(cardEl(BLOCKER), 40); });
    expect(mainLine()).toBeNull();
    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });
});
