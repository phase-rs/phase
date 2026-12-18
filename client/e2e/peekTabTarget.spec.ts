/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

// The right-hand peek tab ("Move dialog out of the way") and its restore tab ("Restore dialog"):
// drawn 36px wide on every screen. On a coarse pointer an invisible box widens what a touch
// reaches to 44px. A mouse gets the drawn box.
// On a screen 499px tall or less the restore tab is on the left edge, 44px tall.
// The open tab hangs past its dialog, so a dialog
// that fills the width must not push it off the screen, and on every scene here its added reach
// must sit over no control: a tap there must stay a tap on the tab. The restore tab also grows
// toward the board, and its inner strip can lie over the board's rightmost column at its height;
// that is the accepted trade for a 44px target, and the scenes below assert no control there. Real
// WASM adapter, real layout, real pointer hit testing, four surfaces: the Aura dialog
// (DialogShell, a centred card), a nine-card discard choice (ChoiceOverlay, full-bleed below
// 1024px), a named choice (ChoiceOverlay: a w-fit column, or a full-bleed grid of options) and
// the attack target picker (a centred `max-w` card in a 12px-padded overlay). On these surfaces
// the open tab hangs 12px past its card wherever the screen gutter holds it and moves inward
// only where the edge would clip it, so the discard choice's full-bleed card leaves its tab
// flush.
const auraState = readFileSync(new URL("./auraCopyChoiceControl.state.json", import.meta.url), "utf8");
const auraCards: unknown = JSON.parse(readFileSync(new URL("./auraCopyChoiceControl.cards.json", import.meta.url), "utf8"));
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: object } };
const BASICS = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
const basicCards = Object.fromEntries(BASICS.map((name) => {
  const key = name.toLowerCase();
  const entry = JSON.parse(readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`))!) as { card: unknown };
  return [key, entry.card];
}));

function discardState(count: number, seats: number) {
  const cards = Array.from({ length: count }, (_, index) => {
    const name = BASICS[index % BASICS.length];
    return gameObjectFactory.land().inHand().ownedBy(0).named(name).withId(10 + index).params({
      card_id: index + 1, card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
    }).build();
  });
  const ids = cards.map((card) => card.id);
  const opponents = Array.from({ length: seats - 1 }, (_, index) => index + 1);
  return JSON.stringify({
    ...envelope.data.state,
    ...gameStateFactory.withPlayers({ id: 0, hand: ids }, ...opponents)
      .withObjects(...cards)
      .params({ phase: "Cleanup" })
      .waitingFor({ type: "DiscardToHandSize", data: { player: 0, count: count - 7, cards: ids } })
      .build(),
  });
}

/** A combat state the attack target picker opens from: one creature the player may declare as
 * an attacker and two opponent seats, so `valid_attack_targets` has two entries and
 * `hasMultipleAttackTargets` sends Confirm through the picker instead of straight to the engine. */
function attackState() {
  // `creature()` alone leaves `card_types` with only `core_types`; the board reads all three
  // lists, so the complete type is set here (the same shape the board's own grouping expects).
  const attacker = gameObjectFactory.creature(2, 2).onBattlefield().ownedBy(0).named("Bear").withId(101)
    .params({ card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] } })
    .build();
  return JSON.stringify({
    ...envelope.data.state,
    ...gameStateFactory.withPlayers({ id: 0 }, 1, 2)
      .withObjects(attacker)
      // The engine rejects a declare-attackers prompt outside its own step.
      .params({ phase: "DeclareAttackers" })
      .declareAttackers({
        player: 0,
        valid_attacker_ids: [101],
        valid_attack_targets: [{ type: "Player", data: 1 }, { type: "Player", data: 2 }],
      })
      .build(),
  });
}

const PEEK = "Move dialog out of the way";
const RESTORE = "Restore dialog";

type Scene = {
  key: "aura" | "discard" | "named4" | "named40" | "attack";
  seats: number;
  database: unknown;
  save: string;
  open: (page: Page) => Promise<void>;
  /** Extra stored preferences for the run. */
  preferences?: Record<string, unknown>;
  /** The open tab turns into a 36px square on a narrow viewport only where the surface passes a
   * direction; ChoiceOverlay always draws the tall right-hand tab. */
  narrowOpenIsSquare: boolean;
  /** The open tab's touch box grows inward only below `lg`: the choice placement, whose card may
   * reach the screen edge. */
  openHitInwardOnly: boolean;
  /** How far the open tab's drawn right edge sits past its card's right edge, by viewport width
   * and pointer kind: 12px wherever the screen gutter holds it, less where it does not. On the
   * dialog and picker scenes a coarse pointer, which also fits a 4px outer touch band, moves in
   * 4px sooner; below `lg` the choice scenes' band grows inward only. */
  hang: (width: number, touch: boolean) => number;
  /** The open tab's drawn right edge lands on the screen edge: a card that fills the screen. */
  flushOpenTab?: boolean;
};
const aura: Scene = {
  key: "aura", seats: 3, database: auraCards, save: auraState, narrowOpenIsSquare: true,
  // A `lg` DialogShell card is up to 768px wide inside 8px gutters: at 744 it fills them, so a
  // coarse pointer's tab, which also fits a +4px outer touch band, hangs 4px and keeps the band
  // on screen. A mouse has no band, so it hangs all 8px, flush with the screen edge. A wider
  // screen leaves more gutter, and from 800px it holds the full 12px for either pointer.
  openHitInwardOnly: false,
  hang: (width, touch) => (width < 1024
    ? Math.min(12, Math.max(8, (width - 768) / 2) - (touch ? 4 : 0))
    : 12),
  open: async (page) => {
    await expect(page.getByText("Choose a permanent to copy", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "1 enchantment on this player", exact: true }).click();
    await expect(page.getByRole("dialog", { name: "You", exact: true })).toBeVisible();
  },
};
const discard = (seats: number): Scene => ({
  key: "discard", seats, database: basicCards, save: discardState(9, seats), narrowOpenIsSquare: false,
  // A full-bleed card below `lg` leaves no gutter, so the tab sits flush; from `lg` the
  // overlay leaves 16px and it hangs main's 12px.
  openHitInwardOnly: true, hang: (width) => (width < 1024 ? 0 : 12),
  open: async (page) => {
    await expect(page.getByRole("dialog").locator(".grid > button")).toHaveCount(9);
  },
});

// A named choice's card follows its options: four leave a w-fit column that keeps the 12px
// hang, forty fill the screen (their max-content is wider than every viewport here) and leave
// the tab nowhere to hang. Heading and option buttons come from the modal's own rendering of
// `choice_type: "CreatureType"`.
const CREATURE_TYPES = [
  "Human", "Elf", "Goblin", "Merfolk", "Zombie", "Vampire", "Dragon", "Angel",
  "Demon", "Beast", "Bird", "Cat", "Dog", "Elemental", "Giant", "Dwarf",
  "Orc", "Ogre", "Troll", "Faerie", "Kithkin", "Kor", "Vedalken", "Sphinx",
  "Hydra", "Wurm", "Sliver", "Myr", "Golem", "Construct", "Spirit", "Cleric",
  "Wizard", "Warrior", "Soldier", "Knight", "Rogue", "Shaman", "Druid", "Warlock",
];

function namedChoiceState(options: string[]) {
  return JSON.stringify({
    ...envelope.data.state,
    ...gameStateFactory.withPlayers({ id: 0, hand: [] }, 1)
      .waitingFor({ type: "NamedChoice", data: { player: 0, choice_type: "CreatureType", options } })
      .build(),
  });
}

const namedChoice = (key: "named4" | "named40", options: string[], hang: number): Scene => ({
  key, seats: 2, database: basicCards, save: namedChoiceState(options), narrowOpenIsSquare: false,
  openHitInwardOnly: true, hang: () => hang,
  open: async (page) => {
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("Choose a Creature Type", { exact: true })).toBeVisible();
    // The last option rendering with the heading is what says all of them did.
    await expect(dialog.getByRole("button", { name: options[options.length - 1]!, exact: true })).toBeVisible();
  },
});
const named4 = namedChoice("named4", CREATURE_TYPES.slice(0, 4), 12);
// Forty options fill the screen: the tab is flush and its drawn right edge is the screen edge.
const named40: Scene = { ...namedChoice("named40", CREATURE_TYPES, 0), flushOpenTab: true };
// The picker opens in Attack All, whose card is `max-w-[420px]`, centred in an overlay with 12px
// padding: the gutter is `(width - 420) / 2`, 162px at 744 and 380px at 1180, so a coarse
// pointer hangs the full 12px. Distribute's card is wider and fills more screens; the row gap
// tests below cover both modes.
const attack: Scene = {
  key: "attack", seats: 3, database: basicCards, save: attackState(), narrowOpenIsSquare: false,
  openHitInwardOnly: false,
  hang: (width, touch) => {
    const gutter = (width - Math.min(420, width - 24)) / 2;
    return Math.min(12, Math.max(0, gutter - (touch ? 4 : 0)));
  },
  open: async (page) => {
    await page.getByRole("button", { name: "Attack with All", exact: true }).click();
    await page.getByRole("button", { name: "Confirm Attackers (1)", exact: true }).click();
    await expect(
      page.getByRole("dialog", { name: "Choose Attack Target", exact: true }),
    ).toBeVisible();
  },
};

/** Loads the scene and returns the engine's panic messages, which keep arriving while the page
 * runs: an engine panic can leave the dialog drawn and its tabs placed, so the tests fail on one. */
async function load(page: Page, scene: Scene): Promise<string[]> {
  const panics: string[] = [];
  page.on("console", (message) => {
    if (message.text().startsWith("panicked at")) panics.push(message.text());
  });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: scene.database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((extra) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        priorityPassingMode: "Standard", cardPreviewMode: "side", boardBackground: "none", ...extra,
      },
    }));
  }, scene.preferences ?? {});
  // The import dialog does not scroll: under 300px its Load button is off the screen.
  const size = page.viewportSize()!;
  if (size.height < 300) await page.setViewportSize({ width: size.width, height: 600 });
  await page.goto("/");
  const portuguese = scene.preferences?.language === "pt";
  await page.getByRole("button", { name: portuguese ? "Carregar Estado do Jogo" : "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(scene.save);
  await page.getByRole("button", { name: portuguese ? "Carregar" : "Load", exact: true }).click();
  if (size.height < 300) await page.setViewportSize(size);
  await scene.open(page);
  // Let the entrance settle so the box measured is the resting one.
  await page.waitForTimeout(400);
  return panics;
}

/** Plays a hand card by double click (desktop width only: the mobile fan takes none). A play the
 * board receives before it settles is dropped, so play again until the card has left the hand. */
async function playByDoubleClick(card: Locator) {
  await expect(async () => {
    if (await card.isVisible()) await card.dispatchEvent("dblclick", undefined, { timeout: 2_000 });
    await expect(card).toHaveCount(0, { timeout: 2_000 });
  }).toPass({ timeout: 15_000 });
}

/** Scrolls with a finger until the share `ratio` of `target` shows. A board shorter than its rows
 * scrolls (the open log halves a phone's), and so does a seat's own band, so the lower piles and the
 * hand can start below the fold. A finger, not a scripted scroll: that would also move a box the
 * player cannot scroll. */
async function scrollBoardTo(page: Page, target: Locator, ratio = 0.95) {
  const cdp = await page.context().newCDPSession(page);
  const shown = () => target.evaluate((node) => new Promise<number>((resolve) => {
    const observer = new IntersectionObserver(([entry]) => { observer.disconnect(); resolve(entry!.intersectionRatio); });
    observer.observe(node);
  }));
  const topOf = () => target.evaluate((node) => node.getBoundingClientRect().top);
  let higher = 0;
  for (let drag = 0; drag < 10 && await shown() < ratio; drag += 1) {
    const before = await topOf();
    const from = await target.evaluate((node, higher) => {
      // The outermost box that cuts the target off and has further to scroll.
      const boxes: Element[] = [];
      for (let box = node.parentElement; box; box = box.parentElement) {
        if (/auto|scroll/.test(getComputedStyle(box).overflowY) && box.scrollTop < box.scrollHeight - box.clientHeight - 1
          && node.getBoundingClientRect().bottom > box.getBoundingClientRect().bottom) boxes.unshift(box);
      }
      const box = boxes[0];
      if (!box) throw new Error("nothing the player can scroll cuts it off");
      const { left, width, top, bottom } = box.getBoundingClientRect();
      // The hand takes a drag for itself, and a box inside this one (a seat's card row, the action
      // rail) keeps a drag that starts in it, so start where this box is the first to scroll.
      const scrolls = (hit: Element | null) => {
        for (let node = hit; node; node = node.parentElement) {
          const { touchAction, overflowY } = getComputedStyle(node);
          if (touchAction === "none") return false;
          if (/auto|scroll/.test(overflowY)) return node === box;
        }
        return false;
      };
      // From low in the box, where the drag has room.
      for (let y = bottom - 4 - higher; y > top; y -= 4) {
        for (const x of [left + width * 0.45, left + width * 0.3, left + width * 0.7]) {
          if (scrolls(document.elementFromPoint(x, y))) return { x, y };
        }
      }
      throw new Error("nowhere to start the scroll");
    }, higher);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [from] });
    for (let step = 1; step <= 6; step += 1) {
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: from.x, y: from.y - step * 10 }] });
    }
    // Held still before the release, so the scroll ends with the finger.
    await page.waitForTimeout(100);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await page.waitForTimeout(200);
    // A drag that moved nothing is tried again a little higher, as a player would.
    if (Math.abs(await topOf() - before) < 1) higher += 8;
  }
  expect(await shown(), "a finger scroll brings it into view").toBeGreaterThanOrEqual(ratio);
  await cdp.detach();
}

type Probe = {
  drawn: { left: number; right: number; top: number; bottom: number; w: number; h: number };
  /** The card the tab is positioned against; null for the restore tab, which sits on its own. */
  panel: { left: number; right: number; w: number } | null;
  viewportW: number;
  viewportH: number;
  /** The span of the centre row that lands on the tab (drawn box plus the invisible area). */
  reach: { left: number; right: number; w: number };
  /** The touch area's edges from layout (drawn box plus `ext`). Compare a neighbour's edge with these:
   * `reach` is sampled in whole columns and can read a pixel wide. */
  area: { left: number; right: number };
  pseudo: string;
  /** The box's width from layout, not from sampling: the tab's own border box minus its borders,
   * plus what the `::before` box adds on each side (its `left` and `right` are negative). */
  exactReach: number;
  /** How far the `::before` box reaches past the tab's border box on each side. */
  ext: { left: number; right: number };
  /** The span of the centre column that lands on the tab (drawn box plus the invisible area). */
  tall: number;
  /** Pixel columns between the reach's ends, on its centre row, that do not land on the tab. */
  gaps: number[];
  /** Which of the pixel columns from 12px left of the tab to 12px right of it land on the tab. */
  columns: string;
  /** Controls found under the part of the reach that lies outside the drawn box. */
  stolen: string[];
  /** How many points under that part were probed: a zero means the check looked at nothing. */
  probed: number;
};

/** Measure the tab by real hit testing. `stolen` lists what a tap on the added area would have
 * reached without the tab: found by switching the tab's pointer events off and asking again. */
async function probe(page: Page, label: string): Promise<Probe> {
  return page.evaluate((name) => {
    const tab = document.querySelector<HTMLElement>(`[aria-label="${name}"]`);
    if (!tab) throw new Error(`no tab named ${name}`);
    const rect = tab.getBoundingClientRect();
    // The open tab is positioned against the card's wrapper (`role="dialog"`); the restore tab
    // is not inside one.
    const panelRect = tab.closest<HTMLElement>('[role="dialog"]')?.getBoundingClientRect() ?? null;
    const cy = rect.top + rect.height / 2;
    const isTab = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y);
      return !!hit && (hit === tab || tab.contains(hit));
    };
    let left = Infinity, right = -Infinity;
    for (let x = Math.floor(rect.left) - 24; x <= Math.ceil(rect.right) + 24; x += 1) {
      if (x < 0 || x >= innerWidth || !isTab(x + 0.5, cy)) continue;
      left = Math.min(left, x); right = Math.max(right, x + 1);
    }
    const gaps: number[] = [];
    for (let x = Math.ceil(left); x < Math.floor(right); x += 1) if (!isTab(x + 0.5, cy)) gaps.push(x);
    let columns = "";
    for (let x = Math.floor(rect.left) - 12; x < Math.ceil(rect.right) + 12; x += 1) columns += x < 0 || x >= innerWidth ? "." : isTab(x + 0.5, cy) ? "#" : "-";
    const added: Array<[number, number]> = [];
    const cx = rect.left + rect.width / 2;
    let top = Infinity, bottom = -Infinity;
    for (let y = Math.floor(rect.top) - 24; y <= Math.ceil(rect.bottom) + 24; y += 1) {
      if (y < 0 || y >= innerHeight) continue;
      if (isTab(cx, y + 0.5)) { top = Math.min(top, y); bottom = Math.max(bottom, y + 1); }
      for (let x = Math.floor(left); x < Math.ceil(right); x += 1) {
        const outside = x + 0.5 < rect.left || x + 0.5 > rect.right || y + 0.5 < rect.top || y + 0.5 > rect.bottom;
        if (outside && x >= 0 && x < innerWidth && isTab(x + 0.5, y + 0.5)) added.push([x + 0.5, y + 0.5]);
      }
    }
    const control = "button, a[href], input, select, textarea, summary, [role=button], [role=checkbox], [role=radio], [data-object-id]";
    tab.style.pointerEvents = "none";
    const stolen = new Set<string>();
    for (const [x, y] of added) {
      const under = document.elementFromPoint(x, y)?.closest(control);
      if (under && under !== tab) stolen.add(`${under.getAttribute("aria-label") ?? under.getAttribute("data-object-id") ?? under.textContent?.trim().slice(0, 24) ?? under.tagName} @${Math.round(x)}`);
    }
    tab.style.pointerEvents = "";
    const ext = (() => {
      const own = getComputedStyle(tab), area = getComputedStyle(tab, "::before");
      if (area.content === "none") return { left: 0, right: 0 };
      const px = (value: string) => parseFloat(value) || 0;
      return { left: -px(area.left) - px(own.borderLeftWidth), right: -px(area.right) - px(own.borderRightWidth) };
    })();
    return {
      drawn: { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, w: rect.width, h: rect.height },
      panel: panelRect && { left: panelRect.left, right: panelRect.right, w: panelRect.width },
      viewportW: innerWidth, viewportH: innerHeight,
      reach: { left, right, w: right - left },
      pseudo: getComputedStyle(tab, "::before").content,
      ext,
      tall: bottom - top,
      area: { left: rect.left - ext.left, right: rect.right + ext.right },
      exactReach: (() => {
        const own = getComputedStyle(tab), area = getComputedStyle(tab, "::before");
        if (area.content === "none") return rect.width;
        const px = (value: string) => parseFloat(value) || 0;
        return rect.width - px(own.borderLeftWidth) - px(own.borderRightWidth) - px(area.left) - px(area.right);
      })(),
      gaps, columns: `from x=${Math.floor(rect.left) - 12}: ${columns}`,
      stolen: [...stolen], probed: added.length,
    };
  }, label);
}

const TABLETS = [
  { width: 744, height: 1133 }, { width: 820, height: 1180 }, { width: 1180, height: 820 },
  { width: 1366, height: 1024 }, { width: 3840, height: 2160 },
];
// Both are `lg` or wider, so the `lg` overrides are what run there; the mouse case below `lg` is
// the single 744px describe that follows.
const MICE = [{ width: 1024, height: 768 }, { width: 1920, height: 1080 }];
// On a narrow, short screen a choice's footer stacks full-width buttons that can sit level with the
// open tab, so it keeps the same room clear of it as the body does.
test.describe("coarse 568x320 choice footer", () => {
  test.use({ viewport: { width: 568, height: 320 }, hasTouch: true });

  test("ends short of the open tab's touch area", async ({ page }) => {
    const panics = await load(page, named40);
    const tab = await probe(page, PEEK);
    const contentRight = await page.getByTestId("choice-footer").evaluate((el) =>
      el.getBoundingClientRect().right - parseFloat(getComputedStyle(el).paddingRight));
    expect(contentRight, "the footer's buttons cannot reach under the tab").toBeLessThanOrEqual(tab.drawn.left - tab.ext.left + 0.5);
    expect(panics, "the engine accepts the scene's state").toEqual([]);
  });
});

test.describe("a wide choice footer", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });

  test("keeps its top padding", async ({ page }) => {
    const panics = await load(page, named40);
    await expect(page.getByTestId("choice-footer")).toHaveCSS("padding-top", "8px");
    expect(panics, "the engine accepts the scene's state").toEqual([]);
  });
});

/** Which button a touch at the point reaches, by its text. With `act` false the click stops there. */
async function touched(page: Page, x: number, y: number, act = false) {
  await page.evaluate((go) => document.addEventListener("click", (event) => {
    (window as unknown as { touched: string | null }).touched =
      (event.target as Element).closest("button")?.textContent?.trim() ?? null;
    if (!go) event.stopPropagation();
  }, { capture: true, once: true }), act);
  await page.touchscreen.tap(x, y);
  return page.evaluate(() => (window as unknown as { touched?: string | null }).touched);
}

// Learn stacks two full-width buttons in a footer capped at 576px, level with the tab on a short
// screen: the widest footer the tab has to stay clear of, with and without a right inset.
const learn: Scene = {
  ...named40,
  save: JSON.stringify({
    ...envelope.data.state,
    ...gameStateFactory.withPlayers({ id: 0, hand: [] }, 1)
      .waitingFor({ type: "LearnChoice", data: { player: 0, hand_cards: [] } })
      .build(),
  }),
  open: async (page) => {
    await expect(page.getByRole("dialog").getByRole("button", { name: "Skip", exact: true })).toBeVisible();
  },
};
for (const { width, height, inset } of [
  { width: 640, height: 224, inset: 0 }, { width: 640, height: 300, inset: 0 },
  { width: 663, height: 300, inset: 0 }, { width: 720, height: 224, inset: 44 },
]) {
  test.describe(`coarse ${width}x${height} wide choice footer, right inset ${inset}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

    test("the footer's button and the open tab both take touches", async ({ page, context }) => {
      const panics = await load(page, learn);
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { right: inset } });
      await page.waitForTimeout(400);
      const tab = await probe(page, PEEK);
      const skip = page.getByRole("dialog").getByRole("button", { name: "Skip", exact: true });
      const box = (await skip.boundingBox())!;
      expect(tab.drawn.right, "the tab keeps inside the right inset").toBeLessThanOrEqual(width - inset + 0.5);
      expect(box.x + box.width, "the button ends short of the tab's touch area").toBeLessThanOrEqual(tab.drawn.left - tab.ext.left + 0.5);
      expect(tab.reach.w, "touches reach the tab").toBeGreaterThanOrEqual(43);
      // Near its top, the part of the button that shares the tab's height.
      expect(await touched(page, box.x + box.width - 14, box.y + 3), "the button's right end is its own").toBe("Skip");
      await page.touchscreen.tap(tab.drawn.left + tab.drawn.w / 2, tab.drawn.top + tab.drawn.h / 2);
      await expect(page.getByLabel(RESTORE), "the tab moves the dialog aside").toHaveCount(1);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

// An optional reveal puts two buttons in one row, wider than any other footer.
const reveal: Scene = {
  ...named40,
  save: JSON.stringify({
    ...envelope.data.state,
    ...gameStateFactory.withPlayers({ id: 0, hand: [] }, 1)
      .waitingFor({ type: "RevealChoice", data: { player: 0, cards: [], filter: { type: "Any" }, optional: true } })
      .build(),
  }),
  open: async (page) => {
    await expect(page.getByRole("dialog").getByRole("button", { name: "Confirm", exact: true })).toBeVisible();
  },
};
for (const size of [{ width: 640, height: 224 }, { width: 732, height: 224 }]) {
  test.describe(`coarse ${size.width}x${size.height} optional reveal footer`, () => {
    test.use({ viewport: size, hasTouch: true });

    test("the row's last button ends short of the open tab's touch area", async ({ page }) => {
      const panics = await load(page, reveal);
      const tab = await probe(page, PEEK);
      const last = page.getByRole("dialog").getByRole("button", { name: "Confirm", exact: true });
      const box = (await last.boundingBox())!;
      expect(box.x + box.width, "the button ends short of the tab's touch area").toBeLessThanOrEqual(tab.drawn.left - tab.ext.left + 0.5);
      const owner = await page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest("button")?.textContent?.trim(),
        { x: box.x + box.width - 14, y: box.y + 3 });
      expect(owner, "the button's right end is its own").toBe("Confirm");
      expect(tab.reach.w, "touches reach the tab").toBeGreaterThanOrEqual(43);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

// The restore tab is on the left, where the game menu drops down: the tall tab, and on a phone
// narrower than 640px the square one.
for (const size of [{ width: 812, height: 375 }, { width: 568, height: 320 }]) {
  test.describe(`coarse ${size.width}x${size.height} game menu over the restore tab`, () => {
    test.use({ viewport: size, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

    test("a menu row takes a touch where the tab was, and the tab comes back", async ({ page }) => {
      await load(page, named4);
      await page.getByLabel(PEEK).tap();
      const restore = page.getByLabel(RESTORE);
      await expect(restore).toBeVisible();
      await page.waitForTimeout(700);
      const at = (await restore.boundingBox())!;
      const spot = { x: at.x + 20, y: at.y + at.height / 2 };
      await page.getByRole("button", { name: "Game menu", exact: true }).tap();
      await expect(restore, "it yields to the open menu").toBeHidden();
      await expect(restore).toHaveCount(1);
      // Scroll a row level with the spot: the first one that can be brought up to it.
      const row = await page.evaluate(({ y }) => {
        const menu = document.querySelector<HTMLElement>(".game-menu-scroll")!;
        const middle = (el: Element) => el.getBoundingClientRect().top + el.getBoundingClientRect().height / 2;
        const next = Array.from(menu.querySelectorAll("button")).find((button) => middle(button) >= y)!;
        menu.scrollTop += middle(next) - y;
        return next.textContent?.trim() ?? "";
      }, spot);
      await page.waitForTimeout(300);
      expect(await touched(page, spot.x, spot.y, true), "the row takes the touch where the tab was").toBe(row);
      // Every row closes the menu when it runs. One that opens a panel keeps the tab away until it is closed.
      await expect(page.locator(".game-menu-scroll"), "and runs").toHaveCount(0);
      await page.waitForTimeout(400);
      if (await page.locator("[data-peek-yields]").count()) await page.keyboard.press("Escape");
      await expect(restore, "with the dialog still out of the way").toBeVisible();
      await restore.tap();
      await expect(restore).toHaveCount(0);
    });
  });
}

// Settings fills a phone held sideways, with its tabs down the left side.
test.describe("coarse 812x375 settings over a moved-aside dialog", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });

  test("the restore tab yields to the panel and comes back", async ({ page }) => {
    await load(page, named4);
    await page.getByLabel(PEEK).tap();
    const restore = page.getByLabel(RESTORE);
    await expect(restore).toBeVisible();
    await page.getByRole("button", { name: "Game menu", exact: true }).tap();
    await page.getByRole("button", { name: "Settings", exact: true }).tap();
    await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
    await expect(restore, "it yields to the panel").toBeHidden();
    await page.keyboard.press("Escape");
    await expect(restore).toBeVisible();
    await restore.tap();
    await expect(restore).toHaveCount(0);
  });
});

// The Un-actions button sits low on the left edge, where a restore tab reaches it on a short or a
// narrow screen. Touch and Go in the graveyard makes the engine offer the gesture to a player who
// has opted in, so the menu is the engine's own.
const withGesture = (scene: Scene, names = ["Touch and Go"]): Scene => {
  type Saved = { players: { graveyard: number[] }[]; objects: Record<number, unknown> };
  const root = JSON.parse(scene.save) as Saved & { state?: Saved };
  // The aura scene's save is an export that wraps the state.
  const state = root.state ?? root;
  const database: Record<string, unknown> = { ...(scene.database as object) };
  state.players[0]!.graveyard = names.map((name, index) => {
    const id = 900 + index;
    const key = name.toLowerCase();
    const definition = fixtureCard(key);
    database[key] = definition;
    state.objects[id] = {
      ...gameObjectFactory.sorcery().ownedBy(0).named(name).withId(id).build(),
      zone: "Graveyard", base_name: name,
      card_types: definition.card_type, base_card_types: definition.card_type,
      trigger_definitions: definition.triggers, base_trigger_definitions: definition.triggers,
    };
    return id;
  });
  return {
    ...scene,
    database,
    save: JSON.stringify(root),
    preferences: { unCardActionsEnabled: true },
  };
};
const gotcha = withGesture(named4);
const launcherOf = (page: Page) => page.getByRole("button", { name: "Open Un-actions menu", exact: true });

test.describe("short Un-actions menu above the log", () => {
  test.use({ viewport: { width: 568, height: 320 }, hasTouch: true });
  test("all four gestures are reachable while the dialog is aside", async ({ page }) => {
    await load(page, withGesture(aura, ["Touch and Go", "Cardpecker", "Laughing Hyena", "Stop That"]));
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    await launcherOf(page).tap();
    const menu = page.getByRole("menu");
    const gestures = menu.getByRole("menuitem");
    await expect(gestures).toHaveCount(4);
    await expect(menu).toBeInViewport({ ratio: 1 });
    for (const item of await gestures.all()) {
      await item.scrollIntoViewIfNeeded();
      await expect(item).toBeInViewport({ ratio: 0.95 });
    }
    // Swipe down from the last item to the first without Playwright scrolling
    // the item back into view as part of the tap.
    const cdp = await page.context().newCDPSession(page);
    const bounds = (await menu.boundingBox())!;
    const x = bounds.x + bounds.width / 2;
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y: bounds.y + 12 }] });
    for (let offset = 24; offset <= 144; offset += 12) {
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y: bounds.y + offset }] });
    }
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await expect(gestures.first()).toBeInViewport({ ratio: 0.95 });
    const first = (await gestures.first().boundingBox())!;
    await page.touchscreen.tap(x, first.y + first.height / 2);
    await expect(menu).toHaveCount(0);
    // Performing a gesture delivers a fresh engine update. DialogHost
    // deliberately shows the prompt again, so move it aside a second time.
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    await page.getByLabel(PEEK).tap();
    await log.getByRole("button", { name: "Close game log" }).tap();
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
  });
});

