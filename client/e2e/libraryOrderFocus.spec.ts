/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

// Restore through the shipped UI and real WASM adapter, not a mounted modal or
// injected store. Preserve private runtime defaults from the serialized contract.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const cards = ["Island", "Mountain", "Forest"].map((name, index) =>
  gameObjectFactory.land().inLibrary().ownedBy(0).named(name).withId(10 + index).params({
    card_id: index + 1, card_types: { supertypes: ["Basic"], subtypes: [name] },
  }).build());
const scryCards = [
  ...cards,
  gameObjectFactory.land().inLibrary().ownedBy(0).named("Plains").withId(13).params({
    card_id: 4, card_types: { supertypes: ["Basic"], subtypes: ["Plains"] },
  }).build(),
];
const state = {
  ...envelope.data.state,
  ...gameStateFactory.withPlayers({ id: 0, library: cards.map((card) => card.id) }, 1)
    .withObjects(...cards)
    .waitingFor({ type: "ScryChoice", data: { player: 0, cards: cards.map((card) => card.id) } })
    .build(),
};
// Minimal card definitions suffice: this is a focus scenario, not spell casting.
const database = Object.fromEntries(scryCards.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

async function loadChoice(
  page: Page, promptState = state, title = "Scry", cardSize: "medium" | "large" = "medium",
) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((size) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        cardPreviewMode: "side", boardBackground: "none", cardSize: size,
      },
    }));
  }, cardSize);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  // Bootstrap a saved game first; the requested prompt is imported below
  // through DebugPanel's production restore-and-save path.
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Scry", exact: true })).toBeVisible();
  await restoreChoice(page, promptState, title);
}

async function restoreChoice(page: Page, promptState = state, title = "Scry") {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(promptState));
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  // Rendering precedes the authoritative save. This status is published only
  // after restoreGameState has awaited both the game and checkpoint writes.
  await expect(page.getByText("State restored from import", { exact: true })).toBeVisible();
  await page.keyboard.press("Backquote");
  await expect(page.getByRole("heading", { name: title, exact: true })).toBeVisible();
  for (const card of cards) {
    await expect(page.getByRole("group", { name: card.name, exact: true })).toBeVisible();
  }
}

// Reach the initial control with native Tab, never locator.focus() or DOM focus
// injection. After this helper, all actions go to the document's active element.
async function tabTo(page: Page, target: Locator) {
  for (let tabs = 0; tabs < 60; tabs++) {
    if (await target.evaluate((element) => document.activeElement === element)) {
      await expect(target).toBeFocused();
      return;
    }
    await page.keyboard.press("Tab");
  }
  throw new Error("Keyboard could not reach the initial library-order control");
}

for (const endpoint of [
  { name: "first", direction: "earlier", key: "ArrowLeft", reverse: "ArrowRight", position: 1 },
  { name: "last", direction: "later", key: "ArrowRight", reverse: "ArrowLeft", position: 3 },
]) {
  test(`library ordering reverses immediately from the ${endpoint.name} endpoint without refocus`, async ({ page }) => {
    await loadChoice(page);
    const row = page.getByRole("group", { name: "Mountain", exact: true });
    await tabTo(page, row.getByRole("button", {
      name: `Move Mountain at position 2 ${endpoint.direction}`, exact: true,
    }));

    await page.keyboard.press(endpoint.key);
    await expect(row.getByRole("button", {
      name: `Move Mountain at position ${endpoint.position} ${endpoint.direction}`, exact: true,
    })).toBeDisabled();
    // toBeFocused checks document.activeElement, not merely row order.
    await expect(row).toBeFocused();

    // No Tab, click, locator.press(), or explicit focus between the two arrows.
    await page.keyboard.press(endpoint.reverse);
    await expect(row).toBeFocused();
    await expect(row.getByRole("button", {
      name: `Move Mountain at position 2 ${endpoint.direction}`, exact: true,
    })).toBeEnabled();
    await expect(page.getByRole("button", { name: "Move Island at position 1 later", exact: true })).toBeEnabled();
    await expect(page.getByRole("button", { name: "Move Forest at position 3 earlier", exact: true })).toBeEnabled();
  });
}

