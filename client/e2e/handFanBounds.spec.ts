// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

// A large hand must stay between the pile cluster and the action rail, with the
// game log docked (its default). Loaded through the shipped Load Game State UI.
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> };
};
const native = envelope.data.state;

type ClosingDrawerWindow = Window & {
  __closingDrawerClock: { hold(): void; release(): void };
  __closingDrawerObserver?: MutationObserver;
};
const forest = {
  name: "Forest", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};

function stateWithHand(cards: number) {
  const ids = Array.from({ length: cards }, (_, index) => index + 1);
  const objects = Object.fromEntries(ids.map((id) => [id, {
    id, card_id: id, owner: 0, controller: 0, zone: "Hand", tapped: false, face_down: false,
    flipped: false, transformed: false, damage_marked: 0, dealt_deathtouch_damage: false,
    attached_to: null, attachments: [], counters: {}, name: forest.name, power: null,
    toughness: null, loyalty: null, card_types: forest.card_type, mana_cost: forest.mana_cost,
    keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [],
    static_definitions: [], color: [], base_power: null, base_toughness: null,
    base_keywords: [], base_color: [], timestamp: id, entered_battlefield_turn: null,
  }]));
  return {
    ...native,
    objects, battlefield: [], stack: [], exile: [], command_zone: [], next_object_id: cards + 1,
    players: native.players.map((player, seat) => ({ ...player, hand: seat === 0 ? ids : [], library: [], graveyard: [] })),
    phase: "PreCombatMain", active_player: 0, priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

/** `cards` in hand, with a card or two in the library and graveyard so both piles draw. */
function stateWithPiles(cards: number) {
  const state = stateWithHand(cards + 3);
  const [library, ...graveyard] = [cards + 1, cards + 2, cards + 3];
  const objects = state.objects as unknown as Record<number, { zone: string }>;
  objects[library].zone = "Library";
  for (const id of graveyard) objects[id].zone = "Graveyard";
  return {
    ...state,
    players: state.players.map((player, seat) => seat === 0
      ? { ...player, hand: (player.hand as number[]).slice(0, cards), library: [library], graveyard }
      : player),
  };
}

// The 60- and 90-card hands at 1024px are past what overlap alone can fit.
for (const [width, height, cards] of [[1280, 800, 24], [1280, 800, 40], [1024, 768, 60], [1024, 768, 90]] as const) {
  test(`${width}x${height}: a ${cards}-card hand stays inside its slot with the game log docked`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
    await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
    await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
    await page.addInitScript(() => {
      localStorage.setItem("phase-preferences", JSON.stringify({
        version: 41,
        state: {
          language: "en", animationSpeedMultiplier: 0, cardPreviewMode: "side",
          boardBackground: "none", nativeEngineEnabled: false, logPanelLastChoice: "open",
          priorityPassingMode: "FullControl",
        },
      }));
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(stateWithPiles(cards)));
    await page.getByRole("button", { name: "Load", exact: true }).click();
    await expect(page.locator("[data-hand-card]")).toHaveCount(cards);

    await expect(async () => {
      const read = await page.evaluate(() => {
        const row = document.querySelector<HTMLElement>('[data-flex-zone="playerHandRow"]')!;
        const box = row.getBoundingClientRect();
        const style = getComputedStyle(row);
        const faces = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
        const rects = faces.map((face) => face.getBoundingClientRect());
        return {
          logWidth: getComputedStyle(row).getPropertyValue("--game-log-width").trim(),
          slotLeft: box.left + parseFloat(style.paddingLeft),
          slotRight: box.right - parseFloat(style.paddingRight),
          left: Math.min(...rects.map((rect) => rect.left)),
          right: Math.max(...rects.map((rect) => rect.right)),
        };
      });
      expect(read.logWidth).toBe("20rem");
      // The painted boxes already include each card's tilt; 1px is rounding.
      expect(read.left).toBeGreaterThanOrEqual(read.slotLeft - 1);
      expect(read.right).toBeLessThanOrEqual(read.slotRight + 1);
    }).toPass({ timeout: 10_000 });

    // The pile cluster and the action rail on either side still take the pointer.
    for (const area of ['[data-flex-zone="playerPiles"]', "[data-mobile-action-right]"]) {
      await expect.poll(() => page.evaluate((selector) => {
        const buttons = Array.from(document.querySelectorAll<HTMLElement>(`${selector} button`))
          .filter((button) => button.getBoundingClientRect().width > 0);
        const covered = buttons.filter((button) => {
          const box = button.getBoundingClientRect();
          return !button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
        });
        return { some: buttons.length > 0, covered: covered.map((button) => button.getAttribute("aria-label") ?? button.textContent) };
      }, area), { message: area }).toEqual({ some: true, covered: [] });
    }
  });
}

// The companion and the castable wings share the hand's row, each starting clear
// of the run before it, so the whole row has to fit and not the hand alone.
const island = {
  power: null, toughness: null, loyalty: null, defense: null, triggers: [], static_abilities: [], replacements: [],
  name: "Island", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
  oracle_text: "({T}: Add {U}.)", keywords: [],
  abilities: [{ kind: "Activated", effect: { type: "Mana", produced: { type: "Fixed", colors: ["Blue"] } }, cost: { type: "Tap" }, is_mana_ability: true }],
};
const thinkTwice = {
  power: null, toughness: null, loyalty: null, defense: null, triggers: [], static_abilities: [], replacements: [],
  name: "Think Twice", mana_cost: { type: "Cost", shards: ["Blue"], generic: 1 },
  card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  oracle_text: "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
  keywords: [{ Flashback: { type: "Mana", data: { type: "Cost", shards: ["Blue"], generic: 2 } } }],
  abilities: [{ kind: "Spell", effect: { type: "Draw", count: { type: "Fixed", value: 1 }, target: { type: "Controller" } }, description: "Draw a card." }],
};
const kaheera = {
  name: "Kaheera, the Orphanguard", mana_cost: { type: "Cost", shards: ["GreenWhite", "GreenWhite"], generic: 1 },
  card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Cat", "Beast"] },
  power: { type: "Fixed", value: 3 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null,
  oracle_text: "Companion — Each creature card in your starting deck is a Cat, Elemental, Nightmare, Dinosaur, or Beast card. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nVigilance\nEach other creature you control that's a Cat, Elemental, Nightmare, Dinosaur, or Beast gets +1/+1 and has vigilance.",
  keywords: ["Vigilance"], abilities: [], triggers: [], static_abilities: [], replacements: [],
};

function stateWithWings(cards: number, flashbacks = 1, islands = 3) {
  const state = stateWithHand(cards);
  const hand = state.objects as unknown as Record<number, Record<string, unknown>>;
  const object = (id: number, zone: string, face: { name: string; mana_cost: unknown; card_type: unknown; keywords: unknown; abilities: unknown }) => ({
    ...hand[1], id, card_id: id, timestamp: id, zone, name: face.name, mana_cost: face.mana_cost,
    card_types: face.card_type, keywords: face.keywords, base_keywords: face.keywords, abilities: face.abilities,
  });
  const lands = Array.from({ length: islands }, (_, index) => cards + 1 + index);
  const graveyard = Array.from({ length: flashbacks }, (_, index) => cards + islands + 1 + index);
  return {
    ...state,
    objects: {
      ...state.objects,
      ...Object.fromEntries(lands.map((id) => [id, { ...object(id, "Battlefield", island), entered_battlefield_turn: 0 }])),
      ...Object.fromEntries(graveyard.map((id) => [id, object(id, "Graveyard", thinkTwice)])),
    },
    battlefield: lands,
    next_object_id: cards + islands + flashbacks + 1,
    players: state.players.map((player, seat) => seat === 0
      ? { ...player, graveyard, companion: { card: { card: kaheera, count: 1 }, used: false } }
      : player),
  };
}

// A crowded fan leaves thin strips, too thin for a finger. The hand drawer is the
// touch surface then, so it has to reach every hand card and every castable wing.
test.describe("touch tablet", () => {
  test.use({ viewport: { width: 1024, height: 768 }, hasTouch: true });

  test("every hand and wing card of a dense hand has its own 44px target in the drawer", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest, island, "think twice": thinkTwice } }));
    await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
    await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
    await page.addInitScript(() => {
      localStorage.setItem("phase-preferences", JSON.stringify({
        version: 41,
        state: {
          language: "en", animationSpeedMultiplier: 0, boardBackground: "none", nativeEngineEnabled: false,
          logPanelLastChoice: "closed", priorityPassingMode: "FullControl",
        },
      }));
      // Hold the hand drawer's exit open deterministically. hold() freezes the
      // page's animation clock (Motion's JS springs read performance.now and the
      // rAF timestamp) and slows the WAAPI animations of the closing drawer and
      // backdrop, so the closing dialog stays mounted until release().
      const realNow = performance.now.bind(performance);
      const realRaf = window.requestAnimationFrame.bind(window);
      let frozen = false;
      let frozenAt = 0;
      let wallFrozenAt = 0;
      let offset = 0;
      let watching = 0;
      const slowed = new Set<Animation>();
      const logicalNow = () => realNow() - offset;
      Object.defineProperty(performance, "now", {
        configurable: true,
        value: () => (frozen ? frozenAt : logicalNow()),
      });
      window.requestAnimationFrame = (callback: FrameRequestCallback) =>
        realRaf((timestamp) => callback(frozen ? frozenAt : timestamp - offset));
      const slowDrawer = () => {
        if (!frozen) return;
        const closing = document.querySelector('[data-hand-drawer-state="closing"]');
        if (closing !== null) {
          const backdrop = closing.previousElementSibling;
          for (const animation of document.getAnimations()) {
            const target = animation.effect instanceof KeyframeEffect ? animation.effect.target : null;
            if (!(target instanceof Element)) continue;
            if (target !== closing && target !== backdrop && !closing.contains(target)) continue;
            if (!slowed.has(animation)) {
              if (animation.playState === "idle" || animation.playState === "finished") continue;
              if (animation.playbackRate === 1) animation.playbackRate = 0.001;
              slowed.add(animation);
            }
          }
        }
        watching = realRaf(slowDrawer);
      };
      const clock = {
        hold() {
          if (frozen) return;
          frozenAt = logicalNow();
          wallFrozenAt = realNow();
          frozen = true;
          slowDrawer();
        },
        release() {
          if (!frozen) return;
          frozen = false;
          cancelAnimationFrame(watching);
          for (const animation of slowed) {
            if (animation.playState !== "idle") animation.playbackRate = 1;
          }
          slowed.clear();
          offset += realNow() - wallFrozenAt;
        },
      };
      (window as unknown as ClosingDrawerWindow).__closingDrawerClock = clock;
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(stateWithBothWings(14, 6, 8)));
    await page.getByRole("button", { name: "Load", exact: true }).click();
    await expect(page.locator('[data-zone-fan-card="Graveyard"]')).toHaveCount(6);
    expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);

    await page.getByRole("button", { name: /View full hand/ }).tap();
    const targets = page.getByRole("dialog").locator("button[data-object-id]");
    await expect(targets).toHaveCount(21);
    for (const target of await targets.all()) {
      await target.scrollIntoViewIfNeeded();
      // The whole 44px square in the card's middle belongs to that card.
      await expect.poll(() => target.evaluate((card) => {
        const box = card.getBoundingClientRect();
        const x = box.left + box.width / 2;
        const y = box.top + box.height / 2;
        return [[0, 0], [-22, -22], [21, -22], [-22, 21], [21, 21]]
          .every(([dx, dy]) => card.contains(document.elementFromPoint(x + dx, y + dy)));
      })).toBe(true);
    }

    /** Holds the closing drawer mounted as soon as a play closes it, so the next
     *  reopen tap lands while the old drawer and its backdrop are still in the DOM. */
    const armClosingDrawerHold = () => page.evaluate(() => {
      const w = window as unknown as ClosingDrawerWindow;
      w.__closingDrawerObserver?.disconnect();
      const observer = new MutationObserver(() => {
        if (document.querySelector('[role="dialog"][data-hand-drawer-state="closing"]') === null) return;
        w.__closingDrawerClock.hold();
        observer.disconnect();
        w.__closingDrawerObserver = undefined;
      });
      observer.observe(document.body, {
        subtree: true, childList: true, attributes: true, attributeFilter: ["data-hand-drawer-state"],
      });
      w.__closingDrawerObserver = observer;
    });
    const releaseClosingDrawerHold = () => page.evaluate(() => {
      const w = window as unknown as ClosingDrawerWindow;
      w.__closingDrawerObserver?.disconnect();
      w.__closingDrawerObserver = undefined;
      w.__closingDrawerClock.release();
    });

    // A tap selects exactly the card under the finger: a hand land is played,
    // then a card from each wing is cast and lands on the stack under its own id.
    const handCard = targets.nth(9);
    const handId = await handCard.getAttribute("data-object-id");
    await armClosingDrawerHold();
    await handCard.tap();
    await expect(page.locator(`[data-player-hand] [data-object-id="${handId}"]`)).toHaveCount(0);
    await expect(page.locator("[data-hand-card]")).toHaveCount(13);
    // The play closed the drawer: any copy still fading out is inert, not an open drawer.
    await expect(page.locator('[data-hand-drawer-state="open"]')).toHaveCount(0);

    for (const [index, zone] of (["graveyard", "exile"] as const).entries()) {
      // The reopen tap must land while the old closing drawer is still mounted,
      // with its backdrop inert above the button.
      await expect(page.locator('[role="dialog"][data-hand-drawer-state="closing"]')).toHaveCount(1);
      await expect(page.locator('[role="dialog"][data-hand-drawer-state="closing"][inert]')).toHaveCount(1);
      await page.getByRole("button", { name: /View full hand/ }).tap();
      await releaseClosingDrawerHold();
      // The reopen is immediate: exactly one dialog is live and open; the old
      // closing drawer is gone or inert, never a second live dialog.
      const openDrawer = page.locator('[role="dialog"]:not([inert])');
      await expect(openDrawer).toHaveCount(1);
      await expect(openDrawer).toHaveAttribute("data-hand-drawer-state", "open");
      await expect(page.locator('[role="dialog"][data-hand-drawer-state="closing"]:not([inert])')).toHaveCount(0);
      await expect(page.locator('[role="dialog"][inert]:not([data-hand-drawer-state="closing"])')).toHaveCount(0);
      expect(await page.locator('[role="dialog"][data-hand-drawer-state="closing"]').count()).toBeLessThanOrEqual(1);
      const wingCard = openDrawer.locator(`[data-drawer-wing="${zone}"] button`).last();
      const wingId = await wingCard.getAttribute("data-object-id");
      if (index === 0) await armClosingDrawerHold();
      await wingCard.tap();
      await expect(page.locator(`[data-stack-entry="${wingId}"]`)).toHaveCount(1);
      // The cast is paid, not stalled at its announcement: priority is back.
      await expect(page.getByRole("button", { name: "Resolve", exact: true })).toBeEnabled();
    }
  });
});

