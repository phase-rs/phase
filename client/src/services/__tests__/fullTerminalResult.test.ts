import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

import { del as idbDel, get as idbGet, set as idbSet } from "idb-keyval";
import {
  clearFullTerminalDelivery,
  commitFullTerminalDelivery,
  isValidFinalView,
  isValidFullTerminalDelivery,
  loadFullTerminalDelivery,
  replaceFullTerminalDelivery,
  type FullTerminalDelivery,
} from "../fullTerminalResult";
import { p2pFinalStateCommitment } from "../p2pTerminalResult";
import type { GameState, StackEntry } from "../../adapter/types";

const finalViewJsonTemplate = readFileSync(
  resolve(process.cwd(), "../fixtures/full-terminal-final-view.template.json"),
  "utf8",
).trim();
const finalView = JSON.parse(finalViewJsonTemplate) as GameState;

/** A spell entry shaped exactly as the stack renderer consumes it. */
const terminalStackEntry: StackEntry = {
  id: 10,
  source_id: 10,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 101 } },
};

const delivery: FullTerminalDelivery = {
  key: { game_code: "TERM01", generation: 3 },
  terminalRevision: 8,
  deliveryId: "delivery-0",
  credential: "credential-0",
  display: { winner: 1, reason: "Match conceded" },
  finalView,
};

/** The endpoint the rows below retain `delivery` from, and the record it is bound to there. */
const ENDPOINT = "wss://native.example/ws";
const BOUND_NAME = 'phase-full-terminal-endpoint:["wss://native.example/ws","TERM01",3]';
const bound = (value: FullTerminalDelivery) => ({ endpoint: ENDPOINT, delivery: value });

