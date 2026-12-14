import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { StrictMode } from "react";
import { createPortal } from "react-dom";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { motionValue } from "framer-motion";
import type { CardPrinting } from "../../../../adapter/types.ts";
import type { OwnerImageFace } from "../../../../hooks/useCardImage.ts";
import { getCardImageSrcSetProps } from "../../../card/cardImageSrcSet.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { CardFoilClockProvider, CardFoilImage } from "../CardFoilOverlay.tsx";

const stylesheet = readFileSync(resolve(__dirname, "../cardFoil.css"), "utf8");

function face(
  oracleId: string, printingId: string, set_code: string, collector_number: string,
  resolved_finish: CardPrinting["resolved_finish"], path: string, revision: string,
): OwnerImageFace {
  const src = `https://cards.scryfall.io/normal/front/${path}/${printingId}.jpg?${revision}`;
  return {
    generation: printingId, oracleId, printingId, faceIndex: 0,
    source: { kind: "remote", src }, printing: { set_code, collector_number, resolved_finish },
  };
}

const witness = face("30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c", "39704000-65d3-4d39-849e-a3b617376bbc",
  "cmm", "286", { foil: "standard" }, "3/9", "1783915632");
const pearl = face("19015380-1332-4960-8cc6-0732009525a2", "33eec8c7-0391-4d9d-a388-d4bbd11abf03",
  "cmm", "612", "etched", "3/3", "1783915522");
const squall = face("e2348e0e-eeca-47b5-9417-bf4470ec29bb", "51df7137-8bfc-4140-b436-88834bd78b73",
  "fin", "547", { foil: "surge" }, "5/1", "1783906439");

function imageState(image: HTMLElement, currentSrc: string, complete = true) {
  Object.defineProperties(image, {
    currentSrc: { configurable: true, value: currentSrc },
    complete: { configurable: true, value: complete },
    naturalWidth: { configurable: true, value: complete ? 488 : 0 },
    naturalHeight: { configurable: true, value: complete ? 680 : 0 },
  });
}

