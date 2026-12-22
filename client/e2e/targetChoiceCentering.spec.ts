/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

import { installReach, type ReachWindow } from "./hitTargetReach";

// A four-seat Lightning Bolt choosing its target, exported by the real engine:
// every player is a legal target, so the board offers four "Choose:" buttons.
interface SavedObject { name: string; mana_cost: unknown; card_types: unknown }
interface TargetSave {
  state: {
    objects: Record<string, SavedObject & { controller: number; owner: number }>;
    players: { hand: number[] }[];
    waiting_for: { data: { player: number; pending_cast: { object_id: number; ability: { controller: number } } } };
  };
}
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as TargetSave;
const objects = Object.values(save.state.objects);
const database = Object.fromEntries(objects.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

const actionRow = "[data-board-choice-actions]";
const bottomHud = "[data-flex-zone='playerHud'] [data-player-hud]";
const choiceName = /^Choose: \S/;

async function loadTargetChoice(page: Page, fixture: TargetSave = save, layout?: "focused" | "split") {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((layout) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none", logPanelLastChoice: "closed",
        // Unset, a four-seat game at 1920x1080 resolves to the split view.
        ...(layout ? { multiplayerBoardLayout: layout } : {}),
      },
    }));
  }, layout);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(fixture));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const choices = page.locator(actionRow).getByRole("button", { name: choiceName });
  await expect(choices).toHaveCount(4, { timeout: 30_000 });
  await expect(page.locator(actionRow).getByRole("button", { name: "Choose: You", exact: true })).toBeVisible();
}

const placement = (page: Page) => page.evaluate(({ actionRow, bottomHud, choiceName }) => {
  const buttons = Array.from(document.querySelectorAll(`${actionRow} button`));
  const boxes = buttons.map((button) => button.getBoundingClientRect());
  const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
  const plate = document.querySelector(bottomHud)!.getBoundingClientRect();
  const left = Math.min(...boxes.map((box) => box.left));
  const right = Math.max(...boxes.map((box) => box.right));
  const bottom = Math.max(...boxes.map((box) => box.bottom));
  // The instruction card, not the full-width block that carries it.
  const prompt = document.querySelector("[data-targeting-prompt] > div")!.getBoundingClientRect();
  const apart = (a: DOMRect, b: DOMRect) => a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top;
  return {
    promptCentered: Math.abs(prompt.left + prompt.width / 2 - (board.left + board.width / 2)) <= 2,
    promptOnBoard: prompt.left >= board.left - 0.5 && prompt.right <= board.right + 0.5 && prompt.top >= 0,
    clearOfPrompt: boxes.every((box) => apart(box, prompt)),
    centered: Math.abs((left + right) / 2 - (board.left + board.width / 2)) <= 3,
    abovePlate: bottom <= plate.top - 0.5,
    fullAndClickable: boxes.every((box, i) =>
      box.width > 0 && box.height > 0 && box.left >= board.left - 0.5 && box.right <= board.right + 0.5 &&
      box.top >= board.top && box.bottom <= board.bottom &&
      buttons[i].contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))),
    choiceCount: new Set(buttons.map((button) => button.textContent?.trim()).filter((name) => name && choiceName.test(name))).size,
    height: boxes[0]?.height,
    plateTop: plate.top,
    plateHeight: plate.height,
    gap: plate.top - bottom,
    boardWidth: board.width,
    boardHeight: board.height,
  };
}, { actionRow, bottomHud, choiceName });

const placed = {
  centered: true, abovePlate: true, fullAndClickable: true, choiceCount: 4,
  promptCentered: true, promptOnBoard: true, clearOfPrompt: true,
};

