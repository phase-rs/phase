/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { strFromU8, unzipSync } from "fflate";
import type { TrustedGameStateEnvelope } from "../src/adapter/types";

for (const name of ["Force", "Fierce"]) for (const narrow of [false, true]) for (const accept of [false, true]) {
  test(`casting cost ${name} narrow=${narrow} accept=${accept}`, async ({ page }) => {
    test.setTimeout(100_000);
    const force = name === "Force";
    const spell = force ? "Force of Will" : "Fierce Guardianship";
    const checkpoint = readFileSync(new URL(`./casting-${name}.state.json`, import.meta.url), "utf8");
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
    }, "en");
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(checkpoint);
    await page.getByRole("button", { name: "Load", exact: true }).click();
    const heading = page.getByRole("heading", { name: `How will you cast ${spell}?`, exact: true });
    const dialog = page.getByRole("dialog").filter({ has: heading });
    await expect(dialog).toBeVisible({ timeout: 60_000 });
    const yes = dialog.getByRole("button", { exact: true, name: force
      ? "Pay 1 life and exile a blue card from your hand" : "Cast without paying its mana cost" });
    const no = dialog.getByRole("button", { name: "Use the mana cost", exact: true });
    await expect(heading).toHaveCount(1);
    await expect(yes.locator("..").getByRole("button")).toHaveCount(2);
    await expect(dialog.getByRole("button", { name: "Close", exact: true })).toHaveCount(0);
    await expect(dialog.getByRole("button", { name: "Move dialog out of the way", exact: true })).toBeVisible();
    await expect(dialog.locator("p")).toHaveCount(0);
    await expect(dialog.getByAltText("0", { exact: true })).toHaveCount(0);
    for (const node of [heading, yes, no]) {
      await expect(node).toBeVisible();
      expect(await node.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    }
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    await (accept ? yes : no).click();
    await expect(dialog).toHaveCount(0);
    if (force && accept) {
      const payment = page.getByRole("dialog").filter({ has: page.getByRole("heading", { name: "Alternative cost", exact: true }) });
      await expect(payment).toBeVisible();
      await payment.getByRole("img", { name: "Opt", exact: true }).click();
      await payment.getByRole("button", { name: "Exile (1/1)", exact: true }).click();
      await expect(payment).toHaveCount(0);
    }
    const download = page.waitForEvent("download");
    await page.keyboard.press("Control+d");
    const [save] = Object.values(unzipSync(readFileSync(await (await download).path())));
    const { state }: TrustedGameStateEnvelope = JSON.parse(strFromU8(save));
    const id = (card: string) => Object.values(before.state.objects).find(o => o.name === card)!.id;
    const entry = state.stack.find(e => e.source_id === id(spell));
    if (entry?.kind.type !== "Spell") throw new Error("expected the counterspell on the stack");
    expect(entry.kind.data.ability?.targets).toEqual([{ Object: id("Shock") }]);
    expect(state.stack.some(e => e.source_id === id("Shock"))).toBe(true);
    const paid = accept ? 0 : force ? 5 : 3;
    expect(entry.kind.data.actual_mana_spent).toBe(paid);
    expect(state.players[0].mana_pool.mana).toHaveLength(before.state.players[0].mana_pool.mana.length - paid);
    expect(state.players[0].life).toBe(force && accept ? 19 : 20);
    if (force) {
      expect(state.objects[id("Opt")].zone).toBe(accept ? "Exile" : "Hand");
      expect(state.players[0].hand.includes(id("Opt"))).toBe(!accept);
    }
  });
}
