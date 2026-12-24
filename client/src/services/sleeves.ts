import type { GameState, ObjectId, PlayerId } from "../adapter/types.ts";

export const PATTERNS = ["Panel", "Slash", "Waves", "Dunes", "Facets", "Orbit", "Lattice"] as const;
export type PatternId = (typeof PATTERNS)[number];

export const PRESET_COLORS = {
  slate: "#171e2a",
  coral: "#763137",
  lagoon: "#082d39",
  moss: "#213626",
  dune: "#663f2a",
  frost: "#c5dce4",
  orbit: "#1b183e",
  lattice: "#362637",
} as const;

const LEGACY_PATTERNS = {
  slate: "Panel", coral: "Slash", lagoon: "Waves", moss: "Panel",
  dune: "Dunes", frost: "Facets", orbit: "Orbit", lattice: "Lattice",
} as const satisfies Record<keyof typeof PRESET_COLORS, PatternId>;

export type SleeveStyle = { pattern: PatternId; color: string };
export type SleeveRef = { type: "Pattern" } & SleeveStyle;
export type BackPresentation = { seat: number; sleeve: SleeveRef };
export type ProfileSleeve = (SleeveStyle & { custom?: string }) | null;
export type DeckSleeveChoice = "profileDefault" | NonNullable<ProfileSleeve>;
export type DeckSleeveRecord = { choice: DeckSleeveChoice; updatedAt: number };

export const DEFAULT_SLEEVE = { pattern: "Panel", color: PRESET_COLORS.slate } as const satisfies SleeveStyle;

export function isCustomSleeve(value: unknown): value is { custom: string } {
  return value !== null && typeof value === "object" && "custom" in value &&
    typeof value.custom === "string" && value.custom.length === 64 && /^[a-f0-9]+$/.test(value.custom);
}

