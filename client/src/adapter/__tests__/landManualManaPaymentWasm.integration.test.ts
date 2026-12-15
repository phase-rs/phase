/**
 * Issue #11862 / PR #11896: a Manual land tap must keep its payment mode across
 * every live gameplay transport and reach the land's own mana-payment window in
 * the real engine.
 *
 * Witness: Overflowing Basin, Land, verbatim Oracle text "{1}, {T}: Add {G}{U}."
 * CR 602.2b + CR 601.2g: a Manual activation stops for the player to activate
 * mana abilities before its cost is paid, so a Manual Basin tap waits in
 * `ManaAbilityManaPayment` with the Basin untapped. An Auto tap pays its `{1}`
 * at once (here by tapping a Plains) and adds {G}{U}.
 *
 * The Basin record is the committed integration fixture
 * (`crates/engine/tests/fixtures/integration_cards/o.jsonl`, production parser
 * output), loaded through WASM `load_card_database`. Two boundaries are crossed:
 *   - the host seat's tap enters the engine through `serde_wasm_bindgen`
 *     (`WasmAdapter.submitAction`, main-thread fallback as in production when
 *     no Worker is available; desktop shares this path);
 *   - the guest seat's tap goes guest → P2P wire → host → WASM.
 *
 * Discrimination: if either boundary dropped `payment_mode`, the engine would
 * take Auto, tap the Plains for the `{1}` and return Priority with the Basin
 * tapped, so the window assertions fail. The paired Auto control proves the
 * assertions tell the two modes apart on the real engine.
 *
 * Run (from the repo root, after building the engines):
 *   ./scripts/build-wasm.sh wasm-dev   # (or the PowerShell equivalent)
 *   cd client && pnpm exec vitest run --config vitest.integration.config.ts \
 *     --coverage.enabled=false src/adapter/__tests__/landManualManaPaymentWasm.integration.test.ts
 * Run this file explicitly with the isolated Vitest config above. The hosted
 * `draft-match-wasm-proof` job uses an explicit list that omits this file.
 */
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import init, { clear_game_state } from "@wasm/engine";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import type { P2PMessage } from "../../network/protocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { P2PGuestAdapter, P2PHostAdapter } from "../p2p-adapter";
import type { GameAction, GameState, LegalActionsResult, ObjectId } from "../types";

/** A committed integration-fixture card record (production parser output). */
async function fixtureCard(key: string): Promise<unknown> {
  const path = resolve(
    __dirname,
    `../../../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`,
  );
  for (const line of (await readFile(path, "utf8")).split("\n")) {
    if (line.length === 0) continue;
    const record = JSON.parse(line) as { key: string; card: unknown };
    if (record.key === key) return record.card;
  }
  throw new Error(`no fixture record for ${key}`);
}

function basicLand(name: string, subtype: string, oracleId: string) {
  return {
    name,
    scryfall_oracle_id: oracleId,
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [subtype] },
    keywords: [],
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
  };
}

const plains = basicLand("Plains", "Plains", "land-manual-mana-plains");

// Ten cards, five of each: any opening seven holds at least two Basins and two
// Plains, so both seats can play a Basin and then a Plains on every seed.
const deck = {
  main_deck: [...Array<string>(5).fill("Overflowing Basin"), ...Array<string>(5).fill("Plains")],
  sideboard: [],
  commander: [],
};

class LinkedConnection extends FakeDataConnection {
  readonly peer = "phase-land-manual-mana-test";
  other?: LinkedConnection;

  override send(bytes: unknown) {
    super.send(bytes);
    void this.other?.simulateData(bytes);
  }

  protected override onDecodedSend(_message: P2PMessage) {
    // The other production PeerSession answers keep-alive frames.
  }
}

function connectPair(accept: (connection: TransportConnection) => void) {
  const host = new LinkedConnection();
  const guest = new LinkedConnection();
  host.other = guest;
  guest.other = host;
  accept(host as unknown as TransportConnection);
  return { host, guest };
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  const module = await WebAssembly.compile(bytes);
  expect((await init({ module_or_path: module })).memory).toBeInstanceOf(WebAssembly.Memory);
}, 60_000);

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  clear_game_state();
});

/** `seat`'s battlefield object named `name`, if any. */
function ownedOnField(state: GameState, seat: number, name: string): ObjectId | undefined {
  for (const [id, object] of Object.entries(state.objects)) {
    if (object.name === name && object.zone === "Battlefield" && object.controller === seat) {
      return Number(id);
    }
  }
  return undefined;
}

