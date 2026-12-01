/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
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
const longControllerName = "Asmoranomardicadaistinaculdacar";
const targetIds = [10, 11, 12];
const triggerId = 100;
const modalId = 3;
// Scryfall Oracle and BFZ 139/ja printed_text; retain the Mountain clause.
const hellkiteTrigger = "Whenever a land you control enters, this creature deals 1 damage to any target. If that land is a Mountain, this creature deals 2 damage instead.";
const hellkiteJapanese = "飛行上陸 ― 土地が１つあなたのコントロール下で戦場に出るたび、クリーチャー１体かプレイヤー１人を対象とする。アクームのヘルカイトはそれに１点のダメージを与える。その土地が山であるなら、代わりにアクームのヘルカイトはそのクリーチャーかプレイヤーに２点のダメージを与える。";
const geopedeTrigger = "Whenever a land you control enters, this creature deals 1 damage to each opponent.";
const landfallIds = [110, 111, 112];
const boardWidths = [320, 390, 640, 768, 1024, 1440, 1700];
const stackScales = [0.5, 1, 1.5, 2];
// Oracle text verified at https://api.scryfall.com/cards/named?exact=Cryptic%20Command.
const crypticModes = [
  "Counter target spell.",
  "Return target permanent to its owner's hand.",
  "Tap all creatures your opponents control.",
  "Draw a card.",
];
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
  asmoranomardicadaistinaculdacar: {
    ...emptyDefinitions, name: longControllerName, mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
    power: "3", toughness: "3", loyalty: null, defense: null,
    oracle_text: "As long as you've discarded a card this turn, you may pay {B/R} to cast this spell.\nWhen Asmoranomardicadaistinaculdacar enters, you may search your library for a card named The Underworld Cookbook, reveal it, put it into your hand, then shuffle.\nSacrifice two Foods: Target creature deals 6 damage to itself.",
  },
  "cryptic command": {
    ...emptyDefinitions, name: "Cryptic Command", mana_cost: cost(1, ["Blue", "Blue", "Blue"]),
    card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: `Choose two —\n${crypticModes.map((mode) => `• ${mode}`).join("\n")}`,
  },
  "akoum hellkite": {
    ...emptyDefinitions, name: "Akoum Hellkite", mana_cost: cost(4, ["Red", "Red"]),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Dragon"] },
    power: "4", toughness: "4", loyalty: null, defense: null,
    oracle_text: `Flying\nLandfall — ${hellkiteTrigger}`,
  },
  "tunneling geopede": {
    ...emptyDefinitions, name: "Tunneling Geopede", mana_cost: cost(2, ["Red"]),
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Insect"] },
    power: "3", toughness: "2", loyalty: null, defense: null,
    oracle_text: `Landfall — ${geopedeTrigger}`,
  },
};

