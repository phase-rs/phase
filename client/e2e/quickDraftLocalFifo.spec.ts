import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";

/**
 * A Quick Draft started from the draft menu, in a browser on the built client
 * and the real draft engine, drafts on the local FIFO runtime: the seat picks
 * from its own queue of passed packs, and the pack toolbar shows the seat's
 * own step in the round and that queue, as the engine's view publishes them.
 *
 * Seven engine bots share the pod with the player, and a bot drafts whenever
 * it holds a pack, so by the time the player sees a view every pack still in
 * play has reached the player's queue. The counts below follow from that and
 * from the size of the boosters this file serves.
 *
 * The built client does not ship its generated data files, so each test
 * serves the three a local start reads: the set's booster pool and the set
 * catalog (empty), which a set start reads, and a card database for the
 * cards in play, which both starts read.
 */

// The shard prefix width this build declares; the printings route serves the
// full catalog and every shard of that width from one map.
const width = printingsFixtureWidth(JSON.parse(readFileSync(new URL("../../data-files.json", import.meta.url), "utf8")));

const SET_CODE = "TST";
const SET_NAME = "Proof Set";
const SPELLS = ["Alpha", "Beta", "Gamma", "Delta"];
const BASICS = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
/**
 * Every basic land a standard event authorizes: the picker reads "Add Lands"
 * only once the card data confirms each of them is a land.
 */
const ADDABLE_BASICS = [...BASICS, "Wastes", ...BASICS.map((name) => `Snow-Covered ${name}`)];
/** A basic land's type line: Basic (and Snow), Land, and its basic land type. */
function basicCardType(name: string): Record<string, string[]> {
  const snow = name.startsWith("Snow-Covered ");
  const landType = name.replace("Snow-Covered ", "");
  return {
    supertypes: snow ? ["Basic", "Snow"] : ["Basic"],
    core_types: ["Land"],
    subtypes: BASICS.includes(landType) ? [landType] : [],
  };
}
/** Each booster of the set: four commons. */
const CARDS_PER_BOOSTER = 4;

/** The set's draft-pools.json entry. */
function draftPools(): Record<string, unknown> {
  return {
    [SET_CODE.toLowerCase()]: {
      code: SET_CODE,
      name: SET_NAME,
      release_date: null,
      pack_variants: [{
        contents: [{ slot: "common", count: CARDS_PER_BOOSTER, choices: [{ sheet: "common", weight: 1 }] }],
        weight: 1,
      }],
      pack_variants_total_weight: 1,
      sheets: {
        common: {
          cards: SPELLS.map((name, index) => ({
            name, set_code: SET_CODE, collector_number: String(index + 1), rarity: "common", weight: 1,
          })),
          total_weight: SPELLS.length,
          foil: false,
          balance_colors: false,
        },
      },
      prints: [],
      basic_lands: [],
    },
  };
}

/** card-data.json for the cards in play: the commons as vanilla 1/1s, and the basic lands. */
function cardDatabase(): Record<string, unknown> {
  return Object.fromEntries([...SPELLS, ...ADDABLE_BASICS].map((name) => {
    const basic = ADDABLE_BASICS.includes(name);
    return [name.toLowerCase(), {
      name,
      mana_cost: { type: "NoCost" },
      card_type: basic ? basicCardType(name) : { supertypes: [], core_types: ["Creature"], subtypes: [] },
      power: basic ? null : "1",
      toughness: basic ? null : "1",
      loyalty: null,
      defense: null,
      oracle_text: null,
      abilities: [],
      triggers: [],
      static_abilities: [],
      replacements: [],
      keywords: [],
      bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
    }];
  }));
}

async function serveDraftData(page: Page): Promise<void> {
  await page.route("**/draft-pools.json", (route) => route.fulfill({ json: draftPools() }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cardDatabase() }));
}

/**
 * The toolbar's position label, matched whole. The queue line follows it in
 * the toolbar's text, so a substring match would take "Pack 1 Pick 1" for
 * "Pack 1 Pick 13 packs in your queue".
 */
