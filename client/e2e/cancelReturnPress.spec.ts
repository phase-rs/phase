/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page, type TestInfo } from "@playwright/test";

// F4: a press on the real hand card ends a cancelled cast's return flight and
// continues as that card's ordinary input, so the returned Lightning Bolt is
// cast exactly once. Player 0's Lightning Bolt (object 1) is mid-cast waiting
// for its target (the pending cast pendingCastHoldFit.spec.ts measures),
// loaded through the shipped Load Game State UI and the real WASM engine.
//
// The fixture leaves player 0 with no red source; castableSave() adds one
// floating {R} so the returned Bolt is castable from hand after Cancel. Cancel
// returns the Bolt from the drawn pending-cast copy in a 260 ms "stack-transfer"
// flight (boardMotion.ts BOARD_SPELL_FADE_MS, spellCast.ts); during it the real
// card is painted at opacity 0 but stays hit-testable (useFlightVeil.ts,
// useClickPointerType.ts). Each test presses the card as soon as that state
// appears, measured from the page's own frame clock.
//
// The open phone drawer covers the targeting prompt's Cancel button, so the
// drawer test invokes that button's own click handler to cancel while the
// drawer stays open (opening the drawer mid-flight cuts the return instead:
// MobileHandDrawer.tsx cancels draw flights on an isOpen change); the press
// under test is a real touch tap on the drawer card.

interface SavedObject { name: string; mana_cost: unknown; card_types: unknown }
interface SavedPlayer { id: number; mana_pool: { mana: unknown[] } }
interface TargetSave {
  state: {
    objects: Record<string, SavedObject>;
    players: SavedPlayer[];
  };
}
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as TargetSave;
const database = Object.fromEntries(Object.values(save.state.objects).map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types, power: null, toughness: null, loyalty: null,
  defense: null, oracle_text: null, abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

const BOLT = 1;
const BOLT_HAND_CARD = `[data-hand-card][data-object-id="${BOLT}"]`;
const BOLT_DRAWER_CARD = `[data-drawer-card="${BOLT}"]`;
const BOLT_DRAWER_SLOT = `[data-drawer-slot="${BOLT}"]`;
const PENDING_CAST_HOLD = `[data-pending-cast-hold="${BOLT}"]`;
const STACK_ENTRY = `[data-stack-entry="${BOLT}"]`;

const PREFERENCES = {
  language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 1,
  boardBackground: "none", logPanelLastChoice: "closed",
  multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
  priorityPassingMode: "FullControl",
  dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
  battlefieldCardDisplay: "art_crop",
};

interface RecordedAction { type: string; objectId: number | null; at: number }
interface RecordedPress { pointerType: string; returning: boolean; at: number }
interface FlightEndSnapshot {
  stackEntries: number;
  pendingHolds: number;
  handCards: number;
  drawerCards: number;
  handPainted: boolean;
  drawerPainted: boolean;
  at: number;
}
interface PressPoint { x: number; y: number; centreHit: boolean }
interface ObservationState {
  actions: RecordedAction[];
  pointerDowns: RecordedPress[];
  armed: boolean;
  returnSeenAt: number | null;
  point: PressPoint | null;
  flightEnd: FlightEndSnapshot | null;
}

/** Counts every game action the client sends to the engine worker (the same
 *  interception modeChoiceStaleClick.spec.ts and passButtons.spec.ts use):
 *  the sends themselves, not the engine's replies. Records the presses that
 *  land on a card with whether that card was in the cancelled-cast return veil
 *  (opacity 0 while still hit-testable). */
async function observeSends(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const view = window as unknown as { __cancelReturn: ObservationState };
    const state: ObservationState = {
      actions: [], pointerDowns: [], armed: false, returnSeenAt: null, point: null, flightEnd: null,
    };
    view.__cancelReturn = state;
    type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
    const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
      send.apply(this, args);
      const message = args[0] as {
        type?: string;
        request?: { command?: { kind?: string; action?: { type?: string; data?: { object_id?: number } } } };
        action?: { type?: string; data?: { object_id?: number } };
      } | null;
      const command = message?.type === "mutateLocal" ? message.request?.command : undefined;
      const action = command?.kind === "action" ? command.action
        : message?.type === "submitAction" ? message.action : undefined;
      if (!action?.type) return;
      state.actions.push({
        type: action.type,
        objectId: typeof action.data?.object_id === "number" ? action.data.object_id : null,
        at: performance.now(),
      });
    };
    window.addEventListener("pointerdown", (event) => {
      if (!event.isPrimary || event.button !== 0) return;
      const card = event.target instanceof Element
        ? event.target.closest<HTMLElement>("[data-hand-card], [data-drawer-card]")
        : null;
      if (!card) return;
      const style = getComputedStyle(card);
      state.pointerDowns.push({
        pointerType: event.pointerType,
        returning: style.visibility !== "hidden" && Number(style.opacity) === 0,
        at: performance.now(),
      });
    }, { capture: true });
  });
}

