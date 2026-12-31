import {
  createContext, useContext, useId, useLayoutEffect, useRef, useState,
  type ComponentPropsWithoutRef, type ReactNode,
} from "react";
import type { MotionValue } from "framer-motion";
import type { OwnerImageFace } from "../../../hooks/useCardImage.ts";
import { displayFinish } from "../../../services/cardImageLookup.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { cardImageRungs, getCardImageSrcSetProps } from "../../card/cardImageSrcSet.ts";
import "./cardFoil.css";
import "./cardFoilAdditional.css";

const TIME_PROPERTY = "--card-foil-time";
type Observe = () => void;
const observers = new Map<HTMLElement, Observe>();
let frame: number | undefined;
let started: number | undefined;
let elapsed = "0";

function tick(time: number) {
  frame = undefined;
  started ??= time;
  elapsed = String(time - started);
  // Check image sources before writing styles. Publishing this inherited value
  // on <html> makes the whole board recalculate styles on every frame.
  for (const observe of observers.values()) observe();
  for (const overlay of observers.keys()) overlay.style.setProperty(TIME_PROPERTY, elapsed);
  schedule();
}

function schedule() {
  if (observers.size && frame === undefined) frame = requestAnimationFrame(tick);
}

function subscribe(overlay: HTMLElement, observe: Observe) {
  observers.set(overlay, observe);
  overlay.style.setProperty(TIME_PROPERTY, elapsed);
  schedule();
  return () => {
    observers.delete(overlay);
    overlay.style.removeProperty(TIME_PROPERTY);
    if (observers.size) return;
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
    started = undefined;
    elapsed = "0";
  };
}

const FoilClock = createContext(false);

export function CardFoilClockProvider({ children }: { children: ReactNode }) {
  const [moving, setMoving] = useState(() =>
    typeof window !== "undefined" && !(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false));
  useLayoutEffect(() => {
    const media = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    if (!media) return;
    const update = () => setMoving(!media.matches);
    media.addEventListener?.("change", update);
    update();
    return () => media.removeEventListener?.("change", update);
  }, []);
  return <FoilClock.Provider value={moving}>{children}</FoilClock.Provider>;
}

export interface CardFoilTilt {
  x: MotionValue<number>;
  y: MotionValue<number>;
}

type ImageProps = ComponentPropsWithoutRef<"img"> & {
  ownerFace?: OwnerImageFace;
  foilHidden?: boolean;
  foilObjectId?: number;
  foilTilt?: CardFoilTilt;
};

/** Wrap the observation lifecycle around the original image and keep its layout intact. */
export function CardFoilImage({ ownerFace, foilHidden, foilObjectId, foilTilt, ...image }: ImageProps) {
  const overlayEnabled = usePreferencesStore((state) => !!ownerFace && !foilHidden && state.showFoilEffects);
  if (!ownerFace) return <img {...image} />;
  const finish = displayFinish(ownerFace.printing);
  const { source } = ownerFace;
  const asset = source.kind === "installed" ? [source.packId, source.catalogRoot, source.assetKey] : source.kind;
  const generation = JSON.stringify([
    ownerFace.generation, ownerFace.oracleId, ownerFace.printingId, ownerFace.faceIndex,
    asset, image.src, image.srcSet,
  ]);
  return (
    <ObservedFace
      key={generation}
      image={image}
      finish={finish}
      overlayEnabled={overlayEnabled}
      source={source}
      objectId={foilObjectId}
      tilt={foilTilt}
    />
  );
}

type Finish = ReturnType<typeof displayFinish>;

const phyrexianGlyphs = Array.from({ length: 5 }, () =>
  "Φ   Φ   Φ   Φ   Φ   Φ\n  Φ   Φ   Φ   Φ   Φ").join("\n");

