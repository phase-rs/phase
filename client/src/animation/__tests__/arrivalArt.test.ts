import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CardPose } from "../../components/animation/cardVfx/cardAnchors.ts";
import { residentNormalPrinting, warmCardPrintingMetadata, type PrintingEntry } from "../../services/scryfall.ts";
import { useConnectivityStore } from "../../stores/connectivityStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { arrivalArtAim, arrivalCrop, arrivalCropAmount, startArrivalArtWarmup } from "../arrivalArt.ts";

vi.mock("../../services/scryfall.ts", async (original) => ({
  ...await original<typeof import("../../services/scryfall.ts")>(),
  residentNormalPrinting: vi.fn(),
  warmCardPrintingMetadata: vi.fn(),
}));

const ORACLE = "bc71ebf6-2056-41f7-be35-b2e5c34afa99";
const HAND_ORACLE = "b2c6aa39-2d2a-459c-a555-fb48ba993373";
const NORMAL = "https://cards.scryfall.io/normal/front/a/b/ab.jpg";
const ART = "https://cards.scryfall.io/art_crop/front/a/b/ab.jpg";
const PRINTING: PrintingEntry = {
  id: "ab", set: "m15", set_name: "Magic 2015", collector_number: "1", released_at: "2014-07-18",
  frame: "2015", full_art: false, frame_effects: [], border_color: "black", faces: [{ normal: NORMAL, art_crop: ART }],
};
const preferences = usePreferencesStore.getState();
const connectivity = useConnectivityStore.getState();
const plains = gameObjectFactory.land().named("Plains").params({
  display_visible_to_viewer: true, printed_ref: { oracle_id: ORACLE, face_name: "Plains" },
});

