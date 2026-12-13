/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

import type { LocalGamePosition, LocalSnapshotPair } from "../src/adapter/types.ts";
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

async function restoreChoice(page: Page, promptState = state, title = "Scry", expectedRows = cards) {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(promptState));
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  // Rendering precedes the authoritative game-and-checkpoint transaction.
  await expect(page.getByText("State restored from import", { exact: true })).toBeVisible();
  await page.keyboard.press("Backquote");
  await expect(page.getByRole("heading", { name: title, exact: true })).toBeVisible();
  for (const card of expectedRows) {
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
  game_number?: number;
  stack: { source_id: number }[];
  players: { id: number; library: number[]; graveyard: number[] }[];
  objects: Record<string, { zone: string }>;
  waiting_for: { type: string };
};
type SavedRecord = SavedView | { state: SavedView };

function savedView(record: SavedRecord): SavedView {
  return "state" in record ? record.state : record;
}

async function readSavedPair(page: Page, seedPriorRing = false) {
  return page.evaluate((seed) => {
    const { promise, resolve, reject } = Promise.withResolvers<{
      gameId: string; game: SavedRecord; ring: SavedRecord[] | undefined;
    }>();
    const meta = JSON.parse(localStorage.getItem("phase-active-game") ?? "null") as { id: string } | null;
    if (!meta) {
      reject(new Error("No active game to inspect"));
      return promise;
    }
    const open = indexedDB.open("phase-game-state");
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      const transaction = db.transaction("phase-game-state", seed ? "readwrite" : "readonly");
      const store = transaction.objectStore("phase-game-state");
      const ringKey = `phase-game-checkpoints:${meta.id}`;
      const game = store.get(`phase-game:${meta.id}`);
      const ring = store.get(ringKey);
      if (seed) game.onsuccess = () => {
        const prior = game.result as SavedRecord | undefined;
        if (prior && "state" in prior) store.put([prior], ringKey);
        else transaction.abort();
      };
      transaction.oncomplete = () => {
        db.close();
        if (!game.result) reject(new Error("Active game's autosave is missing"));
        else resolve({ gameId: meta.id, game: game.result, ring: seed ? [game.result] : ring.result });
      };
      transaction.onabort = () => {
        db.close();
        reject(transaction.error);
      };
    };
    return promise;
  }, seedPriorRing);
}

async function readSavedState(page: Page): Promise<SavedView> {
  return savedView((await readSavedPair(page)).game);
}

interface LibraryCaptureGate {
  position?: LocalGamePosition;
  held: string[];
  captured: SavedRecord[];
  release(): void;
  close(): void;
}

declare global {
  interface Window {
    libraryCaptureGate?: LibraryCaptureGate;
  }
}

