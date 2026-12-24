/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type WebSocketRoute } from "@playwright/test";
import { PROTOCOL_VERSION } from "../src/generated/protocol-versions";
import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";

// The shard prefix width this build declares; the printings route serves the
// full catalog and every shard of that width from one map.
const width = printingsFixtureWidth(JSON.parse(readFileSync(new URL("../../data-files.json", import.meta.url), "utf8")));

const endpoint = "wss://native-draft.example/ws";
const draftCode = "NAT001";
const playerToken = "native-draft-test-seat";

// ISD 126 was printed with both finishes. The IDs distinguish the opened
// copies even when the build has no generated printing or image catalogs.
// The fixtures stay untyped: the e2e project cannot load the draft adapter,
// which imports the draft WASM module.
const twins = (["nonfoil", "foil"] as const).map((finish) => ({
  instance_id: `corpse-${finish}`, name: "Walking Corpse", set_code: "isd", collector_number: "126",
  printing: {
    set_code: "isd", collector_number: "126",
    ...(finish === "foil" ? { finish: { foil: "standard" }, resolved_finish: { foil: "standard" } } : {}),
  },
  colors: ["B"], cmc: 2, type_line: "Creature — Zombie", rarity: "common",
}));
const swamps = Array.from({ length: 39 }, (_, index) => ({
  instance_id: `swamp-${index}`, name: "Swamp", set_code: "isd", collector_number: "256",
  colors: [], cmc: 0, type_line: "Basic Land — Swamp", rarity: "common",
}));
const view = {
  status: "Deckbuilding", kind: "Premier", launch_capability: "None", distribution: "PickAndPass",
  commanders_required: 0, current_pack_number: 3, pick_number: 14, pass_direction: "Left",
  current_pack: null, required_pick_count: 0, pick_selection_mode: "Direct",
  pool: [...twins, ...swamps], draft_effects: [],
  pool_groups: {
    color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
    type_filter_options: [], color_filter_options: [],
    color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: null },
    workspace_row_classification: {
      creature_instance_ids: twins.map((card) => card.instance_id),
      noncreature_instance_ids: swamps.map((card) => card.instance_id),
    },
  },
  seats: [], cards_per_pack: 14, pick_steps_per_pack: 14, pack_count: 3, min_deck_size: 40,
  addable_cards: ["Swamp"], timer_remaining_ms: null, standings: [], current_round: 0,
  next_pairing_round: 1, tournament_format: "Swiss", pod_policy: "Competitive",
  post_draft_play: "TournamentPairings", deck_submission_open: true, pairings: [],
  match_config: { match_type: "Bo1" },
};

function accept(socket: WebSocketRoute, requestId: number, result: unknown) {
  socket.send(JSON.stringify({
    type: "DraftCommandAccepted",
    data: { request_id: requestId, result },
  }));
}