const foilLayers = {
  standard: ["foil-pointer-glint"],
  surge: [
    "surge-strokes", "surge-sweep", "surge-sweep-glow",
    "surge-patch surge-patch-1", "surge-patch surge-patch-2", "surge-patch surge-patch-3",
  ],
  fracture: [
    "foil-fracture-lines", "foil-fracture-facets foil-spectrum", "foil-fracture-spark",
    "foil-fracture-bloom foil-bloom foil-band",
  ],
  galaxy: [
    "foil-galaxy-tint foil-spectrum", "foil-galaxy-stars-a foil-spectrum", "foil-galaxy-stars-b foil-spectrum",
    "foil-galaxy-flare", "foil-galaxy-bloom foil-band",
  ],
  etched: [
    "foil-etched-matte", "foil-etched-frost", "foil-etched-metal", "foil-etched-glitter",
    "foil-etched-bloom foil-bloom foil-band",
  ],
  retro: ["foil-retro-wash foil-spectrum", "foil-bloom foil-band", "foil-mirror foil-band"],
  rainbow: ["foil-rainbow-wash foil-spectrum", "foil-rainbow-arcs", "foil-rainbow-sheen foil-spectrum"],
  double_rainbow: ["foil-wash-soft foil-spectrum", "foil-vertical-spectrum foil-beam-soft", "foil-bloom foil-band"],
  halo: ["foil-pale foil-narrow", "foil-halo-bloom foil-bloom foil-narrow"],
  confetti: ["foil-confetti-sweep foil-spectrum foil-band", "foil-bloom foil-band"],
  oil_slick: ["foil-dark", "foil-oil-sweep foil-spectrum foil-narrow-soft"],
  chocobo_track: ["foil-pale foil-band", "foil-bloom foil-band"],
  ripple: ["foil-ripple-a foil-band", "foil-ripple-b foil-band", "foil-ripple-spectrum foil-spectrum foil-narrow"],
  step_and_compleat: [
    { className: "foil-phyrexian-base foil-phyrexian foil-spectrum", text: phyrexianGlyphs },
    { className: "foil-phyrexian-lit foil-phyrexian foil-spectrum foil-band", text: phyrexianGlyphs },
    "foil-step-wash foil-wash-soft foil-spectrum foil-band", "foil-step-bloom foil-bloom foil-band",
  ],
  mana: [
    "foil-mana-dots-base foil-mana-dots", "foil-mana-dots-lit foil-mana-dots foil-band",
    "foil-mana-sweep foil-spectrum foil-band", "foil-vertical-spectrum foil-beam-soft",
  ],
  textured: [
    "foil-guilloche-base foil-guilloche", "foil-guilloche-lit foil-guilloche foil-band",
    "foil-textured-wash foil-wash-soft foil-spectrum foil-band", "foil-pale foil-band",
  ],
  masterpiece: [
    "foil-masterpiece-base foil-gold", "foil-masterpiece-spectrum foil-spectrum",
    "foil-masterpiece-sweep foil-gold foil-band", "foil-bloom foil-band",
  ],
  first_place: [
    "foil-first-place-spectrum foil-spectrum", "foil-first-place-edge foil-gold foil-edge",
    "foil-first-place-sweep foil-gold foil-band foil-edge", "foil-bloom foil-band",
  ],
} as const;

function foilRecipe(finish: Finish) {
  return finish && Object.hasOwn(foilLayers, finish) ? finish as keyof typeof foilLayers : "standard";
}

function spreadFoilSeed(seed: number) {
  // MurmurHash3's finalizer spreads nearby identities across the unit interval.
  let hash = Math.imul(seed ^ (seed >>> 16), 0x85ebca6b);
  hash = Math.imul(hash ^ (hash >>> 13), 0xc2b2ae35);
  return ((hash ^ (hash >>> 16)) >>> 0) / 2 ** 32;
}

function normalize(url: string, node: HTMLImageElement) {
  if (!url) return "";
  try {
    return new URL(url, node.baseURI).href;
  } catch {
    return "";
  }
}