function position(page: Page, text: string): Locator {
  return page.locator("[data-pack-toolbar]").getByText(text, { exact: true });
}

/** Select the first card of the pack on show and confirm it. */
async function pickFirstCard(page: Page): Promise<void> {
  await page.locator("[data-pack-card-activation]").first().click();
  await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
}

test("a Quick set draft started from the draft menu drafts from the seat's own pack queue", { tag: "@smoke" }, async ({ page }) => {
  await serveDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Quick Draft/ }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).click();
  await page.getByRole("button", { name: "Start Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();

  const queue = page.locator("[data-pack-queue]");
  // The player's own booster, then the three bot boosters that still hold a
  // card when they reach the player; the other four were drafted empty.
  await expect(position(page, "Pack 1 Pick 1")).toBeVisible();
  await expect(queue).toHaveText("4 packs in your queue");

  // Each pick passes the player's head on and never brings a pack back.
  for (const [pick, queued] of [[2, "3 packs"], [3, "2 packs"], [4, "1 pack"]] as const) {
    await pickFirstCard(page);
    await expect(position(page, `Pack 1 Pick ${pick}`)).toBeVisible();
    await expect(queue).toHaveText(`${queued} in your queue`);
  }

  // The last pick drains every queue, so the second round opens and its
  // steps count from the start again.
  await pickFirstCard(page);
  await expect(position(page, "Pack 2 Pick 1")).toBeVisible();
  await expect(queue).toHaveText("4 packs in your queue");
});

test("a Quick cube draft started from the draft menu drafts from the seat's own pack queue", { tag: "@smoke" }, async ({ page }) => {
  await serveDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Cube Draft/ }).click();
  // The default settings deal 8 seats 3 boosters of 15 cards: 360 cards.
  await page.getByPlaceholder("1 Lightning Bolt").fill(SPELLS.map((name) => `90 ${name}`).join("\n"));
  await page.getByRole("button", { name: "Start Cube Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();

  const queue = page.locator("[data-pack-queue]");
  // No 15-card booster empties in seven bot picks, so all eight reach the player.
  await expect(position(page, "Pack 1 Pick 1")).toBeVisible();
  await expect(queue).toHaveText("8 packs in your queue");

  // The player's booster goes round the seven bots and rejoins the queue.
  await pickFirstCard(page);
  await expect(position(page, "Pack 1 Pick 2")).toBeVisible();
  await expect(queue).toHaveText("8 packs in your queue");
});

const FOREST_ORACLE = "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6";
const FOIL = { foil: "standard" };
const DRAFT_DB = "phase-draft-session";
const GAME_DB = "phase-game-state";

type Printing = { set_code: string; collector_number: string; finish?: unknown };
type PrintingRow = { section: string; name: string; count: number; printing: Printing };
type DraftRun = {
  playerDeck: string[];
  playerMainPrintings?: PrintingRow[];
  opponentDeck: string[];
  opponentMainPrintings?: PrintingRow[];
  lastOpponentSeat?: number;
  booster_pack_pool?: string[] | null;
  activeMatch?: {
    draftId: string;
    gameId: string;
    resultCountAtLaunch: number;
    botSeat: number;
    opponentDeck: string[];
    opponentMainPrintings?: PrintingRow[];
  };
  results: Array<{ gameId: string; result: string }>;
};
type SavedDraftGame = {
  state: {
    players: Array<{ hand: number[]; library: number[] }>;
    objects: Record<string, { name: string; printing?: Printing }>;
    deck_pools: Array<{ player: number; printings?: { rows: PrintingRow[] } }>;
  };
};

