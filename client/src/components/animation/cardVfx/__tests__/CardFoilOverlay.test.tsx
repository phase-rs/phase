import { StrictMode } from "react";
import { createPortal } from "react-dom";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { motionValue } from "framer-motion";
import type { CardPrinting } from "../../../../adapter/types.ts";
import type { OwnerImageFace } from "../../../../hooks/useCardImage.ts";
import { getCardImageSrcSetProps } from "../../../card/cardImageSrcSet.ts";
import { CardFoilClockProvider, CardFoilImage } from "../CardFoilOverlay.tsx";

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
