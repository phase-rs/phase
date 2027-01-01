/// <reference lib="dom" />
import { readFileSync } from "node:fs";

import { expect, test, type Locator, type Page } from "@playwright/test";

import { expectReach44 } from "./hitTargetReach";
import { BOLT_SAVE, castBolt, openChupacabraScene, openSave, openScene, PLANAR_SAVE, savedGame } from "./phoneLayoutState";

// Phone layout at the four phone gate sizes, touch, real WASM engine and real layout. Two things are checked:
// - what a phone player must reach is on screen and is at least 44x44 to a finger (a control's hit area may reach past
//   its drawn box, so the drawn size is asserted unchanged where only the hit area grows);
// - tablets and desktops are untouched: none of the phone-only rules applies to them.

const PHONES = [
  { width: 375, height: 812 },
  { width: 390, height: 844 },
  { width: 812, height: 375 },
  { width: 568, height: 320 },
];
const SEATS = [2, 4];

// Momir supplies both decks, so the match only needs the five snow basics.
const MOMIR_BASICS = Object.fromEntries(["Plains", "Island", "Swamp", "Mountain", "Forest"].map((subtype) => {
  const name = `Snow-Covered ${subtype}`;
  return [name.toLowerCase(), {
    name,
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: [subtype] },
    keywords: [], abilities: [], triggers: [], static_abilities: [], replacements: [],
  }];
}));

/** The opening-hand card's size beside a clone of itself without the phone rule's classes, in the same panel and zoom. */
async function mulliganCardAgainstMain(page: Page): Promise<{ same: boolean; card: string[]; main: string[] }> {
  return page.locator(".mulligan-card").first().evaluate((card) => {
    const probe = card.cloneNode(false) as HTMLElement;
    probe.classList.remove("mulligan-card", "mulligan-card-bottom");
    card.parentElement!.append(probe);
    const own = getComputedStyle(card), main = getComputedStyle(probe);
    const result = { card: [own.width, own.height], main: [main.width, main.height] };
    probe.remove();
    return { same: result.card.join() === result.main.join(), ...result };
  });
}

const committedCard = (name: string): object => {
  const key = name.toLowerCase();
  const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((entry) => entry.startsWith(`{"key":"${key}",`))!;
  return (JSON.parse(line) as { card: object }).card;
};
/** A commander whose one-word name is the seat's name, and a legal deck for it. */
const LONG_COMMANDER = "Asmoranomardicadaistinaculdacar";
const COMMANDER_CARDS = Object.fromEntries([LONG_COMMANDER, "Snow-Covered Swamp", "Snow-Covered Mountain"]
  .map((name) => [name.toLowerCase(), committedCard(name)]));

/** Start a Commander match in which every opponent is named after LONG_COMMANDER. */
async function startCommanderRoll(page: Page, seats: number): Promise<void> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: COMMANDER_CARDS }));
  await page.addInitScript(({ playerCount, commander }) => {
    Math.random = () => 0.5;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, boardBackground: "none", logPanelLastChoice: "closed",
        lastFormat: "Commander", lastPlayerCount: playerCount, lastMatchType: "Bo1",
        aiSeats: Array.from({ length: playerCount - 1 }, () => ({ difficulty: "VeryEasy", deckId: "saved:Asmor" })),
      },
    }));
    localStorage.setItem("phase-deck:Asmor", JSON.stringify({
      main: [{ count: 50, name: "Snow-Covered Swamp" }, { count: 49, name: "Snow-Covered Mountain" }], sideboard: [], commander: [commander],
    }));
    localStorage.setItem("phase-active-deck", "Asmor");
  }, { playerCount: seats, commander: LONG_COMMANDER });
  await page.goto("/setup");
  await page.getByRole("main").getByRole("button", { name: /^Start Match/ }).click();
}

/** Start a real match and leave the starting-player roll on screen. Momir is a two-seat format; more seats roll in a
 *  free-for-all, where every seat plays sixty basic lands. */
async function startRoll(page: Page, seats: number): Promise<void> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: MOMIR_BASICS }));
  await page.addInitScript((playerCount) => {
    // The match seed is drawn from Math.random, as are the menu's particles: one constant pins the seed however many
    // draws come before it, and this one rolls no tie at these seat counts, so every seat's die is shown.
    Math.random = () => 0.5;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, boardBackground: "none", logPanelLastChoice: "closed",
        lastFormat: "FreeForAll", lastPlayerCount: playerCount, lastMatchType: "Bo1",
        aiSeats: Array.from({ length: playerCount - 1 }, () => ({ difficulty: "VeryEasy", deckId: "saved:Basics" })),
      },
    }));
    localStorage.setItem("phase-deck:Basics", JSON.stringify({ main: [{ count: 60, name: "Snow-Covered Mountain" }], sideboard: [] }));
    localStorage.setItem("phase-active-deck", "Basics");
  }, seats);
  await page.goto(seats === 2 ? "/setup?format=Momir" : "/setup");
  await page.getByRole("main").getByRole("button", { name: /^Start Match/ }).click();
}

type Box = { x: number; y: number; width: number; height: number };

/** Waits until no control or card has moved for half a second. The neighbour checks accept the first empty answer, so
 *  they must not read the screen while a prompt is still animating in. */
async function settled(page: Page): Promise<void> {
  await page.waitForFunction(() => {
    const now = JSON.stringify(Array.from(document.querySelectorAll("button, [data-object-id]"), (element) => {
      const { x, y, width, height } = element.getBoundingClientRect();
      return [x, y, width, height].map(Math.round);
    }));
    const state = window as unknown as { still?: { boxes: string; since: number } };
    if (state.still?.boxes !== now) state.still = { boxes: now, since: performance.now() };
    return performance.now() - state.still.since >= 500;
  }, undefined, { polling: 100, timeout: 20_000 });
}

/** The controls whose drawn face loses taps to another control's added tap area: a point of the face that lands on the
 *  other control, outside that control's own box, and would land on this one without it. A battlefield or hand card
 *  may lose a strip to one: a card that loses more than a fifth of its bounding box, or more than a third of what a
 *  finger could otherwise reach (chips already lie over some cards), is listed too. */
async function stolenTaps(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const controls = 'button, a[href], [role="button"], [role="tab"], [role="switch"], [data-player-hud]';
    const name = (el: Element) => (el.getAttribute("aria-label") || el.textContent || el.tagName).trim().slice(0, 40);
    const stolen = new Set<string>();
    for (const control of Array.from(document.querySelectorAll(`${controls}, [data-object-id]`))) {
      const face = control.getBoundingClientRect();
      const card = !control.matches(controls);
      let points = 0, taken = 0, all = 0;
      for (let y = face.top + 1; y <= face.bottom - 1; y += 2) {
        for (let x = face.left + 1; x <= face.right - 1; x += 2) {
          const landing = document.elementFromPoint(x, y);
          all += 1;
          if (card && landing && control.contains(landing)) points += 1;
          // Lift every added area lying over this point, topmost first: one can hide another.
          let under = landing, thief: HTMLElement | undefined;
          const lifted: Array<[HTMLElement, string]> = [];
          for (;;) {
            const other = under?.closest<HTMLElement>(controls);
            if (!other || other === control || other.contains(control) || control.contains(other)) break;
            const own = other.getBoundingClientRect();
            if (x >= own.left - 1 && x <= own.right + 1 && y >= own.top - 1 && y <= own.bottom + 1) break;
            thief ??= other;
            lifted.push([other, other.style.pointerEvents]);
            other.style.pointerEvents = "none";
            const next = document.elementFromPoint(x, y);
            if (next === under) break;
            under = next;
          }
          for (const [element, before] of lifted) element.style.pointerEvents = before;
          if (!thief || !under || !control.contains(under)) continue;
          // Of a card only what a finger could otherwise reach counts: what is on it now, and what an added area took.
          if (card) { points += 1; taken += 1; }
          else stolen.add(`${name(thief)} takes taps from ${name(control)}`);
        }
      }
      if (taken > all / 5 || taken > points / 3) stolen.add(`added tap areas take too much of ${name(control)}`);
    }
    return [...stolen];
  });
}