const readObservation = (page: Page): Promise<ObservationState> =>
  page.evaluate(() => {
    const view = window as unknown as { __cancelReturn: ObservationState };
    return view.__cancelReturn;
  });

/** The pending-cast fixture with one floating {R} for player 0, so the
 *  returned Lightning Bolt stays castable from hand after Cancel. */
function castableSave(): TargetSave {
  const copy = JSON.parse(JSON.stringify(save)) as TargetSave;
  const player = copy.state.players.find((entry) => entry.id === 0);
  if (!player) throw new Error("the target save has no player 0");
  player.mana_pool.mana.push({ color: "Red", source_id: 101, pip_id: 1, snow: false, restrictions: [] });
  return copy;
}

async function ensureFlowNudgeGone(page: Page): Promise<void> {
  const nudge = page.locator('[data-rail-nudge="flow"]').filter({ hasText: "Phase skips are automatic" });
  if (await nudge.count() > 0) {
    await nudge.getByRole("button", { name: "Dismiss", exact: true }).first().click();
    await expect(nudge).toHaveCount(0);
  }
}

async function loadCastablePendingCast(page: Page, boardLayout: "split" | "focused", speed = 1): Promise<void> {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((state) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state }));
  }, { ...PREFERENCES, multiplayerBoardLayout: boardLayout, animationSpeedMultiplier: speed });
  // animationSpeedMultiplier multiplies durations (director.ts durationMs * pace; cardFlight.ts boardFlightMs * pace), so a HIGHER value lengthens the 260 ms return flight; 2 (ANIMATION_SPEED_MAX) makes the press land inside it.
  await observeSends(page);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(castableSave()));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  // The cancel return departs the drawn pending-cast copy (spellCast.ts skips a
  // hidden one): without this painted copy there is no return flight to interrupt.
  const hold = page.locator(PENDING_CAST_HOLD);
  await expect(hold, "the pending-cast hold copy is not drawn, so Cancel has no return flight to interrupt")
    .toHaveCount(1, { timeout: 30_000 });
  await expect.poll(() => hold.evaluate((el) => {
    const style = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    const mode = el.getAttribute("data-pending-cast-hold-mode") ?? "";
    return (mode === "in-slot" || mode === "fallback")
      && style.visibility !== "hidden" && Number(style.opacity) > 0 && rect.width > 0 && rect.height > 0;
  }), { timeout: 15_000, message: "the pending-cast hold copy never painted, so Cancel has no return flight to interrupt" }).toBe(true);
  await ensureFlowNudgeGone(page);
}

/** Wait for the card to be in the cancelled-cast return veil (opacity 0, still
 *  hit-testable) and return a press point on it, centred when the centre is
 *  the hit target. Installs the flight-end observer on the card before
 *  returning: its veil is released in the commit that clears the card's
 *  opacity, before the same press's click has sent the re-cast, so the reading
 *  is the post-cancel hand at the instant the flight ends. */
