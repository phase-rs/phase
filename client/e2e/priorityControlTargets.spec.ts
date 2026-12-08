/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

// Where a pointer lands, not what a handler does: the info badge sits on the
// corner of the control and must not take taps meant for the mode tile beside
// it. Real WASM adapter, real layout, real pointer coordinates.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const native = envelope.data.state as { players: Array<Record<string, unknown>> } & Record<string, unknown>;
const template = native.players[0];
const objectContract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"));
if (!objectContract || typeof objectContract !== "object" || Array.isArray(objectContract)) {
  throw new Error("GameObject contract fixture is not an object");
}
// A nonempty hand, so the Hand button (HandBadge returns null for an empty hand)
// mounts in the status row directly above the control: the neighbour the badge's
// target must not cover.
const FOREST = 1;
const forestCard = { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] };
const handForest = {
  ...objectContract,
  id: FOREST, card_id: 1, owner: 0, controller: 0, zone: "Hand",
  name: "Forest", base_name: "Forest",
  card_types: forestCard, base_card_types: forestCard,
  mana_cost: { type: "NoCost" }, base_mana_cost: { type: "NoCost" },
  power: null, base_power: null, toughness: null, base_toughness: null, loyalty: null, base_loyalty: null,
  color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
  trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
  replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1,
};
function stateFor(seats: number) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  return {
    ...native,
    turn_number: 2,
    active_player: 0,
    phase: "PreCombatMain",
    ...(seats > 2 ? {
      format_config: { ...(native.format_config as Record<string, unknown>), format: "FreeForAll", starting_life: 40, min_players: 2, max_players: seats },
    } : {}),
    players: ids.map((id) => ({ ...template, id, library: [], hand: id === 0 ? [FOREST] : [], graveyard: [] })),
    seat_order: ids,
    objects: { [FOREST]: handForest }, battlefield: [], stack: [], exile: [], command_zone: [], next_object_id: 2,
    priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}
const database = {
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
};

async function loadControl(page: Page, seats = 2): Promise<Locator> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, masterVolume: 0,
        sfxVolume: 0, musicVolume: 0, priorityPassingMode: "Standard", cardPreviewMode: "side", boardBackground: "none",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateFor(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const control = page.getByTestId("priority-control");
  await expect(control).toBeVisible();
  return control;
}

const LAYOUTS = [
  { name: "four columns (desktop)", viewport: { width: 1440, height: 900 }, columns: 4 },
  { name: "two columns (tablet portrait)", viewport: { width: 768, height: 1024 }, columns: 2 },
];