/** The locator's box, which must exist and lie wholly inside the viewport. */
async function expectOnScreen(page: Page, target: Locator, what: string): Promise<Box> {
  await expect(target, `${what} is shown`).toBeVisible();
  const box = await target.boundingBox();
  const view = page.viewportSize()!;
  expect(box, `${what} has a box`).not.toBeNull();
  const { x, y, width, height } = box!;
  expect({ what, left: x >= 0, top: y >= 0, right: x + width <= view.width, bottom: y + height <= view.height })
    .toEqual({ what, left: true, top: true, right: true, bottom: true });
  return box!;
}

/** The settled roll with commander names: how the long names end, whether every part is on screen, and its rows. */
async function longNameRoll(page: Page) {
  const snapshot = await (await page.waitForFunction((commander) => {
    const row = document.querySelector("[data-testid=dice-row]");
    const leaf = (pattern: RegExp) =>
      Array.from(document.querySelectorAll("body *")).find((element) => element.children.length === 0 && pattern.test(element.textContent ?? ""));
    const [heading, caption, hint] = [/^(Rolling for first player|Tie — reroll!)$/i, /won the roll/i, /^Tap to continue$/i].map(leaf);
    if (!row || !heading || !caption || !hint) return null;
    // Whole pixels, so a part that sits on the screen's edge counts as inside it.
    const inside = (element: Element) => {
      const { left, right, top, bottom } = element.getBoundingClientRect();
      return Math.round(left) >= 0 && Math.round(right) <= window.innerWidth && Math.round(top) >= 0 && Math.round(bottom) <= window.innerHeight;
    };
    const dice = Array.from(row.children);
    // The dice and the caption are still moving for a moment: take the reading once two polls agree.
    const placed = [heading, caption, ...dice].map((element) => Object.values(element.getBoundingClientRect().toJSON() as Record<string, number>).map(Math.round)).join();
    const seen = window as Window & { rollPlaced?: string };
    if (seen.rollPlaced !== placed) {
      seen.rollPlaced = placed;
      return null;
    }
    const names = dice.map((die) => die.querySelector("span")!);
    return {
      long: names.filter((name) => name.textContent === commander).map((name) => getComputedStyle(name).textOverflow),
      inside: [heading, hint, caption, ...dice, ...names].map(inside),
      // Dice of one row share their middle to within the winner's scale-up.
      rows: new Set(dice.map((die) => {
        const { top, bottom } = die.getBoundingClientRect();
        return Math.round((top + bottom) / 2 / 40);
      })).size,
      caption: caption.textContent ?? "",
    };
  }, LONG_COMMANDER, { timeout: 60_000, polling: 250 })).jsonValue();
  if (!snapshot) throw new Error("the roll never showed its parts at once");
  return snapshot;
}

