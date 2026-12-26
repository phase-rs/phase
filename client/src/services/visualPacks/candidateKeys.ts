import {
  candidateKey,
  isPackedContentLocale,
} from "./types.ts";
import type { CandidateKey, CandidateKind, VisualImageRung } from "./types.ts";
import { tokenFaceMatches } from "../tokenFaceName.ts";

export { decodeCandidateKey } from "./types.ts";
export type { CandidateKind } from "./types.ts";

export type VisualVariant = "full_card" | "art_crop";
export interface CandidateGroup { keys: CandidateKey[]; rung: VisualImageRung }

/** Version of descriptor-to-candidate-key projection, independent of candidate:v1. */
export const CARD_CANDIDATE_PROJECTION_VERSION = 2;

function normalizeRung(rung: VisualImageRung | "large"): VisualImageRung {
  return rung === "large" ? "normal" : rung;
}

function visualTuple(
  faceIndex: number,
  variant: VisualVariant,
  rung: VisualImageRung | "large",
): readonly [number, VisualVariant, VisualImageRung] {
  return [faceIndex, variant, normalizeRung(rung)];
}

function base64url(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function encodeCandidateKey(kind: CandidateKind, tuple: readonly unknown[]): CandidateKey {
  const payload = new TextEncoder().encode(`${JSON.stringify([kind, tuple])}\n`);
  return candidateKey(`candidate:v1:${kind}:${base64url(payload)}`);
}

function alias(value: string): string {
  return value.toLowerCase().normalize("NFC");
}

function isWellFormedText(value: string): boolean {
  return new TextDecoder("utf-8", { fatal: true }).decode(new TextEncoder().encode(value)) === value;
}

function semanticAlias(value: string): string {
  if (!isWellFormedText(value)) throw new Error("semantic candidate text must be well-formed");
  return alias(value);
}

function semanticText(value: string): string {
  if (!value || !isWellFormedText(value) || value.normalize("NFC") !== value) {
    throw new Error("semantic candidate text must be nonempty well-formed NFC");
  }
  return value;
}

function unique<T extends string>(values: readonly T[]): T[] {
  return [...new Set(values)];
}

function aliases(values: string[] | undefined): string[] {
  return unique((values ?? []).map(alias));
}

export interface SemanticCardCandidateIntent {
  oracleId?: string;
  sourceSetCode?: string;
  sourceCollectorNumber?: string;
  cardName: string;
  faceName: string;
  variant: VisualVariant;
  rung: VisualImageRung | "large";
}

/**
 * Caller-owned card identities available before Scryfall exposes a printing
 * id or a face index. Their order is the resolution priority for Deck Catalog
 * descriptors, and deliberately remains separate from the older Scryfall-key
 * groups above.
 */
export function semanticCardCandidateGroups(intent: SemanticCardCandidateIntent): CandidateGroup[] {
  const rung = normalizeRung(intent.rung);
  const cardName = semanticAlias(intent.cardName);
  const faceName = semanticAlias(intent.faceName);
  const hasSet = intent.sourceSetCode !== undefined;
  const hasCollector = intent.sourceCollectorNumber !== undefined;
  if (hasSet !== hasCollector) throw new Error("source printing requires set and collector number");

  const groups: CandidateGroup[] = [];
  if (hasSet && hasCollector) {
    const setCode = intent.sourceSetCode!.toLowerCase();
    const collectorNumber = semanticText(intent.sourceCollectorNumber!);
    groups.push({
      keys: unique([encodeCandidateKey("source_printing", [setCode, collectorNumber, faceName, intent.variant, rung])]),
      rung,
    });
  }
  if (intent.oracleId !== undefined) {
    groups.push({
      keys: unique([encodeCandidateKey("oracle_face", [intent.oracleId, faceName, intent.variant, rung])]),
      rung,
    });
  }
  groups.push({
    keys: unique([encodeCandidateKey("name_face", [cardName, faceName, intent.variant, rung])]),
    rung,
  });
  return groups;
}

export interface CardCandidateIntent {
  language?: string;
  englishPrintingId?: string;
  oracleId?: string;
  localizedAliases?: string[];
  englishAliases?: string[];
  oracleAliases?: string[];
  faceIndex: number;
  variant: VisualVariant;
  rung: VisualImageRung | "large";
}

export function cardCandidateGroups(intent: CardCandidateIntent): CandidateGroup[] {
  const visual = visualTuple(intent.faceIndex, intent.variant, intent.rung);
  const groups: CandidateGroup[] = [];
  // Only build the localized group when packs can actually carry that locale.
  // `encodeCandidateKey` VALIDATES against `PACKED_CONTENT_LOCALES`, so encoding
  // an unsupported locale throws; callers catch that and degrade to no
  // candidates at all, which loses the English/oracle groups that were perfectly
  // resolvable. Selecting `zh` (a shipped UI locale with no pack content) while
  // an English printing sits in a `printing/complete` pack was exactly that: one
  // bad localized key discarded the installed English candidate. Omitting the
  // group is the correct degradation — the later groups are what should serve
  // this card.
  if (
    intent.language
    && intent.language !== "en"
    && intent.englishPrintingId
    && isPackedContentLocale(intent.language)
  ) {
    const keys = [
      encodeCandidateKey("localized_printing", [intent.language, intent.englishPrintingId, ...visual]),
      ...aliases(intent.localizedAliases).map((value) =>
        encodeCandidateKey("localized_alias", [intent.language, value, ...visual])),
    ];
    groups.push({ keys, rung: visual[2] });
  }
  if (intent.englishPrintingId) {
    const keys = [
      encodeCandidateKey("english_printing", [intent.englishPrintingId, ...visual]),
      ...aliases(intent.englishAliases).map((value) =>
        encodeCandidateKey("english_alias", [value, ...visual])),
    ];
    groups.push({ keys, rung: visual[2] });
  }
  if (intent.oracleId) {
    const keys = [
      encodeCandidateKey("oracle", [intent.oracleId, ...visual]),
      ...aliases(intent.oracleAliases).map((value) =>
        encodeCandidateKey("oracle_alias", [value, ...visual])),
    ];
    groups.push({ keys, rung: visual[2] });
  }
  return groups;
}

export interface TokenCandidateIntent {
  scryfallId?: string;
  oracleId?: string;
  faceName?: string;
  presetId?: string;
  faceIndex: number;
  rung: "small" | "normal" | "large";
}

export function tokenCandidateGroups(intent: TokenCandidateIntent): CandidateGroup[] {
  const visual = visualTuple(intent.faceIndex, "full_card", intent.rung);
  const face = (intent.faceName ?? "").toLowerCase().normalize("NFC");
  const reference = intent.scryfallId
    ? `printing:${intent.scryfallId}:${face}`
    : intent.oracleId
      ? `oracle:${intent.oracleId}:${face}`
      : null;
  const groups: CandidateGroup[] = [];
  if (reference) groups.push({ keys: [encodeCandidateKey("token_reference", [reference, ...visual])], rung: visual[2] });
  if (intent.presetId) {
    const presetAlias = `preset:${intent.presetId}`;
    groups.push({ keys: [encodeCandidateKey("token_alias", [presetAlias, ...visual])], rung: visual[2] });
  }
  return groups;
}

/** A name bound to a token printing and face index by the installed catalog. */
export function exactTokenFaceGroups(ref: { scryfall_id: string; scryfall_oracle_id?: string | null; face_name?: string | null }, name: string, faceIndex: number) {
  if (!name || (ref.face_name ? !tokenFaceMatches(ref.face_name, name) : faceIndex !== 0)) return [];
  try {
    return tokenCandidateGroups({
      scryfallId: ref.scryfall_id.toLowerCase() || undefined,
      oracleId: ref.scryfall_oracle_id?.toLowerCase(),
      faceName: ref.face_name ?? name,
      faceIndex,
      rung: "normal",
    }).map(({ keys }) => ({ requested: keys, requireUnambiguousAsset: true }));
  } catch {
    return [];
  }
}

export const cardBackCandidate = (): CandidateKey => encodeCandidateKey("card_back", []);
export function manaSymbolCandidate(symbol: string): CandidateKey {
  return encodeCandidateKey("mana_symbol", [symbol]);
}
export function setIconCandidate(setCode: string): CandidateKey {
  return encodeCandidateKey("set_icon", [setCode]);
}
