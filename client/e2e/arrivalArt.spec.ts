/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";
import { visibleHandCardPoint } from "./handCardClick.ts";

type Json = Record<string, unknown>;
const json = (file: string): Json => JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${file}`, import.meta.url), "utf8"));
// Pinned adapter-contract fixture; its state envelope is shared with the other WASM specs.
const envelope = json("state_update.json").data as { state: Json };
const native = envelope.state;
const player = (native.players as Json[])[0]!;
const oracle = "bc71ebf6-2056-41f7-be35-b2e5c34afa99";
const id = "09ac862f-0a51-44dd-b86f-9412b8218b13";
const cardUrl = (size: string) => `https://cards.scryfall.io/${size}/front/0/9/${id}.jpg`;
const faces = [{ small: cardUrl("small"), normal: cardUrl("normal"), art_crop: cardUrl("art_crop") }];
const catalog = { oracle_id: oracle, name: "Plains", layout: "normal", face_names: ["plains"],
  mana_cost: "", cmc: 0, type_line: "Basic Land — Plains", colors: [], color_identity: ["W"], keywords: [], faces };
const printings = { [oracle]: [{ id, set: "mdd", set_name: "Fixture", collector_number: "292", released_at: "2027-04-09",
  frame: "2015", full_art: false, border_color: "black", frame_effects: [], faces }] };
const width = printingsFixtureWidth(JSON.parse(readFileSync(new URL("../../data-files.json", import.meta.url), "utf8")));
const HAND = 10;

function state() {
  const types = { core_types: ["Land"], supertypes: ["Basic"], subtypes: ["Plains"] };
  const cost = { type: "NoCost" };
  const printed = { oracle_id: oracle, face_name: "Plains" };
  const land = {
    ...json("game_object.json"), id: HAND, card_id: HAND, zone: "Hand", name: "Plains", base_name: "Plains",
    entered_battlefield_turn: null, card_types: types, base_card_types: types, power: null, toughness: null,
    base_power: null, base_toughness: null, mana_cost: cost, base_mana_cost: cost, color: [], base_color: [],
    keywords: [], base_keywords: [], printed_ref: printed, base_printed_ref: printed,
  };
  return {
    ...native, ability_onset_record: "Recorded", rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as Json), min_players: 2, max_players: 2 },
    players: [0, 1].map((seat) => ({ ...player, id: seat, hand: seat === 0 ? [HAND] : [], library: [], graveyard: [] })),
    seat_order: [0, 1], objects: { [HAND]: land }, battlefield: [], stack: [], exile: [], command_zone: [],
    next_object_id: 20, priority_player: 0, priority_passes: [], priority_passing_modes: { 0: "FullControl" },
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

type Backend = "classic" | "webgl";
async function load(page: Page, backend: Backend) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { plains: {
    name: "Plains", scryfall_oracle_id: oracle, mana_cost: { type: "NoCost" },
    card_type: { core_types: ["Land"], supertypes: ["Basic"], subtypes: ["Plains"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {W}.)",
    keywords: [], color_identity: ["W"], abilities: [], triggers: [], static_abilities: [], replacements: [],
  } } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: { plains: catalog, [oracle]: catalog } }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route(/\/scryfall-printings(?:-shard-[0-9a-f]+)?\.json$/, (route) => route.fulfill({
    json: printingsFixtureBody(printings, new URL(route.request().url()).pathname.split("/").pop()!, width) ?? {},
  }));
  await page.route("**/scryfall-printings-singletons.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", data: [], has_more: false } }));
  await page.route("https://cards.scryfall.io/**", (route) => {
    const crop = new URL(route.request().url()).pathname.startsWith("/art_crop/");
    return route.fulfill({ contentType: "image/svg+xml", headers: { "access-control-allow-origin": "*" }, body: crop
      ? '<svg xmlns="http://www.w3.org/2000/svg" width="410" height="299"><rect width="410" height="299" fill="#b02080"/></svg>'
      : '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#18355a"/><rect x="39" y="78" width="410" height="299" fill="#b02080"/></svg>' });
  });
  await page.addInitScript((cardAnimationStyle) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 43, state: {
      language: "en", battlefieldCardDisplay: "art_crop", cardAnimationStyle, showOwnerPrintings: false,
      animationSpeedMultiplier: 2, vfxQuality: "full", tapRotation: "mtga", boardBackground: "none",
      masterVolume: 0, logPanelLastChoice: "closed", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      multiplayerSplitLayoutNudgeDismissed: true, dismissedFlowHelpNudge: true,
      dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
    } }));
  }, backend);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state()));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

type Box = { x: number; y: number; w: number; h: number };
type Sample = { flight: Box; art: Box; cropped: boolean };
type Probe = { last?: Sample; released: boolean };
type ProbeWindow = Window & { arrivalProbe?: Probe };