for (const { width, height } of PHONES) {
  test.describe(`phone ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });

    for (const seats of SEATS) {
      test(`${seats} seats: board controls are 44px to a finger`, async ({ page }) => {
        await openScene(page, "board", seats);
        const menu = page.getByRole("button", { name: "Game menu", exact: true });
        const phase = page.getByRole("button", { name: /^Current phase:/ });
        const hand = page.getByRole("button", { name: /^View full hand/ });
        // The drawn menu button stays 28px: only the area around it is added.
        const drawn = (await menu.boundingBox())!;
        expect({ width: drawn.width, height: drawn.height }).toEqual({ width: 28, height: 28 });
        await expectReach44(menu);
        // A tap in the screen's corner dismisses things: the added area leaves it alone. A real tap, because
        // the browser snaps one to a control nearby. The area has to reach up, so only the nearest points hold.
        for (const [x, y] of [[0, 0], [1, 1], [3, 3]]) {
          await page.touchscreen.tap(x, y);
          await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
          await expect(page.locator(".game-menu-scroll"), `a tap at ${x},${y} leaves the menu closed`).toHaveCount(0);
        }
        // The phase chip keeps main's size: an added area would cover more of the card it lies over.
        expect(await phase.evaluate((chip) => getComputedStyle(chip, "::before").content)).toBe("none");
        await expectReach44(hand);
        if (seats > 2) {
          await expectReach44(page.getByRole("button", { name: /active opponent/ }));
          await expectReach44(page.locator("button:has([data-opponent-tab-name])"));
        }
        // The pass controls grow to 44px high on a phone (36px in portrait and 28px in landscape before).
        for (const name of [/^Go to Combat/, /^End turn/]) {
          const button = page.getByRole("button", { name }).first();
          await expect(button).toBeVisible();
          expect((await button.boundingBox())!.height, `${name} is 44px high`).toBeGreaterThanOrEqual(44);
        }
        // A badge inside an opponent's tab keeps its own taps: the tab's added area lies under it.
        const monarch = page.getByRole("img", { name: "Monarch" }).first();
        await expect(monarch).toBeVisible();
        const centre = await monarch.evaluate((el) => {
          const box = el.getBoundingClientRect();
          return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
        });
        expect(await page.evaluate(({ x, y }) => {
          const hit = document.elementFromPoint(x, y);
          return !!hit && hit.closest("[role=img]")?.getAttribute("aria-label") === "Monarch";
        }, centre)).toBe(true);
      });
    }

    test("a revealed library is 44px to a finger, and a tap beside its face opens the viewer", async ({ page }) => {
      await openScene(page, "library", 2);
      const library = page.locator("button[data-library-top-cast]");
      await expect(library).toHaveCount(1);
      // The engine shows the revealed top card, so the pile is enabled.
      await expect(library).toBeEnabled();
      await expectReach44(library);
      // A finger 2px past the drawn face lands in the area only the phone rule adds.
      const face = (await library.boundingBox())!;
      expect(face.width).toBeLessThan(44);
      await page.touchscreen.tap(face.x + face.width + 2, face.y + face.height / 2);
      await expect(page.getByRole("dialog", { name: /^Library/ })).toBeVisible();
    });

    for (const seats of SEATS) test(`the ${seats}-seat starting-player roll fits the screen, with its heading, dice, winner and hint`, async ({ page }) => {
      await startRoll(page, seats);
      // One snapshot of every part of the roll, taken together: the overlay goes away on its own after a while.
      const snapshot = await (await page.waitForFunction(() => {
        const leaf = (pattern: RegExp) => Array.from(document.querySelectorAll("body *"))
          .find((element) => element.children.length === 0 && pattern.test(element.textContent ?? ""));
        const box = (element: Element) => {
          const { left, top, right, bottom } = element.getBoundingClientRect();
          return { left, top, right, bottom };
        };
        const heading = leaf(/^(Rolling for first player|Tie — reroll!)$/i), hint = leaf(/^Tap to continue$/i), caption = leaf(/won the roll/i);
        const row = document.querySelector("[data-testid=dice-row]");
        if (!heading || !hint || !caption || !row) return null;
        return {
          width: window.innerWidth, height: window.innerHeight,
          parts: [
            { what: "heading", ...box(heading) }, { what: "continue hint", ...box(hint) }, { what: "winner caption", ...box(caption) },
            ...Array.from(row.children).map((die, index) => ({ what: `die ${index + 1}`, ...box(die) })),
          ],
          faces: Array.from(row.children).map((die) => {
            const face = Array.from(die.querySelectorAll<HTMLElement>("*")).find((element) => element.style.width !== "")!;
            const { left, top, width, height } = face.getBoundingClientRect();
            return { x: left + width / 2, y: top + height / 2, size: face.offsetWidth };
          }),
        };
      }, undefined, { timeout: 60_000 })).jsonValue();
      if (!snapshot) throw new Error("the roll never showed all its parts at once");
      // The heading, the hint, the winner caption and one die for each seat.
      expect(snapshot.parts).toHaveLength(3 + seats);
      // A die pulses past 1.14x (about 1.155x at the peak) as it lands: neighbours in a row stay apart even so.
      for (const [index, face] of snapshot.faces.entries()) {
        const next = snapshot.faces[index + 1];
        if (next && Math.abs(next.y - face.y) < face.size / 2) expect(next.x - face.x).toBeGreaterThanOrEqual(face.size * 1.155);
      }
      for (const part of snapshot.parts) {
        expect({ what: part.what, left: part.left >= 0, top: part.top >= 0, right: part.right <= snapshot.width, bottom: part.bottom <= snapshot.height })
          .toEqual({ what: part.what, left: true, top: true, right: true, bottom: true });
      }
      // Player names run to 20 characters. Give every die the widest one: all stay on screen, and on a short screen
      // they stay on one row.
      const dice = await page.getByTestId("dice-row").evaluate((row) => {
        const items = Array.from(row.children);
        for (const die of items) die.querySelector("span")!.textContent = "W".repeat(20);
        return items.map((die) => {
          const { left, right, top, bottom } = die.getBoundingClientRect();
          const name = die.querySelector("span")!;
          return {
            inside: left >= 0 && right <= window.innerWidth && top >= 0 && bottom <= window.innerHeight,
            middle: (top + bottom) / 2,
            overflow: getComputedStyle(name).textOverflow,
            cut: name.scrollWidth > name.clientWidth,
          };
        });
      });
      expect(dice.every((die) => die.inside)).toBe(true);
      // Whatever the platform's font makes of the name, a phone ends it in an ellipsis rather than leave the screen.
      for (const die of dice) expect(die.overflow).toBe("ellipsis");
      if (height < 500) for (const die of dice) {
        expect(Math.abs(die.middle - dice[0].middle)).toBeLessThan(2);
        // Four shares are narrower than the name, so it ends in the ellipsis.
        if (seats === 4) expect(die.cut).toBe(true);
      }
    });

    for (const seats of SEATS) test(`${seats} seats: the opening-hand prompt keeps its buttons on screen at 44px`, async ({ page }) => {
      await openScene(page, "mulligan", seats);
      // The play or draw line (turn position with more players) is part of the height to fit.
      await expect(page.locator(".mulligan-turn-position")).toBeVisible();
      const keep = page.getByRole("button", { name: "Keep Hand", exact: true });
      // With more than two players the first mulligan is free, and the button says so.
      const mulligan = page.getByRole("button", { name: seats > 2 ? "Free Mulligan" : /^Mulligan to / });
      await expectOnScreen(page, keep, "Keep Hand");
      await expectOnScreen(page, mulligan, "Mulligan");
      expect((await keep.boundingBox())!.height).toBeGreaterThanOrEqual(44);
      expect((await mulligan.boundingBox())!.height).toBeGreaterThanOrEqual(44);
      // Of these sizes only the 320px-tall one is too short for main's cards and 44px buttons; on the others they keep
      // (to a pixel) the size main gave them.
      const cards = await mulliganCardAgainstMain(page);
      const [mainHeight, cardHeight] = [parseFloat(cards.main[1]), parseFloat(cards.card[1])];
      if (height === 320) expect(cardHeight).toBeLessThan(mainHeight);
      else expect(Math.abs(cardHeight - mainHeight)).toBeLessThanOrEqual(1);
      if (width === 390 && height === 844) {
        const row = page.locator("[data-draw-review-hand]");
        const strip = row.locator("xpath=..");
        const rightHint = page.locator('[data-card-row-edge="right"]');
        const leftHint = page.locator('[data-card-row-edge="left"]');
        // Seven cards overflow to the right: only the right edge shows the hint.
        await expect(row.locator("[data-draw-hand-card]")).toHaveCount(7);
        await expect(rightHint).toBeVisible();
        await expect(leftHint).toHaveCount(0);
        expect(await rightHint.getAttribute("aria-hidden")).toBe("true");
        expect(await rightHint.evaluate((el) => getComputedStyle(el).pointerEvents)).toBe("none");
        // A tap at the hint's place reaches the card under it.
        const hintBox = (await rightHint.boundingBox())!;
        expect(await page.evaluate(({ x, y }) => {
          const hit = document.elementFromPoint(x, y);
          return !!hit?.closest("[data-draw-hand-card]");
        }, { x: hintBox.x + hintBox.width / 2, y: hintBox.y + hintBox.height / 2 })).toBe(true);
        // The sign doesn't take the swipe that scrolls the row.
        const cdp = await page.context().newCDPSession(page);
        const start = { x: Math.round(hintBox.x + hintBox.width / 2), y: Math.round(hintBox.y + hintBox.height / 2) };
        await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [start] });
        for (let step = 1; step <= 10; step++) {
          await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: start.x - step * 10, y: start.y }] });
        }
        await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
        await cdp.detach();
        await expect.poll(() => strip.evaluate((el) => el.scrollLeft)).toBeGreaterThan(20);
        await expect(leftHint).toBeVisible();
        // Four pixels before the end only the row's padding is left: the seventh card is whole and the right sign gone.
        await strip.evaluate((el) => { el.scrollLeft = el.scrollWidth - el.clientWidth - 4; });
        await expect(rightHint).toHaveCount(0);
        // At the end of the row the hint is on the left, and the seventh card is inside the strip's own clip.
        await row.evaluate((el) => {
          const scroller = el.parentElement!;
          scroller.scrollLeft = scroller.scrollWidth;
        });
        await expect(leftHint).toBeVisible();
        await expect(rightHint).toHaveCount(0);
        await expect.poll(async () => {
          const [card, bounds] = [await row.locator("[data-draw-hand-card]").last().boundingBox(), await strip.boundingBox()];
          return !!card && !!bounds &&
            card.x >= bounds.x - 1 && card.x + card.width <= bounds.x + bounds.width + 1 &&
            card.y >= bounds.y - 1 && card.y + card.height <= bounds.y + bounds.height + 1;
        }, { message: "the seventh card is inside the strip's clip" }).toBe(true);
      }
    });

    for (const seats of SEATS) test(`${seats} seats: the bottom-cards prompt keeps its confirm button on screen, and a card can be bottomed`, async ({ page }) => {
      await openScene(page, "bottom", seats);
      await expect(page.locator(".mulligan-turn-position")).toBeVisible();
      const confirm = page.getByRole("button", { name: "Confirm Selection", exact: true });
      await expectOnScreen(page, confirm, "Confirm Selection");
      if (width === 390 && height === 844) await expect(page.locator('[data-card-row-edge="right"]')).toBeVisible();
      // At 812x375 main's cards already leave room, and keep their size.
      if (width === 812) expect((await mulliganCardAgainstMain(page)).same).toBe(true);
      // By touch: the card tapped is the one picked (the small cards overlap), then confirm.
      const picked = page.locator("button:has(.mulligan-card-bottom)").nth(2);
      await picked.tap();
      await expect(picked).toHaveClass(/ring-cyan-300/);
      await expect(page.locator("button.ring-cyan-300:has(.mulligan-card-bottom)")).toHaveCount(1);
      await expect(confirm).toBeEnabled();
      const { players: [before] } = await savedGame(page);
      await confirm.tap();
      await expect(confirm).toBeHidden();
      // The engine put that card, the third of the hand, on the bottom of the library.
      const bottomed = before.hand[2];
      await expect.poll(async () => {
        const { players: [after] } = await savedGame(page);
        return { hand: after.hand, library: after.library };
      }).toEqual({ hand: before.hand.filter((id) => id !== bottomed), library: [...before.library, bottomed] });
    });

    for (const seats of SEATS) test(`long commander names stay on screen in the ${seats}-seat starting-player roll`, async ({ page }) => {
      await startCommanderRoll(page, seats);
      const snapshot = await longNameRoll(page);
      expect(snapshot.long).toEqual(Array(seats - 1).fill("ellipsis"));
      expect(snapshot.inside.every(Boolean)).toBe(true);
      // Two names to a row, where the row wraps.
      expect(snapshot.rows).toBeLessThanOrEqual(2);
      // With this seed an opponent wins the two-seat roll, so the caption carries the long name too.
      if (seats === 2) expect(snapshot.caption).toContain(LONG_COMMANDER);
    });

    // Split view starts at three seats.
    for (const seats of [3, 4]) test(`on a ${seats}-seat split board the menu takes no taps from the first seat's header`, async ({ page }) => {
      await openScene(page, "target", seats, "split");
      const menu = page.getByRole("button", { name: "Game menu", exact: true });
      // The first seat's header is a target of the spell being cast. Around the menu's face, where its larger tap
      // area lies on other boards, the header keeps its taps: above the face and beside it.
      const seat = page.locator("button[data-hud-target]").first();
      for (const point of [{ x: 24, y: 8 }, { x: 48, y: 30 }]) {
        expect(await seat.evaluate((element, { x, y }) => element.contains(document.elementFromPoint(x, y)), point)).toBe(true);
      }
      // The menu's own face still opens it.
      await menu.tap();
      await expect(page.locator(".game-menu-scroll")).toHaveCount(1);
    });

    test("on a four-seat split board a tap beside the menu targets the first opponent", async ({ page }) => {
      await openSave(page, BOLT_SAVE, "split");
      const seat = page.getByTestId("opponent-seat-header-1").locator("button[data-hud-target]");
      // Above the menu's face, inside the area it takes on other boards.
      expect(await seat.evaluate((element) => element.contains(document.elementFromPoint(24, 8)))).toBe(true);
      await page.touchscreen.tap(24, 8);
      // Lightning Bolt is on the stack and names that player.
      await expect.poll(async () => (await savedGame(page)).stack.map((entry) =>
        entry.kind.type === "Spell" ? entry.kind.data.ability?.targets : undefined))
        .toEqual([[{ Player: 1 }]]);
      await expect(page.locator(".game-menu-scroll")).toHaveCount(0);
      await page.getByRole("button", { name: "Game menu", exact: true }).tap();
      await expect(page.locator(".game-menu-scroll")).toHaveCount(1);
    });

    test("keeping one plane of two: Confirm planeswalks to the plane left on top", async ({ page }) => {
      await openSave(page, PLANAR_SAVE);
      const dialog = page.getByRole("dialog", { name: /^Scry/ });
      const confirm = dialog.getByRole("button", { name: /^Confirm/ });
      await expectOnScreen(page, confirm, "Confirm");
      // Only one stays on top, so there is nothing to reorder: every move arrow is off.
      const arrows = dialog.getByRole("button", { name: /^Move .* (earlier|later)$/ });
      await expect(arrows.and(page.locator("button:not([disabled])"))).toHaveCount(0);
      // On a screen under 375px tall the confirm is in the header, above the cards; on a taller one it is below them.
      const cards = (await dialog.locator('[role="group"][aria-label]').first().boundingBox())!;
      const button = (await confirm.boundingBox())!;
      if (height < 375) expect(button.y + button.height).toBeLessThanOrEqual(cards.y);
      else expect(button.y).toBeGreaterThanOrEqual(cards.y + cards.height);
      // With both kept, Confirm does nothing; with one sent to the bottom the game planeswalks to the other.
      await confirm.tap();
      await expect(dialog).toBeVisible();
      const top = dialog.getByRole("button", { name: "Top", exact: true });
      await top.nth(1).tap();
      await expect(top).toHaveCount(1);
      await expect(dialog.getByRole("button", { name: "Bottom", exact: true })).toHaveCount(1);
      // The dialog names both cards "Hidden Card", so the one marked Top is told by its place among the prompt's cards.
      const groups = dialog.getByRole("group");
      const place = await groups.evaluateAll((cards) => cards.findIndex((card) =>
        Array.from(card.querySelectorAll("button")).some((button) => button.textContent === "Top")));
      const { objects, waiting_for: prompt } = await savedGame(page);
      if (prompt.type !== "ArrangePlanarDeckTopChoice") throw new Error(`waiting on ${prompt.type}`);
      const kept = objects[prompt.data.cards[place]].name;
      expect(kept).toBe("Akoum");
      await confirm.tap();
      await expect(dialog).toBeHidden();
      await expect.poll(async () => {
        const game = await savedGame(page);
        return (game.command_zone ?? []).map((id) => game.objects[id])
          .filter((card) => card.card_types.core_types.includes("Plane") && !card.face_down).map((card) => card.name);
      }).toEqual([kept]);
    });

    test("the game-over screen keeps its title and all three buttons on screen", async ({ page }) => {
      await openScene(page, "gameover", 2);
      await expectOnScreen(page, page.getByRole("heading", { name: "VICTORY" }), "title");
      for (const name of ["Return to Menu", "Rematch", "View Board"]) {
        await expectOnScreen(page, page.getByRole("button", { name, exact: true }), name);
      }
    });

    test("the mode picker shows its footer and at least two modes without scrolling", async ({ page }) => {
      await openScene(page, "mode", 2);
      const dialog = page.getByRole("dialog", { name: /^Choose 2/ });
      await expect(dialog).toBeVisible();
      const confirm = dialog.getByRole("button", { name: /^Confirm/ });
      await expectOnScreen(page, confirm, "Confirm");
      await expectOnScreen(page, dialog.getByRole("button", { name: "Cancel", exact: true }), "Cancel");
      // Mode rows count only inside the dialog's scroll body: a row scrolled out of
      // that body is not reachable, whatever box it still has.
      const body = dialog.locator("div.overflow-y-auto.min-h-11");
      await expect(body).toHaveCount(1);
      const bodyBox = (await body.boundingBox())!;
      const rows = await dialog.getByRole("button", { name: /target|permanent|creatures|card/i }).all();
      let whole = 0;
      for (const row of rows) {
        const box = await row.boundingBox();
        if (!box) continue;
        const inside = box.x >= bodyBox.x && box.x + box.width <= bodyBox.x + bodyBox.width
          && box.y >= bodyBox.y && box.y + box.height <= bodyBox.y + bodyBox.height;
        if (inside) whole += 1;
      }
      expect(whole).toBeGreaterThanOrEqual(2);
      if (height > 500) return;
      // On a short screen the footer is one row. Below 40rem its buttons share the whole width; from 40rem it was a row
      // already, so its buttons keep their own width at the right edge.
      const footer = await dialog.locator(".dialog-footer > .dialog-actions").evaluate((group) => {
        const row = group.getBoundingClientRect();
        const boxes = Array.from(group.children).map((button) => button.getBoundingClientRect());
        return { oneRow: boxes.every((box) => Math.abs(box.top - boxes[0].top) < 1), leftGap: boxes[0].left - row.left };
      });
      expect(footer.oneRow).toBe(true);
      if (width < 640) expect(footer.leftGap).toBeLessThan(1);
      else expect(footer.leftGap).toBeGreaterThan(100);
    });

    for (const [scene, title] of [["scry", /^Scry/], ["surveil", /^Surveil/]] as const) test(`the ${scene} reorder arrows are fully reachable`, async ({ page }) => {
      await openScene(page, scene, 2);
      const dialog = page.getByRole("dialog", { name: title });
      const arrows = dialog.getByRole("button", { name: /^Move .* (earlier|later)$/ });
      await expect(arrows).toHaveCount(6);
      // At an endpoint the arrow is disabled, so its box is not a reachable control.
      const enabled = arrows.and(page.locator("button:not([disabled])"));
      await expect(enabled).toHaveCount(4);
      await expectReach44(enabled);
      await expectOnScreen(page, dialog.getByRole("button", { name: /^Confirm/ }), "Confirm");
      // The reachable arrow really reorders the prompt.
      const rows = dialog.locator('[role="group"][aria-label]');
      const before = await rows.evaluateAll((groups) => groups.map((group) => group.getAttribute("aria-label")));
      // The first enabled arrow moves the first card one place later.
      await enabled.first().click();
      await expect.poll(() => rows.evaluateAll((groups) => groups.map((group) => group.getAttribute("aria-label")))).toEqual([before[1], before[0], before[2]]);
    });

    for (const seats of SEATS) test(`${seats} seats: the declare-attackers buttons are 44px high and on screen`, async ({ page }) => {
      await openScene(page, "attackers", seats);
      const tall = async (name: string | RegExp) => {
        const button = page.getByRole("button", { name }).first();
        expect((await expectOnScreen(page, button, String(name))).height, `${name} is 44px high`).toBeGreaterThanOrEqual(44);
        return button;
      };
      await tall("Attack with None");
      await (await tall("Attack with All")).tap();
      // With attackers picked the panel shows its other two buttons.
      await tall("Clear Attackers");
      await tall(/^Confirm Attackers/);
    });

    test("the prompt for a blocker's attacker stays on screen in every language", async ({ page }) => {
      await openScene(page, "blockers", 2);
      await page.locator('[data-testid="player-area-0"] [data-permanent-card]').filter({ hasText: "Grizzly Bears" }).first().tap();
      const prompt = page.getByText("Select the attacker this blocker should defend against");
      await expectOnScreen(page, prompt, "the English prompt");
      // It is a note, not a control: a tap on it reaches the board under it.
      await expect(prompt).toHaveCSS("pointer-events", "none");
      const handle = (await prompt.elementHandle())!;
      for (const language of ["de", "es", "fr", "it", "ja", "pl", "pt", "zh"]) {
        const { actionButton } = JSON.parse(readFileSync(new URL(`../src/i18n/locales/${language}/game.json`, import.meta.url), "utf8")) as { actionButton: { selectAttackerForBlocker: string } };
        const box = await handle.evaluate((element, text) => {
          element.textContent = text;
          if (!element.isConnected) throw new Error("the prompt left the page");
          const { left, top, right } = element.getBoundingClientRect();
          return { left, top, right, width: window.innerWidth };
        }, actionButton.selectAttackerForBlocker);
        expect(box.left, `${language}: left edge`).toBeGreaterThanOrEqual(0);
        expect(box.top, `${language}: top edge`).toBeGreaterThanOrEqual(0);
        expect(box.right, `${language}: right edge`).toBeLessThanOrEqual(box.width);
      }
    });

    test("the menu page's header icons and social links are 44px to a finger", async ({ page }) => {
      await page.emulateMedia({ reducedMotion: "reduce" });
      await page.route("**/card-data.json", (route) => route.fulfill({ json: {} }));
      await page.goto("/");
      await expectReach44(page.getByRole("button", { name: "Settings", exact: true }));
      await expectReach44(page.getByRole("button", { name: /^Language/ }));
      const links = page.getByRole("link", { name: /^(GitHub|Discord|Ko-fi|Sponsor)$/ });
      await expect(links).toHaveCount(4);
      await expectReach44(links);
    });

    test("the target prompt's Cancel and the dialog's move-out-of-the-way tab are 44px to a finger", async ({ page }) => {
      await openScene(page, "target", 2);
      await expectReach44(page.getByRole("button", { name: "Cancel", exact: true }));
      await openScene(page, "mode", 2);
      const moveAway = page.getByRole("button", { name: "Move dialog out of the way", exact: true });
      // Under 640px wide the tabs are small squares; wider ones are side tabs, unchanged here.
      if (width < 640) await expectReach44(moveAway);
      // The tab is drawn clear of the dialog's title.
      await expect.poll(async () => {
        const tab = (await moveAway.boundingBox())!;
        const title = (await page.getByRole("dialog", { name: /^Choose 2/ }).getByRole("heading").boundingBox())!;
        return tab.x < title.x + title.width && title.x < tab.x + tab.width && tab.y < title.y + title.height && title.y < tab.y + tab.height;
      }).toBe(false);
      // And the tab that brings the dialog back.
      await moveAway.click();
      if (width < 640) await expectReach44(page.getByRole("button", { name: "Restore dialog", exact: true }));
    });

    if (height > width) {
      test("the auto-pass summary keeps its taps under the hand chip", async ({ page }) => {
        await openScene(page, "yields", 4);
        await expect(page.getByRole("button", { name: /^Auto-passing/ })).toBeVisible();
        await settled(page);
        expect(await stolenTaps(page)).toEqual([]);
      });
    }

    for (const scene of ["board", "stack", "target", "attackers", "scry", "mode", "cost", "bottom"] as const) {
      test(`added tap areas leave controls all their taps and cards a usable share on the ${scene} screen`, async ({ page }) => {
        // Four seats: the opponent tabs are there too.
        await openScene(page, scene, 4);
        await settled(page);
        expect(await stolenTaps(page)).toEqual([]);
      });
    }

    if (height > width) test("on the target screen a tap on the phase button just above the choices opens its sheet and picks no target", async ({ page }) => {
      await openScene(page, "target", 4);
      await settled(page);
      const chip = page.getByRole("button", { name: /^Current phase:/ }).filter({ visible: true }).first();
      const box = (await chip.boundingBox())!;
      // The lowest point of the chip's face that no choice's face lies over: where a choice's tap area
      // would grow over it.
      const y = await page.evaluate(({ x, top, bottom }) => Math.min(bottom, ...Array.from(
        document.querySelectorAll("[data-board-choice-actions] > button"), (choice) => choice.getBoundingClientRect(),
      ).filter((face) => face.left <= x && face.right >= x && face.top > top && face.top < bottom).map((face) => face.top)) - 1,
      { x: box.x + box.width / 2, top: box.y, bottom: box.y + box.height });
      await page.touchscreen.tap(box.x + box.width / 2, y);
      await expect(chip).toHaveAttribute("aria-expanded", "true");
      // Still choosing: no target was picked.
      await expect(page.locator("[data-board-choice-actions] > button").first()).toBeVisible();
    });

    test("a dialog's Close button is not covered by its move-out-of-the-way tab", async ({ page }) => {
      await openScene(page, "cost", 2);
      const dialog = page.getByRole("dialog");
      await expectReach44(dialog.getByRole("button", { name: "Close", exact: true }));
      if (width < 640) await expectReach44(page.getByRole("button", { name: "Move dialog out of the way", exact: true }));
    });
  });
}

