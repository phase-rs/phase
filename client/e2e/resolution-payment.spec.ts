/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { strFromU8, unzipSync } from "fflate";
import type { TrustedGameStateEnvelope } from "../src/adapter/types";

const guest = "Alex\u202e";

async function loadPayment(page: Page, name: string, narrow: boolean, de: boolean, player = guest) {
  const checkpoint = readFileSync(new URL(`./resolution-${name}.state.json`, import.meta.url), "utf8")
    .replaceAll(guest, player);
  const before: TrustedGameStateEnvelope = JSON.parse(checkpoint);
  const objects = Object.values(before.state.objects);
  const names = objects.filter(o => o.name !== player).map(o => o.name.toLowerCase());
  const cards = Object.fromEntries([...new Set(names)].map(key => {
    const file = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
    const line = readFileSync(file, "utf8").split("\n").find(row => row.startsWith(`{"key":${JSON.stringify(key)},`));
    return [key, JSON.parse(line!).card];
  }));
  if (name === "Delegated") {
    // The synthetic commander supplies the seat name in a loaded AI game.
    expect(objects.find(o => o.owner === 1 && o.is_commander)?.name).toBe(player);
  }
  await page.setViewportSize(narrow ? { width: 740, height: 360 } : { width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", route => route.fulfill({ json: cards }));
  await page.route("**/scryfall-*.json", route => route.fulfill({ json: {} }));
  await page.addInitScript(language => {
    Object.defineProperty(window, "showSaveFilePicker", { value: undefined });
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language, nativeEngineEnabled: false, animationSpeedMultiplier: 0, priorityPassingMode: "Standard",
    } }));
  }, de ? "de" : "en");
  await page.goto("/");
  await page.getByRole("button", { name: de ? "Spielzustand laden" : "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(checkpoint);
  await page.getByRole("button", { name: de ? "Laden" : "Load", exact: true }).click();
  return before;
}

test("delegated payment keeps the guest and price in visual sentence order", async ({ page }) => {
  test.setTimeout(100_000);
  await loadPayment(page, "Delegated", false, false);
  const dialog = page.getByRole("dialog").filter({ has: page.locator('[aria-current="step"]') });
  await expect(dialog).toBeVisible({ timeout: 60_000 });
  const question = ["Have", guest, "pay", "{2}", "to draw a card?"];
  for (const [label, expected] of [
    [dialog.getByRole("heading", { level: 2 }), question],
    [dialog.locator('[aria-current="step"]'), question],
    [dialog.getByRole("button").filter({ hasText: "pay" }), [...question.slice(0, -1), "to draw a card"]],
    [dialog.getByRole("button").filter({ hasText: "decline" }), ["Have", guest, "decline"]],
  ] as const) {
    await expect(label).toContainText(guest);
    await expect(label.locator("img")).toHaveCount(expected.some(part => part === "{2}") ? 1 : 0);
    const parts = await label.evaluate(async root => {
      await document.fonts.ready;
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
      const parts = [];
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const range = document.createRange();
        let text;
        if (node instanceof HTMLImageElement) {
          range.selectNode(node);
          text = `{${node.alt}}`;
        } else if (node instanceof Text && node.data.trim()) {
          text = node.data.trim();
          const start = node.data.indexOf(text);
          range.setStart(node, start);
          range.setEnd(node, start + text.length);
        } else continue;
        const rects = Array.from(range.getClientRects()).filter(r => r.width > 0);
        if (!rects.length) throw new Error(`No visible range for ${text}`);
        const [first, last] = [rects[0], rects[rects.length - 1]];
        parts.push({ text, left: first.left, top: first.top, right: last.right, bottom: last.bottom });
      }
      return parts;
    });
    expect(parts.map(part => part.text)).toEqual(expected);
    // Each part starts to the right of the one before it, or on a later line.
    for (const [i, part] of parts.slice(1).entries()) {
      expect(parts[i].right <= part.left + 0.5 || parts[i].bottom <= part.top + 0.5, part.text).toBe(true);
    }
  }
});

// The joined emoji are one character to the browser, so no line can break inside them.
const longest = [["W".repeat(128), `${"W".repeat(64)}…`], ["😀\u200d".repeat(31) + "😀", "😀\u200d".repeat(31) + "😀"]] as const;
for (const [i, [name, shown]] of longest.entries()) for (const narrow of [false, true]) test(`payer name ${i} stays inside its own labels narrow=${narrow}`, async ({ page }) => {
  test.setTimeout(100_000);
  await loadPayment(page, "Delegated", narrow, false, name);
  const dialog = page.getByRole("dialog").filter({ has: page.locator('[aria-current="step"]') });
  await expect(dialog).toBeVisible({ timeout: 60_000 });
  const pay = dialog.getByRole("button").filter({ hasText: "pay" });
  const decline = dialog.getByRole("button").filter({ hasText: "decline" });
  for (const [label, end] of [
    [dialog.getByRole("heading", { level: 2 }), "?"], [dialog.locator('[aria-current="step"]'), "?"],
    [pay, " to draw a card"], [decline, " decline"],
  ] as const) {
    await label.scrollIntoViewIfNeeded();
    await expect(label.locator("bdi")).toHaveText(shown);
    expect(await label.evaluate((root, end) => {
      const box = root.getBoundingClientRect();
      // A short screen scrolls the dialog, so only its width can cut a label off.
      const dialog = root.closest("[role=dialog]")!.getBoundingClientRect();
      const inside = (r: DOMRect) => r.left >= Math.max(box.left, dialog.left) - 0.5
        && r.right <= Math.min(box.right, dialog.right) + 0.5 && r.top >= box.top - 0.5 && r.bottom <= box.bottom + 0.5;
      const name = root.querySelector("bdi")!;
      const rects = [name.getBoundingClientRect(), ...Array.from(root.querySelectorAll("img"), img => img.getBoundingClientRect())];
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (name.contains(node)) continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        rects.push(...Array.from(range.getClientRects()));
      }
      return { inside: rects.every(inside), end: root.textContent!.endsWith(end), clipped: getComputedStyle(name).overflowX };
    }, end), end).toEqual({ inside: true, end: true, clipped: "clip" });
  }
  const [a, b] = [await pay.boundingBox(), await decline.boundingBox()];
  expect(a!.x + a!.width <= b!.x || a!.y + a!.height <= b!.y).toBe(true);
});

