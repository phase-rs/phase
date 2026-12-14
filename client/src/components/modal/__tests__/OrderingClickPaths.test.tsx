import { act, cleanup, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import type * as FramerMotion from "framer-motion";
import type { ComponentProps } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { InteractionId } from "../../../adapter/generated/interaction";
import type { ObjectId, ViewerInteraction, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory, waitingForFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CostReductionOrderModal } from "../CostReductionOrderModal";
import { TriggerOrderModal } from "../TriggerOrderModal";
import { CardChoiceModal } from "../CardChoiceModal.tsx";
import { useReorderList } from "../reorder/useReorderList";

const dispatchMock = vi.fn();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

// Keep Framer's context, native pointer listeners, drag controls and items real.
// Capture onReorder only to retain the permutation-contract comparison below;
// that comparison does not simulate browser drag geometry.
let latestOnReorder: ((next: ObjectId[]) => void) | null = null;
const dragStartMock = vi.fn();
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof FramerMotion>();
  type GroupProps = Omit<ComponentProps<typeof actual.Reorder.Group>, "values" | "onReorder"> & {
    values: ObjectId[];
    onReorder: (next: ObjectId[]) => void;
  };
  const Group = (props: GroupProps) => {
    latestOnReorder = props.onReorder;
    return <actual.Reorder.Group {...props} />;
  };
  const Item = (props: ComponentProps<typeof actual.Reorder.Item>) => (
    <actual.Reorder.Item
      {...props}
      onDragStart={(...args) => {
        dragStartMock(...args);
        props.onDragStart?.(...args);
      }}
    />
  );
  return { ...actual, Reorder: { Group, Item } };
});

// Display fixtures with real printed text; no engine resolution is simulated.
const cards = [
  gameObjectFactory.instant().inLibrary().withId(10).named("Lightning Bolt").withCost(["Red"])
    .params({ abilities: [{ description: "Lightning Bolt deals 3 damage to any target." }] }).build(),
  gameObjectFactory.instant().inLibrary().withId(11).named("Counterspell").withCost(["Blue", "Blue"])
    .params({ abilities: [{ description: "Counter target spell." }] }).build(),
  gameObjectFactory.instant().inLibrary().withId(12).named("Giant Growth").withCost(["Green"])
    .params({ abilities: [{ description: "Target creature gets +3/+3 until end of turn." }] }).build(),
];
const lands = [
  gameObjectFactory.land().inLibrary().withId(10).named("Island")
    .params({ abilities: [{ description: "({T}: Add {U}.)" }] }).build(),
  gameObjectFactory.land().inLibrary().withId(11).named("Mountain")
    .params({ abilities: [{ description: "({T}: Add {R}.)" }] }).build(),
];
// Susan Foreman: "If you would planeswalk, instead look at the top two
// cards of your planar deck, put one on the bottom of your planar deck and
// the other on top, then planeswalk."
const planes = [
  {
    name: "The Eon Fog", subtype: "Equilor",
    text: "Players skip their untap steps.\nWhenever chaos ensues, untap all permanents you control.",
  },
  {
    name: "Sanctum of Serra", subtype: "Serra's Realm",
    text: "When you planeswalk away from Sanctum of Serra, destroy all nonland permanents.\nWhenever chaos ensues, you may have your life total become 20.",
  },
].map(({ name, subtype, text }, index) =>
  gameObjectFactory.inCommandZone().ownedBy(0).withId(30 + index).named(name)
    .params({
      card_types: { core_types: ["Plane"], subtypes: [subtype] },
      abilities: [{ description: text }],
    }).build(),
);
const ids = cards.map((card) => card.id);
const scry: WaitingFor = { type: "ScryChoice", data: { player: 0, cards: ids } };
const surveil: WaitingFor = { type: "SurveilChoice", data: { player: 0, cards: ids } };
const ripple: WaitingFor = {
  type: "RippleBottomOrder",
  data: { player: 0, source_id: 99, cards: ids },
};
const orderingPrompts = [
  { name: "Scry", prompt: scry },
  { name: "Surveil", prompt: surveil },
  { name: "Planar", prompt: {
    type: "ArrangePlanarDeckTopChoice",
    data: { player: 0, cards: ids, keep_on_top: 3 },
  } satisfies WaitingFor },
  { name: "Ripple", prompt: ripple },
  { name: "RevealUntil", prompt: {
    type: "RevealUntilBottomOrder",
    data: { player: 0, source_id: 99, cards: ids },
  } satisfies WaitingFor },
  { name: "DigBottomOrder", prompt: {
    type: "DigBottomOrder",
    data: { player: 0, source_id: 99, cards: ids },
  } satisfies WaitingFor },
  { name: "DigRestSplit", prompt: {
    type: "DigRestSplitChoice",
    data: {
      player: 0, library_owner: 0, source_id: 99, cards: ids,
      top_count: 1, bottom_count: 2, scope: "partition_and_order",
    },
  } satisfies WaitingFor },
];

