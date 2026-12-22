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
// the reading changes when a key passes priority or advances the step.
//
// The applied engine actions are also recorded from the worker's typed
// actions (see `observeEngine`): after each key the expected action must
// arrive, so a swallowed second Space or Enter cannot hide behind a state that
// happens to look the same. The submitted commands are recorded too, at
// postMessage time: the Tab-focused tests settle the engine and assert that no
// action was submitted at all, so a late pass or auto-pass - even one the
// worker rejects - fails them.

test.use({ viewport: { width: 1366, height: 768 } });

/** The visible turn + step reading from the viewer's desktop slim bar. */
async function turnPhase(page: Page): Promise<string> {
  const bar = page.locator("[data-player-bar-layout]");
  const turn = bar.getByTestId("bar-turn-owner").filter({ visible: true });
  // The slim bar marks the current step `data-phase-now`; strips that name it on the tile use `data-phase-current`.
  const phase = bar.locator('[data-phase-current="true"], [data-phase-now="true"]').filter({ visible: true });
  await expect(turn).toHaveCount(1);
  await expect(phase).toHaveCount(1);
  return `${(await turn.innerText()).trim()} · ${await phase.getAttribute("data-phase")}`;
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

type Observation = Window & { passSubmitted: string[]; passCompleted: string[]; passPending: number };

/** Records which typed actions were submitted to the engine worker and which it completed, and how many requests are still in flight (as passButtons.spec.ts does). */
async function observeEngine(page: Page) {
  await page.addInitScript(() => {
    const seen = window as unknown as Observation;
    seen.passSubmitted = [];
    seen.passCompleted = [];
    seen.passPending = 0;
    type Reply = { id?: number; type?: string; data?: { kind?: string; outcome?: { status?: string } } };
    type Submission = { interactionId?: string; response?: { type?: string; data?: { choiceId?: string } } };
    type Request = {
      id?: number;
      type?: string;
      request?: { command?: { kind: string; action?: { type?: string }; submission?: Submission } };
    };
    // The engine submits a bound priority pass as an interaction choice named
    // `<interactionId>.pass` (or `.pass.<top object id>`); name it as the
    // PassPriority action the key press means so counts can see it.
    const actionName = (command: NonNullable<Request["request"]>["command"] | undefined): string | null => {
      if (command?.kind === "action") return command.action?.type ?? null;
      if (command?.kind !== "interaction") return null;
      const interactionId = command.submission?.interactionId;
      const response = command.submission?.response;
      const choiceId = response?.type === "choose" ? response.data?.choiceId : undefined;
      return typeof interactionId === "string" && typeof choiceId === "string"
        && (choiceId === `${interactionId}.pass` || choiceId.startsWith(`${interactionId}.pass.`))
        ? "PassPriority"
        : null;
    };
    const workers = new WeakMap<Worker, Map<number, string | null>>();
    const send = Worker.prototype.postMessage as (...args: unknown[]) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      send.apply(this, args);
      const request = args[0] as Request | null;
      if (typeof request?.id !== "number") return;
      let pending = workers.get(this);
      if (!pending) {
        const requests = new Map<number, string | null>();
        pending = requests;
        workers.set(this, requests);
        this.addEventListener("message", (event: MessageEvent) => {
          const reply = event.data as Reply | null;
          if (typeof reply?.id !== "number" || (reply.type !== "result" && reply.type !== "error")) return;
          const action = requests.get(reply.id);
          if (action === undefined) return;
          requests.delete(reply.id);
          seen.passPending--;
          // A completed receipt names its result status: applied actions carry
          // `{ status: "applied", result }`, rejected ones `{ status: "rejected",
          // rejection }`; `notApplied` receipts have neither.
          const applied = reply.data?.kind === "completed" && reply.data.outcome !== undefined
            && reply.data.outcome.status !== "rejected";
          if (reply.type === "result" && action && applied) seen.passCompleted.push(action);
        });
      }
      const command = request.type === "mutateLocal" ? request.request?.command : undefined;
      if (!pending.has(request.id)) {
        const action = actionName(command);
        pending.set(request.id, action);
        if (action !== null) seen.passSubmitted.push(action);
        seen.passPending++;
      }
    };
  });
}

const recordedCount = (page: Page, ...actions: string[]) =>
  page.evaluate((names) => (window as unknown as Observation).passCompleted.filter((action) => names.includes(action)).length, actions);

/** Waits for every engine request to answer and for a follow-up round trip to land. */
async function settleEngine(page: Page): Promise<void> {
  const pending = () => page.evaluate(() => (window as unknown as Observation).passPending);
  await expect.poll(pending).toBe(0);
  await page.waitForTimeout(300);
  await expect.poll(pending).toBe(0);
}

