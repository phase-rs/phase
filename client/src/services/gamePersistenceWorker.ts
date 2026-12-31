import { promisifyRequest } from "idb-keyval";
import { decodeTrustedCheckpoint } from "../adapter/types";
import { getGameStore, isTerminalPersistedState } from "./gamePersistenceStore";

export interface SaveRequest {
  id: number;
  key: string;
  json: string;
}

export type SaveReply =
  | { type: "ready" }
  | { type: "unavailable" }
  | { type: "result"; id: number; saved: boolean }
  | { type: "error"; id: number; message: string };

function reply(message: SaveReply): void {
  self.postMessage(message);
}

self.onmessage = async ({ data: { id, key, json } }: MessageEvent<SaveRequest>) => {
  try {
    // Order the transaction against reload reads before spending time decoding.
    const saved = await getGameStore()("readwrite", async (store) => {
      const state = decodeTrustedCheckpoint(json);
      const resumable = !isTerminalPersistedState(state);
      if (resumable) store.put(state, key);
      await promisifyRequest(store.transaction);
      return resumable;
    });
    reply({ type: "result", id, saved });
  } catch (error) {
    reply({ type: "error", id, message: error instanceof Error ? error.message : String(error) });
  }
};

getGameStore()("readonly", (store) => promisifyRequest(store.transaction)).then(
  () => reply({ type: "ready" }),
  () => reply({ type: "unavailable" }),
);