async function returningCardPoint(page: Page, cardSelector: string): Promise<PressPoint> {
  const handle = await page.waitForFunction(({ card: selector, hand, drawer }) => {
    const view = window as unknown as { __cancelReturn: ObservationState };
    const state = view.__cancelReturn;
    const card = document.querySelector<HTMLElement>(selector);
    if (!card) return null;
    const style = getComputedStyle(card);
    const rect = card.getBoundingClientRect();
    if (style.visibility === "hidden" || Number(style.opacity) !== 0 || !(rect.width > 0 && rect.height > 0)) return null;
    const hits = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y);
      return hit !== null && card.contains(hit);
    };
    const centre = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    let point: PressPoint | null = hits(centre.x, centre.y) ? { ...centre, centreHit: true } : null;
    if (!point) {
      // The centre can sit under a rail control on some surfaces; press the
      // nearest point of the card that is actually hittable.
      const grid: Array<{ x: number; y: number; d: number }> = [];
      for (let fy = 0.1; fy <= 0.9; fy += 0.05) {
        for (let fx = 0.1; fx <= 0.9; fx += 0.05) {
          const x = rect.left + rect.width * fx;
          const y = rect.top + rect.height * fy;
          grid.push({ x, y, d: Math.hypot(x - centre.x, y - centre.y) });
        }
      }
      grid.sort((a, b) => a.d - b.d);
      const nearest = grid.find((candidate) => hits(candidate.x, candidate.y));
      if (!nearest) return null;
      point = { x: nearest.x, y: nearest.y, centreHit: false };
    }
    if (!state.armed) {
      state.armed = true;
      state.returnSeenAt = performance.now();
      state.point = point;
      new MutationObserver(() => {
        if (state.flightEnd) return;
        const current = getComputedStyle(card);
        if (current.visibility !== "hidden" && Number(current.opacity) === 0) return;
        const handCard = document.querySelector<HTMLElement>(hand);
        const drawerCard = document.querySelector<HTMLElement>(drawer);
        const painted = (el: HTMLElement | null) => {
          if (!el) return false;
          const cs = getComputedStyle(el);
          const box = el.getBoundingClientRect();
          return cs.visibility !== "hidden" && Number(cs.opacity) > 0 && box.width > 0 && box.height > 0;
        };
        state.flightEnd = {
          stackEntries: document.querySelectorAll("[data-stack-entry]").length,
          pendingHolds: document.querySelectorAll("[data-pending-cast-hold]").length,
          handCards: document.querySelectorAll(hand).length,
          drawerCards: document.querySelectorAll(drawer).length,
          handPainted: painted(handCard),
          drawerPainted: painted(drawerCard),
          at: performance.now(),
        };
      }).observe(card, { attributes: true, attributeFilter: ["class", "style"] });
    }
    return point;
  }, { card: cardSelector, hand: BOLT_HAND_CARD, drawer: BOLT_DRAWER_CARD }, { polling: "raf", timeout: 15_000 }).catch(async (error: unknown) => {
    // The most common miss: the cancel return never launched or the card was
    // never in its interrupt veil. Report the card and the observed sends.
    const state = await readObservation(page);
    const card = await page.locator(cardSelector).first().evaluate((el) => {
      const style = getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      return { visibility: style.visibility, opacity: style.opacity, width: rect.width, height: rect.height };
    }).catch(() => null);
    throw new Error(
      `the cancelled cast's card never became hit-testable at opacity 0; card=${JSON.stringify(card)} `
      + `observation=${JSON.stringify(state)}\n${error instanceof Error ? error.message : String(error)}`,
    );
  });
  const point = await handle.jsonValue();
  if (!point) throw new Error(`the returning card ${cardSelector} never became hit-testable`);
  return point;
}

/** The card's centre from its bounding rect when the centre hits the card, else
 *  the nearest hittable point on it. */
async function cardPressPoint(page: Page, cardSelector: string): Promise<PressPoint> {
  return page.evaluate((selector) => {
    const card = document.querySelector<HTMLElement>(selector);
    if (!card) throw new Error(`missing card ${selector}`);
    const rect = card.getBoundingClientRect();
    const hits = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y);
      return hit !== null && card.contains(hit);
    };
    const centre = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    if (hits(centre.x, centre.y)) return { ...centre, centreHit: true };
    const grid: Array<{ x: number; y: number; d: number }> = [];
    for (let fy = 0.1; fy <= 0.9; fy += 0.05) {
      for (let fx = 0.1; fx <= 0.9; fx += 0.05) {
        const x = rect.left + rect.width * fx;
        const y = rect.top + rect.height * fy;
        grid.push({ x, y, d: Math.hypot(x - centre.x, y - centre.y) });
      }
    }
    grid.sort((a, b) => a.d - b.d);
    const nearest = grid.find((candidate) => hits(candidate.x, candidate.y));
    if (!nearest) throw new Error(`no hittable point on card ${selector}`);
    return { x: nearest.x, y: nearest.y, centreHit: false };
  }, cardSelector);
}

/** The press on the returning card ended the flight: the card is painted, and
 *  only one copy of it exists in the pressed surface. The snapshot's DOM node
 *  counts (stackEntries, pendingHolds) are diagnostics only: they are read the
 *  instant the veil lifts, while the cancelled spell's stack entry is still
 *  mounted for its exit animation, so they cannot assert emptiness there. */
