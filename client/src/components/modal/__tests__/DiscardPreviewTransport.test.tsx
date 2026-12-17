/**
 * Loamcrafter Faun's ranged discard ("you may discard one or more land cards") enables Confirm
 * from the engine's selection preview. A transport may refuse that preview for a while (a takeback
 * vote is open on the Full WebSocket server; the host has paused a P2P game for an absent seat)
 * and publishes no board when the refusal ends without a change. Each test here drives the real
 * adapter with the frames its transport carries, with the real store, preview hook and mounted
 * discard modal in between, and asserts that the same selected Forest becomes confirmable with no
 * new card click and no board update. The only seam between adapter and store is the page's own
 * one-line subscription, which calls the production `retryRefusedPreviews` exactly as
 * `GamePage` does; `GamePage.bracketViolation.test.tsx` covers the page's side of that line.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  InteractionChoiceId,
  InteractionId,
  InteractionPreview,
  ViewerInteraction,
} from "../../../adapter/generated/interaction";
import { P2PGuestAdapter } from "../../../adapter/p2p-adapter.ts";
import type { EngineAdapter, GameObject, GameState, WaitingFor } from "../../../adapter/types.ts";
import { WebSocketAdapter, PROTOCOL_VERSION } from "../../../adapter/ws-adapter.ts";
import { retryRefusedPreviews } from "../../../game/previewRetry.ts";
import { WIRE_PROTOCOL_VERSION } from "../../../network/protocol.ts";
import { FakeDataConnection } from "../../../network/__tests__/fakeDataConnection.ts";
import type { TransportConnection, TransportPeer } from "../../../network/transport.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

// The mounted modal dispatches through this hook; the answer is not under test.
vi.mock("../../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => vi.fn() }));
// The adapter probes LAN capability while opening a socket; there is no LAN here.
vi.mock("../../../services/lan", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../services/lan")>()),
  initializeLanCapabilities: vi.fn(),
  authorizeLanServer: vi.fn(),
  canUseLanBridge: () => false,
}));

/** A WebSocket the test owns: it records what the adapter sends and delivers server frames. */
class MockWebSocket extends EventTarget {
  static OPEN = 1;
  static CLOSED = 3;
  static last: MockWebSocket | null = null;
  readyState = MockWebSocket.OPEN;
  binaryType: BinaryType = "blob";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: ((event?: CloseEvent) => void) | null = null;
  send = vi.fn();
  close = vi.fn();
  constructor(public url: string) {
    super();
    MockWebSocket.last = this;
  }
  deliver(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
}
vi.stubGlobal("WebSocket", MockWebSocket);

const SERVER_HELLO = {
  type: "ServerHello",
  data: {
    server_version: "0.0.0-test",
    build_commit: "testhash",
    protocol_version: PROTOCOL_VERSION,
    mode: "Full",
  },
};

const INTERACTION = "i-faun" as InteractionId;
const FOREST = 2;
/** The seat the P2P guest authenticates as, and the one the discard belongs to. */
const GUEST_SEAT = 1;
const HAND = [1, 2, 3];
const NAMES: Record<number, string> = { 1: "Island", 2: "Forest", 3: "Mountain" };

/** The engine choice id published for a hand card (deliberately not the object id). */
const choiceFor = (objectId: number) => `choice-${objectId}` as InteractionChoiceId;

function selectInteraction(seat: number): ViewerInteraction {
  return {
    waitingForKind: { code: "select", simultaneous: null, terminal: false },
    authorizedSubmitters: [seat],
    canSubmit: true,
    autoPassRecommended: false,
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
    opportunities: [{
      interactionId: INTERACTION,
      surfaces: [],
      progress: { selected: 0, minimum: 1, maximum: HAND.length, aggregate: null, confirmable: false },
      response: {
        type: "schema",
        data: {
          spec: {
            type: "select",
            data: { constraint: { type: "count", data: { min: 1, max: HAND.length } }, confirm: "explicit" },
          },
          candidates: HAND.map((id) => ({
            id: choiceFor(id),
            status: { type: "available" },
            surfaces: [{
              type: "object",
              data: { role: "candidate", reference: String(id), name: null, index: null, zone: "hand", controller: 0, power: null, tapped: null },
            }],
          })),
        },
      },
    }],
  } as unknown as ViewerInteraction;
}

/** The engine's answer to a select request: confirmable for any non-empty selection. */
function enginePreview(requestId: string, choiceIds: string[]): InteractionPreview {
  const confirmable = choiceIds.length > 0;
  return {
    requestId,
    interactionId: INTERACTION,
    status: confirmable ? { type: "confirmable" } : { type: "rejected", data: { reason: "constraintUnsatisfied" } },
    progress: { selected: choiceIds.length, minimum: 1, maximum: null, aggregate: null, confirmable },
    outcome: confirmable ? "advanced" : "rejected",
    summaries: [],
  } as unknown as InteractionPreview;
}

function hand(): Record<string, GameObject> {
  return buildObjectMap(
    ...HAND.map((id) => buildGameObject({ id, card_id: id, zone: "Hand", name: NAMES[id], timestamp: id })),
  );
}

/** Mount Faun's discard prompt for `seat` (the discarding player, the modal's local player and the
 * interaction's authorized submitter), served by `adapter`, and return the Confirm lookup. */
function mountFaunDiscard(adapter: EngineAdapter, seat = 0) {
  const waitingFor: WaitingFor = {
    type: "DiscardChoice",
    data: { player: seat, count: HAND.length, cards: HAND, source_id: 9, effect_kind: "Discard", up_to: true, min_count: 1 },
  };
  useMultiplayerStore.setState({ activePlayerId: seat });
  useGameStore.setState({
    adapter,
    gameMode: "online",
    gameState: buildGameState({ objects: hand(), waiting_for: waitingFor, has_pending_cast: true, next_object_id: 100 }),
    waitingFor,
    viewerInteraction: selectInteraction(seat),
    engineCommitEpoch: 0,
    previewRetryCount: 0,
  });
  render(<CardChoiceModal />);
  return () => screen.getByRole("button", { name: /Discard \(/ });
}

/** Let in-flight promise chains and effects settle. */
async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

/**
 * The host's answer to a guest's preview request. The host passes the seat the guest authenticated
 * as to the engine, which answers only the interaction's authorized submitter (`interaction.rs`);
 * any other seat is refused.
 */
function hostAnswer(authenticatedSeat: number, requestId: string, choiceIds: string[]) {
  const authorized = useGameStore.getState().viewerInteraction?.authorizedSubmitters ?? [];
  return authorized.includes(authenticatedSeat as never)
    ? { type: "preview", preview: enginePreview(requestId, choiceIds) }
    : { type: "failed", message: "not the authorized submitter" };
}

const selectedChoiceIds = (request: { response: { type: string; data?: { choiceIds?: string[] } } }) =>
  request.response.type === "select" ? (request.response.data?.choiceIds ?? []) : [];

beforeEach(() => {
  MockWebSocket.last = null;
});
afterEach(() => {
  cleanup();
  useGameStore.setState({ adapter: null, viewerInteraction: null, previewRetryCount: 0 });
});

describe("Faun's ranged discard Confirm after a refused preview, through the transport", () => {
  it("Full WebSocket: a cancelled takeback vote re-asks the same Forest and enables Confirm", async () => {
    const adapter = new WebSocketAdapter(
      "wss://localhost:9374/ws",
      "join",
      { main_deck: [], sideboard: [] },
      "GAME01",
      undefined,
      undefined,
      undefined,
      { stateCodecSessionProvider: null },
    );
    const unsubscribe = adapter.onEvent((event) => {
      // GamePage's `handleTakebackEvent` and its WebSocket `gameResumed` arm.
      if (event.type === "takebackResolved" || event.type === "gameResumed") retryRefusedPreviews();
    });
    const init = adapter.initialize();
    await Promise.resolve();
    const ws = MockWebSocket.last!;
    ws.deliver(SERVER_HELLO);
    for (let turn = 0; turn < 10; turn++) await Promise.resolve();
    ws.deliver({ type: "GameStarted", data: { state: { ...buildGameState({}) }, your_player: 0 } });
    await init;

    const previewFrames = () =>
      ws.send.mock.calls
        .map(([frame]) => JSON.parse(String(frame)) as { type: string; data: { request: { requestId: string } & Parameters<typeof selectedChoiceIds>[0] } })
        .filter((frame) => frame.type === "PreviewInteraction")
        .map((frame) => frame.data.request);

    try {
      const confirm = mountFaunDiscard(adapter as unknown as EngineAdapter);
      // The empty floor-1 selection is asked first; the engine rejects it.
      await waitFor(() => expect(previewFrames()).toHaveLength(1));
      ws.deliver({ type: "InteractionPreview", data: { preview: enginePreview(previewFrames()[0].requestId, []) } });
      await settle();
      expect(confirm()).toBeDisabled();

      // The player picks the Forest while a takeback vote is open: the server refuses the preview.
      fireEvent.click(screen.getByRole("button", { name: /Forest/i }));
      await waitFor(() => expect(previewFrames()).toHaveLength(2));
      expect(selectedChoiceIds(previewFrames()[1])).toEqual([choiceFor(FOREST)]);
      ws.deliver({
        type: "InteractionPreviewFailed",
        data: { request_id: previewFrames()[1].requestId, message: "A takeback vote is open" },
      });
      await settle();
      expect(confirm()).toBeDisabled();

      // The vote is cancelled: no board frame follows and the player clicks nothing.
      ws.deliver({ type: "TakebackResolved", data: { resolution: "cancelled", resolved_by: 1 } });
      await waitFor(() => expect(previewFrames()).toHaveLength(3));
      expect(selectedChoiceIds(previewFrames()[2])).toEqual([choiceFor(FOREST)]);
      ws.deliver({
        type: "InteractionPreview",
        data: { preview: enginePreview(previewFrames()[2].requestId, selectedChoiceIds(previewFrames()[2])) },
      });
      await waitFor(() => expect(confirm()).toBeEnabled());
    } finally {
      unsubscribe();
      adapter.dispose();
    }
  });

  it("P2P guest: the host's resume re-asks the same Forest and enables Confirm", async () => {
    const connection = new FakeDataConnection();
    const guest = new P2PGuestAdapter(
      { player: { main_deck: [], sideboard: [] } },
      { on() {}, off() {}, connect() { throw new Error("not used"); }, destroy() {} } as unknown as TransportPeer,
      "host-peer",
      connection as unknown as TransportConnection,
    );
    const unsubscribe = guest.onEvent((event) => {
      // GamePage's P2P `gameResumed` arm.
      if (event.type === "gameResumed" || event.type === "takebackResolved") retryRefusedPreviews();
    });
    await guest.initialize();
    await connection.simulateData({
      type: "game_setup",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      assignedPlayerId: GUEST_SEAT,
      playerToken: "seat-token",
      revision: 1,
      state: { turn_number: 1, active_player: 0, priority_player: 0, phase: "PreCombatMain", players: [], objects: {} } as unknown as GameState,
      events: [],
      legalActions: [],
    });

    const previewRequests = async () =>
      (await connection.getSentMessages())
        .filter((message): message is { type: "preview_interaction"; request: { requestId: string } & Parameters<typeof selectedChoiceIds>[0] } =>
          (message as { type?: string }).type === "preview_interaction")
        .map((message) => message.request);

    try {
      const confirm = mountFaunDiscard(guest as unknown as EngineAdapter, GUEST_SEAT);
      await waitFor(async () => expect(await previewRequests()).toHaveLength(1));
      await connection.simulateData({
        type: "interaction_preview",
        requestId: (await previewRequests())[0].requestId,
        answer: hostAnswer(GUEST_SEAT, (await previewRequests())[0].requestId, []),
      });
      await settle();
      expect(confirm()).toBeDisabled();

      // Another guest has dropped, so the host is paused and refuses the preview.
      fireEvent.click(screen.getByRole("button", { name: /Forest/i }));
      await waitFor(async () => expect(await previewRequests()).toHaveLength(2));
      expect(selectedChoiceIds((await previewRequests())[1])).toEqual([choiceFor(FOREST)]);
      await connection.simulateData({
        type: "interaction_preview",
        requestId: (await previewRequests())[1].requestId,
        answer: { type: "failed", message: "Game paused-disconnect" },
      });
      await settle();
      expect(confirm()).toBeDisabled();

      // The other guest returns and the host announces play resumed: no click, no board update.
      await connection.simulateData({ type: "game_resumed" });
      await waitFor(async () => expect(await previewRequests()).toHaveLength(3));
      const third = (await previewRequests())[2];
      expect(selectedChoiceIds(third)).toEqual([choiceFor(FOREST)]);
      await connection.simulateData({
        type: "interaction_preview",
        requestId: third.requestId,
        answer: hostAnswer(GUEST_SEAT, third.requestId, selectedChoiceIds(third)),
      });
      await waitFor(() => expect(confirm()).toBeEnabled());
    } finally {
      unsubscribe();
      guest.dispose();
    }
  });
});
