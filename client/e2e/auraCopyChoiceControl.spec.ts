/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import type { TrustedGameStateEnvelope } from "../src/adapter/types";

// Captured from the real engine after P0 resolves Mindslaver on P1, then casts
// P1's Copy Enchantment. Keep the persistence envelope's private entry runtime.
const checkpoint = readFileSync(new URL("./auraCopyChoiceControl.state.json", import.meta.url), "utf8");
const database: unknown = JSON.parse(readFileSync(new URL("./auraCopyChoiceControl.cards.json", import.meta.url), "utf8"));


test("advances the controlled seat's copy choice when its controller selects Curse of Opulence in the Aura dialog", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        priorityPassingMode: "Standard", cardPreviewMode: "side", boardBackground: "none",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(checkpoint);
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const copyPrompt = page.getByText("Choose a permanent to copy", { exact: true });
  await expect(copyPrompt).toBeVisible();

  const envelope: TrustedGameStateEnvelope = JSON.parse(checkpoint);
  const before = envelope.state;
  expect(before.players.map(({ id }) => id)).toEqual([0, 1, 2]);
  expect(before.active_player).toBe(1);
  expect(before.turn_decision_controller).toBe(0);
  expect(before.waiting_for).toMatchObject({ type: "CopyTargetChoice", data: { player: 1 } });

  // The only enchanted player is P0, the human controller of P1's turn.
  await page.getByRole("button", { name: "1 enchantment on this player", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "You", exact: true });
  await expect(dialog).toBeVisible();
  await dialog.getByRole("img", { name: "Curse of Opulence", exact: true }).click();
  await expect(copyPrompt).not.toBeVisible();

  // A dismissed modal is insufficient: the real worker must consume
  // CopyTargetChoice and ask where to attach the newly copied Curse.
  await expect(page.getByText("Choose a permanent to enchant", { exact: true })).toBeVisible();
});