for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160], [1024, 768], [768, 1024], [1366, 1024], [1024, 1366]]) {
  test(`player choices stay centered and hit-testable above the plate at ${width}x${height} with and without the log`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadTargetChoice(page);
    await expect.poll(() => placement(page)).toMatchObject(placed);
    const closed = await placement(page);
    const log = page.getByRole("region", { name: "Game log panel", exact: true });
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
    await expect(log).toBeVisible();
    await expect.poll(async () => {
      const next = await placement(page);
      return { ...next, boardReduced: width < 1024 ? next.boardHeight < closed.boardHeight : next.boardWidth < closed.boardWidth };
    }).toMatchObject({ ...placed, boardReduced: true });
    await log.getByRole("button", { name: "Close game log", exact: true }).click();
    await expect(log).toBeHidden();
    await expect.poll(() => placement(page)).toMatchObject({
      ...placed, boardWidth: closed.boardWidth, boardHeight: closed.boardHeight,
    });
  });
}

// Takes everything but the choices (and `kept`) out of the hit test, so no choice has a card or control under its face.
// The opponents' names differ on every load and decide how the choices wrap, and so which of them lie over a card.
const leaveOnlyChoicesTappable = (page: Page, kept = `${actionRow} > button`) => page.addStyleTag({
  // What is kept is set to auto, since it may only inherit it; its own children keep theirs.
  content: `*:not(:where(${kept} *)) { pointer-events: none !important; } ${actionRow} > button, ${kept} { pointer-events: auto !important; }`,
});

