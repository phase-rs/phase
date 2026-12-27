import { DRAFT_WORKSPACE_PREFERENCES_KEY } from "../../../constants/storage";
import type { CardPreviewMode } from "../../../stores/preferencesStore";
import { DRAFT_WORKSPACE_COLUMN_MAX, DRAFT_WORKSPACE_COLUMN_MIN } from "./types";

export { DRAFT_WORKSPACE_COLUMN_MAX, DRAFT_WORKSPACE_COLUMN_MIN };

export const DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION = 5 as const;
export const DRAFT_WORKSPACE_BOARD_BREAKPOINT_PX = 1024;
/**
 * Sized for the desktop draft: a 15-card booster shows whole in two rows, with
 * the Pool board still in view beneath it. `draftPickBoard.spec.ts` measures it
 * at the common window sizes.
 */
export const DRAFT_WORKSPACE_PACK_SCALE_DEFAULT = 0.85;
/** The default before schema v5, which showed four cards to a row at 1440px. */
const LEGACY_PACK_SCALE_DEFAULT = 1.65;
export const DRAFT_WORKSPACE_PACK_SCALE_MIN = 0.4;
export const DRAFT_WORKSPACE_PACK_SCALE_MAX = 2.9;
export const DRAFT_WORKSPACE_PACK_SCALE_STEP = 0.01;
/**
 * Pile card scale for a shared-stack draft, on the same axis and the same base
 * width as `packScale` but stored separately.
 *
 * A separate number rather than a reuse, because the two surfaces show
 * different things at once: a pack is a grid of up to fifteen cards, while a
 * Winston pile column is one pile's face-down remainder with its revealed run
 * stacked under it, one such column per published pile. A player who has tuned
 * one has said nothing about the other, and a shared value would move a setting
 * they never touched the first time they draft the other format.
 *
 * The two defaults are tuned independently and neither is computed from the
 * other, which is the whole point of the separate declaration.
 */
export const DRAFT_WORKSPACE_PILE_SCALE_DEFAULT = 1.35;
export const DRAFT_WORKSPACE_PILE_SCALE_MIN = 0.4;
export const DRAFT_WORKSPACE_PILE_SCALE_MAX = 2.9;
export const DRAFT_WORKSPACE_PILE_SCALE_STEP = 0.01;
export const DRAFT_PACK_CARD_BASE_WIDTH_PX = 146;
/** The between-games editor's collapsed Pool column. No pack shares its screen, so it keeps larger cards. */
export const DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX
  = DRAFT_PACK_CARD_BASE_WIDTH_PX * 1.65;

export type DraftWorkspaceView = "board" | "compact";
export type ResponsiveDraftLayout =
  | "phone-portrait"
  | "phone-landscape"
  | "tablet-portrait"
  | "tablet-landscape"
  | "desktop";
export type DraftBoardSort = "cmc" | "color" | "rarity" | "type";
/** The secondary key that orders cards inside their group; "none" keeps the layout's own order. */
export type DraftBoardOrder = DraftBoardSort | "name" | "none";
export type DraftBoardOrdering = Pick<DraftBoardPreferences, "sort" | "order">;

export const DEFAULT_BOARD_ORDERING = { sort: "color", order: "cmc" } as const satisfies DraftBoardOrdering;

/**
 * The grouping and order a board can show: a pool without rarity groups (Cube)
 * falls back to the default on either axis, and the two axes never share a key.
 */
export function resolveBoardOrdering(
  ordering: DraftBoardOrdering,
  hasRarity: boolean,
): DraftBoardOrdering {
  const sort = !hasRarity && ordering.sort === "rarity" ? DEFAULT_BOARD_ORDERING.sort : ordering.sort;
  const order = !hasRarity && ordering.order === "rarity" ? DEFAULT_BOARD_ORDERING.order : ordering.order;
  return { sort, order: sort === order ? (sort === "cmc" ? "color" : "cmc") : order };
}