/** Sample the scene's actual draw mesh or the browser's clipped DOM box, immediately before unveil. */
async function observe(page: Page, backend: Backend) {
  await page.evaluate(({ backend, hand }) => {
    type Mesh = { position: { x: number; y: number }; scale: { x: number; y: number };
      material: { uniforms: { uFrontCrop: { value: { y: number } } } } };
    type Controller = { canvas?: HTMLCanvasElement; scene?: { flights: Map<number, { card: Mesh }> } };
    type Hook = { memoizedState?: Controller; next?: Hook };
    type Fiber = { memoizedState?: Hook; return?: Fiber };
    const canvas = document.querySelector<HTMLCanvasElement>("[data-card-vfx-state=ready]");
    let flights: Controller["scene"] | undefined;
    if (backend === "webgl") {
      if (!canvas) throw new Error("Expected WebGL, not Classic fallback");
      const key = Object.keys(canvas).find((name) => name.startsWith("__reactFiber$"));
      for (let fiber = key ? (canvas as unknown as Record<string, Fiber>)[key] : undefined; fiber && !flights; fiber = fiber.return) {
        for (let hook = fiber.memoizedState; hook; hook = hook.next) {
          const controller = hook.memoizedState;
          if (controller?.canvas === canvas && controller.scene?.flights instanceof Map) flights = controller.scene;
        }
      }
      if (!flights) throw new Error("Unable to observe the mounted WebGL scene");
    }
    const probe: Probe = { released: false };
    const observedWindow: ProbeWindow = window;
    observedWindow.arrivalProbe = probe;
    const sample = () => {
      const tile = document.querySelector(`[data-permanent-card="${hand}"]`);
      const artNode = tile?.querySelector('img[alt="Plains"].object-cover');
      if (tile && artNode && getComputedStyle(tile).visibility === "visible" && probe.last) {
        probe.released = true;
        return;
      }
      if (artNode) {
        const art = artNode.getBoundingClientRect();
        if (art.width && art.height) {
          const target = { x: art.x, y: art.y, w: art.width, h: art.height };
          const mesh = flights?.flights.get(hand)?.card;
          if (mesh && canvas) {
            const origin = canvas.getBoundingClientRect();
            const w = mesh.scale.x, h = mesh.scale.y;
            probe.last = { art: target, flight: { x: origin.left + mesh.position.x - w / 2, y: origin.top - mesh.position.y - h / 2, w, h },
              cropped: mesh.material.uniforms.uFrontCrop.value.y < 0.45 };
          } else if (backend === "classic") {
            const node = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]:not([data-board-card-still])');
            if (node?.style.transform && getComputedStyle(node).visibility === "visible") {
              const rect = node.getBoundingClientRect();
              const clip = node.style.clipPath.match(/^inset\((.*)\)$/)?.[1].split(" ").map(parseFloat);
              const [top, right, bottom, left] = clip ?? [0];
              // CSS may serialize an inset with 1–4 sides. This fixture's card lands upright.
              const r = right ?? top, b = bottom ?? top, l = left ?? r;
              const sx = rect.width / parseFloat(node.style.width), sy = rect.height / parseFloat(node.style.height);
              probe.last = { art: target, flight: { x: rect.x + l * sx, y: rect.y + top * sy,
                w: rect.width - (l + r) * sx, h: rect.height - (top + b) * sy }, cropped: clip !== undefined };
            }
          }
        }
      }
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, { backend, hand: HAND });
}

// Chromium needs explicit software WebGL opt-in on GPU-less workers.
test.use({ launchOptions: { args: ["--enable-unsafe-swiftshader"] } });

for (const backend of ["classic", "webgl"] as const) {
  test(`${backend}: the last flight frame aligns with the tile art at release`, async ({ page }) => {
    await load(page, backend);
    if (backend === "webgl") await expect(page.locator("[data-card-vfx-state=ready]")).toBeAttached();
    const hand = page.locator(`[data-hand-card][data-object-id="${HAND}"]`);
    await expect.poll(() => hand.evaluate((card) => Array.from(card.querySelectorAll("img"))
      .some((img) => img.complete && img.naturalWidth > 0 && img.src.includes("cards.scryfall.io")))).toBe(true);
    await page.addStyleTag({ content: "[data-card-preview]{display:none!important}" });
    const { x, y } = await visibleHandCardPoint(hand);
    await observe(page, backend);
    await page.mouse.dblclick(x, y);
    await page.mouse.move(2, 2);
    const probe = () => page.evaluate(() => {
      const observedWindow: ProbeWindow = window;
      return observedWindow.arrivalProbe;
    });
    await expect.poll(async () => (await probe())?.released).toBe(true);
    const last = (await probe())!.last!;
    expect(last.cropped).toBe(true);
    for (const axis of ["x", "y", "w", "h"] as const) {
      expect(Math.abs(last.flight[axis] - last.art[axis]), axis).toBeLessThan(2);
    }
  });
}
