import type { SpectatorDraftView } from "../adapter/draft-adapter";
import { openPhaseSocket } from "./openPhaseSocket";
import { isValidWebSocketUrl } from "./serverDetection";
import { startSocketKeepalive } from "./socketKeepalive";

export type DraftSpectatorEvent =
  | { type: "connected" }
  | { type: "view"; view: SpectatorDraftView }
  | { type: "error"; message: string }
  | { type: "disconnected" };

export interface DraftSpectatorSession {
  close: () => void;
  onEvent: (listener: (event: DraftSpectatorEvent) => void) => () => void;
}

export async function connectDraftSpectator(
  serverUrl: string,
  draftCode: string,
  signal?: AbortSignal,
): Promise<DraftSpectatorSession> {
  if (!isValidWebSocketUrl(serverUrl)) {
    throw new Error("Invalid WebSocket URL");
  }

  const socket = await openPhaseSocket(serverUrl, { signal });
  const listeners: Array<(event: DraftSpectatorEvent) => void> = [];

  const emit = (event: DraftSpectatorEvent) => {
    for (const listener of listeners) {
      listener(event);
    }
  };

  const onMessage = (event: MessageEvent) => {
    if (typeof event.data !== "string") return;
    let msg: { type: string; data?: unknown };
    try {
      msg = JSON.parse(event.data) as { type: string; data?: unknown };
    } catch {
      return;
    }
    switch (msg.type) {
      case "DraftSpectatorView":
        emit({
          type: "view",
          view: (msg.data as { view: SpectatorDraftView }).view,
        });
        emit({ type: "connected" });
        break;
      case "Error":
        emit({ type: "error", message: (msg.data as { message?: string })?.message ?? "Unknown error" });
        break;
      default:
        break;
    }
  };

  // A spectator on a draft that is not mid-pick — waiting to start, stalled,
  // or already complete — receives its one view and then nothing, and sends
  // nothing itself, so the edge closes the socket and there is no re-dial.
  const stopKeepalive = startSocketKeepalive(socket.ws);

  socket.ws.addEventListener("message", onMessage);
  socket.ws.addEventListener("close", stopKeepalive, { once: true });
  const onClose = () => emit({ type: "disconnected" });
  socket.ws.addEventListener("close", onClose);
  const session: DraftSpectatorSession = {
    close: () => {
      stopKeepalive();
      socket.ws.removeEventListener("close", onClose);
      socket.ws.removeEventListener("message", onMessage);
      socket.close();
    },
    onEvent: (listener) => {
      listeners.push(listener);
      return () => {
        const index = listeners.indexOf(listener);
        if (index >= 0) listeners.splice(index, 1);
      };
    },
  };

  // Keep the bootstrap if it arrives before the caller subscribes.
  let firstEvent: DraftSpectatorEvent | undefined;
  const stopRecording = session.onEvent((event) => {
    if (event.type !== "connected") firstEvent = event;
  });
  try {
    if (signal?.aborted) throw signal.reason;
    socket.ws.send(JSON.stringify({ type: "SpectateDraft", data: { draft_code: draftCode } }));
  } catch (error) {
    session.close();
    throw error;
  }
  return {
    close: session.close,
    onEvent: (listener) => {
      stopRecording();
      const unsubscribe = session.onEvent(listener);
      if (firstEvent) {
        const event = firstEvent;
        firstEvent = undefined;
        listener(event);
      }
      return unsubscribe;
    },
  };
}

export async function probeDraftSpectator(
  serverUrl: string,
  draftCode: string,
  signal: AbortSignal,
): Promise<
  | { status: "found"; session: DraftSpectatorSession; view: SpectatorDraftView }
  | { status: "not_found" }
  | { status: "failed"; message?: string }
> {
  const session = await connectDraftSpectator(serverUrl, draftCode, signal);
  let unsubscribe = () => {};
  let keepSession = false;
  try {
    const reply = await new Promise<DraftSpectatorEvent>((resolve) => {
      const onAbort = () => resolve({ type: "disconnected" });
      const timeout = setTimeout(onAbort, 5_000);
      signal.addEventListener("abort", onAbort, { once: true });
      const detach = session.onEvent((event) => {
        if (event.type !== "connected") resolve(event);
      });
      unsubscribe = () => {
        clearTimeout(timeout);
        signal.removeEventListener("abort", onAbort);
        detach();
      };
      if (signal.aborted) onAbort();
    });
    if (signal.aborted) return { status: "failed" };
    if (reply.type === "view") {
      keepSession = true;
      return { status: "found", session, view: reply.view };
    }
    if (reply.type === "error") {
      // SpectateDraft's missing-session reply has no protocol error code.
      if (reply.message === "Draft not found") return { status: "not_found" };
      return { status: "failed", message: reply.message };
    }
    return { status: "failed" };
  } finally {
    unsubscribe();
    if (!keepSession) session.close();
  }
}