export type DraftBoardRows = "one" | "two";
/**
 * How the wide Limited deck builder arranges its two boards, in the order the
 * Layout control offers them. A per-viewer display choice; it never moves a card
 * between the Pool and the Deck (choosing Stacks arranges the Deck into them).
 * - rail: the Pool as the main board beside a narrow Deck rail.
 * - boards: the Deck across the full width above a smaller, collapsible Pool.
 * - columns: the Pool as one scrolling row of cards above the full-width Deck.
 * - stacks: the Deck as mana-value stacks in two rows, creatures above the
 *   other spells, beside a rail with its lands, curve and Submit, over a
 *   collapsible tray of Pool cards.
 * - list: the Pool board as the main area beside the Deck as a text list.
 * - inspector: the Pool's filters down the left, the Pool board in the middle,
 *   and on the right the hovered or focused card above the Deck's text list.
 */
export const DRAFT_BUILDER_LAYOUTS = ["rail", "boards", "columns", "stacks", "list", "inspector"] as const;
export type DraftBuilderLayout = typeof DRAFT_BUILDER_LAYOUTS[number];
/**
 * How the phone builder shows its two zones: the Pool and Deck tabs, or the
 * Pool as a card grid under a Deck drawer. Its own per-viewer choice, apart
 * from the wide builder's layout.
 */
export const DRAFT_PHONE_BUILDER_LAYOUTS = ["tabs", "drawer"] as const;
export type DraftPhoneBuilderLayout = typeof DRAFT_PHONE_BUILDER_LAYOUTS[number];
export type DraftCardPreviewMode = "none" | CardPreviewMode;

export interface DraftBoardPreferences {
  sort: DraftBoardSort;
  order: DraftBoardOrder;
  columnCount: number;
  rows: DraftBoardRows;
  showHeaders: boolean;
}

export interface DraftPhoneDeckVisualColumnCaps {
  portrait: number;
  landscape: number;
}

export interface DraftTabletDeckVisualColumnCaps {
  portrait: number;
  landscape: number;
}

export interface DraftWorkspacePreferences {
  schemaVersion: typeof DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION;
  explicitView: DraftWorkspaceView | null;
  cardPreviewMode: DraftCardPreviewMode;
  packScale: number;
  /** Shared-stack pile card scale. See `DRAFT_WORKSPACE_PILE_SCALE_DEFAULT`. */
  pileScale: number;
  sideboardCollapsed: boolean | null;
  builderPhoneSideboardCollapsed: boolean;
  phoneDeckVisualColumnCaps: DraftPhoneDeckVisualColumnCaps;
  tabletDeckVisualColumnCaps: DraftTabletDeckVisualColumnCaps;
  builderLayout: DraftBuilderLayout;
  phoneBuilderLayout: DraftPhoneBuilderLayout;
  deck: DraftBoardPreferences;
  sideboard: DraftBoardPreferences;
}

const DECK_DEFAULTS: Readonly<DraftBoardPreferences> = {
  ...DEFAULT_BOARD_ORDERING,
  columnCount: 7,
  rows: "one",
  showHeaders: true,
};

const SIDEBOARD_DEFAULTS: Readonly<DraftBoardPreferences> = {
  ...DEFAULT_BOARD_ORDERING,
  columnCount: 6,
  rows: "one",
  showHeaders: true,
};

const PHONE_DECK_VISUAL_COLUMN_CAPS_DEFAULTS: Readonly<DraftPhoneDeckVisualColumnCaps> = {
  portrait: 3,
  landscape: 5,
};

const TABLET_DECK_VISUAL_COLUMN_CAPS_DEFAULTS: Readonly<DraftTabletDeckVisualColumnCaps> = {
  portrait: 3,
  landscape: 5,
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isDraftWorkspaceView(value: unknown): value is DraftWorkspaceView {
  return value === "board" || value === "compact";
}

/**
 * The builder layout half of the repair, and like `pileScale` it did not move
 * the schema version: a blob written before the field existed, or holding any
 * other value, gets today's default Deck rail.
 */
function repairDraftBuilderLayout(value: unknown): DraftBuilderLayout {
  return DRAFT_BUILDER_LAYOUTS.find((layout) => layout === value) ?? "rail";
}

/** The phone layout's repair: like the wide one, no schema move, Tabs unless Drawer was saved. */
function repairDraftPhoneBuilderLayout(value: unknown): DraftPhoneBuilderLayout {
  return DRAFT_PHONE_BUILDER_LAYOUTS.find((layout) => layout === value) ?? "tabs";
}

function isDraftCardPreviewMode(value: unknown): value is DraftCardPreviewMode {
  return value === "none" || value === "follow" || value === "side" || value === "shift";
}

function isDraftBoardSort(value: unknown): value is DraftBoardSort {
  return value === "cmc" || value === "color" || value === "rarity" || value === "type";
}

function isDraftBoardOrder(value: unknown): value is DraftBoardOrder {
  return isDraftBoardSort(value) || value === "name" || value === "none";
}

function isDraftBoardRows(value: unknown): value is DraftBoardRows {
  return value === "one" || value === "two";
}

function clampColumnCount(value: unknown, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value) || !Number.isInteger(value)) {
    return fallback;
  }
  return Math.min(DRAFT_WORKSPACE_COLUMN_MAX, Math.max(DRAFT_WORKSPACE_COLUMN_MIN, value));
}

