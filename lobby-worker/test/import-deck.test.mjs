import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";

import { handleImportDeck } from "../src/import-deck.ts";

const originalFetch = globalThis.fetch;

beforeEach(() => {
  globalThis.fetch = originalFetch;
});

function mockUpstream(payload, init = {}) {
  globalThis.fetch = async () =>
    new Response(JSON.stringify(payload), {
      status: init.status ?? 200,
      headers: { "Content-Type": "application/json" },
    });
}

function mockUpstreamRaw(status) {
  globalThis.fetch = async () => new Response("", { status });
}

function mockUpstreamNetworkError() {
  globalThis.fetch = async () => {
    throw new TypeError("Failed to fetch");
  };
}

function importRequest(deckUrl, { method = "GET", origin = "http://localhost:5173" } = {}) {
  const url = `https://lobby.example/import-deck?url=${encodeURIComponent(deckUrl)}`;
  return new Request(url, { method, headers: { Origin: origin } });
}

async function call(deckUrl, opts) {
  return handleImportDeck(importRequest(deckUrl, opts), {});
}

// ---------------------------------------------------------------------------
// Preflight + URL validation
// ---------------------------------------------------------------------------

test("OPTIONS preflight returns 204 with CORS headers", async () => {
  const resp = await call("https://moxfield.com/decks/abc", { method: "OPTIONS" });
  assert.equal(resp.status, 204);
  assert.equal(resp.headers.get("Access-Control-Allow-Origin"), "*");
  assert.match(resp.headers.get("Access-Control-Allow-Methods") ?? "", /GET/);
});

test("non-GET, non-OPTIONS method is rejected with method_not_allowed code", async () => {
  const req = new Request("https://lobby.example/import-deck?url=https://moxfield.com/decks/x", { method: "POST" });
  const resp = await handleImportDeck(req, {});
  assert.equal(resp.status, 405);
  const body = await resp.json();
  assert.equal(body.error, "method_not_allowed");
});

test("protocol-less URLs are accepted (https:// is auto-prepended)", async () => {
  mockUpstream({ name: "X", commanders: { a: { quantity: 1, card: { name: "Foo" } } } });
  const req = new Request(
    "https://lobby.example/import-deck?url=" + encodeURIComponent("moxfield.com/decks/x"),
  );
  const resp = await handleImportDeck(req, {});
  assert.equal(resp.status, 200);
});

test("pasted URL wrappers/trailing punctuation are normalized before source parse", async () => {
  mockUpstream({ name: "X", cards: [{ quantity: 1, card: { oracleCard: { name: "Foo" } } }] });
  const resp = await call("<https://archidekt.com/decks/123456/my_deck.>");
  assert.equal(resp.status, 200);
  const resp2 = await call("<https://archidekt.com/decks/123456/my_deck>.");
  assert.equal(resp2.status, 200);
});

test("Moxfield: upstream returns non-JSON body → 502 upstream_unavailable (not 504)", async () => {
  // Maintenance pages and HTML login walls are 2xx + non-JSON. Must be
  // distinct from a network timeout (504) so the user sees a useful error.
  global.fetch = async () =>
    new Response("<!DOCTYPE html><html>maintenance</html>", {
      status: 200,
      headers: { "Content-Type": "text/html" },
    });
  const resp = await call("https://moxfield.com/decks/maint");
  assert.equal(resp.status, 502);
  const body = await resp.json();
  assert.equal(body.error, "upstream_unavailable");
});

test("missing url query parameter returns 400 invalid_url", async () => {
  const req = new Request("https://lobby.example/import-deck");
  const resp = await handleImportDeck(req, {});
  assert.equal(resp.status, 400);
  const body = await resp.json();
  assert.equal(body.error, "invalid_url");
});

test("unsupported source returns 400 unsupported_source", async () => {
  const resp = await call("https://example.com/decks/abc");
  assert.equal(resp.status, 400);
  const body = await resp.json();
  assert.equal(body.error, "unsupported_source");
});

test("malformed URL returns 400 unsupported_source", async () => {
  const resp = await call("not a url");
  assert.equal(resp.status, 400);
});

