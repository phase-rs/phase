// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
// A card that melds or turns over is on the board from its update on, so it can be picked there while its picture still loads
// and moves. A melded permanent's picture slides in from the forge; the permanent itself stands in its place. A card turned face
// up shows its old face until its picture is there, with its target outline over it.
//
// State: the joined game's own WebSocket adapter, board and animation overlay. Playwright sends the server's frames and never
// answers the new face's picture, so each wait lasts its whole 1.5 s. Card types and stats are the printed ones.
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const nativeDefaults = (readContract("state_update.json").data as { state: Record<string, unknown> }).state;
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (nativeDefaults.players as Record<string, unknown>[])[0];

const CARD = 200;
const PARTNER = 201;
const RANCOR = 202;
const BOOMERANG = 210;
const FIRST_LAND = 300;
const TOWNSHIP = "Hanweir, the Writhing Township";
// Battlements starts at 1, goes to exile, then returns as the Township.
const TOWNSHIP_INCARNATION = 3;
const TRICKSTER = "Coral Trickster";
const ARLINN_FRONT = "Arlinn Kord";
const ARLINN_BACK = "Arlinn, Embraced by the Moon";
const ARLINN_ORACLE = "6bb7d0df-7a9f-4e17-8c31-7628c4b12356";
const printedRefs = {
  "Hanweir Battlements": "0e735ba6-7fd1-4d12-b20c-21525dc1e2b5",
  "Hanweir Garrison": "7cb29569-48e1-4782-9906-fad155ebfafe",
  [TOWNSHIP]: "f4905c40-003e-4992-b8d7-3f07ba09c686",
  [TRICKSTER]: "11a163cc-ade3-4b55-b50e-3b3bf7e1962c",
  Rancor: "9d2d6479-531c-4ce1-b52b-00e36fa63b64",
  Indestructibility: "9aaa0a28-e342-48bd-8f59-0cd289491f98",
};
const printedRef = (name: keyof typeof printedRefs) => ({ oracle_id: printedRefs[name], face_name: name });
const noCost = { type: "NoCost" };
const cost = (generic: number, ...shards: string[]) => ({ type: "Cost", shards, generic });
const tricksterMorph = { Morph: cost(0, "Blue") };

function permanent(id: number, name: string, coreType: "Land" | "Creature" | "Enchantment" | "Planeswalker" | "Instant", subtypes: string[], stats: [number, number] | null, overrides: Record<string, unknown> = {}) {
  const types = { supertypes: [], core_types: [coreType], subtypes };
  const [power, toughness] = stats ?? [null, null];
  const manaCost = name === TRICKSTER ? cost(1, "Blue") : noCost;
  const ref = Object.hasOwn(printedRefs, name) ? printedRef(name as keyof typeof printedRefs) : null;
  const keywords = name === TRICKSTER ? [tricksterMorph] : [];
  return {
    ...nativeObjectDefaults, id, card_id: id, owner: 0, controller: 0, zone: "Battlefield", name, base_name: name,
    card_types: types, base_card_types: types, power, base_power: power, toughness, base_toughness: toughness,
    color: [], base_color: [], keywords, base_keywords: keywords, timestamp: 1, entered_battlefield_turn: 1, incarnation: 1,
    mana_cost: manaCost, base_mana_cost: manaCost, printed_ref: ref, base_printed_ref: ref, display_source: "Card", face_down: false,
    // The server marks each card the viewer may see; a card without it has no name or face to show.
    display_visible_to_viewer: true, ...overrides,
  };
}