async function holdSurveilWorkerCaptures(page: Page) {
  await page.evaluate(() => {
    const original = Worker.prototype.postMessage;
    const pending: (() => void)[] = [];
    const requests = new Map<number, string>();
    const positions = new Set<string>();
    let worker: Worker | undefined;
    let originalOnMessage: Worker["onmessage"] = null;
    let released = false;
    let restored = false;
    const gate: LibraryCaptureGate = {
      held: [],
      captured: [],
      release() {
        released = true;
        for (const send of pending.splice(0)) send();
      },
      close() {
        gate.release();
        Worker.prototype.postMessage = original;
        if (worker?.onmessage === handleReply) worker.onmessage = originalOnMessage;
        delete window.libraryCaptureGate;
      },
    };
    function onReply(event: MessageEvent) {
      const { id, type, data } = event.data;
      const request = requests.get(id);
      requests.delete(id);
      if (type !== "result") return;
      if (request === "restoreState") restored = true;
      if (request === "getSnapshot") {
        const snapshot = data as LocalSnapshotPair | undefined;
        // This listener sees the WASM envelope before the adapter unwraps it.
        const wireState = snapshot?.state;
        const state = wireState && "state" in wireState ? wireState.state : wireState;
        const position = snapshot?.localPosition;
        if (state?.waiting_for?.type === "SurveilChoice"
          && position?.position && position.resumable && position.scope) {
          gate.position ??= position;
          if (position.installation === gate.position.installation) positions.add(position.position);
        }
      }
      if (request === "mutateLocal" && data?.kind === "completed" && data.pair?.kind === "read"
        && gate.position && data.after?.installation === gate.position.installation
        && data.pair.snapshot.localPosition?.position === data.after.position) {
        positions.add(data.after.position);
      }
      if (request === "captureLocalCheckpoint" && data?.kind === "captured"
        && data.context.installation === gate.position?.installation && positions.has(data.context.position)) {
        gate.captured.push(JSON.parse(data.json));
      }
    }
    function handleReply(this: Worker, event: MessageEvent) {
      try {
        onReply(event);
      } finally {
        originalOnMessage?.call(this, event);
      }
    }
    function trackRestore(target: Worker, id: number) {
      worker = target;
      originalOnMessage = target.onmessage;
      // The client can post a follow-up in a microtask before a later listener runs.
      target.onmessage = handleReply;
      requests.set(id, "restoreState");
    }
    Worker.prototype.postMessage = function (
      this: Worker, message: { type: string; id: number; source?: string; stateJson?: string; expectedPosition?: string },
      options?: Transferable[] | StructuredSerializeOptions,
    ) {
      const send = () => Reflect.apply(original, this, [message, options]);
      if (!worker && message.type === "restoreState" && message.source === "external" && message.stateJson) {
        const proposed = JSON.parse(message.stateJson);
        if ((proposed.state ?? proposed).waiting_for?.type === "SurveilChoice") {
          trackRestore(this, message.id);
        }
      } else if (worker === this && restored) {
        requests.set(message.id, message.type);
        if (!released && message.type === "captureLocalCheckpoint" && message.expectedPosition
          && positions.has(message.expectedPosition)) {
          gate.held.push(message.expectedPosition);
          pending.push(send);
          return;
        }
      }
      send();
    };
    window.libraryCaptureGate = gate;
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
  const prior = await readSavedPair(page, true);
  expect(savedView(prior.game).waiting_for.type).toBe("ScryChoice");
  expect(prior.ring).toEqual([prior.game]);
  await holdSurveilWorkerCaptures(page);
  let initial: SavedView;
  try {
    await page.keyboard.press("Backquote");
    await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(surveilState));
    await page.getByRole("button", { name: "Restore", exact: true }).click();
    await expect.poll(() => page.evaluate(() => {
      const gate = window.libraryCaptureGate;
      return gate?.held.length ? gate.position?.gameNumber : undefined;
    }), { timeout: 15_000 }).toBe(savedView(prior.game).game_number ?? 1);
    await expect(page.getByRole("heading", { name: "Surveil", exact: true })).toBeVisible();
    await expect(page.getByText("State restored from import", { exact: true })).toBeHidden();
    expect(await readSavedPair(page)).toEqual(prior);
    await page.evaluate(() => window.libraryCaptureGate!.release());
    await expect(page.getByText("State restored from import", { exact: true })).toBeVisible();
    const saved = await readSavedPair(page);
    expect(saved.gameId).toBe(prior.gameId);
    expect(saved.ring).toEqual([]);
    const captures = await page.evaluate(() => window.libraryCaptureGate!.captured);
    expect(captures).toContainEqual(saved.game);
    initial = savedView(saved.game);
    await page.keyboard.press("Backquote");
  } finally {
    await page.evaluate(() => window.libraryCaptureGate?.close());
  }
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
  await expect(page.getByTestId("bar-mode-chip").filter({ visible: true }))
    .toHaveAccessibleName("Priority control: Full control");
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
    await expect(page.getByTestId("bar-mode-chip").filter({ visible: true }))
      .toHaveAccessibleName("Priority control: Full control");
    await page.getByRole("button", { name: "Confirm", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Scry", exact: true })).toBeHidden();
    await expect.poll(() => readSavedState(page)).toMatchObject({
      players: [{ id: 0, library: [12, 10, 11, 13], graveyard: [] }, { id: 1 }],
      waiting_for: { type: "Priority" },
    });
  });
});

async function dragGrip(page: Page, from: Locator, to: Locator, axis: "x" | "y") {
  await from.scrollIntoViewIfNeeded();
  const [start, destination] = await Promise.all([from.boundingBox(), to.boundingBox()]);
  if (!start || !destination) throw new Error("Reorder grips have no drag geometry");
  const x = start.x + start.width / 2;
  const y = start.y + start.height / 2;
  const target = axis === "x" ? destination.x + destination.width / 2 : destination.y + destination.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  try {
    await page.mouse.move(axis === "x" ? target : x, axis === "y" ? target : y, { steps: 14 });
  } finally {
    await page.mouse.up();
  }
}

