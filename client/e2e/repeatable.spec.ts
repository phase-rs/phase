import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

const states = JSON.parse(readFileSync(new URL("./repeatable.state.json", import.meta.url), "utf8"));
const cards = Object.fromEntries(["Arco-Flagellant", "Pyromatics", "Grizzly Bears", "Forest"].map((name) => {
  const key = name.toLowerCase();
  const file = new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url);
  const face = readFileSync(file, "utf8").split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`));
  return [key, JSON.parse(face!).card];
}));

for (const [name, keyword] of [["Arco-Flagellant", "squad"], ["Pyromatics", "replicate"]]) {
  test(`repeat_prompt — ${keyword}`, async ({ page }) => {
    await page.route("**/card-data.json", (route) => route.fulfill({ json: cards }));
    await page.route("**/scryfall-*.json", (route) => route.fulfill({ json: {} }));
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(states[name]));
    await page.getByRole("button", { name: "Load", exact: true }).click();
    const first = page.getByRole("button", { name: `Pay ${keyword} once` });
    await first.focus();
    await page.keyboard.down("Enter");
    const next = page.getByRole("button", { name: "Pay once more (2 total)" });
    await expect(next).toBeVisible();
    await next.focus();
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await expect(next).toBeVisible();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("button", { name: "Stop at 2" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("button", { name: "Stop at 2" })).toHaveCount(0);
  });
}
