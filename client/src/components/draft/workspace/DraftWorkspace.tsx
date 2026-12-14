import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";

import type { DraftCardInstance, DraftPoolGroups } from "../../../adapter/draft-adapter";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import type { CardHoverInfo } from "../../card/CardPreview";
import { PoolPanel } from "../PoolPanel";
import { CardPoolBoard } from "./CardPoolBoard";
import { CompactSideboard } from "./CompactSideboard";
import { DeckTypeCounts } from "./DeckTypeCounts";
import { LiftedDragCard } from "./LiftedDragCard";
import type {
  DraftWorkspaceDragController,
  DraftWorkspaceLiftedDrag,
  TargetResolution,
} from "./useDraftWorkspaceDrag";
import type { WorkspaceDropPlaceholderTarget, WorkspaceLiftedSource } from "./WorkspaceCard";
import { normalizeWorkspaceForBoardGeometry, resolveWorkspaceRow } from "./workspacePlacement";
import type { DraftWorkspaceFilter, DraftWorkspaceState, DraftZone } from "./types";
import type {
  DraftBoardPreferences,
  DraftBoardSort,
  DraftWorkspacePreferences,
  DraftWorkspaceView,
  ResponsiveDraftLayout,
} from "./workspacePreferences";
import {
  DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX,
  resolveDraftWorkspaceSideboardCollapsed,
  resolveDraftWorkspaceVisualColumnCap,
  resolveDraftWorkspaceView,
} from "./workspacePreferences";

const DESKTOP_DRAFT_COLLAPSED_SIDEBOARD_SCALE = 0.8;

type VisualColumnCapOrientation = "portrait" | "landscape";
type VisualColumnCapPreferenceTarget = "phoneDeckVisualColumnCaps" | "tabletDeckVisualColumnCaps";

interface VisualColumnCapDescriptor {
  value: number;
  maximum: number;
  orientation: VisualColumnCapOrientation;
  target: VisualColumnCapPreferenceTarget;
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
  workspace: DraftWorkspaceState;
  preferences: DraftWorkspacePreferences;
  interactionLocked?: boolean;
  dragController?: DraftWorkspaceDragController;
  deckControls?: ReactNode;
  compactDeckControls?: ReactNode;
  deckSummary?: ReactNode;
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
  onWorkspaceChange(next: DraftWorkspaceState): void | boolean;
  onPreferencesChange(next: DraftWorkspacePreferences): void;
  onCardHover?(info: CardHoverInfo | null): void;
  responsiveLayout?: ResponsiveDraftLayout;
  mobileOverlay?: boolean;
  mobileWorkspaceOpen?: boolean;
  onMobileWorkspaceOpenChange?(open: boolean): void;
  responsiveContext?: "draft" | "builder";
}