test("a trigger grip reorders stack placement and an endpoint move retains keyboard focus", async ({ page }) => {
  const sources = cards.slice(0, 2).map((card) => ({ ...card, zone: "Battlefield" as const }));
  const triggers = sources.map((card, index) => ({
    source_id: card.id, source_name: card.name,
    description: index === 0 ? "Gain 1 life" : "Draw a card",
  }));
  const triggerState = {
    ...state,
    ...gameStateFactory.withPlayers(0, 1).withObjects(...sources)
      .waitingFor({ type: "OrderTriggers", data: { player: 0, triggers } }).build(),
    // Restore immediately after both abilities triggered. WASM owns the
    // pending group and puts the abilities on the stack after Confirm.
    pending_trigger_order: {
      groups: [{
        controller: 0,
        ordered: false,
        triggers: triggers.map(({ source_id, description }, index) => ({
          placement_process: "UnderWay",
          firing: "Ordinary",
          pending: {
            source_id, controller: 0, timestamp: index, description,
            ability: {
              source_id, controller: 0, targets: [],
              effect: index === 0 ? { type: "GainLife" } : {
                type: "Draw", count: { type: "Fixed", value: 1 }, target: { type: "Controller" },
              },
            },
          },
        })),
      }],
    },
  };
  await loadChoice(page);
  await restoreChoice(page, triggerState, "Order Your Triggered Abilities", []);
  await page.keyboard.press("f");
  const first = page.getByRole("listitem").filter({ hasText: "Gain 1 life" });
  const second = page.getByRole("listitem").filter({ hasText: "Draw a card" });
  const down = first.getByRole("button", { name: "Move Island at position 1 later" });
  await tabTo(page, down);
  await page.keyboard.press("ArrowDown");
  await expect(first.getByRole("button", { name: "Move Island at position 2 later" })).toBeDisabled();
  await expect(first).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(down).toBeEnabled();
  await expect(first).toBeFocused();

  const island = first.getByRole("img", { name: "Drag Island at position 1 to reorder" });
  const mountain = second.getByRole("img", { name: "Drag Mountain at position 2 to reorder" });
  await dragGrip(page, mountain, island, "y");
  await expect(second.getByRole("button", { name: "Move Mountain at position 1 earlier" })).toBeDisabled();
  await page.getByRole("button", { name: "Confirm Order" }).click();
  await expect.poll(async () => (await readSavedState(page)).stack.map((entry) => entry.source_id))
    .toEqual([11, 10]);
});

test("a mulligan grip moves the selected cards in the order saved at the library bottom", async ({ page }) => {
  const hand = cards.slice(0, 2).map((card) => ({ ...card, zone: "Hand" as const }));
  const bottomState = {
    ...state,
    ...gameStateFactory.withPlayers({ id: 0, hand: [10, 11], library: [12] }, 1)
      .withObjects(...hand, cards[2])
      .waitingFor({
        type: "MulliganDecision",
        // CR 103.5: the opponent has already kept, so only this player's
        // owed bottom remains. An AI seat still declaring here would act on
        // its own (empty) fixture hand while the prompt is being exercised.
        data: {
          free_first_mulligan: false,
          pending: [
            { player: 0, mulligan_count: 2, phase: { type: "BottomCards", count: 2, then: { type: "Keep" } } },
          ],
        },
      }).build(),
    turn_number: 0,
  };
  await loadChoice(page);
  await restoreChoice(page, bottomState, "Put 2 cards on the bottom", []);
  const prompt = page.getByRole("dialog", { name: "Put 2 cards on the bottom" });
  for (const name of ["Island", "Mountain"]) {
    await prompt.getByRole("button", { name, exact: true }).click();
  }
  const strip = prompt.getByRole("region", { name: "Placement order" });
  await dragGrip(
    page,
    strip.getByRole("img", { name: "Drag Mountain at position 2 to reorder" }),
    strip.getByRole("img", { name: "Drag Island at position 1 to reorder" }),
    "x",
  );
  await expect(strip.getByRole("button", { name: "Move Mountain at position 1 earlier" })).toBeDisabled();
  // Hold the first priority window after the game begins, so auto-pass cannot
  // reach the opponent's draw from its empty fixture library and end the game
  // before the autosave is read.
  await page.keyboard.press("f");
  await expect(page.getByTestId("bar-mode-chip").filter({ visible: true }))
    .toHaveAccessibleName("Priority control: Full control");
  await prompt.getByRole("button", { name: "Confirm Selection" }).click();
  // Both cards go under the existing library in the displayed order.
  await expect.poll(async () => (await readSavedState(page)).players[0].library)
    .toEqual([12, 11, 10]);
});