function finishOf(image: HTMLElement) {
  return image.nextElementSibling?.getAttribute("data-card-foil") ?? null;
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("keeps the shared base sheen on Standard and Surge", () => {
  const sheen = rule(".card-foil-overlay").match(/--foil-sheen:\s*linear-gradient\(115deg,([^;]+)\);/);
  expect(sheen).not.toBeNull();
  const alphas = [...sheen![1].matchAll(/#[\da-f]{6}([\da-f]{2})\b/gi)]
    .map(([, alpha]) => Number.parseInt(alpha, 16));
  expect(alphas).toHaveLength(3);
  for (const [index, original] of [0x12, 0x0b, 0x14].entries()) {
    expect(alphas[index]).toBeGreaterThanOrEqual(original * 2.5);
    expect(alphas[index]).toBeLessThanOrEqual(original * 3);
  }
  expect(rule('.card-foil-overlay.foil-standard')).toContain("background-image: var(--foil-sheen)");
  expect(rule('.card-foil-overlay[data-card-foil="surge"]::before')).toContain("background: var(--foil-sheen)");
});

it("places the Standard sweep beyond the card at both wrap endpoints", () => {
  const sweep = rule('.card-foil-overlay.foil-standard::before');
  expect(sweep).toContain("background-size: 400% 400%");
  expect(sweep).toContain("background-position: var(--foil-position) var(--foil-position)");
  // Simultaneous endpoint positions sample the first or last quarter.
  const [start, end] = [...sweep.matchAll(/transparent (\d+)%/g)].map(([, percent]) => Number(percent));
  expect(start).toBeGreaterThan(25);
  expect(end).toBeLessThan(75);
});

function rule(selector: string) {
  const start = stylesheet.lastIndexOf(`${selector} {`);
  expect(start, selector).toBeGreaterThanOrEqual(0);
  return stylesheet.slice(start, stylesheet.indexOf("}", start));
}

const surgeSelector = '.card-foil-overlay[data-card-foil="surge"]';

it("renders the approved Surge stroke, sweep, glow and patch layers in order", async () => {
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  render(<CardFoilImage src={squall.source.src} ownerFace={squall} alt="Surge card" />);
  const image = screen.getByRole("img", { name: "Surge card" });
  imageState(image, squall.source.src);
  await act(async () => fireEvent.load(image));
  const layer = image.nextElementSibling!;
  expect(layer.getAttribute("data-card-foil")).toBe("surge");
  expect(rule(surgeSelector)).toContain('url("./surgeFoilStrokes.png")');
  expect(rule(surgeSelector)).toContain("display: contents");
  expect(rule('.card-foil-overlay:where([data-card-foil="surge"]) > span')).toMatch(
    /mask-image: var\(--surge-strokes\);[^}]*mask-mode: luminance;/,
  );
  const layers = [
    ["surge-strokes", ".02"],
    ["surge-sweep", ".60"],
    ["surge-sweep-glow", ".10"],
    ["surge-patch-1", ".45"],
    ["surge-patch-2", ".35"],
    ["surge-patch-3", ".25"],
  ];
  expect([...layer.children].map((child) => child.classList.item(child.classList.length - 1)))
    .toEqual(layers.map(([name]) => name));
  for (const [name, opacity] of layers) {
    expect(rule(`.card-foil-overlay > .${name}`)).toContain(`opacity: ${opacity};`);
  }
  expect(rule(".card-foil-overlay > .surge-sweep")).toContain("var(--surge-strokes), var(--surge-sweep-mask)");
  expect(rule(".card-foil-overlay > .surge-sweep-glow")).toContain("mix-blend-mode: soft-light;");
  const patches = rule(".card-foil-overlay > .surge-patch");
  expect(patches).toContain("mask-mode: luminance, alpha, alpha;");
  expect(patches).toContain("mask-composite: intersect;");
  for (const [index, angles] of [[52, 147], [12, 98], [75, 165]].entries()) {
    const patch = rule(`.card-foil-overlay > .surge-patch-${index + 1}`);
    expect(patch).toContain("mask-image: var(--surge-strokes),");
    expect([...patch.matchAll(/repeating-linear-gradient\((\d+)deg/g)].map(([, angle]) => Number(angle)))
      .toEqual(angles);
  }
});

it("scales every Surge sweep and patch length with the aligned card width", async () => {
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  render(<CardFoilImage src={squall.source.src} ownerFace={squall} alt="Surge card" />);
  const image = screen.getByRole<HTMLImageElement>("img", { name: "Surge card" });
  let width = 180;
  Object.defineProperty(image, "offsetWidth", { get: () => width });
  imageState(image, image.src);
  await act(async () => fireEvent.load(image));
  const layer = image.nextElementSibling as HTMLElement;
  expect(layer.style.getPropertyValue("--foil-width")).toBe("180px");
  width = 360;
  fireEvent(window, new Event("resize"));
  expect(layer.style.getPropertyValue("--foil-width")).toBe("360px");
  const surge = rule(surgeSelector);
  expect(surge).toContain("--surge-unit: calc(var(--foil-width) / 180);");
  expect(surge).toContain("--foil-period: 36000;");
  const lengths = (css: string) => [...css.matchAll(/(-?\d+) \* var\(--surge-unit\)/g)]
    .map(([, length]) => Number(length));
  expect(lengths(surge)).toEqual([1920, 340, 420, 470, 550, 640]);
  for (const [index, expected] of [
    [690, -510, 60, 110, 160, 230, 40, 80, 126, 170],
    [-570, 780, 50, 86, 130, 190, 70, 120, 176, 260],
    [450, -630, 30, 60, 96, 150, 50, 90, 138, 210],
  ].entries()) {
    expect(lengths(rule(`.card-foil-overlay > .surge-patch-${index + 1}`))).toEqual(expected);
  }
});

it("keeps the Surge strokes and one fixed patch visible under reduced motion", () => {
  const surge = rule(surgeSelector);
  expect(surge).toContain("--surge-phase: .45;");
  expect(surge).toContain("--surge-moving-layer: none;");
  expect(stylesheet).toMatch(
    /@media \(prefers-reduced-motion: no-preference\)\s*\{\s*\.card-foil-overlay\[data-card-foil="surge"\]\[data-foil-motion="moving"\]\s*\{[^}]*--surge-phase: var\(--foil-phase, \.45\);[^}]*--surge-moving-layer: block;/,
  );
  for (const name of ["surge-sweep", "surge-sweep-glow", "surge-patch-1", "surge-patch-2"]) {
    expect(rule(`.card-foil-overlay > .${name}`)).toContain("display: var(--surge-moving-layer);");
  }
  for (const name of ["surge-strokes", "surge-patch-3"]) {
    expect(rule(`.card-foil-overlay > .${name}`)).toContain("display: block;");
  }
});

it("scopes the static Standard wash and hides only its moving decorations", () => {
  expect(rule('.card-foil-overlay[data-foil-motion="static"]')).toContain("--foil-motion-opacity: .7;");
  expect(rule('.card-foil-overlay[data-foil-motion="static"] > .foil-pointer-glint')).toContain("display: none;");
  expect(stylesheet).not.toMatch(/\.card-foil-overlay:not\([^\n]+\) > span/);
});

const fracture = face("4421ab7d-6d9b-4edd-b5a0-53a8ed84da6f", "be305eb6-13b6-4b5d-9ca0-2dd4cafd0ac7",
  "fra", "413", { foil: "fracture" }, "b/e", "1790137202");
const galaxy = face("f1750962-a87c-49f6-b731-02ae971ac6ea", "4a3a4070-18e8-4f5e-bf64-a191ddf3210e",
  "unf", "528", { foil: "galaxy" }, "4/a", "1783920341");
const etched = face("c749f23c-40c0-4159-b84c-a70cbb062c14", "565b0c50-4754-4867-a38d-e7d6b6475793",
  "cmm", "460", "etched", "5/6", "1783915574");

it.each([
  ["fracture", "Emrakul, the Exigent Doom", fracture, [
    "foil-fracture-lines", "foil-fracture-facets", "foil-fracture-spark", "foil-fracture-bloom",
  ]],
  ["galaxy", "Hallowed Fountain", galaxy, [
    "foil-galaxy-tint", "foil-galaxy-stars-a", "foil-galaxy-stars-b", "foil-galaxy-flare", "foil-galaxy-bloom",
  ]],
  ["etched", "Grand Abolisher", etched, [
    "foil-etched-matte", "foil-etched-frost", "foil-etched-metal", "foil-etched-glitter", "foil-etched-bloom",
  ]],
  ["retro", "Sol Ring",
    face("6ad8011d-3471-4369-9d68-b264cc027487", "5b9fe249-9bda-462b-922c-f01c904c233a",
      "sld", "1664", { foil: "retro" }, "5/b", "1783910871"),
    ["foil-retro-wash", "foil-bloom", "foil-mirror"]],
  ["rainbow", "Bitterblossom",
    face("fb868840-09fa-49b1-85cb-b08ad065e972", "776b5cdd-a1e3-4b41-aeb4-d68f1dbaf56d",
      "sld", "1898", { foil: "rainbow" }, "7/7", "1783906684"),
    ["foil-rainbow-wash", "foil-rainbow-arcs", "foil-rainbow-sheen"]],
  ["double_rainbow", "Howling Mine",
    face("d26b27db-a567-4631-b4b6-7294222fbdd1", "f62689d0-5957-41f4-aade-40a0ed4f2468",
      "brr", "83z", { foil: "double_rainbow" }, "f/6", "1783919759"),
    ["foil-wash-soft", "foil-vertical-spectrum", "foil-bloom"]],
  ["halo", "Questing Beast",
    face("b685757b-521e-4353-a233-97052359723d", "de1c717a-ede7-4f6d-b9a9-da6cf0fd3d5d",
      "sld", "1263", { foil: "halo" }, "d/e", "1783916628"),
    ["foil-pale", "foil-halo-bloom"]],
  ["confetti", "Nature's Will",
    face("9837287b-d821-4655-8f01-93fc6c7f0ecc", "e1df9328-97ef-46aa-9d2c-897f62de0427",
      "wot", "102", { foil: "confetti" }, "e/1", "1783914901"),
    ["foil-confetti-sweep", "foil-bloom"]],
  ["oil_slick", "Tyrranax Rex",
    face("6e42da0c-151e-468d-91cb-5a5b117a9298", "a0c9989f-6314-4bae-9404-430582af2bf5",
      "one", "355", { foil: "oil_slick" }, "a/0", "1783917939"),
    ["foil-dark", "foil-oil-sweep"]],
  ["chocobo_track", "Island",
    face("b2c6aa39-2d2a-459c-a555-fb48ba993373", "95ef40f4-7d88-4fb6-bfdd-8d07c96e4ff8",
      "fic", "479", { foil: "chocobo_track" }, "9/5", "1783904644"),
    ["foil-pale", "foil-bloom"]],
  ["ripple", "Satya, Aetherflux Genius",
    face("ce8af7dd-49df-4419-9776-4157efc60b0f", "65a9bda0-80eb-4aa9-ad89-9f73e65dbce3",
      "m3c", "142", { foil: "ripple" }, "6/5", "1783911398"),
    ["foil-ripple-a", "foil-ripple-b", "foil-ripple-spectrum"]],
  ["step_and_compleat", "Sheoldred, the Apocalypse",
    face("34f34409-326d-4994-a0ea-1a69aa278f03", "5ee7c1b3-36c3-4f81-a45d-f34331db5b18",
      "dmu", "436", { foil: "step_and_compleat" }, "5/e", "1783918186"),
    ["foil-phyrexian-base", "foil-phyrexian-lit", "foil-step-wash", "foil-step-bloom"]],
  ["mana", "Koma, World-Eater",
    face("1ebf2142-f171-40cd-8143-15f50084b707", "a338cc7f-1134-42b4-b384-a93a4f92edc9",
      "fdn", "408", { foil: "mana" }, "a/3", "1783908998"),
    ["foil-mana-dots-base", "foil-mana-dots-lit", "foil-mana-sweep", "foil-vertical-spectrum"]],
  ["textured", "Liliana, the Last Hope",
    face("64a9a6b4-26b5-4d23-be86-85c54e9c4727", "d5e2a410-fca6-4d3d-9b6b-519a968e5e86",
      "2x2", "573", { foil: "textured" }, "d/5", "1783921685"),
    ["foil-guilloche-base", "foil-guilloche-lit", "foil-textured-wash", "foil-pale"]],
  ["masterpiece", "Mox Opal",
    face("de2440de-e948-4811-903c-0bbe376ff64d", "522b853d-cfd9-466b-a6ff-08b466be2b6f",
      "mps", "19", { foil: "masterpiece" }, "5/2", "1783937249"),
    ["foil-masterpiece-base", "foil-masterpiece-spectrum", "foil-masterpiece-sweep", "foil-bloom"]],
  ["first_place", "Aatchik, Emerald Radian",
    face("405c4a7b-dbb3-48a1-9205-7dbe6e2ad363", "71074080-d83d-4b4a-b385-f918186530b4",
      "dft", "473", { foil: "first_place" }, "7/1", "1783907776"),
    ["foil-first-place-spectrum", "foil-first-place-edge", "foil-first-place-sweep", "foil-bloom"]],
] as const)("paints the ordered %s layers only after the exact face decodes", async (recipe, name, ownerFace, layers) => {
  const decode = vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  const { src } = ownerFace.source;
  render(<CardFoilImage src={src} ownerFace={ownerFace} alt={name} />);
  const image = screen.getByRole("img", { name });
  imageState(image, witness.source.src);
  await act(async () => fireEvent.load(image));
  expect(finishOf(image)).toBeNull();
  expect(decode).not.toHaveBeenCalled();

  imageState(image, src);
  await act(async () => fireEvent.load(image));
  expect(finishOf(image)).toBe(recipe);
  expect([...image.nextElementSibling!.children].map((layer) => layer.classList.item(0))).toEqual(layers);

  imageState(image, src, false);
  Object.defineProperty(image, "complete", { value: true });
  await act(async () => fireEvent.error(image));
  expect(finishOf(image)).toBeNull();
});

it.each(["future-treatment", "constructor"])("uses the Standard recipe for unknown display key %s after exact paint", async (key) => {
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  const ownerFace = {
    ...witness,
    printing: { ...witness.printing, resolved_finish: { foil: key } as unknown as CardPrinting["resolved_finish"] },
  };
  render(<CardFoilImage src={witness.source.src} ownerFace={ownerFace} alt="Eternal Witness" />);
  const image = screen.getByRole("img", { name: "Eternal Witness" });
  expect(finishOf(image)).toBeNull();
  imageState(image, witness.source.src);
  await act(async () => fireEvent.load(image));
  expect(finishOf(image)).toBe(key);
  expect(image.nextElementSibling?.classList.contains("foil-standard")).toBe(true);
  expect(image.nextElementSibling?.firstElementChild?.className).toBe("foil-pointer-glint");
});

it("spreads sequential object IDs across phases and periods and preserves timing across renders", async () => {
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  const ids = [41, 42, 43];
  const card = (id: number, alt: string) =>
    <CardFoilImage key={alt} src={witness.source.src} ownerFace={witness} foilObjectId={id} alt={alt} />;
  const tree = (prefix: string, preview = false) => (
    <>
      {ids.map((id) => card(id, `${prefix} ${id}`))}
      {preview && createPortal(card(41, "Preview 41"), document.body)}
    </>
  );
  const timing = async (name: string) => {
    const image = screen.getByRole<HTMLImageElement>("img", { name });
    imageState(image, image.src);
    await act(async () => fireEvent.load(image));
    const layer = image.nextElementSibling as HTMLElement;
    expect(layer.dataset.cardFoil).toBe("standard");
    return ["--foil-offset", "--foil-period-scale"].map((property) => {
      const value = layer.style.getPropertyValue(property);
      expect(value).not.toBe("");
      return Number(value);
    });
  };
  const view = render(tree("Board"));
  const timings = [];
  for (const id of ids) timings.push(await timing(`Board ${id}`));

  view.rerender(tree("Board", true));
  expect(await timing("Board 41")).toEqual(timings[0]);
  expect(await timing("Preview 41")).toEqual(timings[0]);
  view.rerender(tree("Graveyard"));
  expect(await timing("Graveyard 41")).toEqual(timings[0]);

  for (const [index, [phase, period]] of timings.entries()) {
    expect(phase).toBeGreaterThanOrEqual(0);
    expect(phase).toBeLessThan(1);
    expect(period).toBeGreaterThanOrEqual(0.8);
    expect(period).toBeLessThanOrEqual(1.2);
    for (const [otherPhase, otherPeriod] of timings.slice(index + 1)) {
      const phaseGap = Math.abs(phase - otherPhase);
      expect(Math.min(phaseGap, 1 - phaseGap)).toBeGreaterThan(0.08);
      expect(Math.abs(period - otherPeriod)).toBeGreaterThan(0.05);
    }
  }
  expect(stylesheet).toMatch(/var\(--card-foil-time, 0\)\s*\/\s*\(var\(--foil-period\)\s*\*\s*var\(--foil-period-scale\)\)\s*\+\s*var\(--foil-offset\)/);
});

it("uses one clock for three loaded treatments including a portal and restarts after reduced motion", async () => {
  let reduced = false;
  const media = Object.defineProperty(new EventTarget(), "matches", { get: () => reduced });
  vi.stubGlobal("matchMedia", () => media);
  const pending = new Map<number, FrameRequestCallback>();
  let handle = 0;
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    pending.set(++handle, cb);
    return handle;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => pending.delete(id));
  const frameAt = (time: number) => {
    expect(pending.size).toBe(1);
    const [[id, run]] = pending;
    pending.delete(id);
    act(() => run(time));
  };
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  const time = (layer: HTMLElement) => layer.style.getPropertyValue("--card-foil-time");
  const x = motionValue(0);
  const y = motionValue(0);
  const tree = () => (
    <StrictMode>
      <CardFoilClockProvider>
        <CardFoilImage src={witness.source.src} {...getCardImageSrcSetProps(witness.source.src)} ownerFace={witness} foilObjectId={11} foilTilt={{ x, y }} alt="Eternal Witness" />
        <CardFoilImage src={pearl.source.src} ownerFace={pearl} foilObjectId={12} alt="Pearl Medallion" />
        {createPortal(<CardFoilImage src={squall.source.src} ownerFace={squall} foilObjectId={13} alt="Squall, SeeD Mercenary" />, document.body)}
      </CardFoilClockProvider>
    </StrictMode>
  );
  const first = render(tree());
  const images = ["Eternal Witness", "Pearl Medallion", "Squall, SeeD Mercenary"].map((name) =>
    screen.getByRole<HTMLImageElement>("img", { name }));
  expect(pending.size).toBe(0);
  for (const image of images) {
    imageState(image, image.src);
    fireEvent.load(image);
  }
  await act(async () => {});
  expect(images.map(finishOf)).toEqual(["standard", "etched", "surge"]);
  const layers = images.map((image) => image.nextElementSibling as HTMLElement);
  const offsets = layers.map((layer) => layer.style.getPropertyValue("--foil-offset"));
  expect(new Set(offsets).size).toBe(3);
  frameAt(100);
  frameAt(7900);
  expect(time(document.documentElement)).toBe("");
  expect(layers.map(time)).toEqual(["7800", "7800", "7800"]);
  expect(layers.map((layer) => layer.style.getPropertyValue("--foil-offset"))).toEqual(offsets);
  const alternate = witness.source.src.replace("/normal/", "/small/");
  imageState(images[0], alternate, false);
  frameAt(7916);
  expect(layers.map(time)).toEqual(["", "7816", "7816"]);
  expect(images.map(finishOf)).toEqual([null, "etched", "surge"]);
  imageState(images[0], alternate);
  fireEvent.load(images[0]);
  await act(async () => {});
  layers[0] = images[0].nextElementSibling as HTMLElement;
  expect(layers.map(time)).toEqual(["7816", "7816", "7816"]);
  expect(finishOf(images[0])).toBe("standard");

  act(() => x.set(3));
  expect(layers[0].style.getPropertyValue("--foil-x")).toBe("71%");

  act(() => {
    reduced = true;
    media.dispatchEvent(new Event("change"));
  });
  expect(images.map(finishOf)).toEqual(["standard", "etched", "surge"]);
  expect(layers.every((layer) => layer.dataset.foilMotion === "static")).toBe(true);
  expect(pending.size).toBe(0);
  expect(layers.map(time)).toEqual(["", "", ""]);
  act(() => x.set(4));
  fireEvent.pointerMove(images[0], { clientX: 20, clientY: 30 });
  expect(layers[0].style.getPropertyValue("--foil-x")).toBe("");

  act(() => {
    reduced = false;
    media.dispatchEvent(new Event("change"));
  });
  frameAt(8000);
  frameAt(8016);
  expect(layers.map(time)).toEqual(["16", "16", "16"]);
  first.unmount();
  expect(pending.size).toBe(0);
  expect(layers.map(time)).toEqual(["", "", ""]);

  const second = render(tree());
  const image = screen.getByRole<HTMLImageElement>("img", { name: "Eternal Witness" });
  imageState(image, image.src);
  fireEvent.load(image);
  await act(async () => {});
  expect(finishOf(image)).toBe("standard");
  expect((image.nextElementSibling as HTMLElement).style.getPropertyValue("--foil-offset")).toBe(offsets[0]);
  frameAt(9000);
  expect(time(image.nextElementSibling as HTMLElement)).toBe("0");
  second.unmount();
  expect(pending.size).toBe(0);
});

it("advances one shared clock with only loaded Surge cards", async () => {
  vi.stubGlobal("matchMedia", () => Object.assign(new EventTarget(), { matches: false }));
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  const pending = new Map<number, FrameRequestCallback>();
  let handle = 0;
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => {
    pending.set(++handle, run);
    return handle;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => pending.delete(id));
  const frameAt = (time: number) => {
    expect(pending.size).toBe(1);
    const [[id, run]] = pending;
    pending.delete(id);
    act(() => run(time));
  };
  const { unmount } = render(
    <CardFoilClockProvider>
      <CardFoilImage src={squall.source.src} ownerFace={squall} foilObjectId={13} alt="Surge card 1" />
      <CardFoilImage src={squall.source.src} ownerFace={squall} foilObjectId={14} alt="Surge card 2" />
    </CardFoilClockProvider>,
  );
  const images = ["Surge card 1", "Surge card 2"].map((name) =>
    screen.getByRole<HTMLImageElement>("img", { name }));
  expect(pending.size).toBe(0);
  await act(async () => {
    for (const image of images) {
      imageState(image, image.src);
      fireEvent.load(image);
    }
  });
  expect(images.map(finishOf)).toEqual(["surge", "surge"]);
  frameAt(100);
  const layers = images.map((image) => image.nextElementSibling as HTMLElement);
  const times = () => layers.map((layer) => layer.style.getPropertyValue("--card-foil-time"));
  expect(times()).toEqual(["0", "0"]);
  frameAt(116);
  expect(times()).toEqual(["16", "16"]);
  unmount();
  expect(pending.size).toBe(0);
  expect(times()).toEqual(["", ""]);
});

it("checks the complete selected rung and retires pending decode when it changes", async () => {
  const { src } = witness.source;
  const small = src.replace("/normal/", "/small/");
  const offered = getCardImageSrcSetProps(src);
  const onError = vi.fn();
  render(<CardFoilImage src={src} {...offered} ownerFace={witness} alt="Eternal Witness" onError={onError} />);
  const image = screen.getByRole("img", { name: "Eternal Witness" });
  const decodes: Array<() => void> = [];
  Object.defineProperty(image, "decode", {
    value: () => new Promise<void>((resolve) => decodes.push(resolve)),
  });
  imageState(image, small.replace(/\?.*/, "?wrong"));
  fireEvent.load(image);
  expect(finishOf(image)).toBeNull();
  expect(decodes).toHaveLength(0);

  imageState(image, small);
  fireEvent.load(image);
  expect(decodes).toHaveLength(1);
  imageState(image, src, false);
  fireEvent(window, new Event("resize"));
  fireEvent.error(image);
  fireEvent.load(image);
  expect(onError).not.toHaveBeenCalled();
  imageState(image, small);
  fireEvent.load(image);
  expect(decodes).toHaveLength(2);
  await act(async () => decodes[0]());
  expect(finishOf(image)).toBeNull();
  await act(async () => decodes[1]());
  expect(finishOf(image)).toBe("standard");

  fireEvent.error(image);
  expect(onError).not.toHaveBeenCalled();
  expect(finishOf(image)).toBe("standard");
  imageState(image, src, false);
  fireEvent(window, new Event("resize"));
  expect(finishOf(image)).toBeNull();
  imageState(image, src);
  fireEvent.load(image);
  await act(async () => decodes[2]());
  expect(finishOf(image)).toBe("standard");
});

describe("viewer foil preference", () => {
  const setFoil = (enabled: boolean) =>
    act(() => usePreferencesStore.getState().setShowFoilEffects(enabled));

  it("keeps filtering replaced image events and forwards the live failure while foil is off", async () => {
    const { src } = witness.source;
    const small = src.replace("/normal/", "/small/");
    const onError = vi.fn();
    vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
    render(<CardFoilImage src={src} {...getCardImageSrcSetProps(src)} ownerFace={witness}
      alt="Eternal Witness" onError={onError} />);
    const image = screen.getByRole("img", { name: "Eternal Witness" });
    await act(async () => {
      imageState(image, small);
      fireEvent.load(image);
    });
    expect(finishOf(image)).toBe("standard");

    try {
      setFoil(false);
      expect(finishOf(image)).toBeNull();
      imageState(image, src, false);
      fireEvent.error(image);
      imageState(image, src);
      fireEvent.error(image);
      expect(onError).not.toHaveBeenCalled();

      imageState(image, src, false);
      Object.defineProperty(image, "complete", { value: true });
      fireEvent.error(image);
      expect(onError).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ type: "error" }));
      expect(finishOf(image)).toBeNull();
    } finally {
      setFoil(true);
    }
  });

  it("releases foil work and recovers cached paint on the same image without a load", async () => {
    const { src } = witness.source;
    const small = src.replace("/normal/", "/small/");
    const decodes: Array<() => void> = [];
    const decode = vi.spyOn(HTMLImageElement.prototype, "decode").mockImplementation(
      () => new Promise<void>((resolve) => decodes.push(resolve)),
    );
    vi.stubGlobal("matchMedia", () => Object.assign(new EventTarget(), { matches: false }));
    const requestFrame = vi.fn(() => 1);
    const cancelFrame = vi.fn();
    vi.stubGlobal("requestAnimationFrame", requestFrame);
    vi.stubGlobal("cancelAnimationFrame", cancelFrame);
    const disconnectResize = vi.fn();
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      disconnect = disconnectResize;
    });
    const disconnectMutations = vi.spyOn(MutationObserver.prototype, "disconnect");
    const onLoad = vi.fn();
    const x = motionValue(0);
    const y = motionValue(0);
    const stopTilt = vi.fn();
    vi.spyOn(x, "on").mockReturnValue(stopTilt);
    vi.spyOn(y, "on").mockReturnValue(stopTilt);
    const { rerender } = render(
      <CardFoilClockProvider>
        <CardFoilImage src={src} {...getCardImageSrcSetProps(src)} ownerFace={witness}
          alt="Eternal Witness" onLoad={onLoad} foilTilt={{ x, y }} />
        <CardFoilImage src={src} {...getCardImageSrcSetProps(src)} ownerFace={witness} alt="Second Eternal Witness" />
      </CardFoilClockProvider>,
    );
    const image = screen.getByRole<HTMLImageElement>("img", { name: "Eternal Witness" });
    const pendingImage = screen.getByRole<HTMLImageElement>("img", { name: "Second Eternal Witness" });
    imageState(image, src);
    fireEvent.load(image);
    await act(async () => decodes[0]());
    expect(finishOf(image)).toBe("standard");
    expect(requestFrame).toHaveBeenCalledTimes(1);

    imageState(pendingImage, small);
    fireEvent.load(pendingImage);
    expect(decode).toHaveBeenCalledTimes(2);

    try {
      setFoil(false);
      expect(finishOf(image)).toBeNull();
      expect(cancelFrame).toHaveBeenCalledWith(1);
      expect(stopTilt).toHaveBeenCalledTimes(2);
      expect(disconnectResize).toHaveBeenCalledTimes(2);
      expect(disconnectMutations).toHaveBeenCalledTimes(2);

      await act(async () => decodes[1]());
      expect(finishOf(pendingImage)).toBeNull();
      onLoad.mockClear();
      fireEvent.load(image);
      expect(onLoad).toHaveBeenCalledTimes(1);
      expect(decode).toHaveBeenCalledTimes(2);
      expect(image.currentSrc).toBe(src);

      setFoil(true);
      expect(screen.getByRole("img", { name: "Eternal Witness" })).toBe(image);
      expect(decode).toHaveBeenCalledTimes(4);
      await act(async () => { decodes[2](); decodes[3](); });
      expect(finishOf(image)).toBe("standard");
      expect(finishOf(pendingImage)).toBe("standard");
      expect(image.currentSrc).toBe(src);
      expect(onLoad).toHaveBeenCalledTimes(1);

      rerender(
        <CardFoilClockProvider>
          <CardFoilImage src={src} {...getCardImageSrcSetProps(src)} ownerFace={witness}
            alt="Eternal Witness" foilHidden />
        </CardFoilClockProvider>,
      );
      expect(screen.getByRole("img", { name: "Eternal Witness" })).toBe(image);
      expect(finishOf(image)).toBeNull();
    } finally {
      setFoil(true);
    }
  });
});
