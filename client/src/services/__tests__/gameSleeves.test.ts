import { Blob as NodeBlob } from "node:buffer";
import "fake-indexeddb/auto";
import { openDB } from "idb";
import { installFifoWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CUSTOM_SLEEVES_CHANGED_EVENT, resolveCustomSleeve } from "../customSleeves";
import { activateGameSleeve, createHostedSleeveDisplay, gameSleeveImageForSeat, useGameSleeveImage } from "../gameSleeves";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { PATTERNS, resolveBack, sleeveAsset, sleeveSvg, type BackPresentation } from "../sleeves";

vi.mock("../customSleeves", async (importOriginal) => ({
  ...await importOriginal<typeof import("../customSleeves")>(),
  resolveCustomSleeve: vi.fn(),
}));

const key = "phase-local-game-sleeves";
const ownHash = "a".repeat(64);
const aiHash = "b".repeat(64);
const profileHash = "c".repeat(64);
const sleeve = { type: "Pattern", pattern: "Slash", color: "#763137" } as const;

beforeEach(() => {
  localStorage.clear();
  useGameSleeveImage.setState({ gameId: null, urls: {}, shared: {}, legacyViewerUrl: undefined });
  vi.stubGlobal("URL", Object.assign(class extends URL {}, {
    createObjectURL: vi.fn().mockReturnValueOnce("blob:own").mockReturnValueOnce("blob:ai"),
    revokeObjectURL: vi.fn(),
  }));
  vi.mocked(resolveCustomSleeve).mockReset().mockImplementation(async ([hash]) => ({ hash, image: new Blob() }));
});
afterEach(() => vi.unstubAllGlobals());

it("binds each seat independently and reopens the captured hashes after a reload", async () => {
  const bindings = { 0: [ownHash, profileHash], 2: [aiHash] };
  activateGameSleeve("first", bindings);
  expect(JSON.parse(localStorage.getItem(key)!)).toEqual([["first", bindings]]);
  await vi.waitFor(() => expect(useGameSleeveImage.getState().urls).toEqual({ 0: "blob:own", 2: "blob:ai" }));

  activateGameSleeve("next");
  expect(useGameSleeveImage.getState().urls).toEqual({});
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:own");
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:ai");
  vi.mocked(resolveCustomSleeve).mockClear();
  vi.mocked(URL.createObjectURL).mockReturnValueOnce("blob:reopened-own").mockReturnValueOnce("blob:reopened-ai");

  activateGameSleeve("first");
  expect(resolveCustomSleeve).toHaveBeenNthCalledWith(1, [ownHash, profileHash]);
  expect(resolveCustomSleeve).toHaveBeenNthCalledWith(2, [aiHash]);
  await vi.waitFor(() => expect(useGameSleeveImage.getState().urls).toEqual({
    0: "blob:reopened-own", 2: "blob:reopened-ai",
  }));
});

it("refreshes the captured hashes in order when a custom image is removed", async () => {
  activateGameSleeve("playing", { 0: [ownHash, profileHash] });
  await vi.waitFor(() => expect(useGameSleeveImage.getState().urls[0]).toBe("blob:own"));

  window.dispatchEvent(new Event(CUSTOM_SLEEVES_CHANGED_EVENT));
  await Promise.resolve();
  expect(URL.revokeObjectURL).not.toHaveBeenCalled();

  vi.mocked(resolveCustomSleeve).mockResolvedValueOnce({ hash: profileHash, image: new Blob() });
  window.dispatchEvent(new Event(CUSTOM_SLEEVES_CHANGED_EVENT));
  expect(resolveCustomSleeve).toHaveBeenLastCalledWith([ownHash, profileHash]);
  await vi.waitFor(() => expect(useGameSleeveImage.getState().urls[0]).toBe("blob:ai"));
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:own");
});

it("falls back and revokes the old URL on focus after another tab deletes an image", async () => {
  vi.stubGlobal("isSecureContext", true);
  installFifoWebLocks();
  const actual = await vi.importActual<typeof import("../customSleeves")>("../customSleeves");
  vi.mocked(resolveCustomSleeve).mockImplementation(actual.resolveCustomSleeve);
  // Let production open the database and create its stores.
  await actual.resolveCustomSleeve([ownHash]);
  const db = await openDB("phase-custom-sleeves");
  try {
    await db.put("images", new NodeBlob([], { type: "image/png" }), ownHash);
    activateGameSleeve("cross-tab", { 0: [ownHash] });
    await vi.waitFor(() => expect(useGameSleeveImage.getState().urls[0]).toBe("blob:own"));

    await db.delete("images", ownHash);
    expect(useGameSleeveImage.getState().urls[0]).toBe("blob:own");
    window.dispatchEvent(new Event("focus"));

    await vi.waitFor(() => expect(useGameSleeveImage.getState().urls[0]).toBeUndefined());
    expect(resolveBack({ seat: 0, sleeve }, 0, true, useGameSleeveImage.getState().urls[0]))
      .toBe(sleeveAsset("Slash", "#763137"));
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:own");
  } finally {
    db.close();
    uninstallWebLocks();
  }
});

