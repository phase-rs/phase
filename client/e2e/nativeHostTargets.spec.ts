/// <reference lib="dom" />
import { expect, test, type Locator, type Page } from "@playwright/test";
import { PROTOCOL_VERSION } from "../src/generated/protocol-versions";

/**
 * A server-hosted pod's host controls keep a 44 x 44 touch target on a phone
 * and a tablet, with the panel open: each control's rendered box is measured
 * on the built client. The host's seat is recovered through the real native
 * route from a scripted socket, as `nativeDraftFoil.spec.ts` recovers a
 * guest's, and the reconnect's answer carries the view and the host's offers.
 * The fixtures stay untyped: the e2e project cannot load the draft adapter,
 * which imports the draft WASM module.
 */

const endpoint = "wss://native-draft.example/ws";
const draftCode = "NAT002";
const playerToken = "native-draft-test-host-seat";

/** A seat spelled as core publishes it: an open seat is unnamed and disconnected. */
const seat = (seatIndex: number, displayName: string) => ({
  seat_index: seatIndex, display_name: displayName, is_bot: false, connected: displayName !== "",
  has_submitted_deck: false, pick_status: "NotDrafting", active_pack_count: 0, drafted_card_count: 0,
  face_up_draft_cards: [],
});
const HOST = seat(0, "Host");
const ALICE = seat(1, "Alice");

// ISD 126 and ISD 256, as the foil spec's pool prints them.
const pool = [
  {
    instance_id: "corpse", name: "Walking Corpse", set_code: "isd", collector_number: "126",
    colors: ["B"], cmc: 2, type_line: "Creature — Zombie", rarity: "common",
  },
  ...Array.from({ length: 39 }, (_, index) => ({
    instance_id: `swamp-${index}`, name: "Swamp", set_code: "isd", collector_number: "256",
    colors: [], cmc: 0, type_line: "Basic Land — Swamp", rarity: "common",
  })),
];

function view(overrides: Record<string, unknown>) {
  const cards = (overrides.pool ?? []) as typeof pool;
  return {
    status: "Lobby", kind: "Premier", launch_capability: "None", distribution: "PickAndPass",
    commanders_required: 0, current_pack_number: 0, pick_number: 0, pass_direction: "Left",
    current_pack: null, required_pick_count: 0, pick_selection_mode: "Direct",
    pool: cards, draft_effects: [],
    pool_groups: {
      color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: {
        creature_instance_ids: cards.filter((card) => card.name !== "Swamp").map((card) => card.instance_id),
        noncreature_instance_ids: cards.filter((card) => card.name === "Swamp").map((card) => card.instance_id),
      },
    },
    seats: [HOST, ALICE], cards_per_pack: 14, pick_steps_per_pack: 14, pack_count: 3, min_deck_size: 40,
    addable_cards: ["Swamp"], timer_remaining_ms: null, standings: [], current_round: 0,
    next_pairing_round: 1, tournament_format: "Swiss", pod_policy: "Casual",
    post_draft_play: "TournamentPairings", deck_submission_open: false, pairings: [],
    match_config: { match_type: "Bo1" },
    ...overrides,
  };
}

/** The readings the server publishes beside the host's view: its start readiness and the host's offers. */
function readings(start: Record<string, unknown>, offers: Record<string, unknown>) {
  return { start, host_offers: { override_matches: [], ...offers } };
}

/**
 * Seed the two halves of an already created host seat, answer its reconnect
 * with `view` and `published`, and open the native route.
 */