async function expectFlightEnded(page: Page, surface: "fan" | "drawer"): Promise<void> {
  await expect.poll(async () => (await readObservation(page)).flightEnd !== null, {
    timeout: 5_000,
    message: "the cancelled cast's return flight never ended when the card was pressed",
  }).toBe(true);
  const state = await readObservation(page);
  const end = state.flightEnd;
  if (!end) throw new Error("the return flight end snapshot is missing");
  if (surface === "fan") {
    expect(end.handCards, "the fan ended with more than one copy of Lightning Bolt").toBe(1);
    expect(end.handPainted, "the hand card was not painted when the return flight ended").toBe(true);
  } else {
    expect(end.drawerCards, "the drawer ended with more than one copy of Lightning Bolt").toBe(1);
    expect(end.drawerPainted, "the drawer card was not painted when the return flight ended").toBe(true);
  }
  expect(state.pointerDowns[0], "the press did not land on the returning card before the flight ended")
    .toMatchObject({ returning: true });
}

const isBoltCast = (action: RecordedAction): boolean =>
  action.type === "CastSpell" && action.objectId === BOLT;

/** The card's action was sent exactly once and applied: the recast went to the
 *  stack and the engine asks for its target again; no duplicate followed. */
async function expectSingleBoltCast(page: Page): Promise<void> {
  await expect.poll(async () => (await readObservation(page)).actions.filter(isBoltCast).length, {
    timeout: 15_000,
    message: "the press never sent CastSpell for Lightning Bolt (object 1)",
  }).toBeGreaterThanOrEqual(1);
  await expect(page.locator(STACK_ENTRY)).toHaveCount(1, { timeout: 30_000 });
  await expect(page.getByRole("button", { name: /^Choose: / }).first()).toBeVisible({ timeout: 30_000 });
  // Let a queued duplicate from the same press settle before counting.
  await page.waitForTimeout(400);
  const state = await readObservation(page);
  const boltActions = state.actions.filter((action) => action.objectId === BOLT);
  expect(boltActions.filter(isBoltCast), `Lightning Bolt's cast was sent more than once: ${JSON.stringify(boltActions)}`)
    .toHaveLength(1);
  expect(boltActions.filter((action) => !isBoltCast(action)), "the press sent another Lightning Bolt action").toEqual([]);
}

/** Once the recast's target prompt has settled, the cancelled cast has left
 *  nothing behind. The recast itself is a pending cast while its target prompt
 *  is up (the same state the fixture loads with), so it legitimately owns one
 *  stack entry and one held copy; a lingering cancelled copy would make either
 *  count 2. */
async function expectSettledCastOnly(page: Page): Promise<void> {
  await expect(page.locator(STACK_ENTRY), "a stale stack entry for Lightning Bolt remained after settle")
    .toHaveCount(1, { timeout: 5_000 });
  await expect(page.locator(PENDING_CAST_HOLD), "a stale held copy of Lightning Bolt remained after settle")
    .toHaveCount(1, { timeout: 5_000 });
}

async function attachObservation(testInfo: TestInfo, page: Page, extra: Record<string, unknown>): Promise<void> {
  const observation = await readObservation(page);
  await testInfo.attach("cancel-return-observation", {
    body: JSON.stringify({ ...extra, observation }, null, 2),
    contentType: "application/json",
  });
}

/** Opens the mobile drawer by tapping the fan while the cast is still pending. */
async function openHandDrawer(page: Page): Promise<void> {
  const point = await page.evaluate(() => {
    const hand = document.querySelector<HTMLElement>("[data-player-hand]");
    if (!hand) return null;
    const rect = hand.getBoundingClientRect();
    for (let fy = 0.5; fy <= 0.9; fy += 0.1) {
      for (let fx = 0.2; fx <= 0.8; fx += 0.1) {
        const x = rect.left + rect.width * fx;
        const y = rect.top + rect.height * fy;
        if (x < 1 || y < 1 || x > innerWidth - 1 || y > innerHeight - 1) continue;
        if (document.elementFromPoint(x, y)?.closest("[data-player-hand]")) return { x, y };
      }
    }
    return null;
  });
  if (!point) throw new Error("no tappable point on the hand surface during the pending cast");
  await page.touchscreen.tap(point.x, point.y);
  await expect(page.locator(BOLT_DRAWER_SLOT), "tapping the hand did not open the drawer with the pending cast up")
    .toBeVisible({ timeout: 10_000 });
  await expect(page.locator(BOLT_DRAWER_CARD)).toBeAttached();
}

