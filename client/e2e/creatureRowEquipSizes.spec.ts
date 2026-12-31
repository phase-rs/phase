/// <reference lib="dom" />
import { expect, test } from "@playwright/test";
import { creatureRow, desktop, equippedRailBoard, openRailBoard, prepareSmallLane, quietRail, smallViewport } from "./railFixture";

for (const viewport of [smallViewport, { width: 1366, height: 768 }, desktop]) {
  const size = `${viewport.width}x${viewport.height}`;
  test(`an equipped creature row keeps the gutter at ${size}`, async ({ page }) => {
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
    await expect(row).toHaveAttribute("data-rail-padded", "dock");
    const padding = () => row.evaluate((element) => parseFloat(getComputedStyle(element).paddingRight));
    const before = await padding();
    expect(before).toBeGreaterThan(0);
    // Include main's delayed rail remeasure and the card fit's settle pass.
    await page.waitForTimeout(1600);
    // The gutter is still there, unchanged, once everything has settled.
    await expect(row).toHaveAttribute("data-rail-padded", "dock");
    expect(await padding()).toBe(before);
    const widths = await row.locator("[data-permanent-card]").evaluateAll((cards) => cards
      .filter((card) => !card.parentElement?.closest("[data-permanent-card]"))
      .map((card) => card.getBoundingClientRect().width).filter((width) => width > 0));
    console.log(`SIZES ${size} ${widths.join(" ")}`);
  });
}
