/// <reference lib="dom" />
import { test } from "@playwright/test";
import { creatureRow, desktop, equippedRailBoard, openRailBoard, prepareSmallLane, quietRail, smallViewport } from "./railFixture";

for (const viewport of [smallViewport, { width: 1366, height: 768 }, desktop]) {
  const size = `${viewport.width}x${viewport.height}`;
  test(`measure equipped creature row at ${size}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const state = equippedRailBoard(1058);
    if (viewport === smallViewport) {
      const { deliver } = await prepareSmallLane(page, 4);
      deliver({ ...state }, []);
    } else {
      await openRailBoard(page, state, quietRail);
    }
    const row = page.locator(creatureRow);
    await row.locator("[data-permanent-card='1058'] > [data-attach-peek]").waitFor();
    // Include main's delayed rail remeasure and the card fit's settle pass.
    await page.waitForTimeout(1600);
    const widths = await row.locator("[data-permanent-card]").evaluateAll((cards) => cards
      .filter((card) => !card.parentElement?.closest("[data-permanent-card]"))
      .map((card) => card.getBoundingClientRect().width).filter((width) => width > 0));
    console.log(`SIZES ${size} ${widths.join(" ")}`);
  });
}