const townshipTypes = { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Eldrazi", "Ooze"] };
const townshipFace = {
  name: TOWNSHIP, card_types: townshipTypes, power: 7, toughness: 4, loyalty: null,
  color: [], mana_cost: noCost, keywords: ["Trample", "Haste"], printed_ref: printedRef(TOWNSHIP),
  layout_kind: "Meld", abilities: [], trigger_definitions: [], replacement_definitions: [], static_definitions: [],
};
const battlements = permanent(CARD, "Hanweir Battlements", "Land", [], null, { back_face: townshipFace });
const garrison = permanent(PARTNER, "Hanweir Garrison", "Creature", ["Human", "Soldier"], [2, 3], {
  color: ["Red"], base_color: ["Red"], mana_cost: cost(2, "Red"), base_mana_cost: cost(2, "Red"),
  back_face: townshipFace,
});
// The result's display identity comes from the meld layer. Neither component transforms.
const township = (overrides: Record<string, unknown> = {}) => permanent(CARD, TOWNSHIP, "Creature", ["Eldrazi", "Ooze"], [7, 4], {
  ...battlements, ...townshipFace, incarnation: TOWNSHIP_INCARNATION, tapped: false, transformed: false, merge_kind: "Meld",
  merged_components: [CARD, PARTNER], entered_battlefield_turn: 21, ...overrides,
});

function faceDownTrickster(withRancor = false) {
  return permanent(CARD, TRICKSTER, "Creature", [], [2, 2], {
    face_down: true, face_down_cause: "Morph", mana_cost: noCost, base_mana_cost: noCost,
    base_keywords: [], keywords: withRancor ? ["Trample"] : [],
    power: withRancor ? 4 : 2, attachments: withRancor ? [RANCOR] : [],
    // The controller's view retains the printed identity while the public body is a colorless 2/2.
    back_face: {
      name: TRICKSTER, power: 2, toughness: 1, loyalty: null, color: ["Blue"], mana_cost: cost(1, "Blue"),
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Merfolk", "Rogue"] },
      keywords: [tricksterMorph], printed_ref: printedRef(TRICKSTER),
      abilities: [], trigger_definitions: [], replacement_definitions: [], static_definitions: [],
    },
  });
}

const basics = ["Forest", "Island", "Swamp", "Mountain"];
const turnLands = [...basics, "Azorius Chancery"];
// Keep five separate supporting lands in either fixture. Lotus Field ({R}{R}{R})
// and Boros Garrison ({R}{W}) pay {3}{R}{R} while Battlements taps for its activation.
// Island and Azorius Chancery ({W}{U}) are still untapped at Boomerang's target prompt.
const meldLands = ["Forest", "Island", "Lotus Field", "Boros Garrison", "Azorius Chancery"];

function boardLands(cards: ReturnType<typeof permanent>[]) {
  const melded = cards.some((card) => card.name === TOWNSHIP);
  const withBattlements = cards.some((card) => card.name === battlements.name);
  const tapped = new Set<string>();
  if (melded) {
    tapped.add("Lotus Field");
    tapped.add("Boros Garrison");
    // Each Aura test branches from the meld without casting Boomerang first.
    const aura = cards.find((card) => card.id === RANCOR);
    if (aura) tapped.add("Forest");
    if (aura?.name === "Indestructibility") {
      tapped.add("Island");
      tapped.add("Azorius Chancery");
    }
  }
  if (cards.some((card) => card.name === TRICKSTER && !card.face_down)) tapped.add("Island");
  if (cards.some((card) => card.name === "Ashcoat Bear")) {
    tapped.add("Forest");
    tapped.add("Swamp");
  }
  return (melded || withBattlements ? meldLands : turnLands).map((name, index) => {
    const basic = basics.includes(name);
    const keywords = name === "Lotus Field" ? ["Hexproof"] : [];
    const land = permanent(FIRST_LAND + index, name, "Land", basic ? [name] : [], null, {
      tapped: tapped.has(name), keywords, base_keywords: keywords,
    });
    const types = { ...land.card_types, supertypes: basic ? ["Basic"] : [] };
    return { ...land, card_types: types, base_card_types: types };
  });
}

/** The viewer's board; with `choosing`, they pick a target. Only a face-up Coral Trickster has its own trigger;
 *  every other pick is the viewer casting Boomerang ({U}{U} Instant, "Return target permanent to its owner's hand"). */
function boardState(cards: ReturnType<typeof permanent>[], choosing: boolean) {
  const objects = [...cards, ...boardLands(cards)];
  const legal = objects.map(({ id }) => ({ Object: id }));
  const trickster = choosing ? cards.find((card) => card.name === TRICKSTER && !card.face_down) : undefined;
  const casting = choosing && !trickster;
  const blueBlue = cost(0, "Blue", "Blue");
  const boomerang = permanent(BOOMERANG, "Boomerang", "Instant", [], null, {
    zone: "Hand", entered_battlefield_turn: null, color: ["Blue"], base_color: ["Blue"],
    mana_cost: blueBlue, base_mana_cost: blueBlue,
  });
  // Garrison moves to exile, then is absorbed without another zone change.
  const absorbed = cards.some((card) => card.name === TOWNSHIP) ? [{ ...garrison, incarnation: 2 }] : [];
  const visibleObjects = [...objects, ...absorbed, ...(casting ? [boomerang] : [])];
  const turnedFaceUp = trickster && {
    type: "TurnedFaceUp", data: { object_id: trickster.id, incarnation: trickster.incarnation, zone: "Battlefield" },
  };
  const targetSlots = [{ legal_targets: legal, optional: false }];
  const selection = { current_slot: 0, selected_slots: [], current_legal_targets: legal };
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 21, active_player: 0, phase: "PreCombatMain",
    players: [0, 1].map((id) => ({
      ...nativePlayerDefaults, id, life: 20, library: [], hand: casting && id === 0 ? [BOOMERANG] : [], graveyard: [],
    })),
    seat_order: [0, 1],
    objects: Object.fromEntries(visibleObjects.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    // CR 601.2a puts the announced spell on the stack. The engine shows it as a provisional stack entry
    // and leaves the card in its origin zone until the cast is final.
    stack: casting ? [{ id: BOOMERANG, source_id: BOOMERANG, controller: 0, kind: { type: "Spell", data: { card_id: BOOMERANG, casting_variant: "Normal", actual_mana_spent: 0 } } }] : [],
    exile: [], command_zone: [], next_object_id: 5000,
    priority_player: 0, priority_passes: [], priority_passing_modes: { 0: "FullControl" },
    has_pending_cast: casting, allows_cancel_cast: casting,
    waiting_for: !choosing
      ? { type: "Priority", data: { player: 0 } }
      : trickster
        ? {
            type: "TriggerTargetSelection",
            data: {
              player: 0, trigger_controller: 0, trigger_event: turnedFaceUp, trigger_events: [turnedFaceUp],
              target_slots: targetSlots, selection, source_id: trickster.id,
            },
          }
        : {
            type: "TargetSelection",
            data: {
              player: 0,
              pending_cast: {
                object_id: BOOMERANG, card_id: BOOMERANG,
                ability: {
                  effect: { type: "Bounce", target: { type: "Typed", type_filters: ["Permanent"], controller: null, properties: [] }, destination: null },
                  targets: [], source_id: BOOMERANG, description: "Return target permanent to its owner's hand.",
                },
                cost: blueBlue, base_cost: blueBlue, casting_variant: "Normal", origin_zone: "Hand",
              },
              target_slots: targetSlots, selection,
            },
          },
  };
}

interface Box { x: number; y: number; width: number; height: number }
/** One frame of the card's tile, from its update on. */
interface Frame { stage: "waiting" | "sliding" | "rest"; box: Box; hit: boolean }
/** What a press of the mouse met. */
interface Press { waiting: boolean; sliding: boolean; oldFace: boolean; outline: string | null; copyOpacity: string | null }
type Seen = Window & { __frames: Frame[]; __presses: Press[] };

/** Records the tile in every frame, and holds the sliding picture shortly after its start until `play` is called on it. */
async function watchTile(page: Page, incarnation: number) {
  await page.addInitScript(({ selector }) => {
    const seen = window as unknown as Seen;
    seen.__frames = [];
    seen.__presses = [];
    const tileOf = () => document.querySelector<HTMLElement>(selector);
    const frame = () => {
      const tile = tileOf();
      if (tile && !tile.classList.contains("invisible")) {
        const { x, y, width, height } = tile.getBoundingClientRect();
        const hit = document.elementFromPoint(x + width / 2, y + height / 2);
        seen.__frames.push({
          stage: tile.hasAttribute("data-tile-landing") ? "sliding" : tile.hasAttribute("data-tile-unpainted") ? "waiting" : "rest",
          box: { x, y, width, height }, hit: hit !== null && tile.contains(hit) && !hit.closest(".card-turn-copy"),
        });
      }
      requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
    document.addEventListener("click", () => {
      const tile = tileOf();
      const outline = tile?.querySelector<HTMLElement>(":scope > [data-card-affordance-highlight]");
      const copy = tile?.querySelector(":scope > .card-turn-copy");
      seen.__presses.push({
        waiting: tile?.hasAttribute("data-tile-unpainted") ?? false,
        sliding: tile?.hasAttribute("data-tile-landing") ?? false,
        oldFace: tile?.hasAttribute("data-card-turning") ?? false,
        outline: outline ? getComputedStyle(outline).opacity : null,
        copyOpacity: copy ? getComputedStyle(copy).opacity : null,
      });
    }, true);
    // Runs once the frame that starts the slide is done, before it is painted.
    new MutationObserver((changes) => {
      for (const { target } of changes) {
        if (!(target instanceof HTMLElement) || !target.hasAttribute("data-tile-landing")) continue;
        for (const animation of target.querySelector(":scope > .card-turn-copy")?.getAnimations() ?? []) {
          animation.pause();
          animation.currentTime = 20;
        }
      }
    }).observe(document, { subtree: true, attributes: true, attributeFilter: ["data-tile-landing"] });
  }, { selector: `[data-permanent-card="${CARD}"][data-object-incarnation="${incarnation}"]` });
}

const frames = (page: Page) => page.evaluate(() => (window as unknown as Seen).__frames);
const presses = (page: Page) => page.evaluate(() => (window as unknown as Seen).__presses);

const hostTile = `[data-permanent-card="${CARD}"]`;
const auraTile = `[data-permanent-card="${RANCOR}"]`;
// The art-crop frame is also present when its picture hasn't loaded and it paints the fallback.
const liveFace = ":scope > .rounded-lg.z-10 > .select-none";
const livePower = `${liveFace} [data-card-label="power"]`;
const liveLoyalty = `${liveFace} [data-loyalty-badge]`;
const slowPictureId = "00000000-0000-4000-8000-000000000000";
const arlinnArtId = "b37aa12c-a6b3-4cf8-b5a4-0a999ff12d02";
const imageFace = (id: string, side: "front" | "back" = "front") => ({
  normal: `https://cards.scryfall.io/normal/${side}/${id[0]}/${id[1]}/${id}.jpg`,
  art_crop: `https://cards.scryfall.io/art_crop/${side}/${id[0]}/${id[1]}/${id}.jpg`,
});

/** Joins the game, with the picture of `slow` never answered. */
async function join(page: Page, state: Record<string, unknown>, slow: string) {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  const imageRecord = (oracle_id: string, names: string[], faces: ReturnType<typeof imageFace>[], colors: string[] = []) => ({
    name: names.join(" // "), mana_cost: "", cmc: 0, type_line: "", colors, color_identity: colors, keywords: [],
    oracle_id, face_names: names.map((name) => name.toLowerCase()), faces, layout: "normal",
  });
  const records = [
    ...Object.entries(printedRefs).map(([name, id]) => imageRecord(id, [name], [imageFace(name === slow ? slowPictureId : id)])),
    ...[...new Set([...turnLands, ...meldLands]), "Boomerang"].map((name, index) => {
      const id = `00000000-0000-4000-8000-00000000001${index}`;
      return imageRecord(id, [name], [imageFace(id)]);
    }),
  ];
  if (slow === ARLINN_BACK) {
    records.push({
      ...imageRecord(ARLINN_ORACLE, [ARLINN_FRONT, ARLINN_BACK], [imageFace(arlinnArtId), imageFace(arlinnArtId, "back")], ["R", "G"]),
      layout: "transform", mana_cost: "{2}{R}{G}", cmc: 4, type_line: "Legendary Planeswalker — Arlinn",
    });
  }
  // Match the generated catalog: a canonical oracle key and name aliases that share one record.
  const images = Object.fromEntries(records.flatMap((record) => [
    [record.oracle_id, record], [record.name.toLowerCase(), record], [record.face_names[0], record],
  ]));
  const requests = new Set<string>();
  page.on("request", (request) => { requests.add(request.url()); });
  await page.route("https://{cards,backs}.scryfall.io/**", (route) => (
    route.request().url().endsWith(`/${slowPictureId}.jpg`)
    || (slow === ARLINN_BACK && route.request().url().includes(`/back/b/3/${arlinnArtId}.jpg`))
      ? undefined
      : route.fulfill({
          contentType: "image/svg+xml",
          body: '<svg xmlns="http://www.w3.org/2000/svg" width="626" height="457"><rect width="626" height="457" fill="#345"/></svg>',
        })
  ));
  const online = await openOnlineFixture(page, state, {
    database: {}, images, playerCount: 2,
    preferences: {
      animationSpeedMultiplier: 1, cardAnimationStyle: "classic", vfxQuality: "reduced", battlefieldCardDisplay: "art_crop",
      cardPreviewMode: "shift", collapseLands: "off",
    },
  });
  await expect(page.locator(`[data-permanent-card="${CARD}"]`)).toBeVisible();
  // Let the board's entrance settle.
  await page.waitForTimeout(1500);
  const picks = () => online.actions.flatMap(({ action }) => (action.type === "ChooseTarget" && action.data.target ? [action.data.target] : []));
  return { ...online, picks, requests };
}

/** Waits for the card's tile to carry `attribute`, and returns its place at once: the wait it opens lasts 1.5 s. */
async function placeOnce(page: Page, attribute: string): Promise<Box> {
  const found = await page.waitForFunction((selector) => {
    const box = document.querySelector(selector)?.getBoundingClientRect();
    return box ? { x: box.x, y: box.y, width: box.width, height: box.height } : null;
  }, `[data-permanent-card="${CARD}"][${attribute}]`, { polling: "raf", timeout: 30_000 });
  return (await found.jsonValue())!;
}

const middle = ({ x, y, width, height }: Box) => [x + width / 2, y + height / 2] as const;

test("a melded permanent is clicked where it stands while its picture loads and slides in, and not where the picture is", async ({ page }) => {
  await watchTile(page, TOWNSHIP_INCARNATION);
  const { deliver, picks, requests } = await join(page, boardState([battlements, garrison], false), TOWNSHIP);

  deliver(boardState([township()], true), [{ type: "Melded", data: { object_id: CARD, partner_id: PARTNER, controller: 0 } }]);

  const tile = page.locator(`[data-permanent-card="${CARD}"][data-object-incarnation="${TOWNSHIP_INCARNATION}"]`);
  const picture = tile.locator(":scope > .card-turn-copy");
  const place = await placeOnce(page, "data-tile-unpainted");
  await page.mouse.click(...middle(place));
  await expect.poll(picks).toEqual([{ Object: CARD }]);

  await expect(tile).toHaveAttribute("data-tile-landing", "");
  const townshipArt = imageFace(slowPictureId).art_crop;
  expect(requests.has(townshipArt), "the meld result art crop is requested").toBe(true);
  await expect(tile.locator(`${liveFace} img[alt="${TOWNSHIP}"]`), "the live Township tile uses the meld result art crop")
    .toHaveAttribute("src", townshipArt);
  await page.mouse.click(...middle(place));
  await expect.poll(picks).toEqual([{ Object: CARD }, { Object: CARD }]);

  // The nearest spot beside the tile that the sliding picture covers.
  const beside = await picture.evaluate((copy) => {
    const from = copy.getBoundingClientRect();
    const to = copy.parentElement!.getBoundingClientRect();
    const spots: { x: number; y: number; gap: number }[] = [];
    for (let x = from.left + 4; x < from.right - 4; x += 4) {
      for (let y = from.top + 4; y < from.bottom - 4; y += 4) {
        const gap = Math.max(to.left - x, x - to.right, to.top - y, y - to.bottom);
        if (gap >= 8) spots.push({ x, y, gap });
      }
    }
    return spots.sort((a, b) => a.gap - b.gap)[0] ?? null;
  });
  expect(beside, "the picture is still away from the tile").not.toBeNull();
  // The answer to the last pick is in, so another pick would be sent.
  await page.waitForTimeout(250);
  await page.mouse.click(beside!.x, beside!.y);
  await page.waitForTimeout(250);
  expect(picks().filter((target) => "Object" in target && target.Object === CARD)).toHaveLength(2);
  await page.mouse.click(...middle(place));
  await expect.poll(async () => (await presses(page)).length).toBe(4);
  await expect.poll(() => picks().filter((target) => "Object" in target && target.Object === CARD)).toHaveLength(3);
  const met = await presses(page);
  expect(met[0]).toMatchObject({ waiting: true, outline: "1" });
  for (const press of met.slice(1)) expect(press).toMatchObject({ sliding: true, outline: "1", copyOpacity: "1" });

  await picture.evaluate((copy) => { for (const animation of copy.getAnimations()) animation.play(); });
  await expect(picture).toHaveCount(0);
  await expect(page.getByTestId("meld-forge-animation")).toHaveCount(0);

  const seen = await frames(page);
  expect(new Set(seen.map(({ stage }) => stage))).toEqual(new Set(["waiting", "sliding", "rest"]));
  const rest = (await tile.boundingBox())!;
  // The first frame can come before the row has measured its new card.
  for (const { box, hit, stage } of seen.slice(1)) {
    for (const side of ["x", "y", "width", "height"] as const) {
      expect(Math.abs(box[side] - rest[side]), `${side} while ${stage}`).toBeLessThan(1);
    }
    expect(hit, `a click in its place while ${stage}`).toBe(true);
  }
});

test("Coral Trickster shows its own target outline and is picked while its old face still shows", async ({ page }) => {
  await watchTile(page, 1);
  const { deliver, picks } = await join(page, boardState([
    faceDownTrickster(),
  ], false), TRICKSTER);

  // "When this creature is turned face up, you may tap or untap target permanent."
  deliver(boardState([
    permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], { color: ["Blue"], base_color: ["Blue"] }),
  ], true), [{ type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } }]);

  const tile = page.locator(`[data-permanent-card="${CARD}"]`);
  await page.mouse.click(...middle(await placeOnce(page, "data-card-turning")));
  await expect.poll(picks).toEqual([{ Object: CARD }]);
  expect(await presses(page)).toEqual([{ waiting: false, sliding: false, oldFace: true, outline: "1", copyOpacity: "1" }]);

  await expect(tile.locator(":scope > .card-turn-copy")).toHaveCount(0);
  await expect(tile.locator(`${liveFace} [data-card-label="name"]`)).toHaveText(TRICKSTER);
});