// A post-cast, post-target-selection authoritative save, NOT a derived-view
// injection. Real WASM restores it and authors the target labels and groups.
// Optional Shock is either above the trigger or was cast before Elder Deep-Fiend.
function boardState(withShock: boolean, targetCount: number, coveredShock: boolean) {
  const selectedTargets = targetIds.slice(0, targetCount);
  const shockEntry = { id: 2, source_id: 2, controller: 1, kind: { type: "Spell", data: {
    card_id: 3, actual_mana_spent: 1,
    ability: { source_id: 2, controller: 1, effect: shockEffect, targets: [{ Player: 0 }] },
  } } };
  const objects = [
    { id: 1, card_id: 1, owner: 0, name: "Elder Deep-Fiend", zone: "Stack", card: database["elder deep-fiend"] },
    ...targetIds.map((id) => ({ id, card_id: 2, owner: 1, name: mountainName, zone: "Battlefield", card: database["snow-covered mountain"] })),
    ...(withShock ? [{ id: 2, card_id: 3, owner: 1, name: "Shock", zone: "Stack", card: database.shock }] : []),
    // The normal commander-identity path supplies a deterministic long name;
    // no store/app imports or injected display rows are involved.
    ...(coveredShock ? [{ id: 20, card_id: 4, owner: 1, name: longControllerName, zone: "Command", card: database.asmoranomardicadaistinaculdacar }] : []),
  ].map(({ card, ...object }) => ({
    ...object, controller: object.owner, tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    is_commander: object.id === 20,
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
    command_zone: coveredShock ? [20] : [],
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
    // Hold this UI fixture at human priority, including before preference sync.
    // Manual Space still passes priority (the positive guard exercises it).
    priority_passing_modes: { 0: "FullControl" },
    stack: [
      ...(coveredShock ? [shockEntry] : []),
      { id: 1, source_id: 1, controller: 0, kind: { type: "Spell", data: { card_id: 1, actual_mana_spent: 8 } } },
      { id: triggerId, source_id: 1, controller: 0, kind: { type: "TriggeredAbility", data: {
        source_id: 1, source_name: "Elder Deep-Fiend", description: triggerText,
        ability: {
          source_id: 1, controller: 0, effect: tapEffect, description: triggerText,
          targets: selectedTargets.map((Object) => ({ Object })),
          multi_target: { min: 0, max: { type: "Fixed", value: 4 } },
        },
      } } },
      ...(withShock && !coveredShock ? [shockEntry] : []),
    ],
  };
}

function modalBoardState(targetCount: 1 | 2, paid: boolean) {
  const state = boardState(true, targetIds.length, false);
  const second = targetCount === 2 ? {
    effect: { type: "ChangeZone", origin: "Battlefield", destination: "Hand", target: permanent },
    targets: [{ Object: targetIds[0] }], description: crypticModes[1],
  } : {
    effect: { type: "Draw", count: { type: "Fixed", value: 1 } },
    targets: [], description: crypticModes[3],
  };
  return {
    ...state,
    objects: {
      ...state.objects,
      [modalId]: {
        ...state.objects[2], id: modalId, card_id: 5, owner: 0, controller: 0, timestamp: modalId,
        name: "Cryptic Command", mana_cost: database["cryptic command"].mana_cost, color: ["Blue"], base_color: ["Blue"],
        abilities: database["cryptic command"].abilities,
      },
    },
    stack: [...state.stack, {
      id: modalId, source_id: modalId, controller: 0, kind: { type: "Spell", data: {
        card_id: 5, actual_mana_spent: 4,
        ability: {
          source_id: modalId, controller: 0, effect: { type: "Counter" }, targets: [{ Object: 2 }],
          description: crypticModes[0],
          selected_mode_labels: [crypticModes[0], second.description],
          sub_ability: { source_id: modalId, controller: 0, ...second },
        },
      } },
    }],
    stack_paid_facts: paid ? { [modalId]: { actual_mana_spent: 4, distinct_colors_spent: 1 } } : {},
  };
}

// Post-landfall, post-target-selection native saves. WASM, not the test,
// supplies display groups and labels. Different selected targets prevent
// coalescing even though all three Hellkites have the same printed ability.
function landfallBoardState(kind: "hellkites" | "geopede") {
  const base = boardState(false, 0, false);
  const card = database[kind === "hellkites" ? "akoum hellkite" : "tunneling geopede"];
  const ids = kind === "hellkites" ? landfallIds : landfallIds.slice(0, 1);
  const description = kind === "hellkites" ? hellkiteTrigger : geopedeTrigger;
  const sources = ids.map((id) => ({
    ...base.objects[1], id, card_id: kind === "hellkites" ? 6 : 7,
    name: card.name, zone: "Battlefield", timestamp: id, entered_battlefield_turn: 1,
    card_types: card.card_type, mana_cost: card.mana_cost,
    power: Number(card.power), base_power: Number(card.power),
    toughness: Number(card.toughness), base_toughness: Number(card.toughness),
    color: ["Red"], base_color: ["Red"],
  }));
  return {
    ...base,
    objects: Object.fromEntries([
      ...targetIds.map((id) => [id, { ...base.objects[id], owner: 0, controller: 0 }]),
      ...sources.map((source) => [source.id, source]),
    ]),
    battlefield: [...targetIds, ...ids], next_object_id: 300, next_timestamp: 300,
    stack: ids.map((source_id, index) => ({
      id: 200 + index, source_id, controller: 0,
      kind: { type: "TriggeredAbility", data: {
        source_id, source_name: card.name, description,
        ability: {
          source_id, controller: 0, source_card_id: kind === "hellkites" ? 6 : 7, description,
          // A Mountain entered; Hellkite's Mountain branch deals two.
          effect: kind === "hellkites" ? shockEffect : {
            type: "DealDamage", amount: { type: "Fixed", value: 1 },
            target: { type: "Controller" },
          },
          player_scope: kind === "geopede" ? { type: "Opponent" } : undefined,
          targets: kind === "geopede" ? [] : [index < 2 ? { Player: index } : { Object: landfallIds[0] }],
        },
      } },
    })),
  };
}

test.use({ hasTouch: true });

async function loadBoard(page: Page, { language = "en", dock = "right", dx = 0, withShock = false, logPanelLastChoice = "open", targetCount = targetIds.length, coveredShock = false, modal, landfall, scale = 0.5 }: {
  language?: "en" | "ja"; dock?: "left" | "right"; dx?: number; withShock?: boolean; logPanelLastChoice?: "open" | "closed";
  targetCount?: number; coveredShock?: boolean; modal?: { targetCount: 1 | 2; paid: boolean };
  landfall?: "hellkites" | "geopede"; scale?: number;
} = {}) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/card-data.ja.json", (route) => route.fulfill({ json: {
    "elder deep-fiend": { name: "老いたる深海鬼", oracle_text: elderJapanese },
    "akoum hellkite": { name: "アクームのヘルカイト", oracle_text: hellkiteJapanese },
  } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ language, dock, dx, logPanelLastChoice, scale }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 41, state: {
      language, stackDockSide: dock, logPanelLastChoice, cardSize: "small", multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0,
      battlefieldCardDisplay: "full_card", cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
      priorityPassingMode: "FullControl",
      flexLayout: {
        gridBands: { top: { pct: 12, pxCap: 100 }, bottom: { pct: 18, pxCap: 150 } },
        widgets: { stackPanel: { dx, dy: 0 } }, scales: { stack: scale },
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
  }, { language, dock, dx, logPanelLastChoice, scale });
  await page.goto("/");
  await page.getByRole("button", { name: language === "ja" ? "ゲーム状態を読み込む" : "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(landfall ? landfallBoardState(landfall) : modal ? modalBoardState(modal.targetCount, modal.paid) : boardState(withShock, targetCount, coveredShock)));
  await page.getByRole("button", { name: language === "ja" ? "読み込む" : "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expect(page.locator("[data-stack-entry]")).toHaveCount(landfall ? landfall === "hellkites" ? 3 : 1 : modal ? 4 : withShock ? 3 : 2);
  await expect(page.locator(`[data-stack-entry="${landfall ? 200 : triggerId}"]`)).toContainText(
    landfall ? landfall === "hellkites" ? hellkiteTrigger : geopedeTrigger : triggerText,
  );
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

async function headerRectangles(header: Locator, count: string) {
  const items = header.getByText("Stack", { exact: true })
    .or(header.getByText(count, { exact: true }))
    .or(header.getByRole("button"));
  await expect(items).toHaveCount(4);
  // Locator unions are in DOM order: title, count, dock, collapse.
  // One synchronous browser callback keeps the shared motion transform
  // identical for every rectangle, including the abutting button edges.
  return items.evaluateAll((elements) => elements.map((element) => {
    const { x, y, width, height } = element.getBoundingClientRect();
    return { x, y, width, height };
  }));
}

async function expectCompactEntry(entry: Locator) {
  // Browser rectangles retain subpixel noise and entrance/layout transforms.
  // Wait for the compact premise; do not require float identity with CSS sizes.
  await expect.poll(async () => {
    const box = await rectangle(entry);
    return Math.max(Math.abs(box.width - 112), Math.abs(box.height - 156));
  }).toBeLessThan(0.05);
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
  await expectCompactEntry(entry);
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
    const measureExpanded = () => panel.evaluate((element, dockSide) => {
      const widget = element.closest<HTMLElement>('[data-flex-zone="stackPanel"]');
      const board = widget?.closest<HTMLElement>(".contain-paint");
      if (!widget || !board) throw new Error("Stack widget has no paint-contained board");
      const boardBox = board.getBoundingClientRect();
      const widgetBox = widget.getBoundingClientRect();
      const panelBox = element.getBoundingClientRect();
      const style = getComputedStyle(widget);
      const transform = new DOMMatrixReadOnly(style.transform === "none" ? undefined : style.transform);
      const inset = Number.parseFloat(dockSide === "left" ? style.left : style.right);
      return {
        dx: transform.e, dy: transform.f, inset,
        before: { x: panelBox.x, y: panelBox.y, width: panelBox.width, height: panelBox.height },
        homeX: dockSide === "left" ? boardBox.left + inset : boardBox.right - inset - widgetBox.width,
        boardLeft: boardBox.left, boardRight: boardBox.right,
      };
    }, dock);
    // Sample all rectangles in one frame and wait for the rendered baseline,
    // not just one of the nested motion transforms.
    let expanded = await measureExpanded();
    await expect.poll(async () => {
      expanded = await measureExpanded();
      return expanded.before.x - expanded.homeX;
    }).toBeCloseTo(dx, 1);
    const before = expanded.before;
    // Storage alone proves nothing: require the rendered, unclamped saved offset
    // relative to the untransformed dock anchor before testing its suspension.
    expect(expanded.boardLeft).toBeCloseTo(0, 3);
    expect(expanded.boardRight).toBeCloseTo(viewport.width, 3);
    expect(expanded.inset).toBeCloseTo(112, 3);
    expect(expanded.dx).toBeCloseTo(dx, 3);
    expect(expanded.dy).toBeCloseTo(0, 3);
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

for (const count of [1, 2]) {
  test(`review F1: touch reads ${count} long target names without selecting the compact entry`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 740 });
    await loadBoard(page, { targetCount: count });
    const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
    await expectCompactEntry(entry);
    // Premise: real WASM projected exactly the selected long permanent labels.
    const chips = entry.getByText(`→ ${mountainName}`, { exact: true });
    await expect(chips).toHaveCount(count);
    expect(await chips.first().evaluate((element) => {
      const range = document.createRange();
      range.selectNodeContents(element);
      return range.getBoundingClientRect().width;
    })).toBeGreaterThan(56); // the reviewed compact row's available width
    await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    const all = entry.getByRole("button", { name: "All targets", exact: true });
    await tap(page, all);
    await expect(page.locator("[data-card-preview]")).toHaveCount(0);
    const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
    await expect(dialog.locator("li")).toHaveText(Array.from({ length: count }, () => `→ ${mountainName}`));
    for (const item of await dialog.locator("li").all()) {
      expect(await item.evaluate((element) => {
        const range = document.createRange();
        range.selectNodeContents(element);
        const box = element.getBoundingClientRect();
        return Array.from(range.getClientRects()).every((rect) => rect.left >= box.left && rect.right <= box.right + 1);
      })).toBe(true);
    }
    expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(all).toBeFocused();
    // Positive guard: activating the entry itself really opens its preview.
    await entry.tap();
    await expect(page.locator("[data-card-preview]").first()).toBeVisible();
  });
}

test("review F2: compact English ability glyphs stay readable beside both touch controls", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await loadBoard(page);
  const entry = page.locator(`[data-stack-entry="${triggerId}"]`);
  await expectCompactEntry(entry);
  // The save selects three distinct permanents; real WASM projects two chips
  // and one additional target into the production entry.
  await expect(entry.getByText(`→ ${mountainName}`, { exact: true })).toHaveCount(2);
  await expect(entry.getByTestId("stack-read-ability")).toHaveCount(0);
  const more = entry.getByRole("button", { name: "+1 more", exact: true });
  const yieldControl = entry.getByRole("button", { name: "Auto-pass this trigger", exact: true });
  await hitTest(more);
  await hitTest(yieldControl);
  const description = entry.getByText(triggerText, { exact: true });
  await expect(description).toBeVisible();
  // Inspect every non-space glyph's painted location. Text presence alone
  // passes when z-30 corner buttons cover the z-10 description at this head.
  expect(await description.evaluate((element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let glyphs = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node.textContent ?? "";
      for (let index = 0; index < text.length; index++) {
        if (!text[index].trim()) continue;
        const range = document.createRange();
        range.setStart(node, index);
        range.setEnd(node, index + 1);
        const rect = range.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
        if (!hit || !element.contains(hit)) return false;
        glyphs++;
      }
    }
    return glyphs > 0;
  })).toBe(true);
  await tap(page, more);
  const targets = page.getByRole("dialog", { name: "All targets", exact: true });
  await expect(targets.locator("li")).toHaveText(targetIds.map(() => `→ ${mountainName}`));
  await page.keyboard.press("Escape");
  await tap(page, yieldControl);
  await expect(page.getByRole("menu", { name: "Auto-pass this trigger", exact: true })).toBeVisible();
});

