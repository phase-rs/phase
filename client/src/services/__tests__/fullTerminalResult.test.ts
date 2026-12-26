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
  type FullTerminalRecipient,
} from "../fullTerminalResult";
import { p2pFinalStateCommitment } from "../p2pTerminalResult";
import { normalizeTerminalFinalView } from "../terminalView";
import type { GameState, StackEntry } from "../../adapter/types";
import { getKeywordRows } from "../../viewmodel/keywordRows";

const finalViewJsonTemplate = readFileSync(
  resolve(process.cwd(), "../fixtures/full-terminal-final-view.template.json"),
  "utf8",
).trim();
const finalView = JSON.parse(finalViewJsonTemplate) as GameState;

describe("terminal view compatibility", () => {
  it("keeps the historical marker and preview rows separate, with no attributed keyword origins", () => {
    // The same Wind Drake as the pre-cutover fixture, with an extra preview
    // keyword and a parameterized badge whose payload has a different key order.
    const ward = { Ward: { type: "Mana", data: { type: "Cost", generic: 2, shards: [] } } };
    const rawWard = { Ward: { data: { shards: [], generic: 2, type: "Cost" }, type: "Mana" } };
    const derived = {
      ...finalView.derived,
      keyword_lists: undefined,
      keyword_markers: undefined,
      battlefield_keyword_badges: { 5: ["Flying", ward, null, { Ward: null }] },
      cant_be_blocked: [5],
      temporary_cant_be_blocked: { 5: null },
    };
    const old = {
      ...finalView,
      objects: {
        ...finalView.objects,
        5: { ...finalView.objects[5], keywords: ["Flying", rawWard, "Flash"] },
      },
      derived: JSON.parse(JSON.stringify(derived)) as typeof derived,
    } satisfies GameState;

    const view = normalizeTerminalFinalView(old);
    expect(getKeywordRows(view.derived, 5)).toEqual([
      { keyword: "Flying", origin: { kind: "unknown" } },
      { keyword: ward, origin: { kind: "unknown" } },
    ]);
    expect(getKeywordRows(view.derived, 5, "preview_only_keywords")).toEqual([
      { keyword: "Flash", origin: { kind: "unknown" } },
    ]);
    expect(view.derived?.battlefield_statuses?.[5]).toEqual([{ kind: "cant_be_blocked" }]);
    expect(view.derived?.turn).toBe(old.derived.turn);
    expect(old.derived.battlefield_keyword_badges[5][0]).toBe("Flying");
    expect(normalizeTerminalFinalView(view)).toBe(view);
    expect(normalizeTerminalFinalView(finalView)).toBe(finalView);
  });

  it.each([
    { faceDown: false, partner: { kind: "paired", partner_name: "Grizzly Bears" } },
    { faceDown: true, partner: { kind: "paired" } },
  ])("names a soulbond partner only while its face is up (face down: $faceDown)", ({ faceDown, partner }) => {
    const [paladin, bears] = [5, 6];
    const object = { ...finalView.objects[5], keywords: [] };
    const old = {
      ...finalView,
      battlefield: [paladin, bears],
      objects: {
        ...finalView.objects,
        [paladin]: { ...object, name: "Silverblade Paladin", paired_with: bears },
        // The filtered view of a face-down permanent has no name of its own.
        [bears]: { ...object, id: bears, name: faceDown ? "Hidden Card" : "Grizzly Bears", face_down: faceDown, paired_with: paladin },
      },
      derived: { turn: finalView.derived?.turn, battlefield_keyword_badges: {} },
    } as GameState;
    expect(normalizeTerminalFinalView(old).derived?.battlefield_statuses).toEqual({
      [paladin]: [partner],
      [bears]: [{ kind: "paired", partner_name: "Silverblade Paladin" }],
    });
  });

  it("recovers explicit status facts but does not use a nonpublic source or add a map-only unblockable badge", () => {
    const object = finalView.objects[5];
    const derived = {
      turn: finalView.derived?.turn,
      battlefield_keyword_badges: { 5: false },
      cant_be_blocked: [5, 6, 8],
      temporary_cant_be_blocked: { 5: 7, 6: 2, 7: 5, 8: 6 },
    };
    const old: GameState = {
      ...finalView,
      battlefield: [5, 6, 7, 8],
      ring_bearer: { 0: 5 },
      objects: {
        ...finalView.objects,
        5: {
          ...object, keywords: [], goaded_by: [1], is_suspected: true,
          paired_with: 6, class_level: 2,
        },
        6: {
          ...object, id: 6, keywords: [], name: "", face_down: true,
          phase_status: { status: "PhasedOut", cause: "Directly" },
          paired_with: 5, class_level: 3, case_state: { is_solved: true, solve_condition: null },
        },
        7: { ...object, id: 7, keywords: [], case_state: { is_solved: true, solve_condition: null } },
        8: { ...object, id: 8, keywords: [] },
      },
      derived,
    };
    expect(normalizeTerminalFinalView(old).derived?.battlefield_statuses).toEqual({
      5: [
        { kind: "goaded", players: [1] }, { kind: "suspected" }, { kind: "ring_bearer" },
        { kind: "cant_be_blocked", source_name: "Wind Drake" }, { kind: "paired" }, { kind: "class_level", level: 2 },
      ],
      6: [{ kind: "phased_out" }, { kind: "cant_be_blocked" }, { kind: "paired", partner_name: "Wind Drake" }],
      7: [{ kind: "solved" }],
      8: [{ kind: "cant_be_blocked" }],
    });
  });
});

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

