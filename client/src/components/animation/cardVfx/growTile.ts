// The picture of a flying card while it grows into its battlefield tile: DOM
// laid just under the card overlay, made of the card's own picture and copies of
// the landed (still veiled) tile, so the tile's look has one implementation.
// `growMotion.ts` says where each layer is; this draws it.

import type { ObjectId } from "../../../adapter/types.ts";
import { growVerdict, sameCardPicture, warmGrowPrintings } from "../../../animation/growEligibility.ts";
import type { GrowReadiness } from "../../../animation/growDeparture.ts";
import {
  type Box,
  type GrowFrame,
  growFrame,
  partOf,
  type Placed,
  PT,
  TEXT,
  TEXT_BLANK,
  type TileGeometry,
  TITLE,
} from "../../../animation/growMotion.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { scheduleFlightFrame } from "../flightFrame.ts";
import { setFlightStyle } from "../flightStyle.ts";
import { CARD_SURFACE_IDENTITY_ATTRIBUTES, permanentSurface } from "./cardAnchors.ts";

export interface GrowPaint {
  /** Card centre in viewport px. */
  x: number;
  y: number;
  angleDeg: number;
  scaleX: number;
  scaleY: number;
  /** Turn about the vertical axis; past a quarter turn the back shows. */
  flip: number;
  t: number;
  progress: number;
  from: { w: number; h: number };
  toWidth: number;
}

/** `drawn` claims the frame for the picture, `card` leaves it to the card
 *  overlay, `stale` means the tile changed and the flight ends. */
export type GrowPaintResult = "drawn" | "card" | "stale";

export interface GrowTile {
  /** `wait` while the printing list or a picture is loading, `today` when this
   *  card flies as it did before. */
  poll(phase?: "prepare" | "group", now?: number): GrowReadiness;
  /** Draws one frame. */
  paint(pose: GrowPaint): GrowPaintResult;
  /** Reads the live tile for one frame and returns the write phase. */
  preparePaint(pose: GrowPaint): () => GrowPaintResult;
  /** Removes the picture as the real tile becomes visible. */
  finish(): void;
  /** Removes the picture now, unless `finish` is waiting for the tile. */
  dispose(): void;
}

/** Just under the card overlay, so the landing dust still draws over it. */
const Z_INDEX = 44;
/** Polls without a landed tile after which there is none to grow into (the
 *  permanent sits in a collapsed pile or zone). */
const MISSING_TILE_POLLS = 3;
/** The flight time from which the copy takes on a dimmed area's opacity: late,
 *  so it is solid while it can still cross its neighbours. */