export function repairDraftWorkspacePackScale(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return DRAFT_WORKSPACE_PACK_SCALE_DEFAULT;
  }
  const hundredths = Math.round(value * 100);
  return Math.min(
    DRAFT_WORKSPACE_PACK_SCALE_MAX * 100,
    Math.max(DRAFT_WORKSPACE_PACK_SCALE_MIN * 100, hundredths),
  ) / 100;
}

/**
 * The pack scale saved before schema v5. Every save wrote the whole blob, so a
 * player who never touched the slider has the old default stored; it reads as
 * today's default. Any other value is the player's own and stays.
 */
function repairLegacyPackScale(value: unknown): number {
  const scale = repairDraftWorkspacePackScale(value);
  return scale === LEGACY_PACK_SCALE_DEFAULT ? DRAFT_WORKSPACE_PACK_SCALE_DEFAULT : scale;
}

/**
 * The pile-scale half of the same repair, and the reason the schema version did
 * NOT move for this field: every stored-shape branch below runs this, and it is
 * total — a preferences blob written before `pileScale` existed has `undefined`
 * here and gets the default, which is exactly the migration the field needs.
 */
export function repairDraftWorkspacePileScale(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return DRAFT_WORKSPACE_PILE_SCALE_DEFAULT;
  }
  const hundredths = Math.round(value * 100);
  return Math.min(
    DRAFT_WORKSPACE_PILE_SCALE_MAX * 100,
    Math.max(DRAFT_WORKSPACE_PILE_SCALE_MIN * 100, hundredths),
  ) / 100;
}

/**
 * Repairs one board's settings. A board saved before schema v4 (`legacy`) had
 * no secondary order and grouped by mana value by default: it keeps its
 * grouping and gets the default order that differs from it.
 */
function repairBoardPreferences(
  value: unknown,
  defaults: Readonly<DraftBoardPreferences>,
  legacy: boolean,
): DraftBoardPreferences {
  if (!isRecord(value)) return legacy ? { ...defaults, sort: "cmc", order: "color" } : { ...defaults };
  const sort = isDraftBoardSort(value.sort) ? value.sort : legacy ? "cmc" : defaults.sort;
  const order = !legacy && isDraftBoardOrder(value.order)
    ? value.order
    : sort === "cmc" ? "color" : "cmc";
  return {
    ...resolveBoardOrdering({ sort, order }, true),
    columnCount: clampColumnCount(value.columnCount, defaults.columnCount),
    rows: isDraftBoardRows(value.rows) ? value.rows : defaults.rows,
    showHeaders: typeof value.showHeaders === "boolean" ? value.showHeaders : defaults.showHeaders,
  };
}

function repairPhoneDeckVisualColumnCaps(value: unknown): DraftPhoneDeckVisualColumnCaps {
  if (!isRecord(value)) return { ...PHONE_DECK_VISUAL_COLUMN_CAPS_DEFAULTS };
  return {
    portrait: clampPhoneDeckVisualColumnCap(value.portrait, PHONE_DECK_VISUAL_COLUMN_CAPS_DEFAULTS.portrait),
    landscape: clampPhoneDeckVisualColumnCap(value.landscape, PHONE_DECK_VISUAL_COLUMN_CAPS_DEFAULTS.landscape),
  };
}

function clampPhoneDeckVisualColumnCap(value: unknown, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value) || !Number.isInteger(value)) {
    return fallback;
  }
  return Math.min(10, Math.max(1, value));
}

