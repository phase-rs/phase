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
  const question = ["Have", guest, "pay", "{2}", "?"];
  for (const [label, expected] of [
    [dialog.getByRole("heading", { level: 2 }), question],
    [dialog.locator('[aria-current="step"]'), question],
    [dialog.getByRole("button").filter({ hasText: "pay" }), question.slice(0, -1)],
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
        parts.push({ text, left: Math.min(...rects.map(r => r.left)), right: Math.max(...rects.map(r => r.right)),
          top: Math.min(...rects.map(r => r.top)), bottom: Math.max(...rects.map(r => r.bottom)) });
      }
      return parts;
    });
    expect(parts.map(part => part.text)).toEqual(expected);
    expect(Math.max(...parts.map(p => p.top))).toBeLessThan(Math.min(...parts.map(p => p.bottom)));
    for (const [i, part] of parts.slice(1).entries()) {
      expect(parts[i].right, part.text).toBeLessThanOrEqual(part.left + 0.5);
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
    [pay, "pay "], [decline, " decline"],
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

for (const name of ["Vault", "TitheLocal"]) for (const narrow of [false, true]) for (const accept of [false, true]) {
  test(`resolution payment ${name} narrow=${narrow} pay=${accept}`, async ({ page }) => {
    test.setTimeout(100_000);
    const vault = name === "Vault";
    const de = !vault && narrow;
    const before = await loadPayment(page, name, narrow, de);
    const amount = vault ? "4" : "2";
    const dialog = page.getByRole("dialog").filter({ has: page.locator('[aria-current="step"]') });
    await expect(dialog).toBeVisible({ timeout: 60_000 });
    const heading = dialog.getByRole("heading", { level: 2 });
    await expect(heading).toHaveText(de ? /bezahlen\?/ : /Pay .*\?/);
    for (const node of [heading, dialog.locator('[aria-current="step"]')]) {
      await expect(node.getByRole("img", { name: amount })).toHaveCount(1);
    }
    await expect(dialog.locator("p").filter({ hasText: vault ? "untap Mana Vault" : "Whenever an opponent draws a card" })).toHaveCount(1);
    const yes = dialog.getByRole("button", { name: de ? /^2 bezahlen$/ : /^Pay [24]$/ });
    const no = dialog.getByRole("button", { name: de ? "Nicht bezahlen" : "Don't pay" });
    for (const node of [heading, yes, no]) {
      await expect(node).toBeVisible();
      await expect(node).not.toBeFocused();
      expect(await node.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    }
    if (!vault) {
      const remember = dialog.getByRole("checkbox").first();
      await remember.check();
      await expect(dialog.getByRole("button", { name: de ? "Immer annehmen" : "Always accept" })).toBeVisible();
      await remember.uncheck();
    }
    await (accept ? yes : no).click();
    await expect(dialog).toHaveCount(0);
    const download = page.waitForEvent("download");
    await page.keyboard.press("Control+d");
    const [save] = Object.values(unzipSync(readFileSync(await (await download).path())));
    const { state }: TrustedGameStateEnvelope = JSON.parse(strFromU8(save));
    expect(state.phase).toBe(before.state.phase);
    const field = state.battlefield.map(id => state.objects[id]);
    expect(field.filter(o => o.name === "Plains" && o.tapped)).toHaveLength(accept ? Number(amount) : 0);
    if (vault) expect(field.find(o => o.name === "Mana Vault")?.tapped).toBe(!accept);
    else {
      expect(field.filter(o => o.name === "Treasure").map(o => o.controller)).toEqual(accept ? [] : [1]);
      expect(field.find(o => o.name === "Island")?.tapped).toBe(true);
    }
    for (const o of field.filter(o => o.name === "Mana Vault" || o.name === "Treasure")) {
      await expect(page.locator(`[data-battlefield-row] [data-object-id="${o.id}"]`)).toBeVisible();
    }
  });
}