describe("full terminal result persistence", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("commits a first delivery and loads it from the isolated namespace", async () => {
    expect(await commitFullTerminalDelivery(ENDPOINT, delivery)).toBe(true);
    expect(idbSet).toHaveBeenCalledWith(
      BOUND_NAME,
      bound(delivery),
      expect.anything(),
    );

    vi.mocked(idbGet).mockResolvedValueOnce(bound(delivery));
    await expect(loadFullTerminalDelivery(ENDPOINT, delivery.key)).resolves.toEqual(delivery);
  });

  it("requires an explicit replacement for a changed delivery tuple", async () => {
    vi.mocked(idbGet).mockResolvedValueOnce(bound(delivery));
    expect(
      await commitFullTerminalDelivery(ENDPOINT, { ...delivery, deliveryId: "delivery-1" }),
    ).toBe(false);
    expect(idbSet).not.toHaveBeenCalled();

    expect(
      await replaceFullTerminalDelivery(ENDPOINT, { ...delivery, deliveryId: "delivery-1" }),
    ).toBe(true);
    expect(idbSet).toHaveBeenCalledWith(
      BOUND_NAME,
      { endpoint: ENDPOINT, delivery: expect.objectContaining({ deliveryId: "delivery-1" }) },
      expect.anything(),
    );
  });

  it("does not revive a legacy snapshot as a terminal delivery", async () => {
    const legacySnapshot = { waiting_for: { type: "GameOver" }, players: [] };
    vi.mocked(idbGet).mockResolvedValueOnce(legacySnapshot);

    expect(isValidFullTerminalDelivery(legacySnapshot)).toBe(false);
    expect(isValidFullTerminalDelivery({ ...delivery, finalView: {} as never })).toBe(false);
    expect(isValidFinalView({})).toBe(false);
    // The result screen labels players; a view without typed player records
    // cannot be retained, acknowledged, or installed.
    expect(isValidFinalView({ players: [], objects: {} })).toBe(false);
    expect(isValidFinalView({
      players: [{ id: 0, life: "20" }],
      objects: {},
      battlefield: [],
      stack: [],
      exile: [],
      turn_number: 1,
      active_player: 0,
      priority_player: 0,
      phase: "PreCombatMain",
      waiting_for: { type: "GameOver" },
    })).toBe(false);
    expect(isValidFinalView({
      players: [{ id: 0, life: 20, is_eliminated: false }, { id: 1, life: 0, is_eliminated: true }],
      objects: {},
      battlefield: [],
      stack: [],
      exile: [],
      turn_number: 12,
      active_player: 0,
      priority_player: 0,
      phase: "PreCombatMain",
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    })).toBe(true);
    expect(isValidFinalView({
      players: [{ id: 0, life: 20, is_eliminated: false }, { id: 1, life: 0, is_eliminated: true }],
      objects: {},
      battlefield: [1],
      stack: [terminalStackEntry],
      exile: [2],
      turn_number: 12,
      active_player: 0,
      priority_player: 0,
      phase: "PreCombatMain",
      waiting_for: { type: "GameOver", data: { winner: 0 } },
    })).toBe(true);
    // Malformed nested entries across stack, battlefield, and exile are rejected.
    expect(isValidFinalView({
      ...finalView,
      stack: [null],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      stack: [{}],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      stack: [{ id: "not-a-number" }],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      battlefield: [null],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      exile: ["bad-id"],
    })).toBe(false);
    // The board switches on `kind` and dereferences its payload, so an entry
    // carrying only an identity cannot be retained, acknowledged, or rendered.
    expect(isValidFinalView({
      ...finalView,
      stack: [{ id: 10 }],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      stack: [{ id: 10, source_id: 10, controller: 0 }],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      stack: [{ ...terminalStackEntry, kind: { type: "Spell", data: {} } }],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      stack: [{
        ...terminalStackEntry,
        kind: { type: "TriggeredAbility", data: { source_id: 10 } },
      }],
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      stack: [{
        ...terminalStackEntry,
        kind: { type: "TriggeredAbility", data: { source_id: 10, ability: { targets: [] } } },
      }],
    })).toBe(true);
    // Regression for GH #9086: Rust serializes leaf abilities with `sub_ability: null`
    // (since `ResolvedAbility.sub_ability` has `#[serde(default)]` without
    // `skip_serializing_if`). The admission guard must accept `null` as well as
    // `undefined` for `sub_ability` and `else_ability`.
    expect(isValidFinalView({
      ...finalView,
      stack: [{
        ...terminalStackEntry,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 10, ability: { targets: [], sub_ability: null } },
        },
      }],
    })).toBe(true);
    // Nested chain ending in null should also be accepted.
    expect(isValidFinalView({
      ...finalView,
      stack: [{
        ...terminalStackEntry,
        kind: {
          type: "TriggeredAbility",
          data: {
            source_id: 10,
            ability: {
              targets: [],
              sub_ability: { targets: [], sub_ability: null },
            },
          },
        },
      }],
    })).toBe(true);
    // `else_ability: null` should also be accepted for consistency.
    expect(isValidFinalView({
      ...finalView,
      stack: [{
        ...terminalStackEntry,
        kind: {
          type: "TriggeredAbility",
          data: {
            source_id: 10,
            ability: { targets: [], else_ability: null },
          },
        },
      }],
    })).toBe(true);
    expect(isValidFinalView({
      ...finalView,
      stack: [{ ...terminalStackEntry, kind: { type: "UnknownKind", data: {} } }],
    })).toBe(false);
    // A mid-resolution entry is the same renderable type and gets the same guard.
    expect(isValidFinalView({
      ...finalView,
      resolving_stack_entry: { id: 10 },
    })).toBe(false);
    expect(isValidFinalView({
      ...finalView,
      resolving_stack_entry: terminalStackEntry,
    })).toBe(true);
    expect(isValidFinalView(finalView)).toBe(true);
    expect(isValidFullTerminalDelivery({
      ...delivery,
      finalView: { ...finalView, players: [{ id: 0, life: "12" }] } as never,
    })).toBe(false);
    expect(isValidFullTerminalDelivery({
      ...delivery,
      finalView: { ...finalView, stack: [null] } as never,
    })).toBe(false);
    await expect(loadFullTerminalDelivery(ENDPOINT, delivery.key)).resolves.toBeNull();
    await expect(commitFullTerminalDelivery(ENDPOINT, legacySnapshot as never)).resolves.toBe(false);
  });

  it("retains the local final view when an acknowledged server read omits its payload", async () => {
    vi.mocked(idbGet).mockResolvedValueOnce(bound(delivery));
    const afterAck: FullTerminalDelivery = { ...delivery };
    delete afterAck.finalView;

    expect(await replaceFullTerminalDelivery(ENDPOINT, afterAck)).toBe(true);
    expect(idbSet).toHaveBeenCalledWith(
      BOUND_NAME,
      { endpoint: ENDPOINT, delivery: expect.objectContaining({ finalView, deliveryId: delivery.deliveryId }) },
      expect.anything(),
    );
  });

  it("preserves the P2P final-state commitment through terminal JSON recovery", async () => {
    const recoveredFinalView = JSON.parse(finalViewJsonTemplate) as GameState;
    expect(recoveredFinalView).toEqual(finalView);
    await expect(p2pFinalStateCommitment(recoveredFinalView)).resolves.toBe(
      await p2pFinalStateCommitment(finalView),
    );
  });
});

