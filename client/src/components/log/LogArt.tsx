import { useEffect, useMemo, useRef, useState } from "react";

import type { TokenImageRef } from "../../adapter/types.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { fetchTokenImageAssetByRef, loadScryfallData, logArtCard, onTokenImageCatalogLoaded, type LogArtCard } from "../../services/scryfall.ts";
import { exactTokenFaceGroups } from "../../services/visualPacks/candidateKeys.ts";
import { visualPackRepository } from "../../services/visualPacks/repository.ts";
import { getEffectiveOffline, useEffectiveOffline } from "../../stores/connectivityStore.ts";

/** One observer for every tile: a long game keeps thousands of rows. */
const waiting = new WeakMap<Element, () => void>();
let observer: IntersectionObserver | null = null;

function onceNearScreen(element: Element, run: () => void): () => void {
  if (typeof IntersectionObserver === "undefined") {
    run();
    return () => {};
  }
  observer ??= new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      const found = waiting.get(entry.target);
      waiting.delete(entry.target);
      observer?.unobserve(entry.target);
      found?.();
    }
  }, { rootMargin: "200px" });
  waiting.set(element, run);
  observer.observe(element);
  return () => {
    waiting.delete(element);
    observer?.unobserve(element);
  };
}

const FRAME_COLORS: Record<string, string> = {
  W: "#d9d3bd",
  U: "#3b82c4",
  B: "#6b6670",
  R: "#c8513f",
  G: "#3f8f5a",
};
const GOLD = "#c4a24c";
const NO_COLOR = "#7c8591";

function frameColor(colors: string[]): string {
  if (colors.length > 1) return GOLD;
  return FRAME_COLORS[colors[0]] ?? NO_COLOR;
}

function ArtImage({ name, faceIndex, faceName, token, onError }: Pick<LogArtCard, "name" | "faceIndex" | "faceName"> & {
  token?: TokenImageRef;
  onError: () => void;
}) {
  const { src } = useCardImage(name, token
    ? { size: "art_crop", faceIndex, isToken: true, tokenImageRef: token, exactTokenImage: true }
    : { size: "art_crop", faceIndex, faceName });
  return src ? (
    <img src={src} alt="" draggable={false} onError={onError} className="h-full w-full object-cover" />
  ) : null;
}

async function installedTokenFace(token: TokenImageRef, name: string): Promise<number | undefined> {
  const indices = token.face_name ? [0, 1] : [0];
  const faces = await Promise.all(indices.map(async (faceIndex) => {
    const groups = exactTokenFaceGroups(token, name, faceIndex);
    if (groups.length === 0) return undefined;
    const result = await visualPackRepository.resolve({ groups, rung: "normal", allowRemote: false });
    return result.sources.some((source) => source.kind === "installed") ? faceIndex : undefined;
  }));
  const matches = faces.filter((faceIndex) => faceIndex !== undefined);
  return matches.length === 1 ? matches[0] : undefined;
}

/**
 * The small art beside a log row. It is looked up from the name the row prints,
 * never from the live object, so it cannot show more than the sentence says.
 * A token's picture is the one the engine put on the row, and only when that
 * picture is of a face with the row's name: a copy can carry the picture of a
 * token that was face down.
 * A token reference that does not resolve is never replaced by a name search.
 * A name that is unknown or could mean two cards leaves a plain grey tile.
 */
export function LogArt({ name, token }: { name: string; token?: TokenImageRef }) {
  const { preset_id, scryfall_id, scryfall_oracle_id, face_name } = token ?? {};
  const exactRef = useMemo(() => preset_id !== undefined && scryfall_id !== undefined
    ? { preset_id, scryfall_id, scryfall_oracle_id, face_name } : undefined,
  [preset_id, scryfall_id, scryfall_oracle_id, face_name]);
  const key = JSON.stringify([name, preset_id, scryfall_id, scryfall_oracle_id, face_name]);
  return <LogArtTile key={key} name={name} token={exactRef} />;
}

function LogArtTile({ name, token }: { name: string; token?: TokenImageRef }) {
  const [failed, setFailed] = useState(false);
  const tileRef = useRef<HTMLSpanElement>(null);
  const [card, setCard] = useState<LogArtCard | null>(null);
  const [tokenFace, setTokenFace] = useState<number>();
  const offline = useEffectiveOffline();

  useEffect(() => {
    // A card with no name is hidden: nothing to look up.
    if (!name || failed) return;
    let live = true;
    let stopCatalogListener: (() => void) | undefined;
    const stop = onceNearScreen(tileRef.current!, () => {
      if (token) {
        let catalogMissed = false;
        let catalogRecovered = false;
        const installed = () => installedTokenFace(token, name).catch(() => undefined);
        const catalog = async () => {
          if (!live) return undefined;
          const asset = await fetchTokenImageAssetByRef(token, "art_crop", name, { cacheOnly: getEffectiveOffline() }).catch(() => null);
          catalogMissed = asset == null;
          return asset?.faceIndex;
        };
        // Another row can finish loading the catalog after an earlier miss.
        // That one notification can supply a face without restarting the lookup.
        stopCatalogListener = onTokenImageCatalogLoaded(() => {
          if (!catalogMissed) return;
          void catalog().then((face) => {
            if (!live || face === undefined) return;
            catalogRecovered = true;
            setTokenFace(face);
          });
        });
        void (async () => {
          const face = offline ? await installed() ?? await catalog() : await catalog() ?? await installed();
          if (live && !catalogRecovered) setTokenFace(face);
        })();
        return;
      }
      void loadScryfallData({ cacheOnly: getEffectiveOffline() }).then(() => {
        if (live) setCard(logArtCard(name));
      });
    });
    return () => {
      live = false;
      stop();
      stopCatalogListener?.();
    };
  }, [name, token, offline, failed]);

  if (failed) return null;
  const showText = () => setFailed(true);

  return (
    <span
      ref={tileRef}
      aria-hidden="true"
      data-log-art=""
      // A short half-height log shows one row at a time, so the tile stays
      // within its line of text there.
      className="mt-0.5 block h-9 w-11 shrink-0 overflow-hidden rounded-md border-2 bg-slate-700 [@container_game-log_(height<260px)]:mt-0 [@container_game-log_(height<260px)]:h-6 [@container_game-log_(height<260px)]:w-8"
      style={{ borderColor: tokenFace !== undefined ? NO_COLOR : !token && card ? frameColor(card.colors) : "transparent" }}
    >
      {token
        ? tokenFace !== undefined && <ArtImage name={name} faceIndex={tokenFace} token={token} onError={showText} />
        : card && <ArtImage name={card.name} faceIndex={card.faceIndex} faceName={card.faceName} onError={showText} />}
    </span>
  );
}