test("Archidekt with non-numeric id is not recognized as Archidekt", async () => {
  const resp = await call("https://archidekt.com/decks/abc");
  assert.equal(resp.status, 400);
  const body = await resp.json();
  assert.equal(body.error, "unsupported_source");
});

// ---------------------------------------------------------------------------
// Moxfield projection
// ---------------------------------------------------------------------------

test("Moxfield: projects boards onto canonical decklist text with printings", async () => {
  mockUpstream({
    name: "Krenko Goblins",
    commanders: {
      a: { quantity: 1, card: { name: "Krenko, Mob Boss", set: "m19", cn: "145" } },
    },
    mainboard: {
      b: { quantity: 1, card: { name: "Sol Ring", set: "ltc", cn: "280" } },
      c: { quantity: 1, card: { name: "Goblin Chieftain", set: "m10", cn: "139" } },
    },
    sideboard: {},
    companions: {},
  });

  const resp = await call("https://www.moxfield.com/decks/oEWXWHM5");
  assert.equal(resp.status, 200);
  assert.equal(resp.headers.get("Content-Type"), "text/plain; charset=utf-8");
  const text = await resp.text();
  assert.equal(
    text,
    [
      "Name: Krenko Goblins",
      "[Commander]",
      "1 Krenko, Mob Boss (M19) 145",
      "[Main]",
      "1 Sol Ring (LTC) 280",
      "1 Goblin Chieftain (M10) 139",
      "",
    ].join("\n"),
  );
});

const gandalfDeckUrl = "https://moxfield.com/decks/Ek97Z_AIE0OvPL9iEQODCg";
// Selected rows from the captured v2 response, in their original board order.
const gandalfDeck = {
  name: "Gandalf the Spellslinger",
  commanders: {
    "Gandalf the Grey": {
      quantity: 1,
      isFoil: true,
      finish: "foil",
      card: { name: "Gandalf the Grey", set: "ltr", cn: "322" },
    },
  },
  mainboard: {
    Island: {
      quantity: 8,
      isFoil: false,
      finish: "nonFoil",
      card: { name: "Island", set: "j25", cn: "86" },
    },
    Mountain: {
      quantity: 6,
      isFoil: false,
      finish: "nonFoil",
      card: { name: "Mountain", set: "j25", cn: "90" },
    },
    "Niv-Mizzet, Parun": {
      quantity: 1,
      isFoil: true,
      finish: "foil",
      card: { name: "Niv-Mizzet, Parun", set: "rvr", cn: "376" },
    },
    "Veyran, Voice of Duality": {
      quantity: 1,
      isFoil: true,
      finish: "foil",
      card: { name: "Veyran, Voice of Duality", set: "sld", cn: "1915" },
    },
  },
};
const gandalfDeckText = [
  "Name: Gandalf the Spellslinger",
  "[Commander]",
  "1 Gandalf the Grey (LTR) 322 *F*",
  "[Main]",
  "8 Island (J25) 86",
  "6 Mountain (J25) 90",
  "1 Niv-Mizzet, Parun (RVR) 376 *F*",
  "1 Veyran, Voice of Duality (SLD) 1915 *F*",
  "",
].join("\n");

test("Moxfield: preserves foil printings from the captured v2 response", async () => {
  mockUpstream(gandalfDeck);

  const resp = await call(gandalfDeckUrl);
  assert.equal(resp.status, 200);
  assert.equal(resp.headers.get("Content-Type"), "text/plain; charset=utf-8");
  assert.equal(await resp.text(), gandalfDeckText);
});

test("Moxfield: uses finish when isFoil flags disagree", async () => {
  const deck = structuredClone(gandalfDeck);
  deck.commanders["Gandalf the Grey"].isFoil = false;
  deck.mainboard.Island.isFoil = true;
  deck.mainboard.Mountain.isFoil = true;
  deck.mainboard.Mountain.finish = "unrecognized";
  mockUpstream(deck);

  const resp = await call(gandalfDeckUrl);
  assert.equal(resp.status, 200);
  assert.equal(await resp.text(), gandalfDeckText);
});