test("library rest toggle keeps document focus on its card after canonicalizing the suffix", async ({ page }) => {
  await loadChoice(page);
  const row = page.getByRole("group", { name: "Island", exact: true });
  // Keep a locator for the same button as its label changes from Top to Bottom.
  const toggle = row.getByRole("button", { name: /^(Top|Bottom)$/ });
  await expect(toggle).toHaveAccessibleName("Top");
  await tabTo(page, toggle);

  await page.keyboard.press("Space");
  await expect(toggle).toHaveAccessibleName("Bottom");
  await expect(row.getByRole("button", {
    name: "Move Island at position 3 earlier", exact: true,
  })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Move Mountain at position 1 later", exact: true })).toBeEnabled();
  await expect(page.getByRole("button", { name: "Move Forest at position 2 earlier", exact: true })).toBeEnabled();
  await expect(toggle).toBeFocused();

  // Native Space must still activate Island, not the card now at its old slot.
  await page.keyboard.press("Space");
  await expect(toggle).toHaveAccessibleName("Top");
  await expect(toggle).toBeFocused();
  await expect(row.getByRole("button", {
    name: "Move Island at position 3 earlier", exact: true,
  })).toBeEnabled();
});

type SavedView = {
  players: { id: number; library: number[]; graveyard: number[] }[];
  objects: Record<string, { zone: string }>;
  waiting_for: { type: string };
};

// Observe the production autosave, not an injected store or mocked dispatch.
async function readSavedState(page: Page): Promise<SavedView> {
  return page.evaluate(() => {
    const { promise, resolve, reject } = Promise.withResolvers<SavedView>();
    const meta = JSON.parse(localStorage.getItem("phase-active-game") ?? "null") as { id: string } | null;
    if (!meta) {
      reject(new Error("No active game to inspect"));
      return promise;
    }
    const open = indexedDB.open("phase-game-state");
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      const transaction = db.transaction("phase-game-state", "readonly");
      const request = transaction.objectStore("phase-game-state").get(`phase-game:${meta.id}`);
      request.onerror = () => reject(request.error);
      request.onsuccess = () => {
        const saved = request.result as SavedView | { state: SavedView } | undefined;
        if (!saved) reject(new Error("Active game's autosave is missing"));
        else resolve("state" in saved ? saved.state : saved);
      };
      transaction.oncomplete = () => db.close();
      transaction.onabort = () => {
        db.close();
        reject(transaction.error);
      };
    };
    return promise;
  });
}