async function draftRecord<T>(page: Page, db: string, key: string, mutation?: { put: T } | "delete"): Promise<T | undefined> {
  return page.evaluate(({ db, key, mutation }) => new Promise<T | undefined>((resolve, reject) => {
    const open = indexedDB.open(db);
    open.onerror = () => reject(open.error);
    open.onupgradeneeded = () => open.result.createObjectStore(db);
    open.onsuccess = () => {
      const connection = open.result;
      const tx = connection.transaction(db, mutation ? "readwrite" : "readonly");
      const store = tx.objectStore(db);
      const request = mutation === "delete" ? store.delete(key) : mutation ? store.put(mutation.put, key) : store.get(key);
      tx.oncomplete = () => { connection.close(); resolve(mutation ? undefined : request.result as T); };
      tx.onabort = () => { connection.close(); reject(tx.error); };
    };
  }), { db, key, mutation });
}

const CORPSE_ORACLE = "fea95888-e16a-4209-9cd4-623f7f4d2f67";
const CORPSE_PRINTING = "8e033384-3334-4082-9541-f2443d3bc424";
const CORPSE_IMAGE = `https://cards.scryfall.io/normal/front/8/e/${CORPSE_PRINTING}.jpg`;

/** Deterministic sheets with foil ISD 126 and OTJ 276. */
async function serveFoilDraftData(page: Page): Promise<void> {
  const corpse = {
    name: "Walking Corpse", set_code: "ISD", collector_number: "126", rarity: "common",
    weight: 1, colors: ["B"], cmc: 2, type_line: "Creature — Zombie",
  };
  const forest = {
    name: "Forest", set_code: "OTJ", collector_number: "276", rarity: "common",
    weight: 1, colors: [], cmc: 0, type_line: "Basic Land — Forest",
  };
  const foilSheet = (card: typeof corpse) =>
    ({ cards: [{ ...card, foil_finish: FOIL }], total_weight: 1, foil: true, balance_colors: false });
  const sheets = { first: foilSheet(corpse), foil: foilSheet(corpse), forest: foilSheet(forest) };
  await page.route((url) => url.pathname === "/draft-pools.json", (route) => route.fulfill({ json: {
    isd: {
      code: "ISD", name: "Innistrad", release_date: null, prints: [], basic_lands: [], sheets,
      pack_variants: [{
        weight: 1, contents: Object.keys(sheets).map((name) => ({
          slot: name, count: 1, choices: [{ sheet: name, weight: 1 }],
        })),
      }],
      pack_variants_total_weight: 1,
    },
  } }));
  const basics = cardDatabase();
  await page.route((url) => url.pathname === "/card-data.json", (route) => route.fulfill({ json: {
    ...Object.fromEntries(ADDABLE_BASICS.map((name) => [name.toLowerCase(), basics[name.toLowerCase()]])),
    forest: {
      ...(basics.forest as object), scryfall_oracle_id: FOREST_ORACLE,
      card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    },
    "walking corpse": {
      ...(basics.alpha as object), name: "Walking Corpse",
      scryfall_oracle_id: CORPSE_ORACLE,
      mana_cost: { type: "Cost", shards: ["Black"], generic: 1 },
      card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Zombie"] },
      power: "2", toughness: "2",
    },
  } }));
  // Forest's preference selects an actual art printing distinct from the
  // opened foil. Serve the catalogs even when the build has no generated files.
  const forestFace = {
    normal: "https://cards.scryfall.io/normal/front/b/6/b606f644-1728-4cb3-90ed-121838875de1.jpg?1783940888",
    orientation: "portrait",
  };
  const corpseFace = { normal: CORPSE_IMAGE, orientation: "portrait" };
  const fallbackCorpseFace = { normal: "/walking-corpse-fallback.png", orientation: "portrait" };
  // Serve decodable media locally at the exact printing URL.
  await page.route((url) => url.href === CORPSE_IMAGE, (route) => route.fulfill({
    contentType: "image/png",
    body: Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMwcPICAAFiAL37UKFGAAAAAElFTkSuQmCC", "base64"),
  }));
  const catalog = {
    [CORPSE_ORACLE]: [{
      id: CORPSE_PRINTING, set: "isd", collector_number: "126",
      set_name: "Innistrad", released_at: "2011-09-30", border_color: "black", frame_effects: [],
      full_art: false, games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"], faces: [corpseFace],
    }],
    [FOREST_ORACLE]: [{
      id: "b606f644-1728-4cb3-90ed-121838875de1", set: "isd", collector_number: "262",
      set_name: "Innistrad", released_at: "2011-09-30", border_color: "black", frame_effects: [],
      full_art: false, games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"], promo_types: [], faces: [forestFace],
    }],
  };
  await page.route((url) => /^\/scryfall-printings(?:-shard-[0-9a-f]+)?\.json$/.test(url.pathname), (route) => {
    const fileName = new URL(route.request().url()).pathname.split("/").pop() ?? "";
    return route.fulfill({ json: printingsFixtureBody(catalog, fileName, width) ?? {} });
  });
  const corpseCatalog = {
    oracle_id: CORPSE_ORACLE, name: corpse.name, mana_cost: "{1}{B}", cmc: corpse.cmc, type_line: corpse.type_line,
    face_names: ["walking corpse"], colors: corpse.colors, color_identity: corpse.colors,
    keywords: [], layout: "normal", faces: [fallbackCorpseFace],
  };
  const forestCatalog = {
    oracle_id: FOREST_ORACLE, name: "Forest", mana_cost: "", cmc: 0, type_line: "Basic Land — Forest",
    face_names: ["forest"], colors: [], color_identity: ["G"], keywords: [], layout: "normal", faces: [forestFace],
  };
  await page.route((url) => url.pathname === "/scryfall-data.json", (route) => route.fulfill({ json: {
    [CORPSE_ORACLE]: corpseCatalog, "walking corpse": corpseCatalog,
    [FOREST_ORACLE]: forestCatalog, forest: forestCatalog,
  } }));
  for (const file of ["scryfall-sets", "scryfall-printings-singletons"]) {
    await page.route((url) => url.pathname === `/${file}.json`, (route) => route.fulfill({ json: {} }));
  }
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences")) return;
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", nativeEngineEnabled: false, showOwnerPrintings: false, showFoilEffects: true,
      artChain: [{ type: "set", setCode: "isd", label: "Innistrad" }],
    } }));
  });
}

