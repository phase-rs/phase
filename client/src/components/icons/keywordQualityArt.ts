export const KEYWORD_QUALITY_BASE_SHAPES = {
  Protection: "M3 3Q8 4 12 1Q16 4 21 3V11Q21 18 12 23Q3 18 3 11Z",
  HexproofFrom: "M12 1L21 6V16L12 23L3 16V6Z",
} as const;

export type KeywordQualityShape = keyof typeof KEYWORD_QUALITY_BASE_SHAPES;

export interface KeywordQualityArt {
  readonly path: string;
  readonly disc?: string;
  readonly evenOdd?: boolean;
  readonly scale?: number;
}

export const KEYWORD_QUALITY_ART = {
  White: { path: "M12 4.2L13.5 7.8L10.5 7.8L12 4.2Z M12 18.4L10.5 14.8L13.5 14.8L12 18.4Z M5 11.3L8.2 9.9L8.2 12.7L5 11.3Z M19 11.3L15.8 12.7L15.8 9.9L19 11.3Z M6.4 5.7L10.5 7.9L8.6 9.8L6.4 5.7Z M17.6 5.7L15.4 9.8L13.5 7.9L17.6 5.7Z M6.4 16.9L8.6 12.8L10.5 14.7L6.4 16.9Z M17.6 16.9L13.5 14.7L15.4 12.8L17.6 16.9Z", disc: "M12 15.1A3.8 3.8 0 1 1 12 7.5A3.8 3.8 0 1 1 12 15.1Z" },
  Blue: { path: "M12 4.2C9.2 7.8 5 10.6 5 13.3A7 5.1 0 0 0 19 13.3C19 10.6 14.8 7.8 12 4.2Z" },
  Black: { path: "M12 4.2C7.2 4.2 5 7.6 5 11.2C5 13.4 6.2 15 8 15.8V18.4H10.2V16.6H11V18.4H13V16.6H13.8V18.4H16V15.8C17.8 15 19 13.4 19 11.2C19 7.6 16.8 4.2 12 4.2ZM9.3 8.55A1.85 2.25 0 1 0 9.3 13.05A1.85 2.25 0 1 0 9.3 8.55ZM14.7 8.55A1.85 2.25 0 1 0 14.7 13.05A1.85 2.25 0 1 0 14.7 8.55ZM12 12.8L13.4 15H10.6Z", evenOdd: true },
  Red: { path: "M12 4.2C13 6.4 14 7.5 14.8 9.8C15.5 8.6 16.1 7.8 16.6 7C17.8 9.8 19 13 18.2 15.6C17.4 17.5 15.3 18.4 12 18.4C8.8 18.4 6.5 17.2 5.8 15.2C5 12.5 5.8 9.8 6.9 7.8C7.3 8.8 7.9 9.6 8.6 10.3C9.2 8 10.4 6.2 12 4.2Z" },
  Green: { path: "M12 4.2L16.6 9H15.1L18.6 12.6H16.6L18.3 15.2H13.2V18.4H10.8V15.2H5.7L7.4 12.6H5.4L8.9 9H7.4Z" },
  Multicolored: { path: "M8.8 4.2L11.4 7.6L8.8 11L6.2 7.6L8.8 4.2Z M15.2 4.2L17.8 7.6L15.2 11L12.6 7.6L15.2 4.2Z M8.8 11.6L11.4 15L8.8 18.4L6.2 15L8.8 11.6Z M15.2 11.6L17.8 15L15.2 18.4L12.6 15L15.2 11.6Z" },
  Everything: { path: "M12 4.2L13 9L17.1 6.2L14.3 10.3L19 11.3L14.3 12.3L17.1 16.4L13 13.6L12 18.4L11 13.6L6.9 16.4L9.7 12.3L5 11.3L9.7 10.3L6.9 6.2L11 9Z" },
  ChosenColor: { path: "M18.06 14.8A7 7 0 1 1 18.06 7.8L15.12 9.5A3.6 3.6 0 1 0 15.12 13.1L18.06 14.8Z M18.84 7.35L18.29 11.59L14.34 9.95L18.84 7.35Z" },
  ChosenCardType: { path: "M8.7 4.5H15.3Q15.6 4.5 15.6 4.9V17.9Q15.6 18.3 15.2 18.3H8.8Q8.4 18.3 8.4 17.9V4.9Q8.4 4.5 8.7 4.5ZM9.4 11.4L10.6 12.6L13.6 9.2L14.7 10.2L10.7 14.8L8.5 12.6Z", evenOdd: true },
  ChosenPlayer: { path: "M10.8 4.2C12.4 4.2 13.5 5.7 13.5 7.4C13.5 9.1 12.4 10.6 10.8 10.6C9.2 10.6 8.1 9.1 8.1 7.4C8.1 5.7 9.2 4.2 10.8 4.2Z M7.9 18.4C7.9 15.2 8.9 12.8 10.8 12.3C12.7 12.8 13.7 15.2 13.7 18.4L7.9 18.4Z M16.5 5.8L17.1 7.4L18.7 8L17.1 8.6L16.5 10.2L15.9 8.6L14.3 8L15.9 7.4L16.5 5.8Z", scale: 0.99 },
  FromPlayer: { path: "M12 4.2A3.2 3.2 0 1 1 12 10.6A3.2 3.2 0 1 1 12 4.2Z M8 18.4C8 15 9.6 12.4 12 12.3C14.4 12.4 16 15 16 18.4L8 18.4Z", scale: 0.99 },
  EachColor: { path: "M8.8 4.2A2.4 2.4 0 1 1 8.8 9A2.4 2.4 0 1 1 8.8 4.2Z M15.2 4.2A2.4 2.4 0 1 1 15.2 9A2.4 2.4 0 1 1 15.2 4.2Z M12 8.9A2.4 2.4 0 1 1 12 13.7A2.4 2.4 0 1 1 12 8.9Z M8.8 13.4A2.4 2.4 0 1 1 8.8 18.2A2.4 2.4 0 1 1 8.8 13.4Z M15.2 13.4A2.4 2.4 0 1 1 15.2 18.2A2.4 2.4 0 1 1 15.2 13.4Z", scale: 0.96 },
  Colorless: { path: "M12 4.2L19 11.3L12 18.4L5 11.3ZM12 8.2L15.2 11.3L12 14.4L8.8 11.3Z", evenOdd: true },
  Artifact: { path: "M12 4.2L18.6 7.8L12 11.4L5.4 7.8L12 4.2Z M5.3 8.6L11.4 12.2L11.4 18.4L5.3 14.8L5.3 8.6Z M18.7 8.6L18.7 14.8L12.6 18.4L12.6 12.2L18.7 8.6Z" },
  Creature: { path: "M5.5 9.5L7.4 4.6Q8.2 4.0 9.2 5.2L12 6.4L14.8 5.2Q15.8 4.0 16.6 4.6L18.5 9.5Q19.5 12.2 18.3 14.6Q16.9 17.4 12 18.4Q7.1 17.4 5.7 14.6Q4.5 12.2 5.5 9.5ZM8.4 10.3L10.4 10.9V12.5L8.4 11.9ZM15.6 10.3L13.6 10.9V12.5L15.6 11.9ZM12 13.4L13.2 15.2H10.8Z", evenOdd: true, scale: 0.96 },
  Enchantment: { path: "M12 4.2L14 9L18.8 11.3L14 13.6L12 18.4L10 13.6L5.2 11.3L10 9Z" },
  Instant: { path: "M13.8 4.2L7.2 12H10.8L9.6 18.4L17.4 10.2H13.4Z" },
  Sorcery: { path: "M8.4 4.5H15.6V7.2H14.8V15.8H15.8V18.4H8.2V15.8H9.2V7.2H8.4Z" },
  Planeswalker: { path: "M12 4.2L17.8 7.6L16.2 9.8L18.8 11.2L14.2 14.4L13.2 18.4H10.8L9.8 14.4L5.2 11.2L7.8 9.8L6.2 7.6Z" },
  Land: { path: "M10.5 4.2L15.8 15L5 15L10.5 4.2Z M16.2 8.6L19 15L13.8 15L16.2 8.6Z M5.8 16.6L18.2 16.6L16.2 18.4L7.8 18.4L5.8 16.6Z", scale: 0.97 },
  Snow: { path: "M11.05 4.2L12.95 4.2L12.95 18.4L11.05 18.4L11.05 4.2Z M6.07 6.78L18.89 14.18L17.94 15.82L5.12 8.42L6.07 6.78Z M6.07 15.82L5.12 14.18L17.94 6.78L18.89 8.42L6.07 15.82Z" },
  CreatureType: { path: "M12 11.2C15.5 11.2 18 13.6 18 15.6C18 17.4 15.5 18.4 12 18.4C8.5 18.4 6 17.4 6 15.6C6 13.6 8.5 11.2 12 11.2Z M7.2 7.4A1.9 1.9 0 1 1 7.2 11.2A1.9 1.9 0 1 1 7.2 7.4Z M9.8 4.2A1.8 1.7 0 1 1 9.8 7.6A1.8 1.7 0 1 1 9.8 4.2Z M14.2 4.2A1.8 1.7 0 1 1 14.2 7.6A1.8 1.7 0 1 1 14.2 4.2Z M16.8 7.4A1.9 1.9 0 1 1 16.8 11.2A1.9 1.9 0 1 1 16.8 7.4Z" },
  Several: { path: "M12 4.5A2.5 2.5 0 1 1 12 9.5A2.5 2.5 0 1 1 12 4.5Z M8 11.9A2.5 2.5 0 1 1 8 16.9A2.5 2.5 0 1 1 8 11.9Z M16 11.9A2.5 2.5 0 1 1 16 16.9A2.5 2.5 0 1 1 16 11.9Z" },
} satisfies Record<string, KeywordQualityArt>;