for (const layout of LAYOUTS) {
  test(`the info badge and the mode tiles have disjoint pointer targets: ${layout.name}`, async ({ page }) => {
    await page.setViewportSize(layout.viewport);
    const control = await loadControl(page);
    const group = control.getByRole("group");
    const tiles = group.getByRole("button");
    await expect(tiles).toHaveCount(4);
    const badge = control.getByRole("button", { name: "What the priority modes do" });

    // Each tile column count, as laid out.
    const columns = await group.evaluate((element) => getComputedStyle(element).gridTemplateColumns.split(" ").length);
    expect(columns).toBe(layout.columns);

    // Every point on a grid inside each visible tile lands on that tile, not on the badge.
    // The tile boxes are read in the same task as the hit test, so a late layout
    // change between reading a box and probing it cannot mix two layouts.
    const missesAtTiles = () => group.evaluate((element) => {
      const found: string[] = [];
      const buttons = Array.from(element.querySelectorAll("button"));
      buttons.forEach((button, index) => {
        const box = button.getBoundingClientRect();
        for (const fx of [0.02, 0.25, 0.5, 0.75, 0.98]) {
          for (const fy of [0.05, 0.5, 0.95]) {
            const hit = document.elementFromPoint(box.x + box.width * fx, box.y + box.height * fy)
              ?.closest("button")?.getAttribute("aria-label") ?? null;
            if (hit !== button.getAttribute("aria-label")) found.push(`tile ${index} at ${fx},${fy}: ${hit}`);
          }
        }
      });
      return found;
    });
    await expect.poll(missesAtTiles).toEqual([]);
    expect(await missesAtTiles()).toEqual([]);

    // A real tap on the outer corner of the top-right tile selects it and leaves help closed.
    const topRight = tiles.nth(layout.columns === 4 ? 3 : 1);
    const tileBox = await topRight.boundingBox();
    if (!tileBox) throw new Error("tile has no box");
    // Start from a different mode, so the selection below can only come from this tap.
    await tiles.nth(0).click();
    await expect(topRight).toHaveAttribute("aria-pressed", "false");
    await page.mouse.click(tileBox.x + tileBox.width - 2, tileBox.y + 2);
    await expect(topRight).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("priority-control-info")).toHaveCount(0);
    // Back to Normal, so a standing Auto-pass does not run the game on under the rest of the test.
    await tiles.nth(1).click();
    await expect(tiles.nth(1)).toHaveAttribute("aria-pressed", "true");

    // The badge itself opens help, and so does the part of its target to its
    // right. The target grows only rightward (the status row above and the tiles
    // below leave no vertical room), and most of that growth falls off-screen or
    // under the game log, so the usable target is far below 44 px: a one-off
    // viewport-clipped scan measured 23-27 x 17 px. This test checks where taps
    // land, not the target's size; the probe below is kept inside the viewport.
    const badgeBox = await badge.boundingBox();
    if (!badgeBox) throw new Error("badge has no box");
    const helpAt = async (x: number, y: number) => page.evaluate(([px, py]) =>
      document.elementFromPoint(px, py)?.closest("button")?.getAttribute("aria-label") ?? null, [x, y]);
    await page.mouse.click(badgeBox.x + badgeBox.width / 2, badgeBox.y + badgeBox.height / 2);
    await expect(page.getByTestId("priority-control-info")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("priority-control-info")).toHaveCount(0);
    // Right of the badge, inside the viewport (on a narrow screen the badge sits near its edge).
    const rightX = Math.min(badgeBox.x + badgeBox.width + 8, layout.viewport.width - 2);
    expect(await helpAt(rightX, badgeBox.y + badgeBox.height / 2)).toBe("What the priority modes do");

    // With the hand mounted, the Hand button may sit where the old upward target
    // reached (28 px above and 28 px right of the badge). Wherever the two meet, a
    // tap there opens the hand and leaves help closed.
    const handButton = page.getByRole("button", { name: /full hand/i });
    // At desktop width the status row, and so the Hand button, must be mounted next
    // to the control, or this check is vacuous.
    if (layout.columns === 4) await expect(handButton).toBeVisible();
    const handBox = await handButton.isVisible() ? await handButton.boundingBox() : null;
    const oldTarget = { left: badgeBox.x, right: badgeBox.x + badgeBox.width + 28, top: badgeBox.y - 28 };
    const meets = handBox !== null
      && handBox.x + handBox.width > oldTarget.left && handBox.x < oldTarget.right
      && handBox.y + handBox.height > oldTarget.top && handBox.y < badgeBox.y;
    if (layout.columns === 4) expect(meets, "the Hand button sits in the old badge target at desktop width").toBe(true);
    // Below the desktop breakpoint the status row (and its Hand button) is not drawn
    // above the control, so the only neighbours are the tiles; say so rather than skip.
    if (layout.columns === 2) await expect(page.getByTestId("action-rail-status-row")).toBeHidden();
    if (meets && handBox) {
      // On the button's centre line, just inside its right end and inside the old target.
      const y = handBox.y + handBox.height / 2;
      const x = Math.max(oldTarget.left + 1, handBox.x + handBox.width - 3);
      expect(y).toBeGreaterThanOrEqual(oldTarget.top);
      expect(await helpAt(x, y)).toMatch(/full hand/i);
      await page.mouse.move(10, 10);
      await page.mouse.click(x, y);
      await expect(page.getByRole("dialog")).toBeVisible();
      await expect(page.getByTestId("priority-control-info")).toHaveCount(0);
      await page.keyboard.press("Escape");
      await expect(page.getByRole("dialog")).toHaveCount(0);
    }

    // Nothing above the badge is its target: the status row sits there.
    for (const dy of [4, 12, 24]) {
      expect(await helpAt(badgeBox.x + badgeBox.width / 2, badgeBox.y - dy), `${dy}px above the badge`)
        .not.toBe("What the priority modes do");
    }
  });
}