function alignOverlay(image: HTMLImageElement, overlay: HTMLElement) {
  const style = getComputedStyle(image);
  const padding = (value: string) => Number.parseFloat(value) || 0;
  const borders = [style.borderTopWidth, style.borderRightWidth, style.borderBottomWidth, style.borderLeftWidth].map(padding);
  const insets = [style.paddingTop, style.paddingRight, style.paddingBottom, style.paddingLeft]
    .map((value, side) => padding(value) + borders[side]);
  if (style.objectFit === "contain" && image.naturalWidth > 0 && image.naturalHeight > 0) {
    // These card images use the default centered object position.
    const width = Math.max(0, image.offsetWidth - insets[1] - insets[3]);
    const height = Math.max(0, image.offsetHeight - insets[0] - insets[2]);
    const scale = Math.min(width / image.naturalWidth, height / image.naturalHeight);
    const horizontal = (width - image.naturalWidth * scale) / 2;
    const vertical = (height - image.naturalHeight * scale) / 2;
    insets[0] += vertical;
    insets[1] += horizontal;
    insets[2] += vertical;
    insets[3] += horizontal;
  }
  Object.assign(overlay.style, {
    left: `${image.offsetLeft}px`,
    top: `${image.offsetTop}px`,
    width: `${image.offsetWidth}px`,
    height: `${image.offsetHeight}px`,
    borderRadius: style.borderRadius,
    clipPath: `inset(${insets.map((inset) => `${inset}px`).join(" ")} round ${style.borderRadius || "0px"})`,
    visibility: style.visibility,
    transform: style.transform,
    transformOrigin: style.transformOrigin,
    rotate: style.rotate,
    scale: style.scale,
    translate: style.translate,
  });
  overlay.style.setProperty("--foil-width", overlay.style.width);
}