// Rancor {G}, "Enchant creature", lies behind the card it is on and peeks out past its right edge.
const rancor = permanent(RANCOR, "Rancor", "Enchantment", ["Aura"], null, {
  color: ["Green"], base_color: ["Green"], mana_cost: cost(0, "Green"), base_mana_cost: cost(0, "Green"),
  keywords: [{ Enchant: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] } }],
  base_keywords: [{ Enchant: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] } }],
  attached_to: { type: "Object", data: CARD },
});
const indestructibility = permanent(RANCOR, "Indestructibility", "Enchantment", ["Aura"], null, {
  color: ["White"], base_color: ["White"], mana_cost: cost(3, "White"), base_mana_cost: cost(3, "White"),
  keywords: [{ Enchant: { type: "Typed", type_filters: ["Permanent"], controller: null, properties: [] } }],
  base_keywords: [{ Enchant: { type: "Typed", type_filters: ["Permanent"], controller: null, properties: [] } }],
  attached_to: { type: "Object", data: CARD },
});

interface Hits {
  face: number | null;
  peek: number | null;
  auraOpacity: string | null;
  pictureOpacity: string | null;
  midSlide: boolean;
  at: { face: [number, number]; peek: [number, number] };
}

const pictureAt = (page: Page, half: "closing" | "opening") => page.locator(hostTile)
  .locator(half === "closing" ? ":scope > .card-turn-copy" : liveFace);

