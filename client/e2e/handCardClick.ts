import { expect, type Locator, type Page } from "@playwright/test";

/**
 * A point inside a resting hand card that the player can actually press. The resting hand shows
 * only the top of each card (the rest rests behind the player bar), so the card's centre is often
 * under the bar and a centre click lands on the bar's plate instead. This scans the card's own
 * box, top first, for a point whose topmost element is the card itself, and fails the test if
 * there is none: a test can never pass by clicking whatever happens to lie over the card.
 */
export async function visibleHandCardPoint(page: Page, card: Locator): Promise<{ x: number; y: number }> {
  await expect(card).toBeVisible();
  const objectId = await card.getAttribute("data-object-id");
  const point = await card.evaluate((element) => {
    const box = element.getBoundingClientRect();
    const owns = (x: number, y: number) => {
      const top = document.elementFromPoint(x, y);
      return !!top && element.contains(top) && top.closest("[data-hand-card]") === element;
    };
    const xs = [0.5, 0.4, 0.6, 0.3, 0.7].map((share) => box.left + box.width * share);
    for (let y = box.top + 6; y < box.bottom - 2; y += 3) {
      if (y < 0 || y >= innerHeight) continue;
      for (const x of xs) if (owns(x, y)) return { x, y };
    }
    return null;
  });
  expect(point, `no pressable point on hand card ${objectId}: every point of it lies under something else`).not.toBeNull();
  return point!;
}

/** Double-click a hand card where it shows (see `visibleHandCardPoint`). */
export async function dblclickVisibleHandCard(page: Page, card: Locator): Promise<void> {
  const { x, y } = await visibleHandCardPoint(page, card);
  await page.mouse.dblclick(x, y);
}