test("Otherworldly Gaze drag reverses after a delayed import save and a rejected graveyard-boundary swap", async ({ page }) => {
  // Otherworldly Gaze: "Surveil 3. (Look at the top three cards of your
  // library, then put any number of them into your graveyard and the rest
  // on top of your library in any order.)" Restore at that paused choice;
  // Confirm still traverses the shipped dispatch and real WASM resolver.
  const surveilState = {
    ...state,
    ...gameStateFactory.withPlayers({ id: 0, library: cards.map((card) => card.id) }, 1)
      .withObjects(...cards)
      .waitingFor({ type: "SurveilChoice", data: { player: 0, cards: cards.map((card) => card.id) } })
      .build(),
  };
  await loadChoice(page);
  // Hold every authority export until release: concurrent exports must not
  // bypass the delay and persist the imported state. Keep real requests and
  // their FIFO order; neither WASM responses nor IndexedDB are replaced.
  const held = Promise.withResolvers<void>();
  await page.exposeFunction("libraryOrderSaveHeld", () => held.resolve());
  await page.evaluate(() => {
    const original = Worker.prototype.postMessage;
    const pending: (() => void)[] = [];
    const gate = window as typeof window & {
      libraryOrderSaveHeld(): Promise<void>;
      releaseLibraryOrderSave(): void;
    };
    gate.releaseLibraryOrderSave = () => {
      Worker.prototype.postMessage = original;
      for (const send of pending) send();
    };
    Worker.prototype.postMessage = function (
      this: Worker, message: unknown, options?: Transferable[] | StructuredSerializeOptions,
    ) {
      if (message && typeof message === "object" && "type" in message && message.type === "exportState") {
        pending.push(() => Reflect.apply(original, this, [message, options]));
        void gate.libraryOrderSaveHeld();
        return;
      }
      Reflect.apply(original, this, [message, options]);
    };
  });
  // Capture at the helper's return, not after release: removing its success
  // wait must read the stale snapshot and fail the initial Surveil assertion.
  const imported = restoreChoice(page, surveilState, "Surveil").then(() => readSavedState(page));
  try {
    await held.promise;
    await expect(page.getByRole("heading", { name: "Surveil", exact: true })).toBeVisible();
    await expect(page.getByText("State restored from import", { exact: true })).toBeHidden();
    expect((await readSavedState(page)).waiting_for.type).toBe("ScryChoice");
    // Give a prematurely returned helper time to perform its initial read
    // while the write is held. This is deliberate latency, not a readiness sleep.
    const observationWindow = Promise.withResolvers<void>();
    const timer = setTimeout(observationWindow.resolve, 1_000);
    try {
      await Promise.race([imported, observationWindow.promise]);
    } finally {
      clearTimeout(timer);
    }
  } finally {
    await page.evaluate(() => {
      (window as typeof window & { releaseLibraryOrderSave(): void }).releaseLibraryOrderSave();
    });
  }
  const initial = await imported;
  expect(initial.players.map((player) => player.id)).toEqual([0, 1]);
  expect(initial.players[0].library).toEqual([10, 11, 12]);
  expect(initial.waiting_for.type).toBe("SurveilChoice");
  const island = page.getByRole("group", { name: "Island", exact: true });
  const mountain = page.getByRole("group", { name: "Mountain", exact: true });
  const forest = page.getByRole("group", { name: "Forest", exact: true });
  await forest.getByRole("button", { name: "Keep", exact: true }).click();
  // Hold the next priority window so quiet-window auto-pass cannot advance
  // the game before the autosave assertion observes this choice's outcome.
  await page.keyboard.press("f");
  await expect(page.getByRole("button", {
    name: "Full Control On", exact: true, includeHidden: true,
  }).first()).toHaveAttribute("aria-pressed", "true");
  await expect(forest.getByRole("button", { name: "Graveyard", exact: true })).toBeVisible();
  await expect(mountain.getByRole("button", {
    name: "Move Mountain at position 2 earlier", exact: true,
  })).toBeEnabled();
  await expect(mountain.getByRole("button", {
    name: "Move Mountain at position 2 later", exact: true,
  })).toBeDisabled();

  const [islandBox, mountainBox, forestBox] = await Promise.all([
    island.boundingBox(), mountain.boundingBox(), forest.boundingBox(),
  ]);
  if (!islandBox || !mountainBox || !forestBox) throw new Error("Surveil rows have no drag geometry");
  const startX = mountainBox.x + mountainBox.width / 2;
  const y = mountainBox.y + mountainBox.height / 3;
  const forbiddenMidpoint = forestBox.x + forestBox.width / 2;
  await page.mouse.move(startX, y);
  await page.mouse.down();
  try {
    await page.mouse.move(forbiddenMidpoint + 16, y, { steps: 12 });
    // Prove the native drag moved the row far enough to propose the forbidden
    // swap. A no-op drag would otherwise make the boundary assertion vacuous.
    await expect.poll(async () => {
      const box = await mountain.boundingBox();
      return box ? box.x + box.width / 2 : -Infinity;
    }).toBeGreaterThan(forbiddenMidpoint);
    await expect(mountain.getByRole("button", {
      name: "Move Mountain at position 2 earlier", exact: true,
    })).toBeEnabled();
    await expect(forest.getByRole("button", {
      name: "Move Forest at position 3 earlier", exact: true,
    })).toBeDisabled();

    // Same pointer session: no release, click, key or direct onReorder call.
    await page.mouse.move(islandBox.x + islandBox.width / 2 - 16, y, { steps: 12 });
    await expect(mountain.getByRole("button", {
      name: "Move Mountain at position 1 earlier", exact: true,
    })).toBeDisabled();
    await expect(island.getByRole("button", {
      name: "Move Island at position 2 earlier", exact: true,
    })).toBeEnabled();
  } finally {
    await page.mouse.up();
  }
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Surveil", exact: true })).toBeHidden();
  await expect.poll(() => readSavedState(page)).toMatchObject({
    players: [{ id: 0, library: [11, 10], graveyard: [12] }, { id: 1 }],
    objects: { "12": { zone: "Graveyard" } },
    waiting_for: { type: "Priority" },
  });
});