async function expectPainted(part: Locator) {
  await expect(part).toBeVisible();
  expect(await part.evaluate((node) => {
    for (let ancestor: Element | null = node; ancestor; ancestor = ancestor.parentElement) {
      if (Number(getComputedStyle(ancestor).opacity) === 0) return false;
    }
    return true;
  }), "the visible part is painted").toBe(true);
}

const auraWrapper = (page: Page) => page.locator(`${hostTile} > [data-attach-peek]:has(${auraTile})`);

/** The cards a pointer meets over the host and where the Aura peeks out in the requested phase. */
async function hitsWhile(page: Page, stage: "rest" | "sliding"): Promise<Hits> {
  const found = await page.waitForFunction(({ host, aura, liveFace, stage }) => {
    const tile = document.querySelector(host);
    const attachment = tile?.querySelector(aura);
    const wrapper = attachment?.closest("[data-attach-peek]");
    if (!tile || !attachment || !wrapper) return null;
    const face = tile.getBoundingClientRect();
    const behind = attachment.getBoundingClientRect();
    const copy = tile.querySelector(":scope > .card-turn-copy");
    const picture = stage === "sliding" ? copy : tile.querySelector(liveFace);
    const midSlide = copy?.getAnimations().some((animation) => {
      const progress = animation.effect?.getComputedTiming().progress;
      return progress != null && progress > 0 && progress < 1;
    }) ?? false;
    const y = face.top + face.height / 2;
    // Right of centre, over the Aura behind: the centre line is the turn's axis, which the face covers even edge-on.
    const at = { face: [face.left + face.width * 0.8, y], peek: [(face.right + behind.right) / 2, y] } as Hits["at"];
    const cardAt = ([x, top]: [number, number]) => {
      const hit = document.elementFromPoint(x, top);
      if (hit?.closest(".card-turn-copy")) return null;
      const card = hit?.closest<HTMLElement>("[data-permanent-card]");
      return card ? Number(card.dataset.permanentCard) : null;
    };
    const visibleOpacity = (part: Element | null) => {
      if (!part) return null;
      const style = getComputedStyle(part);
      if (style.visibility !== "visible") return "0";
      for (let ancestor = part.parentElement; ancestor; ancestor = ancestor.parentElement) {
        if (Number(getComputedStyle(ancestor).opacity) === 0) return "0";
      }
      return style.opacity;
    };
    return {
      face: cardAt(at.face), peek: cardAt(at.peek), at,
      auraOpacity: visibleOpacity(wrapper),
      pictureOpacity: visibleOpacity(picture),
      midSlide,
    };
  }, {
    host: stage === "sliding" ? `${hostTile}[data-tile-landing]` : hostTile, aura: auraTile, liveFace, stage,
  }, { polling: "raf", timeout: 30_000 });
  return (await found.jsonValue())!;
}

type Turning = Window & { __turn: Animation[]; __half: "closing" | "opening" | null };

/** Stops each half of the card's turn as it starts. The turn sets its ring's attribute then, and again in every frame. */
async function holdTurn(page: Page) {
  await page.addInitScript(({ selector }) => {
    const seen = window as unknown as Turning;
    seen.__turn = [];
    seen.__half = null;
    const known = new Set<Animation>();
    const rotation = (animation: Animation) => (animation.effect instanceof KeyframeEffect
      ? animation.effect.getKeyframes().find((frame) => "rotate" in frame)?.rotate : undefined);
    new MutationObserver((changes) => {
      const tile = changes.map(({ target }) => target as HTMLElement).find((target) => target.matches(selector));
      const fresh = Array.from(tile?.children ?? []).flatMap((part) => part.getAnimations())
        .filter((animation) => !known.has(animation) && rotation(animation) !== undefined);
      if (fresh.length === 0) return;
      for (const animation of fresh) {
        known.add(animation);
        animation.pause();
      }
      seen.__turn = fresh;
      seen.__half = String(rotation(fresh[0])).includes("-90") ? "opening" : "closing";
    }).observe(document, { subtree: true, attributes: true, attributeFilter: ["data-card-turn-ring"] });
  }, { selector: `[data-permanent-card="${CARD}"]` });
}

/** Sets the held half to a share of its length. */
async function turnTo(page: Page, half: "closing" | "opening", share: number) {
  await page.waitForFunction((wanted) => (window as unknown as Turning).__half === wanted, half, { polling: "raf", timeout: 30_000 });
  await page.evaluate((part) => {
    for (const animation of (window as unknown as Turning).__turn) {
      animation.currentTime = Number(animation.effect!.getTiming().duration) * part;
    }
  }, share);
}

/** The resting points of the same part while its turn is held edge-on, for a tile the row has resized. */
type Probes = { high: [number, number]; above: [number, number] };

/** Waits until the row has finished moving the tile: no layout animation's transform is left on
 *  it, and it has stood at one place and size for ten frames. The row starts that animation a few
 *  frames after the resize, with the tile still drawn at its old size. */
async function settled(page: Page, selector: string) {
  await page.evaluate(() => { (window as unknown as { __stance: unknown }).__stance = undefined; });
  await page.waitForFunction((wanted) => {
    const seen = window as unknown as { __stance?: { at: string; frames: number } };
    const tile = document.querySelector(wanted)!;
    const { x, y, width, height } = tile.getBoundingClientRect();
    const at = `${x},${y} ${width}x${height}`;
    const moving = getComputedStyle(tile).transform !== "none";
    seen.__stance = { at, frames: !moving && seen.__stance?.at === at ? seen.__stance.frames + 1 : 0 };
    return seen.__stance.frames >= 10;
  }, selector, { polling: "raf", timeout: 30_000 });
}