export function normalizeSleeveColor(color: unknown): string | undefined {
  if (typeof color !== "string") return undefined;
  const hex = color.toLowerCase().replace(/^#/, "");
  if (/[^0-9a-f]/.test(hex)) return undefined;
  if (hex.length === 6) return `#${hex}`;
  if (hex.length === 3) {
    return `#${Array.from(hex, (digit) => digit.repeat(2)).join("")}`;
  }
  return undefined;
}

function isSleevePattern(pattern: unknown): pattern is PatternId {
  return PATTERNS.some((id) => id === pattern);
}

export function readProfileSleeve(value: unknown): ProfileSleeve {
  if (typeof value === "string") {
    const id = (Object.keys(LEGACY_PATTERNS) as (keyof typeof LEGACY_PATTERNS)[])
      .find((key) => key === value);
    return id ? { pattern: LEGACY_PATTERNS[id], color: PRESET_COLORS[id] } : null;
  }
  if (!value || typeof value !== "object") return null;
  const custom = isCustomSleeve(value) ? value.custom : undefined;
  if ("custom" in value && !custom) return null;
  if ("pattern" in value || "color" in value) {
    const color = "color" in value ? normalizeSleeveColor(value.color) : undefined;
    if (!color || !("pattern" in value) || !isSleevePattern(value.pattern)) return null;
    return { pattern: value.pattern, color, ...(custom && { custom }) };
  }
  return custom ? { ...DEFAULT_SLEEVE, custom } : null;
}

export function sleeveRef(choice: ProfileSleeve): SleeveRef | undefined {
  if (!choice) return undefined;
  const color = normalizeSleeveColor(choice.color);
  return color ? { type: "Pattern", pattern: choice.pattern, color } : undefined;
}

export function sleeveAsset(pattern: unknown, color: unknown): string | undefined {
  return sleeveSvg(pattern, color);
}

export function resolveBack(
  back: BackPresentation | undefined,
  viewer: number | null,
  showOpponents: boolean,
  localImage?: string,
): string | undefined {
  if (back?.sleeve?.type !== "Pattern" || (!showOpponents && back.seat !== viewer)) return undefined;
  return (viewer !== null ? localImage : undefined) ?? sleeveAsset(back.sleeve.pattern, back.sleeve.color);
}

export function readDeckSleeve(value: unknown): DeckSleeveRecord | undefined {
  if (!value || typeof value !== "object" || !("choice" in value) ||
      !("updatedAt" in value) || typeof value.updatedAt !== "number" ||
      !Number.isFinite(value.updatedAt)) return undefined;
  const { choice, updatedAt } = value;
  if (choice === "profileDefault") return { choice, updatedAt };
  const selection = choice && typeof choice === "object" && "gallery" in choice ? choice.gallery : choice;
  const decoded = readProfileSleeve(selection);
  return decoded ? { choice: decoded, updatedAt } : undefined;
}

function seatBack(state: GameState | null | undefined, seat: PlayerId | undefined): BackPresentation | undefined {
  const sleeve = seat === undefined ? undefined : state?.players[seat]?.sleeve;
  return seat !== undefined && sleeve ? { seat, sleeve } : undefined;
}

export function objectBack(state: GameState | null | undefined, object: ObjectId): BackPresentation | undefined {
  return seatBack(state, state?.card_back_seats?.[object]);
}

export function libraryBack(state: GameState | null | undefined, seat: PlayerId | undefined): BackPresentation | undefined {
  return state?.derived?.shared_piles?.library == null ? seatBack(state, seat) : undefined;
}

type Shade = (delta: number) => string;
const artwork: Record<PatternId, (shade: Shade) => string> = {
  Panel: (shade) => `<rect x="48" y="48" width="392" height="584" rx="24" fill="${shade(12)}"/>`,
  Slash: (shade) => `<path d="M12 430 476 220v416q0 32-32 32H44q-32 0-32-32Z" fill="${shade(19)}"/>`,
  Waves: (shade) => `<path d="M36 510c103-130 153-23 238-100s106-68 178-84v284H36Z" fill="${shade(14)}"/><path d="M36 544c160-68 191 25 311-68s105-44 105-44v178H36Z" fill="${shade(27)}"/>`,
  Dunes: (shade) => `<path d="M36 396q133-111 272-19t144-38v271H36Z" fill="${shade(14)}"/><path d="M36 511q163-98 290-26t126 3v122H36Z" fill="${shade(27)}"/>`,
  Facets: (shade) => `<path d="M36 74 452 480v130L36 207Z" fill="${shade(9)}"/><path d="M238 54 452 54v210Z" fill="${shade(20)}"/>`,
  Orbit: (shade) => `<g transform="rotate(-30 244 340)" fill="none" stroke="${shade(49)}" stroke-width="6"><ellipse cx="244" cy="340" rx="168" ry="67"/><ellipse cx="244" cy="340" rx="116" ry="121"/></g><circle cx="244" cy="340" r="58" fill="${shade(36)}"/><circle cx="370" cy="269" r="14" fill="${shade(65)}"/>`,
  Lattice: (shade) => `<defs><pattern id="weave" width="48" height="48" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><path d="M0 10h48M10 0v48" stroke="${shade(27)}" stroke-width="4" opacity=".65"/></pattern></defs><rect x="36" y="54" width="416" height="572" rx="36" fill="url(#weave)"/>`,
};

const borderDelta: Record<PatternId, number> = {
  Panel: 25, Slash: 48, Waves: 48, Dunes: 44, Facets: 39, Orbit: 60, Lattice: 48,
};

function colorShades(color: string): Shade {
  const rgb = Number.parseInt(color.slice(1), 16);
  const r = (rgb >> 16) / 255;
  const g = ((rgb >> 8) & 255) / 255;
  const b = (rgb & 255) / 255;
  const high = Math.max(r, g, b);
  const low = Math.min(r, g, b);
  const range = high - low;
  const lightness = (high + low) / 2;
  const saturation = range === 0 ? 0 : range / (1 - Math.abs(2 * lightness - 1));
  const hue = range === 0 ? 0 : high === r ? (g - b) / range
    : high === g ? 2 + (b - r) / range : 4 + (r - g) / range;

  return (delta) => {
    const offset = lightness >= 0.5 ? -delta : delta;
    const light = Math.max(0, Math.min(100, lightness * 100 + offset));
    return `hsl(${Math.round(hue * 60)}, ${Math.round(saturation * 100)}%, ${Math.round(light)}%)`;
  };
}

export function sleeveSvg(pattern: unknown, color: unknown): string | undefined {
  const field = normalizeSleeveColor(color);
  if (!field || !isSleevePattern(pattern)) return undefined;
  const shade = colorShades(field);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680" viewBox="0 0 488 680">
  <rect width="488" height="680" rx="36" fill="#101319"/>
  <rect x="12" y="12" width="464" height="656" rx="30" fill="${field}"/>
  ${artwork[pattern](shade)}
  <rect x="36" y="54" width="416" height="572" rx="24" fill="none" stroke="${shade(borderDelta[pattern])}" stroke-width="4"/>
</svg>`;
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}