test.describe("square Restore with Un-actions and the open log", () => {
  test.use({ viewport: { width: 320, height: 700 }, hasTouch: true });
  for (const size of [16, 40]) test(`the launcher leaves the log controls clear at ${size}px`, async ({ page }) => {
    await load(page, withGesture(aura));
    await page.addStyleTag({ content: `html { font-size: ${size}px }` });
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    const launcher = launcherOf(page);
    for (const name of ["Copy", "Export", "Close game log"]) {
      const control = log.getByRole("button", { name: new RegExp(`^${name}`, "i") }).first();
      expect(await control.evaluate((el) => {
        const r = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
      }), name).toBe(true);
    }
    await launcher.tap();
    await expect(page.getByRole("menu")).toBeVisible();
    await page.getByRole("button", { name: "Close Un-actions menu" }).tap();
    for (const name of ["Details", "Timeline"]) {
      const view = log.getByRole("button", { name, exact: true });
      await view.tap();
      await expect(view).toHaveAttribute("aria-pressed", "true");
    }
    await log.getByRole("button", { name: "Close game log" }).tap();
    await expect(log).toHaveCount(0);
    const restore = page.getByLabel(RESTORE);
    await restore.tap();
    await expect(restore).toHaveCount(0);
  });
});

for (const { width, height, rootFont, log } of [
  { width: 640, height: 224, rootFont: 16, log: false },
  { width: 812, height: 300, rootFont: 20, log: true },
  { width: 812, height: 320, rootFont: 40, log: true },
  { width: 812, height: 600, rootFont: 16, log: true },
  { width: 932, height: 430, rootFont: 16, log: true },
  { width: 932, height: 430, rootFont: 40, log: true },
  { width: 568, height: 320, rootFont: 16, log: false },
]) {
  test.describe(`coarse ${width}x${height} Un-actions button beside a moved-aside dialog, ${rootFont}px`, () => {
    test.use({ viewport: { width, height }, hasTouch: true });

    test("a touch on the button opens its menu, and the dialog stays moved aside", async ({ page }) => {
      await load(page, gotcha);
      await expect(launcherOf(page), "the engine offers the gesture").toBeVisible();
      if (width === 932) {
        const cdp = await page.context().newCDPSession(page);
        await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: 59, right: 59 } });
      }
      await page.addStyleTag({ content: `html { font-size: ${rootFont}px }` });
      await page.getByLabel(PEEK).tap();
      const restore = page.getByLabel(RESTORE);
      await expect(restore).toBeVisible();
      if (log) {
        await page.getByRole("button", { name: "Game menu", exact: true }).tap();
        await page.getByRole("button", { name: "Open Game Log", exact: true }).tap();
        await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
      }
      await page.waitForTimeout(700);
      const box = (await launcherOf(page).boundingBox())!;
      const tab = await probe(page, RESTORE);
      expect(box.x >= tab.area.right || box.x + box.width <= tab.area.left || box.y >= tab.drawn.bottom,
        "the button stands clear of the tab").toBe(true);
      if (width === 932) {
        const diagnostics = page.getByRole("button", { name: "Diagnostics", exact: true });
        const r = (await diagnostics.boundingBox())!;
        await page.touchscreen.tap(r.x + r.width / 2, r.y + r.height / 2);
        await expect(diagnostics).toHaveAttribute("aria-pressed", "true");
      }
      // Check the centre at enlarged fonts and the old interception point otherwise.
      await page.touchscreen.tap(box.x + (rootFont === 40 ? box.width / 2 : 14), box.y + (rootFont === 40 ? box.height / 2 : 6));
      await expect(page.getByRole("menuitem", { name: /touch your face/i }), "the menu opens").toBeVisible();
      await expect(restore, "the dialog is still moved aside").toHaveCount(1);
      await page.getByRole("button", { name: "Close Un-actions menu", exact: true }).tap();
      await expect(restore).toBeVisible();
      if (log) {
        const close = page.getByRole("button", { name: "Close game log", exact: true });
        await expect(page.locator('[role="dialog"]').first()).not.toBeInViewport({ timeout: 3000 });
        const r = (await close.boundingBox())!;
        await page.touchscreen.tap(r.x + (height === 600 ? r.width / 2 : r.width - 3), r.y + r.height / 2);
        await expect(close).toHaveCount(0);
        await expect(restore).toBeVisible();
      }
      await restore.tap();
      await expect(restore).toHaveCount(0);
    });
  });
}

