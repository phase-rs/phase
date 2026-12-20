import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type RefCallback,
} from "react";
import { useTranslation } from "react-i18next";
import { useLiveAnnouncement } from "./useLiveAnnouncement";

import type { DraftCardInstance, DraftPoolGroups, PoolListingGroup } from "../../../adapter/draft-adapter";
import { HoverCardPreview } from "../../card/HoverCardPreview";
import type { InspectedCardInfo } from "./CardInspector";
import { CardPoolColumn, CardPoolColumnHeader } from "./CardPoolColumn";
import type { DeckTypeCountsProps } from "./DeckTypeCounts";
import { DraftWorkspaceToolbar } from "./DraftWorkspaceToolbar";
import {
  buildCardPoolBoardModel,
  activateWorkspaceInstance,
  moveWorkspaceInstance,
  normalizeWorkspaceMoveTarget,
  rebuildWorkspaceZoneRows,
  resolveAvailableBoardSort,
  resolveWorkspaceArrangedDestination,
  type WorkspaceBoardModel,
  type WorkspaceCardEntryModel,
  type WorkspaceDropState,
  type WorkspaceMoveTarget,
} from "./workspacePlacement";
import type { DraftWorkspaceState, DraftZone } from "./types";
import { resolveBoardOrdering } from "./workspacePreferences";
import { useArrangementFocus } from "./useArrangementFocus";
import type { DraftBoardPreferences, DraftCardPreviewMode } from "./workspacePreferences";
import type {
  DraftWorkspaceDragController,
  WorkspaceDragPreviewImage,
  WorkspaceDragSource,
} from "./useDraftWorkspaceDrag";
import {
  WorkspaceCard,
  WorkspaceDropPlaceholder,
  type WorkspaceDropPlaceholderTarget,
  type WorkspaceLiftedSource,
} from "./WorkspaceCard";

export interface CrossZoneMove {
  zone: DraftZone;
  instanceId: string;
  source: "keyboard" | "activation";
}

export interface BoardMoveProps {
  pendingMove?: CrossZoneMove;
  onCrossZoneMove?(move: CrossZoneMove): void;
  onMoveHandled?(): void;
}

export interface CardPoolBoardProps extends BoardMoveProps {
  heading?: string;
  /** The engine's Deck-only virtual copies; a move never sends one to the Pool. */
  deckOnlyIds: ReadonlySet<string>;
  /**
   * Where the other zone sits, for Ctrl+Shift+Arrow moves: beside this board,
   * below the Deck (vertical), or above the Deck (vertical-pool-above).
   */
  crossZoneDirection?: "horizontal" | "vertical" | "vertical-pool-above";
  deckTypeCounts?: DeckTypeCountsProps["counts"];
  deckControls?: ReactNode;
  trailingControls?: ReactNode;
  zone: DraftZone;
  pool: readonly DraftCardInstance[];
  poolGroups: DraftPoolGroups;
  workspace: DraftWorkspaceState;
  preferences: DraftBoardPreferences;
  arrangementPending?: boolean;
  cardPreviewMode: DraftCardPreviewMode;
  cardPreviewHoverDelayMs: number;
  oppositeZonePreferences?: DraftBoardPreferences;
  dropState?: WorkspaceDropState;
  interactionLocked?: boolean;
  dragController?: DraftWorkspaceDragController;
  registerBoard?: RefCallback<HTMLElement>;
  registerColumn?(zone: DraftZone, column: number): RefCallback<HTMLElement>;
  visualColumnCap?: number;
  forceShowHeaders?: boolean;
  phoneToolbar?: boolean;
  phoneLayoutDialog?: boolean;
  layoutControls?: "inline" | "popover";
  /** The name of the button that opens the layout controls; "Layout" unless given. */
  layoutControlsLabel?: string;
  /**
   * How much room the board leaves around its cards: "dense" halves the padding,
   * for a layout that has to fit two rows of stacks and a tray on one screen.
   */
  density?: "comfortable" | "dense";
  /** Leaves out the column headers whatever the board's preference, as a tray does. */
  hideColumnHeaders?: boolean;
  phonePortraitDeckToolbar?: boolean;
  tabletMode?: boolean;
  compactPhoneDraft?: boolean;
  compactDeckTypeCounts?: boolean;
  builderTouchVisualToolbar?: boolean;
  visualColumnCapValue?: number;
  visualColumnCapMax?: number;
  onVisualColumnCapChange?(next: number): void;
  touchDragEnabled?: boolean;
  touchScrollEnabled?: boolean;
  desktopCardAreaMinHeight?: boolean;
  /**
   * The widest a column grows, so a wide board shows smaller cards and leaves
   * the rest of its width empty. Absent = the columns share the full width.
   */
  maxColumnWidthPx?: number;
  /**
   * The board fills its container's height and scrolls its cards beneath a
   * fixed toolbar. The card list never sizes the board, so a long list cannot
   * stretch a page laid out from its content height.
   */
  cardAreaScroll?: boolean;
  /**
   * Lays the board out as one horizontally scrolling row of cards this wide:
   * its columns become groups side by side, each showing its cards in order
   * rather than stacked.
   */
  stripCardWidthPx?: number;
  /**
   * Lays the board out as a grid of whole cards, this many to a line: each
   * column becomes a titled group whose cards wrap, as a phone shows a pool.
   */
  gridColumns?: number;
  liftedSource?: WorkspaceLiftedSource;
  dropPlaceholder?: WorkspaceDropPlaceholderTarget;
  /** The physical copies a pool filter shows; virtual basics always show. Absent = no filter. */
  visiblePoolIds?: ReadonlySet<string>;
  /**
   * Copies this board leaves to another surface, such as the Deck's lands in
   * the Stacks layout's rail. They stay placed, but the board neither shows
   * nor counts them.
   */
  hiddenInstanceIds?: ReadonlySet<string>;
  /** Engine totals by actual column, excluding the lands on the rail. */
  stackCounts?: ReadonlyMap<number, number>;
  virtualSpells?: readonly DraftCardInstance[];
  virtualGroups?: readonly PoolListingGroup[];
  /** Shown between the toolbar and the cards, such as the pool filters. */
  toolbarPanel?: ReactNode;
  /**
   * Arranges the board through the engine for a new grouping, order or column
   * count; the preferences are saved together with the layout it accepts.
   * Absent = the board offers no such change.
   */
  onResort?(next: Partial<DraftBoardPreferences>): Promise<boolean>;
  /** Told which card the pointer or focus is on, as an inspector shows it; null when it leaves. */
  onCardHover?(card: InspectedCardInfo | null): void;
  onWorkspaceChange(next: DraftWorkspaceState): void | boolean;
  onPreferencesChange(next: DraftBoardPreferences): void;
}