// A control narrower than 14rem shows glyphs with any pointer. Every portrait
// touch screen, the 1024-wide iPad Pro included, also shows each mode as its
// glyph at any control width; the wide mouse-portrait and landscape layouts
// tested here keep their text. Either way each tile keeps its name and tooltip,
// and a tap target at least 44px each way. The tablet sizes run on a touch screen
// (`pointer: coarse`), the desktop sizes and the 1024x1366 mouse case on a mouse.
const FORMS = [
  { name: "iPad mini portrait", viewport: { width: 744, height: 1133 }, glyphs: true, touch: true },
  { name: "iPad Air portrait", viewport: { width: 820, height: 1180 }, glyphs: true, touch: true },
  { name: "iPad Pro portrait", viewport: { width: 1024, height: 1366 }, glyphs: true, touch: true },
  { name: "1024x1366 portrait with a mouse", viewport: { width: 1024, height: 1366 }, glyphs: false, touch: false },
  { name: "iPad Pro landscape", viewport: { width: 1366, height: 1024 }, glyphs: false, touch: true },
  { name: "iPad Air landscape", viewport: { width: 1180, height: 820 }, glyphs: false, touch: true },
  { name: "1024x768", viewport: { width: 1024, height: 768 }, glyphs: false, touch: true },
  { name: "desktop", viewport: { width: 1440, height: 900 }, glyphs: false, touch: false },
  { name: "1920x1080", viewport: { width: 1920, height: 1080 }, glyphs: false, touch: false },
  { name: "2560x1440", viewport: { width: 2560, height: 1440 }, glyphs: false, touch: false },
  { name: "3840x2160", viewport: { width: 3840, height: 2160 }, glyphs: false, touch: false },
];

const MODE_NAMES = ["Full control", "Normal", "Fewer stops", "Auto-pass"];

type Reach = { centre: boolean; wide: boolean; tall: boolean };
type ReachWindow = { reachOf: (button: Element) => Reach };

/** Installs `reachOf` in the page. A tile's hit area is its own box plus its
 *  absolutely positioned `::after`. Along each centre line, the unbroken span
 *  is the union of those two boxes' extents that contains the centre, measured
 *  on screen from their fractional geometry (an ancestor scale included, a
 *  rotation not); it must reach 44px. Presses along that
 *  centre line, a pixel apart and at least 1px in from its ends (Chromium
 *  hit-tests a 1x1px area), must all land on the tile: a sample that nothing
 *  else sits over the span, not proof for every point of it. */
