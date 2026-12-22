/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { strFromU8, unzipSync } from "fflate";
import type { LocalMutationRequest, TrustedGameStateEnvelope } from "../src/adapter/types";

// Captured with TrustedGameStateEnvelope::capture from choice_presentation::ponder(3, false).
// GameRunner cast Ponder and answered DigChoice with SelectCards in reverse order.
const checkpoint = readFileSync(new URL("./ponderKeepOrder.state.json", import.meta.url), "utf8");
const database: unknown = JSON.parse(readFileSync(new URL("./ponderKeepOrder.cards.json", import.meta.url), "utf8"));

async function loadPrompt(page: Page, motion: { animationSpeedMultiplier: number; priorityPassingMode: string }) {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: motion.animationSpeedMultiplier > 0 ? "no-preference" : "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((motion) => {
    // Use the browser download path for the game's Ctrl+D export.
    Object.defineProperty(window, "showSaveFilePicker", { value: undefined });
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, ...motion,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        cardPreviewMode: "side", boardBackground: "none",
      },
    }));
  }, motion);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(checkpoint);
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

test("Enter keeps Ponder’s chosen order and draws the first card", async ({ page }) => {
  await loadPrompt(page, { animationSpeedMultiplier: 0, priorityPassingMode: "Standard" });
  const prompt = page.getByRole("dialog", { name: "Shuffle your library?", exact: true });
  await expect(prompt).toBeVisible();
  await expect(prompt.locator('p[lang="en"] mark')).toHaveText("You may shuffle.");
  const steps = prompt.getByRole("listitem");
  await expect(steps).toHaveText(["✓ Look at 3", "Shuffle your library?", "Draw a card"]);
  await expect(steps.nth(1)).toHaveAttribute("aria-current", "step");
  await expect(prompt.locator('[aria-current="step"]')).toHaveCount(1);
  await expect(prompt.getByRole("button", { name: "Keep this order", exact: true })).toBeFocused();

  const before: TrustedGameStateEnvelope = JSON.parse(checkpoint);
  const arranged = before.state.players[0].library;
  expect(arranged.map((id) => before.state.objects[id].name)).toEqual(["Mountain", "Island", "Forest"]);
  await page.keyboard.press("Enter");
  await expect(prompt).not.toBeVisible();
  await expect(page.locator(`[data-hand-card][data-object-id="${arranged[0]}"]`)).toBeVisible();

  // The normal player view hides library order. Check the engine's saved order.
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.keyboard.press("Control+d"),
  ]);
  const [save] = Object.values(unzipSync(readFileSync(await download.path())));
  const after: TrustedGameStateEnvelope = JSON.parse(strFromU8(save));
  expect(after.state.players[0].hand).toEqual([arranged[0]]);
  expect(after.state.players[0].library).toEqual(arranged.slice(1));
});

// The engine has the answer but the board has not caught up: the prompt in the
// client is still the answered one, so no key may act on it.
test("an answered Ponder prompt takes no Enter, Escape or Space while it draws", async ({ page }) => {
  await page.addInitScript(() => {
    const observed = window as unknown as { sent: string[] };
    observed.sent = [];
    // What reaches the engine, not what it accepts. Don't replace the adapter.
    type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
    const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
      send.apply(this, args);
      const message = args[0] as { type?: string; request?: LocalMutationRequest } | null;
      if (message?.type === "mutateLocal") {
        const { command } = message.request!;
        observed.sent.push(command.kind === "action" ? command.action.type : command.kind);
      }
    };
  });
  await loadPrompt(page, { animationSpeedMultiplier: 2, priorityPassingMode: "FullControl" });
  const prompt = page.getByRole("dialog", { name: "Shuffle your library?", exact: true });
  const sent = () => page.evaluate(() => (window as unknown as { sent: string[] }).sent);
  await prompt.getByRole("button", { name: "Keep this order", exact: true }).click();

  const held = page.locator(".contents[inert] [role=dialog]");
  await held.waitFor({ state: "attached" });
  const answered = await sent();
  for (const key of ["Escape", "Space", "Enter"]) await page.keyboard.press(key);
  // Still the gap, so the keys above landed in it.
  expect(await held.count()).toBe(1);

  await expect(prompt).toHaveCount(0);
  // Keys that were taken would be queued behind the answer and go out now;
  // the second is only to show that nothing does.
  await page.waitForTimeout(1_000);
  expect(await sent()).toEqual(answered);
});
