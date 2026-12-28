import { expect, test } from "@playwright/test";

import { openScene } from "./phoneLayoutState";

// A Lightning Bolt waiting for its target (openScene "target"): Escape cancels
// the cast. The help sheet focuses its search box on open, so a held Escape
// first closes the sheet from that input and its repeats must not also reach
// the game shortcut.
test("a held Escape from the help sheet search box leaves the pending spell cast", { tag: "@smoke" }, async ({ page }) => {
  await openScene(page, "target", 2);
  const cancel = page.getByRole("button", { name: "Cancel", exact: true });
  await expect(cancel).toBeVisible();

  const help = page.getByRole("dialog", { name: "Help & Shortcuts" });
  await page.keyboard.press("?");
  await expect(help).toBeVisible();
  const search = page.getByPlaceholder("Search help or shortcuts");
  await expect(search).toBeFocused();

  await page.keyboard.down("Escape");
  await expect(help).toHaveCount(0);
  await page.keyboard.down("Escape");
  await page.keyboard.up("Escape");
  // A leaked repeat starts an async CancelCast, so settle without a fresh press.
  await page.waitForTimeout(300);
  await expect(cancel).toBeVisible();

  await page.keyboard.press("Escape");
  await expect(cancel).toHaveCount(0);
});