test("Moxfield: emits companion section last so deckParser doesn't misfile", async () => {
  mockUpstream({
    name: "Lurrus Aggro",
    mainboard: { a: { quantity: 4, card: { name: "Mishra's Bauble" } } },
    companions: { b: { quantity: 1, card: { name: "Lurrus of the Dream-Den" } } },
  });

  const text = await (await call("https://moxfield.com/decks/xyz")).text();
  assert.match(text, /\[Companion\]\n1 Lurrus of the Dream-Den/);
  assert.ok(text.indexOf("[Main]") < text.indexOf("[Companion]"));
});

test("Moxfield: projects v2 nested boards (boards.<key>.cards)", async () => {
  // The v2 API nests boards under a top-level `boards` map with entries under
  // `.cards`. Reading boards only at the top level silently 404s every import.
  mockUpstream({
    name: "Nested",
    boards: {
      commanders: { cards: { a: { quantity: 1, card: { name: "Krenko, Mob Boss" } } } },
      mainboard: { cards: { b: { quantity: 1, card: { name: "Sol Ring" } } } },
      sideboard: { cards: {} },
      companions: { cards: {} },
    },
  });
  const resp = await call("https://moxfield.com/decks/nested");
  assert.equal(resp.status, 200);
  const text = await resp.text();
  assert.match(text, /\[Commander\]\n1 Krenko, Mob Boss/);
  assert.match(text, /\[Main\]\n1 Sol Ring/);
});

test("Moxfield: maybeboard board is excluded from import", async () => {
  mockUpstream({
    name: "Testing",
    boards: {
      commanders: { cards: {} },
      mainboard: {
        cards: {
          a: { quantity: 1, card: { name: "Sol Ring" } },
        },
      },
      maybeboard: {
        cards: {
          b: { quantity: 1, card: { name: "Mana Crypt" } },
        },
      },
      sideboard: { cards: {} },
      companions: { cards: {} },
    },
  });
  const text = await (await call("https://moxfield.com/decks/maybe")).text();
  assert.match(text, /Sol Ring/);
  assert.ok(!text.includes("Mana Crypt"));
});

test("Moxfield: sideboard-only deck is not rejected as empty", async () => {
  mockUpstream({
    name: "SB only",
    mainboard: {},
    commanders: {},
    sideboard: { a: { quantity: 2, card: { name: "Negate" } } },
  });
  const resp = await call("https://moxfield.com/decks/sbonly");
  assert.equal(resp.status, 200);
  const text = await resp.text();
  assert.match(text, /\[Sideboard\]\n2 Negate/);
});

test("Moxfield: empty deck (private/hidden) returns 404 not_found", async () => {
  mockUpstream({ name: "Hidden", mainboard: {}, commanders: {} });
  const resp = await call("https://moxfield.com/decks/zzz");
  assert.equal(resp.status, 404);
  const body = await resp.json();
  assert.equal(body.error, "not_found");
  assert.equal(body.source, "moxfield");
});

test("Moxfield: upstream 404 surfaces as 404 not_found", async () => {
  mockUpstreamRaw(404);
  const resp = await call("https://moxfield.com/decks/missing");
  assert.equal(resp.status, 404);
  const body = await resp.json();
  assert.equal(body.error, "not_found");
});

test("Moxfield: upstream 500 surfaces as 502 upstream_unavailable", async () => {
  mockUpstreamRaw(500);
  const resp = await call("https://moxfield.com/decks/oops");
  assert.equal(resp.status, 502);
  const body = await resp.json();
  assert.equal(body.error, "upstream_unavailable");
});

test("Moxfield: network failure surfaces as 504 upstream_timeout", async () => {
  mockUpstreamNetworkError();
  const resp = await call("https://moxfield.com/decks/network");
  assert.equal(resp.status, 504);
  const body = await resp.json();
  assert.equal(body.error, "upstream_timeout");
});

// ---------------------------------------------------------------------------
// Archidekt projection
// ---------------------------------------------------------------------------

