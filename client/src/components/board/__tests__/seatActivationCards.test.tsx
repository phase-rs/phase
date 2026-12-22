import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { PermanentCard } from "../PermanentCard.tsx";
import { PlayerArea } from "../PlayerArea.tsx";
import { useFitSeatZoom } from "../useFitSeatZoom.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));

const HOST_ID = 10;
const BONESPLITTER_ID = 11;
const CASKET_ID = 20;
const EXILED_BEARS_ID = 21;

function buildSeatState(): GameState {
  const grizzlyBears = buildGameObject({
    id: HOST_ID,
    card_id: 100,
    owner: 1,
    controller: 1,
    zone: "Battlefield",
    name: "Grizzly Bears",
    mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    power: 2,
    toughness: 2,
    base_power: 2,
    base_toughness: 2,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    color: ["Green"],
    base_color: ["Green"],
    attachments: [BONESPLITTER_ID],
    entered_battlefield_turn: 1,
  });
  const bonesplitter = buildGameObject({
    id: BONESPLITTER_ID,
    card_id: 110,
    owner: 1,
    controller: 1,
    zone: "Battlefield",
    name: "Bonesplitter",
    mana_cost: { type: "Cost", generic: 1, shards: [] },
    power: null,
    toughness: null,
    base_power: null,
    base_toughness: null,
    card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    color: [],
    base_color: [],
    attached_to: { type: "Object", data: HOST_ID },
    attachments: [],
    entered_battlefield_turn: 1,
  });
  return gameStateFactory.withPlayers(0, 1).withObjects(grizzlyBears, bonesplitter).priority(0).build();
}

function buildGhostState(): GameState {
  const exiledBears = buildGameObject({
    id: EXILED_BEARS_ID,
    card_id: 200,
    owner: 0,
    controller: 0,
    zone: "Exile",
    name: "Grizzly Bears",
    mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    power: 2,
    toughness: 2,
    base_power: 2,
    base_toughness: 2,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    color: ["Green"],
    base_color: ["Green"],
    attachments: [],
    entered_battlefield_turn: null,
  });
  const casket = buildGameObject({
    id: CASKET_ID,
    card_id: 210,
    owner: 1,
    controller: 1,
    zone: "Battlefield",
    name: "Glass Casket",
    mana_cost: { type: "Cost", generic: 1, shards: ["White"] },
    power: null,
    toughness: null,
    base_power: null,
    base_toughness: null,
    card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    color: [],
    base_color: [],
    attachments: [],
    entered_battlefield_turn: 1,
  });
  const base = gameStateFactory.withPlayers(0, 1).withObjects(casket, exiledBears).priority(0).build();
  return {
    ...base,
    exile: [EXILED_BEARS_ID],
    exile_links: [{
      exiled_id: EXILED_BEARS_ID,
      source_id: CASKET_ID,
      kind: { UntilSourceLeaves: { return_zone: "Battlefield" } },
    }],
    derived: { linked_exile_ids: { [String(CASKET_ID)]: [EXILED_BEARS_ID] } },
  };
}

function pressGhost(input: "mouse" | "touch") {
  const state = buildGhostState();
  useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
  const view = render(<SeatPane />);
  const host = view.container.querySelector<HTMLElement>(`[data-permanent-card="${CASKET_ID}"]`);
  const ghost = view.container.querySelector<HTMLElement>(`[data-exile-ghost="${EXILED_BEARS_ID}"]`);
  expect(host).not.toBeNull();
  expect(ghost).not.toBeNull();
  const capture = vi.spyOn(Element.prototype, "setPointerCapture");
  const pointerId = input === "mouse" ? 73 : 74;
  fireEvent.pointerDown(ghost!, {
    pointerId, pointerType: input, isPrimary: true, button: 0, buttons: 1, clientX: 5, clientY: 5,
    bubbles: true, cancelable: true,
  });
  expect(capture.mock.contexts).toEqual(expect.arrayContaining([ghost, host]));
  host!.dispatchEvent(new PointerEvent("gotpointercapture", {
    bubbles: true, pointerId, pointerType: input, isPrimary: true,
  }));
  return { ...view, host: host!, ghost: ghost!, pointerId };
}

