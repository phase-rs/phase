// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
// Online, combat can arrive behind a burst of priority passes while an earlier update still animates. Its blocker can be a
// member of a closed pile that is not the card the pile shows. The attacker still swings, the hit lands on the pile and the
// pile shows one death.
//
// State: the joined game's own WebSocket adapter, remote-update queue, board and animation overlay. Playwright sends the
// server's frames. Hill Giant and the Bear tokens have their printed types and stats.
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const nativeDefaults = (readContract("state_update.json").data as { state: Record<string, unknown> }).state;
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (nativeDefaults.players as Record<string, unknown>[])[0];

const GIANT = 200;
/** Six identical tokens close into one pile, shown by the first. */
const BEARS = [100, 101, 102, 103, 104, 105];
const BLOCKER = BEARS[3];

function creature(id: number, owner: number, name: string, subtype: string, color: string, size: number, overrides: Record<string, unknown>) {
  const types = { supertypes: [], core_types: ["Creature"], subtypes: [subtype] };
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield", name, base_name: name,
    card_types: types, base_card_types: types, power: size, base_power: size, toughness: size, base_toughness: size,
    color: [color], base_color: [color], keywords: [], base_keywords: [], timestamp: 1, entered_battlefield_turn: 0,
    // The server marks each card the viewer may see; a card without it has no name or face to show.
    display_visible_to_viewer: true, ...overrides,
  };
}

function boardState(stage: "attack" | "blocked" | "damage") {
  const noCost = { type: "NoCost" };
  const giantCost = { type: "Cost", generic: 3, shards: ["Red"] };
  const bears = BEARS.filter((id) => stage !== "damage" || id !== BLOCKER);
  const objects = [
    creature(GIANT, 1, "Hill Giant", "Giant", "Red", 3, {
      tapped: true, mana_cost: giantCost, base_mana_cost: giantCost, damage_marked: stage === "damage" ? 2 : 0,
    }),
    ...bears.map((id) => creature(id, 0, "Bear", "Bear", "Green", 2, {
      is_token: true, display_source: "Token", mana_cost: noCost, base_mana_cost: noCost,
    })),
  ];
  const blocked = stage !== "attack";
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 1, phase: stage === "damage" ? "CombatDamage" : "DeclareBlockers",
    players: [0, 1].map((id) => ({
      ...nativePlayerDefaults, id, life: id === 1 && blocked ? 23 : 20, library: [], hand: [], graveyard: [],
    })),
    seat_order: [0, 1],
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: [], exile: [], command_zone: [], next_object_id: 5000,
    priority_player: 1, priority_passes: [], waiting_for: { type: "Priority", data: { player: 1 } },
    priority_passing_modes: { 0: "FullControl" },
    combat: {
      attackers: [{ object_id: GIANT, defending_player: 0, attack_target: { type: "Player", data: 0 }, band_id: null }],
      blocker_assignments: blocked ? { [GIANT]: stage === "damage" ? [] : [BLOCKER] } : {},
      blocker_to_attacker: stage === "blocked" ? { [BLOCKER]: [GIANT] } : {},
      blockers_declared_by: blocked ? [0] : [], pending_blocker_declaration_events: [], damage_assignments: {},
      first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: stage === "damage",
    },
  };
}

interface Box { x: number; y: number; width: number; height: number }
/** What the overlay painted, each with where the pile stood at that moment. */
interface Cue { kind: "swing" | "hit" | "death"; text: string; box: Box; pile: Box | null; survivorShown: boolean }

/** Records every swing, damage number and fallen card as it is mounted: each lasts well under a second. */
async function recordCues(page: Page) {
  await page.addInitScript(({ shown }) => {
    const cues: Cue[] = [];
    (window as unknown as { __cues: Cue[] }).__cues = cues;
    const boxOf = (element: Element): Box => {
      const { x, y, width, height } = element.getBoundingClientRect();
      return { x, y, width, height };
    };
    const record = (kind: Cue["kind"], text: string, box: Box) => {
      const pile = document.querySelector<HTMLElement>(`[data-permanent-card="${shown}"]`);
      cues.push({
        kind, text, box, pile: pile && boxOf(pile),
        survivorShown: pile?.checkVisibility({ opacityProperty: true, visibilityProperty: true }) ?? false,
      });
    };
    new MutationObserver((changes) => {
      for (const change of changes) {
        const { target } = change;
        if (change.type === "attributes") {
          // A swing that leaves a scroll box marks the card its copy stands in for; any other marks the card itself.
          if (target instanceof HTMLElement && target.dataset.permanentCard !== undefined
            && (target.dataset.swingOriginal !== undefined || target.dataset.slamming !== undefined)) {
            record("swing", target.dataset.permanentCard, boxOf(target));
          }
          continue;
        }
        for (const node of Array.from(change.addedNodes)) {
          if (!(node instanceof HTMLElement)) continue;
          const { left, top, width, height, position, zIndex } = node.style;
          const at = (box: [string, string]) => ({ x: parseFloat(left), y: parseFloat(top), width: parseFloat(box[0]), height: parseFloat(box[1]) });
          const text = node.textContent ?? "";
          // `FloatingNumber`, and the overlay's fallen card (no card image is served here, so it shows the name).
          if (position === "fixed" && zIndex === "60" && /^-\d+$/.test(text)) record("hit", text, at(["0", "0"]));
          if (position === "absolute" && node.parentElement?.style.zIndex === "45" && width !== "") record("death", text, at([width, height]));
        }
      }
    }).observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-swing-original", "data-slamming"] });
  }, { shown: BEARS[0] });
}