/** Settles the engine and clears the recorded actions, so later assertions measure only the keys pressed after this. */
async function resetEngineLog(page: Page): Promise<void> {
  await settleEngine(page);
  await page.evaluate(() => {
    const seen = window as unknown as Observation;
    seen.passSubmitted.length = 0;
    seen.passCompleted.length = 0;
  });
}

const AUTO_PASS_ACTIONS = ["SetAutoPass", "CancelAutoPass"] as const;

const gameMenuButton = (page: Page) => page.getByRole("button", { name: "Game menu", exact: true });
const gameMenuSurface = (page: Page) => page.locator(".game-menu-scroll");

test("a Tab-reached board button owns Enter and Space without passing priority", async ({ page }) => {
  await observeEngine(page);
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);
  await expect(menu).toHaveAttribute("aria-expanded", "false");

  await tabTo(page, menu);
  await resetEngineLog(page);
  const before = await turnPhase(page);

  await page.keyboard.press("Enter");
  await expect(menu).toHaveAttribute("aria-expanded", "true");
  await expect(surface).toBeVisible();
  await settleEngine(page);
  expect(await page.evaluate(() => [...(window as unknown as Observation).passSubmitted])).toEqual([]);

  await page.keyboard.press("Space");
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
  await settleEngine(page);
  expect(await page.evaluate(() => [...(window as unknown as Observation).passSubmitted])).toEqual([]);
  expect(await turnPhase(page)).toBe(before);
});

test("Space still passes priority after Tab reaches the button and a mouse click opens and closes it", async ({ page }) => {
  await observeEngine(page);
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
  await resetEngineLog(page);

  const beforePass = await turnPhase(page);
  await page.keyboard.press("Space");
  await expect.poll(() => recordedCount(page, "PassPriority")).toBe(1);
  await expect.poll(() => turnPhase(page)).not.toBe(beforePass);
  expect(await menu.getAttribute("aria-expanded")).toBe("false");
  expect(await surface.count()).toBe(0);
});

test("a mouse-clicked board button is not pressed by Space, Space, Enter", async ({ page }) => {
  await observeEngine(page);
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
  await resetEngineLog(page);

  const beforePass = await turnPhase(page);
  await page.keyboard.press("Space");
  // Space must pass priority; wait for the engine's next window so the following keys start from a settled state.
  await expect.poll(() => recordedCount(page, "PassPriority")).toBe(1);
  await expect.poll(() => turnPhase(page)).not.toBe(beforePass);
  expect({ expanded: await menu.getAttribute("aria-expanded"), surfaces: await surface.count() }).toEqual(afterClick);

  const beforeSecondPass = await turnPhase(page);
  await page.keyboard.press("Space");
  await expect.poll(() => recordedCount(page, "PassPriority")).toBe(2);
  await expect.poll(() => turnPhase(page)).not.toBe(beforeSecondPass);
  expect({ expanded: await menu.getAttribute("aria-expanded"), surfaces: await surface.count() }).toEqual(afterClick);

  await page.keyboard.press("Enter");
  await expect.poll(() => recordedCount(page, ...AUTO_PASS_ACTIONS)).toBe(1);
  await settleEngine(page);
  expect({ expanded: await menu.getAttribute("aria-expanded"), surfaces: await surface.count() }).toEqual(afterClick);
});

test("Space still passes priority after a mouse click opens and closes the button", async ({ page }) => {
  await observeEngine(page);
  await openScene(page, "board", 2);
  const menu = gameMenuButton(page);
  const surface = gameMenuSurface(page);
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await resetEngineLog(page);

  const beforeKeyboardPass = await turnPhase(page);
  await page.keyboard.press("Space");
  await expect.poll(() => recordedCount(page, "PassPriority")).toBe(1);
  await expect.poll(() => turnPhase(page)).not.toBe(beforeKeyboardPass);
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);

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
  await expect.poll(() => recordedCount(page, "PassPriority")).toBe(2);
  await expect.poll(() => turnPhase(page)).not.toBe(beforeMouseFocusPass);
  await settleEngine(page);
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
});

test("a mouse click on another board button clears the Tab focus memory for the first", async ({ page }) => {
  await observeEngine(page);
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
  await resetEngineLog(page);

  await page.keyboard.press("Enter");
  // Enter reaches the game as auto-pass instead of pressing the organizer, which stays open.
  await expect.poll(() => recordedCount(page, ...AUTO_PASS_ACTIONS)).toBe(1);
  await settleEngine(page);
  await expect(organizer).toHaveAttribute("aria-expanded", "true");
  await expect(menu).toHaveAttribute("aria-expanded", "false");
  await expect(surface).toHaveCount(0);
});