export type KeywordQuality = keyof typeof KEYWORD_QUALITY_ART;

/** Scaling centre of the quality symbols on the 24-unit art grid (shield-friendly, above the box centre). */
export const KEYWORD_QUALITY_CENTER = { x: 12, y: 11.3 } as const;

/** Diamond-marker downscale for the quality outlines: the largest factor that keeps
 *  G = 0.5 CSS px of dark fill between the closest outline corner and the inner edge
 *  of the 2-unit gold stroke on the 22 px 1080p marker, including the shape's stroke. */
export interface KeywordQualityDiamondScale {
  readonly plain: number;
  readonly stroked?: number;
}

export const KEYWORD_QUALITY_DIAMOND_SCALE: Record<KeywordQualityShape, KeywordQualityDiamondScale> = {
  Protection: { plain: 0.76944, stroked: 0.70314 },
  HexproofFrom: { plain: 0.82948 },
};

/** Diamond scale for a quality shape and drawing variant. */
export function keywordQualityDiamondScale(shape: KeywordQualityShape, stroked: boolean): number {
  const scale = KEYWORD_QUALITY_DIAMOND_SCALE[shape];
  return stroked ? (scale.stroked ?? scale.plain) : scale.plain;
}

/** Symbols stay buoyant inside the shield; the symmetrical hexagon centres them on the box. */
export function keywordQualitySymbolOffset(shape: KeywordQualityShape, quality: KeywordQuality): { x: number; y: number } {
  return shape === "HexproofFrom" && quality !== "Several" ? { x: 0, y: 0.7 } : { x: 0, y: 0 };
}

export const KEYWORD_QUALITY_MANA_COLORS = {
  White: { fill: "#f8f6d8", ink: "#1a1718" },
  Blue: { fill: "#0e68ab", ink: "#ffffff" },
  Black: { fill: "#3a3536", ink: "#ffffff" },
  Red: { fill: "#d3202a", ink: "#ffffff" },
  Green: { fill: "#00733e", ink: "#ffffff" },
} as const;

/** Whether a quality drawing carries an outline stroke (monochrome or the dark Black palette). */
export function isKeywordQualityStroked(quality: KeywordQuality): boolean {
  return !(quality in KEYWORD_QUALITY_MANA_COLORS) || quality === "Black";
}