function repairTabletDeckVisualColumnCaps(value: unknown): DraftTabletDeckVisualColumnCaps {
  if (!isRecord(value)) return { ...TABLET_DECK_VISUAL_COLUMN_CAPS_DEFAULTS };
  return {
    portrait: clampTabletDeckVisualColumnCap(value.portrait, TABLET_DECK_VISUAL_COLUMN_CAPS_DEFAULTS.portrait),
    landscape: clampTabletDeckVisualColumnCap(value.landscape, TABLET_DECK_VISUAL_COLUMN_CAPS_DEFAULTS.landscape),
  };
}

function clampTabletDeckVisualColumnCap(value: unknown, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value) || !Number.isInteger(value)) {
    return fallback;
  }
  return Math.min(10, Math.max(1, value));
}

function repairSchemaV1Preferences(value: Record<string, unknown>): DraftWorkspacePreferences {
  return {
    schemaVersion: DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION,
    explicitView: value.explicitView === null || isDraftWorkspaceView(value.explicitView)
      ? value.explicitView
      : null,
    cardPreviewMode: isDraftCardPreviewMode(value.cardPreviewMode) ? value.cardPreviewMode : "none",
    packScale: repairLegacyPackScale(value.packScale),
    pileScale: repairDraftWorkspacePileScale(value.pileScale),
    sideboardCollapsed: value.sideboardCollapsed === null || typeof value.sideboardCollapsed === "boolean"
      ? value.sideboardCollapsed
      : null,
    builderPhoneSideboardCollapsed: true,
    phoneDeckVisualColumnCaps: { ...PHONE_DECK_VISUAL_COLUMN_CAPS_DEFAULTS },
    tabletDeckVisualColumnCaps: { ...TABLET_DECK_VISUAL_COLUMN_CAPS_DEFAULTS },
    builderLayout: repairDraftBuilderLayout(value.builderLayout),
    phoneBuilderLayout: repairDraftPhoneBuilderLayout(value.phoneBuilderLayout),
    deck: repairBoardPreferences(value.deck, DECK_DEFAULTS, true),
    sideboard: repairBoardPreferences(value.sideboard, SIDEBOARD_DEFAULTS, true),
  };
}

export function createDefaultDraftWorkspacePreferences(): DraftWorkspacePreferences {
  return {
    schemaVersion: DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION,
    explicitView: null,
    cardPreviewMode: "none",
    packScale: DRAFT_WORKSPACE_PACK_SCALE_DEFAULT,
    pileScale: DRAFT_WORKSPACE_PILE_SCALE_DEFAULT,
    sideboardCollapsed: null,
    builderPhoneSideboardCollapsed: true,
    phoneDeckVisualColumnCaps: { ...PHONE_DECK_VISUAL_COLUMN_CAPS_DEFAULTS },
    tabletDeckVisualColumnCaps: { ...TABLET_DECK_VISUAL_COLUMN_CAPS_DEFAULTS },
    builderLayout: "rail",
    phoneBuilderLayout: "tabs",
    deck: { ...DECK_DEFAULTS },
    sideboard: { ...SIDEBOARD_DEFAULTS },
  };
}

