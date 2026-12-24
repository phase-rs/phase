import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { StateCodecDecodeResult, StateCodecSession } from "../../adapter/state-codec-runtime";
import { AdapterErrorCode } from "../../adapter/types";
import { PROTOCOL_VERSION, WebSocketAdapter } from "../../adapter/ws-adapter";
import i18n from "../../i18n";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState, recommendedPassView } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, isDispatchIdle } from "../dispatch";

/** Raw network boundary only: negotiation, recovery and notifications remain real. */
class RecoverySocket extends EventTarget {
  static OPEN = 1;
  static last: RecoverySocket | null = null;
  readyState = RecoverySocket.OPEN;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: ((event?: CloseEvent) => void) | null = null;
  send = vi.fn<(data: string) => void>();
  close = vi.fn();

  constructor(public url: string) {
    super();
    RecoverySocket.last = this;
  }

  receive(data: string): void {
    // Deliver EventTarget and IDL observers once each, as in the adapter tests.
    const handler = this.onmessage;
    this.onmessage = null;
    this.dispatchEvent(new MessageEvent("message", { data }));
    this.onmessage = handler;
    handler?.({ data });
  }
}

const FULL_KEY = { game_code: "GAME01", generation: 7 };
const HELLO = JSON.stringify({
  type: "ServerHello",
  data: {
    server_version: "0.0.0-test",
    build_commit: "testhash",
    protocol_version: PROTOCOL_VERSION,
    mode: "Full",
    command_correlation: "CommandIdV1",
    state_codecs: ["StateCodecV1"],
  },
});
const CONFIRMATION = JSON.stringify({
  type: "ServerHello",
  data: { server_version: "0.0.0-test", selected_state_codec: "StateCodecV1" },
});

function frame(type: "Full" | "Delta", state: unknown, revision: number): string {
  return JSON.stringify({ type, data: { state, revision } });
}

const PASS = { interactionId: "priority", response: { type: "choose", data: { choiceId: "priority.pass" } } };

function started(revision: number, writer: "current" | "legacy"): string {
  return frame("Full", {
    type: "GameStarted",
    data: {
      state: buildGameState(), state_revision: revision, your_player: 0, full_key: FULL_KEY,
      ...(revision === 1 ? { player_token: "codec-token" } : {}),
      legal_actions: [{ type: "PassPriority" }],
      auto_pass_recommended: true,
      viewer_interaction: recommendedPassView(PASS.response.data.choiceId),
      derived: {
        pass_destination: { type: "Unknown" },
        ...(writer === "current" ? { pass_submission: PASS } : {}),
      },
    },
  }, revision);
}

function gameCommandsSent(raw: RecoverySocket): unknown[] {
  return raw.send.mock.calls
    .map(([text]) => JSON.parse(text) as { type: string })
    .filter((message) => message.type === "Action" || message.type === "Interaction");
}