function installReach(): void {
  const reachOf = (button: Element): Reach => {
    const box = button.getBoundingClientRect();
    const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
    const lands = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y);
      return !!hit && (hit === button || button.contains(hit));
    };
    const rects = [{ left: box.left, right: box.right, top: box.top, bottom: box.bottom }];
    const after = getComputedStyle(button, "::after");
    if (after.content !== "none" && after.position === "absolute") {
      // The containing block is the tile's padding box: its border box less the
      // computed border widths (fractional, unlike clientWidth and clientHeight).
      // Computed lengths are in the tile's own space, the box is on screen: an
      // ancestor's scale (the action rail can be scaled) maps one to the other,
      // per axis, as on-screen size over the computed border-box size.
      const own = getComputedStyle(button);
      const px = (v: string) => parseFloat(v) || 0;
      const content = own.boxSizing === "content-box";
      const layoutW = px(own.width) + (content ? px(own.paddingLeft) + px(own.paddingRight) + px(own.borderLeftWidth) + px(own.borderRightWidth) : 0);
      const layoutH = px(own.height) + (content ? px(own.paddingTop) + px(own.paddingBottom) + px(own.borderTopWidth) + px(own.borderBottomWidth) : 0);
      const sx = layoutW > 0 ? box.width / layoutW : 1, sy = layoutH > 0 ? box.height / layoutH : 1;
      const left = box.left + px(own.borderLeftWidth) * sx, right = box.right - px(own.borderRightWidth) * sx;
      const top = box.top + px(own.borderTopWidth) * sy, bottom = box.bottom - px(own.borderBottomWidth) * sy;
      rects.push({
        left: left + px(after.left) * sx, right: right - px(after.right) * sx,
        top: top + px(after.top) * sy, bottom: bottom - px(after.bottom) * sy,
      });
    }
    // The unbroken extent along one axis through the centre, from the rects that cross that line.
    const extent = (segments: Array<[number, number]>, centre: number) => {
      let [from, to] = [centre, centre];
      for (let grew = true; grew;) {
        grew = false;
        for (const [a, b] of segments) {
          if (a <= to && b >= from && (a < from || b > to)) { from = Math.min(from, a); to = Math.max(to, b); grew = true; }
        }
      }
      return [from, to] as const;
    };
    const [x0, x1] = extent(rects.filter((r) => r.top <= cy && r.bottom > cy).map((r) => [r.left, r.right]), cx);
    const [y0, y1] = extent(rects.filter((r) => r.left <= cx && r.right > cx).map((r) => [r.top, r.bottom]), cy);
    const clear = (from: number, to: number, at: (p: number) => boolean) => {
      for (let p = from + 1; p <= to - 1; p += 1) if (!at(p)) return false;
      return true;
    };
    return {
      centre: lands(cx, cy),
      wide: x1 - x0 >= 44 && clear(x0, x1, (x) => lands(x, cy)),
      tall: y1 - y0 >= 44 && clear(y0, y1, (y) => lands(cx, y)),
    };
  };
  (window as unknown as ReachWindow).reachOf = reachOf;
}

for (const touch of [true, false]) test.describe(touch ? "with touch" : "with a mouse", () => {
  test.use({ hasTouch: touch });
  for (const seats of [2, 3, 4]) {
    test(`the mode tiles keep their glyphs, text and targets across device sizes: ${seats} seats`, async ({ page }) => {
      const forms = FORMS.filter((form) => form.touch === touch);
      await page.setViewportSize(forms[0].viewport);
      const control = await loadControl(page, seats);
      for (const form of forms) {
        await test.step(`the mode tiles show ${form.glyphs ? "glyphs" : "text"}: ${form.name}, ${seats} seats`, async () => {
          await page.setViewportSize(form.viewport);
          expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(form.touch);
          const tiles = control.getByRole("group").getByRole("button");
          await expect(tiles).toHaveCount(4);
          const shownTiles = () => tiles.evaluateAll((buttons) => buttons.map((button) => {
            const drawn = (element: Element | null) => !!element && getComputedStyle(element).display !== "none"
              && element.getBoundingClientRect().width > 0;
            return {
              name: button.getAttribute("aria-label"),
              tooltip: button.getAttribute("title"),
              glyph: drawn(button.querySelector("svg")),
              text: drawn(button.querySelector("span")),
            };
          }));
          const expected = MODE_NAMES.map((name) => (
            { name, tooltip: name, glyph: form.glyphs, text: !form.glyphs }
          ));
          await expect.poll(shownTiles).toEqual(expected);
          expect(await shownTiles()).toEqual(expected);
          // The tap target is the tile plus its ::after hit area.
          await page.evaluate(installReach);
          await expect.poll(() => tiles.evaluateAll((buttons) =>
            buttons.map((button) => (window as unknown as ReachWindow).reachOf(button)),
          )).toEqual(MODE_NAMES.map(() => ({ centre: true, wide: true, tall: true })));
        });
      }
    });
  }
});

