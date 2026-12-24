/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { strFromU8, unzipSync } from "fflate";
import type { TrustedGameStateEnvelope } from "../src/adapter/types";

for (const name of ["Vault", "TitheLocal"]) for (const narrow of [false, true]) for (const accept of [false, true]) {
  test(`resolution payment ${name} narrow=${narrow} pay=${accept}`, async ({ page }) => {
    test.setTimeout(100_000);
    const vault = name === "Vault";
    const de = !vault && narrow;
    const checkpoint = readFileSync(new URL(`./resolution-${name}.state.json`, import.meta.url), "utf8");
    const before: TrustedGameStateEnvelope = JSON.parse(checkpoint);
    const cards = Object.fromEntries([...new Set(Object.values(before.state.objects).map(o => o.name.toLowerCase()))].map(key => {
      const file = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
      const line = readFileSync(file, "utf8").split("\n").find(row => row.startsWith(`{"key":${JSON.stringify(key)},`));
      return [key, JSON.parse(line!).card];
    }));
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