export function repairDraftWorkspacePreferences(value: unknown): DraftWorkspacePreferences {
  if (!isRecord(value)) {
    return createDefaultDraftWorkspacePreferences();
  }
  if (value.schemaVersion === 1) return repairSchemaV1Preferences(value);
  if (value.schemaVersion === 2) {
    const phoneDeckVisualColumnCaps = repairPhoneDeckVisualColumnCaps(value.phoneDeckVisualColumnCaps);
    return {
      schemaVersion: DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION,
      explicitView: value.explicitView === null || isDraftWorkspaceView(value.explicitView)
        ? value.explicitView
        : null,
      cardPreviewMode: isDraftCardPreviewMode(value.cardPreviewMode) ? value.cardPreviewMode : "none",
      packScale: repairLegacyPackScale(value.packScale),
      pileScale: repairDraftWorkspacePileScale(value.pileScale),
      sideboardCollapsed: value.sideboardCollapsed === null || typeof value.sideboardCollapsed === "boolean"
        ? value.sideboardCollapsed
        : null,
      builderPhoneSideboardCollapsed: typeof value.builderPhoneSideboardCollapsed === "boolean"
        ? value.builderPhoneSideboardCollapsed
        : true,
      phoneDeckVisualColumnCaps,
      tabletDeckVisualColumnCaps: { ...phoneDeckVisualColumnCaps },
      builderLayout: repairDraftBuilderLayout(value.builderLayout),
      phoneBuilderLayout: repairDraftPhoneBuilderLayout(value.phoneBuilderLayout),
      deck: repairBoardPreferences(value.deck, DECK_DEFAULTS, true),
      sideboard: repairBoardPreferences(value.sideboard, SIDEBOARD_DEFAULTS, true),
    };
  }
  // Schema v3 has the current shape without the boards' secondary order; v4 has
  // the current shape with the old default pack scale.
  if (
    value.schemaVersion !== 3
    && value.schemaVersion !== 4
    && value.schemaVersion !== DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION
  ) {
    return createDefaultDraftWorkspacePreferences();
  }
  const legacyBoards = value.schemaVersion === 3;

  return {
    schemaVersion: DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION,
    explicitView: value.explicitView === null || isDraftWorkspaceView(value.explicitView)
      ? value.explicitView
      : null,
    cardPreviewMode: isDraftCardPreviewMode(value.cardPreviewMode) ? value.cardPreviewMode : "none",
    packScale: value.schemaVersion === DRAFT_WORKSPACE_PREFERENCES_SCHEMA_VERSION
      ? repairDraftWorkspacePackScale(value.packScale)
      : repairLegacyPackScale(value.packScale),
    pileScale: repairDraftWorkspacePileScale(value.pileScale),
    sideboardCollapsed: value.sideboardCollapsed === null || typeof value.sideboardCollapsed === "boolean"
      ? value.sideboardCollapsed
      : null,
    builderPhoneSideboardCollapsed: typeof value.builderPhoneSideboardCollapsed === "boolean"
      ? value.builderPhoneSideboardCollapsed
      : true,
    phoneDeckVisualColumnCaps: repairPhoneDeckVisualColumnCaps(value.phoneDeckVisualColumnCaps),
    tabletDeckVisualColumnCaps: repairTabletDeckVisualColumnCaps(value.tabletDeckVisualColumnCaps),
    builderLayout: repairDraftBuilderLayout(value.builderLayout),
    phoneBuilderLayout: repairDraftPhoneBuilderLayout(value.phoneBuilderLayout),
    deck: repairBoardPreferences(value.deck, DECK_DEFAULTS, legacyBoards),
    sideboard: repairBoardPreferences(value.sideboard, SIDEBOARD_DEFAULTS, legacyBoards),
  };
}

// A failed write must not undo this session's choices on the next edit or mount.
let unsavedPreferences: DraftWorkspacePreferences | undefined;

export function loadDraftWorkspacePreferences(): DraftWorkspacePreferences {
  if (unsavedPreferences) return unsavedPreferences;
  try {
    const raw = localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY);
    return raw === null
      ? createDefaultDraftWorkspacePreferences()
      : repairDraftWorkspacePreferences(JSON.parse(raw));
  } catch {
    return createDefaultDraftWorkspacePreferences();
  }
}

export function saveDraftWorkspacePreferences(
  value: DraftWorkspacePreferences,
): "saved" | "storage-unavailable" {
  const next = repairDraftWorkspacePreferences(value);
  try {
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify(next));
    unsavedPreferences = undefined;
    return "saved";
  } catch {
    unsavedPreferences = next;
    return "storage-unavailable";
  }
}

/** The builder's two layout choices, which the Settings popup also offers. */
export type DraftBuilderLayoutChoices = Pick<DraftWorkspacePreferences, "builderLayout" | "phoneBuilderLayout">;

const builderLayoutListeners = new Set<(choices: DraftBuilderLayoutChoices) => void>();

/**
 * Saves layout choices made outside the builder (the Settings popup's Deck
 * builder section) into the same stored preferences the builder reads, and
 * tells every mounted workspace, so its owner adopts them instead of later
 * saving its older copy over them. Returns null for a session-only change.
 */
export function saveDraftBuilderLayoutChoices(patch: Partial<DraftBuilderLayoutChoices>): DraftBuilderLayoutChoices | null {
  const next = repairDraftWorkspacePreferences({ ...loadDraftWorkspacePreferences(), ...patch });
  const result = saveDraftWorkspacePreferences(next);
  const choices = { builderLayout: next.builderLayout, phoneBuilderLayout: next.phoneBuilderLayout };
  for (const listener of builderLayoutListeners) listener(choices);
  return result === "saved" ? choices : null;
}