test("review F3: narrowest panel keeps title/count and independent 44px header controls", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 740 });
  await loadBoard(page, { withShock: true });
  const panel = page.getByTestId("stack-panel");
  await expect(page.locator('[data-stack-entry="2"]')).toContainText("Shock");
  // Reach the narrow configuration before checking the actual hit boxes.
  // Width alone must not reject the reviewed head's even narrower panel.
  await waitForStill(panel);
  expect((await rectangle(panel)).width).toBeLessThanOrEqual(200.05);
  for (const side of ["left", "right"] as const) {
    const dock = page.getByRole("button", { name: `Dock stack on the ${side}`, exact: true });
    const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
    // Changing docks starts a new entrance spring. Neither measure nor tap
    // the header while it is still travelling across the board.
    await waitForStill(panel);
    const header = collapse.locator("..").locator("..");
    const [title, count, a, b] = await headerRectangles(header, "3");
    for (const box of [a, b]) {
      expect(box.width).toBeGreaterThanOrEqual(43.99); // Subpixel layout noise.
      expect(box.height).toBeGreaterThanOrEqual(43.99);
    }
    expect(a.x + a.width).toBeLessThanOrEqual(b.x + 0.05);
    await hitTest(dock);
    await hitTest(collapse);
    expect(title.x + title.width).toBeLessThanOrEqual(count.x + 0.05);
    expect(count.x + count.width).toBeLessThanOrEqual(a.x + 0.05);
    await tap(page, dock);
  }
  await waitForStill(panel);
  await tap(page, page.getByRole("button", { name: "Collapse stack panel", exact: true }));
  const tab = page.getByTestId("stack-collapsed-tab");
  // The tab appears while the collapse spring is still moving it. A tap aimed
  // at a position it is leaving would miss, so wait until it holds still.
  await waitForStill(tab);
  await tap(page, tab);
  await expect(page.getByRole("button", { name: "Collapse stack panel", exact: true })).toBeFocused();
});