async function restingOverhang(page: Page, part: string): Promise<Hits["at"] & Probes> {
  return page.evaluate(({ host, aura, part }) => {
    const tile = document.querySelector(host)!;
    const facePart = tile.querySelector(part)!;
    const turning = window as unknown as Turning;
    const times = turning.__turn.map((animation) => animation.currentTime);
    for (const animation of turning.__turn) animation.currentTime = 0;
    const face = tile.getBoundingClientRect();
    const behind = document.querySelector(aura)!.getBoundingClientRect();
    const box = facePart.getBoundingClientRect();
    turning.__turn.forEach((animation, index) => { animation.currentTime = times[index]; });
    const y = box.top + box.height / 2;
    // `high` is near the top of the overhang, `above` just over the box beside the card.
    return { face: [box.right - 0.5, y], peek: [(box.right + behind.right) / 2, y], high: [box.right - 0.5, box.top + 3],
      above: [face.right + 1, box.top - 4] } as Hits["at"] & Probes;
  }, { host: `[data-permanent-card="${CARD}"]`, aura: `[data-permanent-card="${RANCOR}"]`, part });
}

/** The resting points of a face part that sticks past the tile's right edge: its outer half pixel, and the Aura strip beyond it. */
async function overhangPoints(page: Page, part: string): Promise<Hits["at"]> {
  const found = await page.waitForFunction(({ host, aura, part }) => {
    const tile = document.querySelector(host);
    const face = tile?.getBoundingClientRect();
    const behind = document.querySelector(aura)?.getBoundingClientRect();
    const box = tile?.querySelector(part)?.getBoundingClientRect();
    if (!face || !behind || !box || box.right <= face.right) return null;
    const y = box.top + box.height / 2;
    return {
      face: [box.right - 0.5, y] as [number, number],
      peek: [(box.right + behind.right) / 2, y] as [number, number],
    };
  }, { host: `[data-permanent-card="${CARD}"]`, aura: `[data-permanent-card="${RANCOR}"]`, part }, { polling: "raf", timeout: 30_000 });
  return (await found.jsonValue())!;
}

/** One pixel outside the host's right edge at mid-height: the bare Aura strip, with no face mark over it. */
async function edgeMidpoint(page: Page): Promise<[number, number]> {
  const found = await page.waitForFunction((host) => {
    const box = document.querySelector(host)?.getBoundingClientRect();
    return box ? [box.right + 1, box.top + box.height / 2] as [number, number] : null;
  }, `[data-permanent-card="${CARD}"]`, { polling: "raf", timeout: 30_000 });
  return (await found.jsonValue())!;
}

for (const pointer of ["mouse", "touch"] as const) {
  test.describe(`with ${pointer}`, () => {
    test.use({ hasTouch: pointer === "touch" });

    test("Coral Trickster and the Rancor on it are picked at the same points all through its turn", async ({ page }) => {
      await holdTurn(page);
      const { deliver, picks } = await join(page, boardState([
        faceDownTrickster(true), rancor,
      ], false), TRICKSTER);
      const before = await hitsWhile(page, "rest");
      expect(before).toMatchObject({ face: CARD, peek: RANCOR, auraOpacity: "1", pictureOpacity: "1" });

      deliver(boardState([
        permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], {
          color: ["Blue"], base_color: ["Blue"], power: 4, keywords: [tricksterMorph, "Trample"], attachments: [RANCOR],
        }), rancor,
      ], true), [{ type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } }]);

      // As at rest: a mouse press on the strip goes to the host, which captures the pointer; a tap goes to the Aura.
      const strip = pointer === "mouse" ? CARD : RANCOR;
      const picked: { Object: number }[] = [];
      const press = async ([x, y]: [number, number], card: number, moment: string) => {
        if (pointer === "touch") await page.touchscreen.tap(x, y);
        else await page.mouse.click(x, y);
        picked.push({ Object: card });
        await expect.poll(picks, `card ${card} ${moment}`).toEqual(picked);
        // The answer to this pick is in, so the next one is sent.
        await page.waitForTimeout(250);
      };
      for (const [moment, half, share] of [
        ["in the first quarter", "closing", 0.5], ["edge-on", "closing", 0.99], ["in the second quarter", "opening", 0.5],
      ] as const) {
        await turnTo(page, half, share);
        await expectPainted(pictureAt(page, half));
        await expectPainted(auraWrapper(page));
        await press(before.at.face, CARD, moment);
        await press(before.at.peek, strip, moment);
        // A press that starts in the turn and ends after it is still a click on the card.
        const outlasting = pointer === "mouse" && half === "opening";
        if (outlasting) {
          await page.mouse.move(...before.at.face);
          await page.mouse.down();
        }
        if (share === 0.99 || half === "opening") {
          await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
        }
        if (outlasting) {
          await page.waitForFunction(() => document.querySelector("[data-card-turn-ring]") === null, undefined, { polling: "raf" });
          await page.mouse.up();
          picked.push({ Object: CARD });
          await expect.poll(picks, "a press that outlasts the turn").toEqual(picked);
        }
      }
      await expect(page.locator("[data-card-turn-ring]")).toHaveCount(0);
      expect(await hitsWhile(page, "rest")).toMatchObject({ face: CARD, peek: RANCOR, auraOpacity: "1", pictureOpacity: "1" });
      // The same two presses with the board at rest pick the same two cards.
      await press(before.at.face, CARD, "after the turn");
      await press(before.at.peek, strip, "after the turn");
    });
  });
}

