import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import initDraft, { resolve_deck_registration } from "@wasm/draft";

import type { DraftRegistrationRequest } from "../draft-adapter";
import { resolveDeckRegistrationFake } from "../../test/helpers/draftWorkspaceEngineFake";

/**
 * The deck registration is the draft engine's
 * (`draft_core::workspace::resolve_deck_registration`). Unit tests run without
 * WASM and use a contract-faithful fake, so this pins the fake to the real
 * engine on the cases those tests rely on: both routes, a drafted twin of an
 * added basic, staged-free main decks, a names-only host's bare names and an
 * interleaved pool.
 */
const POOL = [
  { instance_id: "forest-d", name: "Forest" },
  { instance_id: "bear-1", name: "Bear" },
  { instance_id: "twin-1", name: "Twin" },
  { instance_id: "bear-2", name: "Bear" },
  { instance_id: "twin-2", name: "Twin" },
];

const CASES: Array<[string, DraftRegistrationRequest]> = [
  ["a workspace on the names route", {
    route: "names",
    pool: POOL,
    main_deck: [
      { kind: "drafted", instance_id: "bear-1" },
      { kind: "added", instance_id: "added-forest", name: "Forest" },
      { kind: "added", instance_id: "added-island", name: "Island" },
    ],
  }],
  ["the same workspace on the exact-copy route", {
    route: "exact-copies",
    pool: POOL,
    main_deck: [
      { kind: "drafted", instance_id: "bear-1" },
      { kind: "added", instance_id: "added-forest", name: "Forest" },
      { kind: "added", instance_id: "added-island", name: "Island" },
    ],
  }],
  ["a names-only host's bare names", {
    route: "names",
    pool: POOL,
    main_deck: [{ kind: "named", name: "Twin" }, { kind: "named", name: "Forest" }, { kind: "named", name: "Plains" }],
  }],
  ["a name whose first copy is registered", {
    route: "names",
    pool: [
      { instance_id: "forest-1", name: "Forest" },
      { instance_id: "island-1", name: "Island" },
      { instance_id: "forest-2", name: "Forest" },
    ],
    main_deck: [{ kind: "named", name: "Forest" }],
  }],
  ["a drafted Forest in the Deck beside an added one", {
    route: "names",
    pool: POOL,
    main_deck: [
      { kind: "drafted", instance_id: "forest-d" },
      { kind: "added", instance_id: "added-forest", name: "Forest" },
    ],
  }],
];

describe("the deck registration contract", () => {
  beforeAll(async () => {
    const wasm = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(wasm) });
  });

  it.each(CASES)("the fake answers %s as the engine does", (_label, request) => {
    expect(resolveDeckRegistrationFake(request)).toEqual(resolve_deck_registration(JSON.stringify(request)));
  });

  it("refuses a route it does not know", () => {
    expect(() => resolve_deck_registration(JSON.stringify({ route: "by-name", pool: [], main_deck: [] }))).toThrow();
  });
});