/**
 * `current` with `next`'s builder layout choices: what an owner whose drafting
 * interaction is locked still adopts. They move no card and the Settings popup
 * has already saved them, so a lock that defers every other preference never
 * drops these, and the owner never later saves its older copy over them.
 */
export function withBuilderLayoutChoices(
  current: DraftWorkspacePreferences,
  next: DraftBuilderLayoutChoices,
): DraftWorkspacePreferences {
  return current.builderLayout === next.builderLayout && current.phoneBuilderLayout === next.phoneBuilderLayout
    ? current
    : { ...current, builderLayout: next.builderLayout, phoneBuilderLayout: next.phoneBuilderLayout };
}

/**
 * Whether two preference sets arrange cards alike on both boards. Everything
 * else in them -- a collapsed Pool, headers, scales, the builder layout -- only
 * changes how the same arrangement is shown.
 */
export function sameBoardArrangement(left: DraftWorkspacePreferences, right: DraftWorkspacePreferences): boolean {
  return left === right || (["deck", "sideboard"] as const).every((zone) => (
    left[zone].sort === right[zone].sort
    && left[zone].order === right[zone].order
    && left[zone].columnCount === right[zone].columnCount
    && left[zone].rows === right[zone].rows
  ));
}

/** Hears layout choices saved by `saveDraftBuilderLayoutChoices`; returns the unsubscribe. */
export function subscribeDraftBuilderLayoutChoices(listener: (choices: DraftBuilderLayoutChoices) => void): () => void {
  builderLayoutListeners.add(listener);
  return () => { builderLayoutListeners.delete(listener); };
}

/**
 * The deck board geometry the mounted draft page is currently showing.
 *
 * Read by the stores' arriving-card placement, which has to know which columns
 * the board means but has no access to page state. It lives here rather than in
 * either store because it is a PRESENTATION preference — the same thing
 * `loadDraftWorkspacePreferences` reads and `saveDraftWorkspacePreferences`
 * writes — and because both `draftStore` and `multiplayerDraftStore` need it:
 * a copy per store would be two same-named exports a caller could import from
 * the wrong module.
 *
 * Module state rather than store state: no view publishes it, and it is absent
 * from the persisted `QuickDraftSnapshotInput`.
 *
 * Seeded from the player's STORED preferences rather than the module defaults,
 * so an install that lands before the page has published anything still places
 * against the columns the player chose. Pinned by
 * `draftStore.workspace.test.ts::places_an_install_before_any_publish_against_the_stored_preferences`,
 * which seeds `localStorage`, re-imports the store into a fresh module registry
 * and drives a `startDraft` install with no publish in front of it; making this
 * initializer `{ ...SIDEBOARD_DEFAULTS }` reds it with `expected 5 to be 2`.
 *
 * One page is mounted at a time — `/draft/quick` and `/draft-pod` are separate
 * routes — so the solo and pod pages never contend. The publishers are
 * `DraftPage`'s `handleWorkspacePreferencesChange` and the DRAFTING screen's
 * `handlePreferencesChange` in `DraftPodPage`, each with a mount effect
 * alongside it. `DraftPodPage` has two further same-named handlers, on the
 * intergame screen and in `PodDeckBuilder`, which save without publishing:
 * neither screen receives pool arrivals, and the drafting screen's mount effect
 * re-reads `localStorage` on the way back in.
 */
let arrivingCardBoardPreferences: DraftBoardPreferences =
  loadDraftWorkspacePreferences().sideboard;

/** Publish the Pool geometry for hint-less arrivals. */
export function setArrivingCardBoardPreferences(preferences: DraftBoardPreferences): void {
  arrivingCardBoardPreferences = preferences;
}

/** The value last published by the mounted draft page. */
export function getArrivingCardBoardPreferences(): DraftBoardPreferences {
  return arrivingCardBoardPreferences;
}