describe("state codec recovery notifications", () => {
  let adapter: WebSocketAdapter | null = null;
  let restoreState: () => void;

  beforeEach(() => {
    const previousGame = useGameStore.getState();
    const previousNotification = useAppNotificationStore.getState();
    const previousLanguage = usePreferencesStore.getState().language;
    restoreState = () => {
      useGameStore.setState(previousGame);
      useAppNotificationStore.setState(previousNotification);
      usePreferencesStore.getState().setLanguage(previousLanguage);
    };
    abandonPendingDispatches();
    useAppNotificationStore.getState().clearNotification();
    usePreferencesStore.getState().setLanguage("en");
    vi.useFakeTimers();
    RecoverySocket.last = null;
    vi.stubGlobal("WebSocket", RecoverySocket);
  });

  afterEach(() => {
    // Release pending adapter work before restoring the previous session.
    adapter?.dispose();
    adapter = null;
    abandonPendingDispatches();
    restoreState();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("localizes interrupted and never-sent actions through real dispatch without sending during recovery", async () => {
    let rejectNext = false;
    const decode = vi.fn(async (bytes: Uint8Array): Promise<StateCodecDecodeResult> => {
      if (rejectNext) {
        rejectNext = false;
        return { kind: "resyncRequired" };
      }
      const envelope = JSON.parse(new TextDecoder().decode(bytes)) as { data: { state: unknown } };
      return { kind: "decoded", json: JSON.stringify(envelope.data.state) };
    });
    const session: StateCodecSession = { decode, close: vi.fn() };
    adapter = new WebSocketAdapter(
      "wss://localhost:9374/ws", "join", { main_deck: [], sideboard: [] }, "GAME01",
      undefined, undefined, undefined,
      { stateCodecSessionProvider: async () => session },
    );
    const initialized = adapter.initialize();
    await vi.waitFor(() => expect(RecoverySocket.last).not.toBeNull());
    const raw = RecoverySocket.last!;
    raw.receive(HELLO);
    await vi.waitFor(() => expect(raw.send).toHaveBeenCalledWith(
      expect.stringContaining('"type":"JoinGameWithPassword"'),
    ));
    expect(raw.send).toHaveBeenCalledWith(expect.stringContaining('"StateCodecV1"'));
    raw.receive(CONFIRMATION);
    raw.receive(started(1, "current"));
    await initialized;
    useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot(), {
      extraState: { adapter, gameMode: "online" },
    });

    const pending = dispatchAction({ type: "PassPriority" }, 0);
    // Attach rejection observation before driving the asynchronous decoder.
    const interrupted = expect(pending).rejects.toMatchObject({
      code: "WS_CLOSED",
      recoverable: true,
      message: "La transmission de l’état a été interrompue pendant l’action",
    });
    await vi.waitFor(() => expect(gameCommandsSent(raw)).toEqual([
      { type: "Interaction", command_id: expect.any(Number), data: { submission: PASS } },
    ]));

    // The action was sent in English, but the recovery error must use the
    // preference active when it is produced, not a module-load translation.
    usePreferencesStore.getState().setLanguage("fr");
    expect(i18n.language).toBe("fr");
    rejectNext = true;
    raw.receive(frame("Delta", { type: "StateUpdate", data: { state: buildGameState() } }, 2));
    await interrupted;
    expect(raw.send).toHaveBeenCalledWith('{"type":"ResyncState"}');
    expect(useAppNotificationStore.getState().notification).toMatchObject({
      description: "La transmission de l’état a été interrompue pendant l’action",
    });
    expect(isDispatchIdle()).toBe(true);

    useAppNotificationStore.getState().clearNotification();
    const sendsBeforeBlocked = raw.send.mock.calls.length;
    await expect(dispatchAction({ type: "PassPriority" }, 0)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT,
      recoverable: true,
      message: "La transmission de l’état est en cours de rétablissement ; cette action n’a pas été envoyée.",
    });
    expect(useAppNotificationStore.getState().notification).toMatchObject({
      description: "La transmission de l’état est en cours de rétablissement ; cette action n’a pas été envoyée.",
    });
    expect(raw.send).toHaveBeenCalledTimes(sendsBeforeBlocked);
    expect(gameCommandsSent(raw)).toHaveLength(1);
    expect(raw.close).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  it("localizes an action not sent while a reconnect is being confirmed, through real dispatch", async () => {
    const random = vi.spyOn(Math, "random").mockReturnValue(0);
    const decode = vi.fn(async (bytes: Uint8Array): Promise<StateCodecDecodeResult> => {
      const envelope = JSON.parse(new TextDecoder().decode(bytes)) as { data: { state: unknown } };
      return { kind: "decoded", json: JSON.stringify(envelope.data.state) };
    });
    const session: StateCodecSession = { decode, close: vi.fn() };
    adapter = new WebSocketAdapter(
      "wss://localhost:9374/ws", "join", { main_deck: [], sideboard: [] }, "GAME01",
      undefined, undefined, undefined,
      { stateCodecSessionProvider: async () => session },
    );
    const events: string[] = [];
    adapter.onEvent((event) => events.push(event.type));
    try {
      const initialized = adapter.initialize();
      await vi.waitFor(() => expect(RecoverySocket.last).not.toBeNull());
      const raw = RecoverySocket.last!;
      raw.receive(HELLO);
      await vi.waitFor(() => expect(raw.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"JoinGameWithPassword"'),
      ));
      raw.receive(CONFIRMATION);
      raw.receive(started(1, "legacy"));
      await initialized;
      useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot(), {
        extraState: { adapter, gameMode: "online" },
      });

      // The connection drops; the adapter's own retry writes its Reconnect.
      raw.readyState = 3;
      raw.onclose?.();
      raw.dispatchEvent(new Event("close"));
      await vi.advanceTimersByTimeAsync(1000);
      await vi.waitFor(() => expect(RecoverySocket.last).not.toBe(raw));
      const candidate = RecoverySocket.last!;
      candidate.receive(HELLO);
      await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"Reconnect"'),
      ));
      candidate.receive(CONFIRMATION);

      // Before the candidate's bootstrap, an action is refused unsent in the
      // language active when it is produced.
      usePreferencesStore.getState().setLanguage("fr");
      const french = "La connexion est en cours de rétablissement ; cette action n’a pas été envoyée.";
      await expect(dispatchAction({ type: "PassPriority" }, 0)).rejects.toMatchObject({
        code: AdapterErrorCode.ACTION_NOT_SENT, recoverable: true, message: french,
      });
      expect(useAppNotificationStore.getState().notification).toMatchObject({ description: french });
      expect(gameCommandsSent(candidate)).toHaveLength(0);
      expect(isDispatchIdle()).toBe(true);

      candidate.receive(started(2, "legacy"));
      await vi.waitFor(() => expect(events).toContain("reconnected"));
    } finally {
      random.mockRestore();
    }
  });
});
