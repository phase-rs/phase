/// <reference lib="dom" />
import { expect, type Locator } from "@playwright/test";

/** Wait for the new words to reach the midpoint of their fade, or for the prompt that ends passing. */
export async function waitForPassReady(locators: readonly Locator[], until?: Locator): Promise<void> {
  await expect.poll(async () => {
    if (await until?.isVisible()) return true;
    for (const locator of locators) {
      // One snapshot that waits for nothing: a button that goes away mid-poll hands back to the poll.
      const ready = await locator.evaluateAll(([button]) => button !== undefined
        && button.checkVisibility({ visibilityProperty: true })
        && !button.matches(":disabled, [aria-disabled='true']")
        && [button, ...Array.from(button.querySelectorAll("[data-corner-label]"))].every((part) =>
          part.getAnimations().every((animation) => {
            const effect = animation.effect;
            const progress = effect?.getComputedTiming().progress;
            return animation.playState !== "running" || progress == null || progress >= 0.5
              || !(effect instanceof KeyframeEffect) || !effect.getKeyframes().some((frame) => "opacity" in frame);
          })));
      if (ready) return true;
    }
    return false;
  }, { timeout: 30_000 }).toBe(true);
}
