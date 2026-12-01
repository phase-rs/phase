/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

// No app imports: this spec is also checked by the DOM-less Node TS project.
type NativeState = Record<string, unknown> & { players: Array<Record<string, unknown> & { id: number }> };
type EngineObservation = Window & {
  stackReviewMessages: string[];
  stackReviewCompletedMessages: string[];
  stackReviewPendingRequests: number;
};
const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: NativeState } };
const elderText = "Flash\nEmerge {5}{U}{U} (You may cast this spell by sacrificing a creature and paying the emerge cost reduced by that creature's mana value.)\nWhen you cast this spell, tap up to four target permanents.";
// Scryfall EMN 5/ja printed_text, not a translation invented for this test.
const elderJapanese = "瞬速\n現出{5}{U}{U}（あなたはこの呪文を、クリーチャー１体を生け贄に捧げるとともに{X}だけ減らした現出コストを支払って唱えてもよい。Ｘはそのクリーチャーの点数で見たマナ・コストに等しい。）\nあなたが老いたる深海鬼を唱えたとき、パーマネント最大４つを対象とし、それらをタップする。";
const triggerText = "When you cast this spell, tap up to four target permanents.";
const mountainName = "Snow-Covered Mountain";
const targetIds = [10, 11, 12];
const triggerId = 100;
const cost = (generic: number, shards: string[] = []) => ({ type: "Cost", generic, shards });
const permanent = { type: "Typed", type_filters: ["Permanent"], properties: [] };
const tapEffect = { type: "SetTapState", target: permanent, scope: { type: "Single" }, state: { type: "Tap" } };
const shockEffect = { type: "DealDamage", amount: { type: "Fixed", value: 2 }, target: { type: "Any" } };
const emptyDefinitions = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const database = {
  "elder deep-fiend": {
    ...emptyDefinitions, name: "Elder Deep-Fiend", mana_cost: cost(8),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Eldrazi", "Octopus"] },
    power: "5", toughness: "6", loyalty: null, defense: null, oracle_text: elderText,
  },
  "snow-covered mountain": {
    ...emptyDefinitions, name: mountainName, mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: ["Mountain"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {R}.)",
  },
  shock: {
    ...emptyDefinitions, name: "Shock", mana_cost: cost(0, ["Red"]),
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "Shock deals 2 damage to any target.",
    abilities: [{ kind: "Spell", effect: shockEffect }],
  },
};

// A post-cast, post-target-selection authoritative save, NOT a derived-view
// injection. Real WASM restores it and authors the target labels and groups.
// Elder Deep-Fiend is below its own cast trigger; optional Shock is above both.
function boardState(withShock: boolean) {
  const objects = [
    { id: 1, card_id: 1, owner: 0, name: "Elder Deep-Fiend", zone: "Stack", card: database["elder deep-fiend"] },
    ...targetIds.map((id) => ({ id, card_id: 2, owner: 1, name: mountainName, zone: "Battlefield", card: database["snow-covered mountain"] })),
    ...(withShock ? [{ id: 2, card_id: 3, owner: 1, name: "Shock", zone: "Stack", card: database.shock }] : []),
  ].map(({ card, ...object }) => ({
    ...object, controller: object.owner, tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    power: card.power === null ? null : Number(card.power), toughness: card.toughness === null ? null : Number(card.toughness),
    base_power: card.power === null ? null : Number(card.power), base_toughness: card.toughness === null ? null : Number(card.toughness),
    loyalty: null, card_types: card.card_type, mana_cost: card.mana_cost, keywords: [], base_keywords: [],
    abilities: card.abilities, trigger_definitions: [], replacement_definitions: [], static_definitions: [],
    color: object.name === "Shock" ? ["Red"] : [], base_color: object.name === "Shock" ? ["Red"] : [],
    timestamp: object.id, entered_battlefield_turn: object.zone === "Battlefield" ? 1 : null,
  }));
  return {
    ...contract.data.state,
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: targetIds, next_object_id: 101, next_timestamp: 101,
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
    // Hold this UI fixture at human priority, including before preference sync.
    // Manual Space still passes priority (the positive guard exercises it).
    priority_passing_modes: { 0: "FullControl" },
    stack: [
      { id: 1, source_id: 1, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 8 } } },
      { id: triggerId, source_id: 1, controller: 0, kind: { type: "TriggeredAbility", data: {
        source_id: 1, source_name: "Elder Deep-Fiend", description: triggerText,
        ability: {
          source_id: 1, controller: 0, effect: tapEffect, description: triggerText,
          targets: targetIds.map((Object) => ({ Object })),
          multi_target: { min: 0, max: { type: "Fixed", value: 4 } },
        },
      } } },
      ...(withShock ? [{ id: 2, source_id: 2, controller: 1, kind: { type: "Spell", data: {
        card_id: 3, actual_mana_spent: 1,
        ability: { source_id: 2, controller: 1, effect: shockEffect, targets: [{ Player: 0 }] },
      } } }] : []),
    ],
  };
}

