import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

const state = readFileSync(new URL("./conspire.state.json", import.meta.url), "utf8");
const cards = Object.fromEntries(["Ghastly Discovery", "Merfolk of the Pearl Trident", "Storm Crow", "Forest"].map((name) => {
  const key = name.toLowerCase();
  const file = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
  const face = readFileSync(file, "utf8").split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`));
  return [key, JSON.parse(face!).card];
}));

for (const answer of ["accept", "decline", "cancel"]) {
  test(`conspire_prompt — ${answer}`, async ({ page }) => {
    await page.route("**/card-data.json", (route) => route.fulfill({ json: cards }));
    await page.route("**/scryfall-*.json", (route) => route.fulfill({ json: {} }));
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(state);
    await page.getByRole("button", { name: "Load", exact: true }).click();
    const accept = page.getByRole("button", { name: "Conspire", exact: true });
    const decline = page.getByRole("button", { name: "Continue without conspiring" });
    const first = page.locator('[data-battlefield-row] [data-object-id="4"]');
    const second = page.locator('[data-battlefield-row] [data-object-id="5"]');
    const spell = page.locator('[data-stack-entry="3"]');
    const picker = page.getByRole("button", { name: /^Confirm Tap \(\d+\/2\)$/ });
    // A cold load of the engine and the state can outlast the default wait.
    await expect(page.getByText("Conspire?", { exact: true })).toBeVisible({ timeout: 60_000 });
    await expect(accept).toHaveAccessibleDescription("Tap two untapped creatures you control that each share a color with this spell");
    await expect(decline).toBeEnabled();
    await expect(accept).toBeEnabled();
    if (answer === "accept") {
      await accept.focus();
      await page.keyboard.down("Enter");
      await expect(picker).toHaveCount(1);
      await page.keyboard.down("Enter");
      await page.keyboard.up("Enter");
      await expect(picker).toBeVisible();
      await first.click();
      await expect(picker).toHaveAccessibleName("Confirm Tap (1/2)");
      await expect(picker).toBeDisabled();
      await second.click();
      await expect(picker).toHaveAccessibleName("Confirm Tap (2/2)");
      await picker.click();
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
    if (answer === "cancel") await expect(page.locator("[data-stack-entry]")).toHaveCount(0);
    for (const helper of [first, second]) {
      await expect(helper).toBeVisible();
      if (answer === "accept") await expect(helper).toHaveAttribute("data-tap-angle", /.+/);
      else await expect(helper).not.toHaveAttribute("data-tap-angle");
    }
  });
}