// These fixtures check at least 44px of tappable height for choices with no card or control under their faces: the button's own ::before
// grows its tap area upward when the button itself is shorter (just below it
// lie the hand and the plate, which paint over the choices).
for (const [width, height] of [[375, 812], [812, 375]] as const) {
  test.describe(`phone ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true });
    test("player choices with nothing under their tap area have at least 44px of tappable height", async ({ page }) => {
      await loadTargetChoice(page);
      // Read once the row has settled: a choice still fading in can be under the prompt for a frame.
      // The shared reach measurement: an unbroken span through the centre, inside the border.
      // A choice whose face already lies over a card or a control grows no tap area (it would take
      // that card's or control's taps); it is checked for an uncovered face instead.
      await page.evaluate(installReach);
      const taps = () => page.locator(`${actionRow} > button`).evaluateAll((buttons) =>
        buttons.map((button) => ({
          capped: button.style.getPropertyValue("--board-choice-reach") !== "",
          ...(window as unknown as ReachWindow).reachOf(button),
        })));
      expect((await taps()).length).toBeGreaterThan(0);
      await expect.poll(async () => (await taps()).filter((tap) => !tap.centre || (!tap.capped && !tap.tall))).toEqual([]);
      // With nothing under them, no choice may lose its tap area.
      await leaveOnlyChoicesTappable(page);
      await expect.poll(async () => (await taps()).filter((tap) => tap.capped || !tap.centre || !tap.tall)).toEqual([]);
    });
  });
}

// A small default font makes the choices short, so each grows its tap area further up; on a narrow
// phone they wrap, and the line gap keeps that area off the choice above.
test.describe("phone 320x812 with a 10px default font, wrapped choices", () => {
  test.use({ viewport: { width: 320, height: 812 }, hasTouch: true });
  test("uncapped choices keep 44px and the upper choice's bottom edge is its own", async ({ page }) => {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Page.setFontSizes", { fontSizes: { standard: 10, fixed: 10 } });
    await loadTargetChoice(page);
    await page.evaluate(installReach);
    const read = () => page.locator(`${actionRow} > button`).evaluateAll((buttons) => {
      const boxes = buttons.map((button) => button.getBoundingClientRect());
      const lines = [...new Set(boxes.map((box) => Math.round(box.top)))].sort((a, b) => a - b);
      return {
        lines: lines.length,
        // A choice over a card grows no tap area (see the 44px test); every other keeps 44px.
        reach: buttons.map((button) => ({ capped: button.style.getPropertyValue("--board-choice-reach") !== "", ...(window as unknown as ReachWindow).reachOf(button) }))
          .filter((r) => !r.centre || (!r.tall && !r.capped)).length,
        capped: buttons.filter((button) => button.style.getPropertyValue("--board-choice-reach") !== "").length,
        // Each choice on an upper line owns its bottom edge.
        edges: buttons.filter((_button, i) => Math.round(boxes[i].top) < lines[lines.length - 1]).map((button) => {
          const box = button.getBoundingClientRect();
          return button.contains(document.elementFromPoint(box.left + box.width / 2, box.bottom - 0.5));
        }),
      };
    });
    const summary = async () => {
      const state = await read();
      return { wrapped: state.lines > 1, short: state.reach, capped: state.capped, edgesOwn: state.edges.length > 0 && state.edges.every(Boolean) };
    };
    await expect.poll(summary).toMatchObject({ wrapped: true, short: 0, edgesOwn: true });
    // With nothing under them, no choice may lose its tap area.
    await leaveOnlyChoicesTappable(page);
    await expect.poll(summary).toEqual({ wrapped: true, short: 0, capped: 0, edgesOwn: true });
  });
});

// A plate the player moved up until it sits just above the choices, where the row has stopped
// following it (the prompt caps it): every choice under it still takes 44px, and the plate's own face,
// right down to its bottom edge, still takes the tap.
test.describe("phone 375x812, a plate moved to just above the choices", () => {
  test.use({ viewport: { width: 375, height: 812 }, hasTouch: true });
  test("choices under the plate keep 44px and the plate keeps its own taps", async ({ page }) => {
    await loadTargetChoice(page);
    // Keep the plate and choices tappable. Other controls and cards can legitimately cap a choice.
    await leaveOnlyChoicesTappable(page, bottomHud);
    const row = page.locator(actionRow);
    const plateBox = async () => (await page.locator(bottomHud).boundingBox())!;
    // The plate moved as a layout drag moves it, but to an exact spot (at this size a drag stops at
    // the screen's top edge first): the row reads the plate's drawn box each frame.
    let offset = 0;
    const move = (dy: number) => page.evaluate((offset) => {
      const style = document.getElementById("moved-plate") ?? document.head.appendChild(Object.assign(document.createElement("style"), { id: "moved-plate" }));
      style.textContent = `[data-flex-zone='playerHud'] { translate: 0 ${offset}px !important; }`;
    }, offset += dy);
    const settle = () => page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    // First up across the prompt, so the row stops following it; then its bottom edge one pixel
    // above where the row rests.
    const prompt = (await page.locator("[data-targeting-prompt] > div").boundingBox())!;
    await move(prompt.y + 16 - (await plateBox()).y);
    // Read where the row rests once it has stopped moving.
    let resting = NaN;
    await expect.poll(async () => {
      await settle();
      const last = resting;
      resting = (await row.boundingBox())!.y;
      return Math.abs(resting - last) < 0.25;
    }).toBe(true);
    const plate = await plateBox();
    await move(resting - 1 - (plate.y + plate.height));
    await expect(row.getByRole("button", { name: choiceName })).toHaveCount(4);
    await page.evaluate(installReach);
    const read = () => page.evaluate(({ actionRow, bottomHud }) => {
      const plate = document.querySelector(bottomHud)!;
      const face = plate.getBoundingClientRect();
      const top = document.querySelector(actionRow)!.getBoundingClientRect().top;
      const buttons = Array.from(document.querySelectorAll<HTMLElement>(`${actionRow} > button`));
      const choices = buttons.map((button) => {
        const box = button.getBoundingClientRect();
        const x = box.left + box.width / 2;
        const overPlate = x > face.left && x < face.right;
        // The shared reach measurement: an unbroken span through the centre, inside the border.
        const { centre, tall } = (window as unknown as ReachWindow).reachOf(button);
        return {
          overPlate,
          tall,
          hits: centre,
          // The plate's bottom edge above this choice is the plate's.
          plateEdge: !overPlate || plate.contains(document.elementFromPoint(x, face.bottom - 0.5)),
        };
      });
      return { plateBottom: face.bottom, gap: top - face.bottom, reach: Math.max(...buttons.map((button) => 44 - button.getBoundingClientRect().height)), choices };
    }, { actionRow, bottomHud });
    // The plate sits over the row's resting place, 1px above it, and the row has moved clear of
    // the whole reach the choices' tap areas grow upward.
    await expect.poll(async () => {
      const state = await read();
      return {
        placed: Math.abs(state.plateBottom - (resting - 1)) < 0.5,
        reach: state.reach > 1,
        clear: state.gap >= state.reach - 0.5,
        overPlate: state.choices.some((choice) => choice.overPlate),
        failing: state.choices.filter((choice) => !choice.tall || !choice.hits || !choice.plateEdge),
      };
    }).toEqual({ placed: true, reach: true, clear: true, overPlate: true, failing: [] });
  });
});

test("player choice buttons scale with the screen above 1080p", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadTargetChoice(page);
  await expect.poll(() => placement(page)).toMatchObject(placed);
  const before = (await placement(page)).height;
  await page.setViewportSize({ width: 3840, height: 2160 });
  await expect.poll(async () => (await placement(page)).height / before).toBeCloseTo(2, 1);
  await expect.poll(() => placement(page)).toMatchObject(placed);
});

test("focused view: choices stay clear of the prompt and on screen when the plate is dragged to the top edge", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadTargetChoice(page, save, "focused");
  // The focused view: no split seat panes, and the prompt hugs the top edge.
  await expect(page.locator("[data-split-seats]")).toHaveCount(0);
  await expect.poll(async () => (await page.locator("[data-targeting-prompt] > div").boundingBox())!.y).toBeLessThan(12);
  await expect.poll(() => placement(page)).toMatchObject(placed);
  await page.keyboard.press("Control+Shift+L");
  const plate = (await page.locator(bottomHud).boundingBox())!;
  await page.mouse.move(plate.x + 4, plate.y + plate.height / 2);
  await page.mouse.down();
  await page.mouse.move(plate.x + 4, 4, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Escape");
  await expect.poll(async () => (await page.locator(bottomHud).boundingBox())!.y).toBeLessThan(40);
  // Judged once the choices have followed the plate: a poll would pass on the
  // frame before they move, when they still sit clear of the prompt.
  await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await page.waitForTimeout(500);
  const { clearOfPrompt, promptCentered, promptOnBoard, fullAndClickable, choiceCount } = await placement(page);
  expect({ clearOfPrompt, promptCentered, promptOnBoard, fullAndClickable, choiceCount }).toEqual({ clearOfPrompt: true, promptCentered: true, promptOnBoard: true, fullAndClickable: true, choiceCount: 4 });
});

test("choices follow the plate when it is dragged to the middle of the board", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadTargetChoice(page);
  await expect.poll(() => placement(page)).toMatchObject(placed);
  const before = await placement(page);
  await page.keyboard.press("Control+Shift+L");
  const plate = (await page.locator(bottomHud).boundingBox())!;
  const wanted = 560;
  await page.mouse.move(plate.x + 4, plate.y + plate.height / 2);
  await page.mouse.down();
  await page.mouse.move(plate.x + 4, wanted + plate.height / 2, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Escape");
  await expect.poll(async () => Math.abs((await page.locator(bottomHud).boundingBox())!.y - wanted)).toBeLessThan(6);
  await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await page.waitForTimeout(500);
  const after = await placement(page);
  // The plate moved well above its resting place, and the row rose with it: it
  // sits just over the plate instead of staying at the resting inset below it.
  expect(before.plateTop - after.plateTop).toBeGreaterThan(300);
  expect({ abovePlate: after.abovePlate, followed: after.gap >= 7 && after.gap <= 60, fullAndClickable: after.fullAndClickable })
    .toEqual({ abovePlate: true, followed: true, fullAndClickable: true });
});

// A slow drag must move the row with the plate frame by frame. One that sets
// its final place in a single frame shows the whole move as one large step.
for (const [width, height] of [[1920, 1080], [1440, 900]] as const) {
  test(`choices follow a slowly dragged plate without a single-frame jump at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadTargetChoice(page);
    await expect.poll(() => placement(page)).toMatchObject(placed);
    await page.keyboard.press("Control+Shift+L");
    // Bring the plate up beside the row first: only a plate that reaches the row moves it.
    const rest = (await page.locator(bottomHud).boundingBox())!;
    await page.mouse.move(rest.x + 4, rest.y + rest.height / 2);
    await page.mouse.down();
    await page.mouse.move(rest.x + 4, 560 + rest.height / 2, { steps: 12 });
    await page.mouse.up();
    await page.waitForTimeout(600);
    await page.evaluate((actionRow) => {
      const frames: { top: number; left: number }[][] = [];
      let running = true;
      const record = () => {
        if (!running) return;
        frames.push(Array.from(document.querySelectorAll(`${actionRow} > button`), (button) => {
          const box = button.getBoundingClientRect();
          return { top: box.top, left: box.left };
        }));
        requestAnimationFrame(record);
      };
      Object.assign(window, { __choiceFrames: frames, __stopChoiceFrames: () => { running = false; } });
      requestAnimationFrame(record);
    }, actionRow);
    const plate = (await page.locator(bottomHud).boundingBox())!;
    const x = plate.x + 4;
    const startY = plate.y + plate.height / 2;
    // 90px up in 45 steps of 2px, each about a frame apart, so a row that
    // follows the plate moves ~2px per frame and a one-frame jump shows whole.
    await page.mouse.move(x, startY);
    await page.mouse.down();
    for (let step = 1; step <= 45; step++) {
      await page.mouse.move(x, startY - step * 2);
      await page.waitForTimeout(16);
    }
    await page.mouse.up();
    await page.waitForTimeout(600);
    const recorded = await page.evaluate(() => {
      const state = window as unknown as {
        __choiceFrames: { top: number; left: number }[][];
        __stopChoiceFrames: () => void;
      };
      state.__stopChoiceFrames();
      const frames = state.__choiceFrames;
      let maxDelta = 0;
      for (let i = 1; i < frames.length; i++) {
        frames[i].forEach((box, j) => {
          const before = frames[i - 1][j];
          if (!before) return;
          maxDelta = Math.max(maxDelta, Math.abs(box.top - before.top), Math.abs(box.left - before.left));
        });
      }
      const first = frames[0] ?? [];
      const last = frames[frames.length - 1] ?? [];
      return {
        count: frames.length,
        maxDelta,
        moved: Math.max(0, ...last.map((box, i) => (first[i] ? first[i].top - box.top : 0))),
      };
    });
    await page.keyboard.press("Escape");
    expect(recorded.count, "frames recorded across the drag and its settle").toBeGreaterThanOrEqual(20);
    expect(recorded.moved, "the row must follow the plate up the board").toBeGreaterThan(20);
    expect(recorded.maxDelta, `largest single-frame move of a choice button: ${recorded.maxDelta.toFixed(2)}px`).toBeLessThanOrEqual(4);
  });
}