describe("full terminal results bound to the endpoint that issued them", () => {
  /** The store's records, by name: the rows read and write through the real names. */
  const records = new Map<string, unknown>();
  const A = "wss://a.example/ws";
  const B = "wss://b.example/ws";
  const fromA: FullTerminalDelivery = { ...delivery, deliveryId: "delivery-a", credential: "credential-a" };
  const fromB: FullTerminalDelivery = { ...delivery, deliveryId: "delivery-b", credential: "credential-b" };

  beforeEach(() => {
    vi.clearAllMocks();
    records.clear();
    vi.mocked(idbGet).mockImplementation(async (name) => records.get(name as string));
    vi.mocked(idbSet).mockImplementation(async (name, value) => {
      records.set(name as string, value);
    });
    vi.mocked(idbDel).mockImplementation(async (name) => {
      records.delete(name as string);
    });
  });

  afterEach(() => {
    vi.mocked(idbGet).mockReset().mockResolvedValue(undefined);
    vi.mocked(idbSet).mockReset().mockResolvedValue(undefined);
    vi.mocked(idbDel).mockReset().mockResolvedValue(undefined);
  });

  it("keeps two endpoints' deliveries under one key apart", async () => {
    expect(await commitFullTerminalDelivery(A, fromA)).toBe(true);
    expect(await commitFullTerminalDelivery(B, fromB)).toBe(true);
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toEqual(fromA);
    await expect(loadFullTerminalDelivery(B, delivery.key)).resolves.toEqual(fromB);

    const refreshedB: FullTerminalDelivery = { ...fromB, deliveryId: "delivery-b2", credential: "credential-b2" };
    expect(await replaceFullTerminalDelivery(B, refreshedB)).toBe(true);
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toEqual(fromA);
    await expect(loadFullTerminalDelivery(B, delivery.key)).resolves.toEqual(refreshedB);
    // Equal deliveries stay idempotent per endpoint; a different one there needs the replacement.
    expect(await commitFullTerminalDelivery(A, fromA)).toBe(true);
    expect(await commitFullTerminalDelivery(A, fromB)).toBe(false);
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toEqual(fromA);
  });

  it("never returns a delivery saved without its endpoint, and leaves it stored", async () => {
    const legacyName = "phase-full-terminal:TERM01:3";
    records.set(legacyName, delivery);

    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toBeNull();

    // Reach: the endpoint's own record is written and read beside it.
    expect(await commitFullTerminalDelivery(A, fromA)).toBe(true);
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toEqual(fromA);
    expect(await replaceFullTerminalDelivery(A, fromA)).toBe(true);
    await clearFullTerminalDelivery(A, delivery.key);
    expect(idbDel).toHaveBeenCalledOnce();
    expect(idbDel).not.toHaveBeenCalledWith(legacyName, expect.anything());
    expect(records.get(legacyName)).toBe(delivery);
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toBeNull();
  });

  it("names each endpoint and key with its own record", async () => {
    const pairs = [
      [["wss://h.example/p:A", { game_code: "B", generation: 1 }], ["wss://h.example/p", { game_code: "A:B", generation: 1 }]],
      [["native:A", { game_code: "B", generation: 1 }], ["native", { game_code: "A:B", generation: 1 }]],
    ] as const;
    for (const [[firstEndpoint, firstKey], [secondEndpoint, secondKey]] of pairs) {
      const first: FullTerminalDelivery = { ...fromA, key: firstKey };
      const second: FullTerminalDelivery = { ...fromB, key: secondKey };
      expect(await commitFullTerminalDelivery(firstEndpoint, first)).toBe(true);
      expect(await commitFullTerminalDelivery(secondEndpoint, second)).toBe(true);
      await expect(loadFullTerminalDelivery(firstEndpoint, firstKey)).resolves.toEqual(first);
      await expect(loadFullTerminalDelivery(secondEndpoint, secondKey)).resolves.toEqual(second);
    }
    // The record's name: the endpoint's stored form, the game code and the generation.
    expect(await commitFullTerminalDelivery(ENDPOINT, delivery)).toBe(true);
    expect(records.get(BOUND_NAME)).toEqual(bound(delivery));
  });

  it("stores a ws address in its parsed form and any other address as given", async () => {
    expect(await commitFullTerminalDelivery("WSS://Native.Example:443/ws", delivery)).toBe(true);
    await expect(loadFullTerminalDelivery("wss://native.example/ws", delivery.key)).resolves.toEqual(delivery);
    await expect(loadFullTerminalDelivery("wss://native.example/other", delivery.key)).resolves.toBeNull();
    await expect(loadFullTerminalDelivery("wss://native.example/ws?x=1", delivery.key)).resolves.toBeNull();

    const localKey = { game_code: "LOCAL1", generation: 2 };
    const local: FullTerminalDelivery = { ...fromA, key: localKey };
    expect(await commitFullTerminalDelivery("native-engine", local)).toBe(true);
    await expect(loadFullTerminalDelivery("native-engine", localKey)).resolves.toEqual(local);
    await expect(loadFullTerminalDelivery("Native-Engine", localKey)).resolves.toBeNull();
  });

  it("binds nothing to an empty address", async () => {
    expect(await commitFullTerminalDelivery("", delivery)).toBe(false);
    expect(idbSet).not.toHaveBeenCalled();
    await expect(loadFullTerminalDelivery("", delivery.key)).resolves.toBeNull();

    // Reach: the same delivery is retained at an endpoint.
    expect(await commitFullTerminalDelivery(A, delivery)).toBe(true);
    expect(idbSet).toHaveBeenCalledOnce();
  });

  it("never returns a record whose stored endpoint is another", async () => {
    const nameAtA = 'phase-full-terminal-endpoint:["wss://a.example/ws","TERM01",3]';
    records.set(nameAtA, { endpoint: B, delivery });
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toBeNull();

    // Reach: the same record names A once its stored endpoint is A.
    records.set(nameAtA, { endpoint: A, delivery });
    await expect(loadFullTerminalDelivery(A, delivery.key)).resolves.toEqual(delivery);
  });
});