test.describe("coarse 1180x820 Un-actions button with a dialog moved aside", () => {
  test.use({ viewport: { width: 1180, height: 820 }, hasTouch: true });

  test("the button does not move: the restore tab is on the right", async ({ page }) => {
    await load(page, gotcha);
    const before = (await launcherOf(page).boundingBox())!;
    await page.getByLabel(PEEK).tap();
    await expect(page.getByLabel(RESTORE)).toBeVisible();
    await page.waitForTimeout(700);
    expect((await launcherOf(page).boundingBox())!.x).toBeCloseTo(before.x, 0);
  });
});

// Below `lg` the game log takes the bottom half of the screen, and its controls span it.
for (const height of [375, 498]) {
  test.describe(`coarse 812x${height} game log under a moved-aside dialog`, () => {
    test.use({ viewport: { width: 812, height }, hasTouch: true });

    test("the restore tab owns its slot in the log view row", async ({ page }) => {
      await load(page, named4);
      await page.getByLabel(PEEK).tap();
      await page.getByRole("button", { name: "Game menu", exact: true }).tap();
      await page.getByRole("button", { name: "Open Game Log", exact: true }).tap();
      const log = page.getByRole("region", { name: "Game log panel", exact: true });
      await expect(log).toBeVisible();
      await page.waitForTimeout(700);
      const tab = await probe(page, RESTORE);
      const row = (await log.getByRole("group").first().boundingBox())!;
      expect(tab.drawn.top - 4).toBeGreaterThanOrEqual(row.y);
      expect(tab.drawn.bottom + 4).toBeLessThanOrEqual(row.y + row.height);
      expect((await beneath(page)).controls).toEqual([]);
      expect(tab.tall).toBeGreaterThanOrEqual(43);
      expect(tab.reach.w, "touches still reach it").toBeGreaterThanOrEqual(43);
      await page.touchscreen.tap(tab.drawn.left + tab.drawn.w / 2, tab.drawn.top + tab.drawn.h / 2);
      await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    });
  });
}

test.describe("short stacked log resize", () => {
  test.use({ viewport: { width: 568, height: 320 }, hasTouch: true });
  test("a 10px root leaves the full discard side target and its choices reachable", async ({ page }) => {
    await load(page, discard(2));
    await page.addStyleTag({ content: "html { font-size: 10px }" });
    const tab = await probe(page, PEEK);
    expect(tab.reach.w).toBeGreaterThanOrEqual(43.5);
    expect(tab.stolen).toEqual([]);
    await page.touchscreen.tap(tab.area.left + 2, tab.drawn.top + tab.drawn.h / 2);
    await expect(page.getByLabel(RESTORE)).toBeVisible();
  });
  for (const root of [10, 14]) test(`square Restore keeps a 44px touch area at a ${root}px root`, async ({ page }) => {
    await load(page, aura);
    await page.addStyleTag({ content: `html { font-size: ${root}px }` });
    const open = await probe(page, PEEK);
    expect(open.tall).toBeGreaterThanOrEqual(43);
    expect(open.reach.w).toBeGreaterThanOrEqual(43.5);
    await page.getByLabel(PEEK).tap();
    await expect.poll(async () => (await probe(page, RESTORE)).reach.w).toBeGreaterThanOrEqual(43.5);
    expect((await probe(page, RESTORE)).tall).toBeGreaterThanOrEqual(43);
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
  });
  test("Restore clears the bottom safe area when the log slot no longer fits", async ({ page }) => {
    await load(page, discard(2));
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { bottom: 21 } });
    for (const height of [254, 212]) {
      await page.setViewportSize({ width: 568, height });
      await expect.poll(async () => {
        const tab = await probe(page, RESTORE);
        // Hit sampling can include an extra edge pixel. Check the actual
        // layout bounds of the square's halo or the side tab's full height.
        const bottom = tab.drawn.bottom + Math.max(0, (44 - tab.drawn.h) / 2);
        return tab.tall >= 44 && tab.reach.w >= 44 && bottom <= height - 21
          && (tab.drawn.top >= height / 2) === (height === 254);
      }).toBe(true);
    }
    const details = log.getByRole("button", { name: "Details", exact: true });
    // Use a real coordinate above the bottom inset, without autoscrolling.
    const box = (await details.boundingBox())!;
    expect(box.y + 12).toBeLessThan(212 - 21);
    await page.touchscreen.tap(box.x + box.width / 2, box.y + 12);
    await expect(details).toHaveAttribute("aria-pressed", "true");
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    await expect(log).toBeVisible();
  });

  test("Restore checks the padded log slot against the bottom safe edge", async ({ page }) => {
    await load(page, discard(2));
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    const cdp = await page.context().newCDPSession(page);
    await page.setViewportSize({ width: 568, height: 382 });
    for (const bottom of [79, 84]) {
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { bottom } });
      await expect.poll(async () => {
        const tab = await probe(page, RESTORE);
        return tab.drawn.top >= 191;
      }, { timeout: 3000 }).toBe(bottom === 79);
      const tab = await probe(page, RESTORE);
      expect(tab.exactReach).toBeCloseTo(44, 1);
      expect(tab.tall).toBeGreaterThanOrEqual(44);
      expect(tab.drawn.bottom + Math.max(0, (44 - tab.drawn.h) / 2)).toBeLessThanOrEqual(382 - bottom);
      const view = log.getByRole("button", { name: bottom === 79 ? "Details" : "Timeline", exact: true });
      await view.tap();
      await expect(view).toHaveAttribute("aria-pressed", "true");
      await expect(page.getByLabel(RESTORE)).toBeVisible();
    }
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    await expect(log).toBeVisible();
  });

  test("a narrow safe row keeps Diagnostics, Un-actions and Restore independent", async ({ page }) => {
    await load(page, withGesture(discard(2)));
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { bottom: 21, left: 44, right: 44 } });
    await page.setViewportSize({ width: 320, height: 254 });
    const diagnostics = log.getByRole("button", { name: "Diagnostics", exact: true });
    await diagnostics.tap();
    await expect(diagnostics).toHaveAttribute("aria-pressed", "true");
    await launcherOf(page).tap();
    await expect(page.getByRole("menu")).toBeVisible();
    await page.getByRole("button", { name: "Close Un-actions menu", exact: true }).tap();
    await expect(page.getByRole("menu")).toHaveCount(0);
    const tab = await probe(page, RESTORE);
    expect(tab.reach.left).toBeGreaterThanOrEqual(44);
    expect(tab.reach.right).toBeLessThanOrEqual(276);
    expect(tab.reach.w).toBeGreaterThanOrEqual(44);
    expect(tab.tall).toBeGreaterThanOrEqual(44);
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
  });

  test("Restore stays reachable across the log slot threshold", async ({ page }) => {
    await load(page, discard(2));
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    for (const height of [212, 211, 160, 120]) {
      await page.setViewportSize({ width: 568, height });
      await expect.poll(async () => (await probe(page, RESTORE)).tall).toBeGreaterThanOrEqual(43);
      const tab = await probe(page, RESTORE);
      expect(tab.reach.w).toBeGreaterThanOrEqual(43);
      const logTop = (await log.boundingBox())!.y;
      if (height >= 212) expect(tab.drawn.top).toBeGreaterThanOrEqual(logTop);
      else expect(tab.drawn.bottom).toBeLessThanOrEqual(logTop);
      expect(tab.stolen).toEqual([]);
    }
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    await expect(log).toBeVisible();
  });
});

for (const hasTouch of [true, false]) test.describe(`mulligan strip with ${hasTouch ? "touch" : "mouse"}`, () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch });
  test("a scrolled bottom-card row gives the last card and Peek their own hits", async ({ page, context }) => {
    const save = JSON.parse(discardState(7, 2));
    save.turn_number = 1;
    save.phase = "Untap";
    save.waiting_for = { type: "MulliganDecision", data: {
      pending: [{ player: 0, mulligan_count: 1, phase: { type: "BottomCards", count: 1, then: { type: "Keep" } } }],
      free_first_mulligan: false,
    } };
    const last = page.locator("button:has(.mulligan-card-bottom)").last();
    await load(page, { ...discard(2), save: JSON.stringify(save), open: async () => {
      await expect(last).toBeEnabled();
    } });
    // Reserve a scrollbar gutter inside the overlay even when the platform
    // normally paints its scrollbars over the content.
    await page.addStyleTag({ content: "[style*='--mulligan-panel-scale'] { scrollbar-gutter: stable }" });
    if (!hasTouch) {
      // The Load button leaves the pointer over the hand. Clear that card's
      // preview before scrolling a different card beneath the pointer.
      await page.mouse.move(1, 1);
      await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      const cdp = await context.newCDPSession(page);
      await cdp.send("Page.enable");
      await cdp.send("Page.setFontSizes", { fontSizes: { standard: 24 } });
    }
    await last.scrollIntoViewIfNeeded();
    const box = (await last.boundingBox())!;
    const tab = await probe(page, PEEK);
    expect(tab.reach.w).toBeGreaterThanOrEqual(hasTouch ? 43.5 : tab.drawn.w - 1);
    const y = (tab.drawn.top + tab.drawn.bottom) / 2;
    expect(y).toBeGreaterThan(box.y);
    expect(y).toBeLessThan(box.y + box.height);
    const hit = (x: number) => hasTouch ? page.touchscreen.tap(x, y) : page.mouse.click(x, y);
    expect(await last.evaluate((el, point) => {
      const target = document.elementFromPoint(point.x, point.y);
      return el.contains(target) ? "last card" : target?.outerHTML.slice(0, 240);
    }, { x: box.x + box.width - 2, y })).toBe("last card");
    await hit(box.x + box.width - 2);
    await expect(page.getByRole("button", { name: "Confirm Selection" })).toBeEnabled();
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    await hit(tab.area.right - 2);
    await expect(page.getByLabel(RESTORE)).toBeVisible();
  });
});

test.describe("mulligan Restore beside Game Menu", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });
  test("the direct Restore caller also clears the menu with the log open", async ({ page }) => {
    const save = JSON.parse(discardState(7, 2));
    save.turn_number = 0;
    save.waiting_for = { type: "MulliganDecision", data: {
      pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }], free_first_mulligan: false,
    } };
    await load(page, { ...discard(2), save: JSON.stringify(save), open: async (p) => {
      await expect(p.getByRole("button", { name: "Keep Hand" })).toBeVisible();
    } });
    const open = await probe(page, PEEK);
    expect(open.area.right).toBeLessThanOrEqual(812);
    expect(open.reach.w).toBeGreaterThanOrEqual(43.5);
    await page.getByLabel(PEEK).tap();
    await openLog(page);
    await page.addStyleTag({ content: "html { font-size: 40px }" });
    await page.setViewportSize({ width: 812, height: 240 });
    const menu = page.getByRole("button", { name: "Game menu", exact: true });
    const r = (await menu.boundingBox())!;
    const tab = await probe(page, RESTORE);
    expect(tab.area.left >= r.x + r.width || tab.drawn.top >= r.y + r.height).toBe(true);
    await menu.tap();
    await expect(page.locator(".game-menu-scroll")).toBeVisible();
    await menu.tap();
    await page.setViewportSize({ width: 812, height: 600 });
    await page.addStyleTag({ content: "html { font-size: 16px }" });
    const close = page.getByRole("button", { name: "Close game log" });
    const edge = (await close.boundingBox())!;
    await page.touchscreen.tap(edge.x + edge.width - 3, edge.y + edge.height / 2);
    await expect(close).toHaveCount(0);
    await expect(page.getByLabel(RESTORE)).toBeVisible();
    await page.getByLabel(RESTORE).tap();
    await expect(page.getByRole("button", { name: "Keep Hand" })).toBeVisible();
  });
});