async function savedOpening(page: Page, gameId: string, seat = 0) {
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  const saved = await draftRecord<SavedDraftGame>(page, GAME_DB, `phase-game:${gameId}`);
  expect(saved).toBeDefined();
  const { hand, library } = saved!.state.players[seat];
  return {
    cards: [...hand, ...library].map((id) => saved!.state.objects[String(id)]),
    registered: saved!.state.deck_pools.find(({ player }) => player === seat)?.printings?.rows,
  };
}

test("launches, resumes, and rebuilds the frozen Quick Draft printing rows", async ({ page }) => {
  test.setTimeout(240_000);
  await serveFoilDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Quick Draft/ }).click();
  await page.getByRole("button", { name: "Add a pack of Innistrad" }).click();
  await page.getByRole("button", { name: "Start Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();

  // The exact copies this test drafts for their finishes, read live at the pick.
  const draftedFoils: string[] = [];
  const selectSlot = async (slot: number) => {
    const copy = page.locator(`[data-instance-id$="-${slot}"]`)
      .filter({ has: page.locator("[data-pack-card-activation]") }).first();
    const id = await copy.getAttribute("data-instance-id");
    if (id === null) throw new Error(`Pack slot ${slot} carries no instance id`);
    if (!draftedFoils.includes(id)) draftedFoils.push(id);
    await copy.locator("[data-pack-card-activation]").first().click();
    await page.getByRole("button", { name: "Confirm Pick", exact: true }).click();
  };
  await expect(position(page, "Pack 1 Pick 1")).toBeVisible();
  const foilSlot = page.locator('[data-instance-id$="-1"] [data-pack-card-activation]').first();
  await expect(foilSlot.getByRole("img", { name: "Walking Corpse" })).toHaveAttribute("src", CORPSE_IMAGE);
  await expect(foilSlot.locator('[data-card-foil="standard"]')).toBeAttached();
  await selectSlot(1); // Foil Walking Corpse.
  for (const [pack, pick] of [[1, 2], [1, 3], [2, 1], [2, 2], [2, 3], [3, 1], [3, 2], [3, 3]]) {
    await expect(position(page, `Pack ${pack} Pick ${pick}`)).toBeVisible();
    if (pack > 1 && pick === 1) await selectSlot(2); // Physical foil Forest.
    else await pickFirstCard(page);
  }

  // Picks open in the Pool: move exactly the drafted foil copies into the Deck
  // through their real Pool cards, and see each land there by identity.
  expect(draftedFoils).toHaveLength(3);
  const builder = page.locator('[data-responsive-builder-layout="desktop"]');
  const pool = builder.locator('[data-zone="sideboard"]');
  const deck = builder.locator('[data-zone="deck"]');
  await expect(deck.locator("[data-instance-id]")).toHaveCount(0);
  for (const id of draftedFoils) {
    // This run shows no owner printings, so the finish is read from the frozen
    // printing rows below rather than from a card face.
    const activation = pool.locator(`[data-instance-id="${id}"] > button`);
    await activation.scrollIntoViewIfNeeded();
    // Park the mouse off the board: a hovered stack card lifts above its
    // neighbours and would cover the copy being addressed.
    await page.mouse.move(0, 0);
    // The first point of the card the stack leaves exposed to hit testing.
    const point = await activation.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      const top = Math.max(0, rect.top);
      const bottom = Math.min(window.innerHeight, rect.bottom);
      for (let y = top + 2; y < bottom; y += 3) {
        for (const x of [rect.left + 12, rect.left + rect.width / 2, rect.right - 12]) {
          if (element.contains(document.elementFromPoint(x, y))) return { x, y };
        }
      }
      return null;
    });
    if (point === null) throw new Error(`Pool copy ${id} exposes no clickable area`);
    await page.mouse.click(point.x, point.y);
    await expect(deck.locator(`[data-instance-id="${id}"]`)).toHaveCount(1);
    await expect(pool.locator(`[data-instance-id="${id}"]`)).toHaveCount(0);
  }
  await expect(deck.locator("[data-instance-id]")).toHaveCount(3);

  await page.getByRole("button", { name: "Add Lands", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add Lands" });
  await expect(dialog.getByRole("button", { name: "Add Forest", exact: true })).toBeEnabled();
  await dialog.getByRole("button", { name: "Add Forest", exact: true }).evaluate((button) => {
    for (let copy = 0; copy < 40; copy++) (button as HTMLButtonElement).click();
  });
  await dialog.getByRole("button", { name: "Add Lands", exact: true }).click();
  await page.getByRole("button", { name: "Submit Deck", exact: true }).click();
  await page.getByRole("button", { name: /^Full Run/ }).click();
  await page.getByRole("button", { name: "Start Match", exact: true }).click();
  await expect(page).toHaveURL(/\/game\/[^?]+\?.*source=draft/);

  const gameUrl = new URL(page.url());
  const draftId = gameUrl.searchParams.get("draftId")!;
  const gameId = gameUrl.pathname.split("/").at(-1)!;
  const runKey = `phase-draft-run:${draftId}`;
  const run = (await draftRecord<DraftRun>(page, DRAFT_DB, runKey))!;
  const row = (name: string, set_code: string, collector_number: string) => expect.objectContaining({
    section: "main_deck", name, printing: { set_code, collector_number, finish: FOIL },
  });
  expect(run.playerMainPrintings).toEqual(expect.arrayContaining([
    row("Walking Corpse", "ISD", "126"), row("Forest", "OTJ", "276"),
  ]));
  const assertOpenedAndFallback = async (id: string) => {
    const { cards, registered } = await savedOpening(page, id);
    expect(registered).toEqual(expect.arrayContaining([
      row("Walking Corpse", "ISD", "126"), row("Forest", "OTJ", "276"),
    ]));
    expect(cards.map(({ name }) => name).sort()).toEqual([...run.playerDeck].sort());
    expect(cards).toEqual(expect.arrayContaining([
      expect.objectContaining({ name: "Walking Corpse", printing: expect.objectContaining({
        set_code: "ISD", collector_number: "126", finish: FOIL,
      }) }),
      expect.objectContaining({ name: "Forest", printing: expect.objectContaining({
        set_code: "OTJ", collector_number: "276", finish: FOIL,
      }) }),
    ]));
    const uncovered = cards.filter(({ name, printing }) =>
      name === "Forest" && printing?.set_code.toLowerCase() === "isd" && printing.collector_number === "262");
    expect(uncovered).toHaveLength(40);
    expect(uncovered.every(({ printing }) => printing?.finish === undefined)).toBe(true);
  };

  expect(run.activeMatch).toMatchObject({ draftId, gameId, resultCountAtLaunch: 0, botSeat: run.lastOpponentSeat });
  expect(run.opponentDeck).toHaveLength(40);
  expect(run.opponentMainPrintings).toEqual(expect.arrayContaining([row("Walking Corpse", "ISD", "126")]));
  expect(run.activeMatch?.opponentMainPrintings).toEqual(run.opponentMainPrintings);
  const assertBotCorpseFinish = async (id: string) => {
    const { cards, registered } = await savedOpening(page, id, 1);
    expect(registered).toEqual(expect.arrayContaining([row("Walking Corpse", "ISD", "126")]));
    expect(cards.map(({ name }) => name).sort()).toEqual([...run.opponentDeck].sort());
    const corpses = cards.filter(({ name }) => name === "Walking Corpse");
    expect(corpses.length).toBeGreaterThan(0);
    expect(corpses.every(({ printing }) => printing?.set_code === "ISD"
      && printing.collector_number === "126" && JSON.stringify(printing.finish) === JSON.stringify(FOIL))).toBe(true);
  };

  await assertOpenedAndFallback(gameId);
  await assertBotCorpseFinish(gameId);
  await page.reload();
  await assertOpenedAndFallback(gameId);
  await assertBotCorpseFinish(gameId);

  // Force the fresh loader through an injected handoff, then the valid
  // name-only publication and finally the run-only rebuild.
  const handoffKey = `phase:draft-deck:${gameId}`;
  const gameKey = `phase-game:${gameId}`;
  const payload = {
    player: { main_deck: run.playerDeck, sideboard: [], commander: [], companion: [] },
    opponent: { main_deck: run.opponentDeck, sideboard: [], commander: [] },
    ai_decks: [], booster_pack_pool: run.booster_pack_pool,
  };
  await page.goto("/");
  await draftRecord(page, GAME_DB, gameKey, "delete");
  await page.evaluate(({ key, payload }) => sessionStorage.setItem(key, JSON.stringify({
    ...payload,
    player: { ...payload.player, printings: [{
      section: "main_deck", name: "Walking Corpse", count: 1,
      printing: { set_code: "ISD", collector_number: "126" },
    }] },
  })), { key: handoffKey, payload });
  await page.goto(gameUrl.href);
  await expect(page.getByText("This draft run is unavailable. End Run to draft again.", { exact: true })).toBeVisible();
  expect(await draftRecord(page, GAME_DB, gameKey)).toBeUndefined();

  await page.evaluate(({ key, payload }) => sessionStorage.setItem(key, JSON.stringify(payload)), { key: handoffKey, payload });
  await page.goto(gameUrl.href);
  await assertOpenedAndFallback(gameId);
  await assertBotCorpseFinish(gameId);
  await expect.poll(() => page.evaluate((key) => sessionStorage.getItem(key), handoffKey)).toBeNull();

  await page.goto("/");
  await draftRecord(page, GAME_DB, gameKey, "delete");
  // Use the same explicit starting-player option as Game Setup so the
  // rebuild and concede assertions are independent of the opening roll.
  const rebuildUrl = new URL(gameUrl.href);
  rebuildUrl.searchParams.set("first", "play");
  await page.goto(rebuildUrl.href);
  await assertOpenedAndFallback(gameId);
  await assertBotCorpseFinish(gameId);

  // Conceding through the game menu records the result on the durable run.
  const keep = page.getByRole("button", { name: "Keep Hand", exact: true });
  await keep.click();
  await expect(keep).toBeHidden();
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Concede", exact: true }).click();
  await expect(page).toHaveURL(/\/draft\/quick\?resume=1/);
  await expect.poll(async () => (await draftRecord<DraftRun>(page, DRAFT_DB, runKey))?.results)
    .toEqual([{ gameId, result: "loss" }]);
  await draftRecord(page, DRAFT_DB, `phase-quick-draft:${draftId}`, "delete");
  await page.goto("/draft/quick?resume=1");
  await page.getByRole("button", { name: "Next Match", exact: true }).click();
  await expect(page).toHaveURL(/\/game\/[^?]+\?.*source=draft/);
  const nextId = new URL(page.url()).pathname.split("/").at(-1)!;
  expect(nextId).not.toBe(gameId);
  await assertOpenedAndFallback(nextId);
  await assertBotCorpseFinish(nextId);
  const nextRun = await draftRecord<DraftRun>(page, DRAFT_DB, runKey);
  expect(nextRun?.activeMatch).toMatchObject({
    draftId, gameId: nextId, resultCountAtLaunch: 1, botSeat: run.activeMatch?.botSeat,
  });
  expect(nextRun?.results).toEqual([{ gameId, result: "loss" }]);
  expect(nextRun?.opponentMainPrintings).toEqual(run.opponentMainPrintings);
  expect(nextRun?.activeMatch?.opponentMainPrintings).toEqual(run.opponentMainPrintings);
  await expect.poll(() => page.evaluate((id) =>
    sessionStorage.getItem(`phase:draft-deck:${id}`), nextId)).toBeNull();
  await page.reload();
  await assertBotCorpseFinish(nextId);

  const nextGameUrl = rebuildUrl.href.replace(gameId, nextId);
  const nextGameKey = `phase-game:${nextId}`;
  await page.goto("/");
  await draftRecord(page, GAME_DB, nextGameKey, "delete");
  await page.goto(nextGameUrl);
  await assertBotCorpseFinish(nextId);

  await page.goto("/");
  await draftRecord(page, GAME_DB, nextGameKey, "delete");
  await draftRecord<DraftRun>(page, DRAFT_DB, runKey, {
    put: {
      ...nextRun!,
      activeMatch: {
        ...nextRun!.activeMatch!,
        opponentMainPrintings: nextRun!.opponentMainPrintings!.map((entry) => ({
          ...entry, printing: { ...entry.printing, finish: undefined },
        })),
      },
    },
  });
  await page.goto(nextGameUrl);
  await expect(page.getByText("This draft run is unavailable. End Run to draft again.", { exact: true })).toBeVisible();
  expect(await draftRecord(page, GAME_DB, nextGameKey)).toBeUndefined();

  // Inject a compatible saved deck with a physical Forest and a virtual twin.
  // The current bot land policy selects virtual basics, so set up this input
  // at the durable boundary while exercising the production load and clamp.
  const forestRow: PrintingRow = {
    section: "main_deck", name: "Forest", count: 1,
    printing: { set_code: "OTJ", collector_number: "276", finish: FOIL },
  };
  const opponentDeck = [...nextRun!.opponentDeck];
  const virtualLands = opponentDeck.flatMap((name, index) => name === "Walking Corpse" ? [] : [index]);
  expect(virtualLands.length).toBeGreaterThanOrEqual(2);
  for (const index of virtualLands.slice(0, 2)) opponentDeck[index] = "Forest";
  const revisedRun = {
    ...nextRun!, opponentDeck,
    activeMatch: { ...nextRun!.activeMatch!, opponentDeck },
  };

  for (const mode of ["physical", "empty", "historical"] as const) {
    await page.goto("/");
    await draftRecord(page, GAME_DB, nextGameKey, "delete");
    const { playerMainPrintings: _player, opponentMainPrintings: _opponent, activeMatch: stage, ...older } = revisedRun;
    const { opponentMainPrintings: _staged, ...olderStage } = stage;
    const rows = mode === "physical" ? [...nextRun!.opponentMainPrintings!, forestRow]
      : mode === "empty" ? [] : undefined;
    await draftRecord<DraftRun>(page, DRAFT_DB, runKey, {
      put: {
        ...older,
        ...(mode === "empty" ? { playerMainPrintings: [] } : {}),
        ...(rows === undefined ? {} : { opponentMainPrintings: rows }),
        activeMatch: { ...olderStage, ...(rows === undefined ? {} : { opponentMainPrintings: rows }) },
      },
    });
    await page.goto(nextGameUrl);
    const { cards, registered } = await savedOpening(page, nextId, 1);
    expect(cards.map(({ name }) => name).sort()).toEqual([...opponentDeck].sort());
    const forests = cards.filter(({ name }) => name === "Forest");
    expect(forests).toHaveLength(opponentDeck.filter((name) => name === "Forest").length);
    const physical = forests.filter(({ printing }) => printing?.finish !== undefined);
    expect(physical).toEqual(mode === "physical" ? [
      expect.objectContaining({ printing: expect.objectContaining(forestRow.printing) }),
    ] : []);
    const uncovered = forests.filter(({ printing }) => printing?.finish === undefined);
    expect(uncovered).toHaveLength(forests.length - (mode === "physical" ? 1 : 0));
    for (const { printing } of uncovered) {
      expect(printing).toMatchObject({ set_code: "isd", collector_number: "262" });
    }
    if (mode === "physical") expect(registered).toEqual(expect.arrayContaining([forestRow]));

    const playerForests = (await savedOpening(page, nextId)).cards.filter(({ name }) => name === "Forest");
    expect(playerForests.length).toBeGreaterThan(40);
    for (const { printing } of playerForests) {
      expect(printing).toMatchObject({ set_code: "isd", collector_number: "262" });
      expect(printing?.finish).toBeUndefined();
    }
  }
});

