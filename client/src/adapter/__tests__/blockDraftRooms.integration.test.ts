import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import initEngine, * as engine from "@wasm/engine";

// The compiled `blockDraftRooms` export, called directly. The bridge decodes the
// capacity only; the arithmetic is `engine::game::combat::block_draft_rooms`.
beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await initEngine({ module_or_path: await WebAssembly.compile(bytes) });
}, 300_000);

describe("blockDraftRooms through the real WASM export", () => {
  it("answers the rooms for each published capacity (Grizzly Bears, Foriysian Brigade, Palace Guard)", () => {
    expect([...engine.blockDraftRooms(1, 3)]).toEqual([1]);
    expect([...engine.blockDraftRooms(2, 3)]).toEqual([2, 1]);
    expect([...engine.blockDraftRooms(null, 3)]).toEqual([3, 2, 1]);
  });

  it("grants no room when the capacity row is absent or not a count", () => {
    expect([...engine.blockDraftRooms(undefined, 3)]).toEqual([]);
    expect([...engine.blockDraftRooms("any", 3)]).toEqual([]);
    expect([...engine.blockDraftRooms(-1, 3)]).toEqual([]);
  });
});
