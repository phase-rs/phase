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
const ART_WIDTH = 410;
const ART_HEIGHT = 299;
const LANDMARKS = [
  { name: "top left", col: 0, row: 0, rgb: [0xb0, 0x20, 0x80] },
  { name: "top right", col: 1, row: 0, rgb: [0x38, 0xb0, 0x48] },
  { name: "bottom left", col: 0, row: 1, rgb: [0xe0, 0xb0, 0x30] },
  { name: "bottom right", col: 1, row: 1, rgb: [0x30, 0xa8, 0xd0] },
];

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
  const quadrants = LANDMARKS.map(({ col, row, rgb }) =>
    `<rect x="${col * ART_WIDTH / 2}" y="${row * ART_HEIGHT / 2}" width="${ART_WIDTH / 2}" height="${ART_HEIGHT / 2}" fill="rgb(${rgb.join(",")})"/>`,
  ).join("");
  await page.route("https://cards.scryfall.io/**", (route) => {
    const crop = new URL(route.request().url()).pathname.startsWith("/art_crop/");
    const pictureWidth = crop ? ART_WIDTH : 488, pictureHeight = crop ? ART_HEIGHT : 680;
    const picture = crop ? quadrants
      : `<rect width="488" height="680" fill="#18355a"/><g transform="translate(39 78)">${quadrants}</g>`;
    return route.fulfill({
      contentType: "image/svg+xml", headers: { "access-control-allow-origin": "*" },
      body: `<svg xmlns="http://www.w3.org/2000/svg" width="${pictureWidth}" height="${pictureHeight}">${picture}</svg>`,
    });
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
type Probe = { sample?: Sample; released: boolean };
type ProbeWindow = Window & { arrivalProbe?: () => Probe };

/** Read the actual draw mesh or clipped DOM box after each stepped frame. */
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
    const observedWindow: ProbeWindow = window;
    observedWindow.arrivalProbe = () => {
      const tile = document.querySelector(`[data-permanent-card="${hand}"]`);
      const artNode = tile?.querySelector('img[alt="Plains"].object-cover');
      if (!tile || !artNode) return { released: false };
      if (getComputedStyle(tile).visibility === "visible") return { released: true };
      const art = artNode.getBoundingClientRect();
      if (!art.width || !art.height) return { released: false };
      const target = { x: art.x, y: art.y, w: art.width, h: art.height };
      const mesh = flights?.flights.get(hand)?.card;
      if (mesh && canvas) {
        const origin = canvas.getBoundingClientRect();
        const w = mesh.scale.x, h = mesh.scale.y;
        return { released: false, sample: { art: target,
          flight: { x: origin.left + mesh.position.x - w / 2, y: origin.top - mesh.position.y - h / 2, w, h },
          cropped: mesh.material.uniforms.uFrontCrop.value.y < 0.45,
        } };
      }
      if (backend === "classic") {
        const node = document.querySelector<HTMLElement>('[data-board-card-flight="resolve-permanent"]:not([data-board-card-still])');
        if (node?.style.transform && getComputedStyle(node).visibility === "visible") {
          const rect = node.getBoundingClientRect();
          const clip = node.style.clipPath.match(/^inset\((.*)\)$/)?.[1].split(" ").map(parseFloat);
          const [top, right, bottom, left] = clip ?? [0];
          // CSS may serialize an inset with 1–4 sides. This fixture's card lands upright.
          const r = right ?? top, b = bottom ?? top, l = left ?? r;
          const sx = rect.width / parseFloat(node.style.width), sy = rect.height / parseFloat(node.style.height);
          return { released: false, sample: { art: target, flight: { x: rect.x + l * sx, y: rect.y + top * sy,
            w: rect.width - (l + r) * sx, h: rect.height - (top + b) * sy }, cropped: clip !== undefined } };
        }
      }
      return { released: false };
    };
  }, { backend, hand: HAND });
}