test.use({ hasTouch: true });

async function loadBoard(page: Page, { language = "en", dock = "right", dx = 0, withShock = false, logPanelLastChoice = "open" }: {
  language?: "en" | "ja"; dock?: "left" | "right"; dx?: number; withShock?: boolean; logPanelLastChoice?: "open" | "closed";
} = {}) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/card-data.ja.json", (route) => route.fulfill({ json: {
    "elder deep-fiend": { name: "老いたる深海鬼", oracle_text: elderJapanese },
  } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ language, dock, dx, logPanelLastChoice }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language, stackDockSide: dock, logPanelLastChoice, cardSize: "small", multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0,
      battlefieldCardDisplay: "full_card", cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
      priorityPassingMode: "FullControl",
      flexLayout: {
        gridBands: { top: { pct: 12, pxCap: 100 }, bottom: { pct: 18, pxCap: 150 } },
        widgets: { stackPanel: { dx, dy: 0 } }, scales: { stack: 0.5 },
        opponentHudByTableSize: {}, activePreset: "custom",
      },
    } }));
    const observed = window as unknown as EngineObservation;
    observed.stackReviewMessages = [];
    observed.stackReviewCompletedMessages = [];
    observed.stackReviewPendingRequests = 0;
    // Observe and forward real RPC, including restoreState (the undo path).
    // Track replies so setup completes before the keyboard observation starts.
    const workers = new WeakMap<Worker, Map<number, string>>();
    const send = Worker.prototype.postMessage as (message: unknown, options?: Transferable[] | StructuredSerializeOptions) => void;
    Worker.prototype.postMessage = function (message: unknown, options?: Transferable[] | StructuredSerializeOptions) {
      const request = message as { id?: number; type?: string; action?: { type?: string } } | null;
      if (request && typeof request.id === "number") {
        let pending = workers.get(this);
        if (!pending) {
          pending = new Map();
          workers.set(this, pending);
          const requests = pending;
          this.addEventListener("message", (event: MessageEvent) => {
            const reply = event.data as { id?: number; type?: string } | null;
            if (!reply || typeof reply.id !== "number" || !requests.has(reply.id)) return;
            if (reply.type !== "result" && reply.type !== "error") return;
            const action = requests.get(reply.id)!;
            requests.delete(reply.id);
            observed.stackReviewPendingRequests--;
            if (reply.type === "result" && action) observed.stackReviewCompletedMessages.push(action);
          });
        }
        const mutation = ["submitAction", "submitInteraction", "submitAiActionProposal", "restoreState"].includes(request.type ?? "");
        const action = mutation ? request.action?.type ?? request.type! : "";
        pending.set(request.id, action);
        observed.stackReviewPendingRequests++;
        if (mutation) observed.stackReviewMessages.push(action);
      }
      send.call(this, message, options);
    };
  }, { language, dock, dx, logPanelLastChoice });
  await page.goto("/");
  await page.getByRole("button", { name: language === "ja" ? "ゲーム状態を読み込む" : "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(withShock)));
  await page.getByRole("button", { name: language === "ja" ? "読み込む" : "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expect(page.locator("[data-stack-entry]")).toHaveCount(withShock ? 3 : 2);
  await expect(page.locator(`[data-stack-entry="${triggerId}"]`)).toContainText(triggerText);
  await expect.poll(() => page.evaluate(() => {
    const observation = window as unknown as EngineObservation;
    return observation.stackReviewPendingRequests === 0
      && ["SetPhaseStops", "SetPriorityPassingMode", "UnAction"].every((action) =>
        observation.stackReviewCompletedMessages.includes(action));
  })).toBe(true);
  await page.mouse.move(0, 0);
  // Wait for the shipped entrance spring before recording baseline geometry.
  await expect.poll(() => page.getByTestId("stack-panel").evaluate((panel) => {
    const style = getComputedStyle(panel.parentElement!);
    const transform = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
    return Math.abs(transform.e) < 0.05 && Number(style.opacity) > 0.999;
  })).toBe(true);
}

async function rectangle(control: Locator) {
  await expect(control).toBeVisible();
  const box = await control.boundingBox();
  if (!box) throw new Error("Visible stack control has no bounding box");
  return box;
}

async function hitTest(control: Locator) {
  await expect.poll(() => control.evaluate((element) => {
    const box = element.getBoundingClientRect();
    return [[0.5, 0.5], [0.15, 0.5], [0.85, 0.5], [0.5, 0.15], [0.5, 0.85]].every(([x, y]) => {
      const hit = document.elementFromPoint(box.x + box.width * x, box.y + box.height * y);
      return hit !== null && (hit === element || element.contains(hit));
    });
  })).toBe(true);
}

async function tap(page: Page, control: Locator) {
  await hitTest(control);
  const box = await rectangle(control);
  await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
}

async function tabTo(page: Page, control: Locator) {
  for (let index = 0; index < 150; index++) {
    if (await control.evaluate((element) => element === document.activeElement)) return;
    await page.keyboard.press("Tab");
  }
  await expect(control).toBeFocused();
}

test("F1: compact Japanese trigger controls have separate touch hit areas", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await loadBoard(page, { language: "ja" });
  const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
  const box = await rectangle(entry);
  expect(box.width).toBe(112);
  expect(box.height).toBe(156);
  const reader = entry.getByRole("button", { name: "能力の原文とカード本文を見る", exact: true });
  const more = entry.getByRole("button", { name: "他1件", exact: true });
  const yieldControl = entry.getByRole("button", { name: "この誘発を自動パス", exact: true });
  await tap(page, more);
  const targets = page.getByRole("dialog", { name: "すべての対象", exact: true });
  await expect(targets.locator("li")).toHaveText(targetIds.map(() => `→ ${mountainName}`));
  await expect(reader).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("Escape");
  await tap(page, reader);
  const reference = page.getByRole("dialog", { name: "能力の原文とカード本文を見る", exact: true });
  await expect(reference).toContainText("あなたが老いたる深海鬼を唱えたとき、パーマネント最大４つを対象とし、それらをタップする。");
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("Escape");
  await tap(page, yieldControl);
  await expect(page.getByRole("menu", { name: "この誘発を自動パス", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

for (const dock of ["left", "right"] as const) {
  test(`F2: ${dock} collapsed tab ignores outward saved translation and restores it on expand`, async ({ page }) => {
    const viewport = { width: 1700, height: 1000 };
    await page.setViewportSize(viewport);
    const dx = dock === "left" ? -60 : 60;
    // The desktop log is a separate 320px column, not part of the clipped board.
    // Close it so "off the board" also means off the browser viewport here.
    await loadBoard(page, { dock, dx, logPanelLastChoice: "closed" });
    const panel = page.getByTestId("stack-panel");
    const waitForPanelX = (x: number) => expect.poll(() => panel.evaluate((element, expectedX) => {
      const transform = getComputedStyle(element).transform;
      return Math.abs(new DOMMatrixReadOnly(transform === "none" ? undefined : transform).e - expectedX);
    }, x)).toBeLessThan(0.05);
    await waitForPanelX(0);
    expect(await page.evaluate(() => {
      const saved = JSON.parse(localStorage.getItem("phase-preferences")!);
      return { version: saved.version, dock: saved.state.stackDockSide, offset: saved.state.flexLayout.widgets.stackPanel };
    })).toEqual({ version: 41, dock, offset: { dx, dy: 0 } });
    const before = await rectangle(panel);
    const expanded = await panel.evaluate((element, dockSide) => {
      const widget = element.closest<HTMLElement>('[data-flex-zone="stackPanel"]');
      const board = widget?.closest<HTMLElement>(".contain-paint");
      if (!widget || !board) throw new Error("Stack widget has no paint-contained board");
      const boardBox = board.getBoundingClientRect();
      const widgetBox = widget.getBoundingClientRect();
      const style = getComputedStyle(widget);
      const transform = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
      const inset = Number.parseFloat(dockSide === "left" ? style.left : style.right);
      return {
        dx: transform.e, dy: transform.f, inset,
        homeX: dockSide === "left" ? boardBox.left + inset : boardBox.right - inset - widgetBox.width,
        boardLeft: boardBox.left, boardRight: boardBox.right,
      };
    }, dock);
    // Storage alone proves nothing: require the rendered, unclamped saved offset
    // relative to the untransformed dock anchor before testing its suspension.
    expect(expanded.boardLeft).toBeCloseTo(0, 3);
    expect(expanded.boardRight).toBeCloseTo(viewport.width, 3);
    expect(expanded.inset).toBeCloseTo(112, 3);
    expect(expanded.dx).toBeCloseTo(dx, 3);
    expect(expanded.dy).toBeCloseTo(0, 3);
    expect(before.x - expanded.homeX).toBeCloseTo(dx, 1);
    expect(before.x).toBeGreaterThanOrEqual(0);
    expect(before.x + before.width).toBeLessThanOrEqual(viewport.width);
    // Reviewed head: collapse removes the inset and retains this measured dx.
    // Its settled 44px tab would be [-60,-16] or [1716,1760], entirely offscreen.
    const oldTabLeft = dock === "left"
      ? expanded.boardLeft + expanded.dx
      : expanded.boardRight + expanded.dx - 44;
    if (dock === "left") expect(oldTabLeft + 44).toBeLessThan(0);
    else expect(oldTabLeft).toBeGreaterThan(viewport.width);
    const scrollOffsets = () => panel.evaluate((element) => {
      const offsets: Array<{ left: number; top: number }> = [];
      for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) {
        offsets.push({ left: ancestor.scrollLeft, top: ancestor.scrollTop });
      }
      return offsets;
    });
    const beforeScroll = await scrollOffsets();
    const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
    await tap(page, collapse);
    const tab = page.getByTestId("stack-collapsed-tab");
    // The tab exists immediately, initially INSIDE the board on either head.
    // Bounds/hit tests before the collapse spring settles can reopen it before
    // the reviewed head carries it offscreen, falsely passing the regression.
    await waitForPanelX((dock === "left" ? -1 : 1) * (before.width - 44));
    await expect.poll(async () => {
      const box = await rectangle(tab);
      return box.x >= -0.1 && box.x + box.width <= viewport.width + 0.1
        && box.y >= 0 && box.y + box.height <= viewport.height;
    }).toBe(true);
    const box = await rectangle(tab);
    expect(box.width).toBeCloseTo(44, 3);
    await hitTest(tab);
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect(collapse).toBeVisible();
    await waitForPanelX(0);
    await expect.poll(async () => Math.abs((await rectangle(panel)).x - before.x)).toBeLessThan(0.5);
    await expect.poll(async () => Math.abs((await rectangle(panel)).y - before.y)).toBeLessThan(0.5);
    expect(await scrollOffsets()).toEqual(beforeScroll);
    expect(await page.evaluate(() => {
      const saved = JSON.parse(localStorage.getItem("phase-preferences")!);
      return saved.state.flexLayout.widgets.stackPanel;
    })).toEqual({ dx, dy: 0 });
  });
}

for (const dismiss of ["Escape", "Close"] as const) {
  test(`F3: ${dismiss} returns focus to the raised overflow control below Shock`, async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 900 });
    await loadBoard(page, { withShock: true });
    const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
    const shock = page.locator('[data-stack-entry="2"]');
    expect(await entry.evaluate((element) => Number(getComputedStyle(element).zIndex)))
      .toBeLessThan(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)));
    const more = entry.getByRole("button", { name: "+1 more", exact: true });
    await tabTo(page, more);
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
    await expect(dialog).toBeFocused();
    await expect(dialog.locator("li")).toHaveText(targetIds.map(() => `→ ${mountainName}`));
    if (dismiss === "Escape") await page.keyboard.press("Escape");
    else {
      await page.keyboard.press("Tab");
      await expect(dialog.getByRole("button", { name: "Close", exact: true })).toBeFocused();
      await page.keyboard.press("Enter");
    }
    await expect(dialog).toHaveCount(0);
    await expect(more).toBeFocused();
    expect(await entry.evaluate((element) => Number(getComputedStyle(element).zIndex)))
      .toBeGreaterThan(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)));
    await hitTest(more);
    await page.keyboard.press("Tab");
    await expect(entry.getByRole("button", { name: "Auto-pass this trigger", exact: true })).toBeFocused();
  });
}

for (const key of ["Enter", "Space"]) {
  test(`F4: repeated ${key} toggles keep native focus and submit no game actions`, async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 900 });
    await loadBoard(page);
    const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
    const tab = page.getByTestId("stack-collapsed-tab");
    await tabTo(page, collapse);
    // Setup and Tab navigation are outside the activation under test. Do not
    // filter action types: a toggle-induced pass, preference change or undo
    // must all fail, including submissions queued after the native key event.
    await expect.poll(() => page.evaluate(() =>
      (window as unknown as EngineObservation).stackReviewPendingRequests)).toBe(0);
    await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
    for (let cycle = 0; cycle < 2; cycle++) {
      await page.keyboard.press(key);
      await expect(tab).toBeFocused();
      await hitTest(tab);
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
      await page.keyboard.press(key);
      await expect(collapse).toBeFocused();
      await hitTest(collapse);
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    }
    expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    // Positive reach guard: Space outside the panel really crosses the live
    // engine RPC boundary. A fallback/no-op observer cannot satisfy this.
    await page.mouse.click(2, 2);
    await expect(collapse).not.toBeFocused();
    await page.keyboard.press("Space");
    await expect.poll(() => page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toContain("PassPriority");
  });
}
