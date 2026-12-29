/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

interface SavedCard {
  id: number;
  name: string;
  zone: string;
  mana_cost: unknown;
  card_types: unknown;
  power: number | null;
  toughness: number | null;
  loyalty: number | null;
  tapped?: boolean;
}

// Reuse printed permanents from a committed WASM save, but restore a neutral
// priority window: no stack, animations or first-run hints in the action rail.
const { state: saved } = JSON.parse(readFileSync(new URL("./fixtures/gameChromeDockSave.json", import.meta.url), "utf8")) as {
  state: { objects: Record<string, SavedCard>; format_config: object };
};
const { data: { state: defaults } } = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: object[] } };
};
// A printed name with an accented capital and letters with tails, on the saved
// Grizzly Bears' object: only the card's printed face is drawn here.
const eowynFace = {
  name: "\u00c9owyn, Fearless Knight",
  card_types: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Human", "Knight"] },
  mana_cost: { type: "Cost", generic: 2, shards: ["Red", "White"] },
  color: ["Red", "White"], power: 3, toughness: 4, keywords: ["Haste"],
};
const eowyn = {
  ...saved.objects[102], card_id: 900, ...eowynFace, layer_base_power: 3, layer_base_toughness: 4,
  ...Object.fromEntries(Object.entries(eowynFace).map(([key, value]) => [`base_${key}`, value])),
};
const cards = [saved.objects[1], saved.objects[102], saved.objects[121], saved.objects[195], saved.objects[197], eowyn];
const database = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: card.power === null ? null : String(card.power),
  toughness: card.toughness === null ? null : String(card.toughness),
  loyalty: card.loyalty === null ? null : String(card.loyalty), defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

function boardState(seats: number, handSize = 10, accented = false) {
  let id = 1;
  const objects: SavedCard[] = [];
  const add = (card: SavedCard, owner: number, zone: string) => {
    const object = { ...card, id: id++, owner, controller: owner, zone };
    objects.push(object);
    return object.id;
  };
  const [forest, bears, needle, sorin, commander] = cards;
  const seatOrder = Array.from({ length: seats }, (_, seat) => seat);
  const players = seatOrder.map((seat) => {
    add(bears, seat, "Battlefield");
    add(forest, seat, "Battlefield");
    add(needle, seat, "Battlefield");
    if (seat === 0) add(sorin, seat, "Battlefield");
    if (accented) {
      add(commander, seat, "Battlefield");
      add(eowyn, seat, "Battlefield");
      add({ ...eowyn, tapped: true }, seat, "Battlefield");
    }
    add(commander, seat, "Command");
    return {
      ...defaults.players[0], id: seat, life: 40,
      library: Array.from({ length: 10 }, () => add(forest, seat, "Library")),
      hand: Array.from({ length: handSize }, () => add(forest, seat, "Hand")),
    };
  });
  return {
    ...defaults,
    format_config: { ...saved.format_config, max_players: seats },
    players, seat_order: seatOrder, next_object_id: id, turn_number: 2,
    priority_passing_modes: { 0: "FullControl" },
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    command_zone: objects.filter((object) => object.zone === "Command").map((object) => object.id),
  };
}

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop", handSize = 10, accented = false) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "large", flexLayout: { scales: { actionRail: 2 } },
        commandZoneDisplay: "inline", multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, handSize, accented)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}


// The slim hand keeps one card width whatever the hand holds; the fan absorbs
// the width budget through overlap instead. Comparing against a one-card hand
// at the same viewport and preferences is the point: a hand-count divisor that
// crept back into `--hand-card-w` would shrink both sides of a self-comparison
// and pass, but not this one. The face is read untransformed (a card's fan tilt
// would otherwise feed the hand count into the measurement).
//
// The slim hand's face is sized by the screen, not by main's width budget, so it differs from main's ten-card width
// (main: 219.2 / 145.4px at 1920 closed / log open, 343.4 / 276.9 at 2560, 515.1 at 3840): smaller than main with the log
// closed at every size, larger at 1920 with the log open. These are this head's measured faces (the same at every hand
// size and log state); a screen-wide reduction fails against them even though the one/ten/thirty comparison would pass.
const SLIM_FACE_WIDTH: Record<number, number> = { 1920: 203, 2560: 270.578, 3840: 405.875 };

async function openLog(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
  await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
}