function SeatPane() {
  const gameState = useGameStore((state) => state.gameState);
  return (
    <PlayerArea
      playerId={1}
      mode="focused"
      battlefieldView={buildPlayerBattlefieldView(gameState, 1, false)}
    />
  );
}

function pressAttachment(input: "mouse" | "touch") {
  const view = render(<SeatPane />);
  const host = view.container.querySelector<HTMLElement>(`[data-permanent-card="${HOST_ID}"]`);
  const attachment = view.container.querySelector<HTMLElement>(`[data-permanent-card="${BONESPLITTER_ID}"]`);
  expect(host).not.toBeNull();
  expect(attachment).not.toBeNull();
  const capture = vi.spyOn(Element.prototype, "setPointerCapture");
  const pointerId = input === "mouse" ? 71 : 72;
  fireEvent.pointerDown(attachment!, {
    pointerId, pointerType: input, isPrimary: true, button: 0, buttons: 1, clientX: 5, clientY: 5,
    bubbles: true, cancelable: true,
  });
  // Both the attachment's and the host's useLongPress handlers capture the pointer;
  // in a browser the later host capture wins. happy-dom records both captures and
  // does not move the capture owner, so deliver the host's own gotpointercapture.
  expect(capture.mock.contexts).toEqual(expect.arrayContaining([attachment, host]));
  host!.dispatchEvent(new PointerEvent("gotpointercapture", {
    bubbles: true, pointerId, pointerType: input, isPrimary: true,
  }));
  return { ...view, host: host!, attachment: attachment!, pointerId };
}

describe("seat activation with a real PermanentCard attachment", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const state = buildSeatState();
    useGameStore.setState({
      gameState: state,
      waitingFor: state.waiting_for,
      legalActions: [],
      spellCosts: {},
      viewerInteraction: null,
    });
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ selectedObjectId: null, hoveredObjectId: null });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    useGameStore.setState({
      gameState: null,
      waitingFor: null,
      legalActions: [],
      spellCosts: {},
      viewerInteraction: null,
    });
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ selectedObjectId: null, hoveredObjectId: null });
  });

  it.each(["mouse", "touch"] as const)(
    "tells the host when the destroyed attachment's press is refused (%s)",
    (input) => {
      const { container, host, attachment, pointerId } = pressAttachment(input);
      const current = useGameStore.getState().gameState!;
      // Disenchant resolved: Bonesplitter left the battlefield for its owner's graveyard.
      const next: GameState = {
        ...current,
        players: current.players.map((player) => player.id === 1
          ? { ...player, graveyard: [...player.graveyard, BONESPLITTER_ID] }
          : player),
        objects: {
          ...current.objects,
          [HOST_ID]: { ...current.objects[HOST_ID], attachments: [] },
          [BONESPLITTER_ID]: { ...current.objects[BONESPLITTER_ID], zone: "Graveyard", attached_to: null },
        },
        battlefield: current.battlefield.filter((id) => id !== BONESPLITTER_ID),
      };
      act(() => {
        useGameStore.setState({ gameState: next });
      });
      expect(container.querySelector(`[data-permanent-card="${BONESPLITTER_ID}"]`)).toBeNull();
      expect(useGameStore.getState().waitingFor).toBe(current.waiting_for);
      const liveHost = container.querySelector<HTMLElement>(`[data-permanent-card="${HOST_ID}"]`)!;
      expect(liveHost).not.toBeNull();

      act(() => {
        vi.advanceTimersByTime(200);
      });
      fireEvent.pointerUp(liveHost, {
        pointerId, pointerType: input, isPrimary: true, button: 0, clientX: 5, clientY: 5,
        bubbles: true, cancelable: true,
      });
      const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
      act(() => {
        liveHost.dispatchEvent(click);
      });
      act(() => {
        vi.advanceTimersByTime(1000);
      });

      expect(attachment.isConnected).toBe(false);
      expect(host.isConnected).toBe(true);
      expect(click.defaultPrevented).toBe(true);
      expect(useUiStore.getState().selectedObjectId).toBeNull();
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().previewSticky).toBe(false);
    },
  );

  it.each(["mouse", "touch"] as const)(
    "opens the host's preview when the surviving button is held for 600 ms (%s)",
    (input) => {
      const { host } = pressAttachment(input);
      act(() => {
        vi.advanceTimersByTime(600);
      });
      expect(useUiStore.getState().previewSticky).toBe(true);
      expect(useUiStore.getState().inspectedObjectId).toBe(HOST_ID);
      expect(host).toBeInTheDocument();
    },
  );

  it.each(["mouse", "touch"] as const)(
    "does not open an exile ghost's preview when the guard refuses its lift (%s)",
    (input) => {
      const { host, ghost, pointerId } = pressGhost(input);
      const current = useGameStore.getState().gameState!;
      const next: GameState = {
        ...current,
        waiting_for: { type: "Priority", data: { player: 1 } },
      };
      act(() => {
        useGameStore.setState({ gameState: next, waitingFor: next.waiting_for });
        vi.advanceTimersByTime(200);
      });
      fireEvent.pointerUp(host, {
        pointerId, pointerType: input, isPrimary: true, button: 0, clientX: 5, clientY: 5,
        bubbles: true, cancelable: true,
      });
      act(() => {
        vi.advanceTimersByTime(1000);
      });

      expect(ghost.isConnected).toBe(true);
      expect(useUiStore.getState().previewSticky).toBe(false);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    },
  );

  it.each(["mouse", "touch"] as const)(
    "opens a preview when the exile ghost is held for 600 ms (%s)",
    (input) => {
      pressGhost(input);
      act(() => {
        vi.advanceTimersByTime(600);
      });
      expect(useUiStore.getState().previewSticky).toBe(true);
      expect(useUiStore.getState().inspectedObjectId).not.toBeNull();
    },
  );
});