/** The endpoint and recipient the rows below retain `delivery` for, and the record it is bound to there. */
const ENDPOINT = "wss://native.example/ws";
const RECIPIENT: FullTerminalRecipient = { endpoint: ENDPOINT, playerToken: "token-a" };
const BOUND_NAME = 'phase-full-terminal-recipient:["wss://native.example/ws","token-a","TERM01",3]';
const bound = (value: FullTerminalDelivery) => ({ endpoint: ENDPOINT, recipient: "token-a", delivery: value });

describe("full terminal result persistence", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("commits a first delivery and loads it from the isolated namespace", async () => {
    expect(await commitFullTerminalDelivery(RECIPIENT, delivery)).toBe(true);
    expect(idbSet).toHaveBeenCalledWith(
      BOUND_NAME,
      bound(delivery),
      expect.anything(),
    );

    vi.mocked(idbGet).mockResolvedValueOnce(bound(delivery));
    await expect(loadFullTerminalDelivery(RECIPIENT, delivery.key)).resolves.toEqual(delivery);
  });

  it("requires an explicit replacement for a changed delivery tuple", async () => {
    vi.mocked(idbGet).mockResolvedValueOnce(bound(delivery));
    expect(
      await commitFullTerminalDelivery(RECIPIENT, { ...delivery, deliveryId: "delivery-1" }),
    ).toBe(false);
    expect(idbSet).not.toHaveBeenCalled();

    expect(
      await replaceFullTerminalDelivery(RECIPIENT, { ...delivery, deliveryId: "delivery-1" }),
    ).toBe(true);
    expect(idbSet).toHaveBeenCalledWith(
      BOUND_NAME,
      { endpoint: ENDPOINT, recipient: "token-a", delivery: expect.objectContaining({ deliveryId: "delivery-1" }) },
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
    await expect(loadFullTerminalDelivery(RECIPIENT, delivery.key)).resolves.toBeNull();
    await expect(commitFullTerminalDelivery(RECIPIENT, legacySnapshot as never)).resolves.toBe(false);
  });

  it("retains the local final view when an acknowledged server read omits its payload", async () => {
    vi.mocked(idbGet).mockResolvedValueOnce(bound(delivery));
    const afterAck: FullTerminalDelivery = { ...delivery };
    delete afterAck.finalView;

    expect(await replaceFullTerminalDelivery(RECIPIENT, afterAck)).toBe(true);
    expect(idbSet).toHaveBeenCalledWith(
      BOUND_NAME,
      {
        endpoint: ENDPOINT,
        recipient: "token-a",
        delivery: expect.objectContaining({ finalView, deliveryId: delivery.deliveryId }),
      },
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

describe("full terminal results bound to the endpoint and recipient that issued and received them", () => {
  /** The store's records, by name: the rows read and write through the real names. */
  const records = new Map<string, unknown>();
  const A = "wss://a.example/ws";
  const B = "wss://b.example/ws";
  /** One seat's recipient at an endpoint. */
  const at = (endpoint: string, playerToken = "token-a"): FullTerminalRecipient => ({ endpoint, playerToken });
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
    expect(await commitFullTerminalDelivery(at(A), fromA)).toBe(true);
    expect(await commitFullTerminalDelivery(at(B), fromB)).toBe(true);
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toEqual(fromA);
    await expect(loadFullTerminalDelivery(at(B), delivery.key)).resolves.toEqual(fromB);

    const refreshedB: FullTerminalDelivery = { ...fromB, deliveryId: "delivery-b2", credential: "credential-b2" };
    expect(await replaceFullTerminalDelivery(at(B), refreshedB)).toBe(true);
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toEqual(fromA);
    await expect(loadFullTerminalDelivery(at(B), delivery.key)).resolves.toEqual(refreshedB);
    // Equal deliveries stay idempotent per endpoint; a different one there needs the replacement.
    expect(await commitFullTerminalDelivery(at(A), fromA)).toBe(true);
    expect(await commitFullTerminalDelivery(at(A), fromB)).toBe(false);
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toEqual(fromA);
  });

  it("keeps two recipients' deliveries under one endpoint and key apart", async () => {
    const seatA = at(A, "token-a");
    const seatB = at(A, "token-b");
    expect(await commitFullTerminalDelivery(seatA, fromA)).toBe(true);
    expect(await commitFullTerminalDelivery(seatB, fromB)).toBe(true);
    await expect(loadFullTerminalDelivery(seatA, delivery.key)).resolves.toEqual(fromA);
    await expect(loadFullTerminalDelivery(seatB, delivery.key)).resolves.toEqual(fromB);

    const refreshedB: FullTerminalDelivery = { ...fromB, deliveryId: "delivery-b2", credential: "credential-b2" };
    expect(await replaceFullTerminalDelivery(seatB, refreshedB)).toBe(true);
    await expect(loadFullTerminalDelivery(seatA, delivery.key)).resolves.toEqual(fromA);
    await expect(loadFullTerminalDelivery(seatB, delivery.key)).resolves.toEqual(refreshedB);
    // Equal deliveries stay idempotent per recipient; a different one there needs the replacement.
    expect(await commitFullTerminalDelivery(seatA, fromA)).toBe(true);
    expect(await commitFullTerminalDelivery(seatA, fromB)).toBe(false);
    await expect(loadFullTerminalDelivery(seatA, delivery.key)).resolves.toEqual(fromA);
  });

  it("never returns a delivery saved in an earlier form, and leaves it stored", async () => {
    const withoutEndpoint = "phase-full-terminal:TERM01:3";
    const withoutRecipient = 'phase-full-terminal-endpoint:["wss://a.example/ws","TERM01",3]';
    const endpointOnly = { endpoint: A, delivery };
    records.set(withoutEndpoint, delivery);
    records.set(withoutRecipient, endpointOnly);

    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toBeNull();
    await expect(loadFullTerminalDelivery(at(A, "token-b"), delivery.key)).resolves.toBeNull();

    // Reach: the recipient's own record is written and read beside them.
    expect(await commitFullTerminalDelivery(at(A), fromA)).toBe(true);
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toEqual(fromA);
    expect(await replaceFullTerminalDelivery(at(A), fromA)).toBe(true);
    await clearFullTerminalDelivery(at(A), delivery.key);
    expect(idbDel).toHaveBeenCalledOnce();
    expect(idbDel).not.toHaveBeenCalledWith(withoutEndpoint, expect.anything());
    expect(idbDel).not.toHaveBeenCalledWith(withoutRecipient, expect.anything());
    expect(records.get(withoutEndpoint)).toBe(delivery);
    expect(records.get(withoutRecipient)).toBe(endpointOnly);
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toBeNull();
  });

  it("names each endpoint, recipient and key with its own record", async () => {
    const pairs = [
      [[at("wss://h.example/p:A"), { game_code: "B", generation: 1 }], [at("wss://h.example/p"), { game_code: "A:B", generation: 1 }]],
      [[at("native:A"), { game_code: "B", generation: 1 }], [at("native"), { game_code: "A:B", generation: 1 }]],
      [[at("native", "t:A"), { game_code: "B", generation: 1 }], [at("native", "t"), { game_code: "A:B", generation: 1 }]],
      [[at("native:t", "A"), { game_code: "B", generation: 2 }], [at("native", "t:A"), { game_code: "B", generation: 2 }]],
    ] as const;
    for (const [[firstRecipient, firstKey], [secondRecipient, secondKey]] of pairs) {
      const first: FullTerminalDelivery = { ...fromA, key: firstKey };
      const second: FullTerminalDelivery = { ...fromB, key: secondKey };
      expect(await commitFullTerminalDelivery(firstRecipient, first)).toBe(true);
      expect(await commitFullTerminalDelivery(secondRecipient, second)).toBe(true);
      await expect(loadFullTerminalDelivery(firstRecipient, firstKey)).resolves.toEqual(first);
      await expect(loadFullTerminalDelivery(secondRecipient, secondKey)).resolves.toEqual(second);
    }
    // The record's name: the endpoint's stored form, the recipient's token, the game code and the generation.
    expect(await commitFullTerminalDelivery(RECIPIENT, delivery)).toBe(true);
    expect(idbSet).toHaveBeenLastCalledWith(BOUND_NAME, bound(delivery), expect.anything());
    expect(records.get(BOUND_NAME)).toEqual(bound(delivery));
  });

  it("stores a ws address in its parsed form and any other address as given", async () => {
    expect(await commitFullTerminalDelivery(at("WSS://Native.Example:443/ws"), delivery)).toBe(true);
    await expect(loadFullTerminalDelivery(at("wss://native.example/ws"), delivery.key)).resolves.toEqual(delivery);
    await expect(loadFullTerminalDelivery(at("wss://native.example/other"), delivery.key)).resolves.toBeNull();
    await expect(loadFullTerminalDelivery(at("wss://native.example/ws?x=1"), delivery.key)).resolves.toBeNull();

    const localKey = { game_code: "LOCAL1", generation: 2 };
    const local: FullTerminalDelivery = { ...fromA, key: localKey };
    expect(await commitFullTerminalDelivery(at("native-engine"), local)).toBe(true);
    await expect(loadFullTerminalDelivery(at("native-engine"), localKey)).resolves.toEqual(local);
    await expect(loadFullTerminalDelivery(at("Native-Engine"), localKey)).resolves.toBeNull();
  });

  it("binds nothing to an empty address or an empty token", async () => {
    expect(await commitFullTerminalDelivery(at(""), delivery)).toBe(false);
    expect(await commitFullTerminalDelivery(at(A, ""), delivery)).toBe(false);
    expect(idbSet).not.toHaveBeenCalled();
    await expect(loadFullTerminalDelivery(at(""), delivery.key)).resolves.toBeNull();
    await expect(loadFullTerminalDelivery(at(A, ""), delivery.key)).resolves.toBeNull();

    // Reach: the same delivery is retained for a recipient at an endpoint.
    expect(await commitFullTerminalDelivery(at(A), delivery)).toBe(true);
    expect(idbSet).toHaveBeenCalledOnce();
  });

  it("never returns a record whose stored endpoint or recipient is another", async () => {
    const nameAtA = 'phase-full-terminal-recipient:["wss://a.example/ws","token-a","TERM01",3]';
    records.set(nameAtA, { endpoint: B, recipient: "token-a", delivery });
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toBeNull();
    records.set(nameAtA, { endpoint: A, recipient: "token-b", delivery });
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toBeNull();

    // Reach: the same record loads once its stored endpoint is A and its recipient "token-a".
    records.set(nameAtA, { endpoint: A, recipient: "token-a", delivery });
    await expect(loadFullTerminalDelivery(at(A), delivery.key)).resolves.toEqual(delivery);
  });
});