interface CardLocation {
  column: number;
  row: number;
  index: number;
}

function cardLocation(model: WorkspaceBoardModel, instanceId: string): CardLocation | null {
  for (const column of model.columns) {
    for (const row of column.rows) {
      const index = row.cards.findIndex((card) => card.instanceId === instanceId);
      if (index >= 0) return { column: column.column, row: row.row, index };
    }
  }
  return null;
}

function horizontalCard(
  model: WorkspaceBoardModel,
  source: CardLocation,
  direction: -1 | 1,
): WorkspaceCardEntryModel | null {
  for (
    let column = source.column + direction;
    column >= 0 && column < model.columnCount;
    column += direction
  ) {
    const preferred = model.columns[column].rows[source.row]?.cards ?? [];
    const alternateRow = source.row === 0 ? 1 : 0;
    const alternate = model.columns[column].rows[alternateRow]?.cards ?? [];
    const stack = preferred.length > 0 ? preferred : alternate;
    if (stack.length > 0) return stack[Math.min(source.index, stack.length - 1)];
  }
  return null;
}

function crossRowCard(
  model: WorkspaceBoardModel,
  source: CardLocation,
  targetRow: number,
): WorkspaceCardEntryModel | null {
  const columns = model.columns
    .map((column) => column.column)
    .sort((left, right) => (
      Math.abs(left - source.column) - Math.abs(right - source.column) || left - right
    ));
  for (const column of columns) {
    const stack = model.columns[column].rows[targetRow]?.cards ?? [];
    if (stack.length > 0) return stack[Math.min(source.index, stack.length - 1)];
  }
  return null;
}

/**
 * The card the board shows nearest a slot: the first card of that column's
 * row, else of its other row, else of the nearest column holding any.
 */
function nearestShownCard(
  model: WorkspaceBoardModel,
  column: number,
  row: number,
): WorkspaceCardEntryModel | null {
  const columns = model.columns
    .map((entry) => entry.column)
    .sort((left, right) => Math.abs(left - column) - Math.abs(right - column) || left - right);
  for (const candidate of columns) {
    const rows = model.columns[candidate].rows;
    const preferred = rows[row]?.cards ?? [];
    const card = preferred[0] ?? rows.flatMap((entry) => entry.cards)[0];
    if (card !== undefined) return card;
  }
  return null;
}

