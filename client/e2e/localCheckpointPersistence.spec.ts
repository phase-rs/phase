/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

const fixture = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const cards = ["Island", "Mountain", "Forest"].map((name, index) =>
  gameObjectFactory.land().inLibrary().ownedBy(0).named(name).withId(10 + index).params({
    card_id: index + 1, card_types: { supertypes: ["Basic"], subtypes: [name] },
  }).build());
const library = cards.map((card) => card.id);
const state = {
  ...fixture.data.state,
  ...gameStateFactory.withPlayers({ id: 0, library }, 1).withObjects(...cards)
    .waitingFor({ type: "ScryChoice", data: { player: 0, cards: library } }).build(),
};
const database = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

declare global {
  interface Window {
    checkpointProbe: {
      key: string | null; starting: boolean; captures: string[]; parses: number; puts: number; resumed?: unknown;
    };
  }
}

async function readSave(page: Page, key: string) {
  return page.evaluate((key) => {
    const { promise, resolve, reject } = Promise.withResolvers<unknown>();
    const open = indexedDB.open("phase-game-state");
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      const request = db.transaction("phase-game-state").objectStore("phase-game-state").get(key);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
      db.close();
    };
    return promise;
  }, key);
}

async function instrument(page: Page) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    if (!localStorage.getItem("phase-preferences")) localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41, state: { language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0 },
    }));
    const probe: Window["checkpointProbe"] = { key: null, starting: false, captures: [], parses: 0, puts: 0 };
    window.checkpointProbe = probe;
    const parse = JSON.parse;
    JSON.parse = (text, reviver) => {
      if (probe.captures.includes(text)) probe.parses++;
      return parse(text, reviver);
    };
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (value, key) {
      if (key === probe.key) probe.puts++;
      return put.call(this, value, key);
    };
    // Observe capture strings before the adapter's message listener can decode them.
    window.Worker = class extends Worker {
      constructor(...args: ConstructorParameters<typeof Worker>) {
        super(...args);
        const writer = String(args[0]).includes("gamePersistenceWorker");
        if (writer) probe.starting = true;
        this.addEventListener("message", ({ data }) => {
          if (writer && data.type === "ready") probe.starting = false;
          if (probe.key && data.type === "result" && data.data?.kind === "captured") {
            probe.captures.push(data.data.json);
          }
        });
      }
    };
    const send = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (
      this: Worker, message: { type?: string; stateJson?: string }, options?: Transferable[] | StructuredSerializeOptions,
    ) {
      if (message?.type === "resumeLocalGame" && message.stateJson) probe.resumed = parse(message.stateJson);
      Reflect.apply(send, this, [message, options]);
    };
  });
  await page.goto("/");
}

async function warmSave(page: Page) {
  await instrument(page);
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const scry = page.getByRole("heading", { name: "Scry", exact: true });
  await expect(scry).toBeVisible();
  const key = `phase-game:${new URL(page.url()).pathname.split("/").at(-1)}`;

  // Warm the writer with a real preference change while Scry holds the game still.
  await page.keyboard.press("f");
  await expect.poll(() => readSave(page, key)).toMatchObject({ state: { priority_passing_modes: { 0: "FullControl" } } });
  await expect.poll(() => page.evaluate(() => window.checkpointProbe.starting)).toBe(false);
  await page.evaluate((key) => { window.checkpointProbe.key = key; }, key);

  return { key, scry };
}

test("ordinary saves avoid main-thread parsing and puts and reload the last committed position", async ({ page }) => {
  const { key, scry } = await warmSave(page);
  let last;
  for (const step of [1, 2, 3]) {
    if (step < 3) await page.keyboard.press("f");
    else await page.getByRole("button", { name: "Confirm", exact: true }).click();
    await expect.poll(() => page.evaluate(() => window.checkpointProbe.captures.length)).toBe(step);
    last = JSON.parse(await page.evaluate(() => window.checkpointProbe.captures.at(-1)!));
    expect(last.state.priority_passing_modes?.[0] ?? "Standard").toBe(step === 1 ? "Standard" : "FullControl");
    expect(last.state.waiting_for.type).toBe(step === 3 ? "Priority" : "ScryChoice");
    await expect.poll(() => readSave(page, key)).toEqual(last);
  }
  expect(await page.evaluate(() => window.checkpointProbe)).toMatchObject({ parses: 0, puts: 0 });
  await page.reload();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expect(scry).toBeHidden();
  expect(await page.evaluate(() => window.checkpointProbe.resumed)).toEqual(last);
});