// The attack picker draws its restore tab inside the board column, which the open log cuts to half
// the screen and which clips what hangs below it.
// On the shorter screen the column cannot hold the tab under the Game Menu button: it stands beside it.
for (const { height, rootFont, top } of [{ height: 200, rootFont: 16, top: 0 }, { height: 160, rootFont: 20, top: 0 },
  { height: 232, rootFont: 10, top: 56 }, { height: 240, rootFont: 20, top: 32 }, { height: 375, rootFont: 16, top: 32 }]) {
  test.describe(`coarse 812x${height} attack picker moved aside with the game log open, top inset ${top}`, () => {
    test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });

    test("the game menu and the restore tab both take a touch", async ({ page, context }) => {
      await load(page, attack);
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { top } });
      await page.getByLabel(PEEK).tap();
      await page.getByRole("button", { name: "Game menu", exact: true }).tap();
      await page.getByRole("button", { name: "Open Game Log", exact: true }).tap();
      const log = page.getByRole("region", { name: "Game log panel", exact: true });
      await expect(log).toBeVisible();
      await page.addStyleTag({ content: `html { font-size: ${rootFont}px }` });
      await page.setViewportSize({ width: 812, height });
      await page.waitForTimeout(700);
      const menu = page.getByRole("button", { name: "Game menu", exact: true });
      await menu.tap();
      await expect(page.locator(".game-menu-scroll"), "the menu button is not under the tab").toBeVisible();
      await menu.tap();
      await expect(page.locator(".game-menu-scroll")).toHaveCount(0);
      const box = (await page.getByLabel(RESTORE).boundingBox())!;
      const foot = Math.min(box.y + box.height, (await log.boundingBox())!.y);
      expect(foot - box.y, "44px of the tab shows above the log").toBeGreaterThanOrEqual(43.5);
      const tab = await probe(page, RESTORE);
      expect(tab.reach.w, "and it is hittable across 44px").toBeGreaterThanOrEqual(43.5);
      const button = (await menu.boundingBox())!;
      expect(tab.area.left >= button.x + button.width || box.y >= button.y + button.height,
        "its touch area covers no part of the Game Menu button").toBe(true);
      await page.touchscreen.tap(box.x + box.width / 2, (box.y + foot) / 2);
      await expect(page.getByLabel(RESTORE)).toHaveCount(0);
      await expect(log, "the log stays open").toBeVisible();
    });
  });
}