test("review F4: covered Shock exposes a full 44px controller trigger without stealing adjacent controls", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await loadBoard(page, { withShock: true, coveredShock: true });
  const shock = page.locator('[data-stack-entry="2"]');
  const next = page.locator(`[data-stack-entry="${triggerId}"]`);
  expect(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)))
    .toBeLessThan(await next.evaluate((element) => Number(getComputedStyle(element).zIndex)));
  await expect(shock).toContainText("Shock");
  const tag = shock.getByRole("button", { name: longControllerName, exact: true });
  const box = await rectangle(tag);
  // The old name tooltip worked, but this production trigger was only 16px tall.
  expect(box.width).toBeGreaterThanOrEqual(43.99); // Subpixel layout noise.
  expect(box.height).toBeGreaterThanOrEqual(43.99);
  await hitTest(tag);
  await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
  await page.touchscreen.tap(box.x + box.width / 2, box.y + 40);
  await expect(shock.getByRole("tooltip")).toHaveText(longControllerName);
  await expect(tag).toBeFocused();
  expect(await shock.evaluate((element) => Number(getComputedStyle(element).zIndex)))
    .toBeGreaterThan(await next.evaluate((element) => Number(getComputedStyle(element).zIndex)));
  // Player-target labels come from WASM, not the controller-name helper's
  // viewer-relative "You". Verify the projected label before opening its dialog.
  await expect(shock.getByText("→ Player 0", { exact: true })).toHaveCount(1);
  const targets = shock.getByRole("button", { name: "All targets", exact: true });
  const targetBox = await rectangle(targets);
  expect(box.y + box.height).toBeLessThanOrEqual(targetBox.y);
  await hitTest(targets);
  await hitTest(page.getByRole("button", { name: "Collapse stack panel", exact: true }));
  await tap(page, targets);
  await expect(page.getByRole("dialog", { name: "All targets", exact: true }).locator("li")).toHaveText(["→ Player 0"]);
  expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
});