export function CardPoolBoard({
  heading,
  deckOnlyIds,
  crossZoneDirection = "vertical",
  pendingMove,
  onCrossZoneMove,
  onMoveHandled,
  deckTypeCounts,
  deckControls,
  trailingControls,
  zone,
  pool,
  poolGroups,
  workspace,
  preferences,
  cardPreviewMode,
  cardPreviewHoverDelayMs,
  arrangementPending = false,
  oppositeZonePreferences = preferences,
  dropState,
  interactionLocked = false,
  dragController,
  registerBoard,
  registerColumn,
  visualColumnCap,
  forceShowHeaders = false,
  phoneToolbar = false,
  phoneLayoutDialog = false,
  layoutControls = "inline",
  layoutControlsLabel,
  density = "comfortable",
  hideColumnHeaders = false,
  phonePortraitDeckToolbar = false,
  tabletMode = false,
  compactPhoneDraft = false,
  compactDeckTypeCounts = false,
  builderTouchVisualToolbar = false,
  visualColumnCapValue,
  visualColumnCapMax,
  onVisualColumnCapChange,
  touchDragEnabled = false,
  touchScrollEnabled = false,
  desktopCardAreaMinHeight = false,
  maxColumnWidthPx,
  cardAreaScroll = false,
  stripCardWidthPx,
  gridColumns,
  liftedSource,
  dropPlaceholder,
  visiblePoolIds,
  hiddenInstanceIds,
  stackCounts,
  virtualSpells,
  virtualGroups,
  toolbarPanel,
  onResort,
  onCardHover,
  onWorkspaceChange,
  onPreferencesChange,
}: CardPoolBoardProps) {
  const { t } = useTranslation("draft");
  const [previewCard, setPreviewCard] = useState<WorkspaceCardEntryModel | null>(null);
  const arrangementFocus = useArrangementFocus(arrangementPending);
  const [announcement, setAnnouncement] = useLiveAnnouncement();
  const cardRefs = useRef(new Map<string, HTMLButtonElement>());
  const headerRefs = useRef(new Map<number, HTMLElement>());
  const minusRef = useRef<HTMLButtonElement>(null);
  const pendingCardFocus = useRef<string | null>(null);
  const pendingHeaderFocus = useRef<number | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const resolvedPreferences = {
    ...preferences,
    ...resolveBoardOrdering(preferences, poolGroups.workspace_capabilities.rarity_group_order !== null),
  };
  const resolvedOppositeZonePreferences = {
    ...oppositeZonePreferences,
    sort: resolveAvailableBoardSort(
      oppositeZonePreferences.sort,
      poolGroups.workspace_capabilities,
    ),
  };
  const model = buildCardPoolBoardModel(
    zone,
    pool,
    poolGroups,
    workspace,
    resolvedPreferences,
    dropState,
    virtualSpells,
    hiddenInstanceIds && { landIds: hiddenInstanceIds, counts: stackCounts },
    virtualGroups,
  );
  // A filter hides physical copies; placements and column geometry stay as they are.
  const visibleModel: WorkspaceBoardModel = visiblePoolIds === undefined ? model : {
    ...model,
    columns: model.columns.map((column) => ({
      ...column,
      rows: column.rows.map((row) => ({
        ...row,
        cards: row.cards.filter((card) => card.isVirtualBasic || visiblePoolIds.has(card.instanceId)),
      })),
    })),
  };
  const oppositeZone = zone === "deck" ? "sideboard" : "deck";
  const allPreferences = {
    [zone]: resolvedPreferences,
    [oppositeZone]: resolvedOppositeZonePreferences,
  } as Readonly<Record<DraftZone, DraftBoardPreferences>>;
  const visualColumnGroups = visualColumnCap === undefined
    ? [visibleModel.columns]
    : Array.from(
      { length: Math.ceil(visibleModel.columns.length / visualColumnCap) },
      (_, groupIndex) => visibleModel.columns.slice(
        groupIndex * visualColumnCap,
        (groupIndex + 1) * visualColumnCap,
      ),
    );
  const showHeaders = !hideColumnHeaders && (forceShowHeaders || model.showHeaders);
  const boardPadding = density === "dense" ? "p-3" : "p-6";
  // Leave room for the count, padding and 44px removal target on touch boards.
  const scrollHeaders = showHeaders && (touchDragEnabled || touchScrollEnabled);
  const minTrack = scrollHeaders ? "96px" : "0";
  const maxTrack = maxColumnWidthPx === undefined ? "1fr" : `${maxColumnWidthPx}px`;
  const columnTrack = `minmax(${minTrack}, ${maxTrack})`;

  useEffect(() => {
    if (interactionLocked) return;
    const instanceId = pendingCardFocus.current;
    if (instanceId !== null) {
      const element = cardRefs.current.get(instanceId);
      if (element !== undefined) {
        element.focus();
        pendingCardFocus.current = null;
      }
    }
    const column = pendingHeaderFocus.current;
    if (column !== null) {
      const target = headerRefs.current.get(Math.min(column, model.columnCount - 1))
        ?? headerRefs.current.get(model.columnCount - 1)
        ?? minusRef.current;
      target?.focus();
      pendingHeaderFocus.current = null;
    }
  }, [interactionLocked, model]);

  const focusCard = (card: WorkspaceCardEntryModel | null) => {
    if (interactionLocked) return;
    if (card !== null) cardRefs.current.get(card.key)?.focus();
  };

  // The model the board shows, read when a focus request finds its card hidden.
  const visibleModelRef = useRef(visibleModel);
  useLayoutEffect(() => { visibleModelRef.current = visibleModel; });
  useLayoutEffect(() => {
    if (!pendingMove) return;
    const { instanceId } = pendingMove;
    const shown = visibleModelRef.current;
    const location = cardLocation(shown, instanceId);
    if (zone === "deck" && location) {
      const card = shown.columns[location.column].rows[location.row].cards[location.index];
      setAnnouncement(t("workspace.announcement.moved", {
        card: card.name,
        zone: t(`workspace.zone.${zone}`),
        column: location.column + 1,
        position: location.index + 1,
      }));
    }
    if (pendingMove.source === "activation") {
      onMoveHandled?.();
      return;
    }
    const element = cardRefs.current.get(instanceId);
    if (element !== undefined) {
      element.focus();
    } else {
      const placement = workspace.placements[instanceId];
      if (placement?.zone !== zone) return;
      // Placed here but not shown (a filter or another surface holds it): the
      // nearest card the board shows takes focus, else the board's first
      // control, so focus never falls to the page. The request is spent either way.
      const fallback = nearestShownCard(visibleModelRef.current, placement.column, placement.row);
      (fallback === null
        ? rootRef.current?.querySelector<HTMLElement>("button:not(:disabled)")
        : cardRefs.current.get(fallback.key))?.focus();
    }
    onMoveHandled?.();
  }, [pendingMove, onMoveHandled, setAnnouncement, t, workspace, zone]);

  const dispatchMove = (card: WorkspaceCardEntryModel, target: WorkspaceMoveTarget, keyboard = false): boolean => {
    if (interactionLocked) return false;
    const next = moveWorkspaceInstance(
      workspace,
      pool,
      poolGroups,
      allPreferences,
      card.instanceId,
      target,
      deckOnlyIds,
    );
    if (next === workspace || onWorkspaceChange(next) === false) return false;
    if (target.zone === zone) pendingCardFocus.current = card.key;
    else if (keyboard && onCrossZoneMove) {
      onCrossZoneMove({ zone: target.zone, instanceId: card.instanceId, source: "keyboard" });
      // Only the Deck knows whether the copy will appear on a board or in a list.
      if (target.zone === "deck") {
        setAnnouncement("");
        return true;
      }
    }
    const destinationModel = buildCardPoolBoardModel(
      target.zone,
      pool,
      poolGroups,
      next,
      allPreferences[target.zone],
    );
    const destination = cardLocation(destinationModel, card.instanceId);
    setAnnouncement(t("workspace.announcement.moved", {
      card: card.name,
      zone: t(`workspace.zone.${target.zone}`),
      column: target.column + 1,
      position: (destination?.index ?? 0) + 1,
    }));
    return true;
  };

  const makeDragSource = (
    card: WorkspaceCardEntryModel,
    previewWidth: number,
    previewHeight: number,
    previewImage: WorkspaceDragPreviewImage,
  ): WorkspaceDragSource => {
    const draftCard = pool.find((entry) => entry.instance_id === card.instanceId) ?? {
      instance_id: card.instanceId,
      name: card.name,
      set_code: card.sourcePrinting?.setCode ?? "",
      collector_number: card.sourcePrinting?.collectorNumber ?? "",
      rarity: "",
      colors: [],
      cmc: 0,
      type_line: "",
    };
    const canonicalTarget = normalizeWorkspaceMoveTarget(
      card.instanceId,
      poolGroups,
      allPreferences,
      card.placement,
    );
    if (canonicalTarget === null) throw new Error("Workspace card has no canonical target");
    return {
      kind: "workspace",
      instanceIds: [card.instanceId],
      cards: [draftCard],
      canonicalTarget,
      previewWidth,
      previewHeight,
      previewImage,
      onDrop: (target) => {
        const normalizedTarget = normalizeWorkspaceMoveTarget(
          card.instanceId,
          poolGroups,
          allPreferences,
          target,
        );
        if (
          normalizedTarget === null
          || (
            normalizedTarget.zone === canonicalTarget.zone
            && normalizedTarget.column === canonicalTarget.column
            && normalizedTarget.row === canonicalTarget.row
          )
        ) return false;
        return dispatchMove(card, { ...normalizedTarget, beforeInstanceId: null });
      },
    };
  };

  const activateCard = (card: WorkspaceCardEntryModel) => {
    if (interactionLocked) return;
    const next = activateWorkspaceInstance(
      workspace,
      pool,
      poolGroups,
      allPreferences,
      card.instanceId,
    );
    if (next === workspace || onWorkspaceChange(next) === false) return;
    if (card.isVirtualBasic) {
      setAnnouncement(t("limitedDeck.removeCard", { name: card.name }));
      return;
    }
    const targetZone = card.placement.zone === "deck" ? "sideboard" : "deck";
    if (targetZone === "deck" && onCrossZoneMove) {
      setAnnouncement("");
      onCrossZoneMove({ zone: targetZone, instanceId: card.instanceId, source: "activation" });
      return;
    }
    const destinationModel = buildCardPoolBoardModel(
      targetZone,
      pool,
      poolGroups,
      next,
      allPreferences[targetZone],
    );
    const destination = cardLocation(destinationModel, card.instanceId);
    setAnnouncement(t("workspace.announcement.moved", {
      card: card.name,
      zone: t(`workspace.zone.${targetZone}`),
      column: (destination?.column ?? 0) + 1,
      position: (destination?.index ?? 0) + 1,
    }));
  };

  const handlePreferencesChange = async (next: DraftBoardPreferences, focusColumn?: number) => {
    if (interactionLocked) return;
    // A new grouping, order or column count lays the zone out again through
    // the engine, keeping the selected order.
    if (next.sort !== resolvedPreferences.sort
      || next.order !== resolvedPreferences.order
      || next.columnCount !== resolvedPreferences.columnCount) {
      if (await onResort?.(next) && next.columnCount < resolvedPreferences.columnCount) {
        // A keyboard user may already have moved to a different control.
        if (focusColumn !== undefined && (document.activeElement === document.body
          || headerRefs.current.get(focusColumn)?.contains(document.activeElement))) {
          pendingHeaderFocus.current = focusColumn;
        }
        setAnnouncement(t("workspace.announcement.columnRemoved", {
          column: resolvedPreferences.columnCount,
        }));
      }
      return;
    }
    onPreferencesChange(next);
    if (next.rows !== resolvedPreferences.rows) {
      onWorkspaceChange(rebuildWorkspaceZoneRows(workspace, zone, poolGroups, next));
    }
  };

  const removeColumn = (column: number) => {
    if (interactionLocked) return;
    if (resolvedPreferences.columnCount <= 2) return;
    const next = {
      ...resolvedPreferences,
      columnCount: resolvedPreferences.columnCount - 1,
    };
    void handlePreferencesChange(next, column);
  };

  const handleCardKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    card: WorkspaceCardEntryModel,
  ) => {
    if (interactionLocked) return;
    const location = cardLocation(visibleModel, card.instanceId);
    if (location === null) return;
    const stack = visibleModel.columns[location.column].rows[location.row].cards;
    let focusTarget: WorkspaceCardEntryModel | null = null;
    let moveTarget: WorkspaceMoveTarget | null = null;

    if (event.ctrlKey && event.shiftKey) {
      const towardPool = crossZoneDirection === "horizontal"
        ? "ArrowLeft"
        : crossZoneDirection === "vertical-pool-above" ? "ArrowUp" : "ArrowDown";
      const towardDeck = crossZoneDirection === "horizontal"
        ? "ArrowRight"
        : crossZoneDirection === "vertical-pool-above" ? "ArrowDown" : "ArrowUp";
      // A move across zones lands where the destination's grouping puts the copy.
      const across = (destination: DraftZone): WorkspaceMoveTarget => ({
        ...resolveWorkspaceArrangedDestination(workspace, pool, poolGroups, allPreferences, card.instanceId, destination),
        beforeInstanceId: null,
      });
      if (event.key === towardPool && zone === "deck") moveTarget = across("sideboard");
      else if (event.key === towardDeck && zone === "sideboard") moveTarget = across("deck");
    } else if (event.ctrlKey) {
      if (event.key === "ArrowUp" && location.index > 0) {
        moveTarget = { zone, column: location.column, row: location.row, beforeInstanceId: stack[location.index - 1].instanceId };
      } else if (event.key === "ArrowDown" && location.index < stack.length - 1) {
        const neighbour = stack[location.index + 1];
        const full = model.columns[location.column].rows[location.row].cards;
        const following = full[full.indexOf(neighbour) + 1];
        moveTarget = {
          zone,
          column: location.column,
          row: location.row,
          beforeInstanceId: following?.instanceId ?? null,
          append: following ? undefined : true,
        };
      } else if (event.key === "ArrowLeft" && location.column > 0) {
        moveTarget = { zone, column: location.column - 1, beforeInstanceId: null };
      } else if (event.key === "ArrowRight" && location.column < model.columnCount - 1) {
        moveTarget = { zone, column: location.column + 1, beforeInstanceId: null };
      }
    } else if ((stripCardWidthPx !== undefined || gridColumns !== undefined)
      && ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) {
      // A strip or grid reads in order: the arrows step through its cards.
      const cards = visibleModel.columns.flatMap((column) => column.rows.flatMap((row) => row.cards));
      const index = cards.findIndex((entry) => entry.instanceId === card.instanceId);
      if (event.key === "ArrowLeft") focusTarget = cards[index - 1] ?? null;
      if (event.key === "ArrowRight") focusTarget = cards[index + 1] ?? null;
    } else {
      switch (event.key) {
        case "Enter":
        case " ":
          setPreviewCard(card);
          break;
        case "ArrowUp":
          focusTarget = stack[location.index - 1]
            ?? (location.row === 1 ? crossRowCard(visibleModel, location, 0) : null);
          break;
        case "ArrowDown":
          focusTarget = stack[location.index + 1]
            ?? (location.row === 0 && model.rowCount === 2
              ? crossRowCard(visibleModel, location, 1)
              : null);
          break;
        case "ArrowLeft":
          focusTarget = horizontalCard(visibleModel, location, -1);
          break;
        case "ArrowRight":
          focusTarget = horizontalCard(visibleModel, location, 1);
          break;
        case "Home":
          focusTarget = stack[0] ?? null;
          break;
        case "End":
          focusTarget = stack[stack.length - 1] ?? null;
          break;
        case "Escape":
          setPreviewCard(null);
          break;
      }
    }

    if (moveTarget !== null) {
      event.preventDefault();
      dispatchMove(card, moveTarget, true);
    } else if (focusTarget !== null) {
      event.preventDefault();
      focusCard(focusTarget);
    } else if (["Enter", " ", "Escape"].includes(event.key)) {
      event.preventDefault();
    }
  };

  const hoverCard = (card: WorkspaceCardEntryModel | null) => {
    setPreviewCard(card);
    onCardHover?.(card === null ? null : { ...card.preview, printing: card.image.printing });
  };
  const renderColumn = (column: WorkspaceBoardModel["columns"][number]) => (
    <CardPoolColumn
      key={column.key}
      column={column}
      sort={model.effectiveSort}
      showHeader={showHeaders}
      canRemove={!arrangementPending && model.columnCount > 2}
      interactionLocked={interactionLocked}
      dragController={dragController}
      touchDragEnabled={touchDragEnabled}
      touchScrollEnabled={touchScrollEnabled}
      desktopCardAreaMinHeight={desktopCardAreaMinHeight}
      compactPhoneDraft={compactPhoneDraft}
      liftedSource={liftedSource}
      dropPlaceholder={dropPlaceholder}
      makeDragSource={makeDragSource}
      registerRoot={registerColumn?.(zone, column.column)}
      registerCard={(instanceId) => (element) => {
        if (element === null) cardRefs.current.delete(instanceId);
        else cardRefs.current.set(instanceId, element);
      }}
      registerHeader={(columnNumber) => (element) => {
        if (element === null) headerRefs.current.delete(columnNumber);
        else headerRefs.current.set(columnNumber, element);
      }}
      onRemoveColumn={removeColumn}
      onCardHover={hoverCard}
      onCardActivate={activateCard}
      onCardKeyDown={handleCardKeyDown}
    />
  );

  const stripCardMinHeight = stripCardWidthPx === undefined ? undefined : Math.round(stripCardWidthPx * 680 / 488);
  /** One group of a strip (`cardWidth` wide cards in a line) or a grid (`gridColumns` cards to a line). */
  const renderFlatColumn = (column: WorkspaceBoardModel["columns"][number], cardWidth: number | undefined) => {
    const placeholderRow = dropPlaceholder?.column === column.column ? dropPlaceholder.row : null;
    return (
      <section
        key={column.key}
        ref={registerColumn?.(zone, column.column)}
        data-board-column={column.column}
        data-drop-state={column.drop.state}
        aria-describedby={column.drop.active ? `${column.key}:drop-description` : undefined}
        className={`flex select-none flex-col overflow-visible rounded-[8px] border border-hairline bg-black/28 caret-transparent ${cardWidth === undefined ? "min-w-0" : "shrink-0"}`}
      >
        {column.drop.active && (
          <span id={`${column.key}:drop-description`} className="sr-only">
            {t(column.drop.descriptionKey!)}
          </span>
        )}
        {showHeaders && (
          <CardPoolColumnHeader
            column={column}
            sort={model.effectiveSort}
            strip
            canRemove={!arrangementPending && model.columnCount > 2}
            interactionLocked={interactionLocked}
            registerHeader={(columnNumber) => (element) => {
              if (element === null) headerRefs.current.delete(columnNumber);
              else headerRefs.current.set(columnNumber, element);
            }}
            onRemoveColumn={removeColumn}
          />
        )}
        <div
          data-card-area
          className={`flex ${cardWidth === undefined ? "flex-col" : ""} gap-2 ${density === "dense" ? "p-1.5" : "p-2"} ${column.rows.length === 1 && column.drop.active ? "draft-card-area-drop-active" : ""}`}
        >
          {column.rows.map((row) => (
            <div
              key={row.key}
              data-board-row={row.row}
              data-drop-state={row.drop.state}
              className={`${cardWidth === undefined ? "grid min-w-0 flex-1" : "flex"} gap-1.5 ${column.rows.length === 2 && row.drop.active ? "draft-card-area-drop-active" : ""}`}
              style={cardWidth === undefined
                ? { gridTemplateColumns: `repeat(${gridColumns ?? 3}, minmax(0, 1fr))` }
                : { minWidth: cardWidth, minHeight: stripCardMinHeight }}
            >
              {row.cards.map((card, stackIndex) => (
                <div key={card.key} className={cardWidth === undefined ? "min-w-0" : "shrink-0"} style={{ width: cardWidth }}>
                  <WorkspaceCard
                    card={card}
                    stackIndex={stackIndex}
                    stackStyle={{}}
                    registerCard={(element) => {
                      if (element === null) cardRefs.current.delete(card.key);
                      else cardRefs.current.set(card.key, element);
                    }}
                    onHover={hoverCard}
                    onActivate={activateCard}
                    onKeyDown={handleCardKeyDown}
                    interactionLocked={interactionLocked}
                    liftedPresentation={liftedSource?.instanceId === card.instanceId
                      ? liftedSource.presentation
                      : undefined}
                    drag={dragController === undefined
                      ? undefined
                      : {
                        controller: dragController,
                        makeSource: makeDragSource,
                        touchDragEnabled,
                        touchScrollEnabled,
                        touchScrollAxis: cardWidth === undefined ? "y" : "x",
                      }}
                  />
                </div>
              ))}
              {placeholderRow === row.row && dropPlaceholder !== undefined && (
                <div className={cardWidth === undefined ? "min-w-0" : "shrink-0"} style={{ width: cardWidth }}>
                  <WorkspaceDropPlaceholder
                    placeholder={dropPlaceholder}
                    stackIndex={0}
                    placementStyle={{}}
                    registerElement={dragController?.registerDropPlaceholder}
                  />
                </div>
              )}
            </div>
          ))}
        </div>
      </section>
    );
  };

  return (
    <div ref={rootRef} {...arrangementFocus} className={`${cardAreaScroll
      ? "flex min-h-0 flex-1 flex-col overflow-clip"
      : desktopCardAreaMinHeight ? "overflow-visible" : "overflow-clip"} rounded-card border border-hairline bg-black/18 text-fg shadow-[0_10px_26px_rgba(0,0,0,0.2)]`}>
      <DraftWorkspaceToolbar
        heading={heading}
        deckTypeCounts={deckTypeCounts}
        deckControls={deckControls}
        trailingControls={trailingControls}
        preferences={resolvedPreferences}
        arrangementPending={arrangementPending}
        capabilities={poolGroups.workspace_capabilities}
        minusRef={minusRef}
        onChange={handlePreferencesChange}
        onResort={onResort}
        interactionLocked={interactionLocked}
        phoneMode={phoneToolbar}
        phoneLayoutDialog={phoneLayoutDialog}
        layoutControls={layoutControls}
        layoutControlsLabel={layoutControlsLabel}
        phonePortraitDeckToolbar={phonePortraitDeckToolbar}
        tabletMode={tabletMode}
        compactPhoneDraft={compactPhoneDraft}
        compactDeckTypeCounts={compactDeckTypeCounts}
        builderTouchVisualToolbar={builderTouchVisualToolbar}
        visualColumnCapValue={visualColumnCapValue}
        visualColumnCapMax={visualColumnCapMax}
        onVisualColumnCapChange={onVisualColumnCapChange}
      />
      {toolbarPanel}
      <div
        ref={registerBoard}
        className={`${stripCardWidthPx !== undefined
          ? "thin-scrollbar overflow-x-auto overflow-y-hidden overscroll-x-contain"
          : cardAreaScroll
          ? "min-h-40 flex-1 overflow-x-auto overflow-y-auto overscroll-contain [contain:size]"
          : desktopCardAreaMinHeight ? "overflow-visible" : scrollHeaders ? "overflow-x-auto" : "overflow-x-hidden"} bg-black/12`}
        data-drop-state={model.drop.state}
        aria-describedby={model.drop.active ? `${model.key}:drop-description` : undefined}
      >
        {model.drop.active && (
          <span
            id={`${model.key}:drop-description`}
            className="sr-only"
          >
            {t(model.drop.descriptionKey!)}
          </span>
        )}
        <div className={desktopCardAreaMinHeight ? "overflow-x-auto" : undefined}>
        {stripCardWidthPx !== undefined ? (
          <div data-board-strip className={`flex w-max min-w-full gap-2 ${density === "dense" ? "p-2" : "p-3"}`}>
            {visibleModel.columns.map((column) => renderFlatColumn(column, stripCardWidthPx))}
          </div>
        ) : gridColumns !== undefined ? (
          <div data-board-grid className="flex flex-col gap-2 p-2">
            {visibleModel.columns.filter((column) => column.count > 0).map((column) => renderFlatColumn(column, undefined))}
          </div>
        ) : visualColumnCap === undefined ? (
          <div className={model.rowCount === 2
          ? `grid w-full grid-cols-[2rem_minmax(0,1fr)] grid-rows-[auto_auto_auto] ${compactPhoneDraft ? "gap-x-1 p-3" : `gap-x-2 ${boardPadding}`}`
          : `flex w-full ${compactPhoneDraft ? "gap-1 p-3" : `gap-2 ${boardPadding}`}`
          }>
          {model.rowCount === 2 && (
            <div
              data-row-headers
              className="col-start-1 row-start-2 row-span-2 grid w-8 shrink-0"
              style={{ gridTemplateRows: "subgrid" }}
            >
              {(["creatures", "nonCreatures"] as const).map((row, index) => (
                <h3
                  key={row}
                  data-row-header={row}
                  className={`flex min-h-0 items-center justify-center overflow-hidden rounded-[6px] border border-hairline bg-white/[0.035] px-1 py-2 text-[10px] font-semibold uppercase text-fg-muted ${index === 1 ? "mt-2" : ""}`}
                >
                  <span className="whitespace-nowrap [writing-mode:vertical-rl] rotate-180">
                    {t(`workspace.rowHeaders.${row}`)}
                  </span>
                </h3>
              ))}
            </div>
          )}
          <div
            data-board-columns
            className={`grid min-w-0 flex-1 ${compactPhoneDraft ? "gap-x-1" : "gap-x-2"} ${model.rowCount === 2
              ? "col-start-2 row-start-1 row-span-3 grid-rows-subgrid"
              : compactPhoneDraft ? "gap-y-1" : "gap-y-2"
            }`}
            style={{
              gridTemplateColumns: `repeat(${model.columnCount}, ${columnTrack})`,
              ...(model.rowCount === 2 ? { gridTemplateRows: "subgrid" } : {}),
            }}
          >
          {visibleModel.columns.map(renderColumn)}
          </div>
          </div>
        ) : (
          <div data-board-columns className={`grid min-w-0 ${compactPhoneDraft ? "gap-y-1 p-3" : `gap-y-2 ${boardPadding}`}`}>
            {visualColumnGroups.map((columns, groupIndex) => (
              model.rowCount === 2 ? (
                <div
                  key={columns[0]?.key ?? groupIndex}
                  data-board-column-group={groupIndex}
                  className={`grid w-full grid-cols-[2rem_minmax(0,1fr)] grid-rows-[auto_auto_auto] ${compactPhoneDraft ? "gap-x-1" : "gap-x-2"}`}
                >
                  <div
                    data-row-headers
                    className="col-start-1 row-start-2 row-span-2 grid w-8 shrink-0"
                    style={{ gridTemplateRows: "subgrid" }}
                  >
                    {(["creatures", "nonCreatures"] as const).map((row, index) => (
                      <h3
                        key={row}
                        data-row-header={row}
                        className={`flex min-h-0 items-center justify-center overflow-hidden rounded-[6px] border border-hairline bg-white/[0.035] px-1 py-2 text-[10px] font-semibold uppercase text-fg-muted ${index === 1 ? "mt-2" : ""}`}
                      >
                        <span className="whitespace-nowrap [writing-mode:vertical-rl] rotate-180">
                          {t(`workspace.rowHeaders.${row}`)}
                        </span>
                      </h3>
                    ))}
                  </div>
                  <div
                    className={`col-start-2 row-start-1 row-span-3 grid min-w-0 grid-rows-subgrid ${compactPhoneDraft ? "gap-x-1" : "gap-x-2"}`}
                    style={{
                      gridTemplateColumns: `repeat(${columns.length}, ${columnTrack})`,
                      gridTemplateRows: "subgrid",
                    }}
                  >
                    {columns.map(renderColumn)}
                  </div>
                </div>
              ) : (
                <div
                  key={columns[0]?.key ?? groupIndex}
                  data-board-column-group={groupIndex}
                  className={`grid min-w-0 ${compactPhoneDraft ? "gap-1" : "gap-2"}`}
                  style={{ gridTemplateColumns: `repeat(${columns.length}, ${columnTrack})` }}
                >
                  {columns.map(renderColumn)}
                </div>
              )
            ))}
          </div>
        )}
        </div>
      </div>
      <HoverCardPreview
        card={previewCard?.preview ?? null}
        mode={cardPreviewMode}
        hoverDelayMs={cardPreviewHoverDelayMs}
        onDismiss={() => setPreviewCard(null)}
        mobileLayout="compact"
      />
      <div role="status" className="sr-only" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>
    </div>
  );
}