function ObservedFace({ image, finish, overlayEnabled, source, objectId, tilt }: {
  image: ComponentPropsWithoutRef<"img">;
  finish: Finish;
  overlayEnabled: boolean;
  source: OwnerImageFace["source"];
  objectId?: number;
  tilt?: CardFoilTilt;
}) {
  const imageRef = useRef<HTMLImageElement>(null);
  const overlayRef = useRef<HTMLSpanElement>(null);
  const observer = useRef<(event?: "load" | "error") => boolean>(() => true);
  const paintRevision = useRef(0);
  const [paint, setPaint] = useState<{ finish: Finish; url: string; revision: number }>();
  const moving = useContext(FoilClock);
  const slot = useId();
  const identity = String(objectId ?? slot);
  const seed = Array.from(identity).reduce((hash, char) => Math.imul(hash, 31) + char.charCodeAt(0), 0);
  const offset = spreadFoilSeed(seed);
  const periodScale = 0.8 + 0.4 * spreadFoilSeed(seed ^ 0x85ebca6b);
  const { src, srcSet } = image;
  const { rungs, src: exactSrc } = source;
  const candidates = finish && srcSet ? cardImageRungs(exactSrc, rungs) : undefined;
  const offered = candidates && getCardImageSrcSetProps(exactSrc, candidates)?.srcSet;
  const eligibleRungs = offered === srcSet ? candidates : undefined;
  const small = eligibleRungs?.small;
  const normal = eligibleRungs?.normal;

  useLayoutEffect(() => {
    const node = imageRef.current;
    setPaint(undefined);
    if (!node || !finish || !src || src !== exactSrc) return;
    const allowed = new Set([src, small, normal]
      .map((url) => url && normalize(url, node)).filter(Boolean));
    let retired = false;
    let lastUrl = "";
    let lastComplete = false;
    let failedUrl = "";

    const read = () => ({
      url: normalize(node.currentSrc, node),
      complete: node.complete && node.naturalWidth > 0 && node.naturalHeight > 0,
    });
    const observe = (event?: "load" | "error") => {
      if (retired || imageRef.current !== node) return false;
      const { url, complete } = read();
      // A replaced request can leave a queued event. A live failure is a
      // completed but broken request. Pending and successful replacements
      // still reconcile here without advancing the source ladder.
      if (event === "error" && (!node.complete || complete || (url && !allowed.has(url)))) {
        observe();
        return false;
      }
      if (event === "error") failedUrl = url || normalize(src, node);
      if (event === "load" && complete) failedUrl = "";
      const ready = complete && allowed.has(url) && failedUrl !== url;
      // Keep image event validation active without publishing foil paint.
      if (!overlayEnabled) return event !== "load" || ready;
      if (lastUrl === url && lastComplete === ready) return event !== "load" || ready;
      lastUrl = url;
      lastComplete = ready;
      const observed = ++paintRevision.current;
      // A still-committed overlay must disappear before the error handler
      // advances its source, and while a replacement is decoding.
      if (overlayRef.current) overlayRef.current.style.display = "none";
      setPaint(undefined);
      if (!ready) return event !== "load";
      const publish = () => {
        if (retired || imageRef.current !== node || observed !== paintRevision.current) return;
        const live = read();
        if (live.complete && live.url === url && failedUrl !== url) setPaint({ finish, url, revision: observed });
      };
      if (typeof node.decode === "function") {
        void node.decode().then(publish, () => {
          if (observed === paintRevision.current) lastComplete = false;
        });
      } else {
        publish();
      }
      return true;
    };

    observer.current = observe;
    const retire = () => {
      retired = true;
      observer.current = () => false;
    };
    if (!overlayEnabled) return retire;

    const reconcile = () => {
      observe();
      if (overlayRef.current) alignOverlay(node, overlayRef.current);
    };
    const resize = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(reconcile);
    resize?.observe(node);
    const mutations = new MutationObserver(reconcile);
    mutations.observe(node, { attributes: true });
    window.addEventListener("resize", reconcile);
    const visualViewport = window.visualViewport;
    visualViewport?.addEventListener("resize", reconcile);
    node.addEventListener("transitionend", reconcile);
    reconcile();
    return () => {
      retire();
      resize?.disconnect();
      mutations.disconnect();
      window.removeEventListener("resize", reconcile);
      visualViewport?.removeEventListener("resize", reconcile);
      node.removeEventListener("transitionend", reconcile);
    };
  }, [finish, overlayEnabled, exactSrc, src, srcSet, small, normal]);

  const recipe = foilRecipe(finish);
  const visible = overlayEnabled && finish !== undefined && paint?.finish === finish;
  const tiltX = tilt?.x;
  const tiltY = tilt?.y;
  useLayoutEffect(() => {
    const node = imageRef.current;
    const overlay = overlayRef.current;
    if (!visible || !node || !overlay) return;
    alignOverlay(node, overlay);
    if (!moving) return;

    const unlisten = subscribe(overlay, () => observer.current());
    if (recipe !== "standard") return unlisten;
    const highlight = (x: number, y: number) => {
      overlay.style.setProperty("--foil-light", "0.32");
      overlay.style.setProperty("--foil-x", `${x}%`);
      overlay.style.setProperty("--foil-y", `${y}%`);
    };
    const reset = () => {
      overlay.style.removeProperty("--foil-light");
      overlay.style.removeProperty("--foil-x");
      overlay.style.removeProperty("--foil-y");
    };
    const pointer = (event: PointerEvent) => {
      const bounds = node.getBoundingClientRect();
      if (bounds.width && bounds.height) {
        highlight(100 * (event.clientX - bounds.left) / bounds.width, 100 * (event.clientY - bounds.top) / bounds.height);
      }
    };
    const updateTilt = () => {
      if (!tiltX || !tiltY) return;
      const x = tiltX.get();
      const y = tiltY.get();
      if (Math.abs(x) + Math.abs(y) < 0.1) reset();
      else highlight(50 + x * 7, 50 + y * 9);
    };
    const stopX = tiltX?.on("change", updateTilt);
    const stopY = tiltY?.on("change", updateTilt);
    node.addEventListener("pointermove", pointer);
    for (const event of ["pointerleave", "pointercancel", "pointerup", "dragend"]) {
      node.addEventListener(event, reset);
    }
    return () => {
      unlisten();
      stopX?.();
      stopY?.();
      node.removeEventListener("pointermove", pointer);
      for (const event of ["pointerleave", "pointercancel", "pointerup", "dragend"]) {
        node.removeEventListener(event, reset);
      }
      reset();
    };
  }, [recipe, moving, visible, paint?.revision, paint?.url, tiltX, tiltY]);

  return (
    <>
      <img
        {...image}
        ref={imageRef}
        onLoad={(event) => {
          if (!finish || observer.current("load")) image.onLoad?.(event);
        }}
        onError={(event) => {
          if (!finish || observer.current("error")) image.onError?.(event);
        }}
      />
      {visible && (
        <span
          key={paint.revision}
          ref={overlayRef}
          aria-hidden="true"
          className={recipe === "surge" ? "card-foil-overlay" : `card-foil-overlay ${recipe === "standard" ? "foil-standard" : "foil-layered"}`}
          data-card-foil={finish}
          data-foil-motion={moving ? "moving" : "static"}
          style={{ "--foil-offset": offset, "--foil-period-scale": periodScale } as React.CSSProperties}
        >
          {foilLayers[recipe].map((layer) => {
            const { className, text } = typeof layer === "string" ? { className: layer, text: undefined } : layer;
            return <span key={className} className={className}>{text}</span>;
          })}
        </span>
      )}
    </>
  );
}