for (const name of ["Dawn", "Vault", "TitheLocal"]) for (const narrow of [false, true]) for (const accept of [false, true]) {
  test(`resolution payment ${name} narrow=${narrow} pay=${accept}`, async ({ page }) => {
    test.setTimeout(100_000);
    const vault = name === "Vault";
    const dawn = name === "Dawn";
    const de = name === "TitheLocal" && narrow;
    const before = await loadPayment(page, name, narrow, de);
    const amount = vault ? "4" : "2";
    const dialog = page.getByRole("dialog").filter({ has: page.locator('[aria-current="step"]') });
    await expect(dialog).toBeVisible({ timeout: 60_000 });
    const heading = dialog.getByRole("heading", { level: 2 });
    const pay = dawn ? "Pay 2 to draw a card" : vault ? "Pay 4 to untap Mana Vault" : de ? "2 bezahlen" : "Pay 2";
    // A loaded AI game names the opponent after a random planeswalker.
    const decline = dawn || vault ? "Don't pay" : de
      ? /^\S.* einen Schatzspielstein erzeugen lassen$/ : /^Let \S.* create a Treasure token$/;
    const step = dialog.locator('[aria-current="step"]');
    for (const node of [heading, step]) {
      await expect(node.getByRole("img", { name: amount, exact: true })).toHaveCount(1);
      expect(await node.evaluate(el => {
        const copy = el.cloneNode(true) as Element;
        copy.querySelectorAll("img").forEach(img => img.replaceWith(img.alt));
        return copy.textContent?.trim();
      })).toBe(pay + "?");
    }
    const body = dawn ? "Whenever you gain life" : vault ? "untap Mana Vault" : "Whenever an opponent draws a card";
    await expect(dialog.locator("p").filter({ hasText: body })).toHaveCount(1);
    const yes = dialog.getByRole("button", { name: pay, exact: true });
    const no = dialog.getByRole("button", { name: decline, exact: true });
    for (const node of [heading, step, yes, no]) {
      await expect(node).toBeVisible();
      await expect(node).not.toBeFocused();
      expect(await node.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    }
    const remember = dialog.getByRole("checkbox").first();
    await remember.check();
    await expect(dialog.getByRole("button", { name: de ? "Immer annehmen" : "Always accept" })).toBeVisible();
    await expect(dialog.getByRole("button", { name: de ? "Immer ablehnen" : "Always decline" })).toBeVisible();
    await remember.uncheck();
    await expect(yes).toBeVisible();
    await expect(no).toBeVisible();
    await (accept ? yes : no).click();
    await expect(dialog).toHaveCount(0);
    const download = page.waitForEvent("download");
    await page.keyboard.press("Control+d");
    const [save] = Object.values(unzipSync(readFileSync(await (await download).path())));
    const { state }: TrustedGameStateEnvelope = JSON.parse(strFromU8(save));
    expect(state.phase).toBe(before.state.phase);
    const field = state.battlefield.map(id => state.objects[id]);
    const lands = before.state.battlefield.filter(id => ["Plains", "Island"].includes(before.state.objects[id].name));
    const spent = lands.filter(id => before.state.objects[id].tapped);
    expect(spent.map(id => before.state.objects[id].name)).toEqual(dawn ? ["Plains", "Plains"] : vault ? [] : ["Island"]);
    expect(lands.length - spent.length).toBe(Number(amount));
    expect(lands.filter(id => state.objects[id].tapped)).toEqual(accept ? lands : spent);
    if (vault) {
      const id = before.state.battlefield.find(id => before.state.objects[id].name === "Mana Vault")!;
      expect(before.state.objects[id].tapped).toBe(true);
      expect(state.objects[id].tapped).toBe(!accept);
    } else if (dawn) {
      const [next] = before.state.players[0].library;
      expect(state.players[0].hand).toEqual(accept ? [...before.state.players[0].hand, next] : before.state.players[0].hand);
      expect(state.players[0].library).toEqual(before.state.players[0].library.slice(accept ? 1 : 0));
    } else {
      expect(field.filter(o => o.name === "Treasure Token").map(o => o.controller)).toEqual(accept ? [] : [1]);
    }
    for (const o of field.filter(o => ["Dawn of Hope", "Mana Vault", "Treasure Token"].includes(o.name))) {
      await expect(page.locator(`[data-battlefield-row] [data-object-id="${o.id}"]`)).toBeVisible();
    }
  });
}
