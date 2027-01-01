import type { CardPrinting, FoilTreatment, GameObject, PrintedRef, TokenArtDescriptor } from "../adapter/types.ts";
import { namedOtherFace } from "../viewmodel/cardProps.ts";
import type { TokenSearchFilters } from "./scryfall.ts";

/**
 * Image-lookup descriptor for a battlefield game object.
 *
 * The frontend resolves card images via two complementary key paths in
 * `scryfall-data.json`:
 *
 *   - **`oracleId` (canonical).** When the engine attaches `printed_ref` to
 *     the object, we use Scryfall's stable per-card oracle id. This covers
 *     every printed card uniformly and sidesteps front/back-face naming
 *     asymmetry. `faceName` is then used by the Scryfall service to pick the
 *     correct entry of `card_faces` for the image (front vs back of a DFC,
 *     MDFC, transform, etc.).
 *
 *   - **`name` (legacy / fallback).** Used when the object lacks a
 *     `printed_ref` (synthesized objects, future paths) or when the caller
 *     only has a card name in scope (lobby, deck builder, hand UI for
 *     face-down cards). `faceIndex` selects the face for transformed DFCs
 *     under this path — see comment below.
 */
export interface CardImageLookup {
  oracleId?: string;
  faceName?: string;
  name: string;
  faceIndex: number;
  /** Delivered live printing, or emblem-source printing; never recovered locally. */
  ownerPrinting?: CardPrinting | null;
}

export function automaticArtCatalogVersion(printing: CardPrinting | null | undefined): number | null {
  const version = printing?.automatic_art_catalog_version;
  return typeof version === "number" && Number.isInteger(version) && version >= 1 && version <= 255
    ? version
    : null;
}

export type DisplayFinish = "etched" | FoilTreatment;

export function displayFinish(printing: CardPrinting | null | undefined): DisplayFinish | undefined {
  const finish = printing?.resolved_finish;
  switch (finish) {
    case "etched": return "etched";
    case "nonfoil":
    case undefined: return undefined;
    default: return finish.foil;
  }
}

export function printingComparison(
  printing: CardPrinting | null | undefined,
  ref: PrintedRef | null | undefined,
) {
  return printing && ref
    ? [printing.set_code, printing.collector_number, ref.oracle_id, ref.face_name, automaticArtCatalogVersion(printing), displayFinish(printing)] as const
    : null;
}

/** Owner admission uses the same identity as the selected object or emblem source. */
export function ownerPrintedRefOf(lookup: CardImageLookup): PrintedRef | undefined {
  return lookup.oracleId && lookup.faceName
    ? { oracle_id: lookup.oracleId, face_name: lookup.faceName }
    : undefined;
}

/**
 * Pick the Scryfall lookup descriptor for a battlefield game object.
 *
 * Strategy:
 *
 *   1. **Object carries `printed_ref`** → return `{ oracleId, faceName }`.
 *      The engine maintains the invariant that `obj.printed_ref` always
 *      tracks the *currently displayed* face (see `printed_cards.rs:190`,
 *      where `transform_permanent` overwrites `printed_ref` to the back
 *      face's ref). The Scryfall service resolves the correct face index
 *      from `face_name` against the entry's `face_names` array — no swap
 *      needed here. Works uniformly for plain cards, DFCs, MDFCs played
 *      as either Scryfall face, and transformed permanents.
 *
 *   2. **No `printed_ref`** → legacy name-based path. Synthesized objects
 *      (emblems, generic tokens) and pre-printed_ref code paths fall here.
 *        - Not transformed → `{ name: obj.name, faceIndex: 0 }`
 *        - Transformed     → `{ name: obj.back_face.name, faceIndex: 1 }`
 *      The transformed branch swaps to `back_face.name` because the engine
 *      stashes the original front-face characteristics there, and
 *      `scripts/gen-scryfall-images.sh` indexes only front-face names. See
 *      issue #90 (The Legend of Kuruk) for context.
 *
 * Printing follows the same authority as the image identity: the live object,
 * or the existing emblem-source branch. Omit an undefined carrier value to
 * preserve legacy descriptors; explicit null remains authoritative.
 */
