import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { StrictMode } from "react";
import { createPortal } from "react-dom";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { motionValue } from "framer-motion";
import type { CardPrinting } from "../../../../adapter/types.ts";
import type { OwnerImageFace } from "../../../../hooks/useCardImage.ts";
import { getCardImageSrcSetProps } from "../../../card/cardImageSrcSet.ts";
import { CardFoilClockProvider, CardFoilImage } from "../CardFoilOverlay.tsx";

const stylesheet = readFileSync(resolve(__dirname, "../cardFoil.css"), "utf8");

function face(
  oracleId: string, printingId: string, set_code: string, collector_number: string,
  finish: CardPrinting["finish"], path: string, revision: string,
): OwnerImageFace {
  const src = `https://cards.scryfall.io/normal/front/${path}/${printingId}.jpg?${revision}`;
  return {
    generation: printingId, oracleId, printingId, faceIndex: 0,
    source: { kind: "remote", src }, printing: { set_code, collector_number, finish },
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

it("keeps a shared base sheen beneath all three foil sweeps", () => {
  const bases = [...stylesheet.matchAll(
    /\.card-foil-overlay(?:\[data-card-foil="(etched|surge)"\])?\s*\{([^{}]*)\}/g,
  )];
  expect(bases.map(([, treatment]) => treatment ?? "standard")).toEqual(["standard", "etched", "surge"]);
  const sheen = bases[0][2].match(/--foil-sheen:\s*linear-gradient\(115deg,([^;]+)\);/);
  expect(sheen).not.toBeNull();
  const alphas = [...sheen![1].matchAll(/#[\da-f]{6}([\da-f]{2})\b/gi)]
    .map(([, alpha]) => Number.parseInt(alpha, 16));
  expect(alphas).toHaveLength(3);
  for (const [index, original] of [0x12, 0x0b, 0x14].entries()) {
    expect(alphas[index]).toBeGreaterThanOrEqual(original * 2.5);
    expect(alphas[index]).toBeLessThanOrEqual(original * 3);
  }
  for (const [, , declarations] of bases) {
    expect(declarations).toMatch(/background(?:-image)?:[^;]*var\(--foil-sheen\)/);
  }
});

it("places the whole sweep beyond the card at both wrap endpoints for each treatment", () => {
  const sweeps = [...stylesheet.matchAll(
    /\.card-foil-overlay(?:\[data-card-foil="(etched|surge)"\])?::before\s*\{([^{}]*)\}/g,
  )];
  expect(sweeps.map(([, treatment]) => treatment ?? "standard")).toEqual(["standard", "etched", "surge"]);
  expect(sweeps[0][2]).toContain("background-size: 400% 400%");
  expect(sweeps[0][2]).toContain("background-position: var(--foil-position) var(--foil-position)");
  for (const [, , declarations] of sweeps) {
    const gradient = declarations.match(/background(?:-image)?:\s*linear-gradient\((\d+)deg,([^;]+)\);/);
    expect(gradient).not.toBeNull();
    const [, angle, stops] = gradient!;
    // The gradient advances down and right, so simultaneous endpoint
    // positions only sample its first or last quarter at any aspect ratio.
    expect(Number(angle)).toBeGreaterThanOrEqual(90);
    expect(Number(angle)).toBeLessThanOrEqual(180);
    const [start, end] = [...stops.matchAll(/transparent (\d+)%/g)].map(([, percent]) => Number(percent));
    expect(start).toBeGreaterThan(25);
    expect(end).toBeLessThan(75);
  }
});

it("uses only the shared sheen for the surge base", () => {
  const surge = stylesheet.match(/\.card-foil-overlay\[data-card-foil="surge"\]\s*\{([^{}]*)\}/)?.[1];
  const backgrounds = surge?.match(/background(?:-image)?:[^;]+;/g);
  expect(backgrounds).toEqual(["background-image: var(--foil-sheen);"]);
});

it("uses broad surge stripes with soft ramps", () => {
  const mask = stylesheet.match(
    /\.card-foil-overlay\[data-card-foil="surge"\]::before\s*\{[^{}]*mask-image:\s*repeating-linear-gradient\(122deg,([^;]+)\);/,
  )?.[1];
  expect(mask).toBeDefined();
  const stops = [...mask!.matchAll(/(\d+)px/g)].map(([, pixels]) => Number(pixels));
  expect(stops).toHaveLength(7);
  const [start, peak, peakEnd, fade, fadeEnd, end, period] = stops;
  expect(period).toBeGreaterThanOrEqual(60);
  for (const ramp of [peak - start, fade - peakEnd, end - fadeEnd]) {
    expect(ramp / period).toBeGreaterThanOrEqual(0.125);
    expect(ramp / period).toBeLessThanOrEqual(0.25);
  }
});

it("keeps the base visible while hiding the moving sweep and highlight for reduced motion", () => {
  const reduced = stylesheet.split("@media (prefers-reduced-motion: reduce)")[1];
  expect(reduced).toMatch(/\.card-foil-overlay\[data-foil-motion\]\s*\{[^}]*opacity: \.7;/);
  expect(reduced).toMatch(/\.card-foil-overlay::before,\s*\.card-foil-overlay > span\s*\{\s*display: none;/);
  expect(reduced).not.toMatch(/background|--foil-sheen/);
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
  const root = document.documentElement;
  const time = () => root.style.getPropertyValue("--card-foil-time");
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
  expect(time()).toBe("7800");
  expect(layers.map((layer) => layer.style.getPropertyValue("--foil-offset"))).toEqual(offsets);
  const alternate = witness.source.src.replace("/normal/", "/small/");
  imageState(images[0], alternate, false);
  frameAt(7916);
  expect(images.map(finishOf)).toEqual([null, "etched", "surge"]);
  imageState(images[0], alternate);
  fireEvent.load(images[0]);
  await act(async () => {});
  layers[0] = images[0].nextElementSibling as HTMLElement;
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
  expect(time()).toBe("");
  act(() => x.set(4));
  fireEvent.pointerMove(images[0], { clientX: 20, clientY: 30 });
  expect(layers[0].style.getPropertyValue("--foil-x")).toBe("");

  act(() => {
    reduced = false;
    media.dispatchEvent(new Event("change"));
  });
  frameAt(8000);
  frameAt(8016);
  expect(time()).toBe("16");
  first.unmount();
  expect(pending.size).toBe(0);
  expect(time()).toBe("");

  const second = render(tree());
  const image = screen.getByRole<HTMLImageElement>("img", { name: "Eternal Witness" });
  imageState(image, image.src);
  fireEvent.load(image);
  await act(async () => {});
  expect(finishOf(image)).toBe("standard");
  expect((image.nextElementSibling as HTMLElement).style.getPropertyValue("--foil-offset")).toBe(offsets[0]);
  frameAt(9000);
  expect(time()).toBe("0");
  second.unmount();
  expect(pending.size).toBe(0);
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