/** A real Grizzly Bears in a seat that keeps fitting itself, beside a land that lies past its row's edge and can be moved. */
function RefitSeat() {
  const ref = useRef<HTMLDivElement>(null);
  useFitSeatZoom(ref, true, String(HOST_ID));
  return (
    <div data-play-surface="1" data-rect="0,0,200,200">
      <div ref={ref} data-testid="content">
        <div data-battlefield-row="creatures" data-rect="0,0,200,100"><PermanentCard objectId={HOST_ID} /></div>
        <div data-battlefield-row="lands" data-rect="0,100,200,100"><div data-permanent-card="99" data-testid="land" data-rect="180,100,50,50" /></div>
      </div>
    </div>
  );
}

describe.each(["mouse", "touch"])("a %s press on a real card that waits for the seat to stand still", (pointerType) => {
  const pass = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

  beforeEach(() => {
    vi.useFakeTimers();
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      const [x, y, width, height] = (this.getAttribute("data-rect") ?? "0,0,0,0").split(",").map(Number);
      return new DOMRect(x, y, width, height);
    });
    const state = buildSeatState();
    const bears = { ...state.objects[HOST_ID], attachments: [] };
    useGameStore.setState({
      gameState: { ...state, objects: { [HOST_ID]: bears }, battlefield: [HOST_ID] },
      waitingFor: state.waiting_for, legalActions: [], spellCosts: {}, viewerInteraction: null,
    });
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ selectedObjectId: null, hoveredObjectId: null });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ selectedObjectId: null, hoveredObjectId: null });
    useGameStore.setState({ gameState: null, waitingFor: null, legalActions: [], spellCosts: {}, viewerInteraction: null });
  });

  /** Puts the picture up and returns what a player can do on the card in it. The land keeps moving until `stillAt`. */
  async function onPicture(stillAt: number) {
    const { container, getByTestId } = render(<RefitSeat />);
    await pass(5000);
    const card = container.querySelector<HTMLElement>(`[data-permanent-card="${HOST_ID}"]`)!;
    getByTestId("land").parentElement!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    const hold = container.querySelector<HTMLElement>("[data-seat-hold]")!;
    const picture = hold.querySelector<HTMLElement>('[data-battlefield-row="creatures"] > *')!;
    vi.spyOn(document, "elementFromPoint").mockReturnValue(card);
    const arrived: string[] = [];
    for (const type of ["pointerdown", "pointerup", "pointercancel", "click"]) card.addEventListener(type, () => arrived.push(type));
    let now = 0;
    const until = async (at: number) => {
      while (now < at) {
        if (now < stillAt) getByTestId("land").setAttribute("data-rect", `${100 + now},100,50,50`);
        await pass(5);
        now += 5;
      }
    };
    const send = (type: string, x = 5) => act(() => {
      picture.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: 81, pointerType, isPrimary: true, button: 0,
        buttons: type === "pointerup" || type === "click" ? 0 : 1, clientX: x, clientY: 5, detail: type === "click" ? 1 : 0,
      }));
    });
    const outcome = () => {
      const { inspectedObjectId, previewSticky, selectedObjectId } = useUiStore.getState();
      return { preview: previewSticky ? inspectedObjectId : null, selected: selectedObjectId };
    };
    return { until, send, outcome, arrived };
  }

  const TAP = ["pointerdown", "pointerup", "click"];

  it.each([
    ["the seat stands still at once", 0],
    ["the card arrives after 250 ms", 250],
    ["the card arrives at the last moment", 1000],
  ])("opens the preview and gives no click when the card is held for 625 ms and %s", async (_, stillAt) => {
    const { until, send, outcome, arrived } = await onPicture(stillAt);
    send("pointerdown");
    // The hold counts from the press, not from when it reaches the card.
    await until(495);
    expect(outcome()).toEqual({ preview: null, selected: null });
    await until(510);
    expect(outcome()).toEqual({ preview: HOST_ID, selected: null });
    await until(625);
    send("pointerup");
    send("click");
    await until(1200);
    expect(arrived).toEqual(TAP);
    expect(outcome()).toEqual({ preview: HOST_ID, selected: null });
  });

  it.each([["before", 100], ["after", 330]])("selects the card on a short tap that ends %s the press reaches it", async (_, liftAt) => {
    const { until, send, outcome, arrived } = await onPicture(250);
    send("pointerdown");
    await until(liftAt);
    send("pointerup");
    send("click");
    await until(1200);
    expect(arrived).toEqual(TAP);
    expect(outcome()).toEqual({ preview: null, selected: HOST_ID });
  });

  it.each([
    ["is cancelled before the press reaches the card", 100, "pointercancel"],
    ["is cancelled after the press reaches the card", 330, "pointercancel"],
    ["moves away before the press reaches the card", 100, "pointermove"],
    ["moves away after the press reaches the card", 330, "pointermove"],
  ])("opens no preview when a hold %s", async (_, at, type) => {
    const { until, send, outcome } = await onPicture(250);
    send("pointerdown");
    await until(at);
    send(type, type === "pointermove" ? 45 : 5);
    await until(1200);
    expect(outcome()).toEqual({ preview: null, selected: null });
  });

  it("still opens the preview when a slow page delivers the press and the lift of a hold together", async () => {
    const { send, outcome, arrived } = await onPicture(0);
    const clock = vi.spyOn(performance, "now");
    const start = performance.now();
    clock.mockReturnValue(start);
    send("pointerdown");
    clock.mockReturnValue(start + 550);
    send("pointerup");
    send("click");
    clock.mockReturnValue(start + 700);
    await pass(60);
    expect(arrived).toEqual(TAP);
    expect(outcome()).toEqual({ preview: HOST_ID, selected: null });
  });
});