test("native draft confirmation sends the selected physical twin", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  const oracleId = "fea95888-e16a-4209-9cd4-623f7f4d2f67";
  const printingId = "8e033384-3334-4082-9541-f2443d3bc424";
  const image = `https://cards.scryfall.io/normal/front/8/e/${printingId}.jpg`;
  await page.route((url) => url.pathname === "/scryfall-data.json", (route) => route.fulfill({
    json: {
      "walking corpse": {
        oracle_id: oracleId, name: "Walking Corpse", layout: "normal", type_line: "Creature — Zombie",
        mana_cost: "{1}{B}", cmc: 2, colors: ["B"], color_identity: ["B"], keywords: [],
        face_names: ["walking corpse"], faces: [{ normal: image, orientation: "portrait" }],
      },
    },
  }));
  const catalog = {
    [oracleId]: [{
      id: printingId, set: "isd", collector_number: "126", finishes: ["nonfoil", "foil"],
      set_name: "Innistrad", released_at: "2011-09-30", border_color: "black",
      frame_effects: [], full_art: false, games: ["paper", "mtgo"], promo_types: [],
      faces: [{ normal: image }],
    }],
  };
  await page.route((url) => /^\/scryfall-printings(?:-shard-[0-9a-f]+)?\.json$/.test(url.pathname), (route) => {
    const fileName = new URL(route.request().url()).pathname.split("/").pop() ?? "";
    return route.fulfill({ json: printingsFixtureBody(catalog, fileName, width) ?? {} });
  });
  await page.route((url) => url.pathname === "/scryfall-printings-singletons.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://cards.scryfall.io/**", (route) => route.fulfill({
    contentType: "image/svg+xml",
    body: '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#303749"/></svg>',
  }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41, state: { language: "en", showOwnerPrintings: true, showFoilEffects: true },
    }));
  });

  await page.route("**/native-draft-bootstrap", (route) =>
    route.fulfill({ contentType: "text/html", body: "<!doctype html><title>Draft bootstrap</title>" }));
  await page.goto("/native-draft-bootstrap");
  await page.evaluate(async ({ endpoint, draftCode, playerToken }) => {
    // Seed the two halves of an already joined seat, then exercise the real
    // native route's recovery, socket handshake, and builder.
    const capabilityId = "native-draft-test-capability";
    const record = { capabilityId, endpoint, draftCode, seatIndex: 1, participant: "guest", timestamp: Date.now() };
    const store = "phase-draft-session";
    await new Promise<void>((resolve, reject) => {
      const open = indexedDB.open(store, 1);
      open.onupgradeneeded = () => open.result.createObjectStore(store);
      open.onerror = () => reject(open.error);
      open.onsuccess = () => {
        const db = open.result;
        const txn = db.transaction(store, "readwrite");
        txn.objectStore(store).put({ ...record, playerToken }, `phase-native-draft-capability:${capabilityId}`);
        txn.onerror = () => reject(txn.error);
        txn.oncomplete = () => {
          db.close();
          resolve();
        };
      };
    });
    localStorage.setItem("phase-active-draft-guest", JSON.stringify({ ...record, transport: "native" }));
  }, { endpoint, draftCode, playerToken });

  const wireSubmissions: Array<{
    socket: WebSocketRoute;
    requestId: number;
    action: { type: string; data: { seat: number; main_deck: string[]; copy_selection?: (string | null)[] } };
  }> = [];
  await page.routeWebSocket(endpoint, (socket) => {
    socket.onMessage((raw) => {
      const message = JSON.parse(String(raw));
      const data = message.data;
      if (message.type === "ReconnectDraft") {
        expect(data).toMatchObject({ draft_code: draftCode, player_token: playerToken });
        accept(socket, data.request_id, { type: "Reconnected", data: { view } });
      } else if (message.type === "DraftAction") {
        expect(data.draft_code).toBe(draftCode);
        wireSubmissions.push({ socket, requestId: data.request_id, action: data.action });
      }
    });
    socket.send(JSON.stringify({
      type: "ServerHello",
      data: {
        server_version: "0.0.0-test", build_commit: "test", protocol_version: PROTOCOL_VERSION,
        mode: "Full", command_correlation: "CommandIdV1",
      },
    }));
  });

  await page.goto("/draft-pod?entry=native");
  const builder = page.locator('[data-responsive-builder-layout="desktop"]');
  const pool = builder.locator('[data-zone="sideboard"]');
  const deck = builder.locator('[data-zone="deck"]');
  // Drafted cards open in the Pool: every exact physical copy is there and the
  // Deck starts empty.
  const physicalIds = [...twins, ...swamps].map((card) => card.instance_id);
  await expect(pool.locator('[data-instance-id="corpse-nonfoil"] button')).toBeVisible();
  for (const id of physicalIds) await expect(pool.locator(`[data-instance-id="${id}"]`)).toHaveCount(1);
  await expect(deck.locator("[data-instance-id]")).toHaveCount(0);
  const poolNonfoil = pool.locator('[data-instance-id="corpse-nonfoil"] button');
  const poolFoil = pool.locator('[data-instance-id="corpse-foil"] button');
  await expect(poolNonfoil.getByRole("img", { name: "Walking Corpse" })).toBeVisible();
  await expect(poolFoil.getByRole("img", { name: "Walking Corpse" })).toBeVisible();
  await expect(poolFoil.locator('[data-card-foil="standard"]')).toBeVisible();
  await expect(poolNonfoil.locator("[data-card-foil]")).toHaveCount(0);

  // Build the Deck through the real Pool cards: each exact copy is clicked on
  // the part of it the stack leaves exposed, and lands in the Deck by identity.
  for (const id of [...swamps.map((card) => card.instance_id), "corpse-foil"]) {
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
  }
  await expect(deck.locator("[data-instance-id]")).toHaveCount(40);
  for (const card of swamps) await expect(deck.locator(`[data-instance-id="${card.instance_id}"]`)).toHaveCount(1);
  await expect(deck.locator('[data-instance-id="corpse-foil"]')).toHaveCount(1);
  await expect(deck.locator('[data-instance-id="corpse-nonfoil"]')).toHaveCount(0);
  await expect(pool.locator("[data-instance-id]")).toHaveCount(1);
  await expect(pool.locator('[data-instance-id="corpse-nonfoil"]')).toHaveCount(1);

  const submit = page.getByRole("button", { name: "Submit Deck", exact: true });
  await submit.click();
  const confirm = page.getByRole("button", { name: "Confirm Submission" });
  await expect(confirm).toBeVisible();
  expect(wireSubmissions).toHaveLength(0);
  await confirm.click();
  await expect.poll(() => wireSubmissions.length).toBe(1);
  const [{ socket, requestId, action }] = wireSubmissions;
  expect(action).toMatchObject({ type: "SubmitDeck", data: { seat: 1 } });
  expect(requestId).toEqual(expect.any(Number));
  const { main_deck: names, copy_selection: copies } = action.data;
  expect(names).toHaveLength(40);
  expect(copies).toHaveLength(names.length);
  expect(copies?.filter((_, index) => names[index] === "Walking Corpse")).toEqual(["corpse-foil"]);

  const accepted = {
    type: "Applied",
    data: {
      prompt_id: null,
      view: { ...view, status: "Pairing", deck_submission_open: false, submitted_main_deck: names },
    },
  };
  const pairings = page.getByRole("heading", { name: "Tournament Pairings" });
  accept(socket, requestId + 1, {
    ...accepted,
    data: { ...accepted.data, view: { ...accepted.data.view, status: "Complete" } },
  });
  await expect(submit).toBeDisabled();
  await expect(pairings).toHaveCount(0);
  accept(socket, requestId, accepted);
  await expect(pairings).toBeVisible();
});
