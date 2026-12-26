import { FifoWebLocks } from "./fifoWebLocks";
import "fake-indexeddb/auto";
import { createStore, get, set } from "idb-keyval";
import { vi } from "vitest";

import { setSavedDeckTxnLockWaitForTests, type SavedDeckTxn } from "../../services/savedDeckTransaction";

/** A cast to `SavedDeckTxn` for calling a token-gated primitive directly in test code. */
export const testSavedDeckTxn = {} as SavedDeckTxn;

/** A double whose `request` rejects before granting, modeling a refused lock request. */
export function refusingWebLocks(error: DOMException): { request: () => Promise<never>; query: () => Promise<{ held: never[]; pending: never[] }> } {
  return {
    request: () => Promise.reject(error),
    query: () => Promise.resolve({ held: [], pending: [] }),
  };
}

export function installFifoWebLocks(): void {
  Object.defineProperty(globalThis.navigator, "locks", {
    configurable: true,
    value: new FifoWebLocks(),
  });
  setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
}

export function installRefusingWebLocks(error: DOMException): void {
  Object.defineProperty(globalThis.navigator, "locks", {
    configurable: true,
    value: refusingWebLocks(error),
  });
}

export function uninstallWebLocks(): void {
  Reflect.deleteProperty(globalThis.navigator, "locks");
  setSavedDeckTxnLockWaitForTests(null);
}

const GENERATION_DB = "phase-saved-deck-library";
const GENERATION_STORE = "generation";

/** Clear localStorage and the saved-deck-library IDB generation store. Every suite that installs
 *  the lock double must call this in `beforeEach`, or a stale IDB generation makes the barrier
 *  wait and the autosave skip. */
export async function resetSavedDeckLibraryForTests(): Promise<void> {
  localStorage.clear();
  const store = createStore(GENERATION_DB, GENERATION_STORE);
  await store("readwrite", (objectStore) => {
    objectStore.clear();
  });
}

export function readIdbGenerationForTests(): Promise<number | undefined> {
  return get<number>("generation", createStore(GENERATION_DB, GENERATION_STORE));
}

/** Test-only seam to make the IDB and localStorage generations diverge without running a
 *  transaction. Production code never calls this. */
export async function seedGenerationForTests(idb: number, local: number): Promise<void> {
  await set("generation", idb, createStore(GENERATION_DB, GENERATION_STORE));
  localStorage.setItem("phase-saved-deck-library-generation", String(local));
}

/** Wait until the saved-deck library lock has no held and no pending request. */
export async function awaitSavedDeckLibraryIdle(): Promise<void> {
  const locks = globalThis.navigator?.locks;
  if (!locks) return;
  await vi.waitFor(async () => {
    const { held, pending } = await locks.query();
    if ((held?.length ?? 0) > 0 || (pending?.length ?? 0) > 0) throw new Error("saved-deck library lock still busy");
  });
}
