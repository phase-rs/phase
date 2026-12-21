import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";
import { PlayerArea } from "../PlayerArea.tsx";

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
