/// <reference lib="dom" />
import { expect, test, type Locator, type Page } from "@playwright/test";

import { openScene } from "./phoneLayoutState";

// Chosen button: the board chrome's top-left "Game menu" button
// (`aria-label="Game menu"`, toggles `aria-expanded` and the `.game-menu-scroll`
// surface). On `openScene(page, "board", 2)` it is the one always-visible plain
// <button> whose state is exposed in the DOM, toggles back on a second press,
// moves no focus on open and adds no Enter/Space stopPropagation of its own -
// so the game keyboard hook is what decides whether Enter/Space press it or
// pass through. The scene's piles offer no such toggle: the viewer's library
// top is unrevealed so its pile button is disabled, graveyard/exile piles are
// empty, and the "library" scene's revealed pile opens a modal viewer instead
// of toggling.
//
// The other-button case uses the hand's "Organize hand" trigger (`PlayerHand` ->
// `PopoverMenu`): a plain <button> whose click only opens its display-only
// organizer popover, changes no game state, keeps focus on the trigger and
// stops no Enter/Space. The phase-stop tile is not used there because its own
// handler stops Enter/Space, which would hide whether the focus memory cleared.
//
// The scene is a real 2-seat AI game in PreCombatMain with the viewer (seat 0)
// holding priority under FullControl: a Space that reaches the shortcut really
// passes priority (the AI passes back and the step advances), and an Enter
// that reaches it toggles auto-pass.
//
// `turnPhase` reads the visible slim bar's turn owner and current phase tile;
// its text changes when a key passes priority or advances the step.

test.use({ viewport: { width: 1366, height: 768 } });

/** The visible turn + step reading from the viewer's desktop slim bar. */
async function turnPhase(page: Page): Promise<string> {
  const bar = page.locator("[data-player-bar-layout]");
  const turn = bar.getByTestId("bar-turn-owner").filter({ visible: true });
  const phase = bar.locator('[data-phase-current="true"]').filter({ visible: true });
  await expect(turn).toHaveCount(1);
  await expect(phase).toHaveCount(1);
  return `${(await turn.innerText()).trim()} · ${(await phase.innerText()).trim()}`;
}

/** Press Tab from the document's current focus until `target` is the focused element, at most 60 times. */
async function tabTo(page: Page, target: Locator): Promise<void> {
  for (let presses = 0; presses < 60; presses++) {
    if (await target.evaluate((element) => document.activeElement === element)) {
      await expect(target).toBeFocused();
      return;
    }
    await page.keyboard.press("Tab");
  }
  throw new Error("Keyboard could not reach the target button within 60 Tab presses");
}

const gameMenuButton = (page: Page) => page.getByRole("button", { name: "Game menu", exact: true });
const gameMenuSurface = (page: Page) => page.locator(".game-menu-scroll");

test("a Tab-reached board button owns Enter and Space without passing priority", async ({ page }) => {
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);
  await expect(menu).toHaveAttribute("aria-expanded", "false");

  await tabTo(page, menu);
  const before = await turnPhase(page);

  await page.keyboard.press("Enter");
  await expect(menu).toHaveAttribute("aria-expanded", "true");
  await expect(surface).toBeVisible();

  await page.keyboard.press("Space");
  // A leaked pass or auto-pass starts an async engine round-trip; settle before reading the menu and turn/phase.
  await page.waitForTimeout(300);
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
  expect(await turnPhase(page)).toBe(before);
});

test("Space still passes priority after Tab reaches the button and a mouse click opens and closes it", async ({ page }) => {
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);
  await tabTo(page, menu);
  await expect(menu).toHaveAttribute("aria-expanded", "false");

  await menu.click();
  await expect(menu).toBeFocused();
  await expect(menu).toHaveAttribute("aria-expanded", "true");
  await expect(surface).toBeVisible();
  await menu.click();
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
  await expect(menu).toBeFocused();

  const beforePass = await turnPhase(page);
  await page.keyboard.press("Space");
  await expect.poll(() => turnPhase(page)).not.toBe(beforePass);
});

test("a mouse-clicked board button is not pressed by Space, Space, Enter", async ({ page }) => {
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);

  await menu.click();
  await expect(menu).toBeFocused();
  await expect(menu).toHaveAttribute("aria-expanded", "true");
  await expect(surface).toBeVisible();
  const afterClick = {
    expanded: await menu.getAttribute("aria-expanded"),
    surfaces: await surface.count(),
  };
  expect(afterClick).toEqual({ expanded: "true", surfaces: 1 });

  const beforePass = await turnPhase(page);
  await page.keyboard.press("Space");
  // Space must pass priority; wait for the engine's next window so the following keys start from a settled state.
  await expect.poll(() => turnPhase(page)).not.toBe(beforePass);
  await page.keyboard.press("Space");
  await page.keyboard.press("Enter");
  // Any leaked pass or auto-pass resolves asynchronously through the engine; settle before reading the button state.
  await page.waitForTimeout(300);

  const afterKeys = {
    expanded: await menu.getAttribute("aria-expanded"),
    surfaces: await surface.count(),
  };
  expect(afterKeys).toEqual(afterClick);
});

test("Space still passes priority after a mouse click opens and closes the button", async ({ page }) => {
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);
  await expect(menu).toHaveAttribute("aria-expanded", "false");

  const beforeKeyboardPass = await turnPhase(page);
  await page.keyboard.press("Space");
  await expect.poll(() => turnPhase(page)).not.toBe(beforeKeyboardPass);

  await menu.click();
  await expect(menu).toHaveAttribute("aria-expanded", "true");
  await expect(surface).toBeVisible();
  await menu.click();
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
  await expect(menu).toBeFocused();

  const beforeMouseFocusPass = await turnPhase(page);
  await page.keyboard.press("Space");
  // A mouse-focused button keeps today's behavior: Space passes priority and does not press it.
  await expect.poll(() => turnPhase(page)).not.toBe(beforeMouseFocusPass);
  // Any leaked pass resolves asynchronously through the engine; settle before reading the menu state.
  await page.waitForTimeout(300);
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
});

test("a mouse click on another board button clears the Tab focus memory for the first", async ({ page }) => {
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);
  await tabTo(page, menu);
  await expect(menu).toHaveAttribute("aria-expanded", "false");

  const organizer = page.getByRole("button", { name: "Organize hand", exact: true });
  await organizer.click();
  await expect(organizer).toBeFocused();
  await expect(organizer).toHaveAttribute("aria-expanded", "true");
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);

  await page.keyboard.press("Enter");
  // A leaked auto-pass resolves asynchronously through the engine; settle before reading the first button's state.
  await page.waitForTimeout(300);
  await expect(organizer).toHaveAttribute("aria-expanded", "true");
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
});