export function resolveDraftWorkspaceView(
  explicitView: DraftWorkspaceView | null,
  viewportWidth: number,
  responsiveLayout?: ResponsiveDraftLayout,
): DraftWorkspaceView {
  if (responsiveLayout === "desktop") return "board";
  if (explicitView !== null) return explicitView;
  if (responsiveLayout !== undefined) return "compact";
  return viewportWidth >= DRAFT_WORKSPACE_BOARD_BREAKPOINT_PX ? "board" : "compact";
}

export function getResponsiveDraftLayout(
  viewportWidth: number,
  viewportHeight: number,
): ResponsiveDraftLayout {
  if (viewportWidth >= 1200) return "desktop";
  if (viewportWidth > viewportHeight && viewportHeight < 600) return "phone-landscape";
  if (viewportWidth < 640) return "phone-portrait";
  if (viewportWidth < 900) {
    return viewportWidth > viewportHeight ? "phone-landscape" : "tablet-portrait";
  }
  return viewportWidth > viewportHeight ? "tablet-landscape" : "tablet-portrait";
}

/**
 * Whether the builder offers its layouts: the wide builder (desktop and tablet
 * landscape) over a pool the player can change. Phones keep their tabs, tablet
 * portrait its Deck bar, and the between-games editor its own layout.
 */
export function draftBuilderLayoutsOffered(responsiveLayout: ResponsiveDraftLayout, editablePool: boolean): boolean {
  return editablePool && (responsiveLayout === "desktop" || responsiveLayout === "tablet-landscape");
}

/** The layout the builder shows: the saved choice where it offers layouts, the Deck rail elsewhere. */
export function resolveDraftBuilderLayout(
  saved: DraftBuilderLayout,
  responsiveLayout: ResponsiveDraftLayout,
  editablePool: boolean,
): DraftBuilderLayout {
  return draftBuilderLayoutsOffered(responsiveLayout, editablePool) ? saved : "rail";
}

/** The phone layout the builder shows: the saved choice on a phone over a pool the player can change. */
export function resolveDraftPhoneBuilderLayout(
  saved: DraftPhoneBuilderLayout,
  responsiveLayout: ResponsiveDraftLayout,
  editablePool: boolean,
): DraftPhoneBuilderLayout {
  return editablePool && (responsiveLayout === "phone-portrait" || responsiveLayout === "phone-landscape")
    ? saved
    : "tabs";
}

export function resolveDraftWorkspaceVisualColumnCap(
  responsiveLayout: ResponsiveDraftLayout,
  responsiveContext: "draft" | "builder",
  phoneDeckVisualColumnCaps: DraftPhoneDeckVisualColumnCaps,
  tabletDeckVisualColumnCaps: DraftTabletDeckVisualColumnCaps,
): number | undefined {
  if (responsiveLayout === "phone-portrait") {
    return phoneDeckVisualColumnCaps.portrait;
  }
  if (responsiveLayout === "phone-landscape") {
    return phoneDeckVisualColumnCaps.landscape;
  }
  if (responsiveLayout === "tablet-portrait") {
    return responsiveContext === "builder"
      ? tabletDeckVisualColumnCaps.portrait
      : phoneDeckVisualColumnCaps.portrait;
  }
  if (responsiveLayout === "tablet-landscape") {
    return responsiveContext === "builder"
      ? tabletDeckVisualColumnCaps.landscape
      : phoneDeckVisualColumnCaps.landscape;
  }
  return undefined;
}

export function resolveDraftWorkspaceSideboardCollapsed(
  explicitValue: boolean | null,
  _viewportWidth: number,
  responsiveLayout?: ResponsiveDraftLayout,
  responsiveContext: "draft" | "builder" = "draft",
  builderPhoneSideboardCollapsed = true,
): boolean {
  if (responsiveContext === "builder" && (responsiveLayout === "phone-portrait" || responsiveLayout === "phone-landscape")) {
    return builderPhoneSideboardCollapsed;
  }
  // Picks rest in the Pool, so a compact draft opens with it shown. The desktop
  // draft never collapses it: there the Pool is the main board.
  if (responsiveContext === "draft" && responsiveLayout !== undefined && responsiveLayout !== "desktop") {
    return explicitValue ?? false;
  }
  if (responsiveLayout === "tablet-portrait" || responsiveLayout === "tablet-landscape") {
    return explicitValue ?? true;
  }
  if (responsiveLayout !== undefined && responsiveLayout !== "desktop") return true;
  if (explicitValue !== null) return explicitValue;
  return true;
}