it("opens legacy arrays as viewer-only and preserves them beside new seat maps", async () => {
  localStorage.setItem(key, JSON.stringify([["legacy", [ownHash]]]));
  activateGameSleeve("legacy");
  await vi.waitFor(() => expect(useGameSleeveImage.getState().legacyViewerUrl).toBe("blob:own"));
  const images = useGameSleeveImage.getState();
  expect(gameSleeveImageForSeat(images, "legacy", 2, 2)).toEqual({ url: "blob:own", source: "local" });
  expect(gameSleeveImageForSeat(images, "legacy", 0, 2)).toBeUndefined();
  expect(gameSleeveImageForSeat(images, "legacy", 2, null)).toBeUndefined();

  activateGameSleeve("new", { 2: [aiHash] });
  expect(JSON.parse(localStorage.getItem(key)!)).toEqual([
    ["new", { 2: [aiHash] }], ["legacy", [ownHash]],
  ]);
});

it("keeps host-received images ephemeral and gives the viewer's local binding priority", async () => {
  const preferences = usePreferencesStore.getState();
  const hosted = createHostedSleeveDisplay("hosted");
  const wire = {
    mime: "image/jpeg",
    data: btoa(String.fromCharCode(255, 216, 255, 192, 0, 11, 8, 0, 10, 0, 10, 1, 1, 17, 0)),
  } as const;
  const decode = vi.fn(async () => ({ width: 10, height: 10, close: vi.fn() }));
  vi.stubGlobal("createImageBitmap", decode);
  try {
    preferences.setReceiveSharedSleeves(false);
    activateGameSleeve("hosted", { 0: [ownHash] });
    await vi.waitFor(() => expect(useGameSleeveImage.getState().urls).toEqual({ 0: "blob:own" }));
    hosted.onSharedSleeveImage(1, wire);
    expect(decode).not.toHaveBeenCalled();
    preferences.setReceiveSharedSleeves(true);
    await vi.waitFor(() => expect(useGameSleeveImage.getState().shared).toEqual({ 1: "blob:ai" }));
    const images = useGameSleeveImage.getState();
    expect(gameSleeveImageForSeat(images, "hosted", 1, 0)).toEqual({ url: "blob:ai", source: "shared" });
    expect(gameSleeveImageForSeat(images, "hosted", 1, 1)).toBeUndefined();
    expect(gameSleeveImageForSeat(images, "hosted", 1, null)).toBeUndefined();
    expect(gameSleeveImageForSeat({ ...images, shared: { 0: "blob:remote" } }, "hosted", 0, 0))
      .toEqual({ url: "blob:own", source: "local" });
    expect(JSON.parse(localStorage.getItem(key)!)).toEqual([["hosted", { 0: [ownHash] }]]);
    expect(Object.values(localStorage).join(" ")).not.toContain("blob:ai");

    activateGameSleeve("next");
    expect(useGameSleeveImage.getState().shared).toEqual({});
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:ai");
  } finally {
    hosted.clearSharedSleeveDisplay();
    preferences.setReceiveSharedSleeves(preferences.receiveSharedSleeves);
  }
});

it("ignores late image loads from the previous game", async () => {
  let complete!: (resolved: { hash: string; image: Blob }) => void;
  vi.mocked(resolveCustomSleeve).mockReturnValueOnce(new Promise((resolve) => { complete = resolve; }));
  activateGameSleeve("old", { 1: [aiHash] });
  activateGameSleeve("current");
  complete({ hash: aiHash, image: new Blob() });
  await Promise.resolve();
  expect(URL.createObjectURL).not.toHaveBeenCalled();
  expect(useGameSleeveImage.getState().urls).toEqual({});
});

it("caps the recent bindings at 24 games", () => {
  for (let i = 0; i < 25; i++) activateGameSleeve(String(i), { 1: [aiHash] });
  const entries = JSON.parse(localStorage.getItem(key)!);
  expect(entries).toHaveLength(24);
  expect(entries[0][0]).toBe("24");
  expect(entries.at(-1)[0]).toBe("1");
});

it("resolves own, opponent and spectator backs with the corresponding local visibility", () => {
  const back: BackPresentation = { seat: 2, sleeve };
  expect(resolveBack(back, 2, false, "blob:own")).toBe("blob:own");
  expect(resolveBack(back, 0, true, "blob:ai")).toBe("blob:ai");
  expect(resolveBack(back, 0, false, "blob:ai")).toBeUndefined();
  expect(resolveBack(back, null, true, "blob:ai")).toBe(sleeveAsset("Slash", "#763137"));
  expect(resolveBack(back, null, false, "blob:ai")).toBeUndefined();
});


it.each(PATTERNS)("loads the %s pattern as an image with either field color", async (pattern) => {
  for (const color of ["#000000", "#ffffff"]) {
    const url = sleeveSvg(pattern, color);
    if (!url) throw new Error("missing sleeve image");
    const prefix = "data:image/svg+xml;utf8,";
    expect(url.startsWith(prefix)).toBe(true);
    expect(sleeveSvg(pattern, color)).toBe(url);
    const image = new Image();
    image.src = url;
    await image.decode();
    expect(image.complete).toBe(true);

    const svg = new DOMParser().parseFromString(decodeURIComponent(url.slice(prefix.length)), "image/svg+xml");
    expect(svg.documentElement.getAttribute("viewBox")).toBe("0 0 488 680");
    expect(svg.querySelectorAll("rect")[1].getAttribute("fill")).toBe(color);
  }
});

it("preserves the weave fragment and rejects invalid colors before building a URL", () => {
  expect(sleeveSvg("Lattice", "#ABCDEF")).toBe(sleeveSvg("Lattice", "#abcdef"));
  expect(sleeveSvg("Lattice", "#abcdef")).toContain("url(%23weave)");
  expect(sleeveSvg("Lattice", "red")).toBeUndefined();
});