// The measure itself, on boxes whose hittable span is known exactly: it rejects
// 43.5px (from a fractional edge, 100.75 to 144.25) and 43.984375px, and
// accepts 44px, across and down, for a bare box and for a tile-shaped box with
// a ::after; and it stops at a gap rather than adding the island beyond it.
test("the 44px reach measure rejects 43.5px and a gap, and accepts 44px", async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  await page.setContent(`<style>
    body { margin: 0 }
    button { position: absolute; margin: 0; padding: 0; border: 0; box-sizing: border-box }
    #split::after { content: ""; position: absolute; left: 0; right: 0; top: 30px; height: 20px }
    .tile::after { content: ""; position: absolute; left: 0; right: 0; top: -6px; bottom: -6px }
  </style>
  <button id="short-tall" style="left: 10px; top: 100.75px; width: 60px; height: 43.5px"></button>
  <button id="full-tall" style="left: 100px; top: 100.75px; width: 60px; height: 44px"></button>
  <button id="short-wide" style="left: 200.75px; top: 100px; width: 43.5px; height: 60px"></button>
  <button id="full-wide" style="left: 300.75px; top: 100px; width: 44px; height: 60px"></button>
  <button id="split" style="left: 400px; top: 100px; width: 60px; height: 26px"></button>
  <button id="nearly-tall" style="left: 500px; top: 100.75px; width: 60px; height: 43.984375px"></button>
  <button class="tile" id="tile-short" style="left: 10px; top: 300.75px; width: 60px; height: 31.5px"></button>
  <button class="tile" id="tile-nearly" style="left: 100px; top: 300.75px; width: 60px; height: 31.984375px"></button>
  <button class="tile" id="tile-full" style="left: 200px; top: 300.75px; width: 60px; height: 34px; border: 1px solid"></button>
  <div style="position: absolute; left: 300px; top: 300px; transform: scale(0.90625); transform-origin: 0 0">
    <button class="tile" id="tile-shrunk" style="left: 0; top: 10px; width: 60px; height: 36px"></button>
  </div>
  <div style="position: absolute; left: 400px; top: 300px; transform: scale(2); transform-origin: 0 0">
    <button class="tile" id="tile-grown" style="left: 0; top: 10px; width: 30px; height: 10px"></button>
  </div>`);
  await page.evaluate(installReach);
  const reachOf = (id: string) => page.locator(`#${id}`).evaluate((button) => (window as unknown as ReachWindow).reachOf(button));
  expect(await reachOf("short-tall")).toEqual({ centre: true, wide: true, tall: false });
  expect(await reachOf("nearly-tall")).toEqual({ centre: true, wide: true, tall: false });
  expect(await reachOf("full-tall")).toEqual({ centre: true, wide: true, tall: true });
  expect(await reachOf("short-wide")).toEqual({ centre: true, wide: false, tall: true });
  expect(await reachOf("full-wide")).toEqual({ centre: true, wide: true, tall: true });
  // 26px of box, a 4px gap, then 20px of ::after: 46px that take a press, but
  // only 26 unbroken. The island past the gap does take presses.
  expect(await page.evaluate(() => document.elementFromPoint(430, 140)?.id)).toBe("split");
  expect(await page.evaluate(() => document.elementFromPoint(430, 128)?.id)).not.toBe("split");
  expect(await reachOf("split")).toEqual({ centre: true, wide: true, tall: false });
  // Shaped like a mode tile: a box with a ::after 6px past its padding box above
  // and below. 31.5px and 31.984375px tiles reach 43.5 and 43.984375; a 34px
  // tile with a 1px border has a 32px padding box and reaches exactly 44.
  expect(await reachOf("tile-short")).toEqual({ centre: true, wide: true, tall: false });
  expect(await reachOf("tile-nearly")).toEqual({ centre: true, wide: true, tall: false });
  expect(await reachOf("tile-full")).toEqual({ centre: true, wide: true, tall: true });
  // Inside a scaled ancestor the span is what reaches the screen: 36px at 0.90625
  // with its ::after reaches 43.5px; 10px at 2x reaches exactly 44px.
  expect(await reachOf("tile-shrunk")).toEqual({ centre: true, wide: true, tall: false });
  expect(await reachOf("tile-grown")).toEqual({ centre: true, wide: true, tall: true });
});