beforeEach(() => {
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", animationSpeedMultiplier: 1, vfxQuality: "full" });
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  vi.mocked(residentNormalPrinting).mockImplementation((oracle, url) => oracle === ORACLE && url === NORMAL ? PRINTING : undefined);
});
afterEach(() => {
  document.body.replaceChildren();
  useGameStore.getState().reset();
  usePreferencesStore.setState(preferences);
  useConnectivityStore.setState(connectivity);
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

function image(src: string, loaded = true) {
  const img = document.createElement("img");
  img.src = src;
  Object.defineProperties(img, {
    complete: { value: loaded }, naturalWidth: { value: 137 }, naturalHeight: { value: 100 },
  });
  vi.spyOn(img, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 100, 110, 62));
  return img;
}

function tile(src = ART, loaded = true, painted = true) {
  const surface = document.createElement("div");
  surface.setAttribute("data-permanent-card", "7");
  const img = image(src, loaded);
  if (painted) img.dataset.permanentArt = "";
  surface.append(img);
  document.body.append(surface);
  return surface;
}

it.each([
  ["untapped", 0, 1], ["tapped", 90, 1], ["zoomed seat", -60, 1.4],
] as const)("ends on the actual art box (%s) and uses its cover crop", (_, angleDeg, zoom) => {
  const tilePose: CardPose = { x: 300, y: 500, w: 128 * zoom, h: 96 * zoom, angleDeg };
  const angle = angleDeg * Math.PI / 180;
  const artPose = { ...tilePose, x: 300 - 6 * zoom * Math.sin(angle), y: 500 + 6 * zoom * Math.cos(angle), w: 110 * zoom, h: 60 * zoom };
  const amount = arrivalCropAmount(1);
  const { box, uv } = arrivalCrop(tilePose, tilePose, { pose: artPose, imageAspect: 1.37 }, amount);
  const dx = box.x + box.w / 2 - tilePose.w / 2;
  const dy = box.y + box.h / 2 - tilePose.h / 2;
  expect(box.w).toBeCloseTo(artPose.w);
  expect(box.h).toBeCloseTo(artPose.h);
  expect(tilePose.x + dx * Math.cos(angle) - dy * Math.sin(angle)).toBeCloseTo(artPose.x);
  expect(tilePose.y + dx * Math.sin(angle) + dy * Math.cos(angle)).toBeCloseTo(artPose.y);
  expect(uv.w).toBeCloseTo(0.8402);
  expect(uv.h).toBeCloseTo(0.4402 * 1.37 / (110 / 60));
  expect(uv.y + uv.h / 2).toBeCloseTo(0.3348);
});

it("closes only with the tile's own loaded printing, not an override, missing, or hidden picture", () => {
  const card = plains.build();
  const front = image(NORMAL);
  expect(arrivalArtAim(tile(), card)?.(front)?.pose.w).toBe(110);
  expect(arrivalArtAim(tile(ART.replace("ab.jpg", "cd.jpg")), card)?.(front)).toBeNull();
  expect(arrivalArtAim(tile(ART, false), card)?.(front)).toBeNull();
  expect(arrivalArtAim(tile(ART, true, false), card)?.(front)).toBeNull();
  const missing = tile();
  missing.replaceChildren();
  expect(arrivalArtAim(missing, card)?.(front)).toBeNull();
  usePreferencesStore.setState({ artOverrides: { [ORACLE]: { scryfallId: "ab", setCode: "m15", collectorNumber: "1" } } });
  expect(arrivalArtAim(tile(), card)).toBeUndefined();
});

it("does not warm a resident-only arrival aim", () => {
  const aim = arrivalArtAim(tile(), plains.build(), { kind: "resident-only" });
  expect(aim?.(image(NORMAL))?.pose.w).toBe(110);
  expect(warmCardPrintingMetadata).not.toHaveBeenCalled();
});

it("abandons a closing window when its tile is rebuilt and does not adopt the replacement", () => {
  const surface = tile();
  const front = image(NORMAL);
  const aim = arrivalArtAim(surface, plains.build())!;
  expect(aim(front)?.pose.w).toBe(110);
  surface.replaceWith(surface.cloneNode(true));
  expect(aim(front)).toBeNull();
});

it.each([
  { frame: "2003" }, { border_color: "borderless" }, { full_art: true }, { frame_effects: ["showcase"] },
])("rejects the nonstandard printing %j without refusing the plain front", (variant) => {
  const surface = tile();
  const card = plains.build();
  const front = image(NORMAL);
  expect(arrivalArtAim(surface, card)?.(front)?.pose.w).toBe(110);
  vi.mocked(residentNormalPrinting).mockReturnValue({ ...PRINTING, ...variant });
  expect(arrivalArtAim(surface, card)?.(front)).toBeNull();
});

it.each([
  ["instant", gameObjectFactory.instant(), false],
  ["sorcery", gameObjectFactory.sorcery(), false],
  ["planeswalker", gameObjectFactory.planeswalker(), false],
  ["Saga", gameObjectFactory.enchantment().params({ card_types: { subtypes: ["Saga"] } }), false],
  ["creature", gameObjectFactory.creature(), true],
  ["land", gameObjectFactory.land(), true],
] as const)("gates warmup and closing by card type: %s", (name, factory, eligible) => {
  const card = factory.inHand().named(name).params({
    display_visible_to_viewer: true, printed_ref: { oracle_id: ORACLE, face_name: name },
  }).build();
  useGameStore.setState({ gameState: gameStateFactory.withPlayers({ id: 0, hand: [card.id] }, 1).withObjects(card).build() });
  startArrivalArtWarmup()();
  expect(warmCardPrintingMetadata).toHaveBeenCalledTimes(eligible ? 1 : 0);
  vi.mocked(warmCardPrintingMetadata).mockClear();
  const target = arrivalArtAim(tile(), card)?.(image(NORMAL));
  expect(target?.pose.w).toBe(eligible ? 110 : undefined);
  expect(warmCardPrintingMetadata).toHaveBeenCalledTimes(eligible ? 1 : 0);
});

it("reads a hidden hand card's printing only once its landing face is public", () => {
  const hidden = plains.inHand().ownedBy(0).params({ display_visible_to_viewer: false }).build();
  useGameStore.setState({ gameState: gameStateFactory.withPlayers({ id: 0, hand: [hidden.id] }, 1).withObjects(hidden).build() });
  const stop = startArrivalArtWarmup();
  try {
    expect(warmCardPrintingMetadata).not.toHaveBeenCalled();
    const visible = plains.withId(hidden.id).build();
    expect(arrivalArtAim(tile(), visible)?.(image(NORMAL))?.pose.w).toBe(110);
    expect(warmCardPrintingMetadata).toHaveBeenCalledExactlyOnceWith(ORACLE, expect.any(Function));
  } finally {
    stop();
  }
});

it.each(["Graveyard", "Exile", "Library"] as const)("does not warm an exposed %s card", (zone) => {
  const hand = gameObjectFactory.withId(1).land().named("Island").inHand().ownedBy(0).params({
    display_visible_to_viewer: true, printed_ref: { oracle_id: HAND_ORACLE, face_name: "Island" },
  }).build();
  const card = plains.withId(2).ownedBy(0).params({
    zone, display_visible_to_viewer: true, printed_ref: { oracle_id: ORACLE, face_name: "Plains" },
  }).build();
  const state = gameStateFactory
    .withPlayers({
      id: 0,
      hand: [hand.id],
      graveyard: zone === "Graveyard" ? [card.id] : [],
      library: zone === "Library" ? [card.id] : [],
    }, 1)
    .withObjects(hand, card).params({ exile: zone === "Exile" ? [card.id] : [] }).build();
  expect(state.players[0]?.hand).toEqual([hand.id]);
  expect(zone === "Graveyard" ? state.players[0]?.graveyard
    : zone === "Library" ? state.players[0]?.library : state.exile).toEqual([card.id]);
  useGameStore.setState({ gameState: state });
  startArrivalArtWarmup()();
  expect(warmCardPrintingMetadata).toHaveBeenCalledExactlyOnceWith(HAND_ORACLE, expect.any(Function));
});

it("Work Offline prevents reads and ends a crop already in progress", () => {
  const card = plains.build();
  const surface = tile();
  const front = image(NORMAL);
  const aim = arrivalArtAim(surface, card)!;
  expect(aim(front)?.pose.w).toBe(110);
  const allowed = vi.mocked(warmCardPrintingMetadata).mock.calls[0]![1];
  expect(allowed()).toBe(true);
  vi.mocked(warmCardPrintingMetadata).mockClear();
  useConnectivityStore.setState({ forcedOffline: true });
  expect(allowed()).toBe(false);
  expect(arrivalArtAim(surface, card)).toBeUndefined();
  expect(aim(front)).toBeNull();
  expect(warmCardPrintingMetadata).not.toHaveBeenCalled();
});

it.each(["full card", "reduced motion", "minimal", "instant"] as const)("does not warm hand metadata in %s mode", (mode) => {
  const inHand = plains.inHand().ownedBy(0).build();
  useGameStore.setState({ gameState: gameStateFactory.withPlayers({ id: 0, hand: [inHand.id] }, 1).withObjects(inHand).build() });
  startArrivalArtWarmup()();
  expect(warmCardPrintingMetadata).toHaveBeenCalledExactlyOnceWith(ORACLE, expect.any(Function));
  vi.mocked(warmCardPrintingMetadata).mockClear();
  switch (mode) {
    case "full card":
      usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
      break;
    case "reduced motion":
      vi.stubGlobal("matchMedia", () => ({ matches: true }));
      break;
    case "minimal":
      usePreferencesStore.setState({ vfxQuality: "minimal" });
      break;
    case "instant":
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      break;
  }
  startArrivalArtWarmup()();
  expect(warmCardPrintingMetadata).not.toHaveBeenCalled();
});

it("does not jump into a crop if printing metadata lands after closing would have started", () => {
  const surface = tile();
  const front = image(NORMAL);
  const card = plains.build();
  vi.mocked(residentNormalPrinting).mockReturnValueOnce(undefined);
  const first = arrivalArtAim(surface, card)!;
  expect(first(front)).toBeNull();
  expect(first(front)).toBeNull();
  expect(arrivalArtAim(surface, card)?.(front)?.pose.w).toBe(110);
});

it("does not crop a face-down permanent, transformed card, or token copy", () => {
  const surface = tile();
  expect(arrivalArtAim(surface, plains.build())?.(image(NORMAL))?.pose.w).toBe(110);
  for (const card of [plains.params({ face_down: true }).build(), plains.params({ transformed: true }).build(), plains.params({ is_token: true }).build()]) {
    expect(arrivalArtAim(surface, card)).toBeUndefined();
  }
});