async function pointerPress(target: HTMLElement, pointerType: string, axis: "x" | "y" = "x") {
  function sendPointer(recipient: HTMLElement | Window, type: string, clientX: number) {
    const event = new PointerEvent(type, {
      bubbles: true,
      cancelable: true,
      pointerId: 1,
      pointerType,
      button: 0,
      buttons: type === "pointerup" ? 0 : 1,
      isPrimary: true,
      clientX: axis === "x" ? clientX : 20,
      clientY: axis === "y" ? clientX : 20,
    });
    // Happy DOM 21 leaves page coordinates at zero, even with client coordinates.
    // Framer reads the native event's pageX/pageY; supply browser-equivalent values.
    Object.defineProperties(event, {
      pageX: { value: event.clientX + window.scrollX },
      pageY: { value: event.clientY + window.scrollY },
    });
    fireEvent(recipient, event);
  }
  sendPointer(target, "pointerdown", 20);
  sendPointer(window, "pointermove", 40);
  // PanSession processes movement on Framer's animation frame.
  await act(async () => {
    await new Promise<void>((resolve) => requestAnimationFrame(() => {
      requestAnimationFrame(() => resolve());
    }));
  });
  sendPointer(window, "pointerup", 40);
}

function mount(waitingFor: WaitingFor, displayCards = cards, viewerInteraction: ViewerInteraction | null = null) {
  const state = gameStateFactory
    .withPlayers(playerFactory.withId(0).withLibrary(
      ...displayCards.filter((card) => card.zone === "Library").map((card) => card.id),
    ).build(), 1)
    .withObjects(...displayCards)
    .waitingFor(waitingFor)
    .build();
  setGameStoreForTest({ gameMode: "online", gameState: state, viewerInteraction });
  return render(<CardChoiceModal />);
}

function digProjection(minimum: number, maximum: number, engineValidated = false): ViewerInteraction {
  return {
    waitingForKind: { code: "select", terminal: false, simultaneous: null },
    authorizedSubmitters: [0],
    canSubmit: true,
    autoPassRecommended: false,
    opportunities: [{
      interactionId: "dig-selection" as InteractionId,
      response: {
        type: "schema",
        data: {
          spec: {
            type: "select",
            data: {
              constraint: {
                type: engineValidated ? "engineValidatedCount" : "count",
                data: { min: minimum, max: maximum },
              },
              confirm: "explicit",
            },
          },
          candidates: [],
        },
      },
      surfaces: [],
      progress: { selected: 0, minimum, maximum, aggregate: null, confirmable: minimum === 0 },
    }],
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
  };
}

function confirm(expected: ObjectId[]) {
  fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
  expect(dispatchMock).toHaveBeenCalledTimes(1);
  expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: expected } });
}

let gameBefore = useGameStore.getState();
let multiplayerBefore = useMultiplayerStore.getState();
let preferencesBefore = usePreferencesStore.getState();
let uiBefore = useUiStore.getState();

beforeEach(() => {
  gameBefore = useGameStore.getState();
  multiplayerBefore = useMultiplayerStore.getState();
  preferencesBefore = usePreferencesStore.getState();
  uiBefore = useUiStore.getState();
  dispatchMock.mockClear();
  dragStartMock.mockClear();
  latestOnReorder = null;
  act(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  });
});

afterEach(() => {
  cleanup();
  act(() => {
    useGameStore.setState(gameBefore, true);
    useMultiplayerStore.setState(multiplayerBefore, true);
    usePreferencesStore.setState(preferencesBefore, true);
    useUiStore.setState(uiBefore, true);
  });
});