const cuesOf = (page: Page, kind: Cue["kind"]) => page.evaluate(
  (wanted) => (window as unknown as { __cues: Cue[] }).__cues.filter((cue) => cue.kind === wanted),
  kind,
);
const inside = ({ x, y }: Box, box: Box | null) => box !== null
  && x >= box.x && x <= box.x + box.width && y >= box.y && y <= box.y + box.height;

test("online combat behind a burst of passes shows its hit and one death at the blocker's pile", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("https://cards.scryfall.io/**", (route) => route.abort());
  await recordCues(page);
  const { deliver } = await openOnlineFixture(page, boardState("attack"), {
    // Classic cues are elements, so the page can say where each was painted. "reduced" leaves out only the screen shake's
    // movement of the board they are compared with.
    database: {}, playerCount: 2, preferences: { animationSpeedMultiplier: 1, cardAnimationStyle: "classic", vfxQuality: "reduced" },
  });

  const pile = page.locator(`[data-permanent-card][data-grouped-ids~="${BLOCKER}"]`);
  await expect(pile).toHaveAttribute("data-permanent-card", String(BEARS[0]));
  await expect(pile).toHaveAttribute("data-grouped-ids", BEARS.join(" "));
  await expect(page.locator(`[data-permanent-card="${BLOCKER}"]`)).toHaveCount(0);
  await expect(page.locator(`[data-permanent-card="${GIANT}"]`)).toBeVisible();
  // Let the board's entrance settle, so a cue is compared with where its card rests.
  await page.waitForTimeout(1500);
  // The attacker itself moves when it swings in place, so its hit is compared with where it rested.
  const attacker = await page.locator(`[data-permanent-card="${GIANT}"]`).boundingBox();

  // The life change is still playing when the rest arrives, so the passes and the combat queue behind it.
  deliver(boardState("blocked"), [
    { type: "BlockersDeclared", data: { assignments: [[BLOCKER, GIANT]] } },
    { type: "LifeChanged", data: { player_id: 1, amount: 3 } },
  ]);
  for (let pass = 0; pass < 6; pass++) {
    deliver(boardState("blocked"), [{ type: "PriorityPassed", data: { player_id: pass % 2 } }]);
  }
  deliver(boardState("damage"), [
    { type: "DamageDealt", data: { source_id: BLOCKER, target: { Object: GIANT }, amount: 2, is_combat: true } },
    { type: "DamageDealt", data: { source_id: GIANT, target: { Object: BLOCKER }, amount: 3, is_combat: true } },
    { type: "CreatureDestroyed", data: { object_id: BLOCKER, source_id: null } },
    { type: "ZoneChanged", data: { object_id: BLOCKER, from: "Battlefield", to: "Graveyard" } },
  ]);

  // The combat update is committed only once its presentation is over.
  await expect(page.locator(`[data-permanent-card="${BEARS[0]}"]`))
    .toHaveAttribute("data-grouped-ids", BEARS.filter((id) => id !== BLOCKER).join(" "));

  expect((await cuesOf(page, "swing")).map((cue) => cue.text)).toEqual([String(GIANT)]);

  const hits = await cuesOf(page, "hit");
  expect(hits.map((cue) => cue.text).sort()).toEqual(["-2", "-3"]);
  for (const hit of hits) {
    expect(inside(hit.box, hit.text === "-3" ? hit.pile : attacker), JSON.stringify(hit)).toBe(true);
  }

  const deaths = await cuesOf(page, "death");
  expect(deaths.map((cue) => cue.text)).toEqual(["Bear"]);
  const [{ box, pile: rest, survivorShown }] = deaths;
  for (const side of ["x", "y", "width", "height"] as const) expect(Math.abs(box[side] - (rest?.[side] ?? NaN))).toBeLessThan(2);
  expect(survivorShown, "the pile still shows its surviving card").toBe(true);
  await expect(page.locator(`[data-permanent-card="${BEARS[0]}"]`)).toBeVisible();
});