/** `stateWithWings` with one exiled adventurer the engine lets its owner cast. */
function stateWithBothWings(cards: number, flashbacks: number, islands: number) {
  const state = stateWithWings(cards, flashbacks, islands);
  const id = state.next_object_id;
  const hand = state.objects as unknown as Record<number, Record<string, unknown>>;
  const cardTypes = { supertypes: [], core_types: ["Creature"], subtypes: ["Faerie", "Rogue"] };
  const exiled = {
    ...hand[1], id, card_id: id, timestamp: id, zone: "Exile", name: "Brazen Borrower", card_types: cardTypes,
    mana_cost: { type: "Cost", generic: 1, shards: ["Blue", "Blue"] },
    keywords: ["Flash", "Flying"], base_keywords: ["Flash", "Flying"], casting_permissions: [{ type: "AdventureCreature" }],
  };
  return { ...state, objects: { ...state.objects, [id]: exiled }, exile: [id], next_object_id: id + 1 };
}

// Many bordered cards at the width cap: any width a card adds of its own adds up.
for (const [width, height, hand, flashbacks] of [[1024, 768, 7, 1], [1280, 800, 1, 40]] as const) test(`an unused companion, ${hand} in hand and ${flashbacks} flashback stay inside the slot`, async ({ page }) => {
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest, island, "think twice": thinkTwice } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", animationSpeedMultiplier: 0, cardPreviewMode: "side",
        boardBackground: "none", nativeEngineEnabled: false, logPanelLastChoice: "open",
        priorityPassingMode: "FullControl",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateWithWings(hand, flashbacks)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  // The hand, the engine-offered flashback cards and the companion.
  await expect(page.locator('[data-zone-fan-card="Graveyard"]')).toHaveCount(flashbacks);
  await expect(page.locator("[data-hand-lift] > *")).toHaveCount(hand + flashbacks + 1);

  await expect(async () => {
    const read = await page.evaluate(() => {
      const row = document.querySelector<HTMLElement>('[data-flex-zone="playerHandRow"]')!;
      const box = row.getBoundingClientRect();
      const style = getComputedStyle(row);
      const origin = document.querySelector<HTMLElement>("[data-hand-lift]")!.getBoundingClientRect().left;
      const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-lift] > *"));
      return {
        slotLeft: box.left + parseFloat(style.paddingLeft),
        slotRight: box.right - parseFloat(style.paddingRight),
        // Layout boxes, so a tilted card's corners are not counted.
        left: origin + Math.min(...cards.map((card) => card.offsetLeft)),
        right: origin + Math.max(...cards.map((card) => card.offsetLeft + card.offsetWidth)),
      };
    });
    expect(read.left).toBeGreaterThanOrEqual(read.slotLeft - 1);
    expect(read.right).toBeLessThanOrEqual(read.slotRight + 1);
  }).toPass({ timeout: 10_000 });
});