test("Archidekt: classifies categories and skips excluded boards", async () => {
  mockUpstream({
    name: "Zimone Combo",
    categories: [
      { name: "Commander", includedInDeck: true },
      { name: "Maybeboard", includedInDeck: false },
    ],
    cards: [
      {
        quantity: 1,
        categories: ["Commander"],
        card: {
          oracleCard: { name: "Zimone, All-Questioning" },
          edition: { editioncode: "dft" },
          collectorNumber: "229",
        },
      },
      {
        quantity: 1,
        categories: ["Lands"],
        card: {
          oracleCard: { name: "Command Tower" },
          edition: { editioncode: "cmr" },
          collectorNumber: "350",
        },
      },
      {
        quantity: 1,
        categories: ["Maybeboard"],
        card: {
          oracleCard: { name: "Mana Crypt" },
          edition: { editioncode: "2xm" },
          collectorNumber: "270",
        },
      },
      {
        quantity: 2,
        categories: ["Sideboard"],
        card: {
          oracleCard: { name: "Negate" },
          edition: { editioncode: "m21" },
          collectorNumber: "55",
        },
      },
    ],
  });

  const text = await (await call("https://archidekt.com/decks/123456/zimone")).text();
  assert.equal(
    text,
    [
      "Name: Zimone Combo",
      "[Commander]",
      "1 Zimone, All-Questioning (DFT) 229",
      "[Main]",
      "1 Command Tower (CMR) 350",
      "[Sideboard]",
      "2 Negate (M21) 55",
      "",
    ].join("\n"),
  );
});

test("Archidekt: card with only excluded categories is dropped", async () => {
  mockUpstream({
    name: "Custom",
    categories: [{ name: "OnlyExcluded", includedInDeck: false }],
    cards: [
      {
        quantity: 1,
        categories: ["OnlyExcluded"],
        card: { oracleCard: { name: "Should Drop" } },
      },
      {
        quantity: 1,
        categories: ["Lands"],
        card: { oracleCard: { name: "Should Keep" } },
      },
    ],
  });

  const text = await (await call("https://archidekt.com/decks/42")).text();
  assert.ok(!text.includes("Should Drop"));
  assert.ok(text.includes("Should Keep"));
});

test("Archidekt: empty/private deck returns 404 not_found", async () => {
  mockUpstream({ name: "Hidden", cards: [], categories: [] });
  const resp = await call("https://archidekt.com/decks/9999");
  assert.equal(resp.status, 404);
  const body = await resp.json();
  assert.equal(body.source, "archidekt");
});

// ---------------------------------------------------------------------------
// Origin allowlist
// ---------------------------------------------------------------------------

test("ALLOWED_ORIGINS: matching origin echoed; non-matching falls back to first listed", async () => {
  mockUpstream({ name: "X", mainboard: { a: { quantity: 1, card: { name: "Forest" } } } });
  const env = { ALLOWED_ORIGINS: "https://phase-rs.dev,http://localhost:5173" };

  const matched = await handleImportDeck(
    importRequest("https://moxfield.com/decks/x", { origin: "http://localhost:5173" }),
    env,
  );
  assert.equal(matched.headers.get("Access-Control-Allow-Origin"), "http://localhost:5173");

  const fallback = await handleImportDeck(
    importRequest("https://moxfield.com/decks/x", { origin: "https://attacker.example" }),
    env,
  );
  assert.equal(fallback.headers.get("Access-Control-Allow-Origin"), "https://phase-rs.dev");
});

test("Moxfield: emits separate lines for two printings of one card", async () => {
  mockUpstream({
    name: "Forests",
    mainboard: {
      a: { quantity: 4, card: { name: "Forest", set: "one", cn: "276" } },
      b: { quantity: 3, card: { name: "Forest", set: "dmu", cn: "277" } },
    },
  });
  const response = await call("https://moxfield.com/decks/forests");
  assert.equal(await response.text(), "Name: Forests\n[Main]\n4 Forest (ONE) 276\n3 Forest (DMU) 277\n");
});