const measure = (page: Page) => page.evaluate(() => {
  const hand = Array.from(document.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]")).map((card) => card.getBoundingClientRect());
  const controls = Array.from(document.querySelectorAll("[data-mobile-action-right] button")).map((button) => button.getBoundingClientRect())
    .filter((box) => box.width > 0 && box.height > 0);
  const overlap = (a: DOMRect, b: DOMRect) =>
    Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left)) * Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
  const land = document.querySelector("[data-testid='player-area-0'] [data-flex-zone='lands-col'] [data-permanent-card]");
  const header = land?.querySelector("div.shrink-0.z-10");
  const face = document.querySelector<HTMLElement>("[data-flex-zone='playerHandRow'] [data-hand-card] [data-hand-card-face]");
  return {
    handCount: hand.length,
    // The face's used width: layout only, with no fan rotation or lift applied.
    faceWidth: face ? Number.parseFloat(getComputedStyle(face).width) : 0,
    covered: hand.flatMap((card, index) => controls.some((control) => overlap(card, control) > 0.5) ? [index] : []),
    railWidth: document.querySelector("[data-flex-zone='actionRail']")?.getBoundingClientRect().width ?? 0,
    header: header && land ? {
      height: header.getBoundingClientRect().height,
      share: header.getBoundingClientRect().height / land.getBoundingClientRect().height,
      padding: Number.parseFloat(getComputedStyle(header).paddingLeft),
      fontSize: Number.parseFloat(getComputedStyle(header.querySelector("span")!).fontSize),
    } : null,
  };
});

for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  for (const log of [false, true]) {
    test(`${width}x${height} log ${log ? "open" : "closed"}: one, ten and thirty cards share one face width, and no rail control covers the hand`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      // Same viewport, preferences and log state for the baseline and both
      // hand sizes, so the only variable left is the number of cards.
      const faceWidthAt = async (handSize: number) => {
        await loadBoard(page, 2, "full_card", handSize);
        await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
        if (log) await openLog(page);
        await page.waitForTimeout(1500);
        await expect.poll(async () => (await measure(page)).handCount).toBe(handSize);
        await expect.poll(async () => (await measure(page)).faceWidth).toBeGreaterThan(0);
        return (await measure(page)).faceWidth;
      };
      const one = await faceWidthAt(1);
      expect(Math.abs(one - SLIM_FACE_WIDTH[width]), `the slim face is ${SLIM_FACE_WIDTH[width]}px wide at ${width}px`).toBeLessThanOrEqual(1);
      const ten = await faceWidthAt(10);
      expect(Math.abs(ten - one), "ten cards keep the one-card face width").toBeLessThanOrEqual(1);
      await expect.poll(async () => (await measure(page)).covered, { message: "no rail control covers a card" }).toEqual([]);
      const thirty = await faceWidthAt(30);
      expect(Math.abs(thirty - one), "thirty cards keep the one-card face width").toBeLessThanOrEqual(1);
    });
  }
}

test("3840x2160: the corner column still grows when the fan leaves it room", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadBoard(page, 2, "full_card", 3);
  await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(1500);
  // Main's rail is 688px (a 2x saved scale of its 344px column); at 4K it grew by 1.6x into the spare room, to over 1000px.
  // Beside the slim bar the corner panel is sized by the screen instead (the approved build, served as 6170 and 6183, measures
  // the same): at 4K its column is 640px, whatever room the fan leaves. The column must still reach that and clear the cards.
  await expect.poll(async () => (await measure(page)).railWidth).toBeCloseTo(640, 0);
  expect((await measure(page)).covered).toEqual([]);
});