const phaseChip = (page: Page) => page.locator("[data-testid='action-rail-status-row'] button[aria-label^='Current phase:']");
const phaseSheet = (page: Page) => page.getByRole("dialog", { name: "Turn phases" });

/** The first of nine sampled points, middle first, that lands on the control; one clipped to nothing has none. */
const hitPoint = (control: Locator) => control.evaluate((el): [number, number] | null => {
  const { left, top, width, height } = el.getBoundingClientRect();
  return [0.5, 0.1, 0.9].flatMap((x) => [0.5, 0.2, 0.8].map((y): [number, number] => [left + width * x, top + height * y]))
    .find((point) => el.contains(document.elementFromPoint(...point))) ?? null;
});
const hitsSomewhere = async (control: Locator) => (await hitPoint(control)) !== null;

test.describe("phone 568x320: a choice over the phase button", () => {
  test.use({ viewport: { width: 568, height: 320 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });

  test("a tap where the phase button was during a target choice opens no phase stops", async ({ page }) => {
    await castBolt(page);
    const choices = page.locator("[data-board-choice-actions] > button");
    await expect(choices).toHaveCount(5);
    await settled(page);
    // A point that is the button's own when nothing clips it, outside every choice: there main opens the phase sheet.
    const chip = phaseChip(page);
    await chip.evaluate((el: HTMLElement) => el.style.setProperty("clip-path", "none", "important"));
    const point = await hitPoint(chip);
    await chip.evaluate((el: HTMLElement) => el.style.removeProperty("clip-path"));
    expect(point).not.toBeNull();
    // Every action sent to the engine from here on, whether or not the engine accepts it.
    await page.evaluate(() => {
      const sent: string[] = [];
      Object.assign(window, { sent });
      const send = Worker.prototype.postMessage as (this: Worker, ...args: unknown[]) => void;
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        const message = args[0] as { action?: { type: string }; request?: { command?: { action?: { type: string } } } } | null;
        const action = message?.request?.command?.action ?? message?.action;
        if (action) sent.push(action.type);
        send.apply(this, args);
      } as typeof Worker.prototype.postMessage;
    });
    const sent = () => page.evaluate(() => (window as unknown as { sent: string[] }).sent);

    await page.touchscreen.tap(...point!);
    // Start the stillness wait over: the one before the tap would let this one return at once.
    await page.evaluate(() => { delete (window as unknown as { still?: unknown }).still; });
    await settled(page);

    await expect(phaseSheet(page)).toBeHidden();
    await expect(choices).toHaveCount(5);
    expect(await sent()).toEqual([]);
    // The watch does see a send: Cancel's.
    await page.locator("[data-board-choice-actions]").getByRole("button", { name: "Cancel", exact: true }).tap();
    await expect.poll(sent).toEqual(["CancelCast"]);
  });

  test("the phase button gives way to Cancel where they overlap, and works again after", async ({ page }) => {
    await castBolt(page);
    const choices = page.locator("[data-board-choice-actions] > button");
    await expect(choices).toHaveCount(5);
    await settled(page);
    const chip = phaseChip(page);
    const cancel = page.locator("[data-board-choice-actions]").getByRole("button", { name: "Cancel", exact: true });
    const [over, under] = [(await cancel.boundingBox())!, (await chip.boundingBox())!];
    const [left, right] = [Math.max(over.x, under.x), Math.min(over.x + over.width, under.x + under.width)];
    const [top, bottom] = [Math.max(over.y, under.y), Math.min(over.y + over.height, under.y + under.height)];
    expect(right - left).toBeGreaterThan(0);
    expect(bottom - top).toBeGreaterThan(0);
    const overlap: [number, number] = [(left + right) / 2, (top + bottom) / 2];
    const cancelTakesTheOverlap = () => cancel.evaluate((el, [x, y]) => el.contains(document.elementFromPoint(x, y)), overlap);
    // Choices up, no focus: the button is hit nowhere and clipped away, and Cancel takes the overlap.
    const expectHidden = async () => {
      await expect(choices).toHaveCount(5);
      await expect(chip).toHaveCSS("clip-path", "inset(50%)");
      expect(await hitsSomewhere(chip)).toBe(false);
      expect(await cancelTakesTheOverlap()).toBe(true);
    };
    await expectHidden();
    // Focus that did not come from the keyboard does not draw the button.
    await chip.evaluate((el: HTMLElement) => el.focus());
    await expect(chip).toBeFocused();
    expect(await chip.evaluate((el) => el.matches(":focus-visible"))).toBe(false);
    await expectHidden();
    await chip.blur();

    // Keyboard focus draws the button again. Cancel lies over part of it there, as on main.
    for (let press = 0; press < 60 && !(await chip.evaluate((el) => el === document.activeElement)); press++) {
      await page.keyboard.press("Tab");
    }
    await expect(chip).toBeFocused();
    await expect(chip).toHaveCSS("clip-path", "none");
    await expect.poll(() => hitsSomewhere(chip)).toBe(true);
    expect(await cancelTakesTheOverlap()).toBe(true);
    await chip.blur();
    await expectHidden();
    // A choice holding focus does not draw it either.
    await cancel.focus();
    await expect(cancel).toBeFocused();
    await expectHidden();
    // Choices that are all disabled are still up.
    await choices.evaluateAll((buttons) => buttons.forEach((button) => button.setAttribute("disabled", "")));
    await expectHidden();
    await choices.evaluateAll((buttons) => buttons.forEach((button) => button.removeAttribute("disabled")));

    await page.touchscreen.tap(...overlap);
    // Object 900 is the Lightning Bolt being cast: cancelling leaves it in hand, with nothing on the stack.
    await expect.poll(async () => {
      const game = await savedGame(page);
      return [game.waiting_for.type, game.stack.length, game.has_pending_cast, game.players[0].hand.includes(900)];
    }).toEqual(["Priority", 0, false, true]);
    await expect(choices).toHaveCount(0);
    await expect.poll(() => hitsSomewhere(chip)).toBe(true);
    await chip.tap();
    await expect(phaseSheet(page)).toBeVisible();
  });
});