// The status row wraps its chips upward when they do not fit, which with some fonts puts the hand
// badge up in the middle of the screen. The row is squeezed until it wraps as high as it goes, and
// the badge is touched at its left end.
function fixtureCard(key: string) {
  return (JSON.parse(readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
  .split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`))!) as {
    card: { card_type: object; mana_cost: object; abilities: unknown[]; triggers: unknown[]; modal: { mode_descriptions: string[] }; additional_cost?: object };
  }).card;
}

/** The start of a printed mode, short of any symbol the row draws as an icon. */
const modeStart = (description: string) => description.replace(/^~ /, "").slice(0, 24);

/** A modal spell cast with basic lands, Grizzly Bears across the table, so the engine raises its own mode prompt. */
function modalCast(key: string, name: string, color: string[], lands: Array<"Plains" | "Mountain" | "Wastes">) {
  const card = fixtureCard(key);
  const spell = {
    ...gameObjectFactory.instant().inHand().ownedBy(0).named(name).withId(301).build(),
    card_id: 301, base_name: name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, color, base_color: color,
    abilities: card.abilities, base_abilities: card.abilities, modal: card.modal, additional_cost: card.additional_cost,
  };
  const sources = lands.map((land, index) => {
    const id = 310 + index;
    const object = gameObjectFactory.land().onBattlefield().ownedBy(0).named(land).withId(id).params({
      card_id: id, card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: land === "Wastes" ? [] : [land] },
    }).build();
    // Wastes has no land type, so its mana ability is its own.
    const abilities = land === "Wastes" ? fixtureCard("wastes").abilities : null;
    return abilities ? { ...object, abilities, base_abilities: abilities } : object;
  });
  const bears = gameObjectFactory.creature(2, 2).onBattlefield().ownedBy(1).named("Grizzly Bears").withId(304)
    .params({ card_id: 304, card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] } })
    .build();
  return {
    ...named4,
    database: { ...basicCards, wastes: fixtureCard("wastes"), [key]: card, "grizzly bears": fixtureCard("grizzly bears") },
    save: JSON.stringify({
      ...envelope.data.state,
      // Boros Charm's `GenericEffect` nodes require a save that records ability onsets.
      ability_onset_record: "Recorded",
      ...gameStateFactory.withPlayers({ id: 0, hand: [301] }, 1)
        .withObjects(spell as never, ...(sources as never[]), bears)
        .build(),
    }),
    open: async (page: Page) => {
      const size = page.viewportSize()!;
      // Under the mobile breakpoint a hand card takes no double click: cast at a desktop width.
      await page.setViewportSize({ width: 1280, height: 800 });
      // The engine starts and restores the save before the board shows.
      await expect(page.getByRole("button", { name: "Begin Combat", exact: true })).toBeVisible({ timeout: 60_000 });
      const held = page.locator('[data-hand-card][data-object-id="301"]');
      const mode = card.modal
        ? page.getByRole("dialog").getByRole("button").filter({ hasText: modeStart(card.modal.mode_descriptions[0]!) })
        : page.getByRole("button", { name: "Choose: You", exact: true });
      // A play the board receives before it settles is dropped, so play again until the prompt is up.
      await expect(async () => {
        if (!await mode.isVisible()) await held.dispatchEvent("dblclick", undefined, { timeout: 2_000 });
        await expect(mode).toBeVisible({ timeout: 3_000 });
      }).toPass({ timeout: 30_000 });
      if (!card.modal) {
        await mode.click();
        await expect(page.getByRole("button", { name: /kick it/i })).toBeVisible();
      }
      await page.setViewportSize(size);
    },
  } satisfies Scene;
}

const abradeModes = modalCast("abrade", "Abrade", ["Red"], ["Mountain", "Mountain"]);

test.describe("coarse Peek beside a stacked choice", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });
  test("the right edge of Kick it pays the kicker instead of peeking", async ({ page }) => {
    const panics = await load(page, modalCast("burst lightning", "Burst Lightning", ["Red"], Array(5).fill("Mountain")));
    const kick = page.getByRole("button", { name: /kick it/i });
    const box = (await kick.boundingBox())!;
    const peek = await probe(page, PEEK);
    expect(peek.reach.w).toBeGreaterThanOrEqual(43);
    expect(box.x + box.width).toBeLessThanOrEqual(peek.area.left + 0.5);
    await page.touchscreen.tap(box.x + box.width - 2, box.y + box.height / 2);
    await expect(kick).toHaveCount(0);
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
    expect(panics).toEqual([]);
  });
});

test.describe("coarse Peek beside a two-column choice", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });
  for (const [width, root, inset] of [[1024, 16, 0], [812, 16, 0], [812, 10, 0], [640, 12, 44], [650, 12, 44]] as const)
  test(`the right edge of No belongs to the option at ${width}px, ${root}px default and ${inset}px insets`, async ({ page }) => {
    await page.setViewportSize({ width, height: 375 });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Page.enable");
    await cdp.send("Page.setFontSizes", { fontSizes: { standard: root } });
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: inset, right: inset } });
    const save = JSON.parse(discardState(9, 2));
    save.waiting_for = { type: "OptionalEffectChoice", data: { player: 0, source_id: 10, description: "Draw a card." } };
    const no = page.getByRole("button", { name: "No", exact: true });
    // Layout fixture only: the save has no parked optional-effect resolution.
    const panics = await load(page, { ...discard(2), save: JSON.stringify(save), open: async () => {
      await expect(no).toBeVisible();
    } });
    const peek = await probe(page, PEEK);
    const box = (await no.boundingBox())!;
    expect(peek.reach.w).toBeGreaterThanOrEqual(43);
    expect(box.x + box.width).toBeLessThanOrEqual(peek.area.left + 0.5);
    expect(await no.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(r.right - 2, r.top + r.height / 2));
    })).toBe(true);
    expect(panics).toEqual([]);
  });
});

test.describe("coarse Peek beside three attachments", () => {
  test.use({ viewport: { width: 752, height: 1133 }, hasTouch: true });
  test("the rightmost Curse still takes a touch beside Peek", async ({ page }) => {
    const save = JSON.parse(auraState);
    for (const id of [185, 186]) {
      save.state.objects[id] = { ...save.state.objects[181], id, card_id: id };
      save.state.battlefield.push(id);
      save.state.waiting_for.data.valid_targets.push(id);
    }
    save.state.next_object_id = 187;
    const panics = await load(page, { ...aura, save: JSON.stringify(save), open: async (p) => {
      await p.getByRole("button", { name: "3 enchantments on this player", exact: true }).click();
      await expect(p.getByRole("dialog", { name: "You", exact: true })).toBeVisible();
    } });
    const cards = page.getByRole("dialog").getByRole("button", { name: /^Curse of Opulence/ });
    await expect(cards).toHaveCount(3);
    const box = (await cards.last().boundingBox())!;
    const peek = await probe(page, PEEK);
    expect(peek.reach.w).toBeGreaterThanOrEqual(43);
    expect(box.x + box.width).toBeLessThanOrEqual(peek.area.left + 0.5);
    await page.touchscreen.tap(box.x + box.width - 2, box.y + box.height / 2);
    await expect(page.getByText("Choose a permanent to enchant", { exact: true })).toBeVisible();
    expect(panics).toEqual([]);
  });
});
const borosModes = modalCast("boros charm", "Boros Charm", ["Red", "White"], ["Mountain", "Plains"]);
const kozilekModes = modalCast("kozilek's command", "Kozilek's Command", [], ["Wastes", "Wastes", "Wastes"]);

// The mode rows are narrower on a touch screen: long printed modes still show all their text there.
for (const viewport of [{ width: 1024, height: 1366 }, { width: 1366, height: 1024 }]) {
  for (const [key, scene] of [["boros charm", borosModes], ["kozilek's command", kozilekModes]] as const) {
    test.describe(`coarse tablet ${viewport.width}x${viewport.height} ${key} modes`, () => {
      test.use({ viewport, hasTouch: true });

      test("every mode shows its whole text", async ({ page }) => {
        const panics = await load(page, scene);
        for (const description of fixtureCard(key).modal.mode_descriptions) {
          const row = page.getByRole("dialog").getByRole("button").filter({ hasText: modeStart(description) });
          await row.scrollIntoViewIfNeeded();
          await expect(row, description).toBeInViewport({ ratio: 1 });
          expect(await row.evaluate((node) => {
            const right = node.getBoundingClientRect().right;
            return [node, ...Array.from(node.querySelectorAll("*"))].every((part) => getComputedStyle(part).textOverflow !== "ellipsis"
              && part.getBoundingClientRect().right <= right + 0.5
              && (part.clientWidth === 0 || part.scrollWidth <= part.clientWidth + 1));
          }), `nothing cut off: ${description}`).toBe(true);
        }
        expect(panics, "the engine accepts the scene's state").toEqual([]);
      });
    });
  }
}

// The second run has a larger browser default font, which moves every `rem` breakpoint but not the
// width at which the tab turns into the narrow screen's square.
for (const [width, font] of [[812, 16], [812, 24], [640, 24]] as const) test.describe(`coarse ${width}x375 modal spell beside the open tab, ${font}px default font`, () => {
  test.use({ viewport: { width, height: 375 }, hasTouch: true });

  test("a mode's right edge takes its own touch, and the tab keeps 44px", async ({ page, context }) => {
    const cdp = await context.newCDPSession(page);
    await cdp.send("Page.enable");
    const panics = await load(page, abradeModes);
    // Set once the game is up: at 24px the menu's Load button takes no click on this screen.
    await cdp.send("Page.setFontSizes", { fontSizes: { standard: font } });
    await page.waitForTimeout(400);
    expect(await page.evaluate(() => matchMedia("(min-width: 40rem)").matches), "the default font moved `sm`").toBe(font === 16);
    const mode = page.getByRole("dialog").getByRole("button", { name: /deals 3 damage/ });
    const tab = await probe(page, PEEK);
    const row = (await mode.boundingBox())!;
    const top = Math.max(row.y, tab.drawn.top), bottom = Math.min(row.y + row.height, tab.drawn.bottom);
    expect(bottom - top, "the mode is level with the tab").toBeGreaterThan(0);
    expect(tab.reach.w, "the tab keeps 44px of reach").toBeGreaterThanOrEqual(43.5);
    expect(tab.stolen, "its added area covers no control").toEqual([]);
    expect(row.x + row.width, "the mode ends short of the tab's touch area").toBeLessThanOrEqual(tab.area.left);
    const point = { x: row.x + row.width - 2, y: (top + bottom) / 2 };
    expect(await mode.evaluate((node, at) => node.contains(document.elementFromPoint(at.x, at.y)), point),
      "the mode itself takes the touch on its right edge").toBe(true);
    await page.touchscreen.tap(point.x, point.y);
    await expect(mode, "the touch chose the mode").toHaveCount(0);
    await expect(page.getByLabel(RESTORE), "and did not move the dialog").toHaveCount(0);
    expect(panics, "the engine accepts the scene's state").toEqual([]);
  });
});

test.describe("coarse 640x300 mode footer", () => {
  test.use({ viewport: { width: 640, height: 300 }, hasTouch: true });
  test("Cancel keeps its right edge at a 24px default font", async ({ page, context }) => {
    const cdp = await context.newCDPSession(page);
    await cdp.send("Page.enable");
    await load(page, abradeModes);
    await cdp.send("Page.setFontSizes", { fontSizes: { standard: 24 } });
    const cancel = page.getByRole("dialog").getByRole("button", { name: "Cancel", exact: true });
    await cancel.scrollIntoViewIfNeeded();
    const r = (await cancel.boundingBox())!;
    const tab = await probe(page, PEEK);
    expect(r.x + r.width).toBeLessThanOrEqual(tab.area.left);
    await page.touchscreen.tap(r.x + r.width - 2, r.y + r.height / 2);
    await expect(cancel).toHaveCount(0);
    await expect(page.getByLabel(RESTORE)).toHaveCount(0);
  });
});

test.describe("coarse 812x375 hand badge under a wrapped status row", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });

  for (const scene of [aura, discard(2)]) {
    test(`${scene.key}: the restore tab keeps 44px and a touch on the hand badge opens the hand`, async ({ page }) => {
      const panics = await load(page, scene);
      await page.getByLabel(PEEK).click();
      await expect(page.getByLabel(RESTORE)).toBeVisible();
      await page.waitForTimeout(500);
      await page.getByTestId("action-rail-status-row").evaluate((row) => {
        row.style.maxWidth = "110px";
        row.style.flexWrap = "wrap-reverse";
      });
      const badge = page.getByRole("button", { name: /^View full hand/ }).filter({ visible: true });
      await expect.poll(async () => (await badge.boundingBox())!.y, { message: "the badge has wrapped up" }).toBeLessThan(240);
      const tab = await probe(page, RESTORE);
      expect(tab.exactReach, "the restore tab keeps 44px").toBeCloseTo(44, 1);
      expect(tab.stolen, "its added area covers no control").toEqual([]);
      const box = (await badge.boundingBox())!;
      expect(tab.drawn.right, "the tab stands away from the badge").toBeLessThan(box.x);
      // Inside the strip a centred, 96px restore tab would put over the badge.
      expect(box.y + box.height / 2, "the badge is level with a centred tab's lower end").toBeLessThan((375 + 96) / 2);
      await page.touchscreen.tap(box.x + 0.6, box.y + box.height / 2);
      // By name: the dialog moved out of the way is still mounted, with its own Close button.
      await expect(page.getByRole("dialog", { name: /^Hand \(/ }), "the hand opens").toBeVisible();
      await expect(page.getByLabel(RESTORE), "the dialog stays out of the way").toHaveCount(1);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  }
});

/** The discard choice with one spell on the stack, so the board behind it draws the stack panel. */
function withStack(scene: Scene): Scene {
  const state = JSON.parse(scene.save) as { objects: Record<string, unknown>; stack: unknown[] };
  state.objects["500"] = gameObjectFactory.instant().ownedBy(1).named("Shock").withId(500).params({
    zone: "Stack", card_id: 500, card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  }).build();
  state.stack = [{ id: 500, source_id: 500, controller: 1, kind: { type: "Spell", data: { card_id: 500, actual_mana_spent: 1 } } }];
  return { ...scene, save: JSON.stringify(state) };
}

test.describe("stacked log Restore clear of the board", () => {
  test.use({ hasTouch: true });
  test("the right stack toggle expands independently at 812x800", async ({ page }) => {
    await page.setViewportSize({ width: 812, height: 800 });
    await load(page, withStack(discard(2)));
    await page.getByLabel(PEEK).tap();
    await page.getByRole("button", { name: "Collapse stack panel", exact: true }).tap();
    await openLog(page);
    const toggle = page.getByTestId("stack-collapsed-tab");
    const box = (await toggle.boundingBox())!;
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
    await expect(page.getByRole("button", { name: "Collapse stack panel", exact: true })).toBeVisible();
    await expect(page.getByLabel(RESTORE)).toBeVisible();
  });
  test("the graveyard center opens its viewer at 932x430 without insets", async ({ page }) => {
    await page.setViewportSize({ width: 932, height: 430 });
    await load(page, gotcha);
    await page.getByLabel(PEEK).tap();
    await openLog(page);
    await page.addStyleTag({ content: "html { font-size: 40px }" });
    const graveyard = page.locator('[data-graveyard-pile="0"]');
    await scrollBoardTo(page, graveyard);
    const pile = (await graveyard.boundingBox())!;
    await page.touchscreen.tap(pile.x + pile.width / 2, pile.y + pile.height / 2);
    await expect(page.getByRole("dialog").filter({ hasText: /Graveyard/i })).toBeVisible();
    await expect(page.getByLabel(RESTORE)).toHaveCount(1);
  });
});

// The collapsed stack's tab keeps the right edge; the restore tab is across the board from it.
for (const inset of [0, 44]) {
  test.describe(`coarse 812x375 collapsed stack, side insets ${inset}`, () => {
    test.use({ viewport: { width: 812, height: 375 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

    test("the restore tab and the stack's tab keep apart, both inside the safe area", async ({ page, context }) => {
      const panics = await load(page, withStack(discard(2)));
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: inset, right: inset } });
      await page.getByLabel(PEEK).click();
      await expect(page.getByLabel(RESTORE)).toBeVisible();
      await page.waitForTimeout(700);
      expect((await probe(page, RESTORE)).stolen, "beside the expanded stack the tab takes no control's tap").toEqual([]);
      await page.getByRole("button", { name: "Collapse stack panel", exact: true }).tap();
      const stackTab = page.getByTestId("stack-collapsed-tab");
      await expect.poll(async () => {
        const box = await stackTab.boundingBox();
        return box ? Math.round(box.x + box.width) : 0;
      }, { message: "the stack's tab rests at the safe area's edge" }).toBe(812 - inset);
      await expect.poll(async () => (await probe(page, RESTORE)).drawn.w).toBeCloseTo(36, 0);
      await page.waitForTimeout(700);
      const tab = await probe(page, RESTORE);
      const stack = (await stackTab.boundingBox())!;
      expect(tab.exactReach, "the restore tab keeps 44px").toBeCloseTo(44, 1);
      expect(tab.drawn.right, "the restore tab stands left of the stack's tab").toBeLessThanOrEqual(stack.x);
      expect(tab.drawn.left, "the restore tab is inside the safe area").toBeGreaterThanOrEqual(inset);
      await page.touchscreen.tap(tab.reach.right - 1, tab.drawn.top + tab.drawn.h / 2);
      await expect(page.getByLabel(RESTORE), "a touch in the added area restores the dialog").toHaveCount(0);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

/** `scene` with four opposing creatures, which fill a short screen's creature row. */
function withCreatures(scene: Scene): Scene {
  const state = JSON.parse(scene.save) as { objects: Record<string, unknown>; battlefield: number[] };
  for (const [index, name] of ["Grizzly Bears", "Balduvan Bears", "Runeclaw Bear", "Forest Bear"].entries()) {
    const id = 600 + index;
    state.objects[id] = gameObjectFactory.creature(2, 2).onBattlefield().ownedBy(1).named(name).withId(id).params({ card_id: id }).build();
    state.battlefield = [...(state.battlefield ?? []), id];
  }
  return { ...scene, save: JSON.stringify(state) };
}

// The smallest phones held sideways, and a home indicator, with the stack collapsed and a full row.
for (const { width, height, side, bottom } of [
  { width: 812, height: 375, side: 44, bottom: 21 }, { width: 640, height: 360, side: 0, bottom: 0 },
  { width: 640, height: 300, side: 0, bottom: 0 },
]) {
  test.describe(`coarse ${width}x${height} insets ${side}/${bottom} restore tab among its neighbours`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

    test("the restore tab covers no card and no control, and it and the stack's tab both take touches", async ({ page, context }) => {
      const panics = await load(page, withCreatures(withStack(discard(2))));
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: side, right: side, bottom } });
      await page.getByLabel(PEEK).click();
      await expect(page.getByLabel(RESTORE)).toBeVisible();
      await page.getByRole("button", { name: "Collapse stack panel", exact: true }).tap();
      const stackTab = page.getByTestId("stack-collapsed-tab");
      await expect.poll(async () => {
        const box = await stackTab.boundingBox();
        return box ? Math.round(box.x + box.width) : 0;
      }, { message: "the stack's tab rests at the safe area's edge" }).toBe(width - side);
      await page.waitForTimeout(700);
      const tab = await probe(page, RESTORE);
      const stack = (await stackTab.boundingBox())!;
      expect(tab.exactReach, "the restore tab keeps 44px").toBeCloseTo(44, 1);
      expect(tab.drawn.h, "the restore tab is 44px tall").toBeCloseTo(44, 0);
      expect(tab.drawn.left, "inside the safe area").toBeGreaterThanOrEqual(side);
      expect(tab.drawn.bottom, "above the home indicator").toBeLessThanOrEqual(height - bottom);
      expect(tab.drawn.right, "across the board from the stack's tab").toBeLessThan(stack.x);
      expect(tab.stolen, "its added area covers no control").toEqual([]);
      const cards = await page.locator("[data-permanent-card]").evaluateAll((elements) => elements.map((element) => {
        const r = element.getBoundingClientRect();
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom };
      }));
      expect(cards.length, "the row is occupied").toBeGreaterThanOrEqual(4);
      expect(cards.filter((card) => card.left < tab.reach.right - 0.5 && card.right > tab.reach.left
        && card.top < tab.drawn.bottom && card.bottom > tab.drawn.top), "no card lies under the restore tab").toEqual([]);
      // Its left end, which the dialog moved out of the way does not cover.
      await page.touchscreen.tap(stack.x + 4, stack.y + 8);
      await expect(page.getByRole("button", { name: "Collapse stack panel", exact: true }), "a touch opens the stack").toBeVisible();
      await expect(page.getByLabel(RESTORE), "and leaves the dialog out of the way").toHaveCount(1);
      await page.waitForTimeout(700);
      const open = await probe(page, RESTORE);
      expect(open.stolen, "beside the open stack the tab takes no control's tap").toEqual([]);
      await page.touchscreen.tap(open.reach.right - 1, open.drawn.top + open.drawn.h / 2);
      await expect(page.getByLabel(RESTORE), "a touch in the added area restores the dialog").toHaveCount(0);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

/** Every seat with six creatures and four basic lands, and a spell on the stack. */
function fullBoard(seats: number): Scene {
  const scene = withStack(discard(seats));
  const state = JSON.parse(scene.save) as { objects: Record<string, unknown>; battlefield: number[] };
  state.battlefield = [...(state.battlefield ?? [])];
  for (let seat = 0; seat < seats; seat += 1) {
    for (let index = 0; index < 6; index += 1) {
      const id = 700 + seat * 20 + index;
      state.objects[id] = gameObjectFactory.creature(2, 2).onBattlefield().ownedBy(seat).named(`Fixture Creature ${index + 1}`).withId(id)
        .params({ card_id: id, card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] } }).build();
      state.battlefield.push(id);
    }
    BASICS.slice(0, 4).forEach((name, index) => {
      const id = 710 + seat * 20 + index;
      state.objects[id] = gameObjectFactory.land().onBattlefield().ownedBy(seat).named(name).withId(id)
        .params({ card_id: index + 1, card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] } }).build();
      state.battlefield.push(id);
    });
  }
  return { ...scene, save: JSON.stringify(state) };
}

/** What lies under the whole touch target (drawn box and added area): with the tab out of the
 * way, the controls other than cards; and for each card the target overlaps, a point of the card
 * that still takes a touch with the tab there (null if it has none), the one furthest from the
 * tab, and whether the card is at least the 44px touch floor on each side. A card that takes no
 * touch even without the tab (the open stack's panel or the game log is over it) is left out. */
async function beneath(page: Page) {
  return page.getByLabel(RESTORE).evaluate((tab) => {
    const rect = tab.getBoundingClientRect(), area = getComputedStyle(tab, "::before"), own = getComputedStyle(tab);
    const px = (value: string) => parseFloat(value) || 0;
    const right = rect.right - px(own.borderRightWidth) - px(area.right);
    const drawnOnly = area.content === "none";
    const left = drawnOnly ? rect.left : rect.left + px(own.borderLeftWidth) + px(area.left);
    const top = drawnOnly ? rect.top : rect.top + px(own.borderTopWidth) + px(area.top);
    const bottom = drawnOnly ? rect.bottom : rect.bottom - px(own.borderBottomWidth) - px(area.bottom);
    const controls = new Set<string>();
    (tab as HTMLElement).style.pointerEvents = "none";
    for (let y = top + 0.5; y < bottom; y += 3) {
      for (let x = left + 0.5; x < right; x += 3) {
        const under = document.elementFromPoint(x, y)?.closest("button, a[href], input, select, textarea, summary, [role=button], [role=checkbox], [role=radio], [data-object-id]");
        if (under && !under.closest("[data-permanent-card]") && !under.querySelector("[data-permanent-card]")) {
          controls.add(under.getAttribute("aria-label") ?? under.textContent?.trim().slice(0, 24) ?? under.tagName);
        }
      }
    }
    const hits = (card: Element) => {
      const box = card.getBoundingClientRect(), points: Array<{ x: number; y: number }> = [];
      for (let x = box.left + 3; x < box.right; x += 4) {
        for (let y = box.top + 3; y < box.bottom; y += 4) {
          if (document.elementFromPoint(x, y)?.closest("[data-permanent-card]") === card) points.push({ x, y });
        }
      }
      return points;
    };
    const reachable = new Set(Array.from(document.querySelectorAll("[data-permanent-card]")).filter((card) => hits(card).length));
    (tab as HTMLElement).style.pointerEvents = "";
    const away = (p: { x: number; y: number }) => Math.hypot(Math.max(rect.left - p.x, 0, p.x - right), Math.max(rect.top - p.y, 0, p.y - rect.bottom));
    const overlapped = Array.from(document.querySelectorAll("[data-permanent-card]")).flatMap((card) => {
      const box = card.getBoundingClientRect();
      if (box.left >= right || box.right <= rect.left || box.top >= rect.bottom || box.bottom <= rect.top) return [];
      if (!reachable.has(card)) return [];
      const point = hits(card).sort((p, q) => away(q) - away(p))[0] ?? null;
      return [{ id: card.getAttribute("data-permanent-card"), point, fingerSized: Math.min(box.width, box.height) >= 44 }];
    });
    return { controls: [...controls], overlapped };
  });
}

for (const seats of [2, 4]) {
  for (const { width, height, side, bottom, root = 16 } of [
    { width: 1024, height: 430, side: 0, bottom: 0 }, { width: 932, height: 430, side: 59, bottom: 21, root: 10 },
    { width: 932, height: 430, side: 59, bottom: 21 }, { width: 812, height: 375, side: 44, bottom: 21 }, { width: 640, height: 300, side: 0, bottom: 0 },
  ]) {
    for (const stack of ["right collapsed", "left collapsed", "left open", "left collapsed, log open"] as const) {
      if ((width === 1024 || root !== 16) && stack !== "left open") continue;
      test.describe(`coarse ${width}x${height} insets ${side}/${bottom} ${seats} seats${root === 16 ? "" : `, ${root}px default font`}, full board, stack ${stack}`, () => {
        test.use({ viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

        test("the restore tab takes no control, and the cards it overlaps still take touches", async ({ page, context }) => {
          // Desktop opens the log by default, putting the stack below the board.
          const panics = await load(page, { ...fullBoard(seats), preferences: { logPanelLastChoice: "closed" } });
          const cdp = await context.newCDPSession(page);
          if (root !== 16) {
            await cdp.send("Page.enable");
            await cdp.send("Page.setFontSizes", { fontSizes: { standard: root } });
          }
          await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: side, right: side, bottom } });
          await page.getByLabel(PEEK).click();
          await expect(page.getByLabel(RESTORE)).toBeVisible();
          await page.waitForTimeout(700);
          if (stack !== "right collapsed") await page.getByRole("button", { name: "Dock stack on the left", exact: true }).tap();
          await page.waitForTimeout(700);
          if (stack !== "left open") await page.getByRole("button", { name: "Collapse stack panel", exact: true }).tap();
          if (stack === "left collapsed, log open") {
            await page.getByRole("button", { name: "Game menu", exact: true }).tap();
            await page.getByRole("button", { name: "Open Game Log", exact: true }).tap();
            await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
          }
          await page.waitForTimeout(1500);
          let tab = await probe(page, RESTORE);
          expect(tab.exactReach, "the restore tab keeps 44px").toBeCloseTo(44, 1);
          expect(tab.reach.w, "and touches reach that width").toBeGreaterThanOrEqual(43);
          const leftTab = stack.startsWith("left collapsed");
          if (stack === "left collapsed, log open") {
            expect(tab.area.right).toBeLessThanOrEqual(width - side);
            expect(tab.drawn.top).toBeGreaterThanOrEqual(height / 2);
          } else if (stack === "left open" && width >= 932) {
            const panel = (await page.getByTestId("stack-panel").boundingBox())!;
            const menu = (await page.getByRole("button", { name: "Game menu", exact: true }).boundingBox())!;
            expect(tab.area.left, "it stands beside Game Menu").toBeGreaterThanOrEqual(menu.x + menu.width);
            // At 10px the button's row is under 44px, so the tab's foot enters the stack's 44px header, above its title.
            expect(tab.drawn.bottom, "above the stack").toBeLessThanOrEqual(panel.y + (root === 16 ? 0 : 12));
            // The old Restore band crossed Shock at this point.
            await page.touchscreen.tap(side + 31, 230);
            await expect(page.locator("[data-card-preview]").first()).toBeVisible();
            await expect(page.getByLabel(RESTORE)).toHaveCount(1);
            await page.touchscreen.tap(width / 2, 6);
            await expect(page.locator("[data-card-preview]")).toHaveCount(0);
            // The desktop shell's engine badge comes after the menu button in this row.
            const badgeStart = await page.locator("[data-game-menu-anchor]").evaluate((row) =>
              row.firstElementChild!.getBoundingClientRect().right + parseFloat(getComputedStyle(row).columnGap));
            expect(badgeStart, "an engine badge would start past it").toBeGreaterThanOrEqual(tab.area.right);
          } else {
            expect(tab.drawn.left, "it is on the left, inside the safe area").toBeCloseTo(leftTab ? side + 48 : side, 0);
          }
          if (leftTab) {
            const stackTab = (await page.getByTestId("stack-collapsed-tab").boundingBox())!;
            expect(tab.area.left, "it stands past the stack's tab, so neither covers the other").toBeGreaterThanOrEqual(stackTab.x + stackTab.width);
          }
          const under = await beneath(page);
          expect(under.controls, "no control lies under it").toEqual([]);
          for (const card of under.overlapped) {
            expect(card.point, `card ${card.id} keeps somewhere to take a touch`).not.toBeNull();
            if (!card.fingerSized) continue;
            await page.touchscreen.tap(card.point!.x, card.point!.y);
            await expect(page.locator("[data-card-preview]").first(), `a touch on card ${card.id} opens its preview`).toBeVisible();
            await expect(page.getByLabel(RESTORE), `and leaves the dialog out of the way`).toHaveCount(1);
            // A touch on the preview's backdrop closes it.
            await page.touchscreen.tap(width / 2, 6);
            await expect(page.locator("[data-card-preview]"), `card ${card.id}'s preview closes`).toHaveCount(0);
            await page.waitForTimeout(300);
          }
          if (leftTab) {
            await page.getByTestId("stack-collapsed-tab").tap();
            await expect(page.getByRole("button", { name: "Collapse stack panel", exact: true }), "the stack's tab opens the stack").toBeVisible();
            await expect(page.getByLabel(RESTORE), "and leaves the dialog out of the way").toHaveCount(1);
            await page.waitForTimeout(700);
            // Collapsed again: the restore tab is tapped where it stands beside the stack's tab.
            await page.getByRole("button", { name: "Collapse stack panel", exact: true }).tap();
            await page.waitForTimeout(1500);
            await expect(page.getByTestId("stack-collapsed-tab"), "the stack's tab is back").toBeVisible();
            tab = await probe(page, RESTORE);
            expect(tab.reach.w, "touches still reach it beside the stack's tab").toBeGreaterThanOrEqual(43);
          }
          await page.touchscreen.tap(tab.reach.right - 1, tab.drawn.top + tab.drawn.h / 2);
          await expect(page.getByLabel(RESTORE), "a touch in the added area restores the dialog").toHaveCount(0);
          expect(panics, "the engine accepts the scene's state").toEqual([]);
        });
      });
    }
  }
}

