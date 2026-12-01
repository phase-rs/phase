import { expect, test } from "@playwright/test";

// No app imports: e2e belongs to tsconfig.node.json (no DOM library). The
// separate built entry owns browser types, production adapters and real WASM.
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
  passEvents: Array<{ type: string; data?: unknown }>;
  laterPreference: null | { stopsBefore: unknown; stopsAfter: unknown; publishedFinalBoard: boolean };
  recovery: null | {
    stopsBefore: unknown;
    stopsAfter: unknown;
    publicationsBeforeRelease: number;
    droppedTerminals: number;
    statusBeforeRecovery: string;
    orderBeforeRecovery: string[];
    publishedRevisions: number[];
    revision: number | null;
    commitment: string | null;
    finalBoardCommitment: string;
    issuedTerminal: unknown;
    acceptedTerminals: unknown[];
    receipts: unknown[];
    hostAcknowledged: boolean;
  };
  prematureTerminals: number;
  statusBeforeFinalPublication: string;
  zeroCountResults: Array<{ kind: string; events: number; logEntries: number }>;
  zeroCountPublications: number;
  outcome: { status: string; error: string; events: Array<{ type: string; data?: unknown }> };
  order: string[];
  answerRevision: number | null;
  answerWaiting: unknown;
  answerCommitment: string | null;
  terminalCommitments: string[];
  terminalRevisions: number[];
  answerIndex: number;
  terminalIndex: number;
};

for (const point of ["viewer", "closing-read", "zero-count", "after-pass", "queued-after-pass"] as const) {
  test(point === "zero-count"
    ? "zero-count debug creates cannot suppress the lethal guest pass's terminal publication"
    : point === "queued-after-pass"
      ? "a preference queued behind the lethal pass cannot strand recovery after the first terminal is lost"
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
        await page.goto("http://127.0.0.1:4174/p2p-settlement-proof.html");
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
    expect(report.passEvents.filter((event) => event.type === "GameOver")).toEqual([
      { type: "GameOver", data: { winner: 0 } },
    ]);
    expect(report.passEvents.filter((event) => event.type === "DamageDealt")).toEqual([
      expect.objectContaining({ data: expect.objectContaining({ target: { Player: 1 }, amount: 3 }) }),
    ]);
    if (point === "after-pass") {
      expect(report.laterPreference).not.toBeNull();
      expect(report.laterPreference!.stopsAfter).not.toEqual(report.laterPreference!.stopsBefore);
      expect(report.laterPreference!.publishedFinalBoard).toBe(true);
    }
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
    const terminalCopies = point === "queued-after-pass" ? 2 : 1;
    expect(report.terminalRevisions, "ambient updates must not steal or orphan the finishing publication").toEqual(Array(terminalCopies).fill(report.answerRevision));
    expect(report.answerCommitment).toEqual(expect.stringMatching(/^sha256:/));
    expect(report.terminalCommitments).toEqual(Array(terminalCopies).fill(report.answerCommitment));
    expect(report.outcome.status, report.outcome.error).toBe("resolved");
    if (point === "after-pass" || point === "queued-after-pass") {
      // The later preference overtook this projection. Completion still
      // succeeds, without pairing stale transition events with a newer board.
      expect(report.outcome.events).toEqual([]);
    } else {
      expect(report.outcome.events).toContainEqual(expect.objectContaining({
        type: "DamageDealt", data: expect.objectContaining({ target: { Player: 1 }, amount: 3 }),
      }));
    }
    expect(report.order).toEqual(["resolved", "terminal"]);
    expect(report.answerWaiting).toEqual({ type: "GameOver", data: { winner: 0 } });
    expect(report.answerIndex).toBeGreaterThanOrEqual(0);
    expect(report.terminalIndex).toBeGreaterThan(report.answerIndex);
    if (point === "queued-after-pass") {
      expect(report.recovery).not.toBeNull();
      const recovery = report.recovery!;
      expect(recovery.stopsAfter).not.toEqual(recovery.stopsBefore);
      expect(recovery.publicationsBeforeRelease).toBe(0);
      expect(recovery.droppedTerminals).toBe(1);
      expect(recovery.statusBeforeRecovery).toBe("resolved");
      expect(recovery.orderBeforeRecovery).toEqual(["resolved"]);
      expect(recovery.publishedRevisions, "the already-queued preference must not advance committed authority").toEqual([report.answerRevision]);
      expect(recovery.revision).toBe(report.answerRevision);
      expect(recovery.commitment).toBe(report.answerCommitment);
      expect(recovery.finalBoardCommitment).toBe(report.answerCommitment);
      expect(recovery.acceptedTerminals).toEqual([recovery.issuedTerminal]);
      expect(recovery.receipts).toEqual([recovery.issuedTerminal]);
      expect(recovery.hostAcknowledged).toBe(true);
    }
  });
}