const DIM_FROM = 0.88;
/** Frames after landing by which the picture goes, shown tile or not. */
const HANDOVER_MAX_FRAMES = 30;
/** Markers other code finds live permanents by; a copy must carry none. */
const STRIP: readonly string[] = [...CARD_SURFACE_IDENTITY_ATTRIBUTES, "data-testid"];
/** Serialized tile content without the foil clock's animated inline style. */
const signature = (html: string) => html.replace(/--card-foil-time\s*:\s*[^;"]*;?/g, "");

/** Blank slivers beside the printed power/toughness box, stretched behind it.
 *  Past x .915 is the card's own edge rather than the text box. */
const PT_PATCHES: readonly (readonly [Box, Box])[] = [
  [{ ...PT, w: 0.915 - PT.x }, { x: 0.755, y: PT.y, w: 0.012, h: PT.h }],
  [{ x: 0.915, y: PT.y, w: PT.x + PT.w - 0.915, h: PT.h }, { x: 0.962, y: PT.y, w: 0.01, h: PT.h }],
];
const TITLE_BLANK: Box = { x: 0.066, y: TITLE.y, w: 0.016, h: TITLE.h };

function place(el: HTMLElement, { x, y, w, h }: Box): void {
  setFlightStyle(el, "left", `${x}px`);
  setFlightStyle(el, "top", `${y}px`);
  setFlightStyle(el, "width", `${w}px`);
  setFlightStyle(el, "height", `${h}px`);
}

function layer(): HTMLDivElement {
  const div = document.createElement("div");
  Object.assign(div.style, { position: "absolute", left: "0", top: "0", opacity: "0" });
  return div;
}

function faceCopy(face: HTMLImageElement): HTMLImageElement {
  const img = document.createElement("img");
  if (face.crossOrigin !== null) img.crossOrigin = face.crossOrigin;
  img.src = face.currentSrc || face.src;
  Object.assign(img.style, { position: "absolute", left: "0", top: "0", maxWidth: "none", display: "block" });
  return img;
}

/** A blank sliver averaged down to a few rows: it keeps the frame's bands and
 *  loses the grain that would stretch into stripes. */
function blankPatch(face: HTMLImageElement, from: Box, rows: number): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = 1;
  canvas.height = rows;
  const ctx = canvas.getContext("2d");
  if (ctx) {
    const { naturalWidth: w, naturalHeight: h } = face;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(face, from.x * w, from.y * h, from.w * w, from.h * h, 0, 0, 1, rows);
  }
  Object.assign(canvas.style, { position: "absolute", left: "0", top: "0", width: "100%", height: "100%", maxWidth: "none" });
  return canvas;
}

function patchLayer(face: HTMLImageElement, blank: Box, rows: number): HTMLDivElement {
  const box = layer();
  box.style.opacity = "1";
  box.appendChild(blankPatch(face, blank, rows));
  return box;
}

/** `clip-path` leaving out `parts`, each a fraction of the element. */
function holes(parts: Box[]): string {
  const loop = ({ x, y, w, h }: Box) => {
    const [l, t, r, b] = [x, y, x + w, y + h].map((v) => `${v * 100}%`);
    return `${l} ${t}, ${r} ${t}, ${r} ${b}, ${l} ${b}, ${l} ${t}, 0 0`;
  };
  return `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${parts.map(loop).join(", ")})`;
}

const inset = (sides: number[]) => sides.map((v) => `${v}px`).join(" ");
const artOf = (root: HTMLElement) => root.querySelector<HTMLImageElement>("img.object-cover");
const loaded = (img: HTMLImageElement) => img.complete && img.naturalWidth > 0;

interface Picture {
  preparePaint(pose: GrowPaint): () => GrowPaintResult;
  stale(): boolean;
  remove(): void;
}

const pendingBuilds = new Set<(now: number) => void>();
let cancelBuildFrame: (() => void) | undefined;
let lastBuildFrame: number | undefined;

/** Construction clones tiles and samples canvases. Admit one picture per
 * frame, even when several waiting flights become eligible together. */
function queueBuild(build: (now: number) => void): () => void {
  pendingBuilds.add(build);
  cancelBuildFrame ??= scheduleFlightFrame(buildNext);
  return () => {
    pendingBuilds.delete(build);
    if (pendingBuilds.size === 0) {
      cancelBuildFrame?.();
      cancelBuildFrame = undefined;
    }
  };
}

/** A build writes the DOM, so it runs in the frame's write pass. */
function buildNext(now: number): (() => void) | undefined {
  cancelBuildFrame = undefined;
  if (pendingBuilds.size === 0) return undefined;
  if (lastBuildFrame === now) {
    cancelBuildFrame = scheduleFlightFrame(buildNext);
    return undefined;
  }
  return () => {
    const build = pendingBuilds.values().next().value;
    if (!build) return;
    pendingBuilds.delete(build);
    if (pendingBuilds.size > 0) cancelBuildFrame ??= scheduleFlightFrame(buildNext);
    build(now);
  };
}

const pendingSetup = new Map<HTMLElement, () => void>();
let setupQueued = false;

/** Share one insertion and one layout pass among the pictures prepared this turn. */
function queueSetup(root: HTMLElement, measure: () => void) {
  pendingSetup.set(root, measure);
  if (setupQueued) return;
  setupQueued = true;
  queueMicrotask(() => {
    setupQueued = false;
    const batch = [...pendingSetup];
    pendingSetup.clear();
    if (batch.length === 0) return;
    const fragment = document.createDocumentFragment();
    for (const [node] of batch) fragment.appendChild(node);
    document.body.appendChild(fragment);
    for (const [, read] of batch) read();
  });
}

/** Builds the layers over the landed tile `el`, hidden until the first draw. */
function buildPicture(
  id: ObjectId, face: HTMLImageElement, el: HTMLElement, art: HTMLImageElement, zIndex: number,
): Picture & { decoded: Promise<unknown> } {
  const style = getComputedStyle(el);
  const W = parseFloat(style.width) || el.offsetWidth;
  const H = parseFloat(style.height) || el.offsetHeight;
  // The requested addresses, not `currentSrc`: while a replacement picture
  // loads, `currentSrc` still names the picture it replaces.
  const url = face.src;
  const artSrc = art.src;
  const root = document.createElement("div");
  root.dataset.growTile = String(id);
  for (let i = 0; i < style.length; i++) {
    const name = style[i];
    if (name.startsWith("--")) root.style.setProperty(name, style.getPropertyValue(name));
  }
  Object.assign(root.style, {
    position: "fixed", left: "0", top: "0", width: "0", height: "0", pointerEvents: "none", opacity: "0",
    contain: "layout style", zIndex: String(zIndex), transformOrigin: "0 0", font: style.font, color: style.color,
    lineHeight: style.lineHeight,
  });
  root.setAttribute("aria-hidden", "true");
  root.setAttribute("inert", "");

  const copyTile = () => {
    const copy = el.cloneNode(true) as HTMLElement;
    for (const node of [copy, ...Array.from(copy.querySelectorAll<HTMLElement>("*"))]) {
      for (const name of STRIP) node.removeAttribute(name);
      node.classList.remove("invisible");
    }
    Object.assign(copy.style, {
      visibility: "visible", opacity: "1", margin: "0", position: "relative",
      width: `${W}px`, height: `${H}px`, transform: "none", translate: "none", rotate: "none", scale: "none",
    });
    // The art-less fallback under the picture prints the card's name.
    artOf(copy)?.parentElement?.querySelector(":scope > [aria-hidden]")?.remove();
    const holder = layer();
    Object.assign(holder.style, { width: `${W}px`, height: `${H}px`, transformOrigin: "0 0" });
    holder.appendChild(copy);
    return { holder, copy };
  };
  const parts = (copy: HTMLElement) => ({
    name: copy.querySelector<HTMLElement>('[data-card-label="name"]'),
    pt: copy.querySelector<HTMLElement>("[data-permanent-pt]"),
    icon: copy.querySelector<HTMLElement>(".permanent-keyword-trigger"),
    art: artOf(copy),
  });
  const hide = (...nodes: (HTMLElement | null | undefined)[]) => {
    for (const node of nodes) if (node) node.style.visibility = "hidden";
  };
  /** A copy showing nothing but one part, without the tile's own shadow. */
  const only = (part: "name" | "pt" | "icon") => {
    const { holder, copy } = copyTile();
    const node = parts(copy)[part];
    copy.style.visibility = "hidden";
    const shadowed = copy.querySelector<HTMLElement>('[class*="drop-shadow-[0_4px_6px"]');
    if (shadowed) shadowed.style.filter = "none";
    if (node) node.style.visibility = "visible";
    return holder;
  };

  // The frame around the art, without name, badge, icon or art.
  const frame = copyTile();
  const framed = parts(frame.copy);
  hide(framed.name, framed.pt, framed.icon, framed.art);
  // What the tile paints over its art: shading, counters, overlays.
  const over = copyTile();
  const overParts = parts(over.copy);
  const header = overParts.name?.parentElement;
  hide(overParts.name, overParts.pt, overParts.icon, overParts.art, header, header?.previousElementSibling as HTMLElement | null);
  for (let node = overParts.art?.parentElement; node && node !== over.holder; node = node.parentElement) {
    Object.assign(node.style, { background: "none", borderColor: "transparent", boxShadow: "none", filter: "none" });
  }
  const tileName = only("name");
  const icon = only("icon");
  const pt = only("pt");
  const full = copyTile();

  const hasPt = parts(full.copy).pt !== null;
  const card = layer();
  const cardImage = faceCopy(face);
  Object.assign(cardImage.style, { width: "100%", height: "100%", borderRadius: "4.6% / 3.3%" });
  // Blank patches behind what is cut out of the picture, so it has no holes.
  const under = [[TITLE, patchLayer(face, TITLE_BLANK, 10)] as const,
    ...(hasPt ? PT_PATCHES.map(([at, blank]) => [at, patchLayer(face, blank, 40)] as const) : [])];
  // Laid over the printed text to take it away while the card stays solid.
  const textPlate = patchLayer(face, TEXT_BLANK, 40);
  card.append(...under.map(([, box]) => box), cardImage, textPlate);

  const title = layer();
  title.style.overflow = "hidden";
  const titleImage = faceCopy(face);
  const costPlate = patchLayer(face, { x: 0.075, y: TITLE.y + TITLE.h * 0.1, w: 0.008, h: TITLE.h * 0.8 }, 8);
  title.append(titleImage, costPlate);

  const artBox = layer();
  Object.assign(artBox.style, { overflow: "hidden", opacity: "1" });
  const artImage = document.createElement("img");
  if (art.crossOrigin !== null) artImage.crossOrigin = art.crossOrigin;
  artImage.src = art.currentSrc || art.src;
  Object.assign(artImage.style, { width: "100%", height: "100%", maxWidth: "none", objectFit: "cover", display: "block" });
  artBox.appendChild(artImage);

  const layers = [card, frame.holder, artBox, over.holder, title, tileName, icon, pt];
  root.append(...layers, full.holder);
  const artRadius = parseFloat(getComputedStyle(art.parentElement!).borderTopLeftRadius) || 0;
  let geometry: TileGeometry | undefined;
  queueSetup(root, () => {
    // Measured on the untransformed copy, in the tile's own layout px.
    const origin = full.copy.getBoundingClientRect();
    const within = (node: HTMLElement | null): Box | null => {
      if (!node) return null;
      const r = node.getBoundingClientRect();
      return { x: r.left - origin.left, y: r.top - origin.top, w: r.width, h: r.height };
    };
    const measured = parts(full.copy);
    const name = within(measured.name);
    geometry = {
      width: W,
      height: H,
      art: within(measured.art)!,
      artRadius,
      name: name && { ...name, fontPx: parseFloat(getComputedStyle(measured.name!).fontSize) || 0 },
      pt: within(measured.pt),
      icon: within(measured.icon),
    };
  });
  const cost = useGameStore.getState().gameState?.objects[id]?.mana_cost;
  // A printed {0} is one symbol, not none: an empty Cost still has a cost box.
  const pips = cost?.type === "Cost"
    ? Math.max(1, (cost.generic > 0 ? 1 : 0) + cost.shards.length)
    : 0;

  // A non-active player's area is drawn dimmed, and a tapped permanent is
  // translucent; the copy takes both on as it arrives, or the real tile would
  // step paler at the handover. Re-read from DIM_FROM on, since the tile may
  // still be fading to its resting opacity while the copy is built.
  const areaOpacity = () => {
    let dim = 1;
    for (let node: HTMLElement | null = el; node; node = node.parentElement) {
      const opacity = parseFloat(getComputedStyle(node).opacity);
      dim *= Number.isNaN(opacity) ? 1 : opacity;
    }
    return dim;
  };
  // Tile mutations run the stale checks unless only the foil clock advanced,
  // and rebuild the full copy once the flight lands, except for the tile's own
  // inline style (its tap fade and turn, which the copy overrides).
  let dirty = false;
  let changed = false;
  let copyAttempt = 0;
  const markDirty = (records: MutationRecord[]) => {
    for (const record of records) {
      if (record.type === "attributes" && record.attributeName === "style") {
        const style = record.target instanceof Element ? record.target.getAttribute("style") ?? "" : "";
        if (signature(record.oldValue ?? "") === signature(style)) continue;
        dirty = true;
        if (record.target === el) continue;
        changed = true;
        return;
      }
      dirty = true;
      changed = true;
      return;
    }
  };
  const observer = new MutationObserver((records) => markDirty(records));
  observer.observe(el, {
    subtree: true, childList: true, characterData: true, attributes: true, attributeOldValue: true,
  });
  const staleNow = () => {
    if (!el.isConnected || permanentSurface(id) !== el) return true;
    if (!dirty) return false;
    dirty = false;
    const object = useGameStore.getState().gameState?.objects[id];
    if (!object || object.face_down || growVerdict(id, url) !== "grow") return true;
    const currentArt = artOf(el);
    if (!currentArt || !sameCardPicture(currentArt.src, artSrc)) return true;
    const nowStyle = getComputedStyle(el);
    const w = parseFloat(nowStyle.width) || el.offsetWidth;
    const h = parseFloat(nowStyle.height) || el.offsetHeight;
    if (w > 0 && h > 0 && Math.abs(w / h / (W / H) - 1) > 0.01) return true;
    return false;
  };
  const stale = () => {
    markDirty(observer.takeRecords());
    return staleNow();
  };

  const tilePart = (holder: HTMLElement, placed: (Placed & { opacity: number }) | null) => {
    setFlightStyle(holder, "opacity", String(placed?.opacity ?? 0));
    if (placed) setFlightStyle(holder, "transform", `translate(${placed.x}px, ${placed.y}px) scale(${placed.scale})`);
  };
  const cardHoles = holes([TITLE, PT]);
  const titleHole = holes([TITLE]);
  const apply = (at: GrowFrame) => {
    place(artBox, at.art);
    setFlightStyle(artBox, "borderRadius", `${at.art.radius}px`);
    place(card, at.card);
    for (const [part, box] of under) place(box, partOf({ x: 0, y: 0, w: at.card.w, h: at.card.h }, part));
    place(textPlate, partOf({ x: 0, y: 0, w: at.card.w, h: at.card.h }, TEXT));
    setFlightStyle(textPlate, "opacity", String(at.textFade));
    setFlightStyle(card, "opacity", String(at.card.opacity));
    setFlightStyle(card, "clipPath", `inset(${inset(at.card.inset)} round ${at.card.radius}px)`);
    setFlightStyle(cardImage, "clipPath", at.card.ptCut ? cardHoles : titleHole);

    const around = `translate(${at.around.x}px, ${at.around.y}px) scale(${at.around.sx}, ${at.around.sy})`;
    for (const holder of [frame.holder, over.holder, tileName]) setFlightStyle(holder, "transform", around);
    setFlightStyle(frame.holder, "opacity", String(at.frameOpacity));
    setFlightStyle(over.holder, "opacity", String(at.overArtOpacity));
    setFlightStyle(tileName, "opacity", String(at.tileNameOpacity));

    setFlightStyle(title, "opacity", String(at.title?.opacity ?? 0));
    if (at.title) {
      const wholeW = at.title.at.w / TITLE.w;
      const wholeH = at.title.at.h / TITLE.h;
      place(title, at.title.at);
      place(titleImage, { x: -TITLE.x * wholeW, y: -TITLE.y * wholeH, w: wholeW, h: wholeH });
      setFlightStyle(title, "clipPath", `inset(${inset(at.title.inset)})`);
      place(costPlate, at.title.costPlate);
      setFlightStyle(costPlate, "opacity", String(at.title.costPlate.opacity));
    }
    tilePart(pt, at.pt);
    tilePart(icon, at.icon);
  };

  /** Replaces the full copy only once its pictures can paint; until then, or
   *  after a decode failure, the copy already shown stays. */
  const replaceCopy = (copy: HTMLElement) => {
    const attempt = ++copyAttempt;
    const images = Array.from(copy.querySelectorAll("img"));
    void Promise.all(images.map((img) => img.decode()))
      // A picture that cannot decode keeps the copy already shown.
      .catch(() => null)
      .then((decoded) => {
        if (decoded && attempt === copyAttempt) full.holder.replaceChildren(copy);
      });
  };

  const remove = () => {
    pendingSetup.delete(root);
    copyAttempt += 1;
    observer.disconnect();
    root.remove();
  };
  return {
    decoded: Promise.all(Array.from(root.querySelectorAll("img"), async (img) => img.decode())),
    preparePaint(pose) {
      const measured = geometry;
      if (!measured) return () => "card";
      if (stale()) return () => "stale";
      const turned = Math.cos(pose.flip);
      const { x, y, angleDeg, scaleX, scaleY, t } = pose;
      const done = t >= 1;
      const arriving = Math.min(1, Math.max(0, (t - DIM_FROM) / (1 - DIM_FROM)));
      const opacity = turned > 0 && arriving > 0 ? 1 + (areaOpacity() - 1) * arriving : 1;
      return () => {
        setFlightStyle(root, "display", turned <= 0 ? "none" : "block");
        if (turned <= 0) return "card";
        const still = Math.abs(angleDeg) < 0.01 && Math.abs(scaleX - 1) < 0.0005 && Math.abs(scaleY - 1) < 0.0005;
        setFlightStyle(root, "transform", still && turned === 1
          ? `translate(${x}px, ${y}px)`
          : `translate(${x}px, ${y}px) rotate(${angleDeg}deg) scale(${scaleX * turned}, ${scaleY})`);
        setFlightStyle(root, "opacity", String(opacity));

        const k = pose.toWidth / W;
        // Hand over the updated tile once its pictures have decoded.
        if (done && changed) {
          changed = false;
          replaceCopy(copyTile().copy);
        }
        setFlightStyle(full.holder, "opacity", done ? "1" : "0");
        if (done) setFlightStyle(full.holder, "transform", `translate(${(-W * k) / 2}px, ${(-H * k) / 2}px) scale(${k})`);
        for (const node of layers) setFlightStyle(node, "display", done ? "none" : "block");
        if (!done) apply(growFrame(measured, pose, pips));
        return "drawn";
      };
    },
    stale,
    remove,
  };
}

/** The growing picture for `id`'s flight, or null when the card flies as it
 *  did before. `face` is the picture the flight shows. */
export function createGrowTile(
  id: ObjectId, face: HTMLImageElement, zIndex = Z_INDEX,
): GrowTile | null {
  const url = face.src;
  if (growVerdict(id, url) === "today") return null;

  let picture: Picture | null = null;
  let prepared = false;
  let tile: HTMLElement | null = null;
  let decoded = false;
  let refused = false;
  let warming = false;
  let warmSettled = false;
  let missing = 0;
  let observer: MutationObserver | null = null;
  let cancelHandover: (() => void) | undefined;
  let cancelBuild: (() => void) | undefined;
  let finishing = false;

  const remove = () => {
    cancelBuild?.();
    cancelBuild = undefined;
    cancelHandover?.();
    cancelHandover = undefined;
    observer?.disconnect();
    observer = null;
    picture?.remove();
    picture = null;
    decoded = false;
  };

  const refuse = () => {
    refused = true;
    return "today" as const;
  };

  const preparePaint = (pose: GrowPaint): (() => GrowPaintResult) => {
    const current = picture;
    if (!current) return () => "card";
    prepared = false;
    const paint = current.preparePaint(pose);
    return () => {
      if (picture !== current) return "card";
      const result = paint();
      if (result === "stale") {
        remove();
        refuse();
      }
      return result;
    };
  };

  const poll = (phase?: "prepare" | "group" | "build", now?: number): GrowReadiness => {
    if (refused) return "today";
    if (picture && prepared && phase !== "prepare" && picture.stale()) remove();
    if (picture) return decoded ? "grow" : "wait";
    if (face.src !== url) return refuse();
    const verdict = growVerdict(id, url);
    if (verdict === "today") return refuse();
    if (verdict === "unknown") {
      // The list could not be read: nothing more will arrive.
      if (warmSettled) return refuse();
      // A card first seen as it is played: an opponent's land from hand.
      if (!warming) void warmGrowPrintings(id).then(() => { warmSettled = true; });
      warming = true;
      return "wait";
    }
    const el = permanentSurface(id);
    if (!el) {
      return phase !== "prepare" && phase !== "build" && ++missing >= MISSING_TILE_POLLS ? refuse() : "wait";
    }
    const art = artOf(el);
    if (!el.classList.contains("permanent-card-art-crop")
      || (art && !sameCardPicture(art.src, url))) {
      return refuse();
    }
    if (!art || !loaded(art)) return "wait";
    if (phase === "prepare" || phase === "group" || (now !== undefined && lastBuildFrame === now)) {
      cancelBuild ??= queueBuild((frame) => {
        cancelBuild = undefined;
        poll("build", frame);
      });
      return "wait";
    }
    cancelBuild?.();
    cancelBuild = undefined;
    if (now !== undefined) lastBuildFrame = now;
    tile = el;
    const built = buildPicture(id, face, el, art, zIndex);
    picture = built;
    prepared = phase === "build";
    void built.decoded.then(
      () => { if (picture === built) decoded = true; },
      () => {
        if (picture !== built) return;
        remove();
        refuse();
      },
    );
    return "wait";
  };

  return {
    poll,
    paint: (pose) => preparePaint(pose)(),
    preparePaint,
    finish() {
      const el = tile;
      if (!el || !picture || finishing) return;
      finishing = true;
      const visible = () => !el.isConnected || getComputedStyle(el).visibility !== "hidden";
      // The unveil is a React commit; this removes the picture before it paints.
      observer = new MutationObserver(() => { if (visible()) remove(); });
      observer.observe(el, { attributes: true, attributeFilter: ["class", "style"] });
      let frames = 0;
      const poll = (): (() => void) | undefined => {
        if (!picture) return;
        // PermanentCard sets the veil inline and removes it in the commit.
        // Keep the computed fallback for other or inherited visibility.
        if (++frames > HANDOVER_MAX_FRAMES || !el.isConnected
          || (el.style.visibility !== "hidden" && visible())) return remove;
        return () => { cancelHandover = scheduleFlightFrame(poll); };
      };
      cancelHandover = scheduleFlightFrame(poll);
    },
    dispose() {
      if (!finishing) {
        remove();
        refuse();
      }
    },
  };
}