test.describe("side Peek beside a cutout", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });
  for (const scene of [aura, attack]) test(`${scene.key} keeps all 44px inside the safe edge`, async ({ page }) => {
    await load(page, scene);
    if (scene === attack) await page.getByRole("button", { name: "Distribute", exact: true }).tap();
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: 44, right: 44 } });
    const tab = await probe(page, PEEK);
    expect(tab.area.right).toBeLessThanOrEqual(768.5);
    expect(tab.reach.w).toBeGreaterThanOrEqual(43.5);
    await page.touchscreen.tap(tab.area.right - 2, tab.drawn.top + tab.drawn.h / 2);
    await expect(page.getByLabel(RESTORE)).toBeVisible();
  });
});

// A notched phone on its side: `viewport-fit=cover` runs a full-width choice under the cutout, so
// its tab has to keep inside the right safe-area inset, and its choices clear of the tab.
test.describe("coarse 812x375 with a right safe-area inset", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

  test("a full-width choice's tab and the choices beside it both take touches", async ({ page, context }) => {
    const panics = await load(page, named40);
    const cdp = await context.newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { right: 44 } });
    await expect.poll(async () => (await probe(page, PEEK)).drawn.right, { message: "the tab keeps inside the inset" }).toBeCloseTo(812 - 44, 0);
    const tab = await probe(page, PEEK);
    expect(tab.exactReach, "exact reach is 44px").toBeCloseTo(44, 1);
    expect(tab.reach.w, "hittable across 44px").toBeGreaterThanOrEqual(43.5);
    expect(tab.reach.right, "all of it inside the safe area").toBeLessThanOrEqual(812 - 44);
    expect(tab.stolen, "added area covers no control").toEqual([]);
    // The choice nearest the tab: the rightmost option level with it.
    const nearest = await page.getByRole("dialog").evaluate((el, band) => Array.from(el.querySelectorAll("button"))
      .map((node) => ({ text: (node.textContent ?? "").trim(), r: node.getBoundingClientRect() }))
      .filter(({ text, r }) => text !== "" && text !== "Confirm" && r.bottom > band.top && r.top < band.bottom)
      .sort((a, b) => b.r.right - a.r.right)
      .map(({ text, r }) => ({ text, right: r.right, y: r.top + r.height / 2 }))[0], { top: tab.drawn.top, bottom: tab.drawn.bottom });
    expect(nearest, "a choice is level with the tab").toBeTruthy();
    expect(nearest.right, "it ends short of the tab's reach").toBeLessThanOrEqual(tab.area.left);
    await page.touchscreen.tap(nearest.right - 2, nearest.y);
    await expect(page.getByRole("button", { name: "Confirm", exact: true }), "the touch chose it").toBeEnabled();
    await expect(page.getByLabel(RESTORE), "and did not move the dialog").toHaveCount(0);
    await page.touchscreen.tap(tab.drawn.left + tab.drawn.w / 2, tab.drawn.top + tab.drawn.h / 2);
    await expect(page.getByLabel(RESTORE), "a touch on the tab moves the dialog out of the way").toBeVisible();
    expect(panics, "the engine accepts the scene's state").toEqual([]);
  });
});

const PHONES = [
  { width: 375, height: 812 }, { width: 390, height: 844 }, { width: 812, height: 375 }, { width: 568, height: 320 },
];

/** Both tabs of one scene at one viewport; `touch` says whether the pointer is coarse. */
function checkTabs(scene: Scene, viewport: { width: number; height: number }, touch: boolean) {
  const narrow = viewport.width < 640;
  const openSquare = narrow && scene.narrowOpenIsSquare;
  const restoreSquare = narrow;
  // On a phone on its side the restore tab is on the left edge and shorter, away from the hand button.
  const restoreShort = !narrow && viewport.height < 500;
  test(`${scene.key} ${scene.seats}p ${viewport.width}x${viewport.height} ${touch ? "touch" : "mouse"}: tabs keep their size, stay on screen, reach 44px by touch and take no control's tap`, async ({ page }) => {
    const panics = await load(page, scene);
    expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(touch);

    for (const [state, label, square] of [["open", PEEK, openSquare], ["peeked", RESTORE, restoreSquare]] as const) {
      if (state === "peeked") {
        await page.getByLabel(PEEK).click();
        await expect(page.getByLabel(RESTORE)).toBeVisible();
        await page.waitForTimeout(500);
      }
      const at = `${state} tab`;
      // The tab scales in; on a busy machine that can outlast the wait above.
      await expect.poll(async () => (await probe(page, label)).drawn.w, { message: `${at} width` }).toBeCloseTo(36, 0);
      const m = await probe(page, label);
      // Drawn size is main's: 36 x 96, or the 36px square a narrow viewport draws.
      expect(m.drawn.w, `${at} width`).toBeCloseTo(36, 0);
      expect(m.drawn.h, `${at} height`).toBeCloseTo(square ? 36 : state === "peeked" && restoreShort ? 44 : 96, 0);
      // The whole drawn box is on screen: a screen edge must not clip the tab.
      expect(m.drawn.left, `${at} left edge on screen`).toBeGreaterThanOrEqual(0);
      expect(m.drawn.right, `${at} right edge on screen`).toBeLessThanOrEqual(m.viewportW);
      expect(m.drawn.top, `${at} top edge on screen`).toBeGreaterThanOrEqual(0);
      expect(m.drawn.bottom, `${at} bottom edge on screen`).toBeLessThanOrEqual(m.viewportH);
      if (state === "open" && !square) {
        // Main's 12px hang, less where the card's gutter is too narrow to hold it and the
        // screen edge would clip the tab. The square top-corner tab does not hang.
        const panel = m.panel;
        expect(panel, `${at} sits against its card`).not.toBeNull();
        if (panel) {
          expect(m.drawn.right - panel.right, `${at} hang`).toBeCloseTo(scene.hang(viewport.width, touch), 0);
          if (scene.flushOpenTab) {
            expect(m.drawn.right, `${at} drawn right at the screen edge`).toBeCloseTo(m.viewportW, 0);
          }
        }
      }
      if (touch) {
        // 44px reach, wholly on screen, with nothing else under the added area.
        expect(m.reach.w, `${at} reach`).toBeGreaterThanOrEqual(43.5);
        // The box's exact width, from layout, is 44px. The sampled span below is read in whole
        // pixels, so it can come out up to a pixel wider than the box it samples.
        expect(m.exactReach, `${at} exact reach is 44px`).toBeCloseTo(44, 1);
        // Where the 44px comes from: 4px each side, or 8px toward the dialog alone for the choice
        // placement below `lg` (its card may reach the screen edge, so the outer side is never
        // assumed to have a gutter) and for the restore tab, which grows toward the board and
        // never toward the screen edge.
        const inwardOnly = state === "peeked" || (scene.openHitInwardOnly && viewport.width < 1024);
        const towardBoard = state === "peeked" && restoreShort ? { left: 0, right: 8 } : { left: 8, right: 0 };
        const squareRestore = state === "peeked" && square;
        expect(m.ext, `${at} added area per side`).toEqual(inwardOnly && !squareRestore ? towardBoard : { left: 4, right: 4 });
        if (squareRestore) {
          // The square grows in height too: 4px above and below land on it.
          expect(await page.getByLabel(label).evaluate((node) => {
            const box = node.getBoundingClientRect(), x = box.left + box.width / 2;
            return [box.top - 3, box.bottom + 3].every((y) => node.contains(document.elementFromPoint(x, y)));
          }), `${at} reaches 44px up and down`).toBe(true);
        }
        if (state === "peeked" && restoreShort) expect(m.drawn.left, `${at} left edge`).toBeCloseTo(0, 0);
        expect(m.reach.w, `${at} sampled reach is the box, give or take the pixel grid`).toBeLessThanOrEqual(45.5);
        expect(m.reach.left, `${at} reach left on screen`).toBeGreaterThanOrEqual(0);
        expect(m.reach.right, `${at} reach right on screen`).toBeLessThanOrEqual(m.viewportW);
        expect(m.probed, `${at} the added area was probed`).toBeGreaterThan(0);
        expect(m.stolen, `${at} added area covers no control`).toEqual([]);
        // One unbroken span: every pixel column between the first and the last the tab answers to lands
        // on it. (The shared `expectReach44` helper rejected a box that ends at the screen edge, though
        // its layout width is 44px: sampled hit columns come out a column left of the layout box.)
        expect(m.gaps, `${at} columns inside the reach that do not land on the tab; measured ${JSON.stringify(m)}`).toEqual([]);
      } else {
        // A mouse gets the drawn box.
        expect(m.pseudo, `${at} has no invisible area`).toBe("none");
        expect(m.reach.w, `${at} reach is the drawn width`).toBeLessThanOrEqual(m.drawn.w + 1);
      }
    }
    expect(panics, "the engine accepts the scene's state").toEqual([]);
  });
}

for (const viewport of TABLETS) {
  test.describe(`coarse tablet ${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport, hasTouch: true });
    checkTabs(aura, viewport, true);
    // Every seat count: the board behind the restore tab differs, the dialog does not.
    for (const seats of viewport.width <= 1180 ? [2, 3, 4] : [2]) checkTabs(discard(seats), viewport, true);
  });
}
// The attack picker's `tight` placement: its card is centred, so even at 744 the gutter is 162px
// and the coarse pointer must hang the full 12px.
for (const viewport of [{ width: 1180, height: 820 }, { width: 744, height: 1133 }]) {
  test.describe(`coarse tablet ${viewport.width}x${viewport.height} attack picker`, () => {
    test.use({ viewport, hasTouch: true });
    checkTabs(attack, viewport, true);
  });
}
// The picker's own rows end short of the tab's reach, in both modes: a tap meant for an attack
// target must not land on the tab beside it. Every row in the scrolling body counts, wherever it
// sits now, since any of them can scroll level with the tab. On the two short screens the tab is
// level with Distribute's footer buttons too.
for (const { root = 16, ...viewport } of [{ width: 375, height: 812 }, { width: 390, height: 844 }, { width: 744, height: 1133 }, { width: 1180, height: 820 },
  { width: 568, height: 320 }, { width: 812, height: 375 }, { width: 568, height: 320, root: 10 }, { width: 812, height: 375, root: 10 }]) {
  test.describe(`coarse ${viewport.width}x${viewport.height} attack picker rows at ${root}px`, () => {
    test.use({ viewport, hasTouch: true });
    for (const mode of ["Attack All", "Distribute"] as const) {
      test(`${mode} rows keep a gap from the open tab's reach`, async ({ page }) => {
        const panics = await load(page, attack);
        if (root !== 16) await page.addStyleTag({ content: `html { font-size: ${root}px }` });
        const dialog = page.getByRole("dialog", { name: "Choose Attack Target", exact: true });
        if (mode === "Distribute") {
          await dialog.getByRole("button", { name: "Distribute", exact: true }).click();
          // Below `md` the rows are an accordion: open the first, so its own controls are measured.
          const row = dialog.locator("button[aria-expanded]").first();
          if (await row.isVisible()) await row.click();
        }
        await page.waitForTimeout(300);
        const tab = await probe(page, PEEK);
        // The tab has to be there to be cleared: with no hit span every row would read as clear.
        expect(tab.reach.w, "the open tab is hittable across 44px").toBeGreaterThanOrEqual(43.5);
        expect(tab.reach.left, "the open tab's reach is on screen").toBeGreaterThanOrEqual(0);
        expect(tab.reach.right, "the open tab's reach is on screen").toBeLessThanOrEqual(viewport.width);
        const beside = await dialog.evaluate((el, name) => {
          const peek = el.querySelector(`[aria-label="${name}"]`)!.getBoundingClientRect();
          return Array.from(el.querySelectorAll("button, table"), (node) => ({ node, r: node.getBoundingClientRect() }))
            .filter(({ node, r }) => node.getAttribute("aria-label") !== name && r.width > 0
              && (node.closest(".flex-1.overflow-y-auto") != null || (r.bottom > peek.top && r.top < peek.bottom)))
            .map(({ node, r }) => ({ right: r.right, text: (node.textContent ?? "").trim().slice(0, 40) }));
        }, PEEK);
        expect(beside.length, "rows drawn beside the tab").toBeGreaterThan(0);
        expect(beside.filter((row) => tab.area.left - row.right < 4), `rows within 4px of the reach, which starts at x ${tab.area.left}`).toEqual([]);
        // Real touches: the open tab moves the picker out of the way and the restore tab brings it back.
        await page.touchscreen.tap(tab.reach.left + 1, tab.drawn.top + tab.drawn.h / 2);
        await expect(page.getByLabel(RESTORE), "a touch on the open tab peeks the picker").toBeVisible();
        await page.waitForTimeout(500);
        const restore = await probe(page, RESTORE);
        expect(restore.reach.w, "the restore tab is hittable across 44px").toBeGreaterThanOrEqual(43.5);
        await page.touchscreen.tap(restore.drawn.left + restore.drawn.w / 2, restore.drawn.top + restore.drawn.h / 2);
        await expect(page.getByLabel(RESTORE), "a touch on the restore tab brings the picker back").toHaveCount(0);
        await expect(dialog).toBeVisible();
        if (root === 10 && mode === "Attack All") {
          const target = dialog.locator(".flex-1.overflow-y-auto button").first();
          await target.scrollIntoViewIfNeeded();
          const box = (await target.boundingBox())!;
          await page.touchscreen.tap(box.x + box.width - 2, box.y + box.height / 2);
          await expect(dialog).toHaveCount(0);
          await expect(page.getByLabel(RESTORE)).toHaveCount(0);
        }
        expect(panics, "the engine accepts the scene's state").toEqual([]);
      });
    }
  });
}
for (const viewport of MICE) {
  test.describe(`mouse ${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport, hasTouch: false });
    checkTabs(aura, viewport, false);
    checkTabs(discard(2), viewport, false);
  });
}
// A mouse has no touch band, so below `lg` it keeps main's hang until the drawn box itself would
// clip; at 744 the Aura card fills the 8px gutter and the tab hangs all 8px, flush with the edge.
test.describe("mouse 744x1133", () => {
  test.use({ viewport: { width: 744, height: 1133 }, hasTouch: false });
  checkTabs(aura, { width: 744, height: 1133 }, false);
});
for (const viewport of PHONES) {
  test.describe(`phone ${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport, hasTouch: true });
    checkTabs(aura, viewport, true);
    checkTabs(discard(2), viewport, true);
  });
}