describe("library ordering click paths", () => {
  it.each(orderingPrompts)("$name distinguishes duplicate names by current strip position after moves", ({ prompt }) => {
    const duplicates = ids.map((id) =>
      gameObjectFactory.land().inLibrary().withId(id).named("Island")
        .params({ abilities: [{ description: "({T}: Add {U}.)" }] }).build(),
    );
    mount(prompt, duplicates);
    for (const position of [1, 2, 3]) {
      expect(screen.getByRole("button", { name: `Move Island at position ${position} earlier` })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: `Move Island at position ${position} later` })).toBeInTheDocument();
    }
    const firstLater = screen.getByRole("button", { name: "Move Island at position 1 later" });
    fireEvent.click(firstLater);
    expect(firstLater).toHaveAccessibleName("Move Island at position 2 later");
    const lastEarlier = screen.getByRole("button", { name: "Move Island at position 3 earlier" });
    fireEvent.click(lastEarlier);
    expect(lastEarlier).toHaveAccessibleName("Move Island at position 2 earlier");
    expect(firstLater).toHaveAccessibleName("Move Island at position 3 later");
    confirm([11, 12, 10]);
  });

  it.each(orderingPrompts)("$name clicks submit the same explicit permutation as the drag callback", ({ prompt }) => {
    const view = mount(prompt);
    fireEvent.click(screen.getByRole("button", { name: "Move Giant Growth at position 3 earlier" }));
    fireEvent.click(screen.getByRole("button", { name: "Move Lightning Bolt at position 1 later" }));
    expect(dispatchMock).not.toHaveBeenCalled();
    confirm([12, 10, 11]);

    view.unmount();
    dispatchMock.mockClear();
    latestOnReorder = null;
    mount(prompt);
    act(() => {
      if (!latestOnReorder) throw new Error("Missing Reorder.Group drag handler");
      latestOnReorder([12, 10, 11]);
    });
    confirm([12, 10, 11]);
  });

  it.each([
    { name: "Scry", prompt: scry },
    { name: "Surveil", prompt: surveil },
  ])("$name keeps the rest selection attached to the card through reordering", ({ prompt }) => {
    mount(prompt);
    fireEvent.click(screen.getByRole("button", { name: "Move Giant Growth at position 3 earlier" }));
    // Moving Lightning Bolt to rest leaves only the submitted kept prefix movable.
    fireEvent.click(screen.getAllByRole("button", { name: prompt.type === "ScryChoice" ? "Top" : "Keep" })[0]);
    fireEvent.click(screen.getByRole("button", { name: "Move Counterspell at position 2 earlier" }));
    confirm([11, 12]);
  });

  it.each([{ name: "Scry" }, { name: "Surveil" }, { name: "Planar" }])(
    "$name two-card rest choices offer no order that Confirm discards",
    ({ name }) => {
      const landIds = lands.map((card) => card.id);
      const prompt: WaitingFor = name === "Planar"
        ? { type: "ArrangePlanarDeckTopChoice", data: { player: 0, cards: landIds, keep_on_top: 0 } }
        : { type: name === "Scry" ? "ScryChoice" : "SurveilChoice", data: { player: 0, cards: landIds } };
      mount(prompt, lands);
      const moveLater = screen.getByRole("button", { name: "Move Island at position 1 later" });
      if (name === "Planar") expect(moveLater).toBeDisabled();
      else expect(moveLater).toBeEnabled();
      fireEvent.click(moveLater);
      if (name !== "Planar") {
        confirm([11, 10]);
        dispatchMock.mockClear();
      }
      const keepLabel = name === "Surveil" ? "Keep" : "Top";
      for (const toggle of screen.getAllByRole("button", { name: keepLabel })) {
        fireEvent.click(toggle);
      }

      const assertFixedRest = () => {
        for (const [card, position] of [["Island", 1], ["Mountain", 2]] as const) {
          for (const direction of ["earlier", "later"]) {
            const button = screen.getByRole("button", {
              name: `Move ${card} at position ${position} ${direction}`,
            });
            expect(button).toBeDisabled();
            fireEvent.click(button);
          }
        }
      };
      assertFixedRest();
      const restToggle = screen.getAllByRole("button", { name: name === "Surveil" ? "Graveyard" : "Bottom" })[1];
      fireEvent.keyDown(restToggle, { key: "ArrowLeft" });
      act(() => {
        if (!latestOnReorder) throw new Error("Missing Reorder.Group drag handler");
        latestOnReorder([11, 10]);
      });
      assertFixedRest();
      confirm([]);
    },
  );

  it("Scry fences a single kept card and re-enables only submitted top ordering", () => {
    mount({ type: "ScryChoice", data: { player: 0, cards: [10, 11] } }, lands);
    fireEvent.click(screen.getAllByRole("button", { name: "Top" })[0]);
    expect(screen.getByRole("button", { name: "Move Mountain at position 1 later" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Move Island at position 2 earlier" })).toBeDisabled();
    fireEvent.keyDown(screen.getByRole("button", { name: "Top" }), { key: "ArrowRight" });
    act(() => {
      if (!latestOnReorder) throw new Error("Missing Reorder.Group drag handler");
      latestOnReorder([10, 11]);
    });
    confirm([11]);
    dispatchMock.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Bottom" }));
    fireEvent.click(screen.getByRole("button", { name: "Move Island at position 2 earlier" }));
    confirm([10, 11]);
  });

  it.each(planes)("Susan Foreman offers selection, not swaps, when keeping $name", async (kept) => {
    const planeIds = planes.map((card) => card.id);
    mount({
      type: "ArrangePlanarDeckTopChoice",
      data: { player: 0, cards: planeIds, keep_on_top: 1 },
    }, planes);
    expect(screen.getByRole("heading", { name: "Scry" })).toBeInTheDocument();
    const assertNoSwaps = () => {
      for (const plane of planes) {
        const row = screen.getByRole("group", { name: plane.name });
        for (const button of within(row).getAllByRole("button", { name: /^Move / })) {
          expect(button).toBeDisabled();
          fireEvent.click(button);
        }
        fireEvent.keyDown(row, { key: "ArrowLeft" });
        fireEvent.keyDown(row, { key: "ArrowRight" });
      }
    };
    // Both are initially marked Top; exact-count validation cannot accept that
    // pair, so its apparent two-card ordering must not be offered.
    expect(screen.getAllByRole("button", { name: "Top" })).toHaveLength(2);
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).not.toHaveBeenCalled();
    assertNoSwaps();
    for (const plane of planes) {
      await pointerPress(screen.getByRole("group", { name: plane.name }), "mouse");
    }
    expect(dragStartMock).not.toHaveBeenCalled();
    act(() => {
      if (!latestOnReorder) throw new Error("Missing Reorder.Group drag handler");
      latestOnReorder([...planeIds].reverse());
    });
    // A rejected permutation must not change the strip, even before a card
    // has been sent to the bottom.
    for (const [index, plane] of planes.entries()) {
      expect(screen.getByRole("button", {
        name: `Move ${plane.name} at position ${index + 1} later`,
      })).toBeDisabled();
    }
    const other = planes.find((plane) => plane.id !== kept.id)!;
    fireEvent.click(within(screen.getByRole("group", { name: other.name }))
      .getByRole("button", { name: "Top" }));
    expect(within(screen.getByRole("group", { name: kept.name }))
      .getByRole("button", { name: "Top" })).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: other.name }))
      .getByRole("button", { name: "Bottom" })).toBeInTheDocument();
    assertNoSwaps();
    confirm([kept.id]);
  });

  it("Planar enforces its exact keep count after clicks and selection changes", () => {
    mount({ type: "ArrangePlanarDeckTopChoice", data: { player: 0, cards: ids, keep_on_top: 2 } });
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getAllByRole("button", { name: "Top" })[0]);
    fireEvent.click(screen.getByRole("button", { name: "Move Giant Growth at position 2 earlier" }));
    confirm([12, 11]);
  });

  it("Scry arrow keys reorder from an existing focused toggle without toggling its destination", () => {
    mount(scry);
    const toggle = screen.getAllByRole("button", { name: "Top" })[1];
    toggle.focus();
    fireEvent.keyDown(toggle, { key: "ArrowLeft" });
    expect(toggle).toHaveFocus();
    confirm([11, 10, 12]);
  });

  it.each([
    { name: "Scry", prompt: scry, keep: "Top", rest: "Bottom" },
    { name: "Surveil", prompt: surveil, keep: "Keep", rest: "Graveyard" },
    { name: "Planar", prompt: {
      type: "ArrangePlanarDeckTopChoice",
      data: { player: 0, cards: ids, keep_on_top: 2 },
    } satisfies WaitingFor, keep: "Top", rest: "Bottom" },
  ])("$name restores the focused rest toggle after canonicalizing its row", ({ prompt, keep, rest }) => {
    mount(prompt);
    const row = screen.getByRole("group", { name: "Lightning Bolt" });
    const toggle = within(row).getByRole("button", { name: keep });
    const strip = row.parentElement!;
    const appendChild = strip.appendChild.bind(strip);
    // Happy DOM preserves focus when appending an existing node. Model native
    // relocation blur here; the Playwright spec exercises the browser itself.
    const relocation = vi.spyOn(strip, "appendChild").mockImplementation(<T extends Node,>(node: T): T => {
      const focused = document.activeElement;
      if (focused instanceof HTMLElement && node.contains(focused)) focused.blur();
      return appendChild(node);
    });
    try {
      toggle.focus();
      // The click a keyboard activation generates; Happy DOM has no native
      // Space-to-click default action.
      fireEvent.click(document.activeElement!);
      expect(toggle).toHaveAccessibleName(rest);
      expect(strip.lastElementChild).toBe(row);
      expect(toggle).toHaveFocus();
      expect(within(row).getByRole("button", {
        name: "Move Lightning Bolt at position 3 earlier",
      })).toBeDisabled();
      confirm([11, 12]);
    } finally {
      relocation.mockRestore();
    }
  });

  it.each(orderingPrompts.flatMap(({ name, prompt }) => [
    { name, prompt, endpoint: "first", control: "earlier", key: "ArrowLeft", reverse: "ArrowRight", position: 1 },
    { name, prompt, endpoint: "last", control: "later", key: "ArrowRight", reverse: "ArrowLeft", position: 3 },
  ]))("$name retains focus on the moved card at the $endpoint endpoint and immediately reverses",
    ({ prompt, control, key, reverse, position }) => {
      mount(prompt);
      const button = screen.getByRole("button", { name: `Move Counterspell at position 2 ${control}` });
      const row = screen.getByRole("group", { name: "Counterspell" });
      button.focus();
      fireEvent.keyDown(button, { key });
      expect(button).toBeDisabled();
      expect(row).toHaveFocus();
      expect(button).toHaveAccessibleName(`Move Counterspell at position ${position} ${control}`);
      expect(dispatchMock).not.toHaveBeenCalled();

      // No Tab and no explicit refocus: the next key goes to the active element.
      fireEvent.keyDown(document.activeElement!, { key: reverse });
      expect(row).toHaveFocus();
      confirm([10, 11, 12]);
    },
  );

  it.each(orderingPrompts)("$name focused move-button clicks retain a reversible keyboard target", ({ prompt }) => {
    mount(prompt);
    const button = screen.getByRole("button", { name: "Move Counterspell at position 2 earlier" });
    button.focus();
    fireEvent.click(button);
    expect(screen.getByRole("group", { name: "Counterspell" })).toHaveFocus();
    fireEvent.keyDown(document.activeElement!, { key: "ArrowRight" });
    confirm([10, 11, 12]);
  });

  it.each(orderingPrompts)("$name body clicks cannot steal focus from another card's move", ({ prompt }) => {
    mount(prompt);
    const bodyClickedRow = screen.getByRole("group", { name: "Giant Growth" });
    bodyClickedRow.focus();
    fireEvent.click(bodyClickedRow);

    const button = screen.getByRole("button", { name: "Move Counterspell at position 2 earlier" });
    button.focus();
    fireEvent.click(button);
    expect(screen.getByRole("group", { name: "Counterspell" })).toHaveFocus();
    confirm([11, 10, 12]);
  });

  it.each(orderingPrompts)("$name disables endpoint buttons and ignores keyboard moves past either endpoint", ({ prompt }) => {
    mount(prompt);
    expect(screen.getByRole("button", { name: "Move Lightning Bolt at position 1 earlier" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Move Giant Growth at position 3 later" })).toBeDisabled();
    const first = screen.getByRole("button", { name: "Move Lightning Bolt at position 1 later" });
    const last = screen.getByRole("button", { name: "Move Giant Growth at position 3 earlier" });
    first.focus();
    fireEvent.keyDown(first, { key: "ArrowLeft" });
    last.focus();
    fireEvent.keyDown(last, { key: "ArrowRight" });
    confirm([10, 11, 12]);
  });

  it.each(orderingPrompts)("$name offers ordering controls only to the authorized seat", ({ prompt }) => {
    act(() => useMultiplayerStore.setState({ activePlayerId: 1 }));
    mount(prompt);
    expect(screen.queryByRole("button", { name: /Move .+ earlier/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Move .+ later/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Confirm" })).not.toBeInTheDocument();
    expect(dispatchMock).not.toHaveBeenCalled();

    // Same mounted prompt, now viewed by its authorized player.
    act(() => useMultiplayerStore.setState({ activePlayerId: 0 }));
    expect(screen.getByRole("button", { name: "Move Lightning Bolt at position 1 later" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Move Giant Growth at position 3 earlier" }));
    confirm([10, 12, 11]);
  });

  it.each(["mouse", "touch"])("%s button presses do not start a real Framer drag, but card presses do", async (pointerType) => {
    mount(scry);
    const earlier = screen.getByRole("button", { name: "Move Giant Growth at position 3 earlier" });
    await pointerPress(earlier, pointerType);
    expect(dragStartMock).not.toHaveBeenCalled();
    fireEvent.click(earlier);

    const toggle = screen.getAllByRole("button", { name: "Top" })[0];
    await pointerPress(toggle, pointerType);
    expect(dragStartMock).not.toHaveBeenCalled();
    fireEvent.click(toggle);
    confirm([12, 11]);

    // Positive reach guard: the real Reorder.Item drag recognizer must fire.
    const row = earlier.parentElement!.parentElement!;
    await pointerPress(row, pointerType);
    expect(dragStartMock).toHaveBeenCalledTimes(1);
    expect(dragStartMock).toHaveBeenCalledWith(
      expect.objectContaining({ type: "pointermove", pointerType, isPrimary: true }),
      expect.objectContaining({ offset: { x: 20, y: 0 } }),
    );
  });

  it.each([
    [-1, 0], [3, 0], [0, -1], [0, 3],
    [0.5, 1], [1, 0.5], [NaN, 0], [0, NaN],
    [Infinity, 0], [0, Infinity],
  ])("ignores invalid reorder indices (%s, %s) without corrupting the permutation", (from, to) => {
    const { result } = renderHook(() => useReorderList(ids));
    expect(result.current.canMove(from, to)).toBe(false);
    act(() => result.current.move(from, to));
    expect(result.current.order).toEqual(ids);
    act(() => result.current.move(2, 0));
    expect(result.current.order).toEqual([12, 10, 11]);
  });
});

const fullDigData = {
  player: 0,
  cards: ids,
  selectable_cards: ids,
  keep_count: ids.length,
  kept_destination: "Library",
  rest_destination: "Library",
} as const;

const orderedPicks = [
  {
    label: "search top",
    prompt: waitingForFactory.searchChoice({
      cards: ids, count: 2, ordering_hint: "OrderedToLibraryTop",
    }).build(),
    confirmName: /confirm/i,
    endText: "Position 1 ends up on top of the library.",
  },
  ...(["Top", "Bottom"] as const).map((position) => ({
    label: `effect zone ${position}`,
    prompt: waitingForFactory.effectZoneChoice({
      cards: ids, count: 2, effect_kind: "PutAtLibraryPosition",
      library_position: { type: position },
    }).build(),
    confirmName: /put on (top|bottom)/i,
    endText: position === "Top"
      ? "Position 1 ends up on top of the library."
      : "Position 1 ends up on top of this pile. The last card ends up at the bottom of its owner’s library.",
  })),
  {
    label: "drawn this turn",
    prompt: {
      type: "DrawnThisTurnTopdeckChoice",
      data: { player: 0, cards: ids, count: 2, min_count: 0, life_payment: 2, source_id: 12 },
    } satisfies WaitingFor,
    confirmName: /confirm/i,
    endText: "Position 1 ends up on top of the library.",
  },
];

function proposeOrder(order: number[]) {
  act(() => {
    if (!latestOnReorder) throw new Error("Missing Reorder.Group drag handler");
    latestOnReorder(order);
  });
}

describe("new card placement strips", () => {
  it.each(orderedPicks)("$label submits the same order by drag, button, and arrow key", ({ prompt, confirmName, endText }) => {
    mount(prompt);
    const candidates = prompt.type === "SearchChoice"
      ? ["Lightning Bolt", "Counterspell"].map((name) => screen.getByLabelText(name).closest("button")!)
      : screen.getAllByRole("button").filter((button) => !/pay|confirm|put on/i.test(button.textContent ?? ""));
    expect(candidates.length).toBeGreaterThanOrEqual(2);
    fireEvent.click(candidates[0]);
    fireEvent.click(candidates[1]);
    expect(screen.getByText(endText)).toBeInTheDocument();
    const confirmOrder = (order: number[]) => {
      fireEvent.click(screen.getByRole("button", { name: confirmName }));
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: order } });
    };
    proposeOrder([11, 10]);
    confirmOrder([11, 10]);
    const move = screen.getByRole("button", { name: "Move Counterspell at position 1 later" });
    move.focus();
    fireEvent.click(move);
    confirmOrder([10, 11]);
    fireEvent.keyDown(document.activeElement!, { key: "ArrowLeft" });
    confirmOrder([11, 10]);
  });

  it("keeps the prior click order for a placement at a numbered library position", () => {
    mount(waitingForFactory.effectZoneChoice({
      cards: ids, count: 2, effect_kind: "PutAtLibraryPosition",
      library_position: { type: "NthFromTop", n: 3 },
    }).build());
    const [first, second] = screen.getAllByRole("button");
    fireEvent.click(second);
    fireEvent.click(first);
    expect(screen.queryByRole("region", { name: "Placement order" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /put on top/i }));
    expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [11, 10] } });
  });

  it("starts dig with every card placed and submits the same permutation by each control", () => {
    mount({ type: "DigChoice", data: fullDigData }, cards, digProjection(ids.length, ids.length));
    const submit = (order: number[]) => {
      const button = screen.getByRole("button", { name: "Confirm Order (3/3)" });
      expect(button).toBeEnabled();
      fireEvent.click(button);
      expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: order } });
    };
    submit(ids);
    proposeOrder([11, 10, 12]);
    submit([11, 10, 12]);
    const move = screen.getByRole("button", { name: "Move Counterspell at position 1 later" });
    move.focus();
    fireEvent.click(move);
    submit(ids);
    fireEvent.keyDown(document.activeElement!, { key: "ArrowLeft" });
    submit([11, 10, 12]);
  });

  it.each([
    { up_to: true },
    { selectable_cards: [10, 11] },
    { constraint: { type: "TotalManaValue", comparator: "LE", value: 10 } as const },
  ])("retains dig's reorder cues and selection rules for %j", (overrides) => {
    const maximum = overrides.selectable_cards?.length ?? ids.length;
    mount(
      { type: "DigChoice", data: { ...fullDigData, ...overrides } },
      cards,
      digProjection(overrides.up_to ? 0 : maximum, maximum, overrides.constraint != null),
    );
    expect(screen.getByRole("heading", { name: "Reorder Cards" })).toBeInTheDocument();
    expect(screen.getByText(/top-to-bottom order/)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Placement order" })).not.toBeInTheDocument();

    const [first, second, third] = screen.getAllByRole("button");
    fireEvent.click(first);
    expect(within(first).getByText("1")).toBeInTheDocument();
    fireEvent.click(second);
    expect(within(second).getByText("2")).toBeInTheDocument();
    if ("constraint" in overrides) fireEvent.click(third);

    proposeOrder("constraint" in overrides ? [11, 10, 12] : [11, 10]);
    expect(within(first).getByText("2")).toBeInTheDocument();
    expect(within(second).getByText("1")).toBeInTheDocument();
    const confirm = screen.getByRole("button", { name: /confirm order/i });
    if ("selectable_cards" in overrides) {
      expect(confirm).toBeDisabled();
      return;
    }
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenLastCalledWith({
      type: "SelectCards",
      data: { cards: "constraint" in overrides ? [11, 10, 12] : [11, 10] },
    });
  });

  it.each([
    ["a lower projected minimum", digProjection(2, 3)],
    ["no projection", null],
  ])("keeps Dig on the click path with %s", (_description, projection) => {
    mount({ type: "DigChoice", data: fullDigData }, cards, projection);
    expect(screen.queryByRole("region", { name: "Placement order" })).not.toBeInTheDocument();
    const confirm = screen.getByRole("button", { name: /confirm order/i });
    expect(confirm).toBeDisabled();
    const [first] = screen.getAllByRole("button");
    fireEvent.click(first);
    expect(within(first).getByText("1")).toBeInTheDocument();
  });

  it("reorders selected Dig cards on top when the rest go elsewhere", () => {
    mount({ type: "DigChoice", data: { ...fullDigData, keep_count: 2, rest_destination: "Graveyard" } });
    const [first, second] = screen.getAllByRole("button");
    fireEvent.click(second);
    fireEvent.click(first);
    expect(within(first).getByText("2")).toBeInTheDocument();
    expect(within(second).getByText("1")).toBeInTheDocument();
    expect(screen.getByText("Position 1 ends up on top of the library.")).toBeInTheDocument();

    proposeOrder([10, 11]);
    expect(within(first).getByText("1")).toBeInTheDocument();
    expect(within(second).getByText("2")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /confirm/i }));
    expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [10, 11] } });
  });

  it("allows a drag from a card grip only", async () => {
    mount({ type: "DigChoice", data: fullDigData }, cards, digProjection(ids.length, ids.length));
    const row = screen.getByRole("group", { name: "Lightning Bolt" });
    expect(row.style.touchAction).toBe("auto");
    await pointerPress(row, "touch");
    expect(dragStartMock).not.toHaveBeenCalled();
    await pointerPress(within(row).getByRole("img", { name: "Drag Lightning Bolt at position 1 to reorder" }), "touch");
    expect(dragStartMock).toHaveBeenCalledTimes(1);
  });

  it("preserves a typed allowMove boundary", () => {
    const { result } = renderHook(() => useReorderList(["a", "b", "c"], (_from, to) => to !== 2));
    act(() => result.current.move(0, 2));
    expect(result.current.order).toEqual(["a", "b", "c"]);
    act(() => result.current.move(0, 1));
    expect(result.current.order).toEqual(["b", "a", "c"]);
  });
});