test.describe("phone 812x375: board choices", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });

  test("Tab reaches the hidden phase button during a choice and shows it, and Enter opens phase stops", async ({ page }) => {
    await openSave(page, BOLT_SAVE);
    const choices = page.locator("[data-board-choice-actions] > button");
    await expect(choices).toHaveCount(5);
    const chip = phaseChip(page);
    expect(await hitsSomewhere(chip)).toBe(false);

    for (let press = 0; press < 60 && !(await chip.evaluate((el) => el === document.activeElement)); press++) {
      await page.keyboard.press("Tab");
    }
    await expect(chip).toBeFocused();
    await expect.poll(() => hitsSomewhere(chip)).toBe(true);
    await expect(chip).toHaveCSS("clip-path", "none");

    await page.keyboard.press("Enter");
    await expect(phaseSheet(page)).toBeVisible();
    await expect(choices).toHaveCount(5);
  });

  test("the phase button opens phase stops when a creature target prompt has no choice buttons", async ({ page }) => {
    await openChupacabraScene(page);
    await page.getByRole("button", { name: "Resolve", exact: true }).tap();
    const row = page.locator("[data-board-choice-actions]");
    await expect(row).toBeAttached();
    await expect(row.locator(":scope > button")).toHaveCount(0);
    await expect.poll(async () => (await savedGame(page)).waiting_for.type).toBe("TriggerTargetSelection");

    await expect.poll(() => hitsSomewhere(phaseChip(page))).toBe(true);
    await phaseChip(page).tap();
    await expect(phaseSheet(page)).toBeVisible();
  });
});