test("choices stay clear of the prompt when the plate is dragged to sit level with it", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadTargetChoice(page);
  await expect.poll(() => placement(page)).toMatchObject(placed);
  const prompt = (await page.locator("[data-targeting-prompt] > div").boundingBox())!;
  await page.keyboard.press("Control+Shift+L");
  const plate = (await page.locator(bottomHud).boundingBox())!;
  // The plate's top lands inside the prompt's height: the row that sits just
  // above the plate would fall across the instruction.
  const wanted = prompt.y + 16;
  await page.mouse.move(plate.x + 4, plate.y + plate.height / 2);
  await page.mouse.down();
  await page.mouse.move(plate.x + 4, wanted + plate.height / 2, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Escape");
  await expect.poll(async () => Math.abs((await page.locator(bottomHud).boundingBox())!.y - wanted)).toBeLessThan(6);
  // The plate really sits across the prompt's height: the premise that puts the
  // row just above it on top of the instruction when the clamp is missing.
  const landed = (await page.locator(bottomHud).boundingBox())!;
  expect(landed.y).toBeLessThan(prompt.y + prompt.height);
  expect(landed.y + landed.height).toBeGreaterThan(prompt.y);
  // Judged once the choices have followed the plate, not on the frame before.
  await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await page.waitForTimeout(500);
  const { clearOfPrompt, promptCentered, fullAndClickable, choiceCount } = await placement(page);
  expect({ clearOfPrompt, promptCentered, fullAndClickable, choiceCount }).toEqual({ clearOfPrompt: true, promptCentered: true, fullAndClickable: true, choiceCount: 4 });
});