test("Archidekt: emits separate lines for two printings of one card", async () => {
  mockUpstream({
    name: "Forests",
    cards: [
      { quantity: 4, card: { oracleCard: { name: "Forest" }, edition: { editioncode: "one" }, collectorNumber: "276" } },
      { quantity: 3, card: { oracleCard: { name: "Forest" }, edition: { editioncode: "dmu" }, collectorNumber: "277" } },
    ],
  });
  const response = await call("https://archidekt.com/decks/123/forests");
  assert.equal(await response.text(), "Name: Forests\n[Main]\n4 Forest (ONE) 276\n3 Forest (DMU) 277\n");
});
test("Archidekt retains its captured Foil modifier in Commander, main and sideboard", async () => {
  // The captured deck defines Sideboard without any cards in it.
  const marked = {
    quantity: 1, modifier: "Foil", categories: ["Ramp"],
    card: { oracleCard: { name: "A Realm Reborn" }, edition: { editioncode: "fin" }, collectorNumber: "196" },
  };
  const normal = {
    quantity: 1, modifier: "Normal", categories: ["Draw"],
    card: {
      oracleCard: { name: "Aesi, Tyrant of Gyre Strait" },
      edition: { editioncode: "plst" }, collectorNumber: "CMR-365",
    },
  };
  mockUpstream({
    cards: [{
      quantity: 1, modifier: "Foil", categories: ["Commander"],
      card: { oracleCard: { name: "The Wandering Minstrel" }, edition: { editioncode: "fin" }, collectorNumber: "403" },
    }, marked, normal, { ...marked, categories: ["Sideboard"] }],
    categories: [{ name: "Sideboard", includedInDeck: true }],
  });
  const response = await call("https://archidekt.com/decks/123456");
  assert.equal(response.status, 200);
  assert.equal(await response.text(), [
    "[Commander]", "1 The Wandering Minstrel (FIN) 403 *F*",
    "[Main]", "1 A Realm Reborn (FIN) 196 *F*", "1 Aesi, Tyrant of Gyre Strait (PLST) CMR-365",
    "[Sideboard]", "1 A Realm Reborn (FIN) 196 *F*", "",
  ].join("\n"));
});

test("Archidekt marks its Etched modifier as etched and its Foil modifier as foil", async () => {
  // Entries captured from a public Archidekt deck (15766659).
  const entry = (name, modifier, category, set, collectorNumber) => ({
    quantity: 1, modifier, categories: [category],
    card: { oracleCard: { name }, edition: { editioncode: set }, collectorNumber },
  });
  mockUpstream({
    cards: [
      entry("Brainstorm", "Etched", "Draw", "sta", "76"),
      entry("Big Score", "Foil", "Draw", "soa", "168"),
      entry("Arcane Signet", "Normal", "Ramp", "ltc", "273"),
    ],
    categories: [{ name: "Draw", includedInDeck: true }, { name: "Ramp", includedInDeck: true }],
  });
  const response = await call("https://archidekt.com/decks/15766659/gandalf_the_spellslinger");
  assert.equal(response.status, 200);
  assert.equal(await response.text(), [
    "[Main]", "1 Brainstorm (STA) 76 *E*", "1 Big Score (SOA) 168 *F*", "1 Arcane Signet (LTC) 273", "",
  ].join("\n"));
});

test("Archidekt preserves supplementary registrations and respects ordinary reserved categories", async () => {
  const entry = (name, quantity, categories) => ({ quantity, categories, card: { oracleCard: { name } } });
  const categories = ["Attraction", "Contraption", "Stickers"].map((name) => ({ name, includedInDeck: false }));
  const cards = [
    entry("Foam Weapons Kiosk", 2, ["Attraction"]),
    entry("Bee-Bee Gun", 1, ["Contraption"]),
    entry("Narrow-Minded Baloney Fireworks", 1, ["Stickers"]),
    entry("Sundering Fork", 1, ["Contraption", "Maybeboard"]),
    entry("Arms Depot", 1, ["Contraption", "Sideboard"]),
    entry("Command Performance", 1, ["Sticker"]),
    entry("Island", 1, ["Attraction Synergy"]),
  ];
  mockUpstream({ cards, categories });
  const mixed = await call("https://archidekt.com/decks/123");
  assert.equal(mixed.status, 200);
  assert.equal(await mixed.text(), [
    "[Main]", "1 Command Performance", "1 Island", "[Sideboard]", "1 Arms Depot",
    "[Attraction Deck]", "2 Foam Weapons Kiosk", "[Contraption Deck]", "1 Bee-Bee Gun",
    "[Sticker Sheets]", "1 Narrow-Minded Baloney Fireworks", "",
  ].join("\n"));

  mockUpstream({ cards: [cards[2]], categories });
  const onlySheet = await call("https://archidekt.com/decks/123");
  assert.equal(onlySheet.status, 200);
  assert.equal(await onlySheet.text(), "[Sticker Sheets]\n1 Narrow-Minded Baloney Fireworks\n");
});