for (const targetCount of [1, 2] as const) {
  for (const paid of [false, true]) {
    test(`prereview F1: compact modal spell separates ${targetCount} targets, ${paid ? "paid chips" : "no paid chips"} and every selected mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 740 });
      await loadBoard(page, { modal: { targetCount, paid } });
      const entry = page.locator(`[data-stack-entry="${modalId}"]`);
      await expectCompactEntry(entry);
      await expect(entry).toContainText("Cryptic Command");
      const modes = entry.getByRole("region", { name: "Selected modes", exact: true });
      const expectedModes = [crypticModes[0], crypticModes[targetCount === 2 ? 1 : 3]];
      const expectedTargets = targetCount === 2 ? ["Shock", mountainName] : ["Shock"];
      await expect(modes.locator("li")).toHaveText(expectedModes);
      const chipLabels = [...expectedTargets.map((label) => `→ ${label}`), ...(paid ? ["4 mana", "1 colors"] : [])];
      for (const label of chipLabels) {
        const chip = entry.getByText(label, { exact: true });
        await expect(chip).toHaveCount(1);
        // The old independently anchored footer crosses the target/paid band.
        // Permit only subpixel noise, not a positive-area intersection.
        await expect.poll(async () => {
          const a = await rectangle(chip);
          const b = await rectangle(modes);
          return Math.min(
            Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x),
            Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y),
          );
        }).toBeLessThanOrEqual(0.05);
      }
      const all = entry.getByRole("button", { name: "All targets", exact: true });
      const control = await rectangle(all);
      expect(control.width).toBeGreaterThanOrEqual(43.99);
      expect(control.height).toBeGreaterThanOrEqual(43.99);
      await hitTest(all);
      // The modes heading and every mode must be readable, not just present
      // in the DOM. Scroll the bounded details as each glyph needs it;
      // native hit testing rejects clipping, horizontal overflow and occlusion.
      const texts = [
        // Target chips may truncate; their full text is asserted in the dialog.
        modes.getByText("Selected modes", { exact: true }),
        ...await modes.locator("li").all(),
      ];
      for (const text of texts) {
        expect(await text.evaluate((element) => {
          const viewport = element.closest<HTMLElement>('[data-testid="stack-spell-details"]')!;
          const box = viewport.getBoundingClientRect();
          const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
          let glyphs = 0;
          for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            const content = node.textContent ?? "";
            for (let index = 0; index < content.length; index++) {
              if (!content[index].trim()) continue;
              const range = document.createRange();
              range.setStart(node, index);
              range.setEnd(node, index + 1);
              const before = range.getBoundingClientRect();
              viewport.scrollTop += Math.ceil(Math.max(0, before.bottom - box.bottom)) - Math.ceil(Math.max(0, box.top - before.top));
              const rect = range.getBoundingClientRect();
              if (rect.width <= 0 || rect.height <= 0
                || rect.left < box.left - 0.05 || rect.right > box.right + 0.05
                || rect.top < box.top - 0.05 || rect.bottom > box.bottom + 0.05) return false;
              const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
              if (!hit || !element.contains(hit)) return false;
              glyphs++;
            }
          }
          return glyphs > 0;
        })).toBe(true);
      }
      await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
      await tap(page, all);
      const dialog = page.getByRole("dialog", { name: "All targets", exact: true });
      await expect(dialog.locator("li")).toHaveText(expectedTargets.map((label) => `→ ${label}`));
      await expect(page.locator("[data-card-preview]")).toHaveCount(0);
      await page.keyboard.press("Escape");
      await expect(all).toBeFocused();
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    });
  }
}

async function waitForStill(element: Locator) {
  await expect.poll(async () => {
    const a = await rectangle(element);
    await delay(200);
    const b = await rectangle(element);
    return Math.abs(a.x - b.x) + Math.abs(a.y - b.y)
      + Math.abs(a.width - b.width) + Math.abs(a.height - b.height);
  }).toBeLessThan(0.05);
}

for (const dock of ["left", "right"] as const) {
  for (const scale of stackScales) {
    test(`latest F1: adjacent ability controls belong to their own entry, ${dock}, ${scale}x`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 1000 });
      await loadBoard(page, { language: "ja", dock, scale, landfall: "hellkites", logPanelLastChoice: "closed" });
      const entries = [200, 201, 202].map((id) => page.locator(`[data-stack-entry="${id}"]`));
      const labels = ["Player 0", "Player 1", "Akoum Hellkite"];
      const controls = entries.map((entry) => [
        entry.getByRole("button", { name: "能力の原文とカード本文を見る", exact: true }),
        entry.getByRole("button", { name: "すべての対象", exact: true }),
        entry.getByRole("button", { name: "この誘発を自動パス", exact: true }),
      ]);
      // Reach: separate WASM-authored groups, not three fabricated display rows.
      for (const [index, entry] of entries.entries()) {
        await expect(entry).toContainText(hellkiteTrigger);
        await expect(entry.getByText(`→ ${labels[index]}`, { exact: true })).toHaveCount(1);
      }
      if (scale === 0.5) for (const entry of entries) await expectCompactEntry(entry);
      await page.evaluate(() => { (window as unknown as EngineObservation).stackReviewMessages = []; });
      for (const width of boardWidths) {
        await page.setViewportSize({ width, height: 1000 });
        await waitForStill(entries[2]);
        // All pairs, not just the reported lower-yield/upper-target pair.
        const boxes = await Promise.all(controls.flat().map(rectangle));
        for (const [index, a] of boxes.entries()) {
          expect(a.width).toBeGreaterThanOrEqual(43.99);
          expect(a.height).toBeGreaterThanOrEqual(43.99);
          for (const b of boxes.slice(index + 1)) {
            expect(Math.min(
              Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x),
              Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y),
            )).toBeLessThanOrEqual(0.05);
          }
        }
        for (const [entryIndex, row] of controls.entries()) {
          for (const [slot, control] of row.entries()) {
            await control.scrollIntoViewIfNeeded();
            await waitForStill(control);
            await tap(page, control);
            // An adjacent entry opening an identically named surface is wrong.
            await expect(control).toHaveAttribute("aria-expanded", "true");
            for (const other of controls.filter((_, index) => index !== entryIndex)) {
              await expect(other[slot]).toHaveAttribute("aria-expanded", "false");
            }
            if (slot === 0) {
              await expect(page.getByRole("dialog")).toContainText(hellkiteJapanese);
            } else if (slot === 1) {
              await expect(page.getByRole("dialog").locator("li")).toHaveText([`→ ${labels[entryIndex]}`]);
            } else {
              await expect(page.getByRole("menu", { name: "この誘発を自動パス", exact: true })).toBeVisible();
              await expect(page.getByRole("dialog")).toHaveCount(0);
            }
            await page.keyboard.press("Escape");
            await expect(control).toHaveAttribute("aria-expanded", "false");
          }
        }
      }
      expect(await page.evaluate(() => (window as unknown as EngineObservation).stackReviewMessages)).toEqual([]);
    });

    test(`latest F2: bounded header and rail, ${dock}, ${scale}x`, async ({ page }) => {
      await page.setViewportSize({ width: 320, height: 844 });
      await loadBoard(page, { dock, scale, landfall: "geopede", logPanelLastChoice: "closed" });
      const entry = page.locator('[data-stack-entry="200"]');
      await expect(entry).toContainText(geopedeTrigger);
      await expect(entry).toHaveAccessibleName(/Tunneling Geopede/);
      // Premise: the persisted supported 2x setting really reached a large
      // card. Do not let a preference-migration/reset silently test 0.5x.
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!)
        .state.flexLayout.scales.stack)).toBe(scale);
      if (scale === 2) expect((await rectangle(entry)).width).toBeGreaterThan(200);
      const panel = page.getByTestId("stack-panel");
      const board = panel.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " contain-paint ")][1]');
      for (const width of boardWidths) {
        await page.setViewportSize({ width, height: 844 });
        await waitForStill(panel);
        const bounds = await rectangle(board);
        const frame = await rectangle(panel);
        expect(frame.x).toBeGreaterThanOrEqual(bounds.x - 0.05);
        expect(frame.x + frame.width).toBeLessThanOrEqual(bounds.x + bounds.width + 0.05);
        const swap = page.getByRole("button", { name: `Dock stack on the ${dock === "left" ? "right" : "left"}`, exact: true });
        const collapse = page.getByRole("button", { name: "Collapse stack panel", exact: true });
        const header = collapse.locator("..").locator("..");
        const boxes = await headerRectangles(header, "1");
        for (const [index, box] of boxes.entries()) {
          expect(box.x).toBeGreaterThanOrEqual(bounds.x - 0.05);
          expect(box.x + box.width).toBeLessThanOrEqual(bounds.x + bounds.width + 0.05);
          if (index > 0) expect(boxes[index - 1].x + boxes[index - 1].width).toBeLessThanOrEqual(box.x + 0.05);
          if (index >= 2) {
            expect(box.width).toBeGreaterThanOrEqual(43.99);
            expect(box.height).toBeGreaterThanOrEqual(43.99);
          }
        }
        await hitTest(swap);
        await hitTest(collapse);
        const yieldControl = entry.getByRole("button", { name: "Auto-pass this trigger", exact: true });
        await yieldControl.scrollIntoViewIfNeeded();
        await waitForStill(yieldControl);
        await tap(page, yieldControl);
        await expect(page.getByRole("menu", { name: "Auto-pass this trigger", exact: true })).toBeVisible();
        await page.keyboard.press("Escape");
        await tap(page, collapse);
        const tab = page.getByTestId("stack-collapsed-tab");
        await waitForStill(tab);
        await tap(page, tab);
        await waitForStill(panel);
        await expect(collapse).toBeFocused();
        // Exercise the real dock action, then restore this matrix's dock.
        await tap(page, swap);
        const back = page.getByRole("button", { name: `Dock stack on the ${dock}`, exact: true });
        await waitForStill(back);
        await tap(page, back);
        await waitForStill(panel);
      }
    });
  }
}
