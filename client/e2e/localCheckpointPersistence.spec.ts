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
// Standard mode can otherwise pass an empty main phase before the test has
// observed its save. A legal land play keeps priority with the human.
const land = gameObjectFactory.land().inHand().ownedBy(0).named("Plains").withId(13).params({
  card_id: 4, card_types: { supertypes: ["Basic"], subtypes: ["Plains"] },
}).build();
const state = {
  ...fixture.data.state,
  ...gameStateFactory.withPlayers({ id: 0, library, hand: [land.id] }, 1).withObjects(...cards, land)
    .waitingFor({ type: "ScryChoice", data: { player: 0, cards: library } }).build(),
};
const database = Object.fromEntries([...cards, land].map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

declare global {
  interface Window {
    checkpointProbe: {
      key: string | null; starting: boolean; captures: string[]; parses: number; puts: number; resumed?: unknown; resumeCapture?: string;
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
          if (data.type === "result" && data.data?.persistence?.kind === "captured") {
            probe.resumeCapture = data.data.persistence.captured.json;
          }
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

test("ordinary saves avoid main-thread parsing and puts and reload the last committed position", { tag: "@smoke" }, async ({ page }) => {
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

async function pauseBeforeTransaction(page: Page) {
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
  const other = await page.context().newPage();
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
  return { key, other, completed };
}

async function releaseSave(other: Page) {
  await other.evaluate(() => {
    const channel = new BroadcastChannel("checkpoint-test");
    channel.postMessage("release");
    channel.close();
  });
}

async function standardCapture(page: Page) {
  // Resume can still be syncing the earlier Full Control preference when
  // the board appears. Wait for the requested change before reading it back.
  await expect.poll(() => page.evaluate(() => {
    const json = window.checkpointProbe.captures.at(-1);
    return json && (JSON.parse(json).state.priority_passing_modes?.[0] ?? "Standard");
  })).toBe("Standard");
  return JSON.parse(await page.evaluate(() => window.checkpointProbe.captures.at(-1)!));
}

test("another tab resumes the completed checkpoint and keeps its next save through reload", async ({ page }) => {
  const { key, other, completed } = await pauseBeforeTransaction(page);
  await releaseSave(other);
  await expect.poll(() => other.evaluate(() => window.checkpointProbe.resumed)).toEqual(completed);
  await expect(other.getByTestId("player-area-0")).toBeVisible();
  await expect(other.getByRole("heading", { name: "Scry", exact: true })).toBeHidden();

  await other.evaluate((key) => { window.checkpointProbe.key = key; }, key);
  await other.keyboard.press("f");
  const next = await standardCapture(other);
  expect(next.state.priority_passing_modes?.[0] ?? "Standard").toBe("Standard");
  expect(next).not.toEqual(completed);
  expect(next.state.turn_number).toBe(completed.state.turn_number);
  expect(next.state.active_player).toBe(0);
  expect(next.state.waiting_for).toEqual(completed.state.waiting_for);
  await expect.poll(() => readSave(other, key)).toEqual(next);
  await other.reload();
  await expect(other.getByTestId("player-area-0")).toBeVisible();
  expect(await other.evaluate(() => window.checkpointProbe.resumed)).toEqual(next);
  const restored = JSON.parse(await other.evaluate(() => window.checkpointProbe.resumeCapture!));
  expect(restored.state.interaction_session_id).not.toEqual(next.state.interaction_session_id);
  // Preference sync may supersede the initial resume write with another
  // capture of the same session. Neither can be the pre-reload record.
  await expect.poll(() => readSave(other, key)).toMatchObject({
    state: { interaction_session_id: restored.state.interaction_session_id },
  });
  const stored = await readSave(other, key) as typeof next;
  expect(stored.state.waiting_for).toEqual(next.state.waiting_for);
  expect(stored.state.players).toEqual(next.state.players);
  expect(stored.state.priority_passing_modes?.[0] ?? "Standard").toBe("Standard");
});

test("a silent writer cannot block another tab or overwrite its later checkpoint", async ({ page }) => {
  const { key, other } = await pauseBeforeTransaction(page);
  const prior = await readSave(page, key);
  // Never release A's handler while it owns the lock. Its deadline must
  // terminate that worker and let B resume the last committed Scry prompt.
  await expect.poll(() => other.evaluate(() => window.checkpointProbe.resumed), { timeout: 40_000 }).toEqual(prior);
  await expect(other.getByRole("heading", { name: "Scry", exact: true })).toBeVisible();
  expect(page.workers().some((worker) => worker.url().includes("gamePersistenceWorker"))).toBe(false);
  await other.evaluate((key) => { window.checkpointProbe.key = key; }, key);
  await other.keyboard.press("f");
  const later = await standardCapture(other);
  expect(later.state.waiting_for.type).toBe("ScryChoice");
  expect(later.state.priority_passing_modes?.[0] ?? "Standard").toBe("Standard");
  await expect.poll(() => readSave(other, key)).toEqual(later);
  await releaseSave(other);
  await other.reload();
  await expect(other.getByRole("heading", { name: "Scry", exact: true })).toBeVisible();
  expect(await other.evaluate(() => window.checkpointProbe.resumed)).toEqual(later);
});

test("a refused checkpoint lock preserves Resume Game for the next successful validation", async ({ page }) => {
  const { key } = await warmSave(page);
  const pointer = await page.evaluate(() => localStorage.getItem("phase-active-game"));
  expect(pointer).toBeTruthy();
  const menu = await page.context().newPage();
  await menu.addInitScript((key) => {
    const request = navigator.locks.request.bind(navigator.locks);
    navigator.locks.request = new Proxy(request, {
      apply(target, receiver, args) {
        if (args[0] === key && !document.body.dataset.lockRefused) {
          document.body.dataset.lockRefused = "true";
          return Promise.reject(new DOMException("Lock unavailable", "SecurityError"));
        }
        return Reflect.apply(target, receiver, args);
      },
    });
  }, key);
  await instrument(menu);
  await expect(menu.locator("body")).toHaveAttribute("data-lock-refused", "true");
  expect(await menu.evaluate(() => localStorage.getItem("phase-active-game"))).toBe(pointer);
  await menu.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(menu.getByRole("button", { name: /Resume Game/ })).toBeVisible();
});

for (const refusals of [1, 2]) {
  test(`concede survives ${refusals} refused cleanup requests and Back`, async ({ page }) => {
    const { key } = await warmSave(page);
    const gameUrl = page.url();
    await page.getByRole("button", { name: "Confirm", exact: true }).click();
    await expect.poll(() => readSave(page, key)).toMatchObject({ state: { waiting_for: { type: "Priority" } } });
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.evaluate(({ key, refusals }) => {
      window.checkpointProbe.resumed = undefined;
      navigator.locks.request = new Proxy(navigator.locks.request, {
        apply(request, receiver, args) {
          if (args[0] === key && args[1]?.mode === "exclusive") {
            const count = Number(document.body.dataset.cleanupRefused ?? 0);
            if (count < refusals) {
              document.body.dataset.cleanupRefused = String(count + 1);
              return Promise.reject(new DOMException("Cleanup lock refused", "SecurityError"));
            }
            const grant = args[2];
            args[2] = (lock: Lock) => {
              document.body.dataset.cleanupGranted = "true";
              return grant(lock);
            };
          }
          return Reflect.apply(request, receiver, args);
        },
      });
    }, { key, refusals });
    await page.getByRole("button", { name: "Concede", exact: true }).click();
    if (refusals === 2) {
      await expect(page.locator("body")).toHaveAttribute("data-cleanup-refused", "2");
      await expect(page).toHaveURL(gameUrl);
      expect(await readSave(page, key)).toBeDefined();
      const leave = page.getByRole("button", { name: "Return to Menu", exact: true });
      await expect(leave).toBeVisible();
      await leave.click();
    }
    await expect(page).toHaveURL(new URL("/", gameUrl).href);
    await expect(page.locator("body")).toHaveAttribute("data-cleanup-refused", String(refusals));
    expect(await readSave(page, key)).toBeUndefined();
    await expect(page.locator("body")).toHaveAttribute("data-cleanup-granted", "true");
    await page.evaluate(() => window.addEventListener("popstate", () => {
      document.body.dataset.backUrl = location.href;
    }, { once: true }));
    await page.goBack();
    await expect(page.locator("body")).toHaveAttribute("data-back-url", gameUrl);
    await expect(page.getByRole("button", { name: "Load Game State", exact: true })).toBeVisible();
    expect(await page.evaluate(() => window.checkpointProbe.resumed)).toBeUndefined();
    expect(await readSave(page, key)).toBeUndefined();
  });
}

async function holdLock(holder: Page, key: string, mode: LockMode) {
  // A same-origin document without menu storage listeners holds only the reader.
  await holder.route("**/checkpoint-holder", (route) => route.fulfill({ contentType: "text/html", body: "<title>Reader</title>" }));
  await holder.goto("/checkpoint-holder");
  await holder.evaluate(({ key, mode }) => new Promise<void>((resolve) => {
    void navigator.locks.request(key, { mode }, () => new Promise<void>((release) => {
      window.addEventListener("release-reader", () => release(), { once: true });
      resolve();
    }));
  }), { key, mode });
}

async function refuseLocalMarker(page: Page) {
  await page.evaluate(() => {
    const set = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) {
      if (this === localStorage && key.startsWith("phase-conceded:")) {
        document.body.dataset.quotaRefused = "true";
        throw new DOMException("Quota full", "QuotaExceededError");
      }
      set.call(this, key, value);
    };
  });
}

test("reload cannot reopen a queued concession when local storage is full", async ({ page, context }) => {
  const { key } = await warmSave(page);
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect.poll(() => readSave(page, key)).toMatchObject({ state: { waiting_for: { type: "Priority" } } });
  const holder = await context.newPage();
  await holdLock(holder, key, "shared");
  await refuseLocalMarker(page);
  const waitingWriter = () => holder.evaluate(async (key) =>
    (await navigator.locks.query()).pending?.find((lock) => lock.name === key && lock.mode === "exclusive")?.clientId, key);
  try {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Concede", exact: true }).click();
    await expect.poll(waitingWriter).toBeTruthy();
    await expect(page.locator("body")).toHaveAttribute("data-quota-refused", "true");
    const oldWriter = await waitingWriter();
    expect(await readSave(page, key)).toBeDefined();
    await page.reload();
    await expect.poll(async () => {
      const writer = await waitingWriter();
      return Boolean((writer && writer !== oldWriter) || await page.evaluate(() => window.checkpointProbe.resumed));
    }).toBe(true);
  } finally {
    await holder.evaluate(() => window.dispatchEvent(new Event("release-reader")));
  }
  await expect.poll(() => readSave(holder, key)).toBeUndefined();
  expect(await page.evaluate(() => window.checkpointProbe.resumed)).toBeUndefined();
});

test("a resume queued before concession never sends the discarded checkpoint to the engine", async ({ page, context }) => {
  const { key } = await warmSave(page);
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect.poll(() => readSave(page, key)).toMatchObject({ state: { waiting_for: { type: "Priority" } } });
  const other = await context.newPage();
  await instrument(other);
  const resume = other.getByRole("button", { name: /Resume Game/ });
  await expect(resume).toBeVisible();
  const holder = await context.newPage();
  await holdLock(holder, key, "exclusive");
  await refuseLocalMarker(page);
  const queued = () => holder.evaluate(async (key) =>
    (await navigator.locks.query()).pending?.filter((lock) => lock.name === key).map((lock) => lock.mode), key);
  try {
    await resume.click();
    await expect.poll(queued).toEqual(["shared"]);
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Concede", exact: true }).click();
    await expect.poll(queued).toEqual(["shared", "exclusive"]);
    await expect(page.locator("body")).toHaveAttribute("data-quota-refused", "true");
  } finally {
    await holder.evaluate(() => window.dispatchEvent(new Event("release-reader")));
  }
  await expect(other.getByRole("button", { name: "Load Game State", exact: true })).toBeVisible();
  expect(await other.evaluate(() => window.checkpointProbe.resumed)).toBeUndefined();
  await expect.poll(() => readSave(holder, key)).toBeUndefined();
});

test("a sibling autosave queued behind concession cannot recreate the game", async ({ page, context }) => {
  const { key } = await warmSave(page);
  const other = await context.newPage();
  await instrument(other);
  await other.getByRole("button", { name: /Resume Game/ }).click();
  await other.getByRole("button", { name: "Confirm", exact: true }).click();
  await expect.poll(() => readSave(other, key)).toMatchObject({ state: { waiting_for: { type: "Priority" } } });
  const holder = await context.newPage();
  await holdLock(holder, key, "shared");
  const writers = () => holder.evaluate(async (key) => {
    const { held, pending } = await navigator.locks.query();
    return [...held ?? [], ...pending ?? []].filter((lock) => lock.name === key && lock.mode === "exclusive").length;
  }, key);
  try {
    await other.getByRole("button", { name: "Game menu", exact: true }).click();
    await other.getByRole("button", { name: "Concede", exact: true }).click();
    await expect.poll(writers).toBe(1);
    // The first tab still has Scry open and its ordinary worker is warmed.
    await page.getByRole("button", { name: "Confirm", exact: true }).click();
    await expect.poll(writers).toBe(2);
  } finally {
    await holder.evaluate(() => window.dispatchEvent(new Event("release-reader")));
  }
  await expect.poll(writers).toBe(0);
  await expect.poll(() => readSave(holder, key)).toBeUndefined();
});