test.describe("immovable library cards on touch screens", () => {
  test.use({ hasTouch: true, isMobile: true, viewport: { width: 320, height: 844 } });

  test("Foresee Scry 4 swipes expose offscreen cards without changing the kept/rest arrangement", async ({ page }) => {
    // Foresee: "Scry 4, then draw two cards." Restore at the Scry 4
    // choice; this test exercises that prompt, not Foresee's later draws.
    const foreseeState = {
      ...state,
      ...gameStateFactory.withPlayers({ id: 0, library: scryCards.map((card) => card.id) }, 1)
        .withObjects(...scryCards)
        .waitingFor({ type: "ScryChoice", data: { player: 0, cards: scryCards.map((card) => card.id) } })
        .build(),
    };
    await loadChoice(page, foreseeState, "Scry", "large");
    for (const name of ["Island", "Mountain", "Plains"]) {
      await page.getByRole("group", { name, exact: true })
        .getByRole("button", { name: "Top", exact: true }).tap();
    }
    const forest = page.getByRole("group", { name: "Forest", exact: true });
    const plains = page.getByRole("group", { name: "Plains", exact: true });
    const strip = forest.locator("..").locator("..");
    const arrangement = ["Forest", "Island", "Mountain", "Plains"];
    const assertArrangement = async () => {
      expect(await strip.getByRole("group").evaluateAll((rows) =>
        rows.map((row) => row.getAttribute("aria-label")))).toEqual(arrangement);
      for (const [index, name] of arrangement.entries()) {
        const row = strip.getByRole("group", { name, exact: true });
        await expect(row.getByRole("button", {
          name: name === "Forest" ? "Top" : "Bottom", exact: true,
        })).toBeVisible();
        for (const direction of ["earlier", "later"]) {
          await expect(row.getByRole("button", {
            name: `Move ${name} at position ${index + 1} ${direction}`, exact: true,
          })).toBeDisabled();
        }
      }
    };
    // Assert the review's premise: one kept card, three Bottom cards, no
    // legal adjacent move anywhere, and real horizontal overflow at Large.
    await assertArrangement();
    expect(await page.evaluate(() =>
      JSON.parse(localStorage.getItem("phase-preferences") ?? "{}").state.cardSize)).toBe("large");
    expect(await page.evaluate(() => navigator.maxTouchPoints)).toBeGreaterThan(0);
    // Regrouping the rows runs a layout animation, so a row can still be
    // translated from its old place after the prompt looks complete. Measure
    // only once the rows sit side by side and no row has moved for a while.
    await expect.poll(() => strip.evaluate(async (element) => {
      const sample = () => {
        const origin = element.getBoundingClientRect().left - element.scrollLeft;
        return Array.from(element.querySelectorAll('[role="group"]'), (row) => {
          const box = row.getBoundingClientRect();
          return { left: box.left - origin, top: box.top, right: box.right - origin };
        });
      };
      const first = sample();
      await new Promise((resolve) => setTimeout(resolve, 500));
      const second = sample();
      const still = second.every((box, index) =>
        Math.abs(box.left - first[index].left) < 0.1 && Math.abs(box.top - first[index].top) < 0.1);
      const apart = second.every((box, index) => index === 0 || box.left >= second[index - 1].right - 0.5);
      return still && apart;
    }), { timeout: 30_000 }).toBe(true);
    const overflow = await strip.evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(overflow).toBeGreaterThan(40);

    // CDP sends native touch input; dispatchEvent(new TouchEvent(...)) cannot
    // exercise the browser's touch-action arbitration or native panning.
    const touch = await page.context().newCDPSession(page);
    const swipe = async (row: Locator, direction: "left" | "right") => {
      const [rowBox, stripBox] = await Promise.all([row.boundingBox(), strip.boundingBox()]);
      if (!rowBox || !stripBox) throw new Error("Scry rows have no touch geometry");
      const left = Math.max(rowBox.x, stripBox.x);
      const right = Math.min(rowBox.x + rowBox.width, stripBox.x + stripBox.width);
      expect(right - left).toBeGreaterThan(40);
      const x = direction === "left" ? right - 8 : left + 8;
      const endX = direction === "left" ? stripBox.x + 8 : stripBox.x + stripBox.width - 8;
      const y = rowBox.y + Math.min(rowBox.height / 3, 40);
      expect(await page.evaluate(({ x, y }) =>
        document.elementFromPoint(x, y)?.closest('[role="group"]')?.getAttribute("aria-label"),
      { x, y })).toBe(await row.getAttribute("aria-label"));
      await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
      try {
        for (let step = 1; step <= 10; step++) {
          await touch.send("Input.dispatchTouchEvent", {
            type: "touchMove", touchPoints: [{ x: x + (endX - x) * step / 10, y }],
          });
          await page.evaluate(() => {
            const frame = Promise.withResolvers<void>();
            requestAnimationFrame(() => frame.resolve());
            return frame.promise;
          });
        }
      } finally {
        await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      }
    };
    try {
      await forest.scrollIntoViewIfNeeded();
      await expect.poll(() => strip.evaluate((element) => element.scrollLeft)).toBeLessThan(5);
      // How far a row sticks out past the strip, both rectangles read in one
      // frame. Padding, fonts and scrollbars differ between runners, so each
      // swipe is compared with its own starting position.
      const clippedPast = (row: Locator, side: "left" | "right") => row.evaluate((element, edge) => {
        const outer = element.parentElement?.parentElement;
        if (!outer) throw new Error("Scry row has no strip");
        const own = element.getBoundingClientRect();
        const band = outer.getBoundingClientRect();
        return edge === "right" ? own.right - band.right : band.left - own.left;
      }, side);
      const offset = () => strip.evaluate((element) => element.scrollLeft);
      const plainsClip = await clippedPast(plains, "right");
      expect(plainsClip).toBeGreaterThan(1);
      const forwardStart = await offset();
      await swipe(forest, "left");
      await expect.poll(async () => await offset() - forwardStart).toBeGreaterThan(overflow / 4);
      await expect.poll(() => clippedPast(plains, "right")).toBeLessThan(plainsClip - 1);
      await assertArrangement();

      // The omitted cards are immovable too. Pan back from a Bottom card,
      // rather than testing only the single kept card's gesture policy.
      await plains.scrollIntoViewIfNeeded();
      const forestClip = await clippedPast(forest, "left");
      expect(forestClip).toBeGreaterThan(1);
      const reverseStart = await offset();
      await swipe(plains, "right");
      await expect.poll(async () => reverseStart - await offset()).toBeGreaterThan(overflow / 4);
      await expect.poll(() => clippedPast(forest, "left")).toBeLessThan(forestClip - 1);
      await assertArrangement();
    } finally {
      await touch.detach();
    }
    await page.keyboard.press("f");
    await expect(page.getByRole("button", {
      name: "Full Control On", exact: true, includeHidden: true,
    }).first()).toHaveAttribute("aria-pressed", "true");
    await page.getByRole("button", { name: "Confirm", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Scry", exact: true })).toBeHidden();
    await expect.poll(() => readSavedState(page)).toMatchObject({
      players: [{ id: 0, library: [12, 10, 11, 13], graveyard: [] }, { id: 1 }],
      waiting_for: { type: "Priority" },
    });
  });
});
