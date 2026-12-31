import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

const state = readFileSync(new URL("./bargain.state.json", import.meta.url), "utf8");
const cards = Object.fromEntries(["Beseech the Mirror", "Memnite", "Forest"].map((name) => {
  const key = name.toLowerCase();
  const file = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
  const face = readFileSync(file, "utf8").split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`));
  return [key, JSON.parse(face!).card];
}));

for (const answer of ["accept", "decline", "cancel"]) {
  test(`bargain_prompt — ${answer}`, { tag: "@smoke" }, async ({ page }) => {
    await page.route("**/card-data.json", (route) => route.fulfill({ json: cards }));
    await page.route("**/scryfall-*.json", (route) => route.fulfill({ json: {} }));
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(state);
    await page.getByRole("button", { name: "Load", exact: true }).click();
    const accept = page.getByRole("button", { name: "Bargain this spell", exact: true });
    const decline = page.getByRole("button", { name: "Continue without bargaining" });
    const food = page.locator('[data-battlefield-row] [data-object-id="4"]');
    const spell = page.locator('[data-stack-entry="3"]');
    const picker = page.getByRole("dialog", { name: "Sacrifice" });
    // A cold load of the engine and the state can outlast the default wait.
    await expect(page.getByText("Bargain this spell?", { exact: true })).toBeVisible({ timeout: 60_000 });
    await expect(accept).toHaveAccessibleDescription("Sacrifice an artifact, enchantment, or token");
    await expect(decline).toBeEnabled();
    if (answer === "accept") {
      await accept.focus();
      await page.keyboard.down("Enter");
      await expect(picker).toHaveCount(1);
      await page.keyboard.down("Enter");
      await page.keyboard.up("Enter");
      await expect(picker).toBeVisible();
      // The permanent is picked on the battlefield; the dialog only confirms.
      await food.click();
      await picker.getByRole("button", { name: "Sacrifice (1/1)" }).click();
    } else if (answer === "decline") await decline.click();
    else {
      await decline.focus();
      // A press that lands while the loaded board is still settling is dropped.
      await expect(async () => {
        await page.keyboard.press("Escape");
        await expect(accept).toHaveCount(0, { timeout: 2_000 });
      }).toPass();
    }
    await expect(accept).toHaveCount(0);
    await expect(picker).toHaveCount(0);
    if (answer === "cancel") await expect(page.locator('[data-hand-card][data-object-id="3"]')).toBeVisible();
    else await expect(spell).toBeVisible();
    if (answer === "accept") await expect(food).toHaveCount(0);
    else await expect(food).toBeVisible();
  });
}
