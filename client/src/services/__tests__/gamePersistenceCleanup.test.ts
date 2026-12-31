import "fake-indexeddb/auto";
import { getMany, setMany } from "idb-keyval";
import { afterEach, expect, it, vi } from "vitest";
import { ACTIVE_GAME_KEY, GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { FifoWebLocks } from "../../test/helpers/fifoWebLocks";
import { clearGameStrict, loadGameStrict, loadCheckpoints, markConceded, needsDiscard, saveActiveGame, saveOwnedLocalGame } from "../gamePersistence";
import { getGameStore } from "../gamePersistenceStore";

function keys(id: string) {
  return [GAME_CHECKPOINTS_PREFIX + id, "phase-p2p-host:" + id, GAME_KEY_PREFIX + id];
}

async function seed(id: string) {
  const records = [[buildGameState({ turn_number: 2 })], { sessionKey: id }, buildGameState({ turn_number: 3 })];
  await setMany(keys(id).map((key, index) => [key, records[index]]), getGameStore());
  saveActiveGame({ id, mode: "ai", difficulty: "Medium" });
  return records;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it.each([0, 1, 2])("rolls back the whole discard when delete %i aborts", async (index) => {
  const id = "discard-" + index;
  const other = await seed(id + "-other");
  const records = await seed(id);
  const remove = IDBObjectStore.prototype.delete;
  const attempted = vi.spyOn(IDBObjectStore.prototype, "delete").mockImplementation(function (this: IDBObjectStore, key) {
    const request = remove.call(this, key);
    if (key === keys(id)[index]) request.onsuccess = () => this.transaction.abort();
    return request;
  });
  const rejected = await clearGameStrict(id).then(() => false, () => true);
  expect(rejected).toBe(true);
  expect(attempted).toHaveBeenCalledTimes(3);
  expect(await getMany(keys(id), getGameStore())).toEqual(records);
  expect(localStorage.getItem(ACTIVE_GAME_KEY)).toContain(id);
  attempted.mockRestore();
  await clearGameStrict(id);
  expect(await getMany(keys(id), getGameStore())).toEqual([undefined, undefined, undefined]);
  expect(await getMany(keys(id + "-other"), getGameStore())).toEqual(other);
  expect(localStorage.getItem(ACTIVE_GAME_KEY)).toBeNull();
});

it("queues a concurrent resume behind the complete discard", async () => {
  const id = "discard-race";
  await seed(id);
  const locks = new FifoWebLocks();
  vi.stubGlobal("navigator", { locks });
  const remove = IDBObjectStore.prototype.delete;
  let reading!: ReturnType<typeof loadGameStrict>;
  let lockState!: ReturnType<typeof locks.query>;
  vi.spyOn(IDBObjectStore.prototype, "delete").mockImplementationOnce(function (this: IDBObjectStore, key) {
    reading = loadGameStrict(id);
    lockState = locks.query();
    return remove.call(this, key);
  });
  await clearGameStrict(id);
  expect(await lockState).toEqual({
    held: [{ name: GAME_KEY_PREFIX + id, mode: "exclusive" }],
    pending: [{ name: GAME_KEY_PREFIX + id, mode: "shared" }],
  });
  expect(await reading).toBeNull();
});

it("refuses a primary read followed by history from a conceded game", async () => {
  const id = "retired-during-resume";
  await seed(id);
  const saved = await loadGameStrict(id);
  expect(saved).toMatchObject({ turn_number: 3 });
  await markConceded(id);
  await clearGameStrict(id);
  expect(await loadCheckpoints(id).then(() => "installed", () => "stopped")).toBe("stopped");
});

it("keeps the discard pending if retirement storage fails and rejects a stale writer after retry", async () => {
  const id = "retirement-failure";
  const existing = await seed(id);
  const put = IDBObjectStore.prototype.put;
  const interrupted = vi.spyOn(IDBObjectStore.prototype, "put").mockImplementationOnce(function (this: IDBObjectStore, value, key) {
    const request = put.call(this, value, key);
    request.onsuccess = () => this.transaction.abort();
    return request;
  });
  await markConceded(id);
  const failed = await clearGameStrict(id).then(() => false, () => true);
  expect(failed).toBe(true);
  expect(needsDiscard(id)).toBe(true);
  expect(await getMany(keys(id), getGameStore())).toEqual(existing);
  interrupted.mockRestore();
  await clearGameStrict(id);
  expect(needsDiscard(id)).toBe(false);
  expect(await saveOwnedLocalGame(id, buildGameState(), () => true)).toBe(false);
  expect(await getMany(keys(id), getGameStore())).toEqual([undefined, undefined, undefined]);
});