// The name bar's 1080p sizes (20px tall, 11.5px text, 6px padding) are its
// ceilings there, and they grow with the screen: 26.7px at 1440p, 40px at 4K.
for (const [width, height, scale] of [[1920, 1080, 1], [2560, 1440, 4 / 3], [3840, 2160, 2]] as const) {
  test(`${width}x${height}: the art-crop name bar is the 1080p one times ${scale.toFixed(2)}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 2, "art_crop");
    await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await measure(page)).header?.height).toBeCloseTo(20 * scale, 0);
    const header = (await measure(page)).header!;
    expect(header.fontSize).toBeCloseTo(11.5 * scale, 1);
    expect(header.padding).toBeCloseTo(6 * scale, 1);
    // Allow rounding when checking the measured land header against 18% of the card height.
    expect(header.share).toBeLessThanOrEqual(0.181);
  });
}

// What each name bar paints, read from screenshots of the board. The names are
// drawn in a flat colour and then not at all, so the difference is their ink
// alone. Doing it again with the name's and the card frame's own clips lifted
// gives the whole glyphs: ink found only there was cut by one of the two boxes.
// `accentInk` is what shows of an É above the capitals, and `tailInk` what
// shows of a y below the baseline, so neither depends on the machine's font.
const BAR = "[data-permanent-card] div.shrink-0.z-10";
async function paintedNames(page: Page) {
  const shot = async (css: string) => {
    const style = await page.addStyleTag({ content: css });
    const image = await page.screenshot({ animations: "disabled" });
    await style.evaluate((node) => (node as Element).remove());
    return image.toString("base64");
  };
  const lifted = `${BAR} > span { overflow-x: clip !important; overflow-y: visible !important; min-width: 0 !important }
    [data-permanent-card] :has(> div.shrink-0.z-10) { overflow: visible !important; clip-path: none !important }`;
  const ink = (color: string) => `${BAR} > span { color: ${color} !important; filter: none !important }`;
  const shots = [await shot(ink("#f0f")), await shot(ink("transparent")), await shot(lifted + ink("#f0f")), await shot(lifted + ink("transparent"))];
  return page.evaluate(async ({ shots, bar }) => {
    const [drawn, drawnBlank, whole, wholeBlank] = await Promise.all(shots.map(async (data) => {
      const image = new Image();
      image.src = `data:image/png;base64,${data}`;
      await image.decode();
      const canvas = new OffscreenCanvas(image.width, image.height);
      const context = canvas.getContext("2d", { willReadFrequently: true })!;
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, image.width, image.height);
    }));
    const text = new OffscreenCanvas(1, 1).getContext("2d")!;
    const magenta = ({ data }: ImageData, at: number) => data[at] + data[at + 2] - 2 * data[at + 1];
    return Array.from(document.querySelectorAll<HTMLElement>(bar)).map((header) => {
      const name = header.querySelector("span")!;
      const style = getComputedStyle(name);
      const [box, barBox] = [name.getBoundingClientRect(), header.getBoundingClientRect()];
      const zoom = barBox.width / Number.parseFloat(getComputedStyle(header).width);
      const upright = Math.abs(barBox.height / zoom / Number.parseFloat(getComputedStyle(header).height) - 1) < 0.02;
      text.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
      const capital = text.measureText("E");
      const [up, down] = [capital.fontBoundingBoxAscent, capital.fontBoundingBoxDescent];
      const lineTop = box.top + Number.parseFloat(style.paddingTop) * zoom;
      const lineHeight = Number.parseFloat(style.lineHeight) * zoom;
      const baseline = Math.round(lineTop + lineHeight / 2 + (up - down) / 2 * zoom);
      const capitals = Math.round(baseline - capital.actualBoundingBoxAscent * zoom);
      const columns = (letter: string) => {
        const at = name.textContent!.indexOf(letter);
        if (at < 0) return { left: 0, right: 0 };
        const range = document.createRange();
        range.setStart(name.firstChild!, at);
        range.setEnd(name.firstChild!, at + 1);
        return range.getBoundingClientRect();
      };
      const [accent, tail] = [columns("\u00c9"), columns("y")];
      const result = { name: name.textContent!, upright, accentInk: 0, tailInk: 0, cutAbove: 0, cutBelow: 0 };
      for (let y = Math.max(0, Math.floor(barBox.top) - 4); y < Math.min(drawn.height, barBox.bottom + 4); y++) {
        for (let x = Math.max(0, Math.floor(box.left)); x < Math.min(drawn.width, box.right); x++) {
          const at = (y * drawn.width + x) * 4;
          const seen = magenta(drawn, at) - magenta(drawnBlank, at);
          const full = magenta(whole, at) - magenta(wholeBlank, at);
          if (seen > 64 && y < capitals && x >= accent.left && x < accent.right) result.accentInk++;
          if (seen > 64 && y >= baseline && x >= tail.left && x < tail.right) result.tailInk++;
          if (full - seen > 64) result[y < lineTop + lineHeight / 2 ? "cutAbove" : "cutBelow"]++;
        }
      }
      return result;
    });
  }, { shots, bar: BAR });
}
const accentedName = (page: Page) => page.getByTestId("player-area-0").locator(BAR).filter({ hasText: eowyn.name });

async function loadAccentedNames(page: Page, width: number, height: number, seats: number) {
  await page.setViewportSize({ width, height });
  await loadBoard(page, seats, "art_crop", 3, true);
  await expect(accentedName(page).first()).toBeVisible({ timeout: 30_000 });
}

// Every bar is read, tapped cards' too, and none may lose ink. The accented name
// must also show its accent and its tail, so there is something to lose.
for (const [width, height, seats] of [[1920, 1080, 2], [1920, 1080, 6], [3840, 2160, 2]] as const) {
  test(`${width}x${height} ${seats} seats: art-crop names are painted whole, with their accents and tails`, async ({ page }) => {
    await loadAccentedNames(page, width, height, seats);
    await expect(async () => {
      const names = await paintedNames(page);
      const accented = names.filter(({ name, upright }) => upright && name === eowyn.name);
      expect(accented.some(({ accentInk }) => accentInk > 0), "an accent is painted").toBe(true);
      expect(accented.some(({ tailInk }) => tailInk > 0), "a tail is painted").toBe(true);
      expect(names.filter(({ cutAbove, cutBelow }) => cutAbove + cutBelow > 0)).toEqual([]);
    }).toPass({ timeout: 20_000 });
  });
}

// The bar is about 8px tall here, too short for a 6.5px name's accent as well as
// its tails: the card frame cuts the accent, and only the tails are whole. Only
// untapped cards are read: a tapped card's tilt is as tall as this bar, so a cut
// above the name and one below it cannot be told apart there.
test("568x320 2 seats: untapped art-crop names are painted with whole tails", async ({ page }) => {
  await loadAccentedNames(page, 568, 320, 2);
  await expect(async () => {
    const names = (await paintedNames(page)).filter(({ upright }) => upright);
    const accented = names.filter(({ name }) => name === eowyn.name);
    expect(accented.some(({ tailInk }) => tailInk > 0), "a tail is painted").toBe(true);
    expect(names.filter(({ cutBelow }) => cutBelow > 0)).toEqual([]);
  }).toPass({ timeout: 20_000 });
});
