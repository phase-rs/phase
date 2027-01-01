// Browser callbacks in this Node test need the DOM library.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> };
};
const native = envelope.data.state;
const forest = {
  name: "Forest", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};
const handIds = [1, 2, 3]; // The middle card is upright and clear of its neighbours at its centre.
const hand = "[data-hand-card]";
const face = "[data-hand-card-face]";
const bar = "[data-player-bar-layout]";

function stateWithHand(seats: number, count = handIds.length) {
  const seatOrder = Array.from({ length: seats }, (_, seat) => seat);
  const ids = Array.from({ length: count }, (_, index) => index + 1);
  return {
    ...native,
    objects: Object.fromEntries(ids.map((id) => [id, {
      id, card_id: id, owner: 0, controller: 0, zone: "Hand", tapped: false, face_down: false,
      flipped: false, transformed: false, damage_marked: 0, dealt_deathtouch_damage: false,
      attached_to: null, attachments: [], counters: {}, name: forest.name, power: null,
      toughness: null, loyalty: null, defense: null, card_types: forest.card_type, mana_cost: forest.mana_cost,
      keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [],
      static_definitions: [], color: [], base_power: null, base_toughness: null,
      base_keywords: [], base_color: [], timestamp: id, entered_battlefield_turn: null,
    }])),
    battlefield: [], stack: [], exile: [], command_zone: [], next_object_id: count + 1,
    players: seatOrder.map((seat) => ({
      ...native.players[0], id: seat, hand: seat === 0 ? ids : [], library: [], graveyard: [],
    })),
    seat_order: seatOrder,
    format_config: seats === 2 ? native.format_config : {
      ...(native.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats,
    },
    phase: "PreCombatMain", active_player: 0, priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function load(page: Page, width: number, height: number, seats: number, count = handIds.length) {
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", animationSpeedMultiplier: 0, boardBackground: "none", nativeEngineEnabled: false,
        // The approved desktop/tablet hand size: large cards still never shrank
        // for hand count, so the 15-card width check below can see a regression.
        cardSize: "large",
        logPanelLastChoice: "closed", priorityPassingMode: "FullControl",
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
        // Let the lifted source paint before the preview takes over its face.
        // The preview mode itself is deliberately left at the production default.
        cardPreviewHoverDelayMs: 1000,
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateWithHand(seats, count)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator(hand)).toHaveCount(count);
  // Start off the hand even if the Load button was above it.
  await page.mouse.move(10, 10);
}

for (const [width, height] of [[1440, 900], [2000, 860], [1024, 1366], [3840, 2160]] as const) {
  for (const seats of [2, 4]) {
    test(`hand peek, unclipped hover and full-size inspect at ${width}x${height} with ${seats} players`, async ({ page }) => {
      await load(page, width, height, seats);
      await expect(page.locator(bar)).toBeVisible();
      const middleFace = page.locator(hand).nth(1).locator(face);
      const preview = page.locator("[data-card-preview]");
      await expect(preview).toHaveCount(0);

      const restingGeometry = () => page.locator(`${hand} ${face}`).evaluateAll((nodes, bar) => {
        const barTop = document.querySelector(bar)!.getBoundingClientRect().top;
        const boxes = nodes.map((node) => node.getBoundingClientRect().toJSON() as DOMRect);
        return { barTop, boxes };
      }, bar);

      await test.step("resting cards peek in landscape and fit above the bar in portrait", async () => {
        await expect(async () => {
          const { barTop, boxes } = await restingGeometry();
          for (const box of boxes) {
            const exposed = Math.min(barTop, box.bottom) - Math.max(0, box.top);
            expect(exposed, "the card has a visible portion above the bar").toBeGreaterThan(8);
            if (width > height) {
              // Over half of a card stands above the bar (0.55 of its height), plus a tilted card's corner.
              expect(exposed, "resting peek height").toBeLessThanOrEqual(height * 0.16 + 4);
            } else {
              // An upright screen shows half of each card, the rest running on behind the bar.
              expect(box.top, "the tilted card is on screen").toBeGreaterThanOrEqual(0);
              expect(exposed, "about half of the card stands above the bar").toBeLessThanOrEqual(box.height * 0.65);
            }
          }
        }).toPass({ timeout: 5_000 });
      });

      await test.step("the resting hand's clip edge is the bar top", async () => {
        // The band pins the hand row's bottom to the bar top; a hand taller
        // than its row overflows upward instead of below the bar.
        await expect.poll(() => page.evaluate((sel) => {
          const barTop = document.querySelector(sel)!.getBoundingClientRect().top;
          const liftBottom = document.querySelector("[data-hand-lift]")!.getBoundingClientRect().bottom;
          const layerBottoms = Array.from(
            document.querySelectorAll("[data-hand-peek]"),
            (node) => node.getBoundingClientRect().bottom,
          );
          return Math.max(
            Math.abs(liftBottom - barTop),
            ...layerBottoms.map((bottom) => Math.abs(bottom - barTop)),
          );
        }, bar), { message: "hand content bottom is the bar top" }).toBeLessThanOrEqual(1);
      });

      await test.step("resting cards run on behind the bar, and its controls still win", async () => {
        const { barTop, boxes } = await restingGeometry();
        if (width > height) {
          expect(Math.max(...boxes.map((box) => box.bottom)), "a resting card continues past the bar top")
            .toBeGreaterThan(barTop + 1);
          // Boxes reach past a clip; a hit test does not. The card must be there, under the bar.
          expect(await page.locator(hand).evaluateAll((cards, sel) => {
            const barNode = document.querySelector(sel)!;
            const top = barNode.getBoundingClientRect().top;
            const seen = { behind: false, over: false };
            for (const card of cards) {
              const rect = card.getBoundingClientRect();
              for (let y = top + 3; y < Math.min(rect.bottom, innerHeight); y += 4) {
                const layers = document.elementsFromPoint(rect.left + rect.width / 2, y);
                const at = layers.findIndex((node) => card.contains(node));
                if (at < 0) continue;
                seen.behind = true;
                if (layers.findIndex((node) => barNode.contains(node)) > at) seen.over = true;
              }
            }
            return seen;
          }, bar), "the resting card runs on behind the bar, never over it").toEqual({ behind: true, over: false });
        }
        expect(await page.locator(`${bar} button`).evaluateAll((buttons) => buttons
          .filter((button) => {
            const box = button.getBoundingClientRect();
            if (box.width === 0 || box.height === 0) return false;
            const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
            return hit?.closest("[data-hand-card]") != null;
          })
          .map((button) => button.getAttribute("aria-label") ?? button.textContent)),
        "bar controls a hand card takes the tap from").toEqual([]);
      });

      await test.step("hover lifts the whole card without clipping its face", async () => {
        const resting = (await middleFace.boundingBox())!;
        await page.mouse.move(resting.x + resting.width / 2, resting.y + 12);
        await expect.poll(() => middleFace.evaluate((node, restingTop) => {
          const rect = node.getBoundingClientRect();
          if (rect.top >= restingTop - 8 || rect.top < 0 || rect.bottom > innerHeight
            || rect.left < 0 || rect.right > innerWidth) return false;
          // A transparent source remains hittable after the zoom takes its
          // paint; demand the lifted face itself before that handoff.
          for (let el: Element | null = node; el; el = el.parentElement) {
            const style = getComputedStyle(el);
            if (style.opacity !== "1" || style.visibility !== "visible") return false;
          }
          // The middle card is upright. Sample along all four edges and in the
          // middle, just inside the rounded corners.
          return [0.08, 0.5, 0.92].every((dy) => [0.08, 0.5, 0.92].every((dx) =>
            document.elementsFromPoint(rect.left + rect.width * dx, rect.top + rect.height * dy)
              .some((hit) => node.contains(hit)),
          ));
        }, resting.y), {
          message: "the lifted face is opaque, on screen and unclipped",
          intervals: [20, 50, 100],
        }).toBe(true);
      });

      await test.step("default hand-origin inspect draws at least 55% of the viewport", async () => {
        await expect(preview).toBeVisible();
        // Measure the art, not the wrapper or the optional keyboard hint below it.
        const art = preview.getByRole("img", { name: "Forest", exact: true });
        await expect(art).toBeVisible();
        await expect(art).toBeInViewport({ ratio: 0.99 });
        await expect.poll(async () => (await art.boundingBox())?.height ?? 0, {
          message: "hand inspect art height",
        }).toBeGreaterThanOrEqual(height * 0.55);
        expect((await art.boundingBox())!.width, "hand inspect art width").toBeGreaterThanOrEqual(190);
      });
    });
  }
}

test("a hovered slim hand card straightens upright and stays there", async ({ page }) => {
  await load(page, 1440, 900, 2);
  const card = page.locator(hand).first();
  const angle = () => card.evaluate((node) => {
    const transform = getComputedStyle(node).transform;
    const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return Math.atan2(matrix.b, matrix.a) * 180 / Math.PI;
  });
  await expect.poll(angle, { message: "the edge card rests at its fan tilt" }).toBeLessThan(-2);
  const box = (await card.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + 20);
  await page.waitForTimeout(80);
  await page.mouse.move(box.x + box.width / 2 + 1, box.y + 20);
  await expect.poll(angle, { message: "the lifted card is upright" }).toBeGreaterThan(-0.5);
  // Straightening moves the card under a stationary pointer: it must not leave
  // the hover, tilt back and enter again.
  await page.waitForTimeout(500);
  expect(Math.abs(await angle()), "the card stays upright under a still pointer").toBeLessThan(0.5);
});

test("a sideways drag grabbed high on a lifted card reorders the hand", async ({ page }) => {
  await load(page, 1440, 900, 2);
  const order = () => page.locator(hand).evaluateAll(
    (nodes) => nodes.map((node) => Number(node.getAttribute("data-object-id"))),
  );
  const middle = page.locator(hand).nth(1).locator(face);
  const resting = (await middle.boundingBox())!;
  await page.mouse.move(resting.x + resting.width / 2, resting.y + 12);
  // The lifted face reaches well above the resting peek.
  await expect.poll(async () => (await middle.boundingBox())!.y).toBeLessThan(resting.y - 40);
  await page.waitForTimeout(300);
  const lifted = (await middle.boundingBox())!;
  const next = (await page.locator(hand).nth(2).locator(face).boundingBox())!;
  const x = lifted.x + lifted.width / 2;
  const y = lifted.y + 10;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(next.x + next.width * 0.75, y, { steps: 20 });
  await page.mouse.up();
  await expect.poll(order, { message: "the dragged card moved one slot right" }).toEqual([1, 3, 2]);
});

test("a 15-card slim hand keeps the 5-card width and stays inside the viewport", async ({ page }) => {
  const cardWidth = async (count: number) => {
    await load(page, 1024, 768, 2, count);
    return page.locator(`${hand} ${face}`).first().evaluate((node) => Number.parseFloat(getComputedStyle(node).width));
  };
  const five = await cardWidth(5);
  const fifteen = await cardWidth(15);
  expect(Math.abs(fifteen - five), "card width is independent of hand size").toBeLessThan(0.5);
  const boxes = await page.locator(`${hand} ${face}`).evaluateAll(
    (nodes) => nodes.map((node) => node.getBoundingClientRect().toJSON() as DOMRect),
  );
  for (const box of boxes) {
    expect(box.left, "the fan starts on screen").toBeGreaterThanOrEqual(-1);
    expect(box.right, "the fan ends on screen").toBeLessThanOrEqual(1025);
    expect(box.top, "no resting card rises off the top edge").toBeGreaterThanOrEqual(-1);
  }
});

test.describe("on a touch phone", () => {
  test.use({ hasTouch: true, isMobile: true });

  test("the player hand does not use the slim peek layout at 375x812", async ({ page }) => {
    await load(page, 375, 812, 2);
    await expect(page.locator("[data-player-hand]")).toBeAttached();
    await expect(page.locator("[data-slim-player-hand]")).toHaveCount(0);
  });
});
