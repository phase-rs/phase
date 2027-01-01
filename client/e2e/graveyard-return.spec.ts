/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { strFromU8, unzipSync } from "fflate";
import type { TrustedGameStateEnvelope } from "../src/adapter/types";

for (const name of ["Witness", "DelegatedInk"]) for (const narrow of [false, true]) for (const accept of [false, true]) {
  test(`graveyard return ${name} narrow=${narrow} accept=${accept}`, async ({ page }) => {
    test.setTimeout(100_000);
    const witness = name === "Witness";
    const card = witness ? "Shock" : "Grizzly Bears";
    const checkpoint = readFileSync(new URL(`./graveyard-${name}.state.json`, import.meta.url), "utf8");
    const before: TrustedGameStateEnvelope = JSON.parse(checkpoint);
    const cards = Object.fromEntries([...new Set(Object.values(before.state.objects).filter(o => !o.is_commander).map(o => o.name.toLowerCase()))].map(key => {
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
    const title = witness ? "Return Shock to your hand?" : "Put Grizzly Bears onto the battlefield under Bea's control?";
    const heading = page.getByRole("heading", { level: 2 }).filter({ hasText: title });
    const dialog = page.getByRole("dialog").filter({ has: heading });
    await expect(dialog).toBeVisible({ timeout: 60_000 });
    await expect(heading).toHaveText(title);
    const yes = dialog.getByRole("button").filter({ hasText: witness
      ? "Return Shock to your hand" : "Put Grizzly Bears onto the battlefield" });
    const no = dialog.getByRole("button").filter({ hasText: witness
      ? "Leave Shock in your graveyard" : "Leave Grizzly Bears in Cam's graveyard" });
    const wait = before.state.waiting_for;
    if (wait.type !== "OptionalEffectChoice") throw new Error("expected a graveyard decision");
    const subject = wait.data.decision_subject_id!;
    const copies = Object.values(before.state.objects).filter(o => o.name === card);
    expect(copies).toHaveLength(witness ? 2 : 1);
    expect(subject).toBe(copies.at(-1)!.id);
    await expect(dialog.getByRole("img", { name: card, exact: true })).toBeVisible();
    await expect(heading.locator("xpath=following-sibling::p[1]")).toHaveText(wait.data.description!.replaceAll("~", wait.data.source_display_name!));
    await expect(heading).toHaveCount(1);
    await expect(yes.locator("..").getByRole("button")).toHaveCount(2);
    await expect(dialog.getByRole("button", { name: "Close", exact: true })).toHaveCount(0);
    await expect(dialog.getByRole("button", { name: "Move dialog out of the way", exact: true })).toBeVisible();
    for (const node of [heading, yes, no]) {
      await expect(node).toBeVisible();
      expect(await node.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    }
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    await (accept ? yes : no).click();
    await expect(dialog).toHaveCount(0);
    const download = page.waitForEvent("download");
    await page.keyboard.press("Control+d");
    const [save] = Object.values(unzipSync(readFileSync(await (await download).path())));
    const { state }: TrustedGameStateEnvelope = JSON.parse(strFromU8(save));
    const moved = state.objects[subject];
    expect(moved.zone).toBe(accept ? (witness ? "Hand" : "Battlefield") : "Graveyard");
    expect(moved.owner).toBe(witness ? 0 : 2);
    expect(moved.controller).toBe(accept && !witness ? 1 : before.state.objects[subject].controller);
    if (witness) {
      expect(state.objects[copies[0].id].zone).toBe("Graveyard");
      expect(state.players[0].hand.includes(subject)).toBe(accept);
    }
    expect(state.stack).toHaveLength(0);
  });
}
