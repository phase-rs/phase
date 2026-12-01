import { expect, test } from "@playwright/test";

// No app imports: e2e belongs to tsconfig.node.json (no DOM library). The
// opt-in built entry owns browser types, production adapters and real WASM.
const BOLT_TEXT = "Lightning Bolt deals 3 damage to any target.";
const commonFace = {
  power: null, toughness: null, loyalty: null, defense: null,
  triggers: [], static_abilities: [], replacements: [], keywords: [],
  bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
};
const cardDatabase = {
  mountain: {
    ...commonFace,
    name: "Mountain",
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Mountain"] },
    oracle_text: "{T}: Add {R}.",
    abilities: [],
  },
  "lightning bolt": {
    ...commonFace,
    name: "Lightning Bolt",
    mana_cost: { type: "Cost", shards: ["Red"], generic: 0 },
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    oracle_text: BOLT_TEXT,
    abilities: [{ kind: "Spell", effect: { type: "DealDamage", amount: { type: "Fixed", value: 3 }, target: { type: "Any" } } }],
  },
};

type SettlementReport = {
  oracleText: string;
  before: { life: number; stack: number; waiting: unknown };
  finished: { life: number; stack: number; waiting: unknown };
  prematureTerminals: number;
  statusBeforeFinalPublication: string;
  zeroCountResults: Array<{ kind: string; events: number; logEntries: number }>;
  zeroCountPublications: number;
  outcome: { status: string; error: string; events: Array<{ type: string; data?: unknown }> };
  order: string[];
  answerRevision: number | null;
  answerWaiting: unknown;
  terminalRevisions: number[];
  answerIndex: number;
  terminalIndex: number;
};

for (const point of ["viewer", "closing-read", "zero-count"] as const) {
  test(point === "zero-count"
    ? "zero-count debug creates cannot suppress the lethal guest pass's terminal publication"
    : `a lethal guest pass settles before terminal teardown when SetPhaseStops overlaps its ${point}`, async ({ page, browser }) => {
    // Separate storage is essential: each real tab retains its own recipient
    // terminal. A single-context proof would fail on an IndexedDB collision.
    const guestContext = await browser.newContext({ serviceWorkers: "block" });
    const guestPage = await guestContext.newPage();
    const report = await (async () => {
      try {
        for (const endpoint of [page, guestPage]) {
          await endpoint.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase }));
        }
        await page.exposeFunction("relaySettlementBytes", (bytes: number[]) => guestPage.evaluate(async (payload) => {
          const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
          await receive(payload);
        }, bytes));
        await guestPage.exposeFunction("relaySettlementBytes", (bytes: number[]) => page.evaluate(async (payload) => {
          const receive = Reflect.get(globalThis, "receiveSettlementBytes") as (bytes: number[]) => Promise<void>;
          await receive(payload);
        }, bytes));
        await page.exposeFunction("callSettlementGuest", (method: string, args: unknown[]) => guestPage.evaluate(async ({ method, args }) => {
          const api = Reflect.get(globalThis, "settlementGuest") as Record<string, (...args: unknown[]) => unknown>;
          return api[method](...args);
        }, { method, args }));
        await page.goto("/p2p-settlement-proof.html");
        await guestPage.goto(page.url());
        await page.waitForFunction(() => typeof Reflect.get(globalThis, "runP2PSettlementProof") === "function");
        await guestPage.waitForFunction(() => typeof Reflect.get(globalThis, "initializeSettlementGuest") === "function");
        const proof = page.evaluate(async (pause) => {
          const run = Reflect.get(globalThis, "runP2PSettlementProof") as (point: string) => Promise<SettlementReport>;
          return run(pause);
        }, point);
        // Keep an early setup failure observed while the other page readies.
        void proof.catch(() => {});
        await page.waitForFunction(() => Reflect.get(globalThis, "settlementHostReady") === true);
        await guestPage.evaluate(async () => {
          const initialize = Reflect.get(globalThis, "initializeSettlementGuest") as () => Promise<void>;
          await initialize();
        });
        return await proof;
      } finally {
        await guestContext.close();
      }
    })();

    // The premise is not a synthetic terminal or a concession: a real Bolt
    // waits on the stack at 3 life, and the guest's final pass resolves it.
    expect(report.oracleText).toBe(BOLT_TEXT);
    expect(report.before).toEqual({ life: 3, stack: 1, waiting: { type: "Priority", data: { player: 1 } } });
    expect(report.finished).toEqual({ life: 0, stack: 0, waiting: { type: "GameOver", data: { winner: 0 } } });
    expect(report.prematureTerminals, "an ambient publication must not terminate an unanswered command").toBe(0);
    expect(report.statusBeforeFinalPublication).toBe("pending");
    if (point === "zero-count") {
      expect(report.zeroCountResults).toEqual([
        { kind: "CreateCard", events: 0, logEntries: 0 },
        { kind: "CreateToken", events: 0, logEntries: 0 },
        { kind: "CreateTokenCopy", events: 0, logEntries: 0 },
      ]);
      expect(report.zeroCountPublications).toBe(0);
    }
    expect(report.answerRevision).toEqual(expect.any(Number));
    expect(report.terminalRevisions, "accepted no-ops must not orphan the finishing publication").toEqual([report.answerRevision]);
    expect(report.outcome.status, report.outcome.error).toBe("resolved");
    expect(report.outcome.events).toContainEqual(expect.objectContaining({
      type: "DamageDealt", data: expect.objectContaining({ target: { Player: 1 }, amount: 3 }),
    }));
    expect(report.order).toEqual(["resolved", "terminal"]);
    expect(report.answerWaiting).toEqual({ type: "GameOver", data: { winner: 0 } });
    expect(report.answerIndex).toBeGreaterThanOrEqual(0);
    expect(report.terminalIndex).toBeGreaterThan(report.answerIndex);
  });
}