test.describe("tapping face parts that stick past the tile's right edge", () => {
  test.use({ hasTouch: true });

  test("a tap on the art-crop P/T box's overhang picks the turning host, not the Rancor behind it", async ({ page }) => {
    await holdTurn(page);
    const { deliver, picks } = await join(page, boardState([
      faceDownTrickster(true), rancor,
    ], true), TRICKSTER);
    const at = await overhangPoints(page, livePower);
    const edge = await edgeMidpoint(page);
    await expectPainted(page.locator(hostTile).locator(livePower));
    await expectPainted(auraWrapper(page));

    const picked: { Object: number }[] = [];
    const tap = async ([x, y]: [number, number], card: number, moment: string) => {
      await page.touchscreen.tap(x, y);
      picked.push({ Object: card });
      await expect.poll(picks, `card ${card} ${moment}`).toEqual(picked);
      await page.waitForTimeout(250);
    };
    await tap(at.face, CARD, "before the turn");
    await tap(at.peek, RANCOR, "before the turn");
    await tap(edge, RANCOR, "before the turn");

    deliver(boardState([
      permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], {
        color: ["Blue"], base_color: ["Blue"], power: 4, keywords: [tricksterMorph, "Trample"], attachments: [RANCOR],
      }), rancor,
    ], true), [{ type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } }]);

    for (const [moment, half, share] of [
      ["closing edge-on", "closing", 0.99], ["opening edge-on", "opening", 0.01],
    ] as const) {
      await turnTo(page, half, share);
      await expectPainted(pictureAt(page, half));
      await expectPainted(auraWrapper(page));
      // The stat box moves with its face, so the resting click area answers for it in both halves.
      await expect(page.locator(hostTile).locator(livePower)).toHaveCSS("pointer-events", "none");
      await tap(at.face, CARD, moment);
      await tap(at.peek, RANCOR, moment);
      await tap(edge, RANCOR, moment);
      await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
    }
    await expect(page.locator("[data-card-turn-ring]")).toHaveCount(0);
    await expectPainted(page.locator(hostTile).locator(livePower));
    await expectPainted(auraWrapper(page));
    await tap(at.face, CARD, "after the turn");
    await tap(at.peek, RANCOR, "after the turn");
    await tap(edge, RANCOR, "after the turn");
  });

  for (const size of [{ width: 1920, height: 1080 }, { width: 2560, height: 1440 }]) test(`a tap on the art-crop P/T box's overhang goes with a tile the row grows mid-turn to ${size.width} wide, and the turn goes on`, async ({ page }) => {
    await holdTurn(page);
    const { deliver, picks } = await join(page, boardState([
      faceDownTrickster(true), rancor,
    ], false), TRICKSTER);
    const host = `[data-permanent-card="${CARD}"]`;
    const tile = page.locator(host);
    const before = (await tile.boundingBox())!;
    deliver(boardState([
      permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], {
        color: ["Blue"], base_color: ["Blue"], power: 4, keywords: [tricksterMorph, "Trample"], attachments: [RANCOR],
      }), rancor,
    ], true), [{ type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } }]);
    await turnTo(page, "closing", 0.99);
    const clip = await tile.evaluate((node) => (node as HTMLElement).style.getPropertyValue("--turn-hit-clip"));

    // The row's cards grow with the viewport; above 1920x1080 so does their ceiling (BattlefieldRow's MAX_CARD_H).
    await page.setViewportSize(size);
    await page.waitForFunction(({ selector, width }) => {
      const box = document.querySelector(selector)?.getBoundingClientRect();
      return box !== undefined && box.width > width + 2;
    }, { selector: host, width: before.width }, { polling: "raf", timeout: 30_000 });
    await page.waitForFunction(({ selector, before }) =>
      (document.querySelector(selector) as HTMLElement | null)?.style.getPropertyValue("--turn-hit-clip") !== before,
    { selector: host, before: clip }, { polling: "raf", timeout: 30_000 });
    // A resize only rescales the click area; the turn is still held edge-on.
    await expect(tile).toHaveAttribute("data-card-turning", "");
    await expect(tile).toHaveAttribute("data-card-turn-ring", "");
    await expect(page.locator("[data-card-turn-ring]")).toHaveCount(1);

    await settled(page, host);
    await expectPainted(pictureAt(page, "closing"));
    await expectPainted(auraWrapper(page));
    const at = await restingOverhang(page, livePower);
    const edge = await edgeMidpoint(page);
    const overlap: [number, number] = [at.face[0] - 1, at.face[1]];
    const picked: { Object: number }[] = [];
    await page.touchscreen.tap(...overlap);
    picked.push({ Object: CARD });
    await expect.poll(picks, "card CARD at its new overhang").toEqual(picked);
    await page.waitForTimeout(250);
    await page.touchscreen.tap(at.high[0] - 1, at.high[1]);
    picked.push({ Object: CARD });
    await expect.poll(picks, "card CARD near the top of its new overhang").toEqual(picked);
    await page.waitForTimeout(250);
    await page.touchscreen.tap(...at.above);
    picked.push({ Object: RANCOR });
    await expect.poll(picks, "card RANCOR just above the box").toEqual(picked);
    await page.waitForTimeout(250);
    await page.touchscreen.tap(...edge);
    picked.push({ Object: RANCOR });
    await expect.poll(picks, "card RANCOR on the exposed strip").toEqual(picked);
    // The area ends where the tile does: its face reaches the outset plus the tile's own width.
    const [right, out, width] = await tile.evaluate((node) => {
      const style = (node as HTMLElement).style;
      const corner = /A\S+ \S+ 0 0 1 (\S+) /.exec(style.getPropertyValue("--turn-hit-clip"))!;
      return [Number(corner[1]), -Number.parseFloat(style.getPropertyValue("--turn-hit-outset")), node.getBoundingClientRect().width];
    });
    expect(Math.abs(right - out - width), "the click area's width against the tile's").toBeLessThan(0.1);
    await page.waitForTimeout(250);

    // A mouse on the strip meets the Aura too; the host then captures the pointer, so the click is the host's.
    const mouseMeets = async ([x, y]: [number, number], moment: string) => {
      await page.evaluate(() => document.addEventListener("pointerdown", (event) => {
        (window as unknown as { __met?: string }).__met = (event.target as Element).closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? "";
      }, { capture: true, once: true }));
      await page.mouse.click(x, y);
      expect(await page.evaluate(() => (window as unknown as { __met?: string }).__met), `mouse ${moment}`).toBe(String(RANCOR));
      picked.push({ Object: CARD });
      await expect.poll(picks, `the mouse click ${moment}`).toEqual(picked);
      await page.waitForTimeout(250);
    };
    await mouseMeets(edge, "on the strip, turning");

    for (const animation of ["closing", "opening"] as const) {
      await turnTo(page, animation, 0.99);
      await page.evaluate(() => { for (const part of (window as unknown as Turning).__turn) part.play(); });
    }
    await expect(page.locator("[data-card-turn-ring]")).toHaveCount(0);
    await settled(page, host);
    await expectPainted(auraWrapper(page));
    const rest = await edgeMidpoint(page);
    await page.touchscreen.tap(...rest);
    picked.push({ Object: RANCOR });
    await expect.poll(picks, "card RANCOR on the strip at rest").toEqual(picked);
    await page.waitForTimeout(250);
    await mouseMeets(rest, "on the strip, at rest");
  });

  test("a tap on the art-crop P/T box's overhang goes with a tile one more creature shrinks mid-turn", async ({ page }) => {
    const companions = [
      { name: "Grizzly Bears", subtypes: ["Bear"], color: "Green" },
      { name: "Silvercoat Lion", subtypes: ["Cat"], color: "White" },
      { name: "Gray Ogre", subtypes: ["Ogre"], color: "Red" },
      { name: "Runeclaw Bear", subtypes: ["Bear"], color: "Green" },
      { name: "Balduvian Bears", subtypes: ["Bear"], color: "Green" },
      { name: "Bear Cub", subtypes: ["Bear"], color: "Green" },
    ].map(({ name, subtypes, color }, index) => {
      const manaCost = cost(name === "Gray Ogre" ? 2 : 1, color);
      return permanent(400 + index, name, "Creature", subtypes, [2, 2], {
        color: [color], base_color: [color], mana_cost: manaCost, base_mana_cost: manaCost,
      });
    });
    const newcomer = permanent(410, "Ashcoat Bear", "Creature", ["Bear"], [2, 2], {
      color: ["Green"], base_color: ["Green"], keywords: ["Flash"], base_keywords: ["Flash"],
      mana_cost: cost(1, "Green"), base_mana_cost: cost(1, "Green"), entered_battlefield_turn: 21,
    });
    const turned = permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], {
      color: ["Blue"], base_color: ["Blue"], power: 4, keywords: [tricksterMorph, "Trample"], attachments: [RANCOR],
    });
    await holdTurn(page);
    const { deliver } = await join(page, boardState([
      faceDownTrickster(true), rancor, ...companions,
    ], false), TRICKSTER);
    const host = `[data-permanent-card="${CARD}"]`;
    const tile = page.locator(host);
    const before = (await tile.boundingBox())!;
    deliver(boardState([turned, rancor, ...companions], true), [
      { type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } },
    ]);
    await turnTo(page, "closing", 0.99);
    const clip = await tile.evaluate((node) => (node as HTMLElement).style.getPropertyValue("--turn-hit-clip"));

    // Ashcoat Bear has flash: cast and resolved once the Trickster's trigger has resolved, while the turn
    // still plays, it joins the row, so the row refits its cards smaller, and the turn goes on.
    deliver(boardState([turned, rancor, ...companions, newcomer], false), []);
    await page.waitForFunction(({ selector, width }) => {
      const box = document.querySelector(selector)?.getBoundingClientRect();
      return box !== undefined && box.width < width - 2;
    }, { selector: host, width: before.width }, { polling: "raf", timeout: 30_000 });
    await page.waitForFunction(({ selector, before }) =>
      (document.querySelector(selector) as HTMLElement | null)?.style.getPropertyValue("--turn-hit-clip") !== before,
    { selector: host, before: clip }, { polling: "raf", timeout: 30_000 });
    await expect(tile).toHaveAttribute("data-card-turning", "");
    await expect(page.locator("[data-card-turn-ring]")).toHaveCount(1);

    await settled(page, host);
    await expectPainted(pictureAt(page, "closing"));
    await expectPainted(auraWrapper(page));
    const at = await restingOverhang(page, livePower);
    const edge = await edgeMidpoint(page);
    const overlap: [number, number] = [at.face[0] - 1, at.face[1]];
    const ownerAt = (point: [number, number]) => page.evaluate(([x, y]) => {
      const card = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-permanent-card]");
      return card ? Number(card.dataset.permanentCard) : null;
    }, point);
    expect(await ownerAt(overlap), "the new overhang").toBe(CARD);
    expect(await ownerAt([at.high[0] - 1, at.high[1]]), "near the top of the new overhang").toBe(CARD);
    expect(await ownerAt(at.above), "just above the box").toBe(RANCOR);
    expect(await ownerAt(edge), "the exposed strip").toBe(RANCOR);
  });

  for (const spot of ["inside the tile", "on the overhang"] as const) {
    test(`a mouse press on the art-crop P/T box ${spot} that outlasts the turn clicks the host`, async ({ page }) => {
      await holdTurn(page);
      const { deliver, picks } = await join(page, boardState([
        faceDownTrickster(true), rancor,
      ], false), TRICKSTER);
      const { face: [outside, y] } = await overhangPoints(page, livePower);
      const edge = await edgeMidpoint(page);
      const x = spot === "on the overhang" ? outside : edge[0] - 4;
      deliver(boardState([
        permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], {
          color: ["Blue"], base_color: ["Blue"], power: 4, keywords: [tricksterMorph, "Trample"], attachments: [RANCOR],
        }), rancor,
      ], true), [{ type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } }]);

      await turnTo(page, "closing", 0.99);
      await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
      await turnTo(page, "opening", 0.5);
      await expectPainted(pictureAt(page, "opening"));
      await page.mouse.move(x, y);
      await page.mouse.down();
      // A move past the long-press threshold, still on the box: however slow the runner, this stays a click.
      await page.mouse.move(x - 15, y);
      await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
      await page.waitForFunction(() => document.querySelector("[data-card-turn-ring]") === null, undefined, { polling: "raf" });
      await page.mouse.up();
      await expect.poll(picks, "the press still clicks the host").toEqual([{ Object: CARD }]);
    });
  }

  for (const pointer of ["touch", "mouse"] as const) {
    for (const spot of ["P/T overhang", "exposed Aura strip"] as const) {
      test(`a long ${pointer} press on the ${spot} through the turn does what it does at rest`, async ({ page }) => {
        await holdTurn(page);
        const { deliver, picks } = await join(page, boardState([
          faceDownTrickster(true), rancor,
        ], false), TRICKSTER);
        const at = await overhangPoints(page, livePower);
        const [x, y] = spot === "P/T overhang" ? at.face : at.peek;
        const touches = pointer === "touch" ? await page.context().newCDPSession(page) : null;
        const down = async () => {
          if (touches) await touches.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
          else {
            await page.mouse.move(x, y);
            await page.mouse.down();
          }
        };
        const up = async () => {
          if (touches) await touches.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
          else await page.mouse.up();
        };
        /** Which of the two cards the preview names, once the hold has fired and any outgoing preview has left. */
        const previewed = async () => {
          await page.waitForTimeout(800);
          await expect(page.locator("[data-card-preview]").first()).toBeVisible();
          const html = (await page.locator("[data-card-preview]").evaluateAll((nodes) => nodes.map((node) => node.innerHTML))).join("");
          return { host: html.includes(TRICKSTER), aura: html.includes("Rancor") };
        };
        deliver(boardState([
          permanent(CARD, TRICKSTER, "Creature", ["Merfolk", "Rogue"], [2, 1], {
            color: ["Blue"], base_color: ["Blue"], power: 4, keywords: [tricksterMorph, "Trample"], attachments: [RANCOR],
          }), rancor,
        ], true), [{ type: "TurnedFaceUp", data: { object_id: CARD, incarnation: 1, zone: "Battlefield" } }]);

        await turnTo(page, "closing", 0.99);
        await expectPainted(spot === "P/T overhang" ? pictureAt(page, "closing") : auraWrapper(page));
        await down();
        // The hold fires while the card is edge-on, and is still held when the turn ends.
        const turning = await previewed();
        await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
        await turnTo(page, "opening", 0.99);
        await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
        await page.waitForFunction(() => document.querySelector("[data-card-turn-ring]") === null, undefined, { polling: "raf" });
        await up();
        // A held preview stays until a press outside it.
        await page.mouse.click(4, 4);
        await expect(page.locator("[data-card-preview]")).toHaveCount(0);
        await expectPainted(spot === "P/T overhang"
          ? page.locator(hostTile).locator(livePower)
          : auraWrapper(page));
        await down();
        expect(turning, "during the turn as at rest").toEqual(await previewed());
        await up();
        expect(picks(), "a long press is no pick").toEqual([]);
      });
    }
  }

  test("the art-crop loyalty badge's overhang belongs to the turning planeswalker, not the Aura behind it", async ({ page }) => {
    // Arlinn Kord // Arlinn, Embraced by the Moon: {2}{R}{G}, loyalty 3; her [0] creates a 2/2 green Wolf and
    // transforms her. Indestructibility {3}{W} is an Aura with "Enchant permanent".
    const arlinnTypes = { supertypes: ["Legendary"], core_types: ["Planeswalker"], subtypes: ["Arlinn"] };
    const face = (name: string, manaCost: typeof noCost, printedLoyalty: number | null) => ({
      name, mana_cost: manaCost, printed_loyalty: printedLoyalty === null ? null : { Fixed: printedLoyalty },
      loyalty: printedLoyalty, power: null, toughness: null, card_types: arlinnTypes, color: ["Green", "Red"],
      keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [], static_definitions: [],
      printed_ref: { oracle_id: ARLINN_ORACLE, face_name: name }, layout_kind: "Transform",
    });
    const front = face(ARLINN_FRONT, cost(2, "Red", "Green"), 3);
    const back = face(ARLINN_BACK, noCost, null);
    const arlinn = (transformed: boolean) => {
      // The current face becomes the base and the old face is stashed. The loyalty counters stay.
      const live = transformed ? back : front;
      return permanent(CARD, live.name, "Planeswalker", ["Arlinn"], null, {
        transformed, back_face: transformed ? front : back, timestamp: transformed ? 2 : 1,
        loyalty_activations_this_turn: transformed ? 1 : 0,
        printed_ref: live.printed_ref, base_printed_ref: live.printed_ref,
        color: live.color, base_color: live.color, mana_cost: live.mana_cost, base_mana_cost: live.mana_cost,
        printed_loyalty: live.printed_loyalty, base_printed_loyalty: live.printed_loyalty,
        base_loyalty: live.loyalty, loyalty: 3, counters: { loyalty: 3 },
        keywords: ["Indestructible"], attachments: [RANCOR],
        card_types: arlinnTypes, base_card_types: arlinnTypes,
      });
    };
    // Her [0]'s Wolf, made in the same resolution as the transform.
    const wolf = permanent(250, "Wolf", "Creature", ["Wolf"], [2, 2], {
      card_id: 0, color: ["Green"], base_color: ["Green"], is_token: true, display_source: "Token",
      entered_battlefield_turn: 21,
    });
    await holdTurn(page);
    // Priority, not a target choice: the transform is her own [0] resolving, with no prompt.
    const { deliver, requests } = await join(page, boardState([arlinn(false), indestructibility], false), ARLINN_BACK);
    const frontArt = imageFace(arlinnArtId).art_crop;
    const backArt = imageFace(arlinnArtId, "back").art_crop;
    expect(requests.has(frontArt), "the front art was requested before the turn").toBe(true);
    expect(requests.has(backArt), "the back art has not yet been requested").toBe(false);
    const host = `[data-permanent-card="${CARD}"]`;
    const live = page.locator(host).locator(liveFace);
    await expect(live.locator(`img[alt="${ARLINN_FRONT}"]`), "the live Arlinn tile uses the front-face art crop before the turn")
      .toHaveAttribute("src", frontArt);
    const ownerAt = (point: [number, number]) => page.evaluate(([x, y]) => {
      const card = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-permanent-card]");
      return card ? Number(card.dataset.permanentCard) : null;
    }, point);
    const at = await overhangPoints(page, liveLoyalty);
    const edge = await edgeMidpoint(page);
    const badge = page.locator(host).locator(liveLoyalty);
    await expect(badge).toHaveAttribute("data-loyalty-value", "3");
    await expectPainted(badge);
    await expectPainted(auraWrapper(page));
    expect(await ownerAt(at.face), "at rest, the badge's overhang").toBe(CARD);
    expect(await ownerAt(at.peek), "at rest, past the badge").toBe(RANCOR);
    expect(await ownerAt(edge), "at rest, the Aura strip").toBe(RANCOR);

    deliver(boardState([arlinn(true), indestructibility, wolf], false), [
      { type: "Transformed", data: { object_id: CARD } },
    ]);
    await expect.poll(() => requests.has(backArt), { message: "the browser requests Arlinn's back-face art crop" }).toBe(true);
    await expect(live.locator(`img[alt="${ARLINN_BACK}"]`), "the live Arlinn tile uses the back-face art crop")
      .toHaveAttribute("src", backArt);
    for (const [half, share] of [["closing", 0.99], ["opening", 0.01]] as const) {
      await turnTo(page, half, share);
      const paintedBadge = half === "closing" ? pictureAt(page, half).locator('[role="img"][aria-label="3"]') : badge;
      await expectPainted(paintedBadge);
      await expectPainted(auraWrapper(page));
      expect(await ownerAt(at.face), `the badge's overhang while ${half}`).toBe(CARD);
      expect(await ownerAt(at.peek), `past the badge while ${half}`).toBe(RANCOR);
      expect(await ownerAt(edge), `the Aura strip while ${half}`).toBe(RANCOR);
      await page.evaluate(() => { for (const animation of (window as unknown as Turning).__turn) animation.play(); });
    }
    await expect(page.locator("[data-card-turn-ring]")).toHaveCount(0);
    await expect(badge).toHaveAttribute("data-loyalty-value", "3");
    await expectPainted(badge);
    await expectPainted(auraWrapper(page));
    expect(await ownerAt(at.face), "at rest, the badge's overhang").toBe(CARD);
    expect(await ownerAt(at.peek), "at rest, past the badge").toBe(RANCOR);
    expect(await ownerAt(edge), "at rest, the Aura strip").toBe(RANCOR);
  });
});