test.describe("grip-only placement on touch screens", () => {
  test.use({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 844 } });

  test("a native card-face swipe pans movable cards and a grip drag reorders them", async ({ page }) => {
    const digIds = scryCards.map((card) => card.id);
    const digState = {
      ...state,
      ...gameStateFactory.withPlayers({ id: 0, library: digIds }, 1)
        .withObjects(...scryCards)
        .waitingFor({
          type: "DigChoice",
          // An unfiltered dig lists every looked-at card as selectable (the
          // engine writes `selectable_cards` on every DigChoice it parks).
          // Omitting it restores an empty list: a filter that matched nothing.
          data: {
            player: 0, cards: digIds, keep_count: digIds.length, selectable_cards: digIds,
            kept_destination: "Library", rest_destination: "Library",
          },
        }).build(),
    };
    await loadChoice(page, state, "Scry", "large");
    await restoreChoice(page, digState, "Reorder Cards", scryCards);
    const region = page.getByRole("region", { name: "Placement order" });
    const first = region.getByRole("group", { name: "Island", exact: true });
    const scroller = first.locator("../..");
    const arrangement = () => region.getByRole("group").evaluateAll((rows) =>
      rows.map((row) => row.getAttribute("aria-label")));
    await expect(first.getByRole("button", { name: "Move Island at position 1 later" })).toBeEnabled();
    // Card art is not served here, so the face is the art-fallback tile. Its
    // `img` role sits on the name line alone, which is too short to swipe from.
    const face = first.getByTestId("card-art-fallback");
    await expect(face.getByRole("img", { name: "Island", exact: true })).toBeVisible();
    const [card, strip] = await Promise.all([face.boundingBox(), scroller.boundingBox()]);
    if (!card || !strip) throw new Error("Placement strip has no touch geometry");
    const x = Math.min(card.x + card.width - 10, strip.x + strip.width - 10);
    const y = card.y + 24;
    const offset = () => scroller.evaluate((element) => element.scrollLeft);
    const start = await offset();
    const touch = await page.context().newCDPSession(page);
    async function swipe(x: number, y: number, endX: number) {
      await touch.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
      try {
        for (let step = 1; step <= 12; step++) {
          await touch.send("Input.dispatchTouchEvent", {
            type: "touchMove", touchPoints: [{ x: x + (endX - x) * step / 12, y }],
          });
          await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
        }
      } finally {
        await touch.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      }
    }
    try {
      expect(await face.evaluate((image, point) => image.contains(document.elementFromPoint(point.x, point.y)), { x, y })).toBe(true);
      await swipe(x, y, strip.x + 8);
      await expect.poll(offset).toBeGreaterThan(start + 20);
      expect(await arrangement()).toEqual(["Island", "Mountain", "Forest", "Plains"]);

      const forest = region.getByRole("img", { name: "Drag Forest at position 3 to reorder" });
      const plains = region.getByRole("img", { name: "Drag Plains at position 4 to reorder" });
      await forest.scrollIntoViewIfNeeded();
      await plains.scrollIntoViewIfNeeded();
      const [from, to] = await Promise.all([plains.boundingBox(), forest.boundingBox()]);
      if (!from || !to) throw new Error("Placement grips have no touch geometry");
      await swipe(from.x + from.width / 2, from.y + from.height / 2, to.x + to.width / 2);
      await expect.poll(arrangement).toEqual(["Island", "Mountain", "Plains", "Forest"]);
    } finally {
      await touch.detach();
    }
    await page.keyboard.press("f");
    await expect(page.getByTestId("bar-mode-chip").filter({ visible: true }))
      .toHaveAccessibleName("Priority control: Full control");
    await page.getByRole("button", { name: "Confirm Order (4/4)", exact: true }).tap();
    await expect(page.getByRole("heading", { name: "Reorder Cards", exact: true })).toBeHidden();
    // The kept cards go back on top in the displayed order, first card topmost.
    await expect.poll(() => readSavedState(page)).toMatchObject({
      players: [{ id: 0, library: [10, 11, 13, 12] }, { id: 1 }],
      waiting_for: { type: "Priority" },
    });
  });
});