// With motion on, the fan tilt is drawn inside the carried face, so the straighten
// has to reach it there. Every other case here runs with motion off.
test("motion on: a hovered or dragged slim card stands upright, then tilts back", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", animationSpeedMultiplier: 1, cardPreviewMode: "side",
        boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateWithHand(7)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(7);

  /** The painted face's angle in degrees and its scale, through every transform above it. */
  const pose = () => page.evaluate(() => {
    const cards = document.querySelectorAll<HTMLElement>("[data-hand-card]");
    let matrix = new DOMMatrix();
    for (let el: HTMLElement | null = cards[cards.length - 1].querySelector<HTMLElement>("[data-hand-card-face]"); el; el = el.parentElement) {
      const transform = getComputedStyle(el).transform;
      if (transform !== "none") matrix = new DOMMatrix(transform).multiply(matrix);
    }
    return { angle: (Math.atan2(matrix.m12, matrix.m11) * 180) / Math.PI, scale: Math.hypot(matrix.m11, matrix.m12) };
  });
  const tilt = async () => Math.abs((await pose()).angle);

  await expect.poll(tilt).toBeGreaterThan(2);
  // Let the deal-in finish: a point measured while the card moves is stale.
  await page.waitForTimeout(2_000);
  // The last card lies on top. Aim where it really takes the pointer: the slim bar
  // hides its lower part and a tilted box has empty corners.
  const { x, y } = await page.evaluate(() => {
    const cards = document.querySelectorAll<HTMLElement>("[data-hand-card]");
    const card = cards[cards.length - 1];
    const box = card.getBoundingClientRect();
    for (let y = Math.ceil(box.top) + 30; y < box.bottom; y += 4) {
      const hits: number[] = [];
      for (let x = Math.ceil(box.left); x < box.right; x++) {
        if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card) hits.push(x);
      }
      if (hits.length > 40) return { x: hits[Math.floor(hits.length / 2)], y };
    }
    throw new Error("the last hand card takes the pointer nowhere");
  });
  await page.mouse.move(x, y, { steps: 4 });
  await expect.poll(tilt, { timeout: 5_000 }).toBeLessThan(0.5);

  await page.mouse.down();
  await page.mouse.move(x, y - 40, { steps: 8 });
  // Held still, the carry's roll settles and the face stays upright, scaled once.
  await expect.poll(tilt, { timeout: 5_000 }).toBeLessThan(1.5);
  await page.waitForTimeout(600);
  const held = await pose();
  expect(Math.abs(held.angle)).toBeLessThan(1.5);
  expect(held.scale).toBeLessThan(1.33);
  await page.mouse.up();

  await page.mouse.move(720, 200, { steps: 4 });
  await expect.poll(tilt, { timeout: 5_000 }).toBeGreaterThan(2);
});

// Portrait raises the fan clear of the docked bar; the organizer must rise with it.
test("portrait: no hand card covers the organizer button", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 1366 });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: { language: "en", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl" },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateWithHand(7)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(7);
  // Past the deal-in: until the cards land, nothing covers anything.
  await page.waitForTimeout(2_000);
  const button = page.getByRole("button", { name: "Organize hand" });
  await expect.poll(() => button.evaluate((el) => {
    const box = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
  }), { timeout: 10_000 }).toBe(true);
});