describe("vertical ordering prompt controls", () => {
  const cost = { type: "Cost", generic: 1, shards: [] } as const;
  const lockedCost = (generic: number) => ({ ...cost, generic, shards: [] });
  const costPrompt = {
    type: "OrderCostReductions",
    data: {
      player: 0,
      pending_cast: { object_id: 10, card_id: 10, ability: { targets: [] }, cost: lockedCost(3) },
      hybrid_symbols: ["WhiteBlue"],
      reductions: ["First reduction", "Second reduction"].map((display_name) => ({
        display_name, amount: lockedCost(1), multiplier: 1, provenance: { type: "Affinity" } as const,
      })),
      outcomes: [
        { order: [0, 1], hybrid_announcement: ["Blue"], locked_cost: lockedCost(1) },
        { order: [1, 0], hybrid_announcement: ["White"], locked_cost: lockedCost(2) },
      ],
    },
  } satisfies WaitingFor;
  const triggerPrompt = {
    type: "OrderTriggers",
    data: {
      player: 0,
      triggers: ["First trigger", "Second trigger"].map((source_name) => ({
        source_id: 10, source_name, description: source_name,
      })),
    },
  } satisfies WaitingFor;

  it.each([
    { prompt: triggerPrompt, Modal: TriggerOrderModal, label: "First trigger" },
    { prompt: costPrompt, Modal: CostReductionOrderModal, label: "First reduction" },
  ])("$prompt.type uses grip-only drag and submits drag, button, and keyboard permutations", async ({ prompt, Modal, label }) => {
    setGameStoreForTest({ gameState: gameStateFactory.waitingFor(prompt).build(), dispatch: dispatchMock });
    render(<Modal />);
    const row = screen.getAllByRole("listitem")[0];
    await pointerPress(row, "touch", "y");
    expect(dragStartMock).not.toHaveBeenCalled();
    const grip = within(row).getByRole("img", { name: `Drag ${label} at position 1 to reorder` });
    expect(grip).toHaveClass("touch-none");
    await pointerPress(grip, "touch", "y");
    expect(dragStartMock).toHaveBeenCalledTimes(1);
    const submit = (order: number[]) => {
      fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
      expect(dispatchMock).toHaveBeenLastCalledWith({
        type: prompt.type,
        data: prompt.type === "OrderTriggers" ? { order } : { order, hybrid_announcement: ["Blue"] },
      });
    };
    proposeOrder([1, 0]);
    expect(screen.getAllByRole("listitem")[1]).toBe(row);
    submit([1, 0]);
    const move = within(row).getByRole("button", { name: `Move ${label} at position 2 earlier` });
    move.focus();
    fireEvent.click(move);
    expect(move).toBeDisabled();
    expect(row).toHaveFocus();
    submit([0, 1]);
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    submit([1, 0]);
  });

  it("uses the engine's cost outcomes and changes hybrid only when a new outcome is picked", () => {
    setGameStoreForTest({ gameState: gameStateFactory.waitingFor(costPrompt).build(), dispatch: dispatchMock });
    render(<CostReductionOrderModal />);
    proposeOrder([1, 0]);
    expect(screen.getByText("Same as one of the totals below")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "2" }));
    expect(screen.queryByText("Same as one of the totals below")).not.toBeInTheDocument();
    proposeOrder([0, 1]);
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenLastCalledWith({
      type: "OrderCostReductions", data: { order: [0, 1], hybrid_announcement: ["White"] },
    });
  });
});