export function DraftWorkspace({
  pool,
  poolGroups,
  workspace,
  preferences,
  interactionLocked = false,
  dragController,
  deckControls,
  compactDeckControls,
  deckSummary,
  tabletDeckBarStatus,
  phoneActions,
  phoneDeckSection,
  phoneAnalysis,
  phoneDeckBasicIds,
  deckOnlyIds,
  fixedPool = false,
  onWorkspaceChange,
  onPreferencesChange,
  onCardHover,
  responsiveLayout = "desktop",
  mobileOverlay = false,
  mobileWorkspaceOpen = false,
  onMobileWorkspaceOpenChange,
  responsiveContext = "draft",
}: DraftWorkspaceProps) {
  const { t } = useTranslation(["draft", "common"]);
  const [compactZone, setCompactZone] = useState<DraftZone>("sideboard");
  const [builderDeckOpen, setBuilderDeckOpen] = useState(false);
  const deckPanelId = useId();
  const deckBarLabelId = useId();
  const deckBarStatusId = useId();
  const [moveFocus, setMoveFocus] = useState<{ zone: DraftZone; instanceId: string } | null>(null);
  const editableBuilder = responsiveContext === "builder" && !fixedPool;
  const [filter, setFilter] = useState<DraftWorkspaceFilter>("deck");
  const [compactSort, setCompactSort] = useState<DraftBoardSort>(preferences.deck.sort);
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
  const desktopDeckRail = editableBuilder && desktopWorkspace;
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
  const deckTypeCounts = pool.reduce(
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
  const visualColumnCap = resolveDraftWorkspaceVisualColumnCap(
    responsiveLayout,
    responsiveContext,
    preferences.phoneDeckVisualColumnCaps,
    preferences.tabletDeckVisualColumnCaps,
  );
  const visualColumnCapDescriptor: VisualColumnCapDescriptor | undefined = visualColumnCap === undefined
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
  const collapsedSideboardCardWidth = responsiveContext === "draft" && responsiveLayout === "desktop"
    ? `clamp(${208 * DESKTOP_DRAFT_COLLAPSED_SIDEBOARD_SCALE}px, 16vw, ${DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX * DESKTOP_DRAFT_COLLAPSED_SIDEBOARD_SCALE}px)`
    : `${DRAFT_WORKSPACE_COLLAPSED_SIDEBOARD_CARD_WIDTH_PX}px`;
  const collapsedCompositionClass = phoneDraftTextLayout
    ? "flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
    : builderCompact
    ? tabletLayout
      ? "flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
      : "h-full min-h-0 min-w-0"
    : tabletPortraitLayout
    ? sideboardCollapsed
      ? "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_48px] gap-2"
      : "relative h-full min-h-0 min-w-0"
    : draftPhoneLayout && responsiveLayout === "phone-portrait"
      ? sideboardCollapsed
        ? "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_48px] gap-2"
        : "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_minmax(168px,42%)] gap-2"
    : builderPhonePortraitLayout
    ? "flex min-h-full min-w-0 flex-col gap-2"
    : expandedDraftLandscapeLayout
    ? "grid h-full min-h-0 min-w-0 grid-cols-1 grid-rows-[minmax(0,1fr)_minmax(152px,32vh)] gap-2"
    : (builderPhoneLayout || tabletLandscapeLayout) && !sideboardCollapsed
    ? responsiveLayout === "phone-landscape"
      ? "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_172px] gap-2"
      : responsiveLayout === "tablet-landscape"
        ? "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_196px] gap-2"
      : "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_minmax(152px,32vh)] gap-2"
    : responsiveLayout === "desktop"
    ? "grid min-w-0 grid-cols-1 gap-[clamp(4px,1vw,16px)] lg:grid-cols-[minmax(0,1fr)_minmax(0,calc(var(--collapsed-sideboard-card-width)_+_2px))]"
    : responsiveLayout === "phone-landscape"
      ? responsiveContext === "builder"
        ? "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_40px] gap-2"
        : sideboardCollapsed
          ? "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_48px] gap-2"
          : "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_112px] gap-2"
      : responsiveLayout === "phone-portrait"
        ? responsiveContext === "builder"
          ? "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_auto] gap-2"
          : "grid h-full min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_150px] gap-2"
        : "grid h-full min-h-0 min-w-0 grid-cols-[minmax(0,1fr)_48px] gap-2";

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

  const setBoardPreferences = (zone: DraftZone, next: DraftBoardPreferences) => {
    if (interactionLocked) return;
    onPreferencesChange({ ...preferences, [zone]: next });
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
  const boardFocus = (zone: DraftZone) => ({
    focusInstanceId: moveFocus?.zone === zone && normalized.placements[moveFocus.instanceId]?.zone === zone
      ? moveFocus.instanceId
      : undefined,
    onCrossZoneFocus: (destination: DraftZone, instanceId: string) => {
      if (!editableBuilder && destination === "sideboard" && sideboardCollapsed && !desktopWorkspace) {
        toggleSideboard();
      }
      setMoveFocus({ zone: destination, instanceId });
    },
    onFocusRestored: () => setMoveFocus(null),
  });
  useLayoutEffect(() => {
    if (moveFocus !== null && normalized.placements[moveFocus.instanceId]?.zone !== moveFocus.zone) {
      setMoveFocus(null);
    }
  }, [moveFocus, normalized]);
  const portraitBuilder = editableBuilder && tabletPortraitLayout;
  const landscapeBuilder = editableBuilder && tabletLandscapeLayout;
  const crossZoneDirection = editableBuilder && (desktopWorkspace || landscapeBuilder)
    ? "horizontal"
    : "vertical";
  const publishEditableBoardChange = (next: DraftWorkspaceState) => {
    if (onWorkspaceChange(next) === false) return false;
    if (portraitBuilder && Object.entries(next.placements).some(([id, placement]) => (
      placement.zone === "deck" && normalized.placements[id]?.zone === "sideboard"
    ))) {
      setBuilderDeckOpen(true);
    }
    return true;
  };
  const deck = (
    <section
      aria-label={t("workspace.zone.deck")}
      data-zone="deck"
      ref={desktopDeckRail ? dragController?.registerBoard("deck") : undefined}
      data-builder-deck-scroll={desktopDeckRail ? "" : undefined}
      className={desktopDeckRail
        ? "min-h-40 min-w-0 flex-1 overflow-auto overscroll-contain [contain:size]"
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
          {...boardFocus("deck")}
          deckOnlyIds={deckOnlyIds}
          crossZoneDirection={crossZoneDirection}
          heading={editableBuilder || phoneLayout || (responsiveContext === "builder" && tabletLayout)
            ? undefined
            : t("workspace.count.deck", { count: counts.deck })}
          deckTypeCounts={editableBuilder ? undefined : deckTypeCounts}
          deckControls={desktopDeckRail ? undefined : deckControls}
          trailingControls={phoneDraftVisualControls ?? visualBuilderControls}
          zone="deck"
          pool={pool}
          poolGroups={poolGroups}
          workspace={normalized}
          preferences={preferences.deck}
          cardPreviewMode={cardPreviewMode}
          cardPreviewHoverDelayMs={0}
          oppositeZonePreferences={preferences.sideboard}
          onWorkspaceChange={portraitBuilder ? publishEditableBoardChange : onWorkspaceChange}
          onPreferencesChange={(next) => setBoardPreferences("deck", next)}
          interactionLocked={interactionLocked}
          dragController={dragController}
          registerBoard={desktopDeckRail ? undefined : dragController?.registerBoard("deck")}
          registerColumn={dragController?.registerColumn}
          dropState={dragController?.dropState("deck")}
          visualColumnCap={editableBuilder && desktopWorkspace ? 3 : visualColumnCap}
          forceShowHeaders={phoneLayout}
          phoneToolbar={phoneLayout || tabletLayout}
          phoneLayoutDialog={phoneLayout || tabletLayout}
          // The narrow desktop rail keeps its layout controls behind one button,
          // so the empty Deck's card area stays on screen beneath them.
          layoutControls={desktopDeckRail ? "popover" : "inline"}
          phonePortraitDeckToolbar={responsiveLayout === "phone-portrait"}
          tabletMode={tabletLayout}
          responsiveDraftGrouping={responsiveContext === "draft" && (phoneLayout || tabletLayout)}
          compactPhoneDraft={draftPhoneLayout}
          compactDeckTypeCounts={phoneLayout}
          builderTouchVisualToolbar={builderTouchVisualToolbar}
          visualColumnCapValue={visualColumnCapDescriptor?.value}
          visualColumnCapMax={visualColumnCapDescriptor?.maximum}
          onVisualColumnCapChange={(next) => {
            if (interactionLocked) return;
            if (visualColumnCapDescriptor === undefined) return;
            onPreferencesChange({
              ...preferences,
              [visualColumnCapDescriptor.target]: {
                ...preferences[visualColumnCapDescriptor.target],
                [visualColumnCapDescriptor.orientation]: next,
              },
            });
          }}
          touchDragEnabled={touchDragEnabled}
          touchScrollEnabled={builderPhoneLayout || tabletLayout}
          desktopCardAreaMinHeight={desktopWorkspace && !desktopDeckRail}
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
                sort: compactSort,
                onFilterChange: setFilter,
                onSortChange: setCompactSort,
                onWorkspaceChange: (next) => { if (!interactionLocked) onWorkspaceChange(next); },
                compactPrimaryControls: compactBuilderPrimaryControls,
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
                sort: compactSort,
                onFilterChange: setFilter,
                onSortChange: setCompactSort,
                onWorkspaceChange: (next) => { if (!interactionLocked) onWorkspaceChange(next); },
                compactPrimaryControls: compactBuilderPrimaryControls,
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
  const editableBoards = (
    <div
      data-workspace-composition="pool-first"
      className={portraitBuilder
        ? "flex min-h-0 flex-1 flex-col gap-2 overflow-hidden"
        : `grid min-h-0 min-w-0 grid-cols-[minmax(0,2fr)_minmax(0,1fr)] gap-3 ${desktopDeckRail
          ? "flex-1 grid-rows-[minmax(min-content,1fr)] overflow-hidden"
          : landscapeBuilder ? "flex-1 overflow-hidden" : "overflow-y-auto"}`}
    >
      {/* The Pool fills the shared row without sizing it from the full card list. */}
      <section
        aria-label={t("workspace.zone.sideboard")}
        data-zone="sideboard"
        ref={desktopDeckRail ? dragController?.registerBoard("sideboard") : undefined}
        className={desktopDeckRail
          ? "min-h-0 min-w-0 overflow-y-auto overscroll-contain [contain:size]"
          : tabletLayout
          ? "min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
          : "min-w-0"}
      >
        <CardPoolBoard
          {...boardFocus("sideboard")}
          deckOnlyIds={deckOnlyIds}
          crossZoneDirection={crossZoneDirection}
          heading={t("workspace.count.sideboard", { count: counts.sideboard })}
          zone="sideboard"
          pool={pool}
          poolGroups={poolGroups}
          workspace={normalized}
          preferences={preferences.sideboard}
          oppositeZonePreferences={preferences.deck}
          cardPreviewMode={cardPreviewMode}
          cardPreviewHoverDelayMs={0}
          onWorkspaceChange={portraitBuilder ? publishEditableBoardChange : onWorkspaceChange}
          onPreferencesChange={(next) => setBoardPreferences("sideboard", next)}
          interactionLocked={interactionLocked}
          dragController={dragController}
          registerBoard={desktopDeckRail ? undefined : dragController?.registerBoard("sideboard")}
          registerColumn={dragController?.registerColumn}
          dropState={dragController?.dropState("sideboard")}
          desktopCardAreaMinHeight={desktopWorkspace}
          touchScrollEnabled={!desktopWorkspace}
          touchDragEnabled={!desktopWorkspace}
          liftedSource={liftedSource}
          dropPlaceholder={zoneDropPlaceholder("sideboard")}
        />
      </section>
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
            <h2 className="font-display text-sm font-semibold text-fg">
              {t("workspace.count.deck", { count: counts.deck })}
            </h2>
            {deckControls}
          </header>
          {deck}
          <footer data-builder-deck-footer className="shrink-0 space-y-2">
            {deckSummary}
          </footer>
        </div>
      ) : (
        <div data-builder-deck-rail className={`flex min-w-0 flex-col gap-2 ${landscapeBuilder ? "min-h-0 overflow-y-auto overscroll-contain" : ""}`}>
          <h2 className="px-2 pt-2 font-display text-sm font-semibold text-fg">
            {t("workspace.count.deck", { count: counts.deck })}
          </h2>
          {landscapeBuilder && deckSummary}
          {deck}
        </div>
      )}
    </div>
  );
  const editablePhone = (
    <div className="flex min-h-0 flex-1 flex-col">
      {phoneActions}
      <PoolPanel
        onCardHover={onCardHover}
        controlledWorkspace={{
          pool,
          poolGroups,
          workspace: normalized,
          preferences: boardPreferences,
          filter: compactZone,
          sort: preferences[compactZone].sort,
          onFilterChange: (next) => { if (next !== "combined") setCompactZone(next); },
          onSortChange: (sort) => setBoardPreferences(compactZone, { ...preferences[compactZone], sort }),
          onWorkspaceChange,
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
          ? `relative flex min-h-0 w-full flex-col overflow-hidden rounded-card surface-card text-fg shadow-panel ${desktopDeckRail ? "flex-1" : ""}`
          : builderPhonePortraitLayout
            ? "relative flex h-full min-h-0 w-full flex-col overflow-y-auto overscroll-contain rounded-card surface-card text-fg shadow-panel"
          : "relative flex h-full min-h-0 w-full flex-col overflow-hidden rounded-card surface-card text-fg shadow-panel"}
      style={mobileOverlayActive && mobileWorkspaceOpen
        ? responsiveLayout === "phone-landscape"
          ? { inset: "58px 9px 58px", padding: responsiveContext === "draft" ? 4 : 6 }
          : { inset: "52px 9px 112px", padding: responsiveContext === "draft" ? 4 : 7 }
        : undefined}
    >
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        {interactionLocked ? t("workspace.locked") : dragController?.announcement ?? ""}
      </div>
      <fieldset disabled={interactionLocked} className="contents">
        {editableBuilder ? (phoneLayout ? editablePhone : editableBoards)
          : sideboardCollapsed || builderPhoneLayout || draftPhoneLayout || tabletLayout ? (
          <div
            data-workspace-composition="collapsed"
            style={{
              "--collapsed-sideboard-card-width": collapsedSideboardCardWidth,
            } as CSSProperties}
            className={collapsedCompositionClass}
          >
            {deck}
            {!phoneDraftTextLayout && !deckCollapsed && !builderCompact && <section
              aria-label={t("workspace.zone.sideboard")}
              data-zone="sideboard"
              className={tabletPortraitLayout
                ? sideboardCollapsed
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
                {...boardFocus("sideboard")}
                pool={pool}
                poolGroups={poolGroups}
                workspace={normalized}
                preferences={boardPreferences}
                interactionLocked={interactionLocked}
                dropActive={sideboardDropActive}
                registerCardArea={dragController?.registerCollapsedSideboard}
                collapsed={sideboardCollapsed}
                {...(dragController === undefined ? {} : { dragController })}
                onToggle={toggleSideboard}
                onWorkspaceChange={(next) => interactionLocked ? false : onWorkspaceChange(next)}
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
            {...boardFocus("sideboard")}
            deckOnlyIds={deckOnlyIds}
            heading={t("workspace.count.sideboard", { count: counts.sideboard })}
            trailingControls={(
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
            )}
            zone="sideboard"
            pool={pool}
            poolGroups={poolGroups}
            workspace={normalized}
            preferences={preferences.sideboard}
            cardPreviewMode={cardPreviewMode}
            cardPreviewHoverDelayMs={0}
            oppositeZonePreferences={preferences.deck}
            onWorkspaceChange={onWorkspaceChange}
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
