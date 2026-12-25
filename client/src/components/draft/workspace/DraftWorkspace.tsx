import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type Ref,
} from "react";
import { useTranslation } from "react-i18next";
import { useLiveAnnouncement } from "./useLiveAnnouncement";

import type {
  DraftCardInstance,
  DraftWorkspaceDeckAnalysis,
  DraftPoolGroups,
  PackDistribution,
  PoolFilter,
  PoolFilterOptions,
  PoolGroupingKey,
  PoolListingProjection,
} from "../../../adapter/draft-adapter";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import {
  EMPTY_POOL_FILTER,
  fetchPoolFilterOptions,
  poolFilterActive,
  projectPoolListing,
} from "../../../viewmodel/limitedPoolFilter";
import { menuButtonClass } from "../../menu/buttonStyles";
import { MenuSelect } from "../../ui/MenuSelect";
import { SettingsIcon } from "../../icons/SettingsIcon";
import { PoolPanel } from "../PoolPanel";
import type { InspectedCardInfo } from "./CardInspector";
import { CardPoolBoard, type BoardMoveProps, type CrossZoneMove } from "./CardPoolBoard";
import { CompactSideboard } from "./CompactSideboard";
import { DeckTypeCounts } from "./DeckTypeCounts";
import { DraftPicksInlineCurve, DraftPicksSummary } from "./DraftPicksSummary";
import { LiftedDragCard } from "./LiftedDragCard";
import { PoolFilterChips, PoolFilters, PoolSearchInput } from "./PoolFilters";
import {
  orderingSource,
  SOURCE_ZONE,
  usePoolOrdering,
  type OrderingSource,
  type WorkspaceOrderingSnapshot,
} from "./usePoolOrdering";
import type {
  DraftWorkspaceDragController,
  DraftWorkspaceLiftedDrag,
  TargetResolution,
} from "./useDraftWorkspaceDrag";
import type { WorkspaceDropPlaceholderTarget, WorkspaceLiftedSource } from "./WorkspaceCard";
import {
  normalizeWorkspaceForBoardGeometry,
  projectionGrouping,
  resolveWorkspaceRow,
  type PoolSide,
} from "./workspacePlacement";
import type { DraftWorkspaceFilter, DraftWorkspaceState, DraftZone, WorkspaceEditBaseline } from "./types";
import type {
  DraftBoardPreferences,
  DraftBuilderLayout,
  DraftBuilderLayoutChoices,
  DraftWorkspacePreferences,
  DraftWorkspaceView,
  ResponsiveDraftLayout,
} from "./workspacePreferences";
import {
  DEFAULT_BOARD_ORDERING,
  DRAFT_BUILDER_LAYOUTS,
  DRAFT_PHONE_BUILDER_LAYOUTS,
  DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX,
  draftBuilderLayoutsOffered,
  resolveDraftBuilderLayout,
  resolveDraftPhoneBuilderLayout,
  resolveDraftWorkspaceSideboardCollapsed,
  resolveDraftWorkspaceVisualColumnCap,
  resolveDraftWorkspaceView,
  subscribeDraftBuilderLayoutChoices,
} from "./workspacePreferences";

/** The Boards layout's Pool shows smaller cards than the full-width Deck above it. */
const BOARDS_POOL_COLUMN_MAX_WIDTH_PX = 132;
/** The Columns layout's Pool row shows each card at this width. */
const COLUMNS_POOL_CARD_WIDTH_PX = 112;
/** The Stacks layout's Pool tray shows smaller cards still. */
const STACKS_POOL_CARD_WIDTH_PX = 80;
/**
 * The Stacks layout's Deck cards stop growing here, so two rows of a typical
 * Limited deck's stacks fit beside the rail and above the tray on one screen.
 */
const STACKS_DECK_COLUMN_MAX_WIDTH_PX = 100;
/** One Stacks column per engine mana-value group: 0 through 5, and 6+. */
const STACKS_DECK_COLUMN_COUNT = 7;

type VisualColumnCapOrientation = "portrait" | "landscape";
type VisualColumnCapPreferenceTarget = "phoneDeckVisualColumnCaps" | "tabletDeckVisualColumnCaps";

interface VisualColumnCapDescriptor {
  value: number;
  maximum: number;
  orientation: VisualColumnCapOrientation;
  target: VisualColumnCapPreferenceTarget;
}

/** Only render a projection for the requested copies, filter and grouping. */
function useListingProjection(
  listing: readonly DraftCardInstance[],
  filter: PoolFilter,
  enabled: boolean,
  distribution: PackDistribution | undefined,
  grouping: PoolGroupingKey = "color",
): PoolListingProjection | undefined | null {
  const key = JSON.stringify([distribution, grouping, listing.map((card) => [card.instance_id, card.name])]);
  const listingRef = useRef(listing);
  const [answer, setAnswer] = useState<{ key: string; filter: PoolFilter; projection: PoolListingProjection | null }>();
  useLayoutEffect(() => { listingRef.current = listing; });
  useLayoutEffect(() => {
    if (!enabled) return;
    let current = true;
    projectPoolListing(listingRef.current, { distribution, grouping, order: null, filter }).then((projection) => {
      if (current) setAnswer({ key, filter, projection });
    }).catch(() => {
      if (current) setAnswer({ key, filter, projection: null });
    });
    return () => { current = false; };
  }, [distribution, enabled, filter, grouping, key]);
  return answer?.key === key && answer.filter === filter ? answer.projection : undefined;
}

/**
 * The filter controls' options: the engine's lists delivered with the pool
 * groups. A view that predates those lists delivers them empty (a current view
 * always offers at least one type and one color bucket for a non-empty pool:
 * CR 205.2b and CR 105.2 classifications are total), so its color and type
 * options come from the engine's stateless path instead
 * (`pool_filter_options`), kept only for the pool that produced them.
 */
function usePoolFilterOptions(pool: readonly DraftCardInstance[], groups: DraftPoolGroups): PoolFilterOptions {
  const legacy = pool.length > 0 && groups.type_filter_options.length === 0 && groups.color_filter_options.length === 0;
  const [fetched, setFetched] = useState<{ pool: readonly DraftCardInstance[]; options: PoolFilterOptions }>();
  useEffect(() => {
    if (!legacy) return;
    let current = true;
    fetchPoolFilterOptions(pool).then((options) => {
      if (current) setFetched({ pool, options });
    }).catch(() => {});
    return () => { current = false; };
  }, [legacy, pool]);
  const delivered: PoolFilterOptions = {
    types: groups.type_filter_options,
    colors: groups.color_filter_options,
    rarities: groups.workspace_capabilities.rarity_group_order ?? [],
  };
  return legacy && fetched?.pool === pool
    ? { ...delivered, types: fetched.options.types, colors: fetched.options.colors }
    : delivered;
}

export function shouldShowDraftWorkspaceDeck(
  deckCollapsed: boolean,
  builderCompact: boolean,
): boolean {
  return !deckCollapsed || builderCompact;
}

/**
 * Where the lifted card will land, while it is dragged over a target that moves it.
 *
 * A workspace card's row comes from its own classification when the pointer is
 * between rows. A pack card has no workspace row yet, so a two-row board shows
 * a placeholder only under a concrete row.
 */
function dropPlaceholderFor(
  lifted: DraftWorkspaceLiftedDrag | null,
  target: TargetResolution | null,
  workspace: DraftWorkspaceState,
  preferences: Readonly<Record<DraftZone, DraftBoardPreferences>>,
  poolGroups: DraftPoolGroups,
): (WorkspaceDropPlaceholderTarget & { readonly zone: DraftZone }) | undefined {
  if (lifted === null || lifted.phase !== "dragging" || target === null) return undefined;
  const { source } = lifted;
  if (source.kind === "workspace") {
    const sourceInstanceId = source.instanceIds[0];
    // An update that removed the card leaves nothing to place.
    if (workspace.placements[sourceInstanceId] === undefined) return undefined;
    const row = target.row ?? resolveWorkspaceRow(sourceInstanceId, preferences[target.zone], poolGroups);
    const canonical = source.canonicalTarget;
    // Over its own slot the faded card already marks where it stays.
    if (canonical.zone === target.zone && canonical.column === target.column && canonical.row === row) {
      return undefined;
    }
    return { sourceInstanceId, zone: target.zone, column: target.column, row, token: lifted.token, target };
  }
  return {
    sourceInstanceId: source.sourceInstanceId,
    zone: target.zone,
    column: target.column,
    row: target.row ?? (preferences[target.zone].rows === "one" ? 0 : null),
    token: lifted.token,
    target,
  };
}

export interface DraftWorkspaceProps {
  pool: readonly DraftCardInstance[];
  poolGroups: DraftPoolGroups;
  distribution?: PackDistribution;
  workspace: DraftWorkspaceState;
  preferences: DraftWorkspacePreferences;
  interactionLocked?: boolean;
  dragController?: DraftWorkspaceDragController;
  deckControls?: ReactNode;
  compactDeckControls?: ReactNode;
  deckSummary?: ReactNode;
  /** The Boards layout's deck status and actions, at the end of the Deck board's header. */
  deckBoardStatus?: ReactNode;
  /** The Stacks layout's right rail: the Deck's status, curve and lands; it scrolls. */
  stacksRail?: ReactNode;
  /** Pinned below the Stacks rail's scrolling content, never over it: its Submit. */
  stacksRailFooter?: ReactNode;
  /** The List layout's Deck as a text list; it scrolls. */
  listRail?: ReactNode;
  /** Pinned below the List rail's text list: its curve, counts and Submit. */
  listRailFooter?: ReactNode;
  /** Opens the Settings popup at its Deck builder section; absent hides the link. */
  onOpenLayoutSettings?(): void;
  /**
   * Holds whichever Settings button is on screen, so focus can return to it
   * after the popup closes even when a layout chosen there moved the button.
   */
  layoutSettingsButtonRef?: Ref<HTMLButtonElement>;
  /** The Inspector layout's right panel: the inspected card above the Deck's list. */
  inspectorRail?: ReactNode;
  /** Pinned below the Inspector panel: its counts and Submit. */
  inspectorRailFooter?: ReactNode;
  /**
   * The engine's land copies in the Deck. The Stacks layout keeps them out of
   * its spell stacks; its rail shows them instead.
   */
  deckLandIds?: ReadonlySet<string>;
  deckAnalysis?: DraftWorkspaceDeckAnalysis;
  /**
   * Whether `deckLandIds` still awaits the engine's reading of this workspace:
   * a keyboard move into the Stacks Deck waits for it before deciding whether
   * a stack or the rail takes focus.
   */
  deckLandIdsPending?: boolean;
  /**
   * Takes focus for a copy a keyboard move sent into the Deck when no Deck
   * board shows it (the List, Inspector and Drawer layouts list the Deck as
   * text; Stacks keeps lands in its rail): its list row, land control or the
   * Drawer's toggle.
   */
  onDeckFocusFallback?(instanceId: string): void;
  tabletDeckBarStatus?: ReactNode;
  phoneActions?: ReactNode;
  phoneDeckSection?: ReactNode;
  phoneAnalysis?: ReactNode;
  phoneDeckBasicIds?: ReadonlySet<string>;
  /**
   * The engine's `virtual_deck_only_ids` for this workspace: copies no move may
   * send to the Pool. Every caller passes it; a phase that offers no grants
   * passes an empty set.
   */
  deckOnlyIds: ReadonlySet<string>;
  fixedPool?: boolean;
  /** The owner's current workspace, read before a re-sort commits. */
  readLatestWorkspace?(): WorkspaceOrderingSnapshot | undefined;
  /**
   * Return false when the workspace owner rejects the change. A re-sort passes
   * the identity of the owner state it was rebuilt from.
   */
  onWorkspaceChange(next: DraftWorkspaceState, baseline?: WorkspaceEditBaseline): void | boolean;
  onPreferencesChange(next: DraftWorkspacePreferences): void;
  /** The hovered or focused card; the Inspector layout's Pool board also sends its opened printing. */
  onCardHover?(info: InspectedCardInfo | null): void;
  responsiveLayout?: ResponsiveDraftLayout;
  mobileOverlay?: boolean;
  mobileWorkspaceOpen?: boolean;
  onMobileWorkspaceOpenChange?(open: boolean): void;
  responsiveContext?: "draft" | "builder";
  /** Pack card(s) hovered or selected before committing, for live curve/stats preview. */
  candidateCards?: readonly DraftCardInstance[];
  /** Activated draft-effect card instance IDs returning to the pack on commit (CR 905.2c). */
  activatedEffectIds?: readonly string[];
}