test("Confirm Pick takes a click while it sits under the shell's sticky top row", { tag: "@smoke" }, async ({ page }) => {
  test.setTimeout(240_000);
  await serveFoilDraftData(page);
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Quick Draft/ }).click();
  await page.getByRole("button", { name: "Add a pack of Innistrad" }).click();
  await page.getByRole("button", { name: "Start Draft", exact: true }).click();
  await page.getByRole("button", { name: "Start Drafting", exact: true }).click();
  await expect(position(page, "Pack 1 Pick 1")).toBeVisible();

  // Pick Walking Corpse, then scroll the page until the middle of Confirm Pick
  // lies in the bottom edge of the sticky row (the row's transparent band below
  // its controls), where the row, not the button, used to take the click.
  await page.locator('[data-instance-id$="-1"] [data-pack-card-activation]').first().click();
  const confirm = page.getByRole("button", { name: "Confirm Pick", exact: true });
  await expect(confirm).toBeEnabled();
  const point = await page.evaluate(() => {
    const row = document.querySelector("[data-shell-top-row]")!;
    const button = document.querySelector("[data-confirm-pick]")!;
    const y = row.getBoundingClientRect().bottom - 3;
    const middle = () => {
      const box = button.getBoundingClientRect();
      return box.top + box.height / 2;
    };
    window.scrollBy(0, middle() - y);
    const box = button.getBoundingClientRect();
    const x = box.left + box.width / 2;
    const controls = Array.from(row.querySelectorAll("a, button, input")).some((control) => {
      const at = control.getBoundingClientRect();
      return x >= at.left && x <= at.right && y >= at.top && y <= at.bottom;
    });
    return { x, y, scrolled: window.scrollY > 0, onButton: Math.abs(middle() - y) <= 1, onControl: controls };
  });
  expect(point.scrolled).toBe(true);
  expect(point.onButton).toBe(true);
  expect(point.onControl).toBe(false);

  // A viewport click, not `confirm.click()`: that one refuses to fire while
  // another element covers the button, which is the failure under test.
  await page.mouse.click(point.x, point.y);
  await expect(position(page, "Pack 1 Pick 2")).toBeVisible();
});