test("a Rancor cast while a melded permanent's picture slides in ends the slide at once and peeks out", async ({ page }) => {
  await watchTile(page, TOWNSHIP_INCARNATION);
  const { deliver } = await join(page, boardState([battlements, garrison], false), TOWNSHIP);
  deliver(boardState([township()], false), [{ type: "Melded", data: { object_id: CARD, partner_id: PARTNER, controller: 0 } }]);

  // Its picture waits its full 1.5 s, then its slide starts and watchTile holds it.
  await placeOnce(page, "data-tile-landing");
  // Rancor is cast on the Township in a later update, while that slide is still running.
  deliver(boardState([township({ power: 9, attachments: [RANCOR] }), rancor], false), []);
  // The picture is a still with the old power, so the card takes over.
  // Well before the forge's own 8 s watchdog would clear it.
  await expect(page.locator("[data-tile-landing]")).toHaveCount(0, { timeout: 2_000 });
  await expect(page.locator(`[data-permanent-card="${CARD}"] > .card-turn-copy`)).toHaveCount(0);
  expect(await hitsWhile(page, "rest"), "at rest").toMatchObject({ face: CARD, peek: RANCOR, auraOpacity: "1", pictureOpacity: "1" });
});

test("damage dealt while a melded permanent's picture slides in ends the slide at once", async ({ page }) => {
  await watchTile(page, TOWNSHIP_INCARNATION);
  const { deliver } = await join(page, boardState([battlements, garrison], false), TOWNSHIP);
  deliver(boardState([township()], false), [{ type: "Melded", data: { object_id: CARD, partner_id: PARTNER, controller: 0 } }]);
  await placeOnce(page, "data-tile-landing");

  deliver(boardState([township({ damage_marked: 2 })], false), []);
  // Well before the forge's own 8 s watchdog would clear it.
  await expect(page.locator("[data-tile-landing]")).toHaveCount(0, { timeout: 2_000 });
  await expect(page.locator(`[data-permanent-card="${CARD}"] > .card-turn-copy`)).toHaveCount(0);
});

test("an Aura that leaves the numbers alone peeks out while a melded permanent's picture still slides in", async ({ page }) => {
  await watchTile(page, TOWNSHIP_INCARNATION);
  const { deliver } = await join(page, boardState([battlements, garrison], false), TOWNSHIP);
  deliver(boardState([township()], false), [{ type: "Melded", data: { object_id: CARD, partner_id: PARTNER, controller: 0 } }]);
  await placeOnce(page, "data-tile-landing");

  // Indestructibility: {3}{W}, "Enchant permanent. Enchanted permanent has indestructible."
  deliver(boardState([
    township({ attachments: [RANCOR], keywords: ["Trample", "Haste", "Indestructible"] }), indestructibility,
  ], false), []);
  const sliding = await hitsWhile(page, "sliding");
  expect(sliding, "hit ownership while the landing picture slides").toMatchObject({ face: CARD, peek: RANCOR });
  expect(sliding.midSlide, "the landing animation is between its endpoints").toBe(true);
  expect(sliding.pictureOpacity, "the landing picture is painted").toBe("1");
  expect(sliding.auraOpacity, "the Aura attachment wrapper is painted in the same sliding frame").toBe("1");
});