test("another tab resumes the completed checkpoint and keeps its next save through reload", async ({ page, context }) => {
  // Pause delivery inside the real worker before its handler opens a transaction.
  await page.route("**/*gamePersistenceWorker*.js", async (route) => {
    const response = await route.fetch();
    const pause = `
      const channel = new BroadcastChannel("checkpoint-test");
      let held;
      self.addEventListener("message", function pause(event) {
        if (event.data.json && JSON.parse(event.data.json).state.waiting_for.type === "Priority") {
          self.removeEventListener("message", pause);
          event.stopImmediatePropagation();
          held = event.data;
          channel.postMessage("held");
        }
      });
      channel.onmessage = () => self.onmessage({ data: held });
    `;
    await route.fulfill({ response, body: pause + await response.text() });
  });
  const { key } = await warmSave(page);
  const other = await context.newPage();
  await instrument(other);
  const resume = other.getByRole("button", { name: /Resume Game/ });
  await expect(resume).toBeVisible();
  await page.evaluate(() => {
    const channel = new BroadcastChannel("checkpoint-test");
    channel.onmessage = () => { document.body.dataset.saveHeld = "true"; };
  });
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect(page.locator("body")).toHaveAttribute("data-save-held", "true");
  const completed = JSON.parse(await page.evaluate(() => window.checkpointProbe.captures.at(-1)!));
  expect(completed.state.waiting_for.type).toBe("Priority");
  await expect.poll(() => readSave(page, key)).toMatchObject({ state: { waiting_for: { type: "ScryChoice" } } });
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Main Menu", exact: true }).click();

  await resume.click();
  // Wait for the provider read to queue, or for a stale resume on the broken path.
  await expect.poll(() => other.evaluate(async (key) => {
    const { held, pending } = await navigator.locks.query();
    const writer = held?.find((lock) => lock.name === key);
    return !!window.checkpointProbe.resumed || pending?.some((lock) => lock.name === key && lock.clientId !== writer?.clientId);
  }, key)).toBe(true);
  await other.evaluate(() => {
    const channel = new BroadcastChannel("checkpoint-test");
    channel.postMessage("release");
    channel.close();
  });
  await expect.poll(() => other.evaluate(() => window.checkpointProbe.resumed)).toEqual(completed);
  await expect(other.getByTestId("player-area-0")).toBeVisible();
  await expect(other.getByRole("heading", { name: "Scry", exact: true })).toBeHidden();

  await other.evaluate((key) => { window.checkpointProbe.key = key; }, key);
  await other.keyboard.press("f");
  await expect.poll(() => other.evaluate(() => window.checkpointProbe.captures.length)).toBeGreaterThan(0);
  const next = JSON.parse(await other.evaluate(() => window.checkpointProbe.captures.at(-1)!));
  expect(next.state.priority_passing_modes?.[0] ?? "Standard").toBe("Standard");
  expect(next).not.toEqual(completed);
  await expect.poll(() => readSave(other, key)).toEqual(next);
  await other.reload();
  await expect(other.getByTestId("player-area-0")).toBeVisible();
  expect(await other.evaluate(() => window.checkpointProbe.resumed)).toEqual(next);
  // Resume re-saves with fresh interaction IDs. Its gameplay must still match.
  const stored = await readSave(other, key) as typeof next;
  expect(stored.state.waiting_for).toEqual(next.state.waiting_for);
  expect(stored.state.players).toEqual(next.state.players);
  expect(stored.state.priority_passing_modes?.[0] ?? "Standard").toBe("Standard");
});