// Below the gate sizes, the four top-right buttons (with an account) start 184px in from the right edge: the social
// links stay left of them, and get no larger tap area that would reach over a neighbour 2px away.
for (const width of [320, 360]) {
  test.describe(`phone ${width}px wide`, () => {
    test.use({ viewport: { width, height: 640 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

    test("the social links keep their spacing, their own taps and clear of the top-right buttons", async ({ page }) => {
      await page.route("**/card-data.json", (route) => route.fulfill({ json: {} }));
      await page.goto("/");
      const sponsor = page.getByRole("link", { name: "Sponsor", exact: true });
      await expect(sponsor).toBeVisible();
      await expect.poll(async () => { const box = (await sponsor.boundingBox())!; return box.x + box.width; })
        .toBeLessThanOrEqual(width - 184);
      // A finger just inside either edge of a link's face lands on that link, once the loading splash has gone.
      const links = page.getByRole("link", { name: /^(GitHub|Discord|Ko-fi|Sponsor)$/ });
      await expect(links).toHaveCount(4);
      // As on main: 28px faces, 2px apart.
      expect(await links.evaluateAll((all) => all.map((link, index) => ({
        width: link.getBoundingClientRect().width,
        gap: index === 0 ? 2 : link.getBoundingClientRect().left - all[index - 1].getBoundingClientRect().right,
      })))).toEqual(Array.from({ length: 4 }, () => ({ width: 28, gap: 2 })));
      await expect.poll(() => links.evaluateAll((all) => all.map((link) => {
        const { left, right, top, height } = link.getBoundingClientRect();
        return [left + 1, right - 1].every((x) => link.contains(document.elementFromPoint(x, top + height / 2)));
      }))).toEqual([true, true, true, true]);
    });
  });
}

// Six dice do not fit one row of a narrow short screen: they wrap, and no die face is drawn over another.
test.describe("phone 320x480", () => {
  test.use({ viewport: { width: 320, height: 480 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

  test("six starting-player dice do not overlap", async ({ page }) => {
    await startRoll(page, 6);
    await expect(page.getByText(/won the roll/i)).toBeVisible({ timeout: 60_000 });
    const faces = await page.getByTestId("dice-row").evaluate((row) => Array.from(row.children).map((die) => {
      const { left, right, top, bottom } = die.children[1].getBoundingClientRect();
      return { left, right, top, bottom };
    }));
    expect(faces).toHaveLength(6);
    const overlapping = faces.flatMap((a, i) => faces.slice(i + 1)
      .filter((b) => a.left < b.right - 1 && a.right > b.left + 1 && a.top < b.bottom - 1 && a.bottom > b.top + 1));
    expect(overlapping).toEqual([]);
  });
});

// The short roll and the one-line library header are a phone's: a mouse window as short keeps the usual ones.
test.describe("not a phone: short mouse window, the roll", () => {
  test.use({ viewport: { width: 1280, height: 480 }, hasTouch: false, isMobile: false, deviceScaleFactor: 1 });

  test("the roll keeps its usual text sizes with a mouse", async ({ page }) => {
    await startRoll(page, 2);
    await expect(page.getByText(/won the roll/i)).toBeVisible({ timeout: 60_000 });
    await expect(page.getByText(/won the roll/i)).toHaveClass(/text-4xl/);
    await expect(page.getByText("Rolling for first player")).toHaveClass(/text-sm/);
    const hint = page.getByText("Click to continue", { exact: true });
    await expect(hint).not.toHaveClass(/text-xs/);
    await expect(hint.locator("..")).toHaveClass(/gap-6/);
  });
});

test.describe("not a phone: short mouse window, the library order", () => {
  test.use({ viewport: { width: 1280, height: 360 }, hasTouch: false, isMobile: false, deviceScaleFactor: 1 });

  for (const [scene, title] of [["scry", /^Scry/], ["surveil", /^Surveil/]] as const) {
    test(`the ${scene} Confirm stays under the cards`, async ({ page }) => {
      await openScene(page, scene, 2);
      const dialog = page.getByRole("dialog", { name: title });
      const card = (await dialog.locator('[role="group"][aria-label]').first().boundingBox())!;
      const confirm = (await dialog.getByRole("button", { name: /^Confirm/ }).boundingBox())!;
      expect(confirm.y).toBeGreaterThan(card.y + card.height / 2);
    });
  }
});

test.describe("not a phone: 812x375 mouse window", () => {
  test.use({ viewport: { width: 812, height: 375 }, hasTouch: false, isMobile: false, deviceScaleFactor: 1 });

  test("the phase button stays usable during target choice in a phone-sized mouse window", async ({ page }) => {
    await openSave(page, BOLT_SAVE);
    const choices = page.locator("[data-board-choice-actions]");
    await expect(choices.getByRole("button", { name: /^Choose:/ })).toHaveCount(4);
    await expect(choices.getByRole("button", { name: "Choose: Ajani", exact: true })).toBeVisible();
    await expect(choices.getByRole("button", { name: "Cancel", exact: true })).toBeVisible();
    await expect.poll(() => hitsSomewhere(phaseChip(page))).toBe(true);
    await phaseChip(page).click();
    await expect(phaseSheet(page)).toBeVisible();
  });
});

test.describe("phone 1024x600", () => {
  test.use({ viewport: { width: 1024, height: 600 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

  test("the opening-hand fade lines up with the scrolling viewport, not the padded panel", async ({ page }) => {
    await openScene(page, "mulligan", 2);
    await expect(page.getByRole("button", { name: "Keep Hand", exact: true })).toBeVisible();
    const row = page.locator("[data-draw-review-hand]");
    await expect(row.locator("[data-draw-hand-card]")).toHaveCount(7);
    const strip = row.locator("xpath=..");
    expect(await strip.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeGreaterThan(0);

    const hint = page.locator('[data-card-row-edge="right"]');
    await expect(hint).toBeVisible();
    const [fade, clip] = [(await hint.boundingBox())!, (await strip.boundingBox())!];
    expect({
      right: fade.x + fade.width - (clip.x + clip.width),
      top: fade.y - clip.y,
      bottom: fade.y + fade.height - (clip.y + clip.height),
    }).toEqual({
      right: expect.closeTo(0, 0),
      top: expect.closeTo(0, 0),
      bottom: expect.closeTo(0, 0),
    });

    // A wide, short touch viewport keeps the touch-phone rule and leaves the real seven-card row room to fit.
    await page.setViewportSize({ width: 1840, height: 560 });
    await expect.poll(() => strip.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
    await expect(page.locator('[data-card-row-edge="right"]')).toHaveCount(0);
    await expect(page.locator('[data-card-row-edge="left"]')).toHaveCount(0);
    expect(await page.evaluate(() => [
      matchMedia("(pointer: coarse) and (max-width: 699px)").matches,
      matchMedia("(pointer: coarse) and (max-height: 699px)").matches,
    ])).toEqual([false, true]);
    await expect(row.locator("[data-draw-hand-card]")).toHaveCount(7);
  });

  test("the selected bottom card's order badge stays above the active left edge cue", async ({ page }) => {
    await openScene(page, "bottom", 2);
    const picked = page.locator("button:has(.mulligan-card-bottom)").first();
    await picked.tap();
    await expect(picked).toHaveClass(/ring-cyan-300/);
    const selected = page.locator("button.ring-cyan-300:has(.mulligan-card-bottom)");
    await expect(selected).toHaveCount(1);
    // One selected card has no separate order strip, so the card badge is the selection indicator.
    await expect(page.getByRole("region", { name: "Placement order" })).toHaveCount(0);
    const badge = selected.locator("span").filter({ hasText: /^\s*1\s*$/ });
    await expect(badge).toHaveCount(1);
    await expect(badge).toBeVisible();
    await expect(badge).toHaveText("1");

    const selectedHandle = await selected.elementHandle();
    const badgeHandle = await badge.elementHandle();
    if (!selectedHandle || !badgeHandle) throw new Error("the selected card and its 1 badge are not in the DOM");
    try {
      const scrollerHandle = await selectedHandle.evaluateHandle((button) => {
        if (!(button instanceof HTMLElement)) throw new Error("the selected card must be an HTML element");
        for (let node = button.parentElement; node; ) {
          if (["auto", "scroll"].includes(getComputedStyle(node).overflowX)) return node;
          node = node.parentElement;
        }
        throw new Error("the selected card has no horizontal scroll viewport");
      });
      try {
        const scrolled = await page.evaluate((elements: unknown[]) => {
          const [button, badge, scroller] = elements;
          if (!(button instanceof HTMLButtonElement) || !(badge instanceof HTMLSpanElement) || !(scroller instanceof HTMLElement)) {
            throw new Error("the selected card, its badge and scroller must be HTML elements");
          }
          if (!button.contains(badge) || !scroller.contains(button)
            || !["auto", "scroll"].includes(getComputedStyle(scroller).overflowX)) {
            throw new Error("the badge and card must be inside the row's horizontal scroll viewport");
          }
          const strip = scroller.getBoundingClientRect();
          // Put the badge wholly inside the scroll viewport, in the left cue's 40px strip.
          scroller.scrollLeft += badge.getBoundingClientRect().left - (strip.left + 4);
          return { overflow: scroller.scrollWidth - scroller.clientWidth, scrollLeft: scroller.scrollLeft };
        }, [selectedHandle, badgeHandle, scrollerHandle]);
        expect(scrolled.overflow).toBeGreaterThan(0);
        expect(scrolled.scrollLeft).toBeGreaterThan(0);

        const leftHint = page.locator('[data-card-row-edge="left"]');
        await expect(leftHint).toBeVisible();
        const hintHandle = await leftHint.elementHandle();
        if (!hintHandle) throw new Error("the active left cue is not in the DOM");
        try {
          const reading = await page.evaluate((elements: unknown[]) => {
            const [button, badge, scroller, hint] = elements;
            if (!(button instanceof HTMLButtonElement) || !(badge instanceof HTMLSpanElement)
              || !(scroller instanceof HTMLElement) || !(hint instanceof HTMLElement)) {
              throw new Error("the selected card, its badge, scroller and the left cue must be HTML elements");
            }
            if (!button.contains(badge) || !scroller.contains(button)
              || !["auto", "scroll"].includes(getComputedStyle(scroller).overflowX)) {
              throw new Error("the badge and card must be inside the row's horizontal scroll viewport");
            }
            const badgeBox = badge.getBoundingClientRect();
            const hintBox = hint.getBoundingClientRect();
            const viewport = scroller.getBoundingClientRect();
            // Both decorations ignore the pointer; make them hit-testable so elementFromPoint reports which paints on top.
            const [badgePointer, hintPointer] = [badge.style.pointerEvents, hint.style.pointerEvents];
            try {
              badge.style.pointerEvents = "auto";
              hint.style.pointerEvents = "auto";
              const hit = document.elementFromPoint(badgeBox.left + badgeBox.width / 2, badgeBox.top + badgeBox.height / 2);
              return {
                badgeInsideViewport: badgeBox.left >= viewport.left && badgeBox.right <= viewport.right
                  && badgeBox.top >= viewport.top && badgeBox.bottom <= viewport.bottom,
                badgeInsideCue: badgeBox.left >= hintBox.left && badgeBox.right <= hintBox.right
                  && badgeBox.top >= hintBox.top && badgeBox.bottom <= hintBox.bottom,
                badgeOnTop: hit === badge || badge.contains(hit),
              };
            } finally {
              badge.style.pointerEvents = badgePointer;
              hint.style.pointerEvents = hintPointer;
            }
          }, [selectedHandle, badgeHandle, scrollerHandle, hintHandle]);
          expect(reading).toEqual({ badgeInsideViewport: true, badgeInsideCue: true, badgeOnTop: true });
        } finally {
          await hintHandle.dispose();
        }
      } finally {
        await scrollerHandle.dispose();
      }
    } finally {
      await selectedHandle.dispose();
      await badgeHandle.dispose();
    }
  });
});

test.describe("not a phone: mouse 1024x600", () => {
  test.use({ viewport: { width: 1024, height: 600 }, hasTouch: false, isMobile: false, deviceScaleFactor: 1 });

  test("the bottom-card row overflows without a phone edge cue", async ({ page }) => {
    await openScene(page, "bottom", 2);
    const cards = page.locator("button:has(.mulligan-card-bottom)");
    await expect(cards).toHaveCount(7);
    const overflow = await cards.first().evaluate((button) => {
      const scroller = button.parentElement!.parentElement!;
      return scroller.scrollWidth - scroller.clientWidth;
    });
    expect(overflow).toBeGreaterThan(0);
    // The overflow is seen, but the cue stays hidden without a coarse pointer.
    await expect(page.locator('[data-card-row-edge="right"]')).toHaveCount(1);
    await expect(page.locator("[data-card-row-edge]:visible")).toHaveCount(0);
  });
});

// Both sides are 700px or more, so this is no phone.
test.describe("960x700 touch window", () => {
  test.use({ viewport: { width: 960, height: 700 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

  test("the phase button opens phase stops during target choice", async ({ page }) => {
    await openSave(page, BOLT_SAVE);
    await expect(page.locator("[data-board-choice-actions] > button")).toHaveCount(5);
    await expect.poll(() => hitsSomewhere(phaseChip(page))).toBe(true);
    await phaseChip(page).tap();
    await expect(phaseSheet(page)).toBeVisible();
  });
});

// Tablets and desktops keep what they have: the phone-only rules never apply to a screen over 700px each way.
const LARGER = [
  { name: "iPad landscape, touch", width: 1024, height: 768, touch: true },
  { name: "iPad portrait, touch", width: 768, height: 1024, touch: true },
  { name: "desktop", width: 1280, height: 720, touch: false },
  // A mouse window as short as a phone on its side: the short-screen dialog and card rules are for touch only.
  { name: "short desktop window", width: 1280, height: 480, touch: false },
];
for (const { name, width, height, touch } of LARGER) {
  test.describe(`not a phone: ${name}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch, deviceScaleFactor: 1 });

    test("controls grow no extra hit area and the opening hand keeps its size", async ({ page }) => {
      await openScene(page, "board", 2);
      await expect(page.getByRole("button", { name: "Game menu", exact: true })).toBeVisible();
      await expect(page.locator("button[data-library-top-cast]")).toBeVisible();
      for (const control of [
        page.getByRole("button", { name: "Game menu", exact: true }),
        page.getByRole("button", { name: /^Current phase:/ }),
        page.getByRole("button", { name: /^View full hand/ }),
        page.locator("button[data-library-top-cast]"),
      ]) {
        // A short mouse window has its own bar, without the phone's phase chip.
        if (await control.count() === 0) continue;
        await expect(control).toBeVisible();
        // Neither the phone rule's isolation nor its tap area (a ::before under the control's content) is there.
        expect(await control.evaluate((el) => ({
          isolation: getComputedStyle(el).isolation,
          areaLayer: getComputedStyle(el, "::before").zIndex,
        }))).toEqual({ isolation: "auto", areaLayer: "auto" });
      }
      // Nor is a control positioned for an area it does not have, which would change what paints over what.
      const position = (control: Locator) => control.evaluate((el) => getComputedStyle(el).position);
      expect(await position(page.getByRole("button", { name: "Game menu", exact: true }))).toBe("static");
      await openScene(page, "target", 2);
      expect(await position(page.getByRole("button", { name: "Cancel", exact: true }))).toBe("static");
      await openScene(page, "mulligan", 2);
      await expect(page.getByRole("button", { name: "Keep Hand", exact: true })).toBeVisible();
      await expect(page.locator("[data-card-row-edge]:visible")).toHaveCount(0);
      expect((await mulliganCardAgainstMain(page)).same).toBe(true);
    });
  });
}

// Narrower than the gate sizes, where two columns of long names have the least room to share a row.
test.describe("phone 320x568", () => {
  test.use({ viewport: { width: 320, height: 568 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 });

  test("long commander names keep two to a row in the four-seat roll", async ({ page }) => {
    await startCommanderRoll(page, 4);
    const snapshot = await longNameRoll(page);
    expect(snapshot.inside.every(Boolean)).toBe(true);
    expect(snapshot.rows).toBeLessThanOrEqual(2);
  });
});

// The player can drag the action rail anywhere and scale it, and the block prompt is placed from where the rail is drawn.
const RAIL_SPOTS = { top: { dx: 0, dy: -2000 }, bottom: { dx: 0, dy: 2000 }, left: { dx: -2000, dy: 0 }, right: { dx: 2000, dy: 0 } };
for (const { width, height } of [{ width: 320, height: 700 }, { width: 375, height: 812 }]) {
  test.describe(`block prompt on a moved rail ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });

    for (const scale of [0.6, 2]) for (const [spot, offset] of Object.entries(RAIL_SPOTS)) {
      test(`rail at the ${spot}, scale ${scale}: every language's line is wholly on screen`, async ({ page }) => {
        await openScene(page, "blockers", 2, "auto", { flexLayout: {
          activePreset: "custom", widgets: { actionRail: offset }, opponentHudByTableSize: {}, scales: { actionRail: scale }, cellAlign: {},
        } });
        // The moved rail may lie over the creature, so the pick is sent to the card itself.
        await page.locator('[data-testid="player-area-0"] [data-permanent-card]').filter({ hasText: "Grizzly Bears" }).first().dispatchEvent("click");
        const prompt = page.locator("[data-block-prompt]");
        await prompt.waitFor();
        for (const language of ["en", "de", "es", "fr", "it", "ja", "pl", "pt", "zh"]) {
          const { actionButton } = JSON.parse(readFileSync(new URL(`../src/i18n/locales/${language}/game.json`, import.meta.url), "utf8")) as { actionButton: { selectAttackerForBlocker: string } };
          // A resize places the line again for its new length.
          await prompt.evaluate((element, text) => {
            element.textContent = text;
            window.dispatchEvent(new Event("resize"));
          }, actionButton.selectAttackerForBlocker);
          // The text's own rectangle, so a box that lets its line run out of it does not pass.
          await expect.poll(() => prompt.evaluate((element) => {
            const range = document.createRange();
            range.selectNodeContents(element);
            const { left, top, right, bottom } = range.getBoundingClientRect();
            const inside = left >= 0 && top >= 0 && right <= window.innerWidth && bottom <= window.innerHeight;
            return inside ? "on screen" : [left, top, right, bottom].map(Math.round).join(" ");
          }), language).toBe("on screen");
        }
      });
    }
  });
}