// The named choice's two card widths, below `lg` so the new `right` is what is measured.
for (const viewport of [{ width: 744, height: 1133 }, { width: 820, height: 1180 }]) {
  test.describe(`coarse tablet ${viewport.width}x${viewport.height} named choice`, () => {
    test.use({ viewport, hasTouch: true });
    checkTabs(named4, viewport, true);
    // Forty options overflow the card's 768px cap, but 744px is narrower than that cap, so the
    // card fills the screen whether or not `max-w-full` overrides the cap: the tab must sit
    // flush. At 820 the cap could leave a 26px gutter, so only the w-fit scene runs there.
    if (viewport.width === 744) checkTabs(named40, viewport, true);
  });
}

// A tap in the area the touch box adds must work the tab, and one past it must not.
for (const viewport of [{ width: 820, height: 1180 }, { width: 1180, height: 820 }]) {
  test.describe(`taps on the added area, coarse tablet ${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport, hasTouch: true });
    for (const scene of [aura, discard(2)]) {
      test(`${scene.key}: a tap just inside each edge of the 44px reach works the tab; one just past it does not`, async ({ page }) => {
        const panics = await load(page, scene);
        const open = await probe(page, PEEK);
        const cy = open.drawn.top + open.drawn.h / 2;
        // Open tab: a tap 1.5px inside the outer end of each added band peeks the dialog. (Hit testing in
        // this browser sits within one pixel of the layout box: the sampled hit columns come out a
        // column left of the box, the screen's last column answers to no element, and the layout width
        // itself is asserted exactly above. So the taps stay one pixel clear of the box's very end.)
        expect(open.reach.left, "the open tab adds area on its inner side").toBeLessThan(open.drawn.left - 1);
        const outerTaps = [
          ...(open.ext.left > 0 ? [open.drawn.left - open.ext.left + 1.5] : []),
          ...(open.ext.right > 0 ? [open.drawn.right + open.ext.right - 1.5] : []),
        ];
        expect(outerTaps.length, "the open tab has an added band to tap").toBeGreaterThan(0);
        for (const x of outerTaps) {
          await page.touchscreen.tap(x, cy);
          await expect(page.getByLabel(RESTORE), `a tap at x=${x} (1.5px inside the outer end of an added band) peeks the dialog`).toBeVisible();
          await page.waitForTimeout(400);
          await page.getByLabel(RESTORE).click();
          // The open tab stays mounted, off screen, while peeked; the restore tab is what goes away.
          await expect(page.getByLabel(RESTORE)).toHaveCount(0);
          await page.waitForTimeout(400);
        }
        await page.touchscreen.tap(open.reach.left + 1, cy);
        await expect(page.getByLabel(RESTORE), "a tap in the open tab's added area peeks the dialog").toBeVisible();
        await page.waitForTimeout(500);

        const restore = await probe(page, RESTORE);
        const ry = restore.drawn.top + restore.drawn.h / 2;
        // A tap just past the reach, on either side, leaves the dialog peeked.
        await page.touchscreen.tap(restore.reach.left - 3, ry);
        await page.waitForTimeout(300);
        await expect(page.getByLabel(RESTORE), "a tap past the restore tab's reach leaves it peeked").toBeVisible();
        if (restore.reach.right + 3 < restore.viewportW) {
          await page.touchscreen.tap(restore.reach.right + 3, ry);
          await page.waitForTimeout(300);
          await expect(page.getByLabel(RESTORE), "a tap past the restore tab's right reach leaves it peeked").toBeVisible();
        }
        // A tap at the restore tab's added inner edge restores the dialog.
        expect(restore.reach.left, "the restore tab adds area toward the board").toBeLessThan(restore.drawn.left - 1);
        await page.touchscreen.tap(restore.reach.left + 1, ry);
        await expect(page.getByLabel(RESTORE), "a tap in the restore tab's added area restores the dialog").toHaveCount(0);
        expect(panics, "the engine accepts the scene's state").toEqual([]);
      });
    }
  });
}

async function openLog(page: Page) {
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  // A scene that casts at desktop width arrives with the log already open.
  if (!await log.isVisible()) {
    await page.getByRole("button", { name: "Game menu", exact: true }).tap();
    await page.getByRole("button", { name: "Open Game Log", exact: true }).tap();
  }
  await expect(log).toBeVisible();
  await page.waitForTimeout(700);
  return log;
}

/** Short split boards where the open left stack keeps its own column and the board scrolls by more
 * than 100px: a wide window under 300px tall. Narrower, the stack moves to the bottom row, or the
 * board scrolls too little to reach the tab. */
const SPLIT_SIZES = [[1024, 280, 0, 0, 3], [1024, 280, 0, 0, 4], [1180, 250, 0, 0, 3], [1366, 265, 0, 0, 4]] as const;
// A stack open in its own left column scrolls with the board, while Restore stays fixed beside the
// Game Menu. Scrolled, the stack is cut off at the tab's foot, so each takes its own touches.
for (const [width, height, side, bottom, seats] of SPLIT_SIZES) {
  test.describe(`coarse ${width}x${height} insets ${side}/${bottom} ${seats}-seat split board, stack open on the left, board scrolled`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

    test("the stack card and Restore each take their own touch", async ({ page, context }) => {
      const panics = await load(page, { ...fullBoard(seats), preferences: { logPanelLastChoice: "closed", multiplayerBoardLayout: "split", multiplayerSplitLayoutNudgeDismissed: true } });
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: side, right: side, bottom } });
      await page.getByLabel(PEEK).click();
      await expect(page.getByLabel(RESTORE)).toBeVisible();
      await page.waitForTimeout(700);
      await page.getByRole("button", { name: "Dock stack on the left", exact: true }).tap();
      await page.waitForTimeout(1200);
      const panel = page.locator("[data-stack-left-column]");
      await expect(panel, "the stack has a column of its own").toHaveCount(1);
      const port = page.locator("[data-board-scrollport]");
      const scrollTop = () => port.evaluate((node) => node.scrollTop);
      const clip = () => panel.evaluate((node) => getComputedStyle(node).clipPath);
      expect(await clip(), "unscrolled, nothing is cut off").toBe("none");
      const restore = page.getByLabel(RESTORE);
      const tab = (await restore.boundingBox())!;
      // A finger drag on the board, below the stack column.
      const start = await port.evaluate((node) => {
        const box = node.getBoundingClientRect();
        for (let y = box.bottom - 8; y > box.top + 120; y -= 4) {
          for (const x of [box.left + box.width * 0.55, box.left + box.width * 0.75]) {
            let hit = document.elementFromPoint(x, y);
            while (hit && hit !== node && !/auto|scroll/.test(getComputedStyle(hit).overflowY) && getComputedStyle(hit).touchAction !== "none") hit = hit.parentElement;
            if (hit === node) return { x, y };
          }
        }
        throw new Error("nowhere to start the scroll");
      });
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [start] });
      for (let step = 1; step <= 10; step += 1) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: start.x, y: start.y - step * 10 }] });
      }
      await page.waitForTimeout(100);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await page.waitForTimeout(500);
      const moved = await scrollTop();
      expect(moved, "the board scrolls far enough to bring the stack up to the tab").toBeGreaterThanOrEqual(60);
      const card = page.locator("[data-stack-left-column] [data-stack-entry]").first();
      const cardBox = (await card.boundingBox())!;
      expect(cardBox.y, "the stack card has reached the tab's row").toBeLessThan(tab.y + tab.height);
      // Under the whole tab, with it out of the way, nothing of the stack takes a touch.
      const stackUnderTab = () => restore.evaluate((node) => {
        const box = node.getBoundingClientRect();
        (node as HTMLElement).style.pointerEvents = "none";
        const hits: string[] = [];
        for (let y = box.top + 1; y < box.bottom; y += 3) {
          for (let x = box.left - 1; x < box.right + 9; x += 3) {
            if (document.elementFromPoint(x, y)?.closest("[data-testid=stack-panel]")) hits.push(`${Math.round(x)},${Math.round(y)}`);
          }
        }
        (node as HTMLElement).style.pointerEvents = "";
        return hits;
      });
      expect(await stackUnderTab(), "no part of the stack lies under the tab").toEqual([]);
      // The card's visible part below the tab takes the touch: low on its art, clear of the title band,
      // whose name tag and controller badge take taps of their own.
      const point = await card.evaluate((node, footY) => {
        const box = node.getBoundingClientRect();
        for (let y = box.bottom - 8; y > Math.max(box.top, footY) + 4; y -= 4) {
          const x = box.left + box.width / 2;
          const hit = document.elementFromPoint(x, y);
          if (hit?.closest("[data-stack-entry]") === node && (hit.closest("button, a[href], [role=button]") ?? node) === node) return { x, y };
        }
        return null;
      }, tab.y + tab.height);
      expect(point, "the stack card shows below the tab").not.toBeNull();
      await page.touchscreen.tap(point!.x, point!.y);
      await expect(page.locator("[data-card-preview]").first(), "a touch on the stack card opens its preview").toBeVisible();
      await expect(restore, "and leaves the dialog out of the way").toHaveCount(1);
      await page.touchscreen.tap(width / 2, height - 6);
      await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      // Focus brings the touched card back into view, so the board and the stack move a little.
      expect(await scrollTop(), "the board is still scrolled").toBeGreaterThan(0);
      await expect.poll(stackUnderTab, "and still no part of the stack lies under the tab").toEqual([]);
      // The stack's header comes back with the board.
      await port.evaluate((node) => node.scrollTo({ top: 0 }));
      await expect.poll(clip, "scrolled back, nothing is cut off").toBe("none");
      await expect(page.getByRole("button", { name: "Collapse stack panel", exact: true }), "and the stack can collapse").toBeVisible();
      await port.evaluate((node, top) => node.scrollTo({ top }), moved);
      await expect.poll(stackUnderTab, "scrolled again, no part of the stack lies under the tab").toEqual([]);
      await page.touchscreen.tap(tab.x + tab.width / 2, tab.y + tab.height / 2);
      await expect(page.getByLabel(PEEK), "a touch on Restore brings the dialog back").toBeVisible();
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

// With the log open the board is the top half of a short screen, and a grouped pile's count sits in
// its outer column.
for (const [width, height, side] of [[812, 375, 0], [812, 375, 44], [568, 320, 0], [568, 254, 0]] as const) {
  test.describe(`coarse ${width}x${height} land pile under a moved-aside dialog, game log open, side inset ${side}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true });

    test("a touch on the pile's count expands it, and the dialog stays moved aside", async ({ page, context }) => {
      const panics = await load(page, width === 568 ? withGesture(abradeModes) : abradeModes);
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: side, right: side, bottom: height === 254 ? 22 : side ? 21 : 0 } });
      await page.getByLabel(PEEK).tap();
      await openLog(page);
      // As the log opens, before any scroll.
      const tab = await probe(page, RESTORE);
      expect(tab.exactReach, "the restore tab keeps 44px").toBeCloseTo(44, 1);
      expect(tab.reach.w, "touches reach that width").toBeGreaterThanOrEqual(43);
      expect(tab.tall, "and that height").toBeGreaterThanOrEqual(43);
      expect(tab.stolen, "its added area covers no control").toEqual([]);
      expect((await beneath(page)).controls, "no control lies under it").toEqual([]);
      const expand = page.getByRole("button", { name: "Expand Mountain group", exact: true });
      await scrollBoardTo(page, expand);
      expect((await probe(page, RESTORE)).stolen, "scrolled to the pile, its added area still covers no control").toEqual([]);
      expect((await beneath(page)).controls, "and no control lies under it").toEqual([]);
      const count = (await expand.boundingBox())!;
      await page.touchscreen.tap(count.x + count.width / 2, count.y + count.height / 2);
      await expect(page.getByRole("button", { name: "Collapse Mountain group", exact: true }), "the pile expands").toBeVisible();
      if (width === 568) {
        await launcherOf(page).tap();
        await expect(page.getByRole("menu")).toBeVisible();
      }
      await expect(page.getByLabel(RESTORE), "and the dialog stays moved aside").toHaveCount(1);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