export function cardImageLookup(
  obj: Pick<
    GameObject,
    "name" | "transformed" | "back_face" | "printed_ref" | "is_emblem" | "emblem_source" | "printing"
  >,
): CardImageLookup {
  if (obj.printed_ref) {
    return {
      oracleId: obj.printed_ref.oracle_id,
      faceName: obj.printed_ref.face_name,
      name: obj.name,
      faceIndex: obj.transformed ? 1 : 0,
      ...(obj.printing === undefined ? {} : { ownerPrinting: obj.printing }),
    };
  }

  // CR 114.5: an emblem is neither a card nor a permanent and has no
  // `printed_ref` of its own (setting one would leak the source card's
  // types/P-T into the layer system). Resolve its art from the display-only
  // `emblem_source` provenance — the card the emblem represents (e.g. Momir Vig
  // for the Momir emblem) — so an emblem's activated ability on the stack shows
  // the same art as its command-zone chip instead of a blank placeholder.
  if (obj.is_emblem && obj.emblem_source) {
    return {
      name: obj.emblem_source.name,
      oracleId: obj.emblem_source.printed_ref?.oracle_id,
      faceName: obj.emblem_source.printed_ref?.face_name,
      faceIndex: 0,
      ...(obj.emblem_source.printing === undefined ? {} : { ownerPrinting: obj.emblem_source.printing }),
    };
  }

  if (obj.transformed) {
    return {
      name: obj.back_face?.name ?? obj.name,
      faceIndex: 1,
      ...(obj.printing === undefined ? {} : { ownerPrinting: obj.printing }),
    };
  }
  return {
    name: obj.name,
    faceIndex: 0,
    ...(obj.printing === undefined ? {} : { ownerPrinting: obj.printing }),
  };
}

/**
 * Format an engine-authoritative keyword family name for Scryfall's `kw:`
 * predicate ("FirstStrike" → "first strike"). The engine owns which
 * keywords a token intrinsically has; this only adjusts letter casing and
 * word boundaries for the query language. Raw `Unknown` payloads (already
 * plain strings) pass through lowercased.
 */
export function formatKeywordForScryfall(family: string): string | null {
  const name = family
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .trim()
    .toLowerCase();
  return name || null;
}

/**
 * Boundary-safe codec for a keyword list traveling through the image
 * request path as one string. Plain comma joins are ambiguous — an
 * `Unknown` keyword payload is an arbitrary string that may itself contain
 * commas — so the list is JSON-encoded instead.
 */
export function encodeTokenFilterKeywords(keywords: string[]): string {
  return JSON.stringify(keywords);
}

export function decodeTokenFilterKeywords(encoded: string): string[] {
  if (encoded === "") return [];
  try {
    const parsed: unknown = JSON.parse(encoded);
    return Array.isArray(parsed)
      ? parsed.filter((k): k is string => typeof k === "string")
      : [];
  } catch {
    return [];
  }
}

/**
 * Build the Scryfall token-search filters for an engine game object.
 *
 * The engine-owned `token_art` descriptor is the single authority for the
 * token's intrinsic (printed) body — P/T, colors, subtypes, keyword
 * families, and the ability summary. The client only formats those values
 * into Scryfall predicates here; it never re-derives which characteristics
 * are intrinsic.
 *
 * Descriptor-less objects (cards, non-tokens, and tokens from older
 * snapshots) fall back to the legacy live-field lookup, preserving
 * pre-descriptor behavior exactly.
 */
export function tokenFiltersForObject(obj: GameObject): TokenSearchFilters {
  const art: TokenArtDescriptor | null | undefined = obj.token_art;
  if (art) {
    const keywords = [
      ...new Set(
        (art.keywords ?? [])
          .map(formatKeywordForScryfall)
          .filter((k): k is string => k !== null),
      ),
    ];
    return {
      power: art.power,
      toughness: art.toughness,
      colors: art.colors,
      subtypes: art.subtypes,
      keywords: keywords.length > 0 ? keywords : undefined,
      hasAbilities: art.has_abilities,
    };
  }
  return {
    power: obj.power,
    toughness: obj.toughness,
    colors: obj.color,
    subtypes: obj.card_types?.subtypes,
    hasAbilities:
      (obj.keywords?.length ?? 0) > 0 ||
      (obj.abilities?.length ?? 0) > 0 ||
      (obj.token_rules_text?.length ?? 0) > 0,
  };
}

/**
 * Maps a battlefield/stack `GameObject` to the props `CardImage` needs to render
 * it — resolving MDFC faces, token search filters, and token image refs. Shared
 * by every choice modal that renders object choices as card images.
 * Owner printing follows the lookup authority without reading viewer preferences.
 */
export function objectImageProps(obj: GameObject, namedFace?: string) {
  const other = namedOtherFace(obj, namedFace);
  const { name, faceIndex, oracleId, faceName, ownerPrinting } = cardImageLookup(
    other ? { ...obj, name: other.name, printed_ref: other.printed_ref, transformed: !obj.transformed } : obj,
  );
  const isToken = obj.display_source === "Token";
  return {
    cardName: name,
    faceIndex,
    oracleId,
    faceName,
    ...(ownerPrinting === undefined ? {} : { ownerPrinting }),
    foilObjectId: obj.id,
    isToken,
    tokenFilters: isToken ? tokenFiltersForObject(obj) : undefined,
    tokenImageRef: isToken ? obj.token_image_ref : undefined,
    // Mark tapped battlefield permanents so choice modals (which render cards
    // upright, not rotated) can still surface tapped state via a {T} overlay.
    tapIndicator: obj.zone === "Battlefield" && obj.tapped,
  };
}