async function openHostSeat(page: Page, shown: unknown, published: unknown): Promise<void> {
  for (const file of ["/scryfall-data.json", "/scryfall-printings.json", "/scryfall-printings-singletons.json"]) {
    await page.route((url) => url.pathname === file, (route) => route.fulfill({ json: {} }));
  }
  await page.route("**/native-draft-bootstrap", (route) =>
    route.fulfill({ contentType: "text/html", body: "<!doctype html><title>Draft bootstrap</title>" }));
  await page.goto("/native-draft-bootstrap");
  await page.evaluate(async ({ endpoint, draftCode, playerToken }) => {
    const capabilityId = "native-draft-test-host-capability";
    const record = { capabilityId, endpoint, draftCode, seatIndex: 0, participant: "host", timestamp: Date.now() };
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

  await page.routeWebSocket(endpoint, (socket) => {
    socket.onMessage((raw) => {
      const message = JSON.parse(String(raw));
      if (message.type !== "ReconnectDraft") return;
      expect(message.data).toMatchObject({ draft_code: draftCode, player_token: playerToken });
      socket.send(JSON.stringify({
        type: "DraftCommandAccepted",
        data: {
          request_id: message.data.request_id,
          result: { type: "Reconnected", data: { view: shown, readings: published } },
        },
      }));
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
}

/** A touch control's rendered target: at least 44 x 44. */
async function expectTouchTarget(control: Locator): Promise<void> {
  await expect(control).toBeVisible();
  const box = await control.boundingBox();
  expect(box?.width ?? 0).toBeGreaterThanOrEqual(44);
  expect(box?.height ?? 0).toBeGreaterThanOrEqual(44);
}

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });

const LAYOUTS = [
  { device: "phone", use: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } },
  { device: "tablet", use: { viewport: { width: 1024, height: 768 }, hasTouch: true } },
] as const;

for (const { device, use } of LAYOUTS) {
  test.describe(`a native host's controls on a ${device}`, () => {
    test.use(use);

    test("keep a 44 px target on the lobby's seat replacement", async ({ page }) => {
      await openHostSeat(
        page,
        view({ status: "Lobby", seats: [HOST, seat(1, "")] }),
        readings({ filled_seats: [0], start: "WaitsForSeats" }, { replace_seats: [1] }),
      );
      await expect(page.getByRole("heading", { name: "Draft Pod Lobby" })).toBeVisible();
      await expectTouchTarget(button(page, "Replace Seat 2 with Bot"));
    });

    test("keep a 44 px target on the open panel over deck building", async ({ page }) => {
      await openHostSeat(
        page,
        view({ status: "Deckbuilding", pool, deck_submission_open: true, current_pack_number: 3, pick_number: 14 }),
        readings({ filled_seats: [], start: "PastLobby" }, { replace_seats: [1] }),
      );
      const disclosure = button(page, "Host Controls");
      // The collapsed disclosure, the compact mount over deck building, already keeps the floor.
      await expect(disclosure).toHaveAttribute("aria-expanded", "false");
      await expectTouchTarget(disclosure);
      await disclosure.click();
      await expect(disclosure).toHaveAttribute("aria-expanded", "true");
      await expectTouchTarget(disclosure);
      await expectTouchTarget(button(page, "Replace Alice with Bot"));
    });

    test("keep a 44 px target on every host control between matches", async ({ page }) => {
      await openHostSeat(
        page,
        view({
          status: "RoundComplete", current_round: 1, next_pairing_round: 2,
          pairings: [{
            round: 1, table: 1, seat_a: 0, name_a: "Host", seat_b: 1, name_b: "Alice",
            match_id: "m1", status: "Complete", winner_seat: 0, score_a: 1, score_b: 0,
          }],
        }),
        readings({ filled_seats: [], start: "PastLobby" }, {
          replace_seats: [1],
          override_matches: ["m1"],
          override_results: [{ match_id: "m1", winner_seats: [0, 1, null] }],
          advance_round: 2,
        }),
      );
      await expect(page.getByRole("heading", { name: "Round Complete" })).toBeVisible();
      for (const name of ["Host", "Alice", "Draw", "Replace Alice with Bot", "Start Next Round"]) {
        await expectTouchTarget(button(page, name));
      }
    });
  });
}

/** Whether two rendered boxes share any area. */
function overlaps(
  a: { x: number; y: number; width: number; height: number },
  b: { x: number; y: number; width: number; height: number },
): boolean {
  return a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;
}

/**
 * The native host's controls clear the desktop Deck builder's footer: neither
 * the footer (deck status, readiness and Submit) nor Submit shares any area
 * with the host panel, and Submit's own center reaches Submit. The panel is
 * the strip in the page's flow, the only host panel mounted.
 */
async function expectFooterClear(page: Page): Promise<void> {
  const panel = page.locator("[data-native-host-controls]");
  await expect(panel).toHaveCount(1);
  const submit = button(page, "Submit Deck");
  // The desktop Deck rail's footer: its curve, deck status, readiness and Submit.
  const footer = page.locator("[data-builder-deck-footer]");
  await expect(footer).toBeVisible();
  await submit.scrollIntoViewIfNeeded();
  await expect(submit).toBeInViewport();
  const panelBox = await panel.boundingBox();
  expect(panelBox).not.toBeNull();
  for (const target of [footer, submit]) {
    const box = await target.boundingBox();
    expect(box).not.toBeNull();
    expect(overlaps(panelBox!, box!), "the host controls overlap the Deck footer").toBe(false);
  }
  expect(await submit.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return element.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
  }), "Submit's center reaches Submit").toBe(true);
  await expect(panel).toHaveAttribute("data-native-host-controls", "inline");
}

// Merge review F1: on desktop a native host's controls sit in the strip the
// deck build and the round-complete screen reserve above the Deck builder,
// collapsed or open, and never over its footer or Submit.
test.describe("a native host's controls on a desktop Deck builder", () => {
  test.use({ viewport: { width: 1280, height: 720 } });

  test("clear the deck build's footer and Submit, collapsed and open", async ({ page }) => {
    await openHostSeat(
      page,
      view({ status: "Deckbuilding", pool, deck_submission_open: true, current_pack_number: 3, pick_number: 14 }),
      readings({ filled_seats: [], start: "PastLobby" }, { replace_seats: [1] }),
    );
    const disclosure = button(page, "Host Controls");
    await expect(disclosure).toHaveAttribute("aria-expanded", "false");
    await expectFooterClear(page);
    await disclosure.click();
    await expect(disclosure).toHaveAttribute("aria-expanded", "true");
    await expect(button(page, "Replace Alice with Bot")).toBeVisible();
    await expectFooterClear(page);
  });

  test("clear the between-rounds editor's footer and Submit", async ({ page }) => {
    await openHostSeat(
      page,
      view({
        status: "RoundComplete", current_round: 1, next_pairing_round: 2, pool, deck_submission_open: true,
        pairings: [{
          round: 1, table: 1, seat_a: 0, name_a: "Host", seat_b: 1, name_b: "Alice",
          match_id: "m1", status: "Complete", winner_seat: 0, score_a: 1, score_b: 0,
        }],
      }),
      readings({ filled_seats: [], start: "PastLobby" }, {
        replace_seats: [1],
        override_matches: ["m1"],
        override_results: [{ match_id: "m1", winner_seats: [0, 1, null] }],
        advance_round: 2,
      }),
    );
    await expect(page.getByRole("heading", { name: "Round Complete" })).toBeVisible();
    await button(page, "Edit Deck").click();
    // Every offer is open between rounds: Advance, the result choices and Replace.
    for (const name of ["Start Next Round", "Draw", "Replace Alice with Bot"]) {
      await expect(button(page, name)).toBeVisible();
    }
    await expectFooterClear(page);
  });
});