test.describe("log filter space", () => {
  test.use({ hasTouch: true });
  for (const [width, height, inset] of [[568, 320, 0], [568, 254, 21], [568, 160, 34], [568, 120, 21], [320, 160, 22], [320, 254, 21], [320, 254, 22], [320, 375, 21]] as const) test(`Jump to latest reveals an arriving play hidden by expanded Filters at ${width}x${height}, bottom inset ${inset}`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const state = JSON.parse(abradeModes.save);
    // Seed a populated Timeline in the inset case. The next play arrives
    // while the list is hidden, and another while reading the first match.
    state.max_lands_per_turn = 4;
    const earlier = inset ? [314, 315] : [];
    for (const id of [...earlier, ...(inset ? [313] : []), 312]) {
      state.objects[id] = { ...state.objects[310], id, card_id: id, zone: "Hand" };
      state.players[0].hand.push(id);
    }
    const handCard = (id: number) => page.locator(`[data-hand-card][data-object-id="${id}"]`);
    const scene = { ...abradeModes, save: JSON.stringify(state), open: async () => {
      await expect(handCard(312)).toBeVisible();
      for (const id of earlier) await playByDoubleClick(handCard(id));
    } };
    await load(page, inset ? withGesture(scene) : scene);
    await page.setViewportSize({ width: 568, height: 320 });
    const log = await openLog(page);
    await log.getByRole("button", { name: /^Filters/ }).tap();
    await log.locator("#game-log-search").fill("Mountain");
    await expect(log.getByRole("button", { name: "Filters (1)" })).toBeVisible();
    const play = log.locator("[data-category]").filter({ hasText: /plays Mountain/ });
    await expect(play).toHaveCount(earlier.length);
    const cdp = await page.context().newCDPSession(page);
    const lift = async (id: number) => {
      const land = handCard(id);
      // Its row shows only the top of a resting card.
      await scrollBoardTo(page, land, 0.2);
      // The mobile fan takes the gesture on its hand surface. Lift the land
      // while the filter still hides the list, without resizing to desktop.
      const from = await land.evaluate((card) => {
        const box = card.getBoundingClientRect();
        const x = box.left + box.width / 2;
        for (let y = box.top + 4; y < box.bottom; y += 4) {
          if (document.elementFromPoint(x, y)?.closest("[data-player-hand]")) return { x, y };
        }
        throw new Error("Mountain is outside the hand surface");
      });
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [from] });
      await expect(page.locator("[data-card-preview]")).toBeVisible();
      for (let step = 1; step <= 10; step++) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: from.x, y: from.y - step * 20 }] });
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      if (id === 301) await expect(page.getByLabel(PEEK)).toBeVisible();
      else await expect(land).toHaveCount(0);
      // Let Chromium settle the native swipe before the next touch.
      await page.waitForTimeout(500);
    };
    await lift(312);
    await expect(play).toHaveCount(earlier.length + 1);
    await expect(play.last()).not.toBeInViewport();
    const jump = log.getByRole("button", { name: "Jump to latest (1)" });
    if (width === 320) {
      // Keep Filters covering the entries during the cast. Growing to a
      // desktop viewport here would reveal the list and clear unread.
      await lift(301);
      await page.getByLabel(PEEK).tap();
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: 44, right: 44, bottom: inset } });
      await page.setViewportSize({ width, height });
      await expect(jump).toBeInViewport({ ratio: 1 });
      if (height === 160) {
        const close = log.getByRole("button", { name: "Close game log", exact: true });
        const a = (await close.boundingBox())!;
        const b = (await jump.boundingBox())!;
        expect(a.x + a.width).toBeLessThanOrEqual(b.x);
        await page.touchscreen.tap(a.x + a.width - 3, a.y + a.height / 2);
        await expect(log).toHaveCount(0);
        await openLog(page);
        await expect(jump).toBeInViewport({ ratio: 1 });
        await jump.tap();
        await expect(jump).toHaveCount(0);
        await expect(play.last()).toBeInViewport();
        return;
      }
      const views = log.getByRole("button", { name: "Diagnostics", exact: true });
      await views.scrollIntoViewIfNeeded();
      const tab = await probe(page, RESTORE);
      const target = (await jump.boundingBox())!;
      const view = (await views.boundingBox())!;
      expect(target.x + target.width).toBeLessThanOrEqual(width - 44);
      expect(target.x + target.width <= tab.area.left || target.y > tab.drawn.bottom).toBe(true);
      expect(view.x + view.width).toBeLessThanOrEqual(target.x);
      await jump.tap();
      await expect(jump).toHaveCount(0);
      await expect(play.last()).toBeInViewport();
      await views.tap();
      await expect(views).toHaveAttribute("aria-pressed", "true");
      await page.getByLabel(RESTORE).tap();
      await expect(page.getByLabel(RESTORE)).toHaveCount(0);
      return;
    }
    if (inset) {
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { bottom: inset, right: 59 } });
      await page.setViewportSize({ width: 568, height });
      await expect.poll(async () => {
        const box = (await jump.boundingBox())!;
        return box.x + box.width;
      }).toBeLessThanOrEqual(568 - 59);
    }
    await expect(jump).toBeInViewport({ ratio: 1 });
    await jump.tap();
    await expect(play.last()).toBeInViewport({ ratio: 0.9 });
    const row = (await play.last().boundingBox())!;
    expect(row.y + row.height).toBeLessThanOrEqual(page.viewportSize()!.height - inset);
    if (height < 254) expect(row.x).toBeGreaterThanOrEqual(56);
    await expect(jump).toHaveCount(0);
    if (height === 254) {
      const timeline = log.getByRole("button", { name: "Timeline", exact: true });
      await expect(timeline).toBeInViewport({ ratio: 1 });
      const tab = (await timeline.boundingBox())!;
      await expect(launcherOf(page)).toBeVisible();
      expect(tab.x).toBeGreaterThanOrEqual(56);
      expect(await timeline.evaluate((button) => {
        const r = button.getBoundingClientRect();
        return button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      })).toBe(true);
    }
    if (inset) {
      await play.first().evaluate((entry) => { entry.parentElement!.scrollTop = 0; });
      await expect(play.first()).toBeInViewport({ ratio: 0.9 });
      // The full hand is needed for another play on the shortest boards.
      if (height < 254) await page.setViewportSize({ width: 568, height: 254 });
      await lift(313);
      if (height < 254) await page.setViewportSize({ width: 568, height });
      await expect(play).toHaveCount(4);
      await expect(jump).toBeInViewport({ ratio: 1 });
      await jump.tap();
      await expect(play.last()).toBeInViewport({ ratio: 0.9 });
      await expect(jump).toHaveCount(0);
    }
  });

  test("collapsed Filters is visible on a short screen", async ({ page }) => {
    await page.setViewportSize({ width: 568, height: 320 });
    await load(page, { ...abradeModes, open: async (p) => {
      await expect(p.getByTestId("player-area-0")).toBeVisible();
    } });
    const log = await openLog(page);
    const filters = log.getByRole("button", { name: /^Filters/ });
    await expect(filters).toBeInViewport({ ratio: 1 });
    await filters.tap();
    await expect(filters).toHaveAttribute("aria-expanded", "true");
  });

  for (const [width, height, view] of [[375, 812, "Timeline"], [568, 320, "Timeline"], [320, 700, "Diagnostics"]] as const)
  test(`a matching play is readable below expanded Filters at ${width}x${height} in ${view}`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const state = JSON.parse(abradeModes.save);
    state.objects[312] = { ...state.objects[310], id: 312, card_id: 312, zone: "Hand" };
    state.players[0].hand.push(312);
    const panics = await load(page, { ...abradeModes, save: JSON.stringify(state), open: async (p) => {
      const land = p.locator('[data-hand-card][data-object-id="312"]');
      await expect(land).toBeVisible();
      await playByDoubleClick(land);
      await abradeModes.open(p);
    } });
    await page.setViewportSize({ width, height });
    if (view === "Diagnostics") await page.addStyleTag({ content: "html { font-size: 40px }" });
    await page.getByLabel(PEEK).tap();
    const log = await openLog(page);
    await log.getByRole("button", { name: view, exact: true }).tap();
    const filters = log.getByRole("button", { name: /^Filters/ });
    const entry = log.locator('[data-category]').filter({ hasText: /plays Mountain/ }).first();
    await expect(entry).toBeVisible();
    await filters.tap();
    await log.locator("#game-log-search").fill("Mountain");
    await expect(filters).toHaveText("Filters (1)");
    await expect(filters).toHaveAttribute("aria-expanded", "true");
    if (width !== 375) await entry.scrollIntoViewIfNeeded({ timeout: 4_000 });
    await expect(entry).toBeInViewport({ ratio: 0.9, timeout: 3_000 });
    // Intersection alone cannot see a dialog painted over the result.
    await expect(page.locator('[role="dialog"]').first()).not.toBeInViewport();
    await expect(page.getByLabel(RESTORE)).toBeVisible();
    expect(panics).toEqual([]);
  });
});

test.describe("square Restore beside translated log buttons", () => {
  test.use({ viewport: { width: 320, height: 700 }, hasTouch: true });
  test("Portuguese view labels fit beside a 44px cutout", async ({ page }) => {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { right: 44 } });
    const panics = await load(page, { ...discard(2), preferences: { language: "pt" } });
    await page.getByLabel("Mover o diálogo para fora do caminho").tap();
    await page.getByRole("button", { name: "Menu do jogo", exact: true }).tap();
    await page.getByRole("button", { name: "Abrir o registro do jogo", exact: true }).tap();
    const log = page.getByRole("region", { name: "Painel de registro do jogo" });
    await expect(log).toBeVisible();
    const tab = await probe(page, "Restaurar diálogo");
    expect(tab.area.right).toBeLessThanOrEqual(276);
    const close = log.getByRole("button", { name: "Fechar o registro do jogo" });
    const box = (await close.boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(276);
    for (const name of ["Detalhes", "Diagnóstico", "Linha do tempo"]) {
      const view = log.getByRole("button", { name, exact: true });
      expect(await view.evaluate((el) => el.scrollWidth <= el.clientWidth), name).toBe(true);
      await view.tap();
      await expect(view).toHaveAttribute("aria-pressed", "true");
    }
    await close.tap();
    await expect(log).toHaveCount(0);
    await page.getByLabel("Restaurar diálogo").tap();
    expect(panics).toEqual([]);
  });
});

// A narrow screen draws the square restore tab, and the open log takes its bottom half.
for (const { width, height, rootFont } of [{ width: 375, height: 812, rootFont: 16 }, { width: 375, height: 667, rootFont: 16 }, { width: 320, height: 700, rootFont: 20 }, { width: 320, height: 700, rootFont: 32 }, { width: 320, height: 700, rootFont: 40 }]) {
  for (const scene of [aura, fullBoard(4)]) test.describe(`coarse ${width}x${height} square restore tab over the game log, ${scene.seats} seats, ${rootFont}px font`, () => {
    test.use({ viewport: { width, height }, hasTouch: true });

    test("the tab stands on the log's view row past its buttons, and a touch on Timeline selects it", async ({ page }) => {
      const panics = await load(page, scene);
      await page.addStyleTag({ content: `html { font-size: ${rootFont}px }` });
      await page.getByLabel(PEEK).tap();
      const log = await openLog(page);
      const tab = await probe(page, RESTORE);
      const views = (await log.getByRole("group").first().boundingBox())!;
      expect(tab.drawn.top - 4, "its whole touch area is on the log's view row").toBeGreaterThanOrEqual(views.y);
      expect(tab.drawn.bottom + 4, "from top to bottom").toBeLessThanOrEqual(views.y + views.height + 0.5);
      for (const view of ["Diagnostics", "Details"]) {
        await log.getByRole("button", { name: view, exact: true }).tap();
        await expect(log.getByRole("button", { name: view, exact: true })).toHaveAttribute("aria-pressed", "true");
      }
      const row = log.getByRole("group").first();
      // Neither the view buttons nor the entry count lies under the tab's touch area.
      for (const part of [...await row.getByRole("button").all(), row.locator("span").last()]) {
        const at = (await part.boundingBox())!;
        expect(await part.evaluate((el) => el.scrollWidth <= el.clientWidth), `${await part.textContent()} fits without clipping`).toBe(true);
        expect(at.x + at.width <= tab.area.left || at.y >= tab.drawn.bottom + 4 || at.y + at.height <= tab.drawn.top - 4,
          `${await part.textContent()} is clear of the tab`).toBe(true);
      }
      expect(tab.reach.w, "the restore tab keeps 44px of width").toBeGreaterThanOrEqual(43);
      expect(tab.tall, "and of height").toBeGreaterThanOrEqual(43);
      expect(tab.stolen, "its added area covers no control").toEqual([]);
      const under = await beneath(page);
      expect(under.controls, "no control lies under it").toEqual([]);
      for (const card of under.overlapped) expect(card.point, `card ${card.id} keeps somewhere to take a touch`).not.toBeNull();
      const timeline = log.getByRole("button", { name: "Timeline", exact: true });
      await expect(timeline).toHaveAttribute("aria-pressed", "false");
      const box = (await timeline.boundingBox())!;
      // Its upper part, where the tab's added area used to reach.
      await page.touchscreen.tap(box.x + 12, box.y + 18);
      await expect(timeline, "the touch selects Timeline").toHaveAttribute("aria-pressed", "true");
      // What sits under the row is still on screen.
      const filters = log.getByRole("button", { name: /^Filters/ });
      await expect(filters, "Filters is on screen").toBeInViewport({ ratio: 0.9 });
      const at = (await filters.boundingBox())!;
      await page.touchscreen.tap(at.x + at.width / 2, at.y + 6);
      await expect(filters, "and opens").toHaveAttribute("aria-expanded", "true");
      if (rootFont === 40) {
        const search = log.locator("#game-log-search");
        await expect(search, "Search opens above the moved-aside dialog").toBeInViewport({ ratio: 1 });
        const searchBox = (await search.boundingBox())!;
        expect(searchBox.y + searchBox.height).toBeLessThanOrEqual(height - 64);
        await search.tap({ timeout: 4_000 });
        await expect(search).toBeFocused();
        await search.fill("Mountain");
        await expect(filters).toHaveText("Filters (1)");
        const pane = filters.locator("..");
        const clear = pane.getByRole("button", { name: "Clear filters", exact: true });
        await clear.scrollIntoViewIfNeeded();
        expect(await pane.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
        await clear.tap();
        await expect(search).toHaveValue("");
        await filters.tap();
        await log.getByRole("button", { name: "Close game log" }).tap({ timeout: 4_000 });
        await expect(log).toHaveCount(0);
      }
      await expect(page.getByLabel(RESTORE), "and the dialog stays moved aside").toHaveCount(1);
      await page.getByLabel(RESTORE).tap();
      await expect(page.getByLabel(RESTORE)).toHaveCount(0);
      expect(panics, "the engine accepts the scene's state").toEqual([]);
    });
  });
}

// The menu is wider than what a shifted button would leave it on a narrow screen.
for (const { width, height, rootFont, inset = 0 } of [{ width: 320, height: 700, rootFont: 20 }, { width: 320, height: 640, rootFont: 16 }, { width: 320, height: 700, rootFont: 24, inset: 44 }, { width: 320, height: 700, rootFont: 40, inset: 44 }]) {
  for (const scene of [withGesture(attack), withGesture(aura)]) {
    test.describe(`coarse ${width}x${height} Un-actions menu over a moved-aside ${scene.key} dialog, ${inset}px cutout, ${rootFont}px root`, () => {
      test.use({ viewport: { width, height }, hasTouch: true });

      test("the whole menu stays on screen, and both controls take touches", async ({ page }) => {
        await load(page, scene);
        await expect(launcherOf(page), "the engine offers the gesture").toBeVisible();
        const cdp = await page.context().newCDPSession(page);
        await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: inset, right: inset } });
        await page.addStyleTag({ content: `html { font-size: ${rootFont}px }` });
        await page.getByLabel(PEEK).tap();
        const restore = page.getByLabel(RESTORE);
        await expect(restore).toBeVisible();
        await page.waitForTimeout(700);
        const button = (await launcherOf(page).boundingBox())!;
        expect(button.x).toBeGreaterThanOrEqual(inset);
        expect(button.x + button.width).toBeLessThanOrEqual(width - inset);
        const tab = await probe(page, RESTORE);
        expect(button.x >= tab.area.right || button.x + button.width <= tab.area.left, "the button stands clear of the tab").toBe(true);
        await page.touchscreen.tap(button.x + 14, button.y + 6);
        const menu = page.getByRole("menu");
        await expect(menu).toBeVisible();
        await page.waitForTimeout(500);
        const box = (await menu.boundingBox())!;
        expect(box.x, "the menu clears the left cutout").toBeGreaterThanOrEqual(inset);
        expect(box.x + box.width, "and clears the right cutout").toBeLessThanOrEqual(width - inset);
        for (const item of await page.getByRole("menuitem").all()) {
          expect(await item.evaluate((node) => {
            const r = node.getBoundingClientRect();
            return [r.left + 3, r.right - 3].every((x) => node.contains(document.elementFromPoint(x, r.top + r.height / 2)));
          }), `${await item.textContent()} takes its own touch at both ends`).toBe(true);
        }
        await page.getByRole("button", { name: "Close Un-actions menu", exact: true }).tap();
        await expect(restore).toBeVisible();
        await restore.tap();
        await expect(restore).toHaveCount(0);
      });
    });
  }
}

test.describe("coarse 812x375 Un-actions menu beside a display cutout", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true });

  test("the menu starts inside the left safe area while a dialog is moved aside", async ({ page, context }) => {
    await load(page, gotcha);
    const cdp = await context.newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { left: 44, right: 44, bottom: 21 } });
    await page.getByLabel(PEEK).tap();
    await expect(page.getByLabel(RESTORE)).toBeVisible();
    await page.waitForTimeout(700);
    await launcherOf(page).tap();
    const menu = page.getByRole("menu");
    await expect(menu).toBeVisible();
    await page.waitForTimeout(500);
    expect((await menu.boundingBox())!.x, "the menu clears the cutout").toBeGreaterThanOrEqual(44);
  });
});