export function DraftWorkspace({
  pool,
  poolGroups,
  distribution,
  workspace,
  preferences,
  interactionLocked = false,
  dragController,
  deckControls,
  compactDeckControls,
  deckSummary,
  deckBoardStatus,
  stacksRail,
  stacksRailFooter,
  listRail,
  listRailFooter,
  inspectorRail,
  inspectorRailFooter,
  onOpenLayoutSettings,
  layoutSettingsButtonRef,
  deckLandIds,
  deckAnalysis,
  deckLandIdsPending = false,
  onDeckFocusFallback,
  tabletDeckBarStatus,
  phoneActions,
  phoneDeckSection,
  phoneAnalysis,
  phoneDeckBasicIds,
  deckOnlyIds,
  fixedPool = false,
  readLatestWorkspace,
  onWorkspaceChange,
  onPreferencesChange,
  onCardHover,
  responsiveLayout = "desktop",
  mobileOverlay = false,
  mobileWorkspaceOpen = false,
  onMobileWorkspaceOpenChange,
  responsiveContext = "draft",
  candidateCards,
  activatedEffectIds,
}: DraftWorkspaceProps) {
  const { t } = useTranslation(["draft", "common"]);
  const [compactZone, setCompactZone] = useState<DraftZone>("sideboard");
  const [builderDeckOpen, setBuilderDeckOpen] = useState(false);
  // Whether the Boards or Stacks layout shows its Pool: session state, like the tablet Deck bar.
  const [poolTrayOpen, setPoolTrayOpen] = useState(true);
  const deckPanelId = useId();
  const deckBarLabelId = useId();
  const deckBarStatusId = useId();
  const [moveAnnouncement, setMoveAnnouncement] = useLiveAnnouncement();
  const [pendingMove, setPendingMove] = useState<CrossZoneMove | null>(null);
  const editableBuilder = responsiveContext === "builder" && !fixedPool;
  // The compact list opens on the zone being filled: the Pool while drafting,
  // the submitted Deck between games.
  const [filter, setFilter] = useState<DraftWorkspaceFilter>(responsiveContext === "draft" ? "sideboard" : "deck");
  // Pool filters are session state: they narrow what shows and never move a card.
  // The Pool-first builder filters its Pool; the draft workspace and the
  // between-games editor filter both zones.
  const [filterOpen, setFilterOpen] = useState(false);
  // The controls that opened the filters: the panel closes when they leave the
  // screen, and its Reset re-sorts only their zone. The combined compact list
  // ("list:all") has no ordering, so its Reset only clears the filters.
  const [filterTarget, setFilterTarget] = useState<OrderingSource | "list:all">("board:deck");
  const [poolFilter, setPoolFilter] = useState<PoolFilter>(EMPTY_POOL_FILTER);
  const filterActive = poolFilterActive(poolFilter);
  const filterOptions = usePoolFilterOptions(pool, poolGroups);
  const filterCount = Number(poolFilter.query.trim() !== "") + Number(poolFilter.types.length > 0)
    + Number(poolFilter.colors.length > 0) + Number(poolFilter.rarities.length > 0)
    + Number(poolFilter.mana_value != null);
  const [deckCollapsed, setDeckCollapsed] = useState(false);
  const [phoneDraftView, setPhoneDraftView] = useState<DraftWorkspaceView>("compact");
  const [viewportWidth, setViewportWidth] = useState(() => window.innerWidth);
  const cardPreviewMode = usePreferencesStore((state) => state.draftCardPreviewMode);
  const normalizedWorkspaceSourceRef = useRef<DraftWorkspaceState | null>(null);
  const boardPreferences = { deck: preferences.deck, sideboard: preferences.sideboard };
  const normalized = normalizeWorkspaceForBoardGeometry(
    workspace,
    pool,
    poolGroups,
    boardPreferences,
  );
  const phoneWorkspaceOverlayOpen = mobileOverlay
    && mobileWorkspaceOpen
    && (responsiveLayout === "phone-portrait" || responsiveLayout === "phone-landscape");
  const tabletDraftLayout = responsiveContext === "draft"
    && (responsiveLayout === "tablet-portrait" || responsiveLayout === "tablet-landscape");
  const phoneDraftOverlay = responsiveContext === "draft" && phoneWorkspaceOverlayOpen;
  const view: DraftWorkspaceView = resolveDraftWorkspaceView(
    preferences.explicitView,
    viewportWidth,
    responsiveLayout,
  );
  const renderedView: DraftWorkspaceView = editableBuilder
    ? responsiveLayout.startsWith("phone") ? "compact" : "board"
    : tabletDraftLayout
    ? "board"
    : phoneDraftOverlay
      ? phoneDraftView
      : view;
  const sideboardCollapsed = resolveDraftWorkspaceSideboardCollapsed(
    preferences.sideboardCollapsed,
    viewportWidth,
    responsiveLayout,
    responsiveContext,
    preferences.builderPhoneSideboardCollapsed,
  );
  const sideboardDropActive = dragController?.activeTarget?.zone === "sideboard";
  const desktopWorkspace = responsiveLayout === "desktop";
  // The wide builder offers its layouts wherever its Deck rail shows beside
  // the Pool; phones keep their tabs and tablet portrait its Deck bar.
  const builderLayoutSwitchShown = responsiveContext === "builder"
    && draftBuilderLayoutsOffered(responsiveLayout, !fixedPool);
  const builderLayout = responsiveContext === "builder"
    ? resolveDraftBuilderLayout(preferences.builderLayout, responsiveLayout, !fixedPool)
    : "rail";
  const boardsLayout = builderLayout === "boards";
  const columnsLayout = builderLayout === "columns";
  const stacksLayout = builderLayout === "stacks";
  // The List layout shows the Deck as a text list rather than a board.
  const listLayout = builderLayout === "list";
  // The Inspector layout shows it beside the hovered card, with the Pool's filters in a rail.
  const inspectorLayout = builderLayout === "inspector";
  // These layouts show no Deck board; a side rail lists the Deck instead.
  const deckAsText = listLayout || inspectorLayout;
  // These layouts give the Deck the full width, with its actions in its own header.
  const fullWidthDeck = boardsLayout || columnsLayout;
  // Every layout but the rail heads the Deck board with its count and controls.
  const deckOwnsHeader = builderLayout !== "rail";
  // These layouts let the Pool fold away below the Deck.
  const collapsiblePool = boardsLayout || stacksLayout;
  // These layouts show the Pool as one row of cards.
  const poolStripCardWidth = columnsLayout
    ? COLUMNS_POOL_CARD_WIDTH_PX
    : stacksLayout ? STACKS_POOL_CARD_WIDTH_PX : undefined;
  const desktopDeckRail = editableBuilder && desktopWorkspace && builderLayout === "rail";
  // Picks rest in the Pool, so the desktop draft shows the Pool as its main
  // board, as the builder's Deck rail layout does, with the Deck beside it.
  const desktopDraft = responsiveContext === "draft" && desktopWorkspace;
  // Beside the Pool the Deck is a narrow scrollport as tall as the row.
  const deckInRail = desktopDeckRail || desktopDraft;
  // The phone builder's own choice: its Pool and Deck tabs, or a Pool card grid
  // under the builder's Deck drawer.
  const phoneDrawer = responsiveContext === "builder"
    && resolveDraftPhoneBuilderLayout(preferences.phoneBuilderLayout, responsiveLayout, !fixedPool) === "drawer";
  const workspaceShellRef = useRef<HTMLElement>(null);
  const [deckVisualColumnWidth, setDeckVisualColumnWidth] = useState<number | undefined>();
  const liftedDrag = dragController?.liftedDrag ?? null;
  const dropPlaceholder = dropPlaceholderFor(
    liftedDrag,
    dragController?.activeTarget ?? null,
    normalized,
    boardPreferences,
    poolGroups,
  );
  const zoneDropPlaceholder = (zone: DraftZone) => dropPlaceholder?.zone === zone ? dropPlaceholder : undefined;
  // The dragged card stays faded in its slot, then hides while its lifted copy flies onto it.
  const liftedSource: WorkspaceLiftedSource | undefined = liftedDrag?.source.kind === "workspace"
    ? {
      instanceId: liftedDrag.source.instanceIds[0],
      presentation: liftedDrag.phase === "dragging" ? "ghost" : "hidden",
    }
    : undefined;
  const landLiftedDrag = dragController?.landLiftedDrag;
  const landingToken = liftedDrag?.phase === "dropping" && liftedDrag.source.kind === "workspace"
    ? liftedDrag.token
    : undefined;
  const landingZone = landingToken === undefined ? undefined : liftedDrag?.landing?.zone;
  const landingInstanceId = landingToken === undefined ? undefined : liftedSource?.instanceId;

  // A workspace drop has placed its card by the time this commits, so the lifted
  // copy flies to the card's exact new slot.
  useLayoutEffect(() => {
    if (
      landLiftedDrag === undefined
      || landingToken === undefined
      || landingZone === undefined
      || landingInstanceId === undefined
    ) return;
    const landed = [...(workspaceShellRef.current?.querySelectorAll<HTMLElement>(
      `[data-zone="${landingZone}"] [data-instance-id]`,
    ) ?? [])].find((element) => element.dataset.instanceId === landingInstanceId);
    if (landed === undefined) return;
    const { left, top, width, height } = landed.getBoundingClientRect();
    if (width <= 0 || height <= 0) return;
    landLiftedDrag(landingToken, { left, top, width, height });
  }, [landLiftedDrag, landingInstanceId, landingToken, landingZone]);
  const counts = Object.values(normalized.placements).reduce(
    (totals, placement) => ({ ...totals, [placement.zone]: totals[placement.zone] + 1 }),
    { deck: 0, sideboard: 0 },
  );
  // Builders display the engine snapshot of their Deck. The drafting caller
  // passes none, so its Deck header reads the drafted copies' type lines.
  const statistics = deckAnalysis?.statistics;
  const deckTypeCounts = responsiveContext === "builder" ? {
    creatures: statistics?.type_rows.find((row) => row.core_type === "Creature")?.count,
    lands: statistics?.lands,
  } : pool.reduce(
    (totals, card) => {
      if (normalized.placements[card.instance_id]?.zone !== "deck") return totals;
      return {
        creatures: totals.creatures + (/\bcreature\b/i.test(card.type_line) ? 1 : 0),
        lands: totals.lands + (/\bland\b/i.test(card.type_line) ? 1 : 0),
      };
    },
    {
      creatures: 0,
      lands: normalized.virtualBasics.filter((basic) => (
        normalized.placements[basic.instanceId]?.zone === "deck"
      )).length,
    },
  );
  const phoneLayout = responsiveLayout === "phone-portrait" || responsiveLayout === "phone-landscape";
  const tabletLayout = responsiveLayout === "tablet-portrait" || responsiveLayout === "tablet-landscape";
  const builderPhoneLayout = responsiveContext === "builder" && phoneLayout;
  const builderPhonePortraitLayout = builderPhoneLayout && responsiveLayout === "phone-portrait";
  const builderPhoneLandscapeLayout = builderPhoneLayout && responsiveLayout === "phone-landscape";
  const draftPhoneLayout = responsiveContext === "draft" && phoneLayout;
  const phoneDraftTextLayout = draftPhoneLayout && renderedView === "compact";
  const tabletPortraitLayout = responsiveLayout === "tablet-portrait";
  // The draft opens with its Pool shown, so its boards sit side by side and the
  // Deck stays in reach of a drop or a keyboard move. The fixed-pool editor's
  // Pool covers its Deck until closed.
  const tabletPortraitDraft = tabletPortraitLayout && responsiveContext === "draft";
  const visualColumnCap = resolveDraftWorkspaceVisualColumnCap(
    responsiveLayout,
    responsiveContext,
    preferences.phoneDeckVisualColumnCaps,
    preferences.tabletDeckVisualColumnCaps,
  );
  const visualColumnCapDescriptor: VisualColumnCapDescriptor | undefined = stacksLayout || visualColumnCap === undefined
    ? undefined
    : {
      value: visualColumnCap,
      maximum: 10,
      orientation: responsiveLayout === "phone-portrait" || responsiveLayout === "tablet-portrait"
        ? "portrait"
        : "landscape",
      target: responsiveContext === "builder" && tabletLayout
        ? "tabletDeckVisualColumnCaps"
        : "phoneDeckVisualColumnCaps",
    };
  const touchDragEnabled = responsiveLayout !== "desktop";
  const mobileOverlayActive = mobileOverlay && phoneLayout;
  const tabletLandscapeLayout = responsiveLayout === "tablet-landscape";
  const expandedDraftLandscapeLayout = responsiveContext === "draft"
    && (responsiveLayout === "phone-landscape" || tabletLandscapeLayout)
    && !sideboardCollapsed;
  const builderPhoneOrTabletLayout = responsiveContext === "builder" && (phoneLayout || tabletLayout);
  const builderCompact = builderPhoneOrTabletLayout && renderedView === "compact";
  const builderTouchVisualToolbar = responsiveContext === "builder"
    && responsiveLayout !== "desktop"
    && renderedView === "board";
  const showDeckContents = shouldShowDraftWorkspaceDeck(deckCollapsed, builderCompact);
  // The collapsed composition's grid and the side of the Deck it puts the Pool
  // on are one choice, so the shortcuts cannot point away from the screen. A
  // layout with no Pool board keeps the stacked default.
  const stacked = (className: string): { className: string; poolSide: PoolSide } => ({ className, poolSide: "below" });
  const beside = (className: string): { className: string; poolSide: PoolSide } => ({ className, poolSide: "right" });
  const collapsedLayout = phoneDraftTextLayout
    ? stacked("flex h-full min-h-0 min-w-0 flex-col overflow-hidden")
    : builderCompact
    ? stacked(tabletLayout
      ? "flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
      : "h-full min-h-0 min-w-0")
    : tabletPortraitLayout
    ? sideboardCollapsed
      ? stacked("grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_48px] gap-2")
      : tabletPortraitDraft
      ? beside("grid h-full min-h-0 min-w-0 grid-cols-2 grid-rows-[minmax(0,1fr)] gap-2")
      // The Pool covers the Deck, so there is no side to point at.
      : stacked("relative h-full min-h-0 min-w-0")
    : draftPhoneLayout && responsiveLayout === "phone-portrait"
      ? stacked(sideboardCollapsed
        ? "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_48px] gap-2"
        : "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_minmax(168px,42%)] gap-2")
    : builderPhonePortraitLayout
    ? stacked("flex min-h-full min-w-0 flex-col gap-2")
    : expandedDraftLandscapeLayout
    ? stacked("grid h-full min-h-0 min-w-0 grid-cols-1 grid-rows-[minmax(0,1fr)_minmax(152px,32vh)] gap-2")
    : (builderPhoneLayout || tabletLandscapeLayout) && !sideboardCollapsed
    ? responsiveLayout === "phone-landscape"
      ? beside("grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_172px] gap-2")
      : responsiveLayout === "tablet-landscape"
        ? beside("grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_196px] gap-2")
      : stacked("grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_minmax(152px,32vh)] gap-2")
    : responsiveLayout === "desktop"
    ? beside("grid min-w-0 grid-cols-1 gap-[clamp(4px,1vw,16px)] lg:grid-cols-[minmax(0,1fr)_minmax(0,calc(var(--collapsed-sideboard-card-width)_+_2px))]")
    : responsiveLayout === "phone-landscape"
      ? beside(responsiveContext === "builder"
        ? "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_40px] gap-2"
        : sideboardCollapsed
          ? "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_48px] gap-2"
          : "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_112px] gap-2")
      : responsiveLayout === "phone-portrait"
        ? stacked(responsiveContext === "builder"
          ? "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_auto] gap-2"
          : "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_150px] gap-2")
        : beside("grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_48px] gap-2");

  const compactBuilderPrimaryControls = responsiveContext === "builder" ? compactDeckControls : undefined;
  const compactBuilderCount = builderPhoneOrTabletLayout ? (
    <DeckTypeCounts counts={deckTypeCounts} compact={builderPhoneLayout} />
  ) : undefined;
  const compactBuilderTrailingControls = responsiveContext === "builder" ? (
    <button
      type="button"
      onClick={() => onPreferencesChange({ ...preferences, explicitView: "board" })}
      className={`${builderPhoneOrTabletLayout ? "min-h-11" : "min-h-8"} shrink-0 whitespace-nowrap px-2 text-xs font-medium text-jade`}
    >
      {t("limitedDeck.visualBuilder")}
    </button>
  ) : undefined;
  const phoneDraftCloseControl = phoneDraftOverlay ? (
    <button
      type="button"
      onClick={() => onMobileWorkspaceOpenChange?.(false)}
      aria-label={t("common:actions.close")}
      className="min-h-11 min-w-11 shrink-0 rounded-[6px] border border-hairline bg-slate-950 text-lg text-fg"
    >
      <span aria-hidden="true">×</span>
    </button>
  ) : undefined;
  const phoneDraftTextControls = phoneDraftOverlay ? (
    <>
      <button
        type="button"
        data-phone-draft-view="visual"
        onClick={() => setPhoneDraftView("board")}
        className="min-h-11 shrink-0 whitespace-nowrap px-2 text-xs font-medium text-jade"
      >
        {t("limitedDeck.visualBuilder")}
      </button>
      {phoneDraftCloseControl}
    </>
  ) : undefined;
  const phoneDraftVisualControls = phoneDraftOverlay ? (
    <>
      <button
        type="button"
        data-phone-draft-view="text"
        onClick={() => setPhoneDraftView("compact")}
        className="min-h-11 shrink-0 whitespace-nowrap px-2 text-xs font-medium text-jade"
      >
        {t("limitedDeck.textBuilder")}
      </button>
      {phoneDraftCloseControl}
    </>
  ) : undefined;
  const visualBuilderControls = builderPhoneOrTabletLayout && !editableBuilder ? (
    <button
      type="button"
      onClick={() => onPreferencesChange({ ...preferences, explicitView: "compact" })}
      className="ml-auto min-h-11 shrink-0 whitespace-nowrap px-2 text-xs font-medium text-jade"
    >
      {t("limitedDeck.textBuilder")}
    </button>
  ) : undefined;

  useLayoutEffect(() => {
    if (responsiveContext !== "draft" || responsiveLayout === "desktop" || renderedView !== "board") {
      setDeckVisualColumnWidth(undefined);
      return;
    }
    const deckCardArea = workspaceShellRef.current?.querySelector<HTMLElement>(
      '[data-zone="deck"] [data-board-column] [data-card-area]',
    );
    if (deckCardArea === null || deckCardArea === undefined) return;
    const measure = () => {
      const style = getComputedStyle(deckCardArea);
      const next = deckCardArea.getBoundingClientRect().width
        - (Number.parseFloat(style.borderLeftWidth) || 0)
        - (Number.parseFloat(style.borderRightWidth) || 0);
      if (next <= 0) return;
      setDeckVisualColumnWidth((current) => current === next ? current : next);
    };
    measure();
    if (typeof ResizeObserver !== "function") return;
    const observer = new ResizeObserver(measure);
    observer.observe(deckCardArea);
    return () => observer.disconnect();
  }, [renderedView, responsiveContext, responsiveLayout, viewportWidth, visualColumnCap]);

  useEffect(() => {
    if (normalized === workspace) {
      normalizedWorkspaceSourceRef.current = null;
    } else if (!interactionLocked && normalizedWorkspaceSourceRef.current !== workspace) {
      normalizedWorkspaceSourceRef.current = workspace;
      onWorkspaceChange(normalized);
    }
  }, [interactionLocked, normalized, onWorkspaceChange, workspace]);

  useLayoutEffect(() => {
    const mediaQueries = typeof window.matchMedia === "function"
      ? [window.matchMedia("(min-width: 1024px)")]
      : [];
    const refreshWidth = () => setViewportWidth(window.innerWidth);
    const mediaRegistrations = mediaQueries.map((query) => {
      if (typeof query.addEventListener === "function") {
        query.addEventListener("change", refreshWidth);
        return { query, modern: true };
      }
      query.addListener(refreshWidth);
      return { query, modern: false };
    });

    refreshWidth();
    window.addEventListener("resize", refreshWidth);

    return () => {
      window.removeEventListener("resize", refreshWidth);
      for (const { query, modern } of mediaRegistrations) {
        if (modern) query.removeEventListener("change", refreshWidth);
        else query.removeListener(refreshWidth);
      }
    };
  }, []);

  const portraitBuilder = editableBuilder && tabletPortraitLayout;
  const collapsedComposition = !desktopDraft
    && (sideboardCollapsed || builderPhoneLayout || draftPhoneLayout || tabletLayout);
  // A zone can be re-sorted only from ordering controls on screen, and a
  // request lives only while the control that launched it does. A hidden phone
  // draft overlay shows none; the phone builder's list shows its active tab's.
  const workspaceHidden = mobileOverlayActive && !mobileWorkspaceOpen;
  // The draft workspace's and fixed-pool editor's compact list shows the zone
  // its tab selects, with that zone's grouping and order. The combined list
  // shows the Deck's keys and offers no ordering controls.
  const compactListShown = !editableBuilder && renderedView === "compact" && (desktopWorkspace || showDeckContents);
  const compactListZone: DraftZone = filter === "sideboard" ? "sideboard" : "deck";
  const orderingSources = new Set<OrderingSource>();
  if (!workspaceHidden) {
    if (editableBuilder) {
      if (phoneLayout) orderingSources.add(phoneDrawer ? orderingSource("board", "sideboard") : orderingSource("list", compactZone));
      else {
        if (!collapsiblePool || poolTrayOpen) orderingSources.add(orderingSource("board", "sideboard"));
        if (!deckAsText && (!portraitBuilder || builderDeckOpen)) orderingSources.add(orderingSource("board", "deck"));
      }
    } else {
      if (renderedView === "board") orderingSources.add(orderingSource("board", "deck"));
      if (!collapsedComposition) orderingSources.add(orderingSource("board", "sideboard"));
      if (compactListShown && filter !== "combined") orderingSources.add(orderingSource("list", filter));
    }
  }
  const filterTargetShown = filterTarget === "list:all"
    ? !workspaceHidden && compactListShown && filter === "combined"
    : orderingSources.has(filterTarget);
  // The panel belongs to the controls that opened it and closes with them. The
  // Inspector keeps its filters open in their own rail, so entering it closes
  // the inline panel rather than show the filters twice.
  const inlineFiltersShown = filterTargetShown && !inspectorLayout;
  useEffect(() => {
    if (filterOpen && !inlineFiltersShown) setFilterOpen(false);
  }, [filterOpen, inlineFiltersShown]);
  // The filter controls show the engine's counts of the listing they narrow:
  // the Pool-first builder's Pool copies; the other workspaces filter both
  // zones, so the whole pool. Virtual basics are never filtered or counted.
  const filterCountsShown = (filterOpen && inlineFiltersShown) || inspectorLayout;
  // The whole pool's matching copies decide what shows: a move between zones
  // never changes which copies match.
  const filteredPool = useListingProjection(pool, poolFilter, filterActive || (filterCountsShown && !editableBuilder), distribution);
  const poolZoneCopies = pool.filter((card) => normalized.placements[card.instance_id]?.zone === "sideboard");
  const filteredPoolZone = useListingProjection(poolZoneCopies, poolFilter, filterCountsShown && editableBuilder, distribution);
  // A result belongs to the exact pool and filter that produced it: while a newer
  // request is pending or after it failed, the unfiltered pool shows.
  const visiblePoolIds = useMemo(
    () => filterActive && filteredPool != null
      ? new Set(filteredPool.groups.flatMap((group) => group.instance_ids))
      : undefined,
    [filteredPool, filterActive],
  );
  // A re-sort never fights a lifted card: the zone it left, the zone it is over
  // and the zone it lands in all hold their layout until the drag ends.
  const dragZones = new Set<DraftZone>();
  if (liftedDrag?.source.kind === "workspace") dragZones.add(liftedDrag.source.canonicalTarget.zone);
  if (liftedDrag?.landing) dragZones.add(liftedDrag.landing.zone);
  if (dragController?.activeTarget) dragZones.add(dragController.activeTarget.zone);
  // Project additions independently so they never affect Pool counts or filters.
  const virtualSpells = deckAnalysis?.virtual_spells ?? [];
  const virtualGroups = useListingProjection(
    virtualSpells,
    EMPTY_POOL_FILTER,
    virtualSpells.length > 0 && preferences.deck.sort !== "cmc",
    distribution,
    projectionGrouping(preferences.deck.sort),
  );
  // Only Deck arrangement sees additions. The Pool, filtering, printing and
  // removal paths retain the exact physical instances and their identities.
  const deckGroups = useMemo(() => {
    if (!deckAnalysis?.virtual_spells.length) return poolGroups;
    const creatureIds = deckAnalysis.sections.find((section) => section.kind === "creatures")
      ?.rows.flatMap((row) => row.instance_ids) ?? [];
    const rows = poolGroups.workspace_row_classification;
    return {
      ...poolGroups,
      workspace_row_classification: {
        ...rows,
        creature_instance_ids: [...new Set([...rows.creature_instance_ids, ...creatureIds])],
      },
    };
  }, [deckAnalysis, poolGroups]);
  const waitingForSpells = responsiveContext === "builder" && workspace.virtualBasics.length > 0
    && (deckLandIdsPending || !deckAnalysis);
  const { resortZone, pending, compactProjection, publishWorkspace, publishPreferences } = usePoolOrdering({
    stacksLayout,
    waitingForSpells,
    virtualSpells: !waitingForSpells && workspace.virtualBasics.length ? deckAnalysis?.virtual_spells : undefined,
    deckGroups,
    sources: orderingSources,
    pool,
    groups: poolGroups,
    distribution,
    workspace: normalized,
    preferences,
    view: renderedView,
    locked: interactionLocked,
    dragZones,
    readLatest: readLatestWorkspace,
    onWorkspaceChange,
    onPreferencesChange,
  });
  const filterControl = (target: OrderingSource | "list:all") => (
    <button
      type="button"
      disabled={interactionLocked}
      aria-expanded={filterOpen && filterTarget === target}
      onClick={() => {
        setFilterTarget(target);
        setFilterOpen(!filterOpen || filterTarget !== target);
      }}
      className={menuButtonClass({
        tone: "neutral",
        size: "xs",
        className: `shrink-0 max-[1200px]:min-h-11 max-[1200px]:min-w-11 ${filterOpen && filterTarget === target ? "bg-jade/15 text-jade-text" : ""}`,
      })}
    >
      {t("workspace.filters.label")}
      {filterCount > 0 && <span className="ml-1 rounded-full bg-jade/15 px-1.5 text-jade-text">{filterCount}</span>}
    </button>
  );
  const filterCounts = filterActive && !filteredPool ? undefined : editableBuilder ? filteredPoolZone : filteredPool;
  const renderPoolFilters = (target: OrderingSource | "list:all", orientation: "row" | "column") => (
    <PoolFilters
      orientation={orientation}
      options={filterOptions}
      filter={poolFilter}
      counts={filterCounts ?? undefined}
      disabled={interactionLocked}
      onChange={setPoolFilter}
      resetPending={target !== "list:all" && pending[SOURCE_ZONE[target]]}
      onReset={() => {
        setPoolFilter(EMPTY_POOL_FILTER);
        if (target !== "list:all") void resortZone(target, DEFAULT_BOARD_ORDERING);
      }}
    />
  );
  const poolFiltersPanel = filterOpen && inlineFiltersShown ? renderPoolFilters(filterTarget, "row") : null;

  const setBoardPreferences = (zone: DraftZone, next: DraftBoardPreferences) => {
    if (interactionLocked) return;
    publishPreferences({ ...preferences, [zone]: next });
  };
  const toggleSideboard = () => {
    if (interactionLocked) return;
    if (builderPhoneLayout) {
      onPreferencesChange({
        ...preferences,
        builderPhoneSideboardCollapsed: !sideboardCollapsed,
      });
      return;
    }
    onPreferencesChange({ ...preferences, sideboardCollapsed: !sideboardCollapsed });
  };
  // Stacks leaves lands to its rail, so a copy sent into its Deck waits for the
  // engine to say whether it is a land.
  const deckMoveWaiting = pendingMove?.zone === "deck" && stacksLayout && deckLandIdsPending;
  // Whether a Deck board shows a copy placed in the Deck: the text-list layouts
  // and the phone Drawer show no Deck board, and Stacks leaves lands to its rail.
  const deckBoardMounted = renderedView === "board"
    && !(editableBuilder && (deckAsText || phoneDrawer))
    && (!portraitBuilder || builderDeckOpen);
  const deckBoardShows = (instanceId: string) => deckBoardMounted && !(stacksLayout && deckLandIds?.has(instanceId));
  const movedCopyZone = pendingMove === null ? undefined : normalized.placements[pendingMove.instanceId]?.zone;
  const movedCopyOnDeckBoard = pendingMove !== null && deckBoardShows(pendingMove.instanceId);
  const boardMoves = (zone: DraftZone): BoardMoveProps => ({
    pendingMove: pendingMove?.zone === zone && movedCopyZone === zone
      && (zone !== "deck" || (!deckMoveWaiting && movedCopyOnDeckBoard))
      ? pendingMove
      : undefined,
    onCrossZoneMove: (move) => {
      const destination = move.zone;
      if (!editableBuilder && destination === "sideboard" && sideboardCollapsed && !desktopWorkspace) {
        toggleSideboard();
      }
      // A copy moved into a folded-away Pool takes focus there, so the Pool opens.
      if (collapsiblePool && destination === "sideboard") setPoolTrayOpen(true);
      setMoveAnnouncement("");
      setPendingMove(move);
    },
    onMoveHandled: () => setPendingMove(null),
  });
  useLayoutEffect(() => {
    if (pendingMove === null) return;
    if (movedCopyZone !== pendingMove.zone) {
      setPendingMove(null);
      return;
    }
    // Both paths announce the displayed destination. Only shortcuts transfer focus.
    if (pendingMove.zone === "deck" && !deckMoveWaiting && !movedCopyOnDeckBoard) {
      const card = pool.find((copy) => copy.instance_id === pendingMove.instanceId);
      if (card) {
        const surface = phoneDrawer ? t("workspace.phoneLayout.drawer")
          : stacksLayout ? t("limitedDeck.list.lands")
          : inspectorLayout ? t("workspace.builderLayout.inspector")
          : t("workspace.builderLayout.list");
        setMoveAnnouncement(t("workspace.announcement.movedToSurface", {
          card: card.name, zone: t("workspace.zone.deck"), surface,
        }));
      }
      if (pendingMove.source === "keyboard") onDeckFocusFallback?.(pendingMove.instanceId);
      setPendingMove(null);
    }
  }, [deckMoveWaiting, inspectorLayout, pendingMove, movedCopyOnDeckBoard, movedCopyZone,
    onDeckFocusFallback, phoneDrawer, pool, setMoveAnnouncement, stacksLayout, t]);
  const landscapeBuilder = editableBuilder && tabletLandscapeLayout;
  // Boards and Stacks put the Pool below the Deck, Columns above it, and the
  // rail and the desktop draft put it to the left.
  const poolSide: PoolSide = columnsLayout
    ? "above"
    : desktopDraft || (editableBuilder && (builderLayout === "rail" || deckAsText) && (desktopWorkspace || landscapeBuilder))
    ? "left"
    : !editableBuilder && collapsedComposition
    ? collapsedLayout.poolSide
    : "below";
  const publishEditableBoardChange = (next: DraftWorkspaceState) => {
    if (publishWorkspace(next) === false) return false;
    if (portraitBuilder && Object.entries(next.placements).some(([id, placement]) => (
      placement.zone === "deck" && normalized.placements[id]?.zone === "sideboard"
    ))) {
      setBuilderDeckOpen(true);
    }
    return true;
  };
  const chooseBuilderLayout = (layout: DraftBuilderLayout) => {
    if (interactionLocked || preferences.builderLayout === layout) return;
    publishPreferences({ ...preferences, builderLayout: layout });
  };
  // Stacks shows the Deck as one stack per engine mana-value group in two rows,
  // creatures above the other spells. Whenever Stacks becomes the layout on
  // screen -- chosen here or in Settings, restored on a fresh mount, or back
  // after a viewport change -- a Deck not already arranged that way is laid out
  // as its own Group by, rows and columns would, through the engine's
  // projection. Inside Stacks the player's own Sort choices stand.
  const stacksSettled = useRef(false);
  const [stacksRetry, setStacksRetry] = useState(0);
  const resortZoneRef = useRef(resortZone);
  useLayoutEffect(() => { resortZoneRef.current = resortZone; });
  const deckDragged = dragZones.has("deck");
  const deckBoardShown = orderingSources.has(orderingSource("board", "deck"));
  const deckArrangedAsStacks = preferences.deck.sort === "cmc"
    && preferences.deck.rows === "two"
    && preferences.deck.columnCount === STACKS_DECK_COLUMN_COUNT;
  const deckOrder = preferences.deck.order;
  useEffect(() => {
    if (!stacksLayout) {
      stacksSettled.current = false;
      return;
    }
    if (stacksSettled.current || interactionLocked || deckDragged || !deckBoardShown || waitingForSpells) return;
    stacksSettled.current = true;
    if (deckArrangedAsStacks) return;
    void resortZoneRef.current("board:deck", {
      sort: "cmc",
      order: deckOrder,
      rows: "two",
      columnCount: STACKS_DECK_COLUMN_COUNT,
    }, { retry: () => {
      // Only a superseded snapshot retries. An engine error or an owner
      // refusal must not start an unbounded loop of projections.
      stacksSettled.current = false;
      setStacksRetry((attempt) => attempt + 1);
    } });
  }, [deckArrangedAsStacks, deckBoardShown, deckDragged, deckOrder, interactionLocked, stacksLayout,
    stacksRetry, waitingForSpells]);
  // Layout choices saved elsewhere (the Settings popup's Deck builder section)
  // reach the owner's preferences here, so it never saves its older copy over
  // them. A wide layout the builder offers is chosen as its own control would.
  // A locked workspace adopts them too: they move no card, and the Stacks
  // arrangement above waits for the lock to lift.
  const adoptSavedLayouts = (choices: DraftBuilderLayoutChoices) => {
    if (choices.builderLayout === preferences.builderLayout
      && choices.phoneBuilderLayout === preferences.phoneBuilderLayout) return;
    publishPreferences({ ...preferences, ...choices });
  };
  const adoptSavedLayoutsRef = useRef(adoptSavedLayouts);
  useLayoutEffect(() => { adoptSavedLayoutsRef.current = adoptSavedLayouts; });
  useEffect(() => subscribeDraftBuilderLayoutChoices((choices) => adoptSavedLayoutsRef.current(choices)), []);
  // Opens the Settings popup at its Deck builder section, beside each layout choice.
  const layoutSettingsButton = onOpenLayoutSettings === undefined ? null : (
    <button
      ref={layoutSettingsButtonRef}
      type="button"
      aria-label={t("workspace.builderLayout.settings")}
      title={t("workspace.builderLayout.settings")}
      onClick={onOpenLayoutSettings}
      className={`${phoneLayout || tabletLayout ? "h-11 w-11" : "h-8 w-8"} inline-flex shrink-0 items-center justify-center rounded-[6px] border border-hairline bg-slate-950/72 text-fg-muted transition-colors hover:border-hairline-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-jade/30`}
    >
      <SettingsIcon className="h-4 w-4" />
    </button>
  );
  // Five layouts and more do not fit a segmented control in a rail, so the
  // choice is a compact menu labelled Layout.
  const builderLayoutSwitch = builderLayoutSwitchShown ? (
    <div
      data-builder-layout-switch
      className="ml-auto inline-flex shrink-0 items-center gap-2 text-xs text-fg-muted"
    >
      <span aria-hidden="true">{t("workspace.builderLayout.label")}</span>
      <MenuSelect
        ariaLabel={t("workspace.builderLayout.label")}
        label={t(`workspace.builderLayout.${builderLayout}`)}
        selectedValue={builderLayout}
        items={DRAFT_BUILDER_LAYOUTS.map((layout) => ({
          value: layout,
          label: t(`workspace.builderLayout.${layout}`),
        }))}
        menuLayout="dropdown"
        restoreFocusOnSelect
        disabled={interactionLocked}
        className={tabletLayout ? "min-h-11 min-w-11" : "min-h-8"}
        onSelect={(value) => {
          const layout = DRAFT_BUILDER_LAYOUTS.find((candidate) => candidate === value);
          if (layout !== undefined) chooseBuilderLayout(layout);
        }}
      />
      {layoutSettingsButton}
    </div>
  ) : null;
  const poolTrayToggle = collapsiblePool ? (
    <button
      type="button"
      data-pool-tray-toggle
      aria-expanded={poolTrayOpen}
      aria-label={poolTrayOpen
        ? t("workspace.sideboard.collapse")
        : t("workspace.sideboard.expand", { count: counts.sideboard })}
      title={poolTrayOpen
        ? t("workspace.sideboard.collapse")
        : t("workspace.sideboard.expand", { count: counts.sideboard })}
      onClick={() => setPoolTrayOpen((open) => !open)}
      className={`${tabletLayout ? "h-11 w-11" : "h-9 w-9"} shrink-0 rounded-[6px] border border-hairline bg-slate-950/72 text-fg-muted transition-colors hover:border-hairline-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-jade/30 disabled:cursor-not-allowed disabled:opacity-40`}
    >
      <span aria-hidden="true">{poolTrayOpen ? "▼" : "▲"}</span>
    </button>
  ) : null;
  const deck = (
    <section
      aria-label={t("workspace.zone.deck")}
      data-zone="deck"
      ref={deckInRail ? dragController?.registerBoard("deck") : undefined}
      data-builder-deck-scroll={desktopDeckRail ? "" : undefined}
      className={deckInRail
        ? "min-h-40 min-w-0 flex-1 overflow-auto overscroll-contain [contain:size]"
        : boardsLayout
        ? "flex min-h-0 min-w-0 flex-[3] flex-col"
        : columnsLayout || stacksLayout
        ? "flex min-h-0 min-w-0 flex-1 flex-col"
        : editableBuilder && tabletLayout
        ? "min-w-0 shrink-0"
        : builderCompact
        ? "flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
        : builderPhonePortraitLayout
        ? "min-w-0 shrink-0"
        : `min-h-0 min-w-0 flex-1 ${(
          tabletLayout || phoneWorkspaceOverlayOpen || builderPhoneLandscapeLayout
        ) ? "overflow-y-auto overscroll-contain" : ""}`}
    >
      {renderedView === "board" ? (
        <CardPoolBoard
          {...boardMoves("deck")}
          deckOnlyIds={deckOnlyIds}
          poolSide={poolSide}
          heading={!deckOwnsHeader && (editableBuilder || phoneLayout || (responsiveContext === "builder" && tabletLayout))
            ? undefined
            : t("workspace.count.deck", { count: counts.deck })}
          deckTypeCounts={editableBuilder && !deckOwnsHeader ? undefined : deckTypeCounts}
          deckControls={desktopDeckRail ? undefined : deckControls}
          trailingControls={stacksLayout
            ? undefined
            : fullWidthDeck
            ? <>{deckBoardStatus}{builderLayoutSwitch}</>
            : editableBuilder
            ? phoneDraftVisualControls ?? visualBuilderControls
            : <>{filterControl("board:deck")}{phoneDraftVisualControls ?? visualBuilderControls}</>}
          zone="deck"
          pool={pool}
          poolGroups={deckGroups}
          workspace={normalized}
          preferences={preferences.deck}
          cardPreviewMode={cardPreviewMode}
          cardPreviewHoverDelayMs={0}
          oppositeZonePreferences={preferences.sideboard}
          visiblePoolIds={editableBuilder ? undefined : visiblePoolIds}
          hiddenInstanceIds={stacksLayout ? deckLandIds ?? new Set<string>() : undefined}
          virtualSpells={virtualSpells}
          virtualGroups={virtualGroups?.groups}
          stackCounts={stacksLayout && deckAnalysis && !deckLandIdsPending ? new Map(deckAnalysis.stack_counts) : undefined}
          maxColumnWidthPx={stacksLayout ? STACKS_DECK_COLUMN_MAX_WIDTH_PX : undefined}
          density={stacksLayout ? "dense" : "comfortable"}
          arrangementPending={pending.deck}
          onResort={(next) => resortZone("board:deck", next)}
          onWorkspaceChange={portraitBuilder ? publishEditableBoardChange : publishWorkspace}
          onPreferencesChange={(next) => setBoardPreferences("deck", next)}
          interactionLocked={interactionLocked}
          dragController={dragController}
          registerBoard={deckInRail ? undefined : dragController?.registerBoard("deck")}
          registerColumn={dragController?.registerColumn}
          dropState={dragController?.dropState("deck")}
          visualColumnCap={deckInRail ? 3 : stacksLayout ? undefined : visualColumnCap}
          forceShowHeaders={phoneLayout}
          phoneToolbar={phoneLayout || tabletLayout}
          phoneLayoutDialog={phoneLayout || tabletLayout}
          // The narrow desktop rail keeps its layout controls behind one button,
          // so the empty Deck's card area stays on screen beneath them.
          layoutControls={deckInRail || stacksLayout ? "popover" : "inline"}
          // In Stacks the board's own grouping controls are its Sort, apart
          // from the builder's Layout choice.
          layoutControlsLabel={stacksLayout ? t("workspace.layout.sort") : undefined}
          phonePortraitDeckToolbar={responsiveLayout === "phone-portrait"}
          tabletMode={tabletLayout}
          compactPhoneDraft={draftPhoneLayout}
          compactDeckTypeCounts={phoneLayout}
          builderTouchVisualToolbar={builderTouchVisualToolbar}
          visualColumnCapValue={visualColumnCapDescriptor?.value}
          visualColumnCapMax={visualColumnCapDescriptor?.maximum}
          onVisualColumnCapChange={(next) => {
            if (interactionLocked) return;
            if (visualColumnCapDescriptor === undefined) return;
            publishPreferences({
              ...preferences,
              [visualColumnCapDescriptor.target]: {
                ...preferences[visualColumnCapDescriptor.target],
                [visualColumnCapDescriptor.orientation]: next,
              },
            });
          }}
          touchDragEnabled={touchDragEnabled}
          touchScrollEnabled={builderPhoneLayout || tabletLayout}
          desktopCardAreaMinHeight={desktopWorkspace && !deckInRail && !stacksLayout}
          cardAreaScroll={deckOwnsHeader}
          liftedSource={liftedSource}
          dropPlaceholder={zoneDropPlaceholder("deck")}
        />
      ) : (
        responsiveLayout === "desktop" ? (
          <>
            <h2 className="border-b border-hairline bg-surface-panel px-4 py-3 font-display text-base font-semibold text-fg">
              {t("workspace.count.deck", { count: counts.deck })}
            </h2>
            <PoolPanel
              onCardHover={onCardHover}
              controlledWorkspace={{
                pool,
                poolGroups,
                workspace: normalized,
                preferences: boardPreferences,
                filter,
                ordering: preferences[compactListZone],
                arrangementPending: pending[compactListZone],
                projection: compactProjection(compactListZone),
                visiblePoolIds,
                interactionLocked,
                onResort: filter === "combined"
                  ? undefined
                  : (next) => { void resortZone(orderingSource("list", filter), next); },
                onFilterChange: setFilter,
                onWorkspaceChange: (next) => { if (!interactionLocked) publishWorkspace(next); },
                compactPrimaryControls: <>
                  {filterControl(filter === "combined" ? "list:all" : orderingSource("list", filter))}
                  {compactBuilderPrimaryControls}
                </>,
                compactCount: phoneDraftTextLayout
                  ? <DeckTypeCounts counts={deckTypeCounts} compact />
                  : compactBuilderCount,
                compactTrailingControls: phoneDraftTextControls ?? compactBuilderTrailingControls,
                builderCompact: builderCompact || phoneDraftTextLayout,
              }}
            />
          </>
        ) : <>
          {!phoneLayout && !builderCompact && <h2 className="flex items-center gap-2 border-b border-hairline bg-surface-panel px-4 py-3 font-display text-base font-semibold text-fg">
            <span className="min-w-0 flex-1 truncate">{t("workspace.count.deck", { count: counts.deck })}</span>
            {tabletLayout && !builderCompact && (
              <button
                type="button"
                data-deck-collapse-toggle
                aria-expanded={!deckCollapsed}
                aria-label={deckCollapsed ? t("workspace.sideboard.expand", { count: counts.deck }) : t("workspace.sideboard.collapse")}
                onClick={() => setDeckCollapsed((collapsed) => !collapsed)}
                className="h-8 w-8 shrink-0 rounded-[6px] border border-hairline bg-slate-950/72 text-fg-muted"
              >
                <span aria-hidden="true">{deckCollapsed ? "▼" : "▲"}</span>
              </button>
            )}
          </h2>}
          {showDeckContents && (
            <PoolPanel
              onCardHover={onCardHover}
              controlledWorkspace={{
                pool,
                poolGroups,
                workspace: normalized,
                preferences: boardPreferences,
                filter,
                ordering: preferences[compactListZone],
                arrangementPending: pending[compactListZone],
                projection: compactProjection(compactListZone),
                visiblePoolIds,
                interactionLocked,
                onResort: filter === "combined"
                  ? undefined
                  : (next) => { void resortZone(orderingSource("list", filter), next); },
                onFilterChange: setFilter,
                onWorkspaceChange: (next) => { if (!interactionLocked) publishWorkspace(next); },
                compactPrimaryControls: <>
                  {filterControl(filter === "combined" ? "list:all" : orderingSource("list", filter))}
                  {compactBuilderPrimaryControls}
                </>,
                compactCount: phoneDraftTextLayout
                  ? <DeckTypeCounts counts={deckTypeCounts} compact />
                  : compactBuilderCount,
                compactTrailingControls: phoneDraftTextControls ?? compactBuilderTrailingControls,
                builderCompact: builderCompact || phoneDraftTextLayout,
              }}
            />
          )}
        </>
      )}
    </section>
  );
  // In the builder's rail layout the Pool fills the shared row without sizing it from the
  // full card list; in the Boards layout it shares the height below the Deck;
  // in the Columns layout it is one row of cards as tall as a card. While
  // drafting it is as tall as its cards, and the Deck beside it scrolls.
  const poolSection = (
    <section
      aria-label={t("workspace.zone.sideboard")}
      data-zone="sideboard"
      ref={desktopDeckRail ? dragController?.registerBoard("sideboard") : undefined}
      className={desktopDeckRail
        ? "min-h-0 min-w-0 overflow-y-auto overscroll-contain [contain:size]"
        : boardsLayout
        ? "flex min-h-0 min-w-0 flex-[2] flex-col"
        : poolStripCardWidth !== undefined
        ? "flex min-w-0 shrink-0 flex-col"
        : deckAsText
        ? "flex min-h-0 min-w-0 flex-1 flex-col"
        : tabletLayout
        ? "min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
        : "min-w-0"}
    >
      <CardPoolBoard
        {...boardMoves("sideboard")}
        deckOnlyIds={deckOnlyIds}
        poolSide={poolSide}
        heading={t("workspace.count.sideboard", { count: counts.sideboard })}
        trailingControls={<>
          {stacksLayout && (
            <PoolFilterChips
              options={filterOptions}
              filter={poolFilter}
              axis="colors"
              disabled={interactionLocked}
              onChange={setPoolFilter}
            />
          )}
          {/* The Inspector's filters stay open in their own rail. */}
          {!inspectorLayout && filterControl("board:sideboard")}
          {poolTrayToggle}
        </>}
        // Outside the editable builder the filters narrow both zones and show above them.
        toolbarPanel={editableBuilder ? poolFiltersPanel : undefined}
        zone="sideboard"
        pool={pool}
        poolGroups={poolGroups}
        workspace={normalized}
        preferences={preferences.sideboard}
        oppositeZonePreferences={preferences.deck}
        cardPreviewMode={inspectorLayout ? "none" : cardPreviewMode}
        // The Inspector shows the hovered card in its panel instead of a floating preview.
        onCardHover={inspectorLayout ? onCardHover : undefined}
        cardPreviewHoverDelayMs={0}
        visiblePoolIds={visiblePoolIds}
        arrangementPending={pending.sideboard}
        onResort={(next) => resortZone("board:sideboard", next)}
        onWorkspaceChange={portraitBuilder ? publishEditableBoardChange : publishWorkspace}
        onPreferencesChange={(next) => setBoardPreferences("sideboard", next)}
        interactionLocked={interactionLocked}
        dragController={dragController}
        registerBoard={desktopDeckRail ? undefined : dragController?.registerBoard("sideboard")}
        registerColumn={dragController?.registerColumn}
        dropState={dragController?.dropState("sideboard")}
        desktopCardAreaMinHeight={desktopWorkspace && poolStripCardWidth === undefined}
        maxColumnWidthPx={boardsLayout ? BOARDS_POOL_COLUMN_MAX_WIDTH_PX : undefined}
        cardAreaScroll={boardsLayout || deckAsText}
        stripCardWidthPx={poolStripCardWidth}
        // The drafting Pool shares the screen with the pack, so its toolbar keeps to one line.
        layoutControls={stacksLayout || desktopDraft ? "popover" : "inline"}
        layoutControlsLabel={stacksLayout ? t("workspace.layout.sort") : undefined}
        density={stacksLayout ? "dense" : "comfortable"}
        hideColumnHeaders={stacksLayout}
        touchScrollEnabled={!desktopWorkspace}
        touchDragEnabled={!desktopWorkspace}
        liftedSource={liftedSource}
        dropPlaceholder={zoneDropPlaceholder("sideboard")}
      />
    </section>
  );
  const foldablePool = poolTrayOpen ? poolSection : (
    <div
      data-pool-tray-collapsed
      className="flex shrink-0 items-center gap-3 rounded-card border border-hairline bg-black/18 px-4 py-1.5 text-fg"
    >
      <h2 className="min-w-0 flex-1 truncate font-display text-base font-semibold">
        {t("workspace.count.sideboard", { count: counts.sideboard })}
      </h2>
      {poolTrayToggle}
    </div>
  );
  // The Stacks and List layouts' right rail. Size-contained, so its contents
  // never stretch a page sized by its content. Only the middle scrolls: the
  // Layout choice (and the List's Deck controls) above and the footer below
  // keep their own space, so neither ever covers it.
  const deckSideRail = (
    label: string,
    content: ReactNode,
    footer: ReactNode,
    controls?: ReactNode,
    width: "narrow" | "wide" = "narrow",
  ) => (
    <aside
      aria-label={label}
      data-deck-side-rail={builderLayout}
      className={`flex shrink-0 flex-col overflow-hidden rounded-card border border-hairline bg-black/18 [contain:size] ${tabletLayout ? "w-[260px]" : width === "wide" ? "w-[360px]" : "w-[300px]"}`}
    >
      <div className="flex shrink-0 flex-col items-end gap-2 border-b border-hairline px-3 py-2">
        {builderLayoutSwitch}
        {controls}
      </div>
      <div data-deck-side-rail-scroll className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto overscroll-contain p-3">
        {content}
      </div>
      {footer && (
        <div data-deck-side-rail-footer className="shrink-0 border-t border-hairline p-3">{footer}</div>
      )}
    </aside>
  );
  const deckRailControls = (
    <div className="w-full space-y-2">
      <h2 className="font-display text-sm font-semibold text-fg">
        {t("workspace.count.deck", { count: counts.deck })}
      </h2>
      {deckControls}
    </div>
  );
  const editableBoards = inspectorLayout ? (
    <div
      data-workspace-composition="pool-first"
      data-builder-layout="inspector"
      className="flex min-h-0 min-w-0 flex-1 gap-3 overflow-hidden"
    >
      {/* Size-contained like the right rail, so the filters never stretch the page. */}
      <aside
        aria-label={t("workspace.filters.label")}
        data-inspector-filters
        className={`shrink-0 overflow-y-auto overscroll-contain rounded-card border border-hairline bg-black/18 [contain:size] ${tabletLayout ? "w-48" : "w-56"}`}
      >
        {renderPoolFilters("board:sideboard", "column")}
      </aside>
      {poolSection}
      {deckSideRail(t("workspace.inspector.rail"), inspectorRail, inspectorRailFooter, deckRailControls, "wide")}
    </div>
  ) : listLayout ? (
    <div
      data-workspace-composition="pool-first"
      data-builder-layout="list"
      className="flex min-h-0 min-w-0 flex-1 gap-3 overflow-hidden"
    >
      {poolSection}
      {deckSideRail(
        t("workspace.zone.deck"),
        listRail,
        listRailFooter,
        deckRailControls,
      )}
    </div>
  ) : stacksLayout ? (
    <div
      data-workspace-composition="pool-first"
      data-builder-layout="stacks"
      className="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-hidden"
    >
      <div className="flex min-h-0 min-w-0 flex-1 gap-3">
        {deck}
        {deckSideRail(t("workspace.stacks.rail"), stacksRail, stacksRailFooter)}
      </div>
      {foldablePool}
    </div>
  ) : columnsLayout ? (
    <div
      data-workspace-composition="pool-first"
      data-builder-layout="columns"
      className="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-hidden"
    >
      {poolSection}
      {deck}
    </div>
  ) : boardsLayout ? (
    <div
      data-workspace-composition="pool-first"
      data-builder-layout="boards"
      className="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-hidden"
    >
      {deck}
      {foldablePool}
    </div>
  ) : (
    <div
      data-workspace-composition="pool-first"
      data-builder-layout={builderLayoutSwitchShown ? "rail" : undefined}
      className={portraitBuilder
        ? "flex min-h-0 flex-1 flex-col gap-2 overflow-hidden"
        : `grid min-h-0 min-w-0 grid-cols-[minmax(0,2fr)_minmax(0,1fr)] gap-3 ${desktopDeckRail
          ? "flex-1 grid-rows-[minmax(min-content,1fr)] overflow-hidden"
          : landscapeBuilder ? "flex-1 overflow-hidden" : "overflow-y-auto"}`}
    >
      {poolSection}
      {portraitBuilder ? (
        <div data-builder-deck-rail className="flex max-h-[calc(45dvh_+_3.5rem)] min-h-0 shrink-0 flex-col border-t border-jade/30 bg-slate-950">
          <div id={deckPanelId} hidden={!builderDeckOpen} className="max-h-[45dvh] min-h-0 overflow-y-auto overscroll-contain">
            {builderDeckOpen && <>{deckSummary}{deck}</>}
          </div>
          <button
            type="button"
            aria-controls={deckPanelId}
            aria-expanded={builderDeckOpen}
            aria-labelledby={deckBarLabelId}
            aria-describedby={tabletDeckBarStatus ? deckBarStatusId : undefined}
            className="flex min-h-11 w-full shrink-0 items-center gap-3 bg-jade/10 px-4 py-2 text-left text-fg hover:bg-jade/15 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-jade"
            onClick={() => setBuilderDeckOpen((open) => !open)}
          >
            <span id={deckBarLabelId} className="shrink-0 font-display text-sm font-semibold">
              {t("workspace.deckBar", { count: counts.deck })}
            </span>
            <span id={deckBarStatusId} className="min-w-0 flex-1 text-xs text-fg-muted">
              {tabletDeckBarStatus}
            </span>
            <span aria-hidden="true" className={`size-2 shrink-0 border-b-2 border-r-2 border-jade ${builderDeckOpen ? "rotate-45" : "-rotate-[135deg]"}`} />
          </button>
        </div>
      ) : desktopDeckRail ? (
        <div data-builder-deck-rail className="flex min-w-0 flex-col gap-2">
          {/* The shared row's minimum includes the controls and the card scrollport,
              whose contents are size-contained just like the Pool's. */}
          <header className="shrink-0 space-y-2 px-2 pt-2">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="font-display text-sm font-semibold text-fg">
                {t("workspace.count.deck", { count: counts.deck })}
              </h2>
              {builderLayoutSwitch}
            </div>
            {deckControls}
          </header>
          {deck}
          <footer data-builder-deck-footer className="shrink-0 space-y-2">
            {deckSummary}
          </footer>
        </div>
      ) : (
        <div data-builder-deck-rail className={`flex min-w-0 flex-col gap-2 ${landscapeBuilder ? "min-h-0 overflow-y-auto overscroll-contain" : ""}`}>
          <div className="flex flex-wrap items-center gap-2 px-2 pt-2">
            <h2 className="font-display text-sm font-semibold text-fg">
              {t("workspace.count.deck", { count: counts.deck })}
            </h2>
            {builderLayoutSwitch}
          </div>
          {landscapeBuilder && deckSummary}
          {deck}
        </div>
      )}
    </div>
  );
  const phoneLayoutSwitch = editableBuilder && phoneLayout ? (
    <div
      role="group"
      aria-label={t("workspace.builderLayout.label")}
      data-phone-layout-switch
      className="inline-flex shrink-0 items-center gap-2 text-xs text-fg-muted"
    >
      <span aria-hidden="true">{t("workspace.builderLayout.label")}</span>
      <span className="inline-flex overflow-hidden rounded-[8px] border border-hairline bg-black/30 p-0.5">
        {DRAFT_PHONE_BUILDER_LAYOUTS.map((layout) => (
          <button
            key={layout}
            type="button"
            aria-pressed={preferences.phoneBuilderLayout === layout}
            disabled={interactionLocked}
            onClick={() => {
              if (interactionLocked || preferences.phoneBuilderLayout === layout) return;
              publishPreferences({ ...preferences, phoneBuilderLayout: layout });
            }}
            className={`min-h-11 min-w-11 rounded-[6px] px-3 text-xs font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${preferences.phoneBuilderLayout === layout ? "bg-jade/15 text-jade-text ring-1 ring-jade/35" : "text-fg-muted hover:bg-white/[0.06] hover:text-fg"}`}
          >
            {t(`workspace.phoneLayout.${layout}`)}
          </button>
        ))}
      </span>
      {layoutSettingsButton}
    </div>
  ) : null;
  // The phone Drawer layout: the Pool fills the screen as a card grid under its
  // search and color chips; the builder's Deck drawer covers the bottom.
  const editablePhoneDrawer = (
    <div data-phone-builder-layout="drawer" className="flex min-h-0 flex-1 flex-col">
      <div data-phone-pool-header className="flex shrink-0 flex-col gap-2 p-2">
        <div className="flex items-center gap-2">
          <PoolSearchInput
            filter={poolFilter}
            disabled={interactionLocked}
            onChange={setPoolFilter}
            className="min-h-11 min-w-11 flex-1"
          />
          {phoneLayoutSwitch}
        </div>
        <div className="flex items-start gap-2">
          <div className="min-w-0 flex-1">
            <PoolFilterChips options={filterOptions} filter={poolFilter} axis="colors" disabled={interactionLocked} onChange={setPoolFilter} />
          </div>
          {filterControl("board:sideboard")}
        </div>
      </div>
      <section
        aria-label={t("workspace.zone.sideboard")}
        data-zone="sideboard"
        className="flex min-h-0 min-w-0 flex-1 flex-col"
      >
        <CardPoolBoard
          {...boardMoves("sideboard")}
          deckOnlyIds={deckOnlyIds}
          heading={t("workspace.count.sideboard", { count: counts.sideboard })}
          toolbarPanel={poolFiltersPanel}
          zone="sideboard"
          pool={pool}
          poolGroups={poolGroups}
          workspace={normalized}
          preferences={preferences.sideboard}
          oppositeZonePreferences={preferences.deck}
          cardPreviewMode={cardPreviewMode}
          cardPreviewHoverDelayMs={0}
          visiblePoolIds={visiblePoolIds}
          arrangementPending={pending.sideboard}
          onResort={(next) => resortZone("board:sideboard", next)}
          onWorkspaceChange={publishWorkspace}
          onPreferencesChange={(next) => setBoardPreferences("sideboard", next)}
          interactionLocked={interactionLocked}
          // A tap moves a card; the drawer is no drop target, so the grid has no drag.
          // Its grouping, order and column count fold into one Sort popover, so
          // the toolbar costs a single line.
          layoutControls="popover"
          layoutControlsLabel={t("workspace.layout.sort")}
          density="dense"
          gridColumns={3}
          cardAreaScroll
        />
      </section>
    </div>
  );
  const editablePhone = phoneDrawer ? editablePhoneDrawer : (
    <div className="flex min-h-0 flex-1 flex-col">
      <div data-phone-builder-actions className="flex shrink-0 flex-wrap items-center justify-between">
        {phoneActions}
        <div className="px-2">{phoneLayoutSwitch}</div>
      </div>
      <PoolPanel
        onCardHover={onCardHover}
        controlledWorkspace={{
          pool,
          poolGroups,
          workspace: normalized,
          preferences: boardPreferences,
          filter: compactZone,
          // Each tab shows its own zone's grouping and order; filters belong to the Pool.
          ordering: preferences[compactZone],
          arrangementPending: pending[compactZone],
          projection: compactProjection(compactZone),
          visiblePoolIds: compactZone === "sideboard" ? visiblePoolIds : undefined,
          interactionLocked,
          onResort: (next) => { void resortZone(orderingSource("list", compactZone), next); },
          onFilterChange: (next) => { if (next !== "combined") setCompactZone(next); },
          onWorkspaceChange: publishWorkspace,
          compactPrimaryControls: compactZone === "sideboard" ? filterControl("list:sideboard") : undefined,
          filterPanel: compactZone === "sideboard" ? poolFiltersPanel : undefined,
          builderCompact: true,
          builderTabs: { basicIds: phoneDeckBasicIds, deckSection: phoneDeckSection },
        }}
      />
      {phoneAnalysis}
    </div>
  );

  return (
    <>
    {phoneWorkspaceOverlayOpen && (
      <div
        aria-hidden="true"
        data-mobile-workspace-scrim
        className="fixed inset-0 z-30 bg-slate-950 touch-none overscroll-contain"
        onWheel={(event) => event.preventDefault()}
      />
    )}
    <section
      ref={workspaceShellRef}
      aria-label={t("workspace.shell.label")}
      data-responsive-workspace-layout={responsiveLayout}
      className={mobileOverlayActive
        ? mobileWorkspaceOpen
          ? "fixed z-[35] flex min-h-0 flex-col overflow-hidden overscroll-contain rounded-card bg-slate-950 text-fg shadow-panel"
          : "hidden"
        : responsiveLayout === "desktop"
          ? `relative flex min-h-0 w-full flex-col overflow-hidden rounded-card surface-card text-fg shadow-panel ${editableBuilder ? "flex-1" : ""}`
          : builderPhonePortraitLayout
            ? "relative flex h-full min-h-0 w-full flex-col overflow-y-auto overscroll-contain rounded-card surface-card text-fg shadow-panel"
          : "relative flex h-full min-h-0 w-full flex-col overflow-hidden rounded-card surface-card text-fg shadow-panel"}
      style={mobileOverlayActive && mobileWorkspaceOpen
        ? responsiveLayout === "phone-landscape"
          ? { inset: "58px 9px 58px", padding: responsiveContext === "draft" ? 4 : 6 }
          : { inset: "52px 9px 112px", padding: responsiveContext === "draft" ? 4 : 7 }
        : undefined}
    >
      {filterActive && filteredPool === null && (
        <div role="alert" className="shrink-0 px-3 py-1 text-sm text-amber-300">{t("limitedDeck.filterUnavailable")}</div>
      )}
      {!editableBuilder && poolFiltersPanel}
      {responsiveContext === "draft" && !desktopDraft && (!mobileOverlayActive || mobileWorkspaceOpen) && (
        <DraftPicksSummary
          pool={pool}
          colorCounts={poolGroups.color_counts}
          candidateCards={candidateCards}
          activatedEffectIds={activatedEffectIds}
          presentation="compact"
        />
      )}
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        {interactionLocked ? t("workspace.locked") : dragController?.announcement ?? ""}
      </div>
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        {moveAnnouncement}
      </div>
      <fieldset disabled={interactionLocked} className="contents">
        {editableBuilder ? (phoneLayout ? editablePhone : editableBoards)
          : desktopDraft ? (
          <div
            data-workspace-composition="pool-first"
            className="grid min-w-0 grid-cols-[minmax(0,2fr)_minmax(0,1fr)] gap-3"
          >
            {poolSection}
            <div data-draft-deck-rail className="flex min-w-0 flex-col gap-2">
              <DraftPicksSummary
                pool={pool}
                colorCounts={poolGroups.color_counts}
                candidateCards={candidateCards}
                activatedEffectIds={activatedEffectIds}
              />
              {deck}
            </div>
          </div>
        ) : collapsedComposition ? (
          <div
            data-workspace-composition="collapsed"
            style={{
              "--collapsed-sideboard-card-width": `${DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX}px`,
            } as CSSProperties}
            className={collapsedLayout.className}
          >
            {deck}
            {!phoneDraftTextLayout && !deckCollapsed && !builderCompact && <section
              aria-label={t("workspace.zone.sideboard")}
              data-zone="sideboard"
              className={tabletPortraitLayout
                ? sideboardCollapsed || tabletPortraitDraft
                  ? "h-full min-h-0 min-w-0"
                  : "absolute inset-0 z-20 min-h-0 min-w-0"
                : builderPhoneLandscapeLayout || tabletLandscapeLayout || draftPhoneLayout
                ? "h-full min-h-0 min-w-0"
                : builderPhonePortraitLayout
                  ? "min-w-0 shrink-0"
                  : "min-w-0"}
            >
              <CompactSideboard
                deckOnlyIds={deckOnlyIds}
                {...boardMoves("sideboard")}
                pool={pool}
                poolGroups={poolGroups}
                visiblePoolIds={visiblePoolIds}
                workspace={normalized}
                preferences={boardPreferences}
                interactionLocked={interactionLocked}
                dropActive={sideboardDropActive}
                registerCardArea={dragController?.registerCollapsedSideboard}
                collapsed={sideboardCollapsed}
                {...(dragController === undefined ? {} : { dragController })}
                onToggle={toggleSideboard}
                poolSide={poolSide}
                onWorkspaceChange={(next) => interactionLocked ? false : publishWorkspace(next)}
                onCardHover={interactionLocked ? undefined : onCardHover}
                responsiveLayout={responsiveLayout}
                responsiveContext={responsiveContext}
                visualColumnCap={responsiveContext === "draft" && responsiveLayout !== "desktop"
                  ? visualColumnCap
                  : undefined}
                visualColumnWidth={responsiveContext === "draft" && responsiveLayout !== "desktop"
                  ? deckVisualColumnWidth
                  : undefined}
                touchDragEnabled={touchDragEnabled}
                liftedSource={liftedSource}
                dropPlaceholder={zoneDropPlaceholder("sideboard")}
              />
            </section>}
          </div>
        ) : (
          <div
            data-workspace-composition="expanded"
            className="flex min-w-0 flex-col gap-4"
          >
            {deck}
            <section
              aria-label={t("workspace.zone.sideboard")}
              data-zone="sideboard"
              className="min-w-0"
            >
          <CardPoolBoard
            {...boardMoves("sideboard")}
            deckOnlyIds={deckOnlyIds}
            heading={t("workspace.count.sideboard", { count: counts.sideboard })}
            trailingControls={(
              <>
              {filterControl("board:sideboard")}
              <button
                type="button"
                aria-label={t("workspace.sideboard.collapse")}
                title={t("workspace.sideboard.collapse")}
                aria-expanded={true}
                disabled={interactionLocked}
                onClick={toggleSideboard}
                className="h-9 w-9 shrink-0 rounded-[6px] border border-hairline bg-slate-950/72 text-fg-muted transition-colors hover:border-hairline-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-jade/30 disabled:cursor-not-allowed disabled:opacity-40"
              >
                <span
                  aria-hidden="true"
                  className={tabletLandscapeLayout ? "block rotate-90" : "block"}
                >
                  ▲
                </span>
              </button>
              </>
            )}
            zone="sideboard"
            pool={pool}
            poolGroups={poolGroups}
            workspace={normalized}
            preferences={preferences.sideboard}
            cardPreviewMode={cardPreviewMode}
            cardPreviewHoverDelayMs={0}
            oppositeZonePreferences={preferences.deck}
            visiblePoolIds={visiblePoolIds}
            arrangementPending={pending.sideboard}
            onResort={(next) => resortZone("board:sideboard", next)}
            onWorkspaceChange={publishWorkspace}
            onPreferencesChange={(next) => setBoardPreferences("sideboard", next)}
            interactionLocked={interactionLocked}
            dragController={dragController}
            registerBoard={dragController?.registerBoard("sideboard")}
            registerColumn={dragController?.registerColumn}
            dropState={dragController?.dropState("sideboard")}
            forceShowHeaders={phoneLayout}
            phoneToolbar={phoneLayout}
            touchDragEnabled={touchDragEnabled}
            touchScrollEnabled={builderPhoneLayout}
            desktopCardAreaMinHeight={responsiveLayout === "desktop"}
            liftedSource={liftedSource}
            dropPlaceholder={zoneDropPlaceholder("sideboard")}
          />
            </section>
          </div>
        )}
      </fieldset>
      {liftedDrag !== null && dragController !== undefined && (
        <LiftedDragCard
          key={liftedDrag.token}
          lifted={liftedDrag}
          registerElement={dragController.registerLiftedElement}
        />
      )}
    </section>
    {mobileOverlayActive && (
      <>
      <div
        data-mobile-workspace-summary
        className={responsiveLayout === "phone-landscape"
          ? "fixed bottom-0 left-[9px] z-[41] flex min-h-[58px] w-[calc(32.5%_-_12px)] items-center gap-1 overflow-x-auto whitespace-nowrap border border-hairline bg-slate-900 px-2.5 text-[10px] text-fg-muted"
          : "fixed inset-x-[9px] bottom-[calc(73px_+_env(safe-area-inset-bottom))] z-[41] flex min-h-[39px] items-center gap-1 overflow-x-auto whitespace-nowrap rounded-t-[8px] border border-hairline bg-slate-900 px-2.5 text-[10px] text-fg-muted"}
      >
        <span data-mobile-deck-count className="shrink-0">
          <strong className="text-fg">{t("workspace.zone.deck")}</strong> {counts.deck}
        </span>
        <span data-mobile-sideboard-count className="shrink-0">
          <strong className="text-fg">{t("workspace.zone.sideboard")}</strong> {counts.sideboard}
        </span>
        {responsiveContext === "draft" && !mobileWorkspaceOpen && (
          <DraftPicksInlineCurve
            pool={pool}
            candidateCards={candidateCards}
            activatedEffectIds={activatedEffectIds}
          />
        )}
        <span className="flex-1" />
        <button
          type="button"
          aria-expanded={mobileWorkspaceOpen}
          disabled={interactionLocked}
          onClick={() => onMobileWorkspaceOpenChange?.(!mobileWorkspaceOpen)}
          className="min-h-8 shrink-0 whitespace-nowrap text-jade disabled:cursor-not-allowed disabled:opacity-40"
        >
          {mobileWorkspaceOpen ? t("workspace.shell.hide") : t("workspace.shell.show")}
        </button>
      </div>
      </>
    )}
    </>
  );
}