/** The engine-offered (Auto) tap row of `land`, as the engine sent it. */
function offeredLandTap(legal: LegalActionsResult, land: ObjectId): GameAction {
  const row = legal.legalActionsByObject?.[String(land)]?.find(
    (action) => action.type === "TapLandForMana",
  );
  if (!row) throw new Error(`no offered tap for ${land}`);
  const { interactionActionId: _id, ...action } = row;
  return action as GameAction;
}

/** The client's stamp (`client/src/game/castPaymentMode.ts`). */
function stampedManual(action: GameAction): GameAction {
  if (action.type !== "TapLandForMana") throw new Error(`not a land tap: ${action.type}`);
  return { ...action, data: { ...action.data, payment_mode: { type: "Manual" } } };
}

function windowSource(state: GameState): ObjectId | undefined {
  const waiting = state.waiting_for;
  if (waiting.type !== "ManaAbilityManaPayment") return undefined;
  return (waiting.data.pending_mana_ability as { source_id: ObjectId }).source_id;
}

it("carries a Manual Overflowing Basin tap into its payment window across the WASM and P2P boundaries", async () => {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  const basin = await fixtureCard("overflowing basin");
  const fetcher = vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json"
      ? new Response(JSON.stringify({ "overflowing basin": basin, plains }))
      : new Response(null, { status: 404 }),
  );
  vi.stubGlobal("fetch", fetcher);
  const peer = { id: "phase-land-manual-mana-host", destroyed: false, disconnected: false,
    on() { return this; }, off() { return this; }, destroy() {},
  } as unknown as TransportPeer;
  let accept!: (connection: TransportConnection) => void;
  const host = new P2PHostAdapter({ player: deck, opponent: deck }, peer, (handler) => {
    accept = handler;
    return () => {};
  }, 2, FORMAT_DEFAULTS.Freeform);
  let guest: P2PGuestAdapter | undefined;
  try {
    const joined = vi.fn();
    host.onEvent((event) => {
      if (event.type === "roomFull") joined();
    });
    await host.initialize();
    const link = connectPair(accept);
    guest = new P2PGuestAdapter({ player: deck }, peer, peer.id, link.guest as unknown as TransportConnection);
    await guest.initialize();
    await vi.waitFor(() => expect(joined).toHaveBeenCalled());
    const random = vi.spyOn(Math, "random").mockReturnValue(4910 / Number.MAX_SAFE_INTEGER);
    try {
      await host.initializeGame();
    } finally {
      random.mockRestore();
    }
    await guest.initializeGame();

    const submit = (seat: number, action: GameAction) =>
      seat === 0 ? host.submitAction(action, 0) : guest!.submitAction(action, 1);
    const legalFor = (seat: number) => (seat === 0 ? host.getLegalActions() : guest!.getLegalActions());
    // CR 400.2: each seat sees its own hand. Resolve a private hand action
    // against the acting seat's projection, not the host's redacted view.
    const stateOf = (seat = 0) => (seat === 0 ? host.getState() : guest!.getState());

    /** Answers every public prompt until `seat` holds priority in its own
     * precombat main phase with an empty stack. */
    const advanceToMainPhaseOf = async (seat: number) => {
      for (let i = 0; i < 200; i++) {
        const state = await stateOf();
        const waiting = state.waiting_for;
        if (waiting.type === "Priority") {
          if (
            waiting.data.player === seat && state.active_player === seat
            && state.phase === "PreCombatMain" && state.stack.length === 0
          ) {
            // The guest's action window arrives over the wire asynchronously: the
            // host's view can show the seat's priority before the guest has
            // decoded the state and refreshed its legal-action snapshot. Wait for
            // the guest's own view and offer for this window before reading it.
            if (seat === 1) {
              await vi.waitFor(async () => {
                const guestView = await guest!.getState();
                expect(guestView.waiting_for).toMatchObject({
                  type: "Priority",
                  data: { player: 1 },
                });
                expect(guestView.active_player).toBe(1);
                expect(guestView.phase).toBe("PreCombatMain");
                expect(guestView.stack.length).toBe(0);
                const offered = await guest!.getLegalActions();
                expect(offered.actions.length).toBeGreaterThan(0);
              });
            }
            return;
          }
          await submit(waiting.data.player, { type: "PassPriority" });
        } else if (waiting.type === "DeclareAttackers") {
          await submit(waiting.data.player, { type: "DeclareAttackers", data: { attacks: [] } });
        } else if (waiting.type === "DeclareBlockers") {
          await submit(waiting.data.player, { type: "DeclareBlockers", data: { assignments: [] } });
        } else if (waiting.type === "DiscardToHandSize") {
          await submit(waiting.data.player, {
            type: "SelectCards",
            data: { cards: waiting.data.cards.slice(0, waiting.data.count) },
          });
        } else {
          throw new Error(`unexpected prompt on the way to seat ${seat}'s main phase: ${waiting.type}`);
        }
      }
      throw new Error(`seat ${seat}'s main phase never came`);
    };

    const playLand = async (seat: number, name: string) => {
      const state = await stateOf(seat);
      const play = (await legalFor(seat)).actions.find(
        (action) => action.type === "PlayLand" && state.objects[action.data.object_id]?.name === name,
      );
      if (!play) throw new Error(`seat ${seat} cannot play ${name}`);
      await submit(seat, play);
      const placed = ownedOnField(await stateOf(seat), seat, name);
      if (placed === undefined) throw new Error(`seat ${seat}'s ${name} is not on the battlefield`);
      return placed;
    };

    const opening = await stateOf();
    if (opening.waiting_for.type !== "ChooseStartingPlayer") {
      throw new Error(`expected a starting-player choice, got ${opening.waiting_for.type}`);
    }
    await submit(opening.waiting_for.data.player, { type: "ChooseStartingPlayer", data: { player: 0 } });
    for (const seat of [0, 1]) {
      await submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
    }

    // Each seat plays a Basin on its first turn.
    await advanceToMainPhaseOf(0);
    const hostBasin = await playLand(0, "Overflowing Basin");
    await advanceToMainPhaseOf(1);
    const guestBasin = await playLand(1, "Overflowing Basin");

    // (a) Host seat, WASM ingress: the Manual Basin stops in its window.
    await advanceToMainPhaseOf(0);
    const hostPlains = await playLand(0, "Plains");
    const hostTap = offeredLandTap(await legalFor(0), hostBasin);
    await submit(0, stampedManual(hostTap));
    let state = await stateOf();
    expect(state.waiting_for.type).toBe("ManaAbilityManaPayment");
    expect(state.waiting_for.type === "ManaAbilityManaPayment" && state.waiting_for.data.player).toBe(0);
    expect(windowSource(state)).toBe(hostBasin);
    expect(state.objects[hostBasin].tapped).toBe(false);
    expect(state.objects[hostPlains].tapped).toBe(false);
    expect(state.players[0].mana_pool.mana).toEqual([]);

    // Withdraw the window: the Basin and pool are as they were.
    await submit(0, { type: "CancelCast" });
    state = await stateOf();
    expect(state.waiting_for.type).toBe("Priority");
    expect(state.objects[hostBasin].tapped).toBe(false);

    // Paired control: the same Basin's Auto row pays its {1} with the Plains at once.
    await submit(0, offeredLandTap(await legalFor(0), hostBasin));
    state = await stateOf();
    expect(state.waiting_for.type).toBe("Priority");
    expect(state.objects[hostBasin].tapped).toBe(true);
    expect(state.objects[hostPlains].tapped).toBe(true);
    expect(state.players[0].mana_pool.mana.map((unit) => unit.color).sort()).toEqual(["Blue", "Green"]);

    // (b) Guest seat, guest → P2P → host → WASM: the Manual Basin stops in its window.
    await advanceToMainPhaseOf(1);
    const guestPlains = await playLand(1, "Plains");
    const guestTap = offeredLandTap(await legalFor(1), guestBasin);
    // Settle in-flight decodes first: a late backfill would write into the
    // truncated array and leave holes that the frame search below reads.
    await link.guest.getSentMessages();
    link.guest.sent.length = 0;
    await submit(1, stampedManual(guestTap));
    state = await stateOf(1);
    expect(state.waiting_for.type).toBe("ManaAbilityManaPayment");
    expect(state.waiting_for.type === "ManaAbilityManaPayment" && state.waiting_for.data.player).toBe(1);
    expect(windowSource(state)).toBe(guestBasin);
    expect(state.objects[guestBasin].tapped).toBe(false);
    expect(state.objects[guestPlains].tapped).toBe(false);
    expect(state.players[1].mana_pool.mana).toEqual([]);
    await vi.waitFor(async () => {
      const guestState = await guest!.getState();
      expect(guestState.waiting_for.type).toBe("ManaAbilityManaPayment");
      expect(windowSource(guestState)).toBe(guestBasin);
    });

    // The guest's frame on the wire carried the Manual mode.
    const frames = (await link.guest.getSentMessages()) as P2PMessage[];
    const sent = frames.find((frame) => frame.type === "action" && frame.action.type === "TapLandForMana");
    expect(sent).toBeDefined();
    expect(sent?.type === "action" && sent.action.type === "TapLandForMana" && sent.action.data.payment_mode)
      .toEqual({ type: "Manual" });
  } finally {
    guest?.dispose();
    host.dispose();
  }
}, 120_000);