test.describe("desktop fan 1366x768, mouse", () => {
  test.use({ viewport: { width: 1366, height: 768 }, hasTouch: false, isMobile: false });

  test("a double-click on the returning fan card ends the flight and casts Lightning Bolt once", async ({ page }, testInfo) => {
    await loadCastablePendingCast(page, "focused", 2);
    const cancel = page.getByRole("button", { name: "Cancel", exact: true });
    await expect(cancel).toBeVisible({ timeout: 15_000 });
    await cancel.click();
    const at = await returningCardPoint(page, BOLT_HAND_CARD);
    await page.mouse.dblclick(at.x, at.y);
    await expectFlightEnded(page, "fan");
    await expectSingleBoltCast(page);
    await expectSettledCastOnly(page);
    await attachObservation(testInfo, page, { pressPoint: at });
  });

  test("control: a double-click after the return has landed casts Lightning Bolt once", async ({ page }, testInfo) => {
    await loadCastablePendingCast(page, "focused");
    const cancel = page.getByRole("button", { name: "Cancel", exact: true });
    await expect(cancel).toBeVisible({ timeout: 15_000 });
    await cancel.click();
    // The card paints again only once the return flight has released its veil.
    await expect.poll(() => page.evaluate((selector) => {
      const card = document.querySelector<HTMLElement>(selector);
      if (!card) return false;
      const style = getComputedStyle(card);
      const rect = card.getBoundingClientRect();
      return style.visibility !== "hidden" && Number(style.opacity) > 0 && rect.width > 0 && rect.height > 0;
    }, BOLT_HAND_CARD), {
      timeout: 15_000,
      message: "the cancelled cast's card never came back after its return landed",
    }).toBe(true);
    const at = await cardPressPoint(page, BOLT_HAND_CARD);
    await page.mouse.dblclick(at.x, at.y);
    await expectSingleBoltCast(page);
    const state = await readObservation(page);
    expect(state.pointerDowns.length, "no press landed on the hand card").toBeGreaterThan(0);
    expect(state.pointerDowns.some((press) => press.returning), "the control press landed on a card still returning").toBe(false);
    expect(state.flightEnd, "the control press interrupted a return flight").toBeNull();
    await expectSettledCastOnly(page);
    await attachObservation(testInfo, page, { pressPoint: at });
  });
});

test.describe("touch fan 1180x820, desktop layout", () => {
  test.use({ viewport: { width: 1180, height: 820 }, hasTouch: true, isMobile: false });

  test("dragging the returning fan card up casts Lightning Bolt once", async ({ page }, testInfo) => {
    await loadCastablePendingCast(page, "focused", 2);
    // A CDP session is created before the flight so the touch press starts as
    // soon as the returning state is seen.
    const cdp = await page.context().newCDPSession(page);
    try {
      const cancel = page.getByRole("button", { name: "Cancel", exact: true });
      await expect(cancel).toBeVisible({ timeout: 15_000 });
      await cancel.click();
      // The touchStart is the press that ends the return flight; the same
      // finger then drags the card up past the play line and releases.
      const at = await returningCardPoint(page, BOLT_HAND_CARD);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: at.x, y: at.y }] });
      for (let step = 1; step <= 12; step++) {
        await cdp.send("Input.dispatchTouchEvent", {
          type: "touchMove",
          touchPoints: [{ x: at.x, y: Math.max(4, at.y - step * 40) }],
        });
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expectFlightEnded(page, "fan");
      await expectSingleBoltCast(page);
      await expectSettledCastOnly(page);
      await attachObservation(testInfo, page, { pressPoint: at });
    } finally {
      await cdp.detach();
    }
  });
});

test.describe("phone drawer 390x844", () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

  test("tapping the returning drawer card ends the flight and casts Lightning Bolt once", async ({ page }, testInfo) => {
    await loadCastablePendingCast(page, "split");
    await openHandDrawer(page);
    const cancel = page.getByRole("button", { name: "Cancel", exact: true });
    await expect(cancel).toBeAttached({ timeout: 15_000 });
    // The open drawer covers Cancel; invoke its own click handler so the cancel
    // starts with the drawer already open (opening the drawer mid-flight would
    // cut the return instead of letting the drawer card be pressed in flight).
    await cancel.dispatchEvent("click");
    const at = await returningCardPoint(page, BOLT_DRAWER_CARD);
    await page.touchscreen.tap(at.x, at.y);
    await expectFlightEnded(page, "drawer");
    await expectSingleBoltCast(page);
    await expectSettledCastOnly(page);
    await attachObservation(testInfo, page, { pressPoint: at });
  });
});