async function expectArtPixels(page: Page, png: string) {
  const samples = await page.evaluate(async ({ png, landmarks }) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
    const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
    context.drawImage(image, 0, 0);
    // The press scales the screenshot with the flight. Sample in fractions of
    // that box, close enough to both seams to catch shifts but clear of their
    // antialiasing and of the outside edges.
    const bounds = (size: number, half: number) =>
      half === 0 ? [Math.ceil(size * 0.2), Math.floor(size * 0.45)] as const
        : [Math.ceil(size * 0.55), Math.floor(size * 0.8)] as const;
    const samples = landmarks.map(({ name, col, row, rgb }) => {
      const [left, right] = bounds(image.width, col);
      const [top, bottom] = bounds(image.height, row);
      const { data } = context.getImageData(left, top, right - left, bottom - top);
      let matching = 0;
      for (let i = 0; i < data.length; i += 4) {
        if (rgb.every((c, channel) => Math.abs(data[i + channel] - c) <= 24)) matching++;
      }
      return { name, share: matching / (data.length / 4) };
    });
    image.close();
    return samples;
  }, { png, landmarks: LANDMARKS });
  expect(samples.filter(({ share }) => share <= 0.9)).toEqual([]);
}

// Chromium needs explicit software WebGL opt-in on GPU-less workers.
test.use({ launchOptions: { args: ["--enable-unsafe-swiftshader"] } });

for (const backend of ["classic", "webgl"] as const) {
  test(`${backend}: the last flight frame shows the art and aligns with the tile at release`, async ({ page }) => {
    await page.clock.install();
    await load(page, backend);
    if (backend === "webgl") await expect(page.locator("[data-card-vfx-state=ready]")).toBeAttached();
    const hand = page.locator(`[data-hand-card][data-object-id="${HAND}"]`);
    await expect.poll(() => hand.evaluate((card) => Array.from(card.querySelectorAll("img"))
      .some((img) => img.complete && img.naturalWidth > 0 && img.src.includes("cards.scryfall.io")))).toBe(true);
    await page.addStyleTag({ content: "[data-card-preview]{display:none!important}" });
    await page.clock.pauseAt(await page.evaluate(() => Date.now() + 10_000));
    await page.clock.runFor(2000);
    const { x, y } = await visibleHandCardPoint(hand);
    await observe(page, backend);
    await page.mouse.dblclick(x, y);
    await page.mouse.move(2, 2);
    const probe = () => page.evaluate(() => {
      const observedWindow: ProbeWindow = window;
      return observedWindow.arrivalProbe!();
    });
    const axes = ["x", "y", "w", "h"] as const;
    const captured: { last?: Sample; png?: string } = {};
    await expect.poll(async () => {
      // Keep the page between frames during capture. Never accept pixels from
      // the revealed tile, whose art would also match the flight's expected colour.
      await page.clock.runFor(16);
      const { sample, released } = await probe();
      if (released && captured.last) return true;
      if (!sample) return false;
      let png: string | undefined;
      if (sample.cropped && axes.every((axis) => Math.abs(sample.flight[axis] - sample.art[axis]) < 2)) {
        // Clip to the flight's art box, not the tile's: the press scales it.
        const { x, y, w, h } = sample.flight;
        const left = Math.ceil(x), top = Math.ceil(y);
        png = (await page.screenshot({ scale: "css", clip: {
          x: left, y: top, width: Math.floor(x + w) - left, height: Math.floor(y + h) - top,
        } })).toString("base64");
        if ((await probe()).released) return !!captured.last;
      }
      captured.last = sample;
      captured.png = png;
      return false;
    }, { intervals: [20] }).toBe(true);
    const last = captured.last!;
    expect(last.cropped).toBe(true);
    for (const axis of axes) {
      expect(Math.abs(last.flight[axis] - last.art[axis]), axis).toBeLessThan(2);
    }
    expect(captured.png, "screenshot of the last veiled flight frame").toBeDefined();
    await expectArtPixels(page, captured.png!);
  });
}
