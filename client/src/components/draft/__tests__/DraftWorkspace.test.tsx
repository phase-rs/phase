import type { DraftZone } from "../workspace/types";
import { NO_DECK_ONLY_IDS } from "../workspace/workspacePlacement";
import { Profiler, useState, type ReactNode } from "react";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import * as draftAdapter from "../../../adapter/draft-adapter";
import {
  DraftAdapter,
  type DraftCardInstance,
  type DraftPoolGroups,
  type DraftWorkspaceDeckAnalysis,
  type PoolListingProjection,
  type PoolListingRequest,
} from "../../../adapter/draft-adapter";
import { analyzePickPreviewFake, analyzeWorkspaceDeckFake, projectPoolListingFake } from "../../../test/helpers/draftWorkspaceEngineFake";
import { useMultiplayerDraftStore } from "../../../stores/multiplayerDraftStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { CompactSideboard } from "../workspace/CompactSideboard";
import { DraftWorkspace, shouldShowDraftWorkspaceDeck } from "../workspace/DraftWorkspace";
import { usePoolOrdering, type OrderingSource } from "../workspace/usePoolOrdering";
import {
  useDraftWorkspaceDrag,
  type DraftWorkspaceDragController,
  type DraftWorkspaceLiftedDrag,
  type WorkspaceDragSource,
} from "../workspace/useDraftWorkspaceDrag";
import type { DraftWorkspaceState } from "../workspace/types";
import {
  createDefaultDraftWorkspacePreferences,
  loadDraftWorkspacePreferences,
  saveDraftBuilderLayoutChoices,
  saveDraftWorkspacePreferences,
  type DraftWorkspacePreferences,
} from "../workspace/workspacePreferences";

const motionState = vi.hoisted(() => ({ reduced: false }));
const previewProps = vi.hoisted(() => ({
  values: [] as Array<{ mode?: string; hoverDelayMs?: number }>,
}));

vi.mock("framer-motion", async (importOriginal) => ({
  ...await importOriginal<typeof import("framer-motion")>(),
  useReducedMotion: () => motionState.reduced,
}));

vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: "/card.png", isLoading: false }),
}));

vi.mock("../../card/HoverCardPreview", () => ({
  HoverCardPreview: (props: { card: { name: string } | null; mode?: string; hoverDelayMs?: number }) => {
    previewProps.values.push(props);
    return <div data-testid="workspace-preview">{props.card?.name}</div>;
  },
}));

let restoreBrowserHarness: (() => void) | null = null;

afterEach(() => {
  cleanup();
  restoreBrowserHarness?.();
  restoreBrowserHarness = null;
  motionState.reduced = false;
  previewProps.values = [];
  useMultiplayerDraftStore.getState().reset();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function installBrowserHarness({
  width = 1024,
  innerHeight = 900,
  viewportWidth = undefined as number | undefined,
  viewportHeight = 768,
  viewportOffsetLeft = 0,
  viewportOffsetTop = 137,
  inset = "24px",
  visualViewportPresent = true,
  reducedMotion = false,
} = {}) {
  motionState.reduced = reducedMotion;
  const originalWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
  const originalHeight = Object.getOwnPropertyDescriptor(window, "innerHeight");
  const originalViewport = Object.getOwnPropertyDescriptor(window, "visualViewport");
  const originalMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
  const originalGetComputedStyle = window.getComputedStyle.bind(window);
  let resolvedInset = inset;

  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: innerHeight });

  const viewportTarget = new EventTarget();
  const visualViewport = Object.assign(viewportTarget, {
    height: viewportHeight,
    offsetTop: viewportOffsetTop,
    width: viewportWidth ?? width,
    offsetLeft: viewportOffsetLeft,
    pageLeft: viewportOffsetLeft,
    pageTop: viewportOffsetTop,
    scale: 1,
    onresize: null,
    onscroll: null,
  }) as unknown as VisualViewport;
  const viewportAdd = vi.spyOn(visualViewport, "addEventListener");
  const viewportRemove = vi.spyOn(visualViewport, "removeEventListener");
  Object.defineProperty(window, "visualViewport", {
    configurable: true,
    value: visualViewportPresent ? visualViewport : undefined,
  });

  const mediaQueries = new Map<string, MediaQueryList & {
    addEventListener: ReturnType<typeof vi.fn>;
    removeEventListener: ReturnType<typeof vi.fn>;
  }>();
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: vi.fn((query: string) => {
      const existing = mediaQueries.get(query);
      if (existing) return existing;
      const target = new EventTarget();
      const addEventListener = vi.fn(target.addEventListener.bind(target));
      const removeEventListener = vi.fn(target.removeEventListener.bind(target));
      const result = Object.assign(target, {
        media: query,
        matches: query === "(prefers-reduced-motion: reduce)" && reducedMotion,
        onchange: null,
        addEventListener,
        removeEventListener,
        addListener: (listener: EventListenerOrEventListenerObject) => target.addEventListener("change", listener),
        removeListener: (listener: EventListenerOrEventListenerObject) => target.removeEventListener("change", listener),
        dispatchEvent: target.dispatchEvent.bind(target),
      }) as unknown as MediaQueryList & {
        addEventListener: ReturnType<typeof vi.fn>;
        removeEventListener: ReturnType<typeof vi.fn>;
      };
      mediaQueries.set(query, result);
      return result;
    }),
  });
  vi.spyOn(window, "getComputedStyle").mockImplementation((element) => (
    element instanceof HTMLElement && element.dataset.safeAreaProbe === "true"
      ? { paddingBottom: resolvedInset } as CSSStyleDeclaration
      : originalGetComputedStyle(element)
  ));

  restoreBrowserHarness = () => {
    if (originalWidth) Object.defineProperty(window, "innerWidth", originalWidth);
    if (originalHeight) Object.defineProperty(window, "innerHeight", originalHeight);
    if (originalViewport) Object.defineProperty(window, "visualViewport", originalViewport);
    else delete (window as { visualViewport?: VisualViewport }).visualViewport;
    if (originalMatchMedia) Object.defineProperty(window, "matchMedia", originalMatchMedia);
    else delete (window as { matchMedia?: typeof window.matchMedia }).matchMedia;
  };

  return {
    visualViewport,
    viewportAdd,
    viewportRemove,
    mediaQueries,
    setInset: (value: string) => { resolvedInset = value; },
  };
}

function card(
  instanceId: string,
  name = instanceId,
  setCode = "TST",
  collectorNumber = instanceId,
  cmc = 2,
): DraftCardInstance {
  return {
    instance_id: instanceId,
    name,
    set_code: setCode,
    collector_number: collectorNumber,
    rarity: "common",
    colors: ["U"],
    cmc,
    type_line: "Creature",
  };
}

function cubeGroups(cards: readonly DraftCardInstance[]): DraftPoolGroups {
  const base = groups(cards);
  const entriesFor = (cmc: number) => cards
    .filter((entry) => entry.cmc === cmc)
    .map((entry) => ({ card: entry, count: 1, instance_ids: [entry.instance_id] }));
  const manaValueOne = entriesFor(1);
  const manaValueThree = entriesFor(3);
  return {
    ...base,
    cmc_groups: [
      { kind: "mana_value1", total: manaValueOne.length, cards: manaValueOne },
      { kind: "mana_value3", total: manaValueThree.length, cards: manaValueThree },
    ],
    rarity_groups: [],
    workspace_capabilities: { rarity_group_order: null },
  };
}

function groups(cards: readonly DraftCardInstance[]): DraftPoolGroups {
  const entries = cards.map((entry) => ({ card: entry, count: 1, instance_ids: [entry.instance_id] }));
  return {
    color_groups: [{ kind: "blue", total: cards.length, cards: entries }],
    type_groups: [{ kind: "creature", total: cards.length, cards: entries }],
    cmc_groups: [{ kind: "mana_value2", total: cards.length, cards: entries }],
    rarity_groups: [{ kind: "common", total: cards.length, cards: entries }],
    type_filter_options: ["creature"],
    color_filter_options: ["blue"],
    color_counts: { white: 0, blue: cards.length, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: ["common"] },
    workspace_row_classification: {
      creature_instance_ids: cards.map((entry) => entry.instance_id),
      noncreature_instance_ids: [],
    },
  };
}

function state(
  placements: DraftWorkspaceState["placements"],
  virtualBasics: DraftWorkspaceState["virtualBasics"] = [],
): DraftWorkspaceState {
  return { schemaVersion: 1, placements, virtualBasics };
}

function preferences(
  overrides: Partial<DraftWorkspacePreferences> = {},
): DraftWorkspacePreferences {
  const defaults = createDefaultDraftWorkspacePreferences();
  return {
    ...defaults,
    explicitView: "board",
    sideboardCollapsed: false,
    deck: { ...defaults.deck, sort: "cmc", order: "none", columnCount: 4, rows: "one" },
    sideboard: { ...defaults.sideboard, sort: "cmc", order: "none", columnCount: 2, rows: "one" },
    ...overrides,
  };
}

function lastWorkspaceChange(mock: ReturnType<typeof vi.fn>): DraftWorkspaceState {
  return mock.mock.calls[mock.mock.calls.length - 1][0] as DraftWorkspaceState;
}

/**
 * A held engine answer: `resolve(ids)` answers with the projection that ranks
 * `ids` first (and keeps exactly them under an active filter).
 */
function heldProjection() {
  let resolve!: (ids: string[]) => void;
  let reject!: (error: Error) => void;
  const ids = new Promise<string[]>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  const answer = (listing: readonly DraftCardInstance[], request: PoolListingRequest): Promise<PoolListingProjection> =>
    ids.then((order) => projectPoolListingFake({ order, kept: order })(listing, request));
  return { answer, resolve, reject };
}

/** The request a re-sort asks the engine for, by its secondary order. */
const ordered = (order: string | null) => expect.objectContaining({ order });
/** A filter request, by the filter fields it sends. */
const filtered = (fields: Record<string, unknown>) => expect.objectContaining({ filter: expect.objectContaining(fields) });

function mockDragController(
  overrides: Partial<DraftWorkspaceDragController> = {},
): DraftWorkspaceDragController {
  return {
    announcement: "",
    activeTarget: null,
    liftedDrag: null,
    geometryRevision: 0,
    registerLiftedElement: vi.fn(),
    registerDropPlaceholder: vi.fn(),
    landLiftedDrag: vi.fn(),
    handlePointerDown: vi.fn(),
    handleWorkspacePointerDown: vi.fn(),
    handlePointerMove: vi.fn(),
    handlePointerUp: vi.fn(),
    handlePointerCancel: vi.fn(),
    handleLostPointerCapture: vi.fn(),
    consumeCompatibilityActivation: vi.fn(() => false),
    registerBoard: vi.fn(() => vi.fn()),
    registerColumn: vi.fn(() => vi.fn()),
    registerCollapsedSideboard: vi.fn(),
    dropState: vi.fn(() => ({ zoneActive: false, column: null, row: null })),
    invalidateGeometry: vi.fn(),
    dispose: vi.fn(),
    ...overrides,
  };
}

function workspaceDragSource(
  entry: DraftCardInstance,
  overrides: Partial<WorkspaceDragSource> = {},
): WorkspaceDragSource {
  return {
    kind: "workspace",
    instanceIds: [entry.instance_id],
    cards: [entry],
    canonicalTarget: { zone: "deck", column: 0, row: 0 },
    previewWidth: 90,
    previewHeight: 126,
    onDrop: vi.fn(() => true),
    ...overrides,
  };
}

function liftedWorkspaceDrag(
  source: WorkspaceDragSource,
  overrides: Partial<DraftWorkspaceLiftedDrag> = {},
): DraftWorkspaceLiftedDrag {
  return {
    token: 1,
    source,
    phase: "dragging",
    cardWidth: 90,
    cardHeight: 126,
    grabX: 12,
    grabY: 12,
    landing: null,
    ...overrides,
  };
}

function StatefulWorkspace({
  cards,
  initialWorkspace,
  initialPreferences,
  workspaceChanges = vi.fn(),
  preferenceChanges = vi.fn(),
  onCardHover,
  poolGroups,
  interactionLocked = false,
  dragController,
  responsiveLayout,
  responsiveContext,
  poolFirst = false,
  deckOnlyIds = NO_DECK_ONLY_IDS,
  stacksRail,
  stacksRailFooter,
  listRail,
  listRailFooter,
  inspectorRail,
  inspectorRailFooter,
  onOpenLayoutSettings,
  deckLandIds,
  deckAnalysis,
  deckLandIdsPending,
}: {
  cards: readonly DraftCardInstance[];
  initialWorkspace: DraftWorkspaceState;
  initialPreferences: DraftWorkspacePreferences;
  workspaceChanges?: (next: DraftWorkspaceState) => boolean | void;
  preferenceChanges?: (next: DraftWorkspacePreferences) => void;
  onCardHover?: (info: { name: string; sourcePrinting?: { setCode: string; collectorNumber: string } } | null) => void;
  poolGroups?: DraftPoolGroups;
  interactionLocked?: boolean;
  dragController?: DraftWorkspaceDragController;
  responsiveLayout?: "phone-portrait" | "phone-landscape" | "tablet-portrait" | "tablet-landscape" | "desktop";
  responsiveContext?: "draft" | "builder";
  poolFirst?: boolean;
  deckOnlyIds?: ReadonlySet<string>;
  stacksRail?: ReactNode;
  stacksRailFooter?: ReactNode;
  listRail?: ReactNode;
  listRailFooter?: ReactNode;
  inspectorRail?: ReactNode;
  inspectorRailFooter?: ReactNode;
  onOpenLayoutSettings?: () => void;
  deckLandIds?: ReadonlySet<string>;
  deckAnalysis?: DraftWorkspaceDeckAnalysis;
  deckLandIdsPending?: boolean;
}) {
  const [workspace, setWorkspace] = useState(initialWorkspace);
  const [defaultGroups] = useState(() => groups(cards));
  const [workspacePreferences, setPreferences] = useState(initialPreferences);
  return (
    <DraftWorkspace
      deckOnlyIds={deckOnlyIds}
      pool={cards}
      poolGroups={poolGroups ?? defaultGroups}
      workspace={workspace}
      preferences={workspacePreferences}
      interactionLocked={interactionLocked}
      dragController={dragController}
      responsiveLayout={responsiveLayout}
      responsiveContext={responsiveContext}
      fixedPool={!poolFirst}
      stacksRail={stacksRail}
      stacksRailFooter={stacksRailFooter}
      listRail={listRail}
      listRailFooter={listRailFooter}
      inspectorRail={inspectorRail}
      inspectorRailFooter={inspectorRailFooter}
      onOpenLayoutSettings={onOpenLayoutSettings}
      deckLandIds={deckLandIds}
      deckAnalysis={deckAnalysis}
      deckLandIdsPending={deckLandIdsPending}
      onWorkspaceChange={(next) => {
        if (workspaceChanges(next) === false) return false;
        setWorkspace(next);
      }}
      onPreferencesChange={(next) => {
        preferenceChanges(next);
        setPreferences(next);
      }}
      onCardHover={onCardHover}
    />
  );
}

function TouchDragWorkspace({
  cards,
  initialWorkspace,
}: {
  cards: readonly DraftCardInstance[];
  initialWorkspace: DraftWorkspaceState;
}) {
  const [workspace, setWorkspace] = useState(initialWorkspace);
  const [workspacePreferences, setPreferences] = useState(() => preferences({ sideboardCollapsed: true }));
  const interaction = { interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null } as const;
  const dragController = useDraftWorkspaceDrag({
    enabled: true,
    readPickInteraction: () => interaction,
    subscribePickInteraction: () => () => undefined,
    onDrop: () => { throw new Error("Workspace drags do not dispatch picks."); },
    resolveCollapsedSideboardColumn: () => 0,
  });

  return (
    <>
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={workspace}
        preferences={workspacePreferences}
        dragController={dragController}
        responsiveLayout="phone-portrait"
        onWorkspaceChange={setWorkspace}
        onPreferencesChange={setPreferences}
      />
      <output data-testid="deck-card-zone">{workspace.placements.deck?.zone}</output>
    </>
  );
}

describe("draft workspace shell", () => {
  it.each([
    ["draft phone", "phone-landscape", "draft", "phoneDeckVisualColumnCaps", "landscape"],
    ["draft tablet", "tablet-portrait", "draft", "phoneDeckVisualColumnCaps", "portrait"],
    ["builder phone", "phone-portrait", "builder", "phoneDeckVisualColumnCaps", "portrait"],
    ["builder tablet", "tablet-landscape", "builder", "tabletDeckVisualColumnCaps", "landscape"],
  ] as const)("caps %s visual builder controls at ten columns", (
    _label,
    responsiveLayout,
    responsiveContext,
    target,
    orientation,
  ) => {
    const cards = [card("deck-card")];
    const preferenceChanges = vi.fn();
    const initialPreferences = preferences();
    initialPreferences[target][orientation] = 9;
    render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({ "deck-card": { zone: "deck", row: 0, column: 0, order: 0 } })}
        initialPreferences={initialPreferences}
        preferenceChanges={preferenceChanges}
        responsiveLayout={responsiveLayout}
        responsiveContext={responsiveContext}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Layout" }));
    const increase = screen.getByRole("button", { name: "Increase max columns per row" });
    const decrease = screen.getByRole("button", { name: "Decrease max columns per row" });
    expect(increase).toHaveClass("h-11", "w-11");
    expect(decrease).toHaveClass("h-11", "w-11");
    fireEvent.click(increase);

    expect(screen.getByRole("group", { name: "Max columns per row" })).toHaveTextContent("10");
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
      [target]: expect.objectContaining({ [orientation]: 10 }),
    }));
    expect(increase).toBeDisabled();
  });

  it("disables the phone Layout dialog including Max per row while adding a column", async () => {
    const request = heldProjection();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementationOnce(request.answer);
    render(<StatefulWorkspace cards={[card("deck-card")]}
      initialWorkspace={state({ "deck-card": { zone: "deck", row: 0, column: 0, order: 0 } })}
      initialPreferences={preferences()} responsiveLayout="phone-portrait" responsiveContext="builder" />);
    fireEvent.click(screen.getByRole("button", { name: "Layout" }));
    const dialog = screen.getByRole("dialog", { name: "Layout" });
    const add = within(dialog).getByRole("button", { name: "Add column" });
    const decrease = within(dialog).getByRole("button", { name: "Decrease max columns per row" });
    expect(decrease).toBeEnabled();
    add.focus();
    fireEvent.click(add);
    expect(dialog).toHaveFocus();
    for (const control of within(dialog).getAllByRole("button")) expect(control).toBeDisabled();
    await act(async () => request.resolve(["deck-card"]));
    expect(add).toHaveFocus();
    expect(decrease).toBeEnabled();
  });

  it("uses the draft visual preview setting without showing a workspace control", () => {
    const cards = [card("deck-card"), card("side-card")];
    const preferenceChanges = vi.fn();
    const initialPreferences = preferences({ cardPreviewMode: "none" });
    usePreferencesStore.setState({ draftCardPreviewMode: "side" });

    render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({
          "deck-card": { zone: "deck", row: 0, column: 0, order: 0 },
          "side-card": { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
        initialPreferences={initialPreferences}
        preferenceChanges={preferenceChanges}
      />,
    );

    expect(screen.queryByRole("group", { name: "Card preview" })).not.toBeInTheDocument();
    expect(preferenceChanges).not.toHaveBeenCalled();
    expect(previewProps.values.slice(-2)).toEqual([
      expect.objectContaining({ mode: "side", hoverDelayMs: 0 }),
      expect.objectContaining({ mode: "side", hoverDelayMs: 0 }),
    ]);
  });

  it("uses_phone_only_board_presentation_without_rewriting_preferences", () => {
    const cards = [card("deck"), card("side")];
    const preferenceChanges = vi.fn();
    const initialPreferences = preferences({
      deck: { sort: "cmc", order: "none", columnCount: 7, rows: "two", showHeaders: false },
      sideboardCollapsed: true,
    });
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          deck: { zone: "deck", row: 0, column: 6, order: 0 },
          side: { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
        preferences={initialPreferences}
        responsiveLayout="phone-portrait"
        mobileOverlay
        mobileWorkspaceOpen={false}
        onMobileWorkspaceOpenChange={vi.fn()}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={preferenceChanges}
      />,
    );

    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    expect(within(deck).queryByRole("button", { name: "Group by" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("group", { name: "Board rows" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("checkbox", { name: "Show headers" })).not.toBeInTheDocument();
    const layoutTrigger = within(deck).getByRole("button", { name: "Layout" });
    expect(layoutTrigger).toHaveAttribute("aria-haspopup", "dialog");
    fireEvent.click(layoutTrigger);
    expect(layoutTrigger).toHaveAttribute("aria-expanded", "true");
    const layoutDialog = screen.getByRole("dialog", { name: "Layout" });
    expect(within(layoutDialog).getByRole("heading", { name: "Columns" })).toBeInTheDocument();
    expect(within(layoutDialog).getByText("Max columns per row")).toBeInTheDocument();
    const grouping = within(layoutDialog).getByRole("group", { name: "Group by" });
    expect(within(layoutDialog).getByRole("group", { name: "Then order by" })).toBeInTheDocument();
    expect(within(layoutDialog).getByRole("group", { name: "Max columns per row" })).toBeInTheDocument();
    expect(within(grouping).getByRole("button", { name: "Mana value" })).toHaveAttribute("aria-pressed", "true");
    const colorSort = within(grouping).getByRole("button", { name: "Color" });
    expect(colorSort).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(colorSort);
    // The overlay is hidden, so its board's controls cannot re-sort it.
    expect(preferenceChanges).not.toHaveBeenCalled();
    expect(layoutTrigger).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("dialog", { name: "Layout" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("group", { name: "Board columns" })).not.toBeInTheDocument();
    expect(deck.querySelectorAll("[data-board-column-group]")).toHaveLength(3);
    expect(deck.querySelectorAll("header[aria-label^='Column ']")).toHaveLength(7);
    expect(within(deck).queryByRole("heading", { name: "Deck (1 card)", level: 2 })).not.toBeInTheDocument();
    expect(preferenceChanges).not.toHaveBeenCalled();

    const summary = container.querySelector<HTMLElement>("[data-mobile-workspace-summary]")!;
    expect(summary).toHaveClass("overflow-x-auto", "whitespace-nowrap");
    expect(within(summary).getByRole("button", { name: "Show Deck workspace" }))
      .toHaveClass("shrink-0", "whitespace-nowrap");
  });

  it.each(["phone-portrait", "phone-landscape"] as const)("opens_the_%s_draft_workspace_as_instance_backed_text_with_isolated_view_switching", (responsiveLayout) => {
    const cards = [card("deck"), card("side")];
    const preferenceChanges = vi.fn();
    const initialPreferences = preferences({
      explicitView: null,
      sideboardCollapsed: true,
    });
    function PhoneWorkspaceOverlay() {
      const [mobileWorkspaceOpen, setMobileWorkspaceOpen] = useState(false);
      return (
        <DraftWorkspace
          deckOnlyIds={NO_DECK_ONLY_IDS}
          pool={cards}
          poolGroups={groups(cards)}
          workspace={state({
            deck: { zone: "deck", row: 0, column: 0, order: 0 },
            side: { zone: "sideboard", row: 0, column: 0, order: 0 },
          })}
          preferences={initialPreferences}
          responsiveLayout={responsiveLayout}
          mobileOverlay
          mobileWorkspaceOpen={mobileWorkspaceOpen}
          onMobileWorkspaceOpenChange={setMobileWorkspaceOpen}
          onWorkspaceChange={vi.fn()}
          onPreferencesChange={preferenceChanges}
        />
      );
    }

    const { container } = render(<PhoneWorkspaceOverlay />);
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    expect(deck.querySelectorAll("header[aria-label^='Column ']")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "Show Deck workspace" }));

    expect(within(deck).getByRole("region", { name: "Card pool" })).toBeInTheDocument();
    expect(within(deck).getByRole("button", { name: "Visual builder" })).toBeInTheDocument();
    expect(within(deck).getByRole("button", { name: "Close" })).toBeInTheDocument();
    expect(within(deck).queryByRole("button", { name: "Add lands" })).not.toBeInTheDocument();
    expect(within(deck).queryByRole("button", { name: /commander/i })).not.toBeInTheDocument();
    expect(deck.querySelectorAll("header[aria-label^='Column ']")).toHaveLength(0);
    const textComposition = container.querySelector<HTMLElement>("[data-workspace-composition='collapsed']")!;
    expect(textComposition).toHaveClass("flex", "h-full", "min-h-0", "min-w-0", "flex-col", "overflow-hidden");
    expect(textComposition.className).not.toContain("grid");
    expect(container.querySelector('[data-zone="sideboard"]')).not.toBeInTheDocument();
    const textControls = deck.querySelector<HTMLElement>("[data-compact-pool-primary-controls]")!;
    const groupingControl = within(textControls).getByRole("button", { name: "Group by" });
    const compactCounts = textControls.querySelector<HTMLElement>("[data-deck-type-counts]")!;
    const textTrailingControls = deck.querySelector<HTMLElement>("[data-compact-pool-trailing-controls]")!;
    expect(groupingControl.compareDocumentPosition(compactCounts) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(compactCounts.compareDocumentPosition(textTrailingControls) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(textTrailingControls).toHaveClass("ml-auto");
    expect(preferenceChanges).not.toHaveBeenCalled();

    fireEvent.click(within(deck).getByRole("button", { name: "Visual builder" }));

    expect(within(deck).getByRole("button", { name: "Layout" })).toBeInTheDocument();
    expect(within(deck).getByRole("button", { name: "Text builder" })).toBeInTheDocument();
    expect(within(deck).getByRole("button", { name: "Close" })).toBeInTheDocument();
    const toolbar = within(deck).getByRole("toolbar", { name: "Board layout" });
    expect(toolbar).toHaveClass("gap-1", "px-1", "py-1", "flex-nowrap");
    expect(within(toolbar).getByRole("button", { name: "Layout" })).toHaveClass("min-h-11");
    const visualTrailingControls = toolbar.querySelector<HTMLElement>("[data-phone-draft-visual-trailing]")!;
    expect(visualTrailingControls).toHaveClass("flex", "flex-nowrap");
    expect(visualTrailingControls).not.toHaveClass("ml-auto");
    expect(visualTrailingControls).toContainElement(toolbar.querySelector<HTMLElement>("[data-deck-type-counts]"));
    expect(screen.getByRole("region", { name: "Compact pool" })).toBeInTheDocument();
    expect(deck).toHaveClass("overflow-y-auto", "overscroll-contain");
    expect(within(deck).queryByRole("group", { name: "Board columns" })).not.toBeInTheDocument();
    expect(deck.querySelectorAll("header[aria-label^='Column ']")).toHaveLength(4);
    expect(deck.querySelector("[data-board-columns]")).toHaveClass("gap-y-1", "p-3");
    expect(deck.querySelector("header[aria-label^='Column ']")).toHaveClass("h-7", "px-1", "text-[10px]");
    expect(within(deck).getAllByRole("button", { name: /Remove column/ })[0]).toHaveClass("h-6", "w-6");
    expect(container.querySelector("[data-mobile-workspace-scrim]")).toHaveClass(
      "fixed",
      "bg-slate-950",
      "overscroll-contain",
    );
    const workspace = container.querySelector<HTMLElement>(`[data-responsive-workspace-layout="${responsiveLayout}"]`)!;
    expect(workspace).toHaveClass("bg-slate-950", "overscroll-contain");
    expect(preferenceChanges).not.toHaveBeenCalled();

    fireEvent.click(within(deck).getByRole("button", { name: "Text builder" }));
    expect(within(deck).getByRole("region", { name: "Card pool" })).toBeInTheDocument();
    fireEvent.click(within(deck).getByRole("button", { name: "Close" }));
    expect(deck.querySelectorAll("header[aria-label^='Column ']")).toHaveLength(0);
  });

  it("uses_builder_phone_sideboard_preferences_for_exact_portrait_and_landscape_toggles", () => {
    const cards = [card("side-a"), card("side-b")];
    function BuilderWorkspace({ responsiveLayout }: { responsiveLayout: "phone-portrait" | "phone-landscape" }) {
      const [workspacePreferences, setPreferences] = useState(() => preferences({
        builderPhoneSideboardCollapsed: true,
      }));
      return (
        <DraftWorkspace
          deckOnlyIds={NO_DECK_ONLY_IDS}
          pool={cards}
          poolGroups={groups(cards)}
          workspace={state({
            "side-a": { zone: "sideboard", row: 0, column: 0, order: 0 },
            "side-b": { zone: "sideboard", row: 0, column: 0, order: 1 },
          })}
          preferences={workspacePreferences}
          responsiveLayout={responsiveLayout}
          responsiveContext="builder" fixedPool
          onWorkspaceChange={vi.fn()}
          onPreferencesChange={setPreferences}
        />
      );
    }

    const { container, rerender } = render(<BuilderWorkspace responsiveLayout="phone-portrait" />);
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const layout = within(deck).getByRole("button", { name: "Layout" });
    expect(layout).toBeInTheDocument();
    expect(within(deck).queryByRole("button", { name: "Group by" })).not.toBeInTheDocument();
    expect(deck).not.toHaveClass("overflow-y-auto");
    expect(container.querySelector('[data-responsive-workspace-layout="phone-portrait"]'))
      .toHaveClass("overflow-y-auto", "overscroll-contain");
    fireEvent.click(layout);
    const layoutDialog = screen.getByRole("dialog", { name: "Layout" });
    expect(within(layoutDialog).getByRole("group", { name: "Max columns per row" })).toBeInTheDocument();
    expect(within(layoutDialog).getByRole("button", { name: "Decrease max columns per row" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Layout" }));
    const portrait = screen.getByRole("region", { name: "Compact pool" });
    const portraitOpen = within(portrait).getByRole("button", { name: "Show pool (2 cards)" });
    expect(portraitOpen).toHaveTextContent("▲");
    expect(portrait.querySelector("[data-sideboard-body]")).not.toBeInTheDocument();
    fireEvent.click(portraitOpen);
    const portraitClose = within(portrait).getByRole("button", { name: "Hide pool" });
    expect(portraitClose).toHaveTextContent("▼");
    expect(portrait.querySelector("[data-sideboard-body]")).toHaveClass("overflow-y-auto", "touch-pan-y");

    rerender(<BuilderWorkspace key="landscape" responsiveLayout="phone-landscape" />);
    const landscape = screen.getByRole("region", { name: "Compact pool" });
    const landscapeOpen = within(landscape).getByRole("button", { name: "Show pool (2 cards)" });
    expect(landscape).toHaveAttribute("data-sideboard-collapsed", "true");
    expect(within(landscape).getByRole("heading", { name: "Pool" })).toHaveClass("[writing-mode:vertical-rl]");
    expect(landscapeOpen).toHaveTextContent("▲");
    expect(landscapeOpen.querySelector("span")).toHaveClass("-rotate-90");
    const collapsedHeader = landscape.querySelector("header")!;
    expect(collapsedHeader.children[0]).toBe(landscapeOpen);
    expect(collapsedHeader.children[1]).toHaveAttribute("data-sideboard-count");
    expect(collapsedHeader.children[1]).toHaveTextContent("2");
    expect(collapsedHeader.children[2]).toHaveTextContent("Pool");
    fireEvent.click(landscapeOpen);
    expect(within(landscape).getByRole("button", { name: "Hide pool" })).toHaveTextContent("▼");
    expect(landscape.querySelector("[data-sideboard-body]")).toHaveClass("overflow-y-auto", "touch-pan-y");
    expect(landscape.querySelector("[data-card-stack]")).toHaveClass("relative");
    expect(landscape.querySelector("[data-card-stack]")).toHaveAttribute("data-sideboard-column-count", "1");
    expect(landscape.querySelector<HTMLElement>("[data-sideboard-row='1'][data-sideboard-column='0'] [data-instance-id]")!.style.top)
      .toBe("32px");
  });

  it("moves_cards_between_the_phone_board_and_compact_sideboard_with_touch_drags", () => {
    const cards = [card("deck"), card("side")];
    const { container } = render(
      <TouchDragWorkspace
        cards={cards}
        initialWorkspace={state({
          deck: { zone: "deck", row: 0, column: 0, order: 0 },
          side: { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
      />,
    );
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const board = deck.querySelector<HTMLElement>("div[data-drop-state]")!;
    const column = deck.querySelector<HTMLElement>('[data-board-column="0"]')!;
    const cardArea = column.querySelector<HTMLElement>("[data-card-area]")!;
    const row = column.querySelector<HTMLElement>('[data-board-row="0"]')!;
    const compactSideboard = screen.getByRole("region", { name: "Compact pool" });
    const compactSideboardTarget = container.querySelector<HTMLElement>('[data-drop-target="collapsed-sideboard"]')!;
    const rect = (left: number, top: number, right: number, bottom: number) => ({
      left, top, right, bottom, width: right - left, height: bottom - top,
      x: left, y: top, toJSON: () => ({}),
    }) as DOMRect;
    board.getBoundingClientRect = () => rect(0, 0, 160, 160);
    column.getBoundingClientRect = () => rect(0, 0, 160, 160);
    cardArea.getBoundingClientRect = () => rect(0, 0, 160, 160);
    row.getBoundingClientRect = () => rect(0, 0, 160, 160);
    compactSideboardTarget.getBoundingClientRect = () => rect(200, 0, 360, 160);

    const boardCard = within(deck).getByRole("button", { name: "Inspect deck" });
    boardCard.getBoundingClientRect = () => rect(0, 0, 100, 140);
    boardCard.setPointerCapture = vi.fn();
    boardCard.releasePointerCapture = vi.fn();
    expect(boardCard).toHaveClass("touch-none");
    fireEvent.pointerDown(boardCard, {
      button: 0, clientX: 20, clientY: 20, isPrimary: true, pointerId: 1, pointerType: "touch",
    });
    fireEvent.pointerMove(boardCard, { clientX: 240, clientY: 40, pointerId: 1, pointerType: "touch" });
    fireEvent.pointerUp(boardCard, { clientX: 240, clientY: 40, pointerId: 1, pointerType: "touch" });
    expect(screen.getByTestId("deck-card-zone")).toHaveTextContent("sideboard");

    fireEvent.click(within(compactSideboard).getByRole("button", { name: "Show pool (2 cards)" }));
    const compactCard = within(compactSideboard).getByRole("button", { name: "Inspect deck" });
    compactCard.getBoundingClientRect = () => rect(200, 0, 300, 140);
    compactCard.setPointerCapture = vi.fn();
    compactCard.releasePointerCapture = vi.fn();
    expect(compactCard).toHaveClass("touch-pan-y");
    fireEvent.pointerDown(compactCard, {
      button: 0, clientX: 240, clientY: 40, isPrimary: true, pointerId: 2, pointerType: "touch",
    });
    fireEvent.pointerMove(compactCard, { clientX: 40, clientY: 40, pointerId: 2, pointerType: "touch" });
    fireEvent.pointerUp(compactCard, { clientX: 40, clientY: 40, pointerId: 2, pointerType: "touch" });
    expect(screen.getByTestId("deck-card-zone")).toHaveTextContent("deck");
  });

  it("scopes_phone_touch_ownership_and_preserves_responsive_sideboard_layouts", () => {
    const cards = [card("deck"), card("side")];
    const dragController: DraftWorkspaceDragController = {
      announcement: "",
      activeTarget: null,
      liftedDrag: null,
      geometryRevision: 0,
      registerLiftedElement: vi.fn(),
      registerDropPlaceholder: vi.fn(),
      landLiftedDrag: vi.fn(),
      handlePointerDown: vi.fn(),
      handleWorkspacePointerDown: vi.fn(),
      handlePointerMove: vi.fn(),
      handlePointerUp: vi.fn(),
      handlePointerCancel: vi.fn(),
      handleLostPointerCapture: vi.fn(),
      consumeCompatibilityActivation: vi.fn(() => false),
      registerBoard: vi.fn(() => vi.fn()),
      registerColumn: vi.fn(() => vi.fn()),
      registerCollapsedSideboard: vi.fn(),
      dropState: vi.fn(() => ({ zoneActive: false, column: null, row: null })),
      invalidateGeometry: vi.fn(),
      dispose: vi.fn(),
    };
    const baseProps = {
      pool: cards,
      poolGroups: groups(cards),
      workspace: state({
        deck: { zone: "deck" as const, row: 0 as const, column: 0, order: 0 },
        side: { zone: "sideboard" as const, row: 0 as const, column: 0, order: 0 },
      }),
      preferences: preferences({ sideboardCollapsed: false }),
      dragController,
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const { container, rerender } = render(
      <DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...baseProps} responsiveLayout="phone-portrait" />,
    );

    const deckCard = () => within(container.querySelector<HTMLElement>('[data-zone="deck"]')!)
      .getByRole("button", { name: "Inspect deck" });
    const sideboard = () => screen.getByRole("region", { name: "Compact pool" });
    expect(deckCard()).toHaveClass("touch-none");
    expect(within(sideboard()).getByRole("button", { name: "Inspect side" })).toHaveClass("touch-pan-y");
    expect(sideboard().querySelector("[data-card-stack]")).toHaveClass("relative");
    expect(within(sideboard()).getByRole("heading", { name: "Pool" })).toBeInTheDocument();
    expect(within(sideboard()).queryByText("Pool (1 card)")).not.toBeInTheDocument();

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...baseProps} responsiveLayout="phone-landscape" />);
    expect(sideboard()).toHaveAttribute("data-sideboard-collapsed", "false");
    expect(within(sideboard()).getByRole("heading", { name: "Pool (1 card)" })).toBeInTheDocument();

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...baseProps} responsiveLayout="tablet-landscape" />);
    expect(deckCard()).toHaveClass("touch-pan-y");
    expect(sideboard().querySelector("[data-card-stack]")).toHaveClass("relative");
    expect(sideboard().querySelector("[data-card-stack]")).not.toHaveClass("grid-cols-2");
    expect(within(sideboard()).getByRole("heading", { name: /Pool/ })).toBeInTheDocument();
    const expandedToggle = within(sideboard()).getByRole("button", { name: "Hide pool" });
    expect(expandedToggle).toHaveTextContent("▲");
    expect(expandedToggle.querySelector("span")).not.toHaveClass("rotate-90", "-rotate-90");

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...baseProps} preferences={preferences({ sideboardCollapsed: true })} responsiveLayout="tablet-landscape" />);
    const collapsedToggle = within(sideboard()).getByRole("button", { name: "Show pool (1 card)" });
    expect(collapsedToggle).toHaveTextContent("▲");
    expect(collapsedToggle.querySelector("span")).toHaveClass("-rotate-90");

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...baseProps} responsiveLayout="tablet-portrait" />);
    expect(sideboard().querySelector("[data-card-stack]")).toHaveClass("relative");

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...baseProps} responsiveLayout="phone-portrait" responsiveContext="builder" fixedPool />);
    expect(deckCard()).toHaveClass("touch-pan-y");
  });

  it("layers_the_collapsed_draft_phone_landscape_sideboard_below_its_operable_rail_header", () => {
    render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={[card("side-card")]}
        poolGroups={groups([card("side-card")])}
        workspace={state({ "side-card": { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        preferences={preferences({ sideboardCollapsed: true })}
        responsiveLayout="phone-landscape"
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const sideboard = screen.getByRole("region", { name: "Compact pool" });
    const header = sideboard.querySelector("header")!;
    const toggle = within(sideboard).getByRole("button", { name: "Show pool (1 card)" });
    expect(sideboard).toHaveAttribute("data-sideboard-collapsed", "true");
    expect(sideboard).toHaveClass("relative");
    expect(header).toHaveClass("relative", "z-10", "h-full", "flex-1");
    expect(toggle.parentElement).toHaveClass("relative", "z-10");
    expect(toggle.parentElement).not.toHaveClass("mt-10");
    expect(sideboard.querySelector("[data-sideboard-card-area]")).toHaveClass("absolute", "inset-0");
    fireEvent.click(toggle);
    expect(toggle).toBeEnabled();
  });

  it.each([
    ["phone-landscape", "grid-rows-[minmax(0,1fr)_minmax(152px,32vh)]"],
    ["tablet-landscape", "grid-rows-[minmax(0,1fr)_minmax(152px,32vh)]"],
  ] as const)("uses_full_width_rows_for_the_expanded_%s_draft_sideboard", (responsiveLayout, rowClass) => {
    const cards = [card("deck"), card("side")];
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          deck: { zone: "deck", row: 0, column: 0, order: 0 },
          side: { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
        preferences={preferences({ sideboardCollapsed: false })}
        responsiveLayout={responsiveLayout}
        responsiveContext="draft"
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const composition = container.querySelector<HTMLElement>('[data-workspace-composition="collapsed"]')!;
    expect(composition).toHaveClass("grid", "grid-cols-1", rowClass);
    expect(composition.className).not.toMatch(/grid-cols-\[minmax\(0,1fr\)_\d+px\]/);
  });

  it.each([
    ["phone-landscape", "grid-cols-[minmax(0,1fr)_172px]"],
    ["tablet-landscape", "grid-cols-[minmax(0,1fr)_196px]"],
  ] as const)("preserves_the_expanded_%s_builder_sideboard_right_rail", (responsiveLayout, railClass) => {
    const cards = [card("deck"), card("side")];
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          deck: { zone: "deck", row: 0, column: 0, order: 0 },
          side: { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
        preferences={preferences({
          builderPhoneSideboardCollapsed: false,
          sideboardCollapsed: false,
        })}
        responsiveLayout={responsiveLayout}
        responsiveContext="builder" fixedPool
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(container.querySelector('[data-workspace-composition="collapsed"]'))
      .toHaveClass("grid", railClass);
  });

  it("lays_out_the_draft_sideboard_in_ordered_overlapping_responsive_columns", () => {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const width = this.dataset.cardArea !== undefined && this.closest('[data-zone="deck"]') !== null
        ? 91
        : 0;
      return { left: 0, top: 0, right: width, bottom: 0, width, height: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    });
    const cards = Array.from({ length: 7 }, (_, index) => card(`side-${index}`));
    const workspace = state(Object.fromEntries(cards.map((entry, index) => [
      entry.instance_id,
      { zone: "sideboard" as const, row: 0 as const, column: 0, order: index },
    ])));
    const responsivePreferences = preferences({
      sideboardCollapsed: false,
      phoneDeckVisualColumnCaps: { portrait: 4, landscape: 6 },
    });
    const props = {
      pool: cards,
      poolGroups: groups(cards),
      workspace,
      preferences: responsivePreferences,
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const { rerender } = render(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} responsiveLayout="phone-portrait" />);
    const stack = () => screen.getByRole("region", { name: "Compact pool" })
      .querySelector<HTMLElement>("[data-card-stack]")!;
    const cardArea = () => screen.getByRole("region", { name: "Compact pool" })
      .querySelector<HTMLElement>("[data-sideboard-card-area]")!;
    const positions = () => [...stack().querySelectorAll<HTMLElement>("[data-sideboard-column]")]
      .map((node) => [node.dataset.sideboardColumn, node.dataset.sideboardRow]);
    const cardAt = (row: number, column: number) => stack()
      .querySelector<HTMLElement>(`[data-sideboard-row="${row}"][data-sideboard-column="${column}"] [data-instance-id]`)!;

    expect(stack()).toHaveAttribute("data-sideboard-column-count", "4");
    expect(stack()).toHaveAttribute("data-sideboard-column-width", "91");
    expect(cardArea()).toHaveAttribute("data-deck-row-layout", "one");
    expect(cardArea()).toHaveClass("p-6");
    expect(cardArea()).not.toHaveClass("pl-16", "p-2");
    expect(positions().slice(0, 5)).toEqual([["0", "0"], ["1", "0"], ["2", "0"], ["3", "0"], ["0", "1"]]);
    expect(cardAt(1, 0).style.top).toBe("56px");
    expect(cardAt(0, 1).style.left).toBe("99px");
    expect(cardAt(0, 1).style.width).toBe("91px");
    expect(stack().querySelector<HTMLElement>("[data-sideboard-stack-spacer]")!.style.width).toBe("91px");
    expect(stack().querySelector<HTMLElement>("[data-sideboard-stack-spacer]")!.style.marginBottom).toBe("56px");
    expect(screen.getByRole("region", { name: "Compact pool" }).querySelectorAll("header[aria-label^='Column ']")).toHaveLength(0);

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} responsiveLayout="phone-landscape" />);
    expect(stack()).toHaveAttribute("data-sideboard-column-count", "6");
    expect(positions().slice(0, 3)).toEqual([["0", "0"], ["1", "0"], ["2", "0"]]);
    expect(cardAt(1, 0).style.top).toBe("32px");
    expect(stack().querySelector<HTMLElement>("[data-sideboard-stack-spacer]")!.style.marginBottom).toBe("32px");

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} responsiveLayout="tablet-portrait" />);
    expect(stack()).toHaveAttribute("data-sideboard-column-count", "4");
    expect(positions().slice(0, 4)).toEqual([["0", "0"], ["1", "0"], ["2", "0"], ["3", "0"]]);
    expect(cardAt(1, 0).style.top).toBe("72px");
    expect(stack().querySelector<HTMLElement>("[data-sideboard-stack-spacer]")!.style.marginBottom).toBe("72px");

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} responsiveLayout="tablet-landscape" />);
    expect(stack()).toHaveAttribute("data-sideboard-column-count", "6");
    expect(positions().slice(0, 3)).toEqual([["0", "0"], ["1", "0"], ["2", "0"]]);
    expect(cardAt(1, 0).style.top).toBe("40px");
    expect(stack().querySelector<HTMLElement>("[data-sideboard-stack-spacer]")!.style.marginBottom).toBe("40px");

    rerender(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        {...props}
        preferences={preferences({
          sideboardCollapsed: false,
          phoneDeckVisualColumnCaps: { portrait: 4, landscape: 6 },
          deck: { ...preferences().deck, rows: "two" },
        })}
        responsiveLayout="tablet-landscape"
      />,
    );
    expect(cardArea()).toHaveAttribute("data-deck-row-layout", "two");
    expect(cardArea()).toHaveClass("p-6", "pl-16");
  });

  it.each(["draft", "builder"] as const)(
    "centers_the_collapsed_tablet_landscape_%s_sideboard_label_behind_the_toggle",
    (responsiveContext) => {
      render(
        <DraftWorkspace
          deckOnlyIds={NO_DECK_ONLY_IDS}
          pool={[card("side-card")]}
          poolGroups={groups([card("side-card")])}
          workspace={state({ "side-card": { zone: "sideboard", row: 0, column: 0, order: 0 } })}
          preferences={preferences({ sideboardCollapsed: true })}
          responsiveLayout="tablet-landscape"
          responsiveContext={responsiveContext} fixedPool
          onWorkspaceChange={vi.fn()}
          onPreferencesChange={vi.fn()}
        />,
      );

      const sideboard = screen.getByRole("region", { name: "Compact pool" });
      const heading = within(sideboard).getByRole("heading", { name: /Pool/ });
      const toggle = within(sideboard).getByRole("button", { name: "Show pool (1 card)" });
      expect(heading).toHaveClass("pointer-events-none", "absolute", "inset-0", "items-center", "justify-center");
      expect(toggle.parentElement).toHaveClass("relative", "z-10");
      expect(heading.parentElement).toHaveClass("h-full", "flex-1");
      expect(sideboard.querySelector("[data-sideboard-card-area]")).toHaveClass("absolute", "inset-0");
      fireEvent.click(toggle);
      expect(toggle).toBeEnabled();
    },
  );

  it.each([
    ["phone-portrait", 4],
    ["phone-landscape", 6],
    ["tablet-portrait", 4],
    ["tablet-landscape", 6],
  ] as const)("keeps_the_empty_%s_draft_sideboard_on_the_shared_%s_column_cap", (responsiveLayout, columnCount) => {
    render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={[]}
        poolGroups={groups([])}
        workspace={state({})}
        preferences={preferences({
          sideboardCollapsed: false,
          phoneDeckVisualColumnCaps: { portrait: 4, landscape: 6 },
        })}
        responsiveLayout={responsiveLayout}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const sideboard = screen.getByRole("region", { name: "Compact pool" });
    expect(within(sideboard).getByText("No cards in the pool")).toBeInTheDocument();
    expect(sideboard.querySelector("[data-card-stack]"))
      .toHaveAttribute("data-sideboard-column-count", String(columnCount));
    expect(sideboard.querySelector("[data-instance-id], [data-drop-placeholder]")).not.toBeInTheDocument();
  });

  it("renders_the_lifted_group_in_order_above_everything_outside_the_workspace", () => {
    const cards = [card("effect-a"), card("effect-b")];
    const source = {
      kind: "draft-effect" as const,
      authorityId: "effect",
      sourceInstanceId: "effect-a",
      instanceIds: ["effect-a", "effect-b"] as const,
      cards,
      sourceIndices: [0, 1],
      interactionGeneration: 1,
      previewWidth: 146,
      previewHeight: 204,
      previewImages: [{ src: "/effect-a.png", alt: "effect-a" }],
      onAdmission: vi.fn(),
      onSettled: vi.fn(),
    };
    const registerLiftedElement = vi.fn();
    const dragController = mockDragController({
      liftedDrag: { token: 3, source, phase: "dragging", cardWidth: 120, cardHeight: 168, grabX: 30, grabY: 40, landing: null },
      registerLiftedElement,
    });

    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "effect-a": { zone: "deck", row: 0, column: 0, order: 0 },
          "effect-b": { zone: "deck", row: 0, column: 0, order: 1 },
        })}
        preferences={preferences()}
        dragController={dragController}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const lifted = document.querySelector<HTMLElement>('[data-drag-projection="effect-a"]')!;
    expect(lifted.parentElement).toBe(document.body);
    expect(container.contains(lifted)).toBe(false);
    expect(lifted).toHaveClass("pointer-events-none", "fixed", "left-0", "top-0", "z-[1000]");
    expect(lifted).toHaveAttribute("data-lifted-drag-phase", "dragging");
    expect(lifted).toHaveAttribute("data-workspace-drag-motion", "enabled");
    expect(lifted.style.width).toBe("244px");
    expect(lifted.style.height).toBe("168px");
    expect(registerLiftedElement).toHaveBeenCalledWith(lifted);
    const group = lifted.querySelector<HTMLElement>("[data-lifted-drag-group]")!;
    expect(group).toHaveClass("draft-lifted-card");
    expect(group.style.transformOrigin).toBe("30px 40px");
    const copies = [...lifted.querySelectorAll<HTMLElement>("[data-drag-instance-id]")];
    expect(copies.map((element) => element.dataset.dragInstanceId)).toEqual(["effect-a", "effect-b"]);
    expect(copies.map((element) => element.style.width)).toEqual(["120px", "120px"]);
    expect(copies[0]).toHaveAttribute("src", "/effect-a.png");
    expect(copies[1].tagName).toBe("SPAN");
    // A pack card has no workspace slot to fade.
    expect(container.querySelector("[data-lifted-source]")).not.toBeInTheDocument();
  });

  it.each([false, true])("lifts_a_desktop_workspace_card_over_a_placeholder_and_lands_it_with_reduced_motion_%s", (reduced) => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    motionState.reduced = reduced;
    const cards = [card("deck-card"), card("deck-sibling")];
    const origin = { left: 18, top: 32, width: 90, height: 126 };
    const placeholder = { left: 270, top: 145, width: 112, height: 157 };
    const landed = { left: 300, top: 150, width: 90, height: 126 };
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const box = (rectangle: { left: number; top: number; width: number; height: number }) => ({
        ...rectangle,
        right: rectangle.left + rectangle.width,
        bottom: rectangle.top + rectangle.height,
        x: rectangle.left,
        y: rectangle.top,
        toJSON: () => ({}),
      }) as DOMRect;
      if (this.getAttribute("aria-label") === "Inspect deck-card") return box(origin);
      if (this.dataset.dropPlaceholder === "deck-card") return box(placeholder);
      if (this.dataset.instanceId === "deck-card" && this.closest('[data-board-column="1"]') !== null) return box(landed);
      if (
        this.closest('[data-zone="deck"]') !== null
        && this.dataset.boardColumn === undefined
        && this.dataset.boardRow === undefined
        && this.dataset.dropState !== undefined
      ) {
        return box({ left: 0, top: 0, width: 400, height: 400 });
      }
      if (this.dataset.boardColumn === "1") return box({ left: 200, top: 0, width: 200, height: 400 });
      return box({ left: 0, top: 0, width: 0, height: 0 });
    });

    function WorkspaceDragHarness() {
      const [workspace, setWorkspace] = useState(state({
        "deck-card": { zone: "deck", row: 0, column: 0, order: 0 },
        "deck-sibling": { zone: "deck", row: 0, column: 0, order: 1 },
      }));
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }),
        subscribePickInteraction: () => () => undefined,
        onDrop: () => { throw new Error("Workspace drags do not dispatch picks."); },
        resolveCollapsedSideboardColumn: () => 0,
      });
      return (
        <DraftWorkspace
          responsiveContext="builder" fixedPool
          deckOnlyIds={NO_DECK_ONLY_IDS}
          pool={cards}
          poolGroups={groups(cards)}
          workspace={workspace}
          preferences={preferences({ deck: { ...preferences().deck, columnCount: 2, rows: "two" } })}
          dragController={dragController}
          onWorkspaceChange={setWorkspace}
          onPreferencesChange={vi.fn()}
        />
      );
    }

    const { container } = render(<WorkspaceDragHarness />);
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const sourceColumn = deck.querySelector<HTMLElement>('[data-board-column="0"]')!;
    const targetColumn = deck.querySelector<HTMLElement>('[data-board-column="1"]')!;
    const cardButton = screen.getByRole("button", { name: "Inspect deck-card" });
    cardButton.setPointerCapture = vi.fn();
    cardButton.releasePointerCapture = vi.fn();

    fireEvent.pointerDown(cardButton, { button: 0, clientX: 30, clientY: 44, isPrimary: true, pointerId: 71, pointerType: "mouse" });
    fireEvent.pointerMove(cardButton, { clientX: 270, clientY: 190, pointerId: 71, pointerType: "mouse" });

    const lifted = document.querySelector<HTMLElement>('[data-drag-projection="deck-card"]')!;
    expect(lifted).toHaveAttribute("data-lifted-drag-phase", "dragging");
    // Grabbed 12px into the card, which stays 12px up and left of the pointer.
    expect(lifted.style.transform).toBe("translate3d(258px, 178px, 0px)");
    expect(lifted.style.width).toBe("90px");
    expect(lifted).toHaveAttribute("data-workspace-drag-motion", reduced ? "reduced" : "enabled");
    expect(lifted.querySelector("[data-lifted-drag-group]")!.classList.contains("draft-lifted-card")).toBe(!reduced);
    const sourceSlot = sourceColumn.querySelector<HTMLElement>('[data-instance-id="deck-card"]')!;
    expect(sourceSlot).toHaveAttribute("data-lifted-source", "ghost");
    expect(sourceSlot).toHaveClass("relative", "opacity-35");
    expect(sourceSlot).not.toHaveClass("absolute");
    expect(targetColumn.querySelector("[data-board-row='0'] [data-drop-placeholder='deck-card']")).toBeInTheDocument();
    expect(document.querySelectorAll("[data-drop-placeholder]")).toHaveLength(1);

    fireEvent.pointerUp(cardButton, { clientX: 270, clientY: 190, pointerId: 71, pointerType: "mouse" });
    const landedSlot = targetColumn.querySelector<HTMLElement>('[data-instance-id="deck-card"]')!;
    expect(landedSlot).toBeInTheDocument();
    expect(sourceColumn.querySelector('[data-instance-id="deck-card"]')).not.toBeInTheDocument();
    expect(document.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
    if (reduced) {
      expect(document.querySelector("[data-drag-projection]")).not.toBeInTheDocument();
      expect(landedSlot).not.toHaveAttribute("data-lifted-source");
      return;
    }
    expect(lifted).toHaveAttribute("data-lifted-drag-phase", "dropping");
    expect(lifted.querySelector("[data-lifted-drag-group]")).toHaveClass("draft-lifted-card-settle");
    expect(lifted.style.transition).toBe("transform 150ms ease-out, opacity 150ms ease-out");
    // The flight ends exactly on the card's new slot, where the card waits hidden.
    expect(lifted.style.transform).toBe("translate3d(300px, 150px, 0px) scale(1)");
    expect(landedSlot).toHaveAttribute("data-lifted-source", "hidden");
    expect(landedSlot).toHaveClass("opacity-0");
    act(() => vi.advanceTimersByTime(200));
    expect(document.querySelector("[data-drag-projection]")).not.toBeInTheDocument();
    expect(landedSlot).not.toHaveAttribute("data-lifted-source");
    expect(landedSlot).not.toHaveClass("opacity-0");
  });

  it("keeps_pointer_moves_inside_one_target_from_rendering_the_workspace", () => {
    const cards = [card("deck-card"), card("deck-sibling")];
    let commits = 0;
    function ProfiledWorkspace() {
      const [workspace, setWorkspace] = useState(state({
        "deck-card": { zone: "deck", row: 0, column: 0, order: 0 },
        "deck-sibling": { zone: "deck", row: 0, column: 0, order: 1 },
      }));
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }),
        subscribePickInteraction: () => () => undefined,
        onDrop: () => { throw new Error("Workspace drags do not dispatch picks."); },
        resolveCollapsedSideboardColumn: () => 0,
      });
      return (
        <Profiler id="workspace" onRender={() => { commits += 1; }}>
          <DraftWorkspace
            responsiveContext="builder" fixedPool
            deckOnlyIds={NO_DECK_ONLY_IDS}
            pool={cards}
            poolGroups={groups(cards)}
            workspace={workspace}
            preferences={preferences({ deck: { ...preferences().deck, columnCount: 2 } })}
            dragController={dragController}
            onWorkspaceChange={setWorkspace}
            onPreferencesChange={vi.fn()}
          />
        </Profiler>
      );
    }

    const { container } = render(<ProfiledWorkspace />);
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const board = deck.querySelector<HTMLElement>("[data-drop-state]")!;
    const columns = [...deck.querySelectorAll<HTMLElement>("[data-board-column]")];
    board.getBoundingClientRect = () => ({ left: 100, top: 100, right: 460, bottom: 400, width: 360, height: 300, x: 100, y: 100, toJSON: () => ({}) } as DOMRect);
    columns[0].getBoundingClientRect = () => ({ left: 100, top: 100, right: 280, bottom: 400, width: 180, height: 300, x: 100, y: 100, toJSON: () => ({}) } as DOMRect);
    columns[1].getBoundingClientRect = () => ({ left: 280, top: 100, right: 460, bottom: 400, width: 180, height: 300, x: 280, y: 100, toJSON: () => ({}) } as DOMRect);
    const cardButton = screen.getByRole("button", { name: "Inspect deck-card" });
    cardButton.getBoundingClientRect = () => ({ left: 120, top: 120, right: 210, bottom: 246, width: 90, height: 126, x: 120, y: 120, toJSON: () => ({}) } as DOMRect);
    cardButton.setPointerCapture = vi.fn();
    cardButton.releasePointerCapture = vi.fn();

    fireEvent.pointerDown(cardButton, { button: 0, clientX: 140, clientY: 140, isPrimary: true, pointerId: 93, pointerType: "mouse" });
    fireEvent.pointerMove(cardButton, { clientX: 300, clientY: 150, pointerId: 93, pointerType: "mouse" });
    expect(columns[1].querySelector('[data-drop-placeholder="deck-card"]')).toBeInTheDocument();
    const commitsWhileHeld = commits;

    for (let step = 1; step <= 20; step += 1) {
      fireEvent.pointerMove(cardButton, { clientX: 300 + step * 7, clientY: 150 + step * 11, pointerId: 93, pointerType: "mouse" });
    }
    expect(commits).toBe(commitsWhileHeld);

    fireEvent.pointerMove(cardButton, { clientX: 200, clientY: 300, pointerId: 93, pointerType: "mouse" });
    expect(commits).toBeGreaterThan(commitsWhileHeld);
    expect(columns[1].querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
  });

  it("places_a_desktop_draft_placeholder_in_its_resolved_row_without_changing_headers", () => {
    const cards = [card("deck-card"), card("deck-sibling"), card("side-card")];
    const source = workspaceDragSource(cards[0], { previewImage: { src: "/alternate-face.png", alt: "Alternate deck card" } });
    const dragController = mockDragController({
      activeTarget: { zone: "deck", column: 1, row: null },
      liftedDrag: liftedWorkspaceDrag(source),
    });

    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "deck-card": { zone: "deck", row: 0, column: 0, order: 0 },
          "deck-sibling": { zone: "deck", row: 0, column: 0, order: 1 },
          "side-card": { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
        preferences={preferences({ deck: { ...preferences().deck, columnCount: 2, rows: "two" } })}
        dragController={dragController}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const sourceColumn = deck.querySelector<HTMLElement>('[data-board-column="0"]')!;
    const targetColumn = deck.querySelector<HTMLElement>('[data-board-column="1"]')!;
    expect(sourceColumn.querySelector('[data-instance-id="deck-card"]')).toHaveAttribute("data-lifted-source", "ghost");
    // The faded card keeps its slot, so the rest of its stack does not move.
    expect(sourceColumn.querySelector<HTMLElement>('[data-instance-id="deck-sibling"]')).toHaveStyle({ marginTop: "-123.3442622951%" });
    expect(targetColumn.querySelector("[data-board-row='0'] [data-drop-placeholder='deck-card']")).toBeInTheDocument();
    expect(targetColumn.querySelector("[data-board-row='1'] [data-drop-placeholder]")).not.toBeInTheDocument();
    expect(targetColumn.querySelector("[data-drop-placeholder] .draft-drop-placeholder")).toBeInTheDocument();
    // It names the drag and the target it shows, which is a gap between rows here.
    const placeholder = targetColumn.querySelector<HTMLElement>("[data-drop-placeholder]")!;
    expect(placeholder).toHaveAttribute("data-drop-placeholder-token", "1");
    expect(placeholder).toHaveAttribute("data-drop-placeholder-zone", "deck");
    expect(placeholder).toHaveAttribute("data-drop-placeholder-column", "1");
    expect(placeholder).toHaveAttribute("data-drop-placeholder-row", "");
    expect(dragController.registerDropPlaceholder).toHaveBeenCalledWith(targetColumn.querySelector("[data-drop-placeholder]"));
    expect(sourceColumn.querySelector("[data-card-count]")).toHaveTextContent("2");
    expect(targetColumn.querySelector("[data-card-count]")).toHaveTextContent("0");
    expect(document.querySelector('[data-drag-projection="deck-card"] img')).toHaveAttribute("src", "/alternate-face.png");
  });

  it("flies_a_dropping_workspace_card_to_its_measured_slot_while_the_card_waits_hidden", () => {
    const cards = [card("deck-card")];
    const source = workspaceDragSource(cards[0]);
    const dragController = mockDragController({
      activeTarget: null,
      liftedDrag: liftedWorkspaceDrag(source, { token: 7, phase: "dropping", landing: { zone: "deck", column: 1, row: 0 } }),
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return this.dataset.instanceId === "deck-card"
        ? { left: 270, top: 145, right: 382, bottom: 302, width: 112, height: 157, x: 270, y: 145, toJSON: () => ({}) } as DOMRect
        : { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    });
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({ "deck-card": { zone: "deck", row: 0, column: 1, order: 0 } })}
        preferences={preferences({ deck: { ...preferences().deck, columnCount: 2, rows: "two" } })}
        dragController={dragController}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(dragController.landLiftedDrag).toHaveBeenCalledWith(7, { left: 270, top: 145, width: 112, height: 157 });
    const landed = container.querySelector('[data-board-column="1"] [data-instance-id="deck-card"]')!;
    expect(landed).toHaveAttribute("data-lifted-source", "hidden");
    expect(landed).toHaveClass("opacity-0");
    expect(container.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
    expect(document.querySelector('[data-drag-projection="deck-card"]')).toHaveAttribute("data-lifted-drag-phase", "dropping");
  });

  it("moves_only_the_placeholder_between_hovered_targets_and_keeps_one_lifted_element", () => {
    const cards = [card("deck-card"), card("deck-sibling"), card("side-card")];
    const source = workspaceDragSource(cards[0]);
    const lifted = liftedWorkspaceDrag(source);
    const registerLiftedElement = vi.fn();
    const props = {
      pool: cards,
      poolGroups: groups(cards),
      workspace: state({
        "deck-card": { zone: "deck", row: 0, column: 0, order: 0 },
        "deck-sibling": { zone: "deck", row: 0, column: 0, order: 1 },
        "side-card": { zone: "sideboard", row: 0, column: 0, order: 0 },
      }),
      preferences: preferences({ deck: { ...preferences().deck, columnCount: 2, rows: "two" } }),
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const controllerFor = (activeTarget: DraftWorkspaceDragController["activeTarget"]) => mockDragController({
      activeTarget,
      liftedDrag: lifted,
      registerLiftedElement,
    });
    const { container, rerender } = render(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} dragController={controllerFor({ zone: "deck", column: 1, row: 0 })} />);
    const liftedElement = document.querySelector('[data-drag-projection="deck-card"]');
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const sideboard = container.querySelector<HTMLElement>('[data-zone="sideboard"]')!;
    expect(deck.querySelector('[data-board-column="1"] [data-drop-placeholder="deck-card"]')).toBeInTheDocument();
    expect(sideboard.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} dragController={controllerFor({ zone: "sideboard", column: 0, row: 0 })} />);
    expect(deck.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
    expect(sideboard.querySelector('[data-board-column="0"] [data-drop-placeholder="deck-card"]')).toBeInTheDocument();
    expect(document.querySelector('[data-drag-projection="deck-card"]')).toBe(liftedElement);

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} dragController={controllerFor(null)} />);
    expect(container.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
    expect(document.querySelector('[data-drag-projection="deck-card"]')).toBe(liftedElement);
  });

  it("keeps_a_desktop_deck_drag_targeting_an_expanded_sideboard_through_geometry_refresh", () => {
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 1;
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      const handle = nextFrame;
      nextFrame += 1;
      frames.set(handle, callback);
      return handle;
    });
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const observers: ResizeObserverCallback[] = [];
    class ControlledResizeObserver {
      constructor(callback: ResizeObserverCallback) { observers.push(callback); }
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
    }
    vi.stubGlobal("ResizeObserver", ControlledResizeObserver);
    const cards = [card("deck-card"), card("side-card")];
    const origin = { left: 18, top: 32, width: 90, height: 126 };
    function ExpandedSideboardDragHarness() {
      const [workspace, setWorkspace] = useState(state({
        "deck-card": { zone: "deck", row: 0, column: 0, order: 0 },
        "side-card": { zone: "sideboard", row: 0, column: 0, order: 0 },
      }));
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }),
        subscribePickInteraction: () => () => undefined,
        onDrop: () => { throw new Error("Workspace drags do not dispatch picks."); },
        resolveCollapsedSideboardColumn: () => 0,
      });
      return (
        <>
          <DraftWorkspace
            deckOnlyIds={NO_DECK_ONLY_IDS}
            pool={cards}
            poolGroups={groups(cards)}
            workspace={workspace}
            preferences={preferences({ deck: { ...preferences().deck, columnCount: 2, rows: "two" } })}
            dragController={dragController}
            onWorkspaceChange={setWorkspace}
            onPreferencesChange={vi.fn()}
          />
          <output data-testid="deck-card-zone">{workspace.placements["deck-card"]?.zone}</output>
        </>
      );
    }

    const { container } = render(<ExpandedSideboardDragHarness />);
    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const sideboard = container.querySelector<HTMLElement>('[data-zone="sideboard"]')!;
    const deckBoard = deck.querySelector<HTMLElement>("[data-drop-state]")!;
    const deckColumn = deck.querySelector<HTMLElement>('[data-board-column="0"]')!;
    const sideboardBoard = sideboard.querySelector<HTMLElement>("[data-drop-state]")!;
    const sideboardColumn = sideboard.querySelector<HTMLElement>('[data-board-column="0"]')!;
    deckBoard.getBoundingClientRect = () => ({ ...origin, right: 218, bottom: 332, width: 200, height: 300, x: origin.left, y: origin.top, toJSON: () => ({}) } as DOMRect);
    deckColumn.getBoundingClientRect = deckBoard.getBoundingClientRect;
    sideboardBoard.getBoundingClientRect = () => ({ left: 420, top: 100, right: 760, bottom: 500, width: 340, height: 400, x: 420, y: 100, toJSON: () => ({}) } as DOMRect);
    sideboardColumn.getBoundingClientRect = sideboardBoard.getBoundingClientRect;
    const cardButton = screen.getByRole("button", { name: "Inspect deck-card" });
    cardButton.getBoundingClientRect = () => ({ ...origin, right: 108, bottom: 158, x: origin.left, y: origin.top, toJSON: () => ({}) } as DOMRect);
    cardButton.setPointerCapture = vi.fn();
    cardButton.releasePointerCapture = vi.fn();

    fireEvent.pointerDown(cardButton, { button: 0, clientX: 30, clientY: 44, isPrimary: true, pointerId: 72, pointerType: "mouse" });
    fireEvent.pointerMove(cardButton, { clientX: 520, clientY: 190, pointerId: 72, pointerType: "mouse" });
    const sourceSlot = deck.querySelector('[data-instance-id="deck-card"]')!;
    expect(sourceSlot).toHaveAttribute("data-lifted-source", "ghost");
    expect(sideboardBoard).toHaveAttribute("data-drop-state", "active");
    expect(sideboardColumn.querySelector('[data-drop-placeholder="deck-card"]')).toBeInTheDocument();

    act(() => observers.forEach((observer) => observer([], {} as ResizeObserver)));
    expect(frames.size).toBe(1);
    act(() => frames.get(1)!(0));
    expect(sourceSlot).toHaveAttribute("data-lifted-source", "ghost");
    expect(sideboardBoard).toHaveAttribute("data-drop-state", "active");
    expect(sideboardColumn.querySelector('[data-drop-placeholder="deck-card"]')).toBeInTheDocument();

    fireEvent.pointerUp(cardButton, { clientX: 520, clientY: 190, pointerId: 72, pointerType: "mouse" });
    expect(screen.getByTestId("deck-card-zone")).toHaveTextContent("sideboard");
  });

  it("keeps_the_faded_source_without_a_placeholder_over_its_own_slot", () => {
    const cards = [card("deck-card")];
    const dragController = mockDragController({
      activeTarget: { zone: "deck", column: 0, row: 0 },
      liftedDrag: liftedWorkspaceDrag(workspaceDragSource(cards[0])),
    });

    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({ "deck-card": { zone: "deck", row: 0, column: 0, order: 0 } })}
        preferences={preferences()}
        dragController={dragController}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const sourceCard = container.querySelector<HTMLElement>('[data-instance-id="deck-card"]')!;
    expect(sourceCard).toHaveAttribute("data-lifted-source", "ghost");
    expect(sourceCard).not.toHaveClass("absolute");
    expect(container.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
  });

  it.each(["deck", "sideboard"] as const)("flies_a_%s_card_dragged_across_a_column_and_back_home", (zone) => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const cards = [card("moving-card")];
    const onWorkspaceChange = vi.fn();
    function DragHarness() {
      const [workspace, setWorkspace] = useState(state({
        "moving-card": { zone, row: 0, column: 0, order: 0 },
      }));
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({ interactionGeneration: 1, interactionGenerationCause: "lifecycle", pickInteractionLocked: false, pendingPickIntent: null }),
        subscribePickInteraction: () => () => undefined,
        onDrop: () => { throw new Error("Workspace drags do not dispatch picks."); },
        resolveCollapsedSideboardColumn: () => 0,
      });
      return <DraftWorkspace
        responsiveContext="builder" fixedPool
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={workspace}
        preferences={preferences({ [zone]: { ...preferences()[zone], columnCount: 2, rows: "two" } })}
        dragController={dragController}
        onWorkspaceChange={(next) => {
          onWorkspaceChange(next);
          setWorkspace(next);
        }}
        onPreferencesChange={vi.fn()}
      />;
    }

    const { container } = render(<DragHarness />);
    const section = container.querySelector<HTMLElement>(`[data-zone="${zone}"]`)!;
    const board = section.querySelector<HTMLElement>("[data-drop-state]")!;
    const columns = [...section.querySelectorAll<HTMLElement>("[data-board-column]")];
    const columnRects = [
      { left: 100, top: 100, right: 280, bottom: 400, width: 180, height: 300, x: 100, y: 100, toJSON: () => ({}) },
      { left: 280, top: 100, right: 460, bottom: 400, width: 180, height: 300, x: 280, y: 100, toJSON: () => ({}) },
    ] as DOMRect[];
    board.getBoundingClientRect = () => ({ left: 100, top: 100, right: 460, bottom: 400, width: 360, height: 300, x: 100, y: 100, toJSON: () => ({}) } as DOMRect);
    columns.forEach((column, index) => {
      column.getBoundingClientRect = () => columnRects[index];
      column.querySelectorAll<HTMLElement>("[data-board-row]").forEach((row) => {
        row.getBoundingClientRect = () => columnRects[index];
      });
    });
    const cardButton = screen.getByRole("button", { name: "Inspect moving-card" });
    cardButton.getBoundingClientRect = () => ({ left: 120, top: 120, right: 210, bottom: 246, width: 90, height: 126, x: 120, y: 120, toJSON: () => ({}) } as DOMRect);
    cardButton.setPointerCapture = vi.fn();
    cardButton.releasePointerCapture = vi.fn();
    const sourceSlot = () => section.querySelector<HTMLElement>('[data-instance-id="moving-card"]')!;

    fireEvent.pointerDown(cardButton, { button: 0, clientX: 140, clientY: 140, isPrimary: true, pointerId: 91, pointerType: "mouse" });
    fireEvent.pointerMove(cardButton, { clientX: 340, clientY: 180, pointerId: 91, pointerType: "mouse" });
    expect(sourceSlot()).toHaveAttribute("data-lifted-source", "ghost");
    expect(columns[1].querySelector('[data-drop-placeholder="moving-card"]')).toBeInTheDocument();

    fireEvent.pointerMove(cardButton, { clientX: 160, clientY: 180, pointerId: 91, pointerType: "mouse" });
    expect(sourceSlot()).toHaveAttribute("data-lifted-source", "ghost");
    expect(container.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();

    cardButton.getBoundingClientRect = () => ({ left: 120, top: 90, right: 210, bottom: 216, width: 90, height: 126, x: 120, y: 90, toJSON: () => ({}) } as DOMRect);
    fireEvent.pointerUp(cardButton, { clientX: 160, clientY: 180, pointerId: 91, pointerType: "mouse" });
    expect(onWorkspaceChange).not.toHaveBeenCalled();
    const lifted = document.querySelector<HTMLElement>('[data-drag-projection="moving-card"]')!;
    expect(lifted).toHaveAttribute("data-lifted-drag-phase", "returning");
    // It flies back to where its slot is now.
    expect(lifted.style.transform).toBe("translate3d(120px, 90px, 0px) scale(1)");
    expect(sourceSlot()).toHaveAttribute("data-lifted-source", "hidden");
    act(() => vi.advanceTimersByTime(200));
    expect(document.querySelector("[data-drag-projection]")).not.toBeInTheDocument();
    expect(sourceSlot()).not.toHaveAttribute("data-lifted-source");
    expect(container.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
  });

  it("suppresses_the_placeholder_when_an_external_update_removes_its_source", () => {
    const dragController = mockDragController({
      activeTarget: { zone: "sideboard", column: 0, row: 0 },
      liftedDrag: liftedWorkspaceDrag(workspaceDragSource(card("deck-card"))),
    });

    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={[]}
        poolGroups={groups([])}
        workspace={state({})}
        preferences={preferences()}
        dragController={dragController}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(container.querySelector("[data-drop-placeholder]")).not.toBeInTheDocument();
  });

  it("places_a_desktop_placeholder_in_an_empty_collapsed_sideboard", () => {
    const cards = [card("deck-card")];
    motionState.reduced = true;
    const dragController = mockDragController({
      activeTarget: { zone: "sideboard", column: 0, row: null },
      liftedDrag: liftedWorkspaceDrag(workspaceDragSource(cards[0], {
        previewImage: { src: null, alt: "Saved front image unavailable" },
      })),
    });

    const { container } = render(
      <DraftWorkspace
        responsiveContext="builder" fixedPool
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({ "deck-card": { zone: "deck", row: 0, column: 0, order: 0 } })}
        preferences={preferences({ sideboardCollapsed: true })}
        dragController={dragController}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const sideboard = container.querySelector<HTMLElement>('[data-drop-target="collapsed-sideboard"]')!;
    expect(sideboard.querySelector('[data-drop-placeholder="deck-card"]')).toBeInTheDocument();
    expect(sideboard.querySelector("[data-card-stack]")).toBeInTheDocument();
    expect(within(sideboard).queryByText("No cards in sideboard")).not.toBeInTheDocument();
    expect(within(sideboard.parentElement!).getByRole("heading", { name: "Pool (0 cards)" })).toBeInTheDocument();
    const lifted = document.querySelector<HTMLElement>('[data-drag-projection="deck-card"]')!;
    expect(lifted).toHaveAttribute("data-workspace-drag-motion", "reduced");
    expect(lifted.querySelector("[data-lifted-drag-group]")).not.toHaveClass("draft-lifted-card");
    expect(lifted).not.toHaveTextContent("Saved front image unavailable");
    expect(lifted.querySelector("img")).not.toBeInTheDocument();
  });

  it.each([
    ["phone-portrait", "draft", "deck", "sideboard"],
    ["phone-landscape", "draft", "deck", "sideboard"],
    ["tablet-portrait", "draft", "deck", "sideboard"],
    ["tablet-landscape", "draft", "deck", "sideboard"],
    ["phone-portrait", "builder", "deck", "sideboard"],
    ["phone-landscape", "builder", "deck", "sideboard"],
    ["tablet-portrait", "builder", "deck", "sideboard"],
    ["tablet-landscape", "builder", "deck", "sideboard"],
    ["phone-portrait", "draft", "sideboard", "deck"],
    ["phone-landscape", "draft", "sideboard", "deck"],
    ["tablet-portrait", "draft", "sideboard", "deck"],
    ["tablet-landscape", "draft", "sideboard", "deck"],
    ["phone-portrait", "builder", "sideboard", "deck"],
    ["phone-landscape", "builder", "sideboard", "deck"],
    ["tablet-portrait", "builder", "sideboard", "deck"],
    ["tablet-landscape", "builder", "sideboard", "deck"],
  ] as const)("lifts_%s_%s_%s_to_%s_workspace_drags_like_desktop", (responsiveLayout, responsiveContext, sourceZone, targetZone) => {
    const cards = [card("side-a"), card("side-b"), card("deck-card")];
    const dragController = mockDragController({
      activeTarget: { zone: targetZone, column: 0, row: null },
      dropState: vi.fn((zone: DraftZone) => ({ zoneActive: zone === targetZone, column: zone === targetZone ? 0 : null, row: null })),
      liftedDrag: liftedWorkspaceDrag(workspaceDragSource(cards[2], {
        canonicalTarget: { zone: sourceZone, column: 0, row: 0 },
      })),
    });
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "side-a": { zone: "sideboard", row: 0, column: 0, order: 0 },
          "side-b": { zone: "sideboard", row: 0, column: 1, order: 0 },
          "deck-card": { zone: sourceZone, row: 0, column: 0, order: 0 },
        })}
        preferences={preferences({
          sideboardCollapsed: false,
          builderPhoneSideboardCollapsed: false,
          phoneDeckVisualColumnCaps: { portrait: 4, landscape: 6 },
        })}
        dragController={dragController}
        responsiveLayout={responsiveLayout}
        responsiveContext={responsiveContext} fixedPool
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(document.querySelector('[data-drag-projection="deck-card"]')).toBeInTheDocument();
    const placeholders = [...container.querySelectorAll<HTMLElement>("[data-drop-placeholder]")];
    expect(placeholders).toHaveLength(1);
    expect(placeholders[0].closest(`[data-zone="${targetZone}"]`)).not.toBeNull();
    for (const slot of container.querySelectorAll('[data-instance-id="deck-card"]')) {
      expect(slot).toHaveAttribute("data-lifted-source", "ghost");
    }
  });

  it.each([
    "phone-portrait",
    "phone-landscape",
    "tablet-portrait",
    "tablet-landscape",
  ] as const)("lifts_a_collapsed_%s_workspace_drag_over_the_collapsed_sideboard", (responsiveLayout) => {
    const cards = [card("deck-card")];
    const dragController = mockDragController({
      activeTarget: { zone: "sideboard", column: 0, row: null },
      dropState: vi.fn(() => ({ zoneActive: true, column: 0, row: null })),
      liftedDrag: liftedWorkspaceDrag(workspaceDragSource(cards[0])),
    });
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({ "deck-card": { zone: "deck", row: 0, column: 0, order: 0 } })}
        preferences={preferences({ sideboardCollapsed: true })}
        dragController={dragController}
        responsiveLayout={responsiveLayout}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(document.querySelector('[data-drag-projection="deck-card"]')).toBeInTheDocument();
    expect(container.querySelector('[data-drop-target="collapsed-sideboard"] [data-drop-placeholder="deck-card"]')).toBeInTheDocument();
    expect(container.querySelectorAll("[data-drop-placeholder]")).toHaveLength(1);
    expect(container.querySelector('[data-instance-id="deck-card"]')).toHaveAttribute("data-lifted-source", "ghost");
  });

  it("keeps_the_desktop_board_visible_across_width_changes_and_cleans_them_up", async () => {
    const harness = installBrowserHarness({ width: 1023 });
    const windowAdd = vi.spyOn(window, "addEventListener");
    const windowRemove = vi.spyOn(window, "removeEventListener");
    const { container, unmount } = render(
      <DraftWorkspace
        responsiveContext="builder" fixedPool
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={[]}
        poolGroups={groups([])}
        workspace={state({})}
        preferences={preferences({ explicitView: null, sideboardCollapsed: null })}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(screen.queryByRole("group", { name: "Workspace view" })).not.toBeInTheDocument();
    expect(screen.queryByText("Build your deck")).not.toBeInTheDocument();
    expect(screen.getAllByRole("toolbar", { name: "Board layout" })).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Show pool (0 cards)" })).toBeInTheDocument();
    expect(container.querySelector('[data-safe-area-probe="true"]')).not.toBeInTheDocument();
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Pin workspace|Unpin workspace/ })).not.toBeInTheDocument();
    expect(harness.mediaQueries).not.toHaveProperty("(min-height: 640px)");
    expect(harness.viewportAdd).not.toHaveBeenCalled();

    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1024 });
    harness.mediaQueries.get("(min-width: 1024px)")!.dispatchEvent(new Event("change"));
    await waitFor(() => expect(screen.getAllByRole("toolbar", { name: "Board layout" })).toHaveLength(1));
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1023 });
    harness.mediaQueries.get("(min-width: 1024px)")!.dispatchEvent(new Event("change"));
    await waitFor(() => expect(screen.getAllByRole("toolbar", { name: "Board layout" })).toHaveLength(1));

    const resizeRegistration = windowAdd.mock.calls.find(([type]) => type === "resize")!;
    unmount();
    expect(windowRemove).toHaveBeenCalledWith(...resizeRegistration);
    for (const query of ["(min-width: 1024px)"]) {
      const media = harness.mediaQueries.get(query)!;
      expect(media.removeEventListener).toHaveBeenCalledWith(...media.addEventListener.mock.calls[0]);
    }
  });

  it("commits_repaired_geometry_through_onWorkspaceChange_exactly_once", async () => {
    const cards = [card("deck-card"), card("side-card")];
    const workspaceChanges = vi.fn();
    const { rerender } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "deck-card": { zone: "deck", row: 8, column: 8, order: 7 },
          "side-card": { zone: "sideboard", row: 9, column: 9, order: 4 },
          stale: { zone: "deck", row: 0, column: 0, order: 0 },
        }, [{ instanceId: "basic", name: "Island" }])}
        preferences={preferences()}
        onWorkspaceChange={workspaceChanges}
        onPreferencesChange={vi.fn()}
      />,
    );

    await waitFor(() => expect(workspaceChanges).toHaveBeenCalledTimes(1));
    const repaired = workspaceChanges.mock.calls[0][0] as DraftWorkspaceState;
    expect(repaired.placements).toMatchObject({
      "deck-card": { zone: "deck", row: 0, column: 3, order: 0 },
      "side-card": { zone: "sideboard", row: 0, column: 1, order: 0 },
      basic: { zone: "deck", row: 0, column: 0, order: 0 },
    });
    expect(repaired.placements).not.toHaveProperty("stale");
    expect(Object.keys(repaired.placements).sort()).toEqual(["basic", "deck-card", "side-card"]);

    rerender(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={repaired}
        preferences={preferences()}
        onWorkspaceChange={workspaceChanges}
        onPreferencesChange={vi.fn()}
      />,
    );
    await waitFor(() => expect(workspaceChanges).toHaveBeenCalledTimes(1));
  });

  it("does_not_call_onWorkspaceChange_for_already_normalized_input", () => {
    const cards = [
      card("shared-a", "Shared Name", "AAA", "1"),
      card("shared-b", "Shared Name", "BBB", "2"),
    ];
    const workspaceChanges = vi.fn();
    render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "shared-a": { zone: "deck", row: 0, column: 0, order: 0 },
          "shared-b": { zone: "sideboard", row: 0, column: 0, order: 0 },
          basic: { zone: "deck", row: 0, column: 0, order: 1 },
        }, [{ instanceId: "basic", name: "Island" }])}
        preferences={preferences()}
        onWorkspaceChange={workspaceChanges}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(workspaceChanges).not.toHaveBeenCalled();
  });

  it("renders_each_live_identity_exactly_once_after_restored_out_of_range_placement_normalization", () => {
    const cards = [card("one"), card("two")];
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          one: { zone: "deck", row: 4, column: 40, order: 8 },
          two: { zone: "sideboard", row: 4, column: 40, order: 8 },
          stale: { zone: "deck", row: 0, column: 0, order: 0 },
        }, [{ instanceId: "basic", name: "Island" }])}
        preferences={preferences()}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect([...container.querySelectorAll("[data-instance-id]")]
      .map((element) => element.getAttribute("data-instance-id"))
      .sort()).toEqual(["basic", "one", "two"]);
  });

  it.each([null, true, false])("shows the Pool as the desktop draft's main board whatever collapse was saved (%s)", (sideboardCollapsed) => {
    const cards = [card("picked"), card("maindecked")];
    const { container } = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({
          picked: { zone: "sideboard", row: 0, column: 0, order: 0 },
          maindecked: { zone: "deck", row: 0, column: 0, order: 0 },
        })}
        initialPreferences={preferences({ sideboardCollapsed })}
        responsiveLayout="desktop"
        responsiveContext="draft"
      />,
    );

    const composition = container.querySelector<HTMLElement>("[data-workspace-composition]")!;
    expect(composition).toHaveAttribute("data-workspace-composition", "pool-first");
    const [pool, rail] = [...composition.children] as HTMLElement[];
    expect(composition.children).toHaveLength(2);
    expect(pool).toHaveAttribute("data-zone", "sideboard");
    // A card board with one column per color group, never the compact list.
    expect(pool.querySelectorAll("[data-board-column]")).toHaveLength(preferences().sideboard.columnCount);
    expect(pool.querySelector('[data-board-column] [data-instance-id="picked"]')).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Compact pool" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^(Show|Hide) pool/ })).not.toBeInTheDocument();
    expect(within(rail).getByRole("region", { name: "Your picks" })).toBeInTheDocument();
    expect(rail.querySelector('[data-zone="deck"] [data-instance-id="maindecked"]')).toBeInTheDocument();
  });

  it("shows one filter panel above both of the desktop draft's boards", () => {
    const cards = [card("picked")];
    const { container } = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences()}
        responsiveLayout="desktop"
        responsiveContext="draft"
      />,
    );
    const composition = container.querySelector<HTMLElement>('[data-workspace-composition="pool-first"]')!;
    const poolBoard = composition.querySelector<HTMLElement>(':scope > [data-zone="sideboard"]')!;
    fireEvent.click(within(poolBoard).getByRole("button", { name: "Filters" }));
    expect(within(poolBoard).getByRole("button", { name: "Filters" })).toHaveAttribute("aria-expanded", "true");
    const search = screen.getByRole("searchbox", { name: "Search names, types and rules text" });
    expect(composition).not.toContainElement(search);
    expect(search.compareDocumentPosition(composition) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it.each(["tablet-portrait", "tablet-landscape"] as const)("opens a %s draft with the Pool's cards shown", (responsiveLayout) => {
    const props = {
      cards: [card("picked")],
      initialWorkspace: state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } }),
      responsiveLayout,
      responsiveContext: "draft" as const,
    };
    const opened = render(<StatefulWorkspace {...props} initialPreferences={preferences({ sideboardCollapsed: null })} />);
    expect(screen.getByRole("button", { name: "Inspect picked" })).toBeInTheDocument();
    opened.unmount();

    render(<StatefulWorkspace {...props} initialPreferences={preferences({ sideboardCollapsed: true })} />);
    expect(screen.queryByRole("button", { name: "Inspect picked" })).not.toBeInTheDocument();
  });

  it("shows the tablet portrait draft's Pool beside its Deck", () => {
    const { container } = render(
      <StatefulWorkspace
        cards={[card("picked")]}
        initialWorkspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ sideboardCollapsed: null })}
        responsiveLayout="tablet-portrait"
        responsiveContext="draft"
      />,
    );
    const composition = container.querySelector<HTMLElement>("[data-workspace-composition]")!;
    expect(composition).toHaveClass("grid", "grid-cols-2");
    const [deck, pool] = [...composition.children] as HTMLElement[];
    expect(deck).toHaveAttribute("data-zone", "deck");
    expect(pool).toHaveAttribute("data-zone", "sideboard");
    // In the grid's flow, not a layer over the Deck.
    expect(pool).not.toHaveClass("absolute");
  });

  // Every layout with both boards on screen, under the arrows that point from
  // one board to the other there. A Pool on the right keeps Up and Down too.
  const POOL_LEFT = { toPool: ["ArrowLeft"], toDeck: ["ArrowRight"] };
  const POOL_RIGHT = { toPool: ["ArrowRight", "ArrowDown"], toDeck: ["ArrowLeft", "ArrowUp"] };
  const POOL_BELOW = { toPool: ["ArrowDown"], toDeck: ["ArrowUp"] };
  it.each([
    ["desktop", "draft", POOL_LEFT],
    ["tablet-portrait", "draft", POOL_RIGHT],
    ["tablet-landscape", "draft", POOL_BELOW],
    ["phone-portrait", "draft", POOL_BELOW],
    ["phone-landscape", "draft", POOL_BELOW],
    ["desktop", "builder", POOL_BELOW],
    ["tablet-landscape", "builder", POOL_RIGHT],
    ["phone-landscape", "builder", POOL_RIGHT],
  ] as const)("moves copies across a %s %s's boards with the arrows that point at them", (
    responsiveLayout, responsiveContext, { toPool, toDeck },
  ) => {
    for (const from of ["sideboard", "deck"] as const) {
      const [destination, expected] = from === "deck" ? ["sideboard", toPool] as const : ["deck", toDeck] as const;
      for (const key of ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"]) {
        const workspaceChanges = vi.fn();
        const view = render(
          <StatefulWorkspace
            cards={[card("picked")]}
            initialWorkspace={state({ picked: { zone: from, row: 0, column: 0, order: 0 } })}
            initialPreferences={preferences()}
            workspaceChanges={workspaceChanges}
            responsiveLayout={responsiveLayout}
            responsiveContext={responsiveContext}
          />,
        );
        const copy = (zone: DraftZone) => view.container.querySelector<HTMLButtonElement>(
          `[data-zone="${zone}"] [data-instance-id="picked"] > button`,
        );
        // The phone editor opens with its Pool folded away.
        const show = screen.queryByRole("button", { name: /^Show pool/ });
        if (show) fireEvent.click(show);
        copy(from)!.focus();
        fireEvent.keyDown(copy(from)!, { key, ctrlKey: true, shiftKey: true });
        const moves = (expected as readonly string[]).includes(key);
        expect(copy(moves ? destination : from), `${key} from the ${from}`).toHaveFocus();
        expect(workspaceChanges, `${key} from the ${from}`).toHaveBeenCalledTimes(moves ? 1 : 0);
        view.unmount();
      }
    }
  });

  it("opens the phone draft's text list on the Pool", () => {
    const { container } = render(
      <StatefulWorkspace
        cards={[card("picked")]}
        initialWorkspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ explicitView: null })}
        responsiveLayout="phone-portrait"
        responsiveContext="draft"
      />,
    );
    expect(container.querySelector('[aria-label="Card pool"] [data-instance-id="picked"]')).toBeInTheDocument();
  });

  it("updates_deck_sideboard_and_collapsed_sideboard_counts_after_semantic_movement", () => {
    const cards = [card("shared-a", "Shared Name"), card("shared-b", "Shared Name")];
    const workspaceChanges = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({
          "shared-a": { zone: "deck", row: 0, column: 0, order: 0 },
          "shared-b": { zone: "deck", row: 0, column: 0, order: 1 },
        })}
        initialPreferences={preferences({ explicitView: "compact", sideboardCollapsed: true })}
        workspaceChanges={workspaceChanges}
      />,
    );

    const first = container.querySelector<HTMLElement>('[data-instance-id="shared-a"]')!;
    fireEvent.keyDown(within(first).getByRole("button", { name: "Inspect Shared Name" }), {
      key: "ArrowDown",
      ctrlKey: true,
      shiftKey: true,
    });
    expect(screen.getByText("Deck (1 card)")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Show pool (1 card)" })).toBeInTheDocument();
    expect(lastWorkspaceChange(workspaceChanges).placements["shared-a"].zone).toBe("sideboard");
    expect(lastWorkspaceChange(workspaceChanges).placements["shared-b"].zone).toBe("deck");
  });

  it("keeps_empty_deck_and_sideboard_as_labeled_move_destinations", () => {
    const { container } = render(
      <DraftWorkspace
        responsiveContext="builder" fixedPool
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={[]}
        poolGroups={groups([])}
        workspace={state({})}
        preferences={preferences()}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(container.querySelector('[data-zone="deck"]')).toHaveAccessibleName("Deck");
    expect(container.querySelector('[data-zone="sideboard"]')).toHaveAccessibleName("Pool");
    const deckHeading = screen.getByRole("heading", { name: "Deck (0 cards)", level: 2 });
    const deckToolbar = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!)
      .getByRole("toolbar", { name: "Board layout" });
    expect(deckToolbar.firstElementChild).toBe(deckHeading);
    expect(deckToolbar).toHaveClass("py-1.5");
    expect(deckToolbar).not.toHaveClass("py-2.5");
    expect(deckToolbar).toContainElement(within(deckToolbar).getByRole("button", { name: "Group by" }));
    expect(screen.getByText("Pool (0 cards)")).toBeInTheDocument();
  });

  it("shows_live_deck_only_creature_and_land_counts_in_the_draft_deck_header", () => {
    const cards = [
      { ...card("creature"), type_line: "Creature — Human" },
      { ...card("creature-land"), type_line: "Land Creature — Dryad" },
      { ...card("land"), type_line: "Basic Land — Forest" },
      { ...card("side-creature"), type_line: "Artifact Creature" },
      { ...card("side-land"), type_line: "Land" },
    ];
    const workspace = state({
      creature: { zone: "deck", row: 0, column: 0, order: 0 },
      "creature-land": { zone: "deck", row: 0, column: 0, order: 1 },
      land: { zone: "deck", row: 0, column: 1, order: 0 },
      "side-creature": { zone: "sideboard", row: 0, column: 0, order: 0 },
      "side-land": { zone: "sideboard", row: 0, column: 1, order: 0 },
      "deck-basic": { zone: "deck", row: 0, column: 1, order: 1 },
      "side-basic": { zone: "sideboard", row: 0, column: 1, order: 1 },
    }, [
      { instanceId: "deck-basic", name: "Island" },
      { instanceId: "side-basic", name: "Mountain" },
    ]);
    const { container, rerender } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={workspace}
        preferences={preferences()}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    const summary = deck.querySelector<HTMLOutputElement>("[data-deck-type-counts]")!;
    expect(within(summary).getByLabelText("2 Creature")).toBeInTheDocument();
    expect(within(summary).getByLabelText("3 Land")).toBeInTheDocument();
    expect(container.querySelectorAll("[data-deck-type-counts]")).toHaveLength(1);

    rerender(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={{
          ...workspace,
          placements: {
            ...workspace.placements,
            creature: { zone: "sideboard", row: 0, column: 0, order: 0 },
          },
        }}
        preferences={preferences()}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );
    expect(within(summary).getByLabelText("1 Creature")).toBeInTheDocument();
  });

  it("keeps_the_desktop_board_visible_when_a_compact_preference_is_restored", () => {
    const cards = [card("one")];
    const workspaceChanges = vi.fn();
    const workspace = state({ one: { zone: "deck", row: 0, column: 0, order: 0 } });
    const props = {
      pool: cards,
      poolGroups: groups(cards),
      workspace,
      onWorkspaceChange: workspaceChanges,
      onPreferencesChange: vi.fn(),
    };
    const { rerender } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        {...props}
        preferences={preferences({ explicitView: "compact" })}
      />,
    );

    expect(screen.queryByRole("group", { name: "Workspace view" })).not.toBeInTheDocument();
    expect(screen.getAllByRole("toolbar", { name: "Board layout" })).toHaveLength(2);
    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ explicitView: "board" })} />);
    expect(screen.getAllByRole("toolbar", { name: "Board layout" })).toHaveLength(2);
    expect(workspaceChanges).not.toHaveBeenCalled();
  });

  it("switches_builder_phone_compact_and_visual_views_without_a_compact_landscape_sideboard", () => {
    const preferenceChanges = vi.fn();
    const props = {
      pool: [card("one")],
      poolGroups: groups([card("one")]),
      workspace: state({ one: { zone: "deck", row: 0, column: 0, order: 0 } }),
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: preferenceChanges,
      deckControls: <button type="button">Add Lands</button>,
      compactDeckControls: <button type="button">Add Lands</button>,
      responsiveLayout: "phone-landscape" as const,
      responsiveContext: "builder" as const,
      fixedPool: true,
    };
    const { container, rerender } = render(
      <DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ explicitView: null })} />,
    );

    expect(screen.getByRole("button", { name: "Visual builder" })).toHaveClass("min-h-11");
    const phonePrimary = container.querySelector<HTMLElement>("[data-compact-pool-primary-controls]")!;
    expect(within(phonePrimary).getAllByRole("button").map((button) => button.textContent))
      .toEqual(["Group by", "Filters", "Add Lands", "Visual builder"]);
    expect(phonePrimary.children[3]).toHaveAttribute("data-deck-type-counts");
    expect(container.querySelector("[data-compact-pool-trailing-controls]")).toHaveClass("ml-auto");
    expect(container.querySelector("[data-deck-type-counts]")).toHaveClass("text-[0.65625rem]");
    expect(screen.queryByRole("region", { name: "Compact pool" })).not.toBeInTheDocument();
    expect(container.querySelector<HTMLElement>("[data-zone='deck']")).toHaveClass("overflow-hidden");
    fireEvent.click(screen.getByRole("button", { name: "Visual builder" }));
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ explicitView: "board" }));

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ explicitView: "board" })} />);
    expect(screen.getByRole("button", { name: "Text builder" })).toHaveClass("ml-auto", "min-h-11");
    expect(screen.getByRole("region", { name: "Compact pool" })).toBeInTheDocument();
    expect(container.querySelector<HTMLElement>("[data-zone='deck']")).toHaveClass("overflow-y-auto", "overscroll-contain");
    fireEvent.click(screen.getByRole("button", { name: "Text builder" }));
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ explicitView: "compact" }));

    rerender(<DraftWorkspace
      deckOnlyIds={NO_DECK_ONLY_IDS}
      {...props}
      responsiveLayout="desktop"
      preferences={preferences({ explicitView: "compact" })}
    />);
    expect(screen.queryByRole("button", { name: "Visual builder" })).not.toBeInTheDocument();
    expect(screen.getAllByRole("toolbar", { name: "Board layout" })).toHaveLength(2);

    rerender(<DraftWorkspace
      deckOnlyIds={NO_DECK_ONLY_IDS}
      {...props}
      responsiveLayout="phone-portrait"
      preferences={preferences({ explicitView: "compact" })}
    />);
    expect(screen.queryByRole("region", { name: "Compact pool" })).not.toBeInTheDocument();

    rerender(<DraftWorkspace
      deckOnlyIds={NO_DECK_ONLY_IDS}
      {...props}
      responsiveLayout="phone-portrait"
      preferences={preferences({ explicitView: "board" })}
    />);
    expect(screen.getByRole("region", { name: "Compact pool" })).toBeInTheDocument();
    expect(screen.getByRole("toolbar", { name: "Board layout" })).toHaveClass("px-2");
    expect(container.querySelector("[data-deck-type-counts]")).toHaveClass("text-[0.65625rem]");
    const phoneVisualToolbar = screen.getByRole("toolbar", { name: "Board layout" });
    expect(Array.from(phoneVisualToolbar.children).slice(0, 6).map((child) => (
      child.hasAttribute("data-deck-type-counts") ? "DeckTypeCounts" : child.textContent
    ))).toEqual(["Layout", "Add Lands", "DeckTypeCounts", "Show headers", "Filters", "Text builder"]);

    rerender(<DraftWorkspace
      deckOnlyIds={NO_DECK_ONLY_IDS}
      {...props}
      responsiveLayout="tablet-portrait"
      preferences={preferences({ explicitView: "compact" })}
    />);
    const tabletPrimary = container.querySelector<HTMLElement>("[data-compact-pool-primary-controls]")!;
    expect(within(tabletPrimary).getAllByRole("button").map((button) => button.textContent))
      .toEqual(["Group by", "Filters", "Add Lands", "Visual builder"]);
    expect(within(tabletPrimary).getByRole("button", { name: "Visual builder" })).toHaveClass("min-h-11");
    expect(container.querySelector("[data-deck-type-counts]")).toHaveClass("text-sm");
    expect(container.querySelector<HTMLElement>("[data-zone='deck']")).toHaveClass("overflow-hidden");
    expect(container.querySelector("[data-workspace-composition='collapsed']"))
      .toHaveClass("flex", "h-full", "min-h-0", "flex-col", "overflow-hidden");
    expect(screen.queryByRole("heading", { name: "Deck (1 card)", level: 2 })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Compact pool" })).not.toBeInTheDocument();
    fireEvent.click(within(tabletPrimary).getByRole("button", { name: "Group by" }));
    const sortDialog = within(screen.getByRole("dialog", { name: "Group by" }));
    fireEvent.click(within(sortDialog.getByRole("group", { name: "Group by" })).getByRole("button", { name: "Color" }));
    expect(within(tabletPrimary).getByRole("button", { name: "Group by" })).toBeInTheDocument();

    rerender(<DraftWorkspace
      deckOnlyIds={NO_DECK_ONLY_IDS}
      {...props}
      responsiveLayout="tablet-portrait"
      preferences={preferences({ explicitView: "board" })}
    />);
    expect(screen.getByRole("button", { name: "Text builder" })).toHaveClass("min-h-11");
    expect(screen.getByRole("toolbar", { name: "Board layout" })).toHaveClass("px-4");
    expect(container.querySelector("[data-deck-type-counts]")).toHaveClass("text-sm");
    const tabletVisualToolbar = screen.getByRole("toolbar", { name: "Board layout" });
    expect(Array.from(tabletVisualToolbar.children).slice(0, 6).map((child) => (
      child.hasAttribute("data-deck-type-counts") ? "DeckTypeCounts" : child.textContent
    ))).toEqual(["Layout", "Add Lands", "DeckTypeCounts", "Headers", "Filters", "Text builder"]);
    expect(screen.getByRole("button", { name: "Text builder" })).toHaveClass("ml-auto");

    rerender(<DraftWorkspace
      deckOnlyIds={NO_DECK_ONLY_IDS}
      {...props}
      responsiveLayout="tablet-landscape"
      preferences={preferences({ explicitView: "board" })}
    />);
    expect(screen.getByRole("button", { name: "Text builder" })).toHaveClass("min-h-11");
  });

  it.each(["tablet-portrait", "tablet-landscape"] as const)(
    "keeps builder compact content reachable after collapsing the %s visual deck",
    (responsiveLayout) => {
      const preferenceChanges = vi.fn();
      const props = {
        pool: [card("one")],
        poolGroups: groups([card("one")]),
        workspace: state({ one: { zone: "deck", row: 0, column: 0, order: 0 } }),
        onWorkspaceChange: vi.fn(),
        onPreferencesChange: preferenceChanges,
        compactDeckControls: <button type="button">Add Lands</button>,
        responsiveLayout,
        responsiveContext: "builder" as const,
      fixedPool: true,
      };
      expect(shouldShowDraftWorkspaceDeck(true, true)).toBe(true);
      const { rerender } = render(
        <DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ explicitView: "board" })} />,
      );

      fireEvent.click(screen.getByRole("button", { name: "Text builder" }));
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ explicitView: "compact" }));

      rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ explicitView: "compact" })} />);
      expect(screen.getByRole("button", { name: "Group by" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Add Lands" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Visual builder" })).toBeInTheDocument();
      expect(screen.getByText("one")).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Visual builder" }));
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ explicitView: "board" }));
    },
  );

  it("keeps_the_fixed_pool_editor's_collapsed_sideboard_at_its_own_card_width", () => {
    const props = {
      pool: [] as DraftCardInstance[],
      poolGroups: groups([]),
      workspace: state({}),
      preferences: preferences({ explicitView: "compact", sideboardCollapsed: true }),
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
      responsiveLayout: "desktop" as const,
    };
    const { container } = render(
      <DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} responsiveContext="builder" fixedPool />,
    );
    expect(container.querySelector<HTMLElement>("[data-workspace-composition='collapsed']")!.style
      .getPropertyValue("--collapsed-sideboard-card-width")).toBe("240.89999999999998px");
  });

  it("renders_collapsed_sideboard_cards_with_preview_empty_state_and_move_to_deck", () => {
    const cards = [card("side", "Side Card", "CUB", "42")];
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const onCardHover = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({ side: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ explicitView: "compact" })}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
        onCardHover={onCardHover}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Hide pool" }));
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ sideboardCollapsed: true }));
    expect(screen.getByRole("button", { name: "Show pool (1 card)" })).toHaveAttribute("aria-expanded", "false");
    const compactSideboard = screen.getByRole("region", { name: "Compact pool" });
    const compactCard = container.querySelector<HTMLElement>(
      '[aria-label="Compact pool"] [data-instance-id="side"]',
    )!;
    fireEvent.mouseEnter(within(compactCard).getByRole("button", { name: "Inspect Side Card" }));
    expect(onCardHover).toHaveBeenLastCalledWith({
      name: "Side Card",
      sourcePrinting: { setCode: "CUB", collectorNumber: "42" },
    });

    fireEvent.click(within(compactCard).getByRole("button", { name: "Inspect Side Card" }));
    expect(lastWorkspaceChange(workspaceChanges).placements.side.zone).toBe("deck");
    expect(within(compactSideboard).getByText("No cards in the pool")).toBeInTheDocument();
  });

  it("removes_virtual_basics_clicked_in_the_phone_text_sideboard_filter", () => {
    const workspaceChanges = vi.fn();
    render(
      <StatefulWorkspace
        cards={[]}
        initialWorkspace={state(
          { basic: { zone: "sideboard", row: 0, column: 0, order: 0 } },
          [{ instanceId: "basic", name: "Island" }],
        )}
        initialPreferences={preferences({ explicitView: "compact", sideboardCollapsed: false })}
        workspaceChanges={workspaceChanges}
        responsiveLayout="phone-landscape"
        preferenceChanges={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Pool (1)" }));
    const sideboardPoolCard = screen.getByRole("button", { name: "Remove Island" });
    expect(sideboardPoolCard)
      .toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Island" }));

    expect(lastWorkspaceChange(workspaceChanges)).toMatchObject({
      placements: {},
      virtualBasics: [],
    });
    expect(screen.getByText("No cards in this view")).toBeInTheDocument();
  });

  it("resolves_restored_rarity_to_color_for_cube_board_ui_order_and_mutations", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake());
    const cards = [
      card("low", "Low Cost", "CUB", "1", 1),
      card("high", "High Cost", "CUB", "2", 3),
    ];
    const preferenceChanges = vi.fn();
    const workspaceChanges = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        poolGroups={cubeGroups(cards)}
        initialWorkspace={state({
          low: { zone: "deck", row: 0, column: 0, order: 0 },
          high: { zone: "deck", row: 0, column: 1, order: 0 },
        })}
        initialPreferences={preferences({
          deck: { sort: "rarity", order: "none", columnCount: 2, rows: "one", showHeaders: true },
        })}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
      />,
    );

    const deck = container.querySelector<HTMLElement>('[data-zone="deck"]')!;
    expect([...deck.querySelectorAll("[data-instance-id]")]
      .map((element) => element.getAttribute("data-instance-id"))).toEqual(["low", "high"]);
    const headers = within(deck).getAllByRole("banner");
    expect(headers).toHaveLength(2);
    expect(headers[0].querySelector("[data-sort-designation]")).toHaveAttribute("title", "Blue");
    expect(headers[1].querySelector("[data-sort-designation]")).toHaveAttribute("title", "Blue");

    const sortSelect = within(deck).getByRole("button", { name: "Group by" });
    expect(sortSelect).toHaveTextContent("Color");
    expect(preferenceChanges).not.toHaveBeenCalled();
    sortSelect.focus();
    fireEvent.click(sortSelect);
    fireEvent.click(screen.getByRole("option", { name: "Type" }));
    expect(sortSelect).toBeDisabled();
    expect(sortSelect.closest('[role="toolbar"]')).toHaveFocus();
    await waitFor(() => expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
      deck: expect.objectContaining({ sort: "type" }),
    })));
    expect(sortSelect).toHaveFocus();
    expect(order).toHaveBeenLastCalledWith(cards, expect.objectContaining({ grouping: "type", order: null }));
    expect(screen.queryByRole("option", { name: "Rarity" })).not.toBeInTheDocument();

    const twoRows = within(deck).getByRole("button", { name: "Two rows" });
    const callsAfterSort = preferenceChanges.mock.calls.length;
    fireEvent.blur(sortSelect);
    twoRows.focus();
    expect(twoRows).toHaveFocus();
    expect(preferenceChanges).toHaveBeenCalledTimes(callsAfterSort);

    fireEvent.click(twoRows);
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
      deck: expect.objectContaining({ sort: "type", rows: "two" }),
    }));
    expect(lastWorkspaceChange(workspaceChanges).placements.low.zone).toBe("deck");
    expect(lastWorkspaceChange(workspaceChanges).placements.high.zone).toBe("deck");
  });

  it("does_not_move_focus_to_the_workspace_when_pick_interaction_locks", () => {
    const cards = [card("focused")];
    const workspace = state({
      focused: { zone: "deck", row: 0, column: 0, order: 0 },
    });
    const props = {
      pool: cards,
      poolGroups: groups(cards),
      workspace,
      preferences: preferences(),
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const pickControl = document.createElement("button");
    document.body.append(pickControl);
    pickControl.focus();

    const { container, rerender } = render(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} interactionLocked={false} />);
    expect(pickControl).toHaveFocus();

    rerender(<DraftWorkspace deckOnlyIds={NO_DECK_ONLY_IDS} {...props} interactionLocked />);

    expect(pickControl).toHaveFocus();
    expect(container.querySelector('[aria-label="Deck workspace"] > [role="status"]'))
      .toHaveTextContent("Pick in progress.");
  });

  it("preserves_loaded_workspace_images_through_a_pick_lock", () => {
    const cards = [card("deck", "Deck Card"), card("side", "Sideboard Card")];
    const workspace = state({
      deck: { zone: "deck", row: 0, column: 0, order: 0 },
      side: { zone: "sideboard", row: 0, column: 0, order: 0 },
    });
    const sharedProps = {
      pool: cards,
      poolGroups: groups(cards),
      workspace,
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const expanded = render(
      <DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...sharedProps} preferences={preferences({ sideboardCollapsed: false })} interactionLocked={false} />,
    );
    const deckImage = screen.getByAltText("Deck Card");
    const sideboardImage = screen.getByAltText("Sideboard Card");

    expanded.rerender(
      <DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...sharedProps} preferences={preferences({ sideboardCollapsed: false })} interactionLocked />,
    );

    expect(screen.getByAltText("Deck Card")).toBe(deckImage);
    expect(screen.getByAltText("Sideboard Card")).toBe(sideboardImage);
    expect(deckImage).toHaveAttribute("src", "/card.png");
    expect(sideboardImage).toHaveAttribute("src", "/card.png");
    expect(expanded.container.querySelector("fieldset")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Inspect Deck Card" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Inspect Sideboard Card" })).toBeDisabled();
    expanded.unmount();

    const compact = render(
      <DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...sharedProps} preferences={preferences({ sideboardCollapsed: true })} interactionLocked={false} />,
    );
    const compactImage = screen.getByAltText("Sideboard Card");

    compact.rerender(
      <DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...sharedProps} preferences={preferences({ sideboardCollapsed: true })} interactionLocked />,
    );

    expect(screen.getByAltText("Sideboard Card")).toBe(compactImage);
    expect(compactImage).toHaveAttribute("src", "/card.png");
    expect(compact.container.querySelector("fieldset")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Inspect Sideboard Card" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Move Sideboard Card to Deck" })).toBeDisabled();
  });

  it("moves_deck_to_sideboard_with_destination_columns_rows_position_and_announcement", () => {
    const cards = [card("moving")];
    const workspaceChanges = vi.fn();
    const twoRowDeck = preferences({
      deck: { sort: "cmc", order: "none", columnCount: 4, rows: "two", showHeaders: true },
      sideboard: { sort: "color", order: "none", columnCount: 2, rows: "one", showHeaders: true },
    });
    render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({ moving: { zone: "deck", row: 0, column: 3, order: 0 } })}
        initialPreferences={twoRowDeck}
        workspaceChanges={workspaceChanges}
      />,
    );

    fireEvent.keyDown(screen.getByRole("button", { name: "Inspect moving" }), {
      key: "ArrowDown",
      ctrlKey: true,
      shiftKey: true,
    });
    expect(lastWorkspaceChange(workspaceChanges).placements.moving).toEqual({
      zone: "sideboard", row: 0, column: 1, order: 0,
    });
    expect(screen.getByText("Moved moving to Pool, column 2, position 1.")).toBeInTheDocument();
  });

  // R9/R11: the workspace hands the engine's Deck-only capability to every
  // board it renders: the Deck and Pool boards and the collapsed sideboard.
  it("passes_the_engine_deck_only_capability_to_every_board_and_the_collapsed_sideboard", () => {
    const cards = [{ ...card("piper-twin"), name: "The Prismatic Piper" }];
    const workspaceChanges = vi.fn();
    const initialWorkspace = state({
      "piper-twin": { zone: "deck", row: 0, column: 0, order: 0 },
      "piper-virtual": { zone: "deck", row: 0, column: 0, order: 1 },
      "island-pool": { zone: "sideboard", row: 0, column: 0, order: 0 },
    }, [
      { instanceId: "piper-virtual", name: "The Prismatic Piper" },
      { instanceId: "island-pool", name: "Island" },
    ]);
    // An ordinary virtual Island deliberately marked Deck-only: the boards
    // must follow the supplied capability, not a name.
    const deckOnly = new Set(["piper-virtual", "island-pool"]);
    const { unmount } = render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={initialWorkspace}
        initialPreferences={preferences()}
        workspaceChanges={workspaceChanges}
        deckOnlyIds={deckOnly}
      />,
    );
    const inspect = (id: string) => document.querySelector<HTMLElement>(`[data-instance-id="${id}"] button`)!;
    fireEvent.keyDown(inspect("piper-virtual"), { key: "ArrowDown", ctrlKey: true, shiftKey: true });
    expect(workspaceChanges).not.toHaveBeenCalled();
    fireEvent.keyDown(inspect("piper-twin"), { key: "ArrowDown", ctrlKey: true, shiftKey: true });
    expect(lastWorkspaceChange(workspaceChanges).placements["piper-twin"].zone).toBe("sideboard");
    unmount();

    // The compact sideboard takes the same capability: its keyboard return to
    // the Deck is allowed for a Deck-only copy (only a Pool target is refused).
    const compactChanges = vi.fn();
    const { container } = render(
      <CompactSideboard
        deckOnlyIds={deckOnly}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={initialWorkspace}
        preferences={{ deck: preferences().deck, sideboard: preferences().sideboard }}
        collapsed={false}
        onToggle={vi.fn()}
        onWorkspaceChange={compactChanges}
      />,
    );
    const compactCopy = container.querySelector<HTMLElement>('[data-instance-id="island-pool"] button')!;
    fireEvent.keyDown(compactCopy, { key: "ArrowUp", ctrlKey: true, shiftKey: true });
    expect(lastWorkspaceChange(compactChanges).placements["island-pool"].zone).toBe("deck");
  });

  it("moves_sideboard_to_deck_with_destination_columns_rows_position_and_announcement", () => {
    const cards = [card("moving")];
    const workspaceChanges = vi.fn();
    const asymmetric = preferences({
      deck: { sort: "cmc", order: "none", columnCount: 2, rows: "two", showHeaders: true },
      sideboard: { sort: "color", order: "none", columnCount: 4, rows: "one", showHeaders: true },
    });
    render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({ moving: { zone: "sideboard", row: 0, column: 3, order: 0 } })}
        initialPreferences={asymmetric}
        workspaceChanges={workspaceChanges}
      />,
    );

    fireEvent.keyDown(screen.getByRole("button", { name: "Inspect moving" }), {
      key: "ArrowUp",
      ctrlKey: true,
      shiftKey: true,
    });
    expect(lastWorkspaceChange(workspaceChanges).placements.moving).toEqual({
      zone: "deck", row: 0, column: 1, order: 0,
    });
    expect(screen.getByText("Moved moving to Deck, column 2, position 1.")).toBeInTheDocument();
  });

  it("removes_actions_while_preserving_phone_text_movement_surfaces", () => {
    const cards = [card("moving")];
    const workspaceChanges = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({ moving: { zone: "deck", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ explicitView: "compact", sideboardCollapsed: false })}
        workspaceChanges={workspaceChanges}
        responsiveLayout="phone-landscape"
      />,
    );

    expect(screen.queryByRole("button", { name: /Actions/ })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Deck (1)" }));
    const initialPoolCard = container.querySelector<HTMLElement>('[aria-label="Card pool"] [data-instance-id="moving"]')!;
    fireEvent.click(within(initialPoolCard).getByRole("button", { name: "Move moving to Pool" }));
    expect(lastWorkspaceChange(workspaceChanges).placements.moving.zone).toBe("sideboard");

    fireEvent.click(screen.getByRole("button", { name: "Pool (1)" }));
    fireEvent.click(screen.getByRole("button", { name: "Move moving to Deck" }));
    expect(lastWorkspaceChange(workspaceChanges).placements.moving.zone).toBe("deck");

    fireEvent.click(screen.getByRole("button", { name: "Deck (1)" }));
    const poolCard = container.querySelector<HTMLElement>('[aria-label="Card pool"] [data-instance-id="moving"]')!;
    fireEvent.click(within(poolCard).getByRole("button", { name: "Move moving to Pool" }));
    expect(lastWorkspaceChange(workspaceChanges).placements.moving.zone).toBe("sideboard");
  });

  it("compact_sideboard_previews_exact_printing_on_hover_and_focus_and_clears_on_leave_and_blur", () => {
    const cards = [
      card("shared-a", "Shared Name", "AAA", "1"),
      card("shared-b", "Shared Name", "BBB", "2"),
    ];
    const onCardHover = vi.fn();
    const { container } = render(
      <CompactSideboard
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "shared-a": { zone: "sideboard", row: 0, column: 0, order: 0 },
          "shared-b": { zone: "sideboard", row: 0, column: 0, order: 1 },
        })}
        preferences={{ deck: preferences().deck, sideboard: preferences().sideboard }}
        onToggle={vi.fn()}
        onWorkspaceChange={vi.fn()}
        onCardHover={onCardHover}
      />,
    );
    const first = container.querySelector<HTMLElement>('[data-instance-id="shared-a"]')!;
    const second = container.querySelector<HTMLElement>('[data-instance-id="shared-b"]')!;

    fireEvent.mouseEnter(within(first).getByRole("button", { name: "Inspect Shared Name" }));
    expect(onCardHover).toHaveBeenLastCalledWith({
      name: "Shared Name",
      sourcePrinting: { setCode: "AAA", collectorNumber: "1" },
    });
    fireEvent.mouseLeave(within(first).getByRole("button", { name: "Inspect Shared Name" }));
    expect(onCardHover).toHaveBeenLastCalledWith(null);
    fireEvent.focus(within(second).getByRole("button", { name: "Inspect Shared Name" }));
    expect(onCardHover).toHaveBeenLastCalledWith({
      name: "Shared Name",
      sourcePrinting: { setCode: "BBB", collectorNumber: "2" },
    });
    fireEvent.blur(within(second).getByRole("button", { name: "Inspect Shared Name" }));
    expect(onCardHover).toHaveBeenLastCalledWith(null);
  });

  it("places_the_count_and_accessible_down_toggle_in_the_collapsed_slot_header", () => {
    const cards = [card("side", "Side Card")];
    const props = {
      pool: cards,
      poolGroups: groups(cards),
      workspace: state({ side: { zone: "sideboard", row: 0, column: 0, order: 0 } }),
      preferences: preferences({ sideboardCollapsed: true }),
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const { rerender } = render(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} />);
    const collapsed = screen.getByRole("region", { name: "Compact pool" });
    const count = within(collapsed).getByRole("heading", { name: "Pool (1 card)" });
    const toggle = within(collapsed).getByRole("button", { name: "Show pool (1 card)" });
    expect(count.closest("header")).toBe(toggle.closest("header"));
    expect(toggle).toHaveAttribute("title", "Show pool (1 card)");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle.querySelector("[aria-hidden='true']")).toBeInTheDocument();
    expect(toggle).toBeEnabled();
    expect(within(collapsed).queryByRole("button", { name: "Group by" })).not.toBeInTheDocument();
    expect(within(collapsed).queryByRole("group", { name: "Board rows" })).not.toBeInTheDocument();
    expect(within(collapsed).queryByRole("group", { name: "Board columns" })).not.toBeInTheDocument();
    expect(within(collapsed).queryByRole("checkbox", { name: "Show headers" })).not.toBeInTheDocument();
    expect(within(collapsed).queryByRole("toolbar", { name: "Board layout" })).not.toBeInTheDocument();
    expect(collapsed.querySelector("[data-row-headers], header[aria-label^='Column ']"))
      .not.toBeInTheDocument();

    rerender(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} interactionLocked />);
    expect(within(collapsed).getByRole("button", { name: "Show pool (1 card)" })).toBeDisabled();
    expect(within(collapsed).getByRole("button", { name: "Inspect Side Card" })).toBeDisabled();
    expect(within(collapsed).getByRole("button", { name: "Move Side Card to Deck" })).toBeDisabled();

    rerender(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ sideboardCollapsed: false })} />);
    expect(screen.queryByRole("region", { name: "Compact pool" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Show pool (1 card)" })).not.toBeInTheDocument();
  });

  it("preserves_collapsed_sideboard_registration_drop_attributes_and_active_styling", () => {
    const registerCollapsedSideboard = vi.fn();
    const registerSideboard = vi.fn();
    let activeTarget: DraftWorkspaceDragController["activeTarget"] = {
      zone: "sideboard",
      column: 0,
      row: null,
    };
    const controller: DraftWorkspaceDragController = {
      announcement: "", get activeTarget() { return activeTarget; },
      liftedDrag: null,
      geometryRevision: 0,
      registerLiftedElement: vi.fn(), registerDropPlaceholder: vi.fn(), landLiftedDrag: vi.fn(),
      handlePointerDown: vi.fn(), handleWorkspacePointerDown: vi.fn(),
      handlePointerMove: vi.fn(), handlePointerUp: vi.fn(),
      handlePointerCancel: vi.fn(), handleLostPointerCapture: vi.fn(),
      consumeCompatibilityActivation: vi.fn(() => false),
      registerBoard: vi.fn((zone: "deck" | "sideboard") => (
        zone === "sideboard" ? registerSideboard : vi.fn()
      )),
      registerColumn: vi.fn(() => vi.fn()), registerCollapsedSideboard,
      dropState: vi.fn(() => ({ zoneActive: false, column: null, row: null })),
      invalidateGeometry: vi.fn(), dispose: vi.fn(),
    };
    const props = {
      pool: [] as DraftCardInstance[], poolGroups: groups([]), workspace: state({}),
      preferences: preferences({ sideboardCollapsed: true }), dragController: controller,
      onWorkspaceChange: vi.fn(), onPreferencesChange: vi.fn(),
    };
    const { container, rerender } = render(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} />);
    const target = container.querySelector<HTMLElement>('[data-drop-target="collapsed-sideboard"]')!;
    expect(registerCollapsedSideboard).toHaveBeenCalledWith(target);
    expect(target).toHaveAttribute("data-drop-state", "active");
    expect(target).toHaveAttribute("data-sideboard-card-area");
    expect(target).toHaveClass("draft-card-area-drop-active");
    expect(target.closest('[aria-label="Compact pool"]')).toHaveClass("overflow-visible");
    expect(target.closest("header")).toBeNull();
    expect(target.closest('[aria-label="Compact pool"]')?.querySelector("header")).toHaveClass("z-10");
    expect(target.closest('[aria-label="Compact pool"]')?.querySelector("[data-sideboard-body]")).not.toBeInTheDocument();
    expect(target.querySelector("[data-card-stack], [data-instance-id]")).not.toBeInTheDocument();
    expect(target.querySelector('[data-drop-highlight="active"]')).not.toBeInTheDocument();

    activeTarget = null;
    rerender(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} />);
    expect(target).toHaveAttribute("data-drop-state", "idle");
    expect(target).not.toHaveClass("draft-card-area-drop-active");
    expect(target.closest('[aria-label="Compact pool"]')).toHaveClass("overflow-hidden");

    rerender(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} preferences={preferences({ sideboardCollapsed: false })} />);
    expect(container.querySelector('[data-drop-target="collapsed-sideboard"]')).not.toBeInTheDocument();
    expect(registerCollapsedSideboard.mock.calls.some(([element]) => element === null)).toBe(true);
    expect(registerSideboard).toHaveBeenCalledWith(expect.any(HTMLElement));
  });

  it.each([
    ["desktop", "deck"],
    ["desktop", "sideboard"],
    ["phone-portrait", "deck"],
    ["phone-portrait", "sideboard"],
    ["phone-landscape", "deck"],
    ["phone-landscape", "sideboard"],
    ["tablet-portrait", "deck"],
    ["tablet-portrait", "sideboard"],
    ["tablet-landscape", "deck"],
    ["tablet-landscape", "sideboard"],
  ] as const)("uses_card_area_only_drop_feedback_for_%s_%s_builder_layouts", (responsiveLayout, activeZone) => {
    const registerCollapsedSideboard = vi.fn();
    const registerColumn = vi.fn(() => vi.fn());
    const activeTarget: DraftWorkspaceDragController["activeTarget"] = {
      zone: activeZone,
      column: 0,
      row: null,
    };
    const controller = {
      announcement: "", activeTarget, liftedDrag: null, geometryRevision: 0,
      registerLiftedElement: vi.fn(), registerDropPlaceholder: vi.fn(), landLiftedDrag: vi.fn(),
      handlePointerDown: vi.fn(), handleWorkspacePointerDown: vi.fn(),
      handlePointerMove: vi.fn(), handlePointerUp: vi.fn(),
      handlePointerCancel: vi.fn(), handleLostPointerCapture: vi.fn(),
      consumeCompatibilityActivation: vi.fn(() => false),
      registerBoard: vi.fn(() => vi.fn()), registerColumn, registerCollapsedSideboard,
      dropState: vi.fn((zone: "deck" | "sideboard") => ({
        zoneActive: zone === activeZone,
        column: zone === activeZone ? 0 : null,
        row: null,
      })),
      invalidateGeometry: vi.fn(), dispose: vi.fn(),
    } satisfies DraftWorkspaceDragController;
    const cards = [card("deck"), card("side")];
    const { container } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          deck: { zone: "deck", row: 0, column: 0, order: 0 },
          side: { zone: "sideboard", row: 0, column: 0, order: 0 },
        })}
        preferences={preferences({ sideboardCollapsed: true, builderPhoneSideboardCollapsed: true })}
        responsiveLayout={responsiveLayout}
        responsiveContext="builder" fixedPool
        dragController={controller}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const sideboard = screen.getByRole("region", { name: "Compact pool" });
    const sideboardArea = sideboard.querySelector<HTMLElement>("[data-sideboard-card-area]")!;
    expect(sideboardArea).toHaveAttribute("data-drop-target", "collapsed-sideboard");
    expect(sideboardArea.classList.contains("draft-card-area-drop-active")).toBe(activeZone === "sideboard");
    expect(sideboard.querySelector("header")?.contains(sideboardArea)).toBe(false);
    expect(registerCollapsedSideboard).toHaveBeenCalledWith(sideboardArea);

    if (responsiveLayout !== "desktop") {
      expect(sideboard.querySelector("[data-sideboard-body], [data-card-stack], [data-instance-id]")).not.toBeInTheDocument();
    }

    const deckArea = container.querySelector<HTMLElement>('[data-zone="deck"] [data-card-area]')!;
  expect(deckArea.classList.contains("draft-card-area-drop-active")).toBe(activeZone === "deck");
    expect(deckArea.closest("section")?.querySelector("header")?.contains(deckArea)).toBe(false);
    expect(registerColumn).toHaveBeenCalledWith("deck", 0);
  });

  it("renders_one_collapsed_sideboard_slot_without_duplicate_identities", () => {
    const cards = [
      card("shared-a", "Shared Name", "AAA", "1"),
      card("shared-b", "Shared Name", "BBB", "2"),
    ];
    const { container } = render(
      <DraftWorkspace
        responsiveContext="builder" fixedPool
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({
          "shared-a": { zone: "sideboard", row: 0, column: 0, order: 0 },
          "shared-b": { zone: "sideboard", row: 0, column: 1, order: 0 },
          basic: { zone: "sideboard", row: 0, column: 1, order: 1 },
        }, [{ instanceId: "basic", name: "Island" }])}
        preferences={preferences({ sideboardCollapsed: true })}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );
    expect(container.querySelectorAll('[aria-label="Compact pool"]')).toHaveLength(1);
    for (const instanceId of ["shared-a", "shared-b", "basic"]) {
      expect(container.querySelectorAll(`[data-instance-id="${instanceId}"]`)).toHaveLength(1);
    }
  });

  it("preserves_collapsed_printing_preview_blur_and_truthful_drafted_and_virtual_actions", () => {
    const cards = [
      card("shared-a", "Shared Name", "AAA", "1"),
      card("shared-b", "Shared Name", "BBB", "2"),
    ];
    const onCardHover = vi.fn();
    render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({
          "shared-a": { zone: "sideboard", row: 0, column: 0, order: 0 },
          "shared-b": { zone: "sideboard", row: 0, column: 0, order: 1 },
          basic: { zone: "sideboard", row: 0, column: 0, order: 2 },
        }, [{ instanceId: "basic", name: "Island" }])}
        initialPreferences={preferences({ sideboardCollapsed: true })}
        onCardHover={onCardHover}
      />,
    );
    const collapsed = screen.getByRole("region", { name: "Compact pool" });
    const sharedCards = within(collapsed).getAllByRole("button", { name: "Inspect Shared Name" });
    fireEvent.mouseEnter(sharedCards[0]);
    expect(onCardHover).toHaveBeenLastCalledWith({
      name: "Shared Name", sourcePrinting: { setCode: "AAA", collectorNumber: "1" },
    });
    fireEvent.blur(sharedCards[1]);
    expect(onCardHover).toHaveBeenLastCalledWith(null);
    fireEvent.focus(sharedCards[1]);
    expect(onCardHover).toHaveBeenLastCalledWith({
      name: "Shared Name", sourcePrinting: { setCode: "BBB", collectorNumber: "2" },
    });
    fireEvent.mouseLeave(sharedCards[1]);
    expect(onCardHover).toHaveBeenLastCalledWith(null);
    expect(within(collapsed).getAllByRole("button", { name: "Move Shared Name to Deck" }))
      .toHaveLength(2);
    expect(within(collapsed).getByRole("button", { name: "Remove Island" })).toBeInTheDocument();
    expect(within(collapsed).queryByRole("button", { name: "Move Island to Deck" }))
      .not.toBeInTheDocument();
  });

  it("keeps_collapsed_cards_native_keyboard_only_while_supporting_drag", () => {
    const cards = [card("side")];
    const workspaceChanges = vi.fn();
    const controller = {
      announcement: "", activeTarget: null, liftedDrag: null, geometryRevision: 0,
      registerLiftedElement: vi.fn(), registerDropPlaceholder: vi.fn(), landLiftedDrag: vi.fn(),
      handlePointerDown: vi.fn(), handleWorkspacePointerDown: vi.fn(),
      handlePointerMove: vi.fn(), handlePointerUp: vi.fn(), handlePointerCancel: vi.fn(),
      handleLostPointerCapture: vi.fn(), consumeCompatibilityActivation: vi.fn(() => false),
      registerBoard: vi.fn(() => vi.fn()), registerColumn: vi.fn(() => vi.fn()),
      registerCollapsedSideboard: vi.fn(),
      dropState: vi.fn(() => ({ zoneActive: false, column: null, row: null })),
      invalidateGeometry: vi.fn(), dispose: vi.fn(),
    } satisfies DraftWorkspaceDragController;
    render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({ side: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ sideboardCollapsed: true })}
        workspaceChanges={workspaceChanges}
        dragController={controller}
      />,
    );
    const cardButton = screen.getByRole("button", { name: "Inspect side" });
    cardButton.getBoundingClientRect = () => ({
      left: 21,
      top: 34,
      right: 111,
      bottom: 160,
      width: 90,
      height: 126,
      x: 21,
      y: 34,
      toJSON: () => ({}),
    });
    for (const key of ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"]) {
      fireEvent.keyDown(cardButton, { key, ctrlKey: true, shiftKey: true });
    }
    fireEvent.pointerDown(cardButton, { pointerId: 1, pointerType: "mouse" });
    expect(workspaceChanges).not.toHaveBeenCalled();
    expect(controller.handleWorkspacePointerDown).toHaveBeenCalledWith(
      expect.anything(),
      expect.objectContaining({
        kind: "workspace",
        instanceIds: ["side"],
        previewWidth: 90,
        previewHeight: 126,
      }),
    );
    fireEvent.click(cardButton);
    expect(lastWorkspaceChange(workspaceChanges).placements.side.zone).toBe("deck");
    controller.consumeCompatibilityActivation.mockReturnValue(true);
    fireEvent.doubleClick(screen.getByRole("button", { name: "Inspect side" }), { detail: 2 });
    expect(controller.consumeCompatibilityActivation).toHaveBeenLastCalledWith(expect.objectContaining({
      kind: "double-click",
      detail: 2,
      pointerId: null,
      surface: "workspace",
      sourceInstanceId: "side",
    }));
  });

  it("returns_collapsed_sideboard_cards_to_the_sorted_deck_column", () => {
    const cards = [card("side", "side", "TST", "side", 3)];
    const workspaceChanges = vi.fn();
    render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({ side: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ sideboardCollapsed: true })}
        workspaceChanges={workspaceChanges}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Move side to Deck" }));

    expect(lastWorkspaceChange(workspaceChanges).placements.side)
      .toMatchObject({ zone: "deck", column: 3 });
  });

  it("moves_collapsed_sideboard_cards_into_the_dropped_deck_column", () => {
    const cards = [card("side")];
    const workspaceChanges = vi.fn();
    const controller = {
      announcement: "", activeTarget: null, liftedDrag: null, geometryRevision: 0,
      registerLiftedElement: vi.fn(), registerDropPlaceholder: vi.fn(), landLiftedDrag: vi.fn(),
      handlePointerDown: vi.fn(), handleWorkspacePointerDown: vi.fn(),
      handlePointerMove: vi.fn(), handlePointerUp: vi.fn(), handlePointerCancel: vi.fn(),
      handleLostPointerCapture: vi.fn(), consumeCompatibilityActivation: vi.fn(() => false),
      registerBoard: vi.fn(() => vi.fn()), registerColumn: vi.fn(() => vi.fn()),
      registerCollapsedSideboard: vi.fn(),
      dropState: vi.fn(() => ({ zoneActive: false, column: null, row: null })),
      invalidateGeometry: vi.fn(), dispose: vi.fn(),
    } satisfies DraftWorkspaceDragController;
    render(
      <StatefulWorkspace
        responsiveContext="builder"
        cards={cards}
        initialWorkspace={state({ side: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        initialPreferences={preferences({ sideboardCollapsed: true })}
        workspaceChanges={workspaceChanges}
        dragController={controller}
      />,
    );

    fireEvent.pointerDown(screen.getByRole("button", { name: "Inspect side" }), {
      pointerId: 1,
      pointerType: "mouse",
    });
    const source = controller.handleWorkspacePointerDown.mock.calls[0]?.[1] as WorkspaceDragSource;

    expect(source.onDrop({ zone: "deck", column: 1 })).toBe(true);
    expect(lastWorkspaceChange(workspaceChanges).placements.side)
      .toMatchObject({ zone: "deck", column: 1 });
  });

  it("keeps_the_complete_expanded_sideboard_toolbar_with_the_toggle_last", () => {
    const cards = [card("side")];
    const props = {
      pool: cards,
      poolGroups: groups(cards),
      workspace: state({ side: { zone: "sideboard", row: 0, column: 0, order: 0 } }),
      preferences: preferences({ sideboardCollapsed: false }),
      onWorkspaceChange: vi.fn(),
      onPreferencesChange: vi.fn(),
    };
    const { container, rerender } = render(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} />);
    const sideboard = container.querySelector<HTMLElement>('section[aria-label="Pool"]')!;
    const toolbar = within(sideboard).getByRole("toolbar", { name: "Board layout" });
    const toggle = within(toolbar).getByRole("button", { name: "Hide pool" });
    expect(toolbar.firstElementChild).toBe(
      within(toolbar).getByRole("heading", { name: "Pool (1 card)" }),
    );
    expect(toolbar.lastElementChild).toBe(toggle);
    expect(toggle).toHaveAttribute("title", "Hide pool");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle.querySelector("[aria-hidden='true']")).toBeInTheDocument();
    expect(within(toolbar).getByRole("button", { name: "Group by" })).toBeInTheDocument();
    expect(within(toolbar).getByRole("group", { name: "Board rows" })).toBeInTheDocument();
    expect(within(toolbar).getByRole("group", { name: "Board columns" })).toBeInTheDocument();
    expect(within(toolbar).getByRole("checkbox", { name: "Show headers" })).toBeInTheDocument();
    const deck = container.querySelector<HTMLElement>('section[aria-label="Deck"]')!;
    expect(within(deck).queryByRole("button", { name: "Hide pool" })).not.toBeInTheDocument();

    rerender(<DraftWorkspace responsiveContext="builder" fixedPool deckOnlyIds={NO_DECK_ONLY_IDS} {...props} interactionLocked />);
    expect(within(sideboard).getByRole("button", { name: "Hide pool" })).toBeDisabled();
    expect(within(sideboard).getByRole("button", { name: "Group by" })).toBeDisabled();
  });
});

describe("editable Pool-first board", () => {
  const cards = [card("first"), card("second")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "sideboard", row: 0, column: 0, order: 1 },
  });

  it.each(["desktop", "tablet-landscape"] as const)(
    "transfers keyboard focus with the exact copy in both horizontal directions on %s", (responsiveLayout) => {
      const workspaceChanges = vi.fn();
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        workspaceChanges={workspaceChanges} responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
      />);
      expect(screen.queryByRole("button", { name: "Text builder" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Visual builder" })).toBeNull();
      if (responsiveLayout === "tablet-landscape") {
        const composition = container.querySelector<HTMLElement>('[data-workspace-composition="pool-first"]')!;
        expect(composition).toHaveClass("grid", "grid-cols-[minmax(0,2fr)_minmax(0,1fr)]");
        const pool = within(composition).getByRole("region", { name: "Pool" });
        const deck = within(composition).getByRole("region", { name: "Deck" });
        expect(pool).toHaveClass("overflow-y-auto");
        expect(deck.parentElement).toHaveClass("overflow-y-auto");
        expect(pool.nextElementSibling).toBe(deck.parentElement);
        // No tablet portrait Deck bar ("Deck N"); the layout switch's "Deck rail" is not one.
        expect(screen.queryByRole("button", { name: /^Deck \d+$/ })).not.toBeInTheDocument();
      }
      const cardIn = (zone: string) => container.querySelector<HTMLButtonElement>(
        `[data-zone="${zone}"] [data-instance-id="second"] > button`,
      )!;
      const modifier = { ctrlKey: true, shiftKey: true };
      cardIn("sideboard").focus();
      fireEvent.keyDown(cardIn("sideboard"), { ...modifier, key: "ArrowLeft" });
      expect(workspaceChanges).not.toHaveBeenCalled();
      expect(cardIn("sideboard")).toHaveFocus();

      fireEvent.keyDown(cardIn("sideboard"), { ...modifier, key: "ArrowRight" });
      expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("deck");
      expect(cardIn("deck")).toHaveFocus();
      fireEvent.keyDown(cardIn("deck"), { ...modifier, key: "ArrowRight" });
      expect(workspaceChanges).toHaveBeenCalledOnce();
      expect(cardIn("deck")).toHaveFocus();

      fireEvent.keyDown(cardIn("deck"), { ...modifier, key: "ArrowLeft" });
      expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("sideboard");
      expect(cardIn("sideboard")).toHaveFocus();
    });

  it("drops into the empty Deck and back through registered pointer geometry", () => {
    const workspaceChanges = vi.fn();
    function DragHarness() {
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({
          interactionGeneration: 1, interactionGenerationCause: "lifecycle",
          pickInteractionLocked: false, pendingPickIntent: null,
        }),
        subscribePickInteraction: () => () => {},
        resolveCollapsedSideboardColumn: () => 0,
        onDrop: () => { throw new Error("Workspace drags do not submit picks"); },
      });
      return <StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        workspaceChanges={workspaceChanges} responsiveLayout="desktop"
        responsiveContext="builder" poolFirst dragController={dragController}
      />;
    }
    const { container } = render(<DragHarness />);
    const rect = (left: number, bottom = 400) => ({
      left, top: 100, right: left + 180, bottom,
      width: 180, height: bottom - 100, x: left, y: 100, toJSON: () => ({}),
    }) as DOMRect;
    const board = (zone: DraftZone) => container.querySelector<HTMLElement>(
      `[data-zone="${zone}"]`,
    )!;
    for (const [zone, left] of [["sideboard", 40], ["deck", 400]] as const) {
      const region = board(zone);
      region.getBoundingClientRect = () => rect(left);
      const column = region.querySelector<HTMLElement>('[data-board-column="0"]')!;
      column.getBoundingClientRect = () => rect(left, 460);
    }
    const drag = (from: DraftZone, start: number, end: number, pointerId: number, endY = 140) => {
      const button = board(from).querySelector<HTMLButtonElement>('[data-instance-id="second"] > button')!;
      button.getBoundingClientRect = () => rect(start);
      button.setPointerCapture = vi.fn();
      button.releasePointerCapture = vi.fn();
      const pointer = { pointerId, pointerType: "mouse", clientY: 140 };
      fireEvent.pointerDown(button, { ...pointer, button: 0, isPrimary: true, clientX: start });
      fireEvent.pointerMove(button, { ...pointer, clientX: end, clientY: endY });
      fireEvent.pointerUp(button, { ...pointer, clientX: end, clientY: endY });
    };
    expect(board("deck").querySelector("[data-instance-id]")).toBeNull();
    drag("sideboard", 70, 440, 70, 420);
    expect(workspaceChanges).not.toHaveBeenCalled();
    drag("sideboard", 70, 440, 71);
    expect(workspaceChanges).toHaveBeenCalledTimes(1);
    expect(lastWorkspaceChange(workspaceChanges).placements.second).toMatchObject({ zone: "deck", column: 0, row: 0 });
    expect(board("sideboard").querySelector('[data-instance-id="first"]')).toBeVisible();
    drag("deck", 440, 70, 72);
    expect(workspaceChanges).toHaveBeenCalledTimes(2);
    expect(lastWorkspaceChange(workspaceChanges).placements.second).toMatchObject({ zone: "sideboard", column: 0, row: 0 });
  });

  it("restores focus in a stacked compact Pool and Deck after vertical keyboard moves", () => {
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={preferences({ sideboardCollapsed: false, explicitView: "board" })}
      responsiveLayout="tablet-landscape" responsiveContext="draft"
    />);
    const focusedCopy = (zone: DraftZone) => container.querySelector<HTMLButtonElement>(
      `[data-zone="${zone}"] [data-instance-id="second"] > button`,
    )!;
    focusedCopy("sideboard").focus();
    fireEvent.keyDown(focusedCopy("sideboard"), { ctrlKey: true, shiftKey: true, key: "ArrowUp" });
    expect(focusedCopy("deck")).toHaveFocus();
    fireEvent.keyDown(focusedCopy("deck"), { ctrlKey: true, shiftKey: true, key: "ArrowDown" });
    expect(focusedCopy("sideboard")).toHaveFocus();
  });

  it("keeps the tablet portrait Deck bar available when collapsed or after moving a card", () => {
    const preferenceChanges = vi.fn();
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={preferences({ explicitView: "compact" })}
      preferenceChanges={preferenceChanges}
      responsiveLayout="tablet-portrait" responsiveContext="builder" poolFirst
    />);
    const toggle = screen.getByRole("button", { name: "Deck 0" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveClass("min-h-11");
    expect(toggle.parentElement).toHaveClass("shrink-0");
    expect(container.querySelector('[data-zone="sideboard"]')).toHaveClass("overflow-y-auto");
    expect(container.querySelector('[data-zone="deck"]')).toBeNull();
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const deck = screen.getByRole("region", { name: "Deck" });
    expect(deck).toBeVisible();
    expect(deck.parentElement).toHaveClass("max-h-[45dvh]", "overflow-y-auto");
    expect(screen.queryByRole("button", { name: "Text builder" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Visual builder" })).toBeNull();
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(preferenceChanges).not.toHaveBeenCalled();
    expect(container.querySelector('[data-zone="deck"]')).toBeNull();
    fireEvent.click(container.querySelector<HTMLButtonElement>('[data-instance-id="second"] > button')!);
    expect(toggle).toHaveAccessibleName("Deck 1");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("region", { name: "Deck" }).querySelector('[data-instance-id="second"]')).toBeVisible();
  });
});

describe("explicit workspace ordering and filters", () => {
  const pendingOrder = heldProjection;

  const cards = [card("a", "Alpha"), card("b", "Beta"), card("side", "Side")];
  const initial = state({
    a: { zone: "deck", column: 2, row: 0, order: 0 },
    b: { zone: "deck", column: 2, row: 0, order: 1 },
    side: { zone: "sideboard", column: 0, row: 0, order: 0 },
  });

  function setup(compact = false, columnCount = 4) {
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const rendered = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={initial}
        initialPreferences={preferences({
          explicitView: compact ? "compact" : "board",
          deck: { ...preferences().deck, sort: "color", order: "cmc", columnCount },
        })}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
        responsiveLayout={compact ? "phone-portrait" : "desktop"}
        responsiveContext="builder"
      />,
    );
    const deck = within(rendered.container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    const sideboard = within(rendered.container.querySelector<HTMLElement>('[data-zone="sideboard"]')!);
    return { ...rendered, deck, sideboard, workspaceChanges, preferenceChanges };
  }

  it("disables overlapping grouping, order and headers choices until each arrangement settles", async () => {
    const first = heldProjection();
    const second = heldProjection();
    const project = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(first.answer).mockImplementationOnce(second.answer);
    const { deck, sideboard, preferenceChanges } = setup();
    const group = deck.getByRole("button", { name: "Group by" });
    const order = deck.getByRole("button", { name: "Then order by" });
    const headers = deck.getByRole("checkbox", { name: "Show headers" });
    fireEvent.click(group);
    fireEvent.click(screen.getByRole("option", { name: "Type" }));
    for (const name of ["Group by", "Then order by", "Swap grouping and order", "One row", "Two rows",
      "Add column", "Remove final column", "Remove column 1"]) {
      expect(deck.getByRole("button", { name })).toBeDisabled();
    }
    expect(headers).toBeDisabled();
    expect(sideboard.getByRole("button", { name: "Group by" })).toBeEnabled();
    fireEvent.click(order);
    expect(screen.queryByRole("option")).not.toBeInTheDocument();
    expect(preferenceChanges).not.toHaveBeenCalled();
    await act(async () => first.resolve(["b", "a"]));
    expect(group).toHaveFocus();
    expect(headers).toBeEnabled();
    fireEvent.click(headers);
    expect(headers).not.toBeChecked();
    fireEvent.click(order);
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    expect(headers).toBeDisabled();
    expect(project).toHaveBeenLastCalledWith(cards.slice(0, 2), expect.objectContaining({ grouping: "type", order: "name" }));
    await act(async () => second.resolve(["a", "b"]));
    expect(preferenceChanges).toHaveBeenCalledTimes(3);
    expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ sort: "type", order: "name", showHeaders: false });
    expect(headers).toBeEnabled();
  });

  it.each(["Add column", "Remove final column"])("serializes consecutive %s clicks from six", async (name) => {
    const first = heldProjection();
    const second = heldProjection();
    const project = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(first.answer).mockImplementationOnce(second.answer);
    const { deck, preferenceChanges } = setup(false, 6);
    const button = deck.getByRole("button", { name });
    button.focus();
    fireEvent.click(button);
    expect(button).toBeDisabled();
    expect(deck.getByRole("toolbar")).toHaveAttribute("aria-busy", "true");
    expect(deck.getByRole("toolbar")).toHaveFocus();
    fireEvent.click(button);
    expect(project).toHaveBeenCalledOnce();
    await act(async () => first.resolve(["a", "b"]));
    expect(button).toBeEnabled();
    expect(button).toHaveFocus();
    expect(deck.getAllByRole("banner")).toHaveLength(name === "Add column" ? 7 : 5);
    fireEvent.click(button);
    await act(async () => second.resolve(["a", "b"]));
    expect(preferenceChanges).toHaveBeenCalledTimes(2);
    expect(deck.getAllByRole("banner")).toHaveLength(name === "Add column" ? 8 : 4);
  });

  it("announces repeated removals of the same column and stays silent on refusal", async () => {
    const project = vi.spyOn(DraftAdapter.prototype, "projectPoolListing");
    const { deck, workspaceChanges } = setup(false, 6);
    const status = deck.getAllByRole("status").find((node) => node.hasAttribute("aria-atomic"))!;
    const announcements: string[] = [];
    const observer = new MutationObserver(() => announcements.push(status.textContent ?? ""));
    observer.observe(status, { childList: true, subtree: true, characterData: true });

    async function changeColumns(name: string, count: number) {
      const projection = heldProjection();
      project.mockImplementationOnce(projection.answer);
      fireEvent.click(deck.getByRole("button", { name }));
      await act(async () => projection.resolve(["a", "b"]));
      expect(deck.getAllByRole("banner")).toHaveLength(count);
    }

    const message = "Removed column 6 and rebuilt the board.";
    try {
      await changeColumns("Remove column 6", 5);
      await changeColumns("Add column", 6);
      expect(announcements).toEqual([message]);
      await changeColumns("Remove column 6", 5);
      expect(announcements).toEqual([message, message]);
      workspaceChanges.mockReturnValueOnce(false);
      await changeColumns("Remove column 5", 5);
      expect(workspaceChanges).toHaveBeenCalledTimes(4);
      expect(announcements).toEqual([message, message]);
    } finally {
      observer.disconnect();
    }
  });

  it.each(["accepted", "refused"])("blocks grouping during removal (%s) and announces only acceptance", async (outcome) => {
    const removal = heldProjection();
    const grouping = heldProjection();
    const project = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(removal.answer).mockImplementationOnce(grouping.answer);
    const { deck, workspaceChanges, preferenceChanges } = setup(false, 6);
    if (outcome === "refused") workspaceChanges.mockReturnValueOnce(false);
    const remove = deck.getByRole("button", { name: "Remove column 6" });
    const group = deck.getByRole("button", { name: "Group by" });
    const status = deck.getAllByRole("status").find((node) => node.hasAttribute("aria-atomic"))!;
    const announcements: string[] = [];
    const observer = new MutationObserver(() => announcements.push(status.textContent ?? ""));
    observer.observe(status, { childList: true, subtree: true, characterData: true });
    remove.focus();
    fireEvent.click(remove);
    expect(group).toBeDisabled();
    expect(remove).toBeDisabled();
    fireEvent.click(group);
    expect(project).toHaveBeenCalledOnce();
    await act(async () => removal.resolve(["a", "b"]));
    expect(workspaceChanges).toHaveBeenCalledOnce();
    expect(group).toBeEnabled();
    expect(deck.getByRole("button", { name: "Remove final column" })).toBeEnabled();
    const expected = outcome === "accepted" ? ["Removed column 6 and rebuilt the board."] : [];
    expect(announcements).toEqual(expected);
    if (outcome === "refused") {
      expect(preferenceChanges).not.toHaveBeenCalled();
      expect(remove).toHaveFocus();
    } else {
      expect(deck.getAllByRole("banner")[4]).toHaveFocus();
    }
    fireEvent.click(group);
    fireEvent.click(screen.getByRole("option", { name: "Type" }));
    await act(async () => grouping.resolve(["a", "b"]));
    observer.disconnect();
    expect(announcements).toEqual(expected);
    expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({
      sort: "type", columnCount: outcome === "accepted" ? 5 : 6,
    });
  });

  it.each(["column", "grouping"])("keeps both Pool choices with %s first", async (firstChoice) => {
    const first = heldProjection();
    const second = heldProjection();
    const project = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(first.answer).mockImplementationOnce(second.answer);
    const { sideboard, preferenceChanges } = setup();
    const add = () => fireEvent.click(sideboard.getByRole("button", { name: "Add column" }));
    const group = () => {
      fireEvent.click(sideboard.getByRole("button", { name: "Group by" }));
      fireEvent.click(screen.getByRole("option", { name: "Type" }));
    };
    const [start, finish] = firstChoice === "column" ? [add, group] : [group, add];
    start();
    const next = sideboard.getByRole("button", { name: firstChoice === "column" ? "Group by" : "Add column" });
    expect(next).toBeDisabled();
    fireEvent.click(next);
    expect(project).toHaveBeenCalledOnce();
    expect(preferenceChanges).not.toHaveBeenCalled();
    await act(async () => first.resolve(["side"]));
    expect(next).toBeEnabled();
    finish();
    expect(project).toHaveBeenLastCalledWith([cards[2]], expect.objectContaining({ grouping: "type" }));
    await act(async () => second.resolve(["side"]));
    expect(preferenceChanges).toHaveBeenCalledTimes(2);
    expect(preferenceChanges.mock.lastCall?.[0].sideboard).toMatchObject({ sort: "type", columnCount: 3 });
  });

  it("waits for grouping before adding a Deck column", async () => {
    const grouping = heldProjection();
    const resize = heldProjection();
    const project = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(grouping.answer).mockImplementationOnce(resize.answer);
    const { deck, preferenceChanges } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Group by" }));
    fireEvent.click(screen.getByRole("option", { name: "Type" }));
    const add = deck.getByRole("button", { name: "Add column" });
    expect(add).toBeDisabled();
    fireEvent.click(add);
    expect(preferenceChanges).not.toHaveBeenCalled();
    await act(async () => grouping.resolve(["b", "a"]));
    expect(add).toBeEnabled();
    fireEvent.click(add);
    await act(async () => resize.resolve(["a", "b"]));
    expect(preferenceChanges).toHaveBeenCalledTimes(2);
    expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ sort: "type", order: "cmc", columnCount: 5 });
    expect(project).toHaveBeenLastCalledWith(cards.slice(0, 2), expect.objectContaining({ grouping: "type" }));
  });

  it("sizes filter controls for touch", () => {
    const { deck } = setup();
    const trigger = deck.getByRole("button", { name: "Filters" });
    fireEvent.click(trigger);
    const panel = screen.getByRole("group", { name: "Filters" });
    const controls = panel.querySelectorAll("input,select,button");
    expect(controls.length).toBeGreaterThan(3);
    for (const control of controls) expect(control).toHaveClass("max-[1200px]:min-h-11", "max-[1200px]:min-w-11");
    expect(trigger).toHaveClass("max-[1200px]:min-h-11");
  });

  it("commits a same-key re-sort and Reset from defaults", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ order: ["b", "a"] }));
    const { deck, preferenceChanges, workspaceChanges } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Mana value" }));
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(1));
    expect(order).toHaveBeenLastCalledWith(cards.slice(0, 2), ordered("mana_value"));
    expect(lastWorkspaceChange(workspaceChanges).placements.b.order).toBe(0);

    fireEvent.click(deck.getByRole("button", { name: "Filters" }));
    fireEvent.click(screen.getByRole("button", { name: "Reset" }));
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(2));
    // Two arrangements; the open panel's count request carries no order.
    expect(order.mock.calls.filter(([, request]) => request.order !== null)).toHaveLength(2);
    expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ sort: "color", order: "cmc" });
  });

  it("swaps the axes on collisions and lays out None through the engine's group order", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ order: ["b", "a"] }));
    const { deck, preferenceChanges, workspaceChanges } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Group by" }));
    fireEvent.click(screen.getByRole("option", { name: "Mana value" }));
    await waitFor(() => expect(preferenceChanges.mock.lastCall?.[0].deck)
      .toMatchObject({ sort: "cmc", order: "color" }));
    expect(order).toHaveBeenLastCalledWith(cards.slice(0, 2), ordered("color"));

    fireEvent.click(deck.getByRole("button", { name: "Swap grouping and order" }));
    await waitFor(() => expect(preferenceChanges.mock.lastCall?.[0].deck)
      .toMatchObject({ sort: "color", order: "cmc" }));
    expect(order).toHaveBeenCalledTimes(2);

    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "None" }));
    await waitFor(() => expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ sort: "color", order: "none" }));
    expect(order).toHaveBeenCalledTimes(3);
    expect(order).toHaveBeenLastCalledWith(cards.slice(0, 2), ordered(null));
    expect(lastWorkspaceChange(workspaceChanges).placements.a.order).toBe(0);
  });

  it("serializes repeated order choices and drops requests from an unmounted board", async () => {
    const old = pendingOrder();
    const current = pendingOrder();
    const last = pendingOrder();
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(old.answer).mockImplementationOnce(current.answer).mockImplementationOnce(last.answer);
    const { deck, preferenceChanges, workspaceChanges, unmount } = setup();
    const chooseOrder = (name: string) => {
      fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
      fireEvent.click(screen.getByRole("option", { name }));
    };
    chooseOrder("Name");
    const trigger = deck.getByRole("button", { name: "Then order by" });
    expect(trigger).toBeDisabled();
    fireEvent.click(trigger);
    expect(order).toHaveBeenCalledOnce();
    await act(async () => old.resolve(["a", "b"]));
    expect(preferenceChanges.mock.lastCall?.[0].deck.order).toBe("name");
    expect(trigger).toBeEnabled();
    chooseOrder("Type");
    await act(async () => current.resolve(["b", "a"]));
    expect(preferenceChanges.mock.lastCall?.[0].deck.order).toBe("type");
    expect(lastWorkspaceChange(workspaceChanges).placements.b.order).toBe(0);

    chooseOrder("Mana value");
    unmount();
    await act(async () => last.resolve(["a", "b"]));
    expect(order).toHaveBeenCalledTimes(3);
    expect(workspaceChanges).toHaveBeenCalledTimes(2);
    expect(preferenceChanges).toHaveBeenCalledTimes(2);
  });

  it.each(["card move", "column edit", "rejection"] as const)("protects the pending order across a %s", async (edit) => {
    const request = pendingOrder();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(request.answer);
    const { deck, preferenceChanges, workspaceChanges } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    if (edit === "card move") {
      fireEvent.keyDown(deck.getByRole("button", { name: "Inspect Beta" }), { key: "ArrowLeft", ctrlKey: true });
    } else if (edit === "column edit") {
      expect(deck.getByRole("button", { name: "Add column" })).toBeDisabled();
      fireEvent.click(deck.getByRole("button", { name: "Add column" }));
    }
    if (edit === "card move") expect(workspaceChanges).toHaveBeenCalled();
    const writes = workspaceChanges.mock.calls.length;
    const settings = preferenceChanges.mock.calls.length;
    await act(async () => {
      if (edit === "rejection") request.reject(new Error("ordering unavailable"));
      else request.resolve(["b", "a"]);
    });
    expect(deck.getByRole("button", { name: "Then order by" })).toBeEnabled();
    if (edit === "column edit") {
      expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ columnCount: 4, order: "name" });
      const add = deck.getByRole("button", { name: "Add column" });
      expect(add).toBeEnabled();
      await act(async () => { fireEvent.click(add); });
      expect(workspaceChanges).toHaveBeenCalledTimes(writes + 2);
      expect(preferenceChanges).toHaveBeenCalledTimes(settings + 2);
      expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ columnCount: 5, order: "name" });
      return;
    }
    expect(workspaceChanges).toHaveBeenCalledTimes(writes);
    expect(preferenceChanges).toHaveBeenCalledTimes(settings);
  });

  it("preserves an opposite-zone edit when a pending re-sort resolves", async () => {
    const request = pendingOrder();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(request.answer);
    const { deck, sideboard, workspaceChanges, preferenceChanges } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    fireEvent.keyDown(sideboard.getByRole("button", { name: "Inspect Side" }), { key: "ArrowRight", ctrlKey: true });
    const sidePlacement = lastWorkspaceChange(workspaceChanges).placements.side;
    expect(sidePlacement.column).toBe(1);
    await act(async () => request.resolve(["b", "a"]));
    const result = lastWorkspaceChange(workspaceChanges);
    expect(result.placements.side).toEqual(sidePlacement);
    expect(result.placements.b.order).toBe(0);
    expect(preferenceChanges.mock.lastCall?.[0].deck.order).toBe("name");
  });

  it.each(["deck", "sideboard"] as const)("checks an authoritative %s edit before React renders it", async (zone) => {
    const request = pendingOrder();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(request.answer);
    const poolGroups = groups(cards);
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    let latest = initial;
    const { container } = render(
      <DraftWorkspace
        responsiveContext="builder" fixedPool
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={poolGroups}
        workspace={initial}
        preferences={preferences()}
        readLatestWorkspace={() => ({ workspace: latest, pool: cards, groups: poolGroups, locked: false })}
        onWorkspaceChange={workspaceChanges}
        onPreferencesChange={preferenceChanges}
      />,
    );
    const deck = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    const id = zone === "deck" ? "b" : "side";
    latest = {
      ...initial,
      placements: { ...initial.placements, [id]: { ...initial.placements[id], column: 1, order: 0 } },
    };
    await act(async () => request.resolve(["b", "a"]));
    if (zone === "deck") {
      expect(workspaceChanges).not.toHaveBeenCalled();
      expect(preferenceChanges).not.toHaveBeenCalled();
    } else {
      expect(lastWorkspaceChange(workspaceChanges).placements.side).toEqual(latest.placements.side);
      expect(preferenceChanges).toHaveBeenCalledTimes(1);
    }
  });

  it("routes a compact popover choice through the engine and renders its permutation", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ order: ["b", "a", "side"] }));
    const { deck } = setup(true);
    fireEvent.click(deck.getByRole("button", { name: "Group by" }));
    const menu = screen.getByRole("dialog", { name: "Group by" });
    fireEvent.click(within(within(menu).getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Name" }));
    await waitFor(() => expect(deck.getAllByRole("button", { name: /^(Alpha|Beta)$/ })
      .map((button) => button.textContent)).toEqual(["Beta", "Alpha"]));
    expect(order).toHaveBeenLastCalledWith(cards, ordered("name"));
  });

  it("sends the selected filters and counts only physical cards in both zones", async () => {
    const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ kept: ["b", "side"] }));
    const workspaceChanges = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({
          ...initial.placements,
          basic: { zone: "deck", column: 3, row: 0, order: 0 },
        }, [{ instanceId: "basic", name: "Island" }])}
        initialPreferences={preferences()}
        workspaceChanges={workspaceChanges}
      />,
    );
    const deck = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    fireEvent.click(deck.getByRole("button", { name: "Filters" }));
    const filters = within(screen.getByRole("group", { name: "Filters" }));
    fireEvent.click(filters.getByRole("button", { name: "Blue" }));
    fireEvent.click(filters.getByRole("button", { name: "Common" }));
    fireEvent.click(filters.getByRole("button", { name: "Creature" }));
    fireEvent.change(filters.getByRole("combobox", { name: "Minimum mana value" }), { target: { value: "7" } });
    expect(filter).toHaveBeenLastCalledWith(cards, filtered({
      colors: ["blue"], rarities: ["common"], types: ["creature"], mana_value: { min: 7, max: null },
    }));
    expect(await screen.findByText("Showing 2 of 3")).toBeInTheDocument();
    expect(deck.getByRole("button", { name: "Inspect Island" })).toBeInTheDocument();
    expect(workspaceChanges).not.toHaveBeenCalled();
  });

  it("shows the unfiltered pool while a replacement filter is pending or rejected", async () => {
    const replacement = pendingOrder();
    const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation((listing, request) => (
      request.filter.query === "Beta"
        ? replacement.answer(listing, request)
        : projectPoolListingFake({ kept: ["a"] })(listing, request)
    ));
    const { deck } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Filters" }));
    const search = screen.getByRole("searchbox", { name: "Search names, types and rules text" });
    fireEvent.change(search, { target: { value: "Alpha" } });
    expect(await screen.findByText("Showing 1 of 3")).toBeInTheDocument();
    expect(deck.queryByRole("button", { name: "Inspect Beta" })).not.toBeInTheDocument();

    const expectUnfiltered = () => {
      // No engine count for the pending filter yet, and never the older one's.
      expect(screen.queryByText(/^Showing /)).not.toBeInTheDocument();
      expect(deck.getByRole("button", { name: "Inspect Alpha" })).toBeInTheDocument();
      expect(deck.getByRole("button", { name: "Inspect Beta" })).toBeInTheDocument();
    };
    fireEvent.change(search, { target: { value: "Beta" } });
    expect(filter).toHaveBeenLastCalledWith(cards, filtered({ query: "Beta" }));
    expectUnfiltered();
    await act(async () => { replacement.reject(new Error("filter unavailable")); });
    expectUnfiltered();
    expect(screen.getByRole("alert")).toHaveTextContent("Filters are unavailable right now");
    fireEvent.change(search, { target: { value: "Alpha" } });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("ignores stale filter projections and keeps an edited placement", async () => {
    const old = pendingOrder();
    const current = pendingOrder();
    const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation((listing, request) => (
      request.filter.query === "Alpha"
        ? old.answer(listing, request)
        : request.filter.query === "Beta"
          ? current.answer(listing, request)
          : projectPoolListingFake()(listing, request)
    ));
    const { deck, workspaceChanges } = setup();
    fireEvent.keyDown(deck.getByRole("button", { name: "Inspect Beta" }), { key: "ArrowLeft", ctrlKey: true });
    expect(lastWorkspaceChange(workspaceChanges).placements.b.column).toBe(1);
    const writes = workspaceChanges.mock.calls.length;
    fireEvent.click(deck.getByRole("button", { name: "Filters" }));
    const search = screen.getByRole("searchbox", { name: "Search names, types and rules text" });
    fireEvent.change(search, { target: { value: "Alpha" } });
    fireEvent.change(search, { target: { value: "Beta" } });
    await act(async () => current.resolve(["b"]));
    expect(filter).toHaveBeenLastCalledWith(cards, filtered({ query: "Beta" }));
    expect(screen.getByText("Showing 1 of 3")).toBeInTheDocument();
    expect(deck.queryByRole("button", { name: "Inspect Alpha" })).not.toBeInTheDocument();
    await act(async () => old.resolve(["a"]));
    expect(deck.getByRole("button", { name: "Inspect Beta" })).toBeInTheDocument();
    expect(deck.queryByRole("button", { name: "Inspect Alpha" })).not.toBeInTheDocument();
    expect(workspaceChanges).toHaveBeenCalledTimes(writes);
  });
});

describe("Pool-first builder ordering and filters", () => {
  const cards = [card("a", "Alpha"), card("b", "Beta"), card("d", "Delta")];
  const initial = state({
    a: { zone: "sideboard", column: 0, row: 0, order: 0 },
    b: { zone: "sideboard", column: 0, row: 0, order: 1 },
    d: { zone: "deck", column: 0, row: 0, order: 0 },
  });

  const pending = heldProjection;

  function setup(responsiveLayout: "desktop" | "phone-portrait" = "desktop", dragController?: DraftWorkspaceDragController) {
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const rendered = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={initial}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
        responsiveLayout={responsiveLayout}
        responsiveContext="builder"
        poolFirst
        dragController={dragController}
      />,
    );
    return { ...rendered, workspaceChanges, preferenceChanges };
  }

  it("re-sorts the Pool board by the Pool's own keys and copies", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ order: ["b", "a"] }));
    const { container, workspaceChanges, preferenceChanges } = setup();
    const pool = within(container.querySelector<HTMLElement>('section[data-zone="sideboard"]')!);
    expect(pool.getByRole("button", { name: "Group by" })).toHaveTextContent("Color");
    expect(pool.getByRole("button", { name: "Then order by" })).toHaveTextContent("Mana value");
    fireEvent.click(pool.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(1));
    expect(order).toHaveBeenLastCalledWith(cards.slice(0, 2), ordered("name"));
    const next = preferenceChanges.mock.lastCall?.[0] as DraftWorkspacePreferences;
    expect(next.sideboard).toMatchObject({ sort: "color", order: "name" });
    expect(next.deck).toEqual(createDefaultDraftWorkspacePreferences().deck);
    const placements = lastWorkspaceChange(workspaceChanges).placements;
    expect(placements.b.order).toBeLessThan(placements.a.order);
    expect(placements.d).toEqual(initial.placements.d);
  });

  it("gives the desktop Deck rail its own order in the Layout dialog, without filters", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ order: ["d"] }));
    const { container, preferenceChanges } = setup();
    const deck = within(container.querySelector<HTMLElement>('section[data-zone="deck"]')!);
    expect(deck.queryByRole("button", { name: "Filters" })).not.toBeInTheDocument();
    fireEvent.click(deck.getByRole("button", { name: "Layout" }));
    const dialog = within(screen.getByRole("dialog", { name: "Layout" }));
    fireEvent.click(within(dialog.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Name" }));
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(1));
    expect(order).toHaveBeenLastCalledWith([cards[2]], ordered("name"));
    expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ order: "name" });
    expect(preferenceChanges.mock.lastCall?.[0].sideboard).toEqual(createDefaultDraftWorkspacePreferences().sideboard);
  });

  it("filters only the Pool board and counts the Pool's copies", async () => {
    // Delta is in the Deck and outside the result: the Deck is not filtered.
    const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ kept: ["a"] }));
    const { container, workspaceChanges } = setup();
    const pool = within(container.querySelector<HTMLElement>('section[data-zone="sideboard"]')!);
    const deck = within(container.querySelector<HTMLElement>('section[data-zone="deck"]')!);
    fireEvent.click(pool.getByRole("button", { name: "Filters" }));
    const panel = within(pool.getByRole("group", { name: "Filters" }));
    fireEvent.change(panel.getByRole("combobox", { name: "Maximum mana value" }), { target: { value: "3" } });
    // What shows comes from the whole pool; the counts from the Pool's copies.
    expect(filter).toHaveBeenCalledWith(cards, filtered({ mana_value: { min: 0, max: 3 } }));
    expect(filter).toHaveBeenCalledWith(cards.slice(0, 2), filtered({ mana_value: { min: 0, max: 3 } }));
    expect(await panel.findByText("Showing 1 of 2")).toBeInTheDocument();
    expect(pool.getByRole("button", { name: "Inspect Alpha" })).toBeInTheDocument();
    expect(pool.queryByRole("button", { name: "Inspect Beta" })).not.toBeInTheDocument();
    expect(deck.getByRole("button", { name: "Inspect Delta" })).toBeInTheDocument();
    expect(pool.getByRole("button", { name: /^Filters/ })).toHaveTextContent("Filters1");
    expect(workspaceChanges).not.toHaveBeenCalled();
  });

  it("discards a pending Pool re-sort when a card is lifted from the Pool", async () => {
    const request = pending();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(request.answer);
    const idle = mockDragController();
    const { container, rerender, workspaceChanges, preferenceChanges } = setup("desktop", idle);
    const pool = within(container.querySelector<HTMLElement>('section[data-zone="sideboard"]')!);
    fireEvent.click(pool.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    const lifted = mockDragController({
      liftedDrag: liftedWorkspaceDrag(workspaceDragSource(cards[0], {
        canonicalTarget: { zone: "sideboard", column: 0, row: 0 },
      })),
    });
    rerender(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={initial}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
        responsiveLayout="desktop"
        responsiveContext="builder"
        poolFirst
        dragController={lifted}
      />,
    );
    await act(async () => request.resolve(["b", "a"]));
    expect(workspaceChanges).not.toHaveBeenCalled();
    expect(preferenceChanges).not.toHaveBeenCalled();
  });

  it("shows each phone tab's own grouping, with filters on the Pool tab", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ order: ["d", "b", "a"] }));
    const { container, preferenceChanges } = setup("phone-portrait");
    const names = () => [...container.querySelectorAll<HTMLElement>("[data-instance-id] > button:first-child")]
      .map((button) => button.textContent);
    expect(names()).toEqual(["Alpha", "Beta"]);
    expect(screen.getByRole("button", { name: "Filters" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const menu = within(screen.getByRole("dialog", { name: "Group by" }));
    expect(within(menu.getByRole("group", { name: "Group by" })).getByRole("button", { name: "Color" }))
      .toHaveAttribute("aria-pressed", "true");
    fireEvent.click(within(menu.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Name" }));
    await waitFor(() => expect(names()).toEqual(["Beta", "Alpha"]));
    expect(order).toHaveBeenLastCalledWith(cards, ordered("name"));
    expect(preferenceChanges.mock.lastCall?.[0].sideboard).toMatchObject({ order: "name" });

    fireEvent.click(container.querySelector<HTMLElement>('[data-pool-tab="deck"]')!);
    expect(names()).toEqual(["Delta"]);
    expect(screen.queryByRole("button", { name: "Filters" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const deckMenu = within(screen.getByRole("dialog", { name: "Group by" }));
    expect(within(deckMenu.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Mana value" }))
      .toHaveAttribute("aria-pressed", "true");
  });
});

describe("Pool-first compact order and phone tabs", () => {
  const cards = [card("a", "Alpha"), card("b", "Beta"), card("d", "Delta")];
  const initial = state({
    a: { zone: "sideboard", column: 0, row: 0, order: 0 },
    b: { zone: "sideboard", column: 0, row: 0, order: 1 },
    d: { zone: "deck", column: 0, row: 0, order: 0 },
  });
  // The engine stand-in orders copies by descending instance id, unlike the group order.
  const descending = (listing: readonly DraftCardInstance[], request: PoolListingRequest) => projectPoolListingFake({
    order: listing.map((entry) => entry.instance_id).sort().reverse(),
  })(listing, request);
  const listedNames = (container: HTMLElement) => [
    ...container.querySelectorAll<HTMLElement>("[data-instance-id] > button:first-child"),
  ].map((button) => button.textContent);

  const virtualWorkspace = state({ ...initial.placements, v: { zone: "deck", row: 0, column: 0, order: 1 } },
    [{ instanceId: "v", name: "Counterspell" }]);
  const virtualAnalysis = async () => ({
    ...await analyzeWorkspaceDeckFake({ physical_deck: [cards[2]], virtual_deck: [], authorized_addition_names: [] }),
    virtual_spells: [card("v", "Counterspell")],
  });

  it("blocks manual Deck sorts during analysis and rejects a replaced virtual snapshot", async () => {
    const held = heldProjection();
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(held.answer);
    const workspaceChanges = vi.fn();
    const show = (analysis: DraftWorkspaceDeckAnalysis, pending: boolean) => (
      <StatefulWorkspace cards={cards} initialWorkspace={virtualWorkspace} initialPreferences={preferences()}
        workspaceChanges={workspaceChanges} responsiveLayout="desktop" responsiveContext="builder"
        deckAnalysis={analysis} deckLandIdsPending={pending} />
    );
    const analysis = await virtualAnalysis();
    const { container, rerender } = render(show(analysis, true));
    const deck = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    expect(deck.getByRole("button", { name: "Group by" })).toBeDisabled();
    expect(within(container.querySelector<HTMLElement>('[data-zone="sideboard"]')!)
      .getByRole("button", { name: "Group by" })).toBeEnabled();
    rerender(show(analysis, false));
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    expect(order).toHaveBeenCalledWith([cards[2], ...analysis.virtual_spells], ordered("name"));
    rerender(show(await virtualAnalysis(), false));
    await act(async () => held.resolve(["v", "d"]));
    expect(workspaceChanges).not.toHaveBeenCalled();

    order.mockImplementation(projectPoolListingFake());
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    await waitFor(() => expect(workspaceChanges).toHaveBeenCalledOnce());
    expect(lastWorkspaceChange(workspaceChanges).placements.v.column).toBe(2);
  });

  it("arranges compact Deck virtual spells separately from the physical list", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(descending);
    const analysis = await virtualAnalysis();
    const changes = vi.fn();
    const { container } = render(<StatefulWorkspace cards={cards} initialWorkspace={virtualWorkspace}
      initialPreferences={preferences()} responsiveLayout="phone-portrait" poolFirst responsiveContext="builder"
      workspaceChanges={changes} deckAnalysis={analysis} />);
    fireEvent.click(container.querySelector<HTMLElement>('[data-pool-tab="deck"]')!);
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const menu = within(screen.getByRole("dialog", { name: "Group by" }));
    fireEvent.click(menu.getByRole("button", { name: "Name" }));
    await waitFor(() => expect(changes).toHaveBeenCalledOnce());
    expect(order).toHaveBeenCalledWith([cards[2], ...analysis.virtual_spells], ordered("name"));
    expect(order).toHaveBeenCalledWith(cards, ordered("name"));
  });

  it("renders a desktop re-sort's order after switching to the phone list, without a new layout", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(descending);
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const pool = groups(cards);
    function Harness({ layout }: { layout: "desktop" | "phone-portrait" }) {
      return (
        <StatefulWorkspace
          cards={cards} poolGroups={pool} initialWorkspace={initial}
          initialPreferences={createDefaultDraftWorkspacePreferences()}
          workspaceChanges={workspaceChanges} preferenceChanges={preferenceChanges}
          responsiveLayout={layout} responsiveContext="builder" poolFirst
        />
      );
    }
    const { container, rerender } = render(<Harness layout="desktop" />);
    const board = within(container.querySelector<HTMLElement>('section[data-zone="sideboard"]')!);
    fireEvent.click(board.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(1));
    const writes = workspaceChanges.mock.calls.length;

    rerender(<Harness layout="phone-portrait" />);
    await waitFor(() => expect(listedNames(container)).toEqual(["Beta", "Alpha"]));
    expect(order).toHaveBeenLastCalledWith(cards, ordered("name"));
    expect(workspaceChanges).toHaveBeenCalledTimes(writes);
    expect(preferenceChanges).toHaveBeenCalledTimes(1);
  });

  it("restores a saved order on a remounted phone list without a new layout", async () => {
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(descending);
    const defaults = createDefaultDraftWorkspacePreferences();
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        cards={cards} initialWorkspace={initial}
        initialPreferences={{ ...defaults, sideboard: { ...defaults.sideboard, order: "name" } }}
        workspaceChanges={workspaceChanges} preferenceChanges={preferenceChanges}
        responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
      />,
    );
    await waitFor(() => expect(listedNames(container)).toEqual(["Beta", "Alpha"]));
    expect(workspaceChanges).not.toHaveBeenCalled();
    expect(preferenceChanges).not.toHaveBeenCalled();
  });

  it("discards a held phone re-sort once its tab is left", async () => {
    const held = heldProjection();
    const finish = held.resolve;
    // The list's own projections answer at once; the Name re-sort is held.
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation((listing, request) => (
      request.order === "name" ? held.answer(listing, request) : descending(listing, request)
    ));
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const defaults = createDefaultDraftWorkspacePreferences();
    const { container } = render(
      <StatefulWorkspace
        cards={cards} initialWorkspace={initial}
        initialPreferences={{
          ...defaults,
          deck: { ...defaults.deck, order: "none" },
          sideboard: { ...defaults.sideboard, order: "none" },
        }}
        workspaceChanges={workspaceChanges} preferenceChanges={preferenceChanges}
        responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const menu = within(screen.getByRole("dialog", { name: "Group by" }));
    fireEvent.click(within(menu.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Name" }));
    expect(order.mock.calls.filter(([, request]) => request.order === "name")).toHaveLength(1);
    const trigger = screen.getByRole("button", { name: "Group by" });
    expect(trigger).toBeDisabled();
    expect(trigger.closest('[aria-busy="true"]')).toHaveFocus();
    fireEvent.click(container.querySelector<HTMLElement>('[data-pool-tab="deck"]')!);
    expect(screen.getByRole("button", { name: "Group by" })).toBeEnabled();
    await act(async () => finish(["b", "a", "d"]));
    expect(workspaceChanges).not.toHaveBeenCalled();
    expect(preferenceChanges).not.toHaveBeenCalled();
  });
});

describe("Pool-first compact order restore", () => {
  const listedNames = (container: HTMLElement) => [
    ...container.querySelectorAll<HTMLElement>("[data-instance-id] > button:first-child"),
  ].map((button) => button.textContent);

  it("orders a Cube list by the Mana value fallback its controls show, not a saved Rarity order", async () => {
    // The Color group lists High before Low; only the engine's mana-value
    // order puts Low first.
    const cards = [card("high", "High", "CUB", "2", 3), card("low", "Low", "CUB", "1", 1)];
    // Stand-in engine orders: Rarity and Mana value give different sequences.
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(
      (listing, request) => projectPoolListingFake({
        order: request.order === "rarity" ? ["high", "low"] : ["low", "high"],
      })(listing, request),
    );
    const defaults = createDefaultDraftWorkspacePreferences();
    const { container } = render(
      <StatefulWorkspace
        cards={cards} poolGroups={cubeGroups(cards)}
        initialWorkspace={state({
          high: { zone: "sideboard", column: 0, row: 0, order: 0 },
          low: { zone: "sideboard", column: 0, row: 0, order: 1 },
        })}
        initialPreferences={{
          ...defaults,
          deck: { ...defaults.deck, order: "none" },
          sideboard: { ...defaults.sideboard, sort: "color", order: "rarity" },
        }}
        responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
      />,
    );
    expect(listedNames(container)).toEqual(["High", "Low"]);
    await waitFor(() => expect(listedNames(container)).toEqual(["Low", "High"]));
    // The Pool asks for its fallback key; the Deck's list asks for its own grouping without an order.
    expect(order.mock.calls.map(([, request]) => request.order)).toEqual([null, "mana_value"]);
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const menu = within(screen.getByRole("dialog", { name: "Group by" }));
    expect(within(menu.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Mana value" }))
      .toHaveAttribute("aria-pressed", "true");
  });

  it.each(["rejected", "incomplete"] as const)(
    "retries a %s restore when the compact list shows again",
    async (failure) => {
      const cards = [card("a", "Alpha"), card("b", "Beta")];
      // The Pool's first Name projection fails; every other request answers.
      let failures = 1;
      const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation((listing, request) => {
        if (request.order === "name" && failures > 0) {
          failures -= 1;
          return failure === "rejected"
            ? Promise.reject(new Error("ordering unavailable"))
            : Promise.resolve({ groups: [{ kind: "blue", instance_ids: ["b"] }], matching: 1, total: 2 });
        }
        return projectPoolListingFake({ order: ["b", "a"] })(listing, request);
      });
      const defaults = createDefaultDraftWorkspacePreferences();
      const pool = groups(cards);
      function Harness({ layout }: { layout: "desktop" | "phone-portrait" }) {
        return (
          <StatefulWorkspace
            cards={cards} poolGroups={pool}
            initialWorkspace={state({
              a: { zone: "sideboard", column: 0, row: 0, order: 0 },
              b: { zone: "sideboard", column: 0, row: 0, order: 1 },
            })}
            initialPreferences={{
              ...defaults,
              deck: { ...defaults.deck, order: "none" },
              sideboard: { ...defaults.sideboard, order: "name" },
            }}
            responsiveLayout={layout} responsiveContext="builder" poolFirst
          />
        );
      }
      const { container, rerender } = render(<Harness layout="phone-portrait" />);
      await waitFor(() => expect(order.mock.calls.filter(([, request]) => request.order === "name")).toHaveLength(1));
      await act(async () => {});
      expect(listedNames(container)).toEqual(["Alpha", "Beta"]);

      rerender(<Harness layout="desktop" />);
      rerender(<Harness layout="phone-portrait" />);
      await waitFor(() => expect(listedNames(container)).toEqual(["Beta", "Alpha"]));
      expect(order.mock.calls.filter(([, request]) => request.order === "name")).toHaveLength(2);
    },
  );
});

describe("phone draft overlay ordering", () => {
  it("discards a held re-sort once the overlay is hidden", async () => {
    const cards = [card("a", "Alpha"), card("b", "Beta")];
    const held = heldProjection();
    const finish = held.resolve;
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation((listing, request) => (
      request.order === "name" ? held.answer(listing, request) : projectPoolListingFake()(listing, request)
    ));
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const pool = groups(cards);
    const workspace = state({
      a: { zone: "deck", column: 0, row: 0, order: 0 },
      b: { zone: "deck", column: 0, row: 0, order: 1 },
    });
    const props = {
      deckOnlyIds: NO_DECK_ONLY_IDS,
      pool: cards,
      poolGroups: pool,
      workspace,
      preferences: preferences({ explicitView: null }),
      responsiveLayout: "phone-portrait" as const,
      mobileOverlay: true,
      onMobileWorkspaceOpenChange: vi.fn(),
      onWorkspaceChange: workspaceChanges,
      onPreferencesChange: preferenceChanges,
    };
    const { rerender } = render(<DraftWorkspace {...props} mobileWorkspaceOpen />);
    // The list opens on the Pool; both cards are in the Deck.
    fireEvent.click(within(screen.getByRole("group", { name: "Pool zone filter" }))
      .getByRole("button", { name: "Deck (2)" }));
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const menu = within(screen.getByRole("dialog", { name: "Group by" }));
    fireEvent.click(within(menu.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Name" }));
    expect(order.mock.calls.filter(([, request]) => request.order === "name")).toHaveLength(1);

    rerender(<DraftWorkspace {...props} mobileWorkspaceOpen={false} />);
    await act(async () => finish(["b", "a"]));
    expect(workspaceChanges).not.toHaveBeenCalled();
    expect(preferenceChanges).not.toHaveBeenCalled();
  });
});

describe("compact list ordering follows the zone it shows", () => {
  const cards = [card("d1", "Deck One"), card("d2", "Deck Two"), card("s1", "Side One"), card("s2", "Side Two")];
  const initial = state({
    d1: { zone: "deck", column: 0, row: 0, order: 0 },
    d2: { zone: "deck", column: 0, row: 0, order: 1 },
    s1: { zone: "sideboard", column: 0, row: 0, order: 0 },
    s2: { zone: "sideboard", column: 0, row: 0, order: 1 },
  });

  function OverlayHarness({
    workspaceChanges,
    preferenceChanges,
  }: {
    workspaceChanges: (next: DraftWorkspaceState) => void;
    preferenceChanges: (next: DraftWorkspacePreferences) => void;
  }) {
    const [workspace, setWorkspace] = useState(initial);
    const [workspacePreferences, setPreferences] = useState(() => preferences({ explicitView: null }));
    const [poolGroups] = useState(() => groups(cards));
    return (
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={poolGroups}
        workspace={workspace}
        preferences={workspacePreferences}
        responsiveLayout="phone-portrait"
        mobileOverlay
        mobileWorkspaceOpen
        onMobileWorkspaceOpenChange={vi.fn()}
        onWorkspaceChange={(next) => { workspaceChanges(next); setWorkspace(next); }}
        onPreferencesChange={(next) => { preferenceChanges(next); setPreferences(next); }}
      />
    );
  }

  function chooseNameOrder() {
    fireEvent.click(screen.getByRole("button", { name: "Group by" }));
    const menu = within(screen.getByRole("dialog", { name: "Group by" }));
    fireEvent.click(within(menu.getByRole("group", { name: "Then order by" })).getByRole("button", { name: "Name" }));
  }

  it("re-sorts the Pool, not the Deck, from the phone draft list showing the Pool", async () => {
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation((listing, request) => projectPoolListingFake({
      order: listing.map((entry) => entry.instance_id).sort().reverse(),
    })(listing, request));
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    render(<OverlayHarness workspaceChanges={workspaceChanges} preferenceChanges={preferenceChanges} />);
    fireEvent.click(screen.getByRole("button", { name: "Pool (2)" }));
    chooseNameOrder();
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(1));

    const saved = preferenceChanges.mock.lastCall?.[0] as DraftWorkspacePreferences;
    expect(saved.sideboard.order).toBe("name");
    expect(saved.deck).toEqual(preferences().deck);
    const placements = lastWorkspaceChange(workspaceChanges).placements;
    expect(placements.s2.order).toBeLessThan(placements.s1.order);
    expect(placements.d1).toEqual(initial.placements.d1);
    expect(placements.d2).toEqual(initial.placements.d2);
  });
});

describe("ordering requests belong to the controls that launched them", () => {
  const cards = [card("d1", "Deck One"), card("s1", "Side One"), card("s2", "Side Two")];
  const initial = state({
    d1: { zone: "deck", column: 0, row: 0, order: 0 },
    s1: { zone: "sideboard", column: 0, row: 0, order: 0 },
    s2: { zone: "sideboard", column: 0, row: 0, order: 1 },
  });

  function OverlayHarness() {
    const [workspace, setWorkspace] = useState(initial);
    const [workspacePreferences, setPreferences] = useState(() => preferences({ explicitView: null }));
    const [poolGroups] = useState(() => groups(cards));
    return (
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={poolGroups}
        workspace={workspace}
        preferences={workspacePreferences}
        responsiveLayout="phone-portrait"
        mobileOverlay
        mobileWorkspaceOpen
        onMobileWorkspaceOpenChange={vi.fn()}
        onWorkspaceChange={setWorkspace}
        onPreferencesChange={setPreferences}
      />
    );
  }

  it("offers no grouping or order controls on the combined list", () => {
    render(<OverlayHarness />);
    expect(screen.getByRole("button", { name: "Group by" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "All (3)" }));
    expect(screen.queryByRole("button", { name: "Group by" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Filters" })).toBeInTheDocument();
  });

  it("resets a filter from the combined list without re-sorting either zone", async () => {
    const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ kept: ["d1"] }));
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    function TrackedHarness() {
      const [workspace, setWorkspace] = useState(initial);
      const [workspacePreferences, setPreferences] = useState(() => preferences({ explicitView: null }));
      const [poolGroups] = useState(() => groups(cards));
      return (
        <DraftWorkspace
          deckOnlyIds={NO_DECK_ONLY_IDS}
          pool={cards}
          poolGroups={poolGroups}
          workspace={workspace}
          preferences={workspacePreferences}
          responsiveLayout="phone-portrait"
          mobileOverlay
          mobileWorkspaceOpen
          onMobileWorkspaceOpenChange={vi.fn()}
          onWorkspaceChange={(next) => { workspaceChanges(next); setWorkspace(next); }}
          onPreferencesChange={(next) => { preferenceChanges(next); setPreferences(next); }}
        />
      );
    }
    const { container } = render(<TrackedHarness />);
    const listed = () => [...container.querySelectorAll<HTMLElement>("[data-instance-id] > button:first-child")]
      .map((button) => button.textContent);
    fireEvent.click(screen.getByRole("button", { name: "All (3)" }));
    expect(listed()).toHaveLength(3);
    const writes = workspaceChanges.mock.calls.length;

    fireEvent.click(screen.getByRole("button", { name: "Filters" }));
    const panel = within(screen.getByRole("group", { name: "Filters" }));
    fireEvent.change(panel.getByRole("searchbox", { name: "Search names, types and rules text" }), { target: { value: "Deck" } });
    expect(filter).toHaveBeenLastCalledWith(cards, filtered({ query: "Deck" }));
    await waitFor(() => expect(listed()).toEqual(["Deck One"]));

    fireEvent.click(panel.getByRole("button", { name: "Reset" }));
    await waitFor(() => expect(listed()).toHaveLength(3));
    expect(panel.getByRole("searchbox", { name: "Search names, types and rules text" })).toHaveValue("");
    await act(async () => {});
    // Only filter requests: Reset re-sorts neither zone.
    expect(filter.mock.calls.every(([, request]) => request.order === null)).toBe(true);
    expect(workspaceChanges).toHaveBeenCalledTimes(writes);
    expect(preferenceChanges).not.toHaveBeenCalled();
  });

  it("closes the list's Filters panel when the overlay switches to its board", () => {
    render(<OverlayHarness />);
    fireEvent.click(screen.getByRole("button", { name: "Filters" }));
    expect(screen.getByRole("group", { name: "Filters" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Visual builder" }));
    expect(screen.queryByRole("group", { name: "Filters" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Filters" })).toHaveAttribute("aria-expanded", "false");
  });

  // The draft workspace never shows the compact list beside a board of the same
  // zone, so the hook is driven directly: the list's Pool tab leaves while the
  // Pool board stays on screen.
  it.each([
    ["list:sideboard", false],
    ["board:sideboard", true],
  ] as const)("a pending %s request commits only while its control stays: %s", async (source, commits) => {
    const held = heldProjection();
    const finish = held.resolve;
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(held.answer);
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const poolGroups = groups(cards);
    const boardPreferences = preferences();
    const dragZones = new Set<DraftZone>();
    let resort!: ReturnType<typeof usePoolOrdering>["resortZone"];
    function HookHarness({ sources }: { sources: ReadonlySet<OrderingSource> }) {
      resort = usePoolOrdering({
        stacksLayout: false,
        waitingForSpells: false,
        pool: cards,
        groups: poolGroups,
        workspace: initial,
        locked: false,
        preferences: boardPreferences,
        view: "board",
        sources,
        dragZones,
        onWorkspaceChange: workspaceChanges,
        onPreferencesChange: preferenceChanges,
      }).resortZone;
      return null;
    }
    const { rerender } = render(<HookHarness sources={new Set(["board:sideboard", "list:sideboard"])} />);
    let pending!: Promise<boolean>;
    act(() => { pending = resort(source, { sort: "cmc", order: "name" }); });
    rerender(<HookHarness sources={new Set(["board:sideboard"])} />);
    await act(async () => { finish(["s2", "s1"]); await pending; });
    if (commits) {
      expect(lastWorkspaceChange(workspaceChanges).placements.s2.order).toBe(0);
      expect(preferenceChanges.mock.lastCall?.[0].sideboard.order).toBe("name");
    } else {
      expect(workspaceChanges).not.toHaveBeenCalled();
      expect(preferenceChanges).not.toHaveBeenCalled();
    }
  });
});

/** The builder's Layout choice: a menu whose trigger shows the current layout. */
const builderLayoutControl = () => document.querySelector<HTMLElement>("[data-builder-layout-switch]")!;
const shownBuilderLayout = () => within(builderLayoutControl()).getByRole("button", { name: "Layout" });
function chooseBuilderLayout(label: string) {
  fireEvent.click(shownBuilderLayout());
  fireEvent.click(screen.getByRole("option", { name: label }));
}

describe("builder Boards layout", () => {
  const cards = [card("first"), card("second")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "sideboard", row: 0, column: 0, order: 1 },
  });
  const boardsPreferences = () => ({ ...createDefaultDraftWorkspacePreferences(), builderLayout: "boards" as const });
  const composition = (container: HTMLElement) => container.querySelector<HTMLElement>(
    '[data-workspace-composition="pool-first"]',
  )!;
  const copyIn = (container: HTMLElement, zone: DraftZone, instanceId = "second") => container.querySelector<HTMLButtonElement>(
    `[data-zone="${zone}"] [data-instance-id="${instanceId}"] > button`,
  );

  it.each(["desktop", "tablet-landscape"] as const)(
    "switches the %s builder between the Deck rail and full-width Boards", (responsiveLayout) => {
      const preferenceChanges = vi.fn();
      const workspaceChanges = vi.fn();
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        preferenceChanges={preferenceChanges} workspaceChanges={workspaceChanges}
        responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
      />);
      // Today's layout stays the default, with the switch in the rail's header.
      expect(shownBuilderLayout()).toHaveTextContent("Deck rail");
      expect(composition(container)).toHaveAttribute("data-builder-layout", "rail");
      expect(container.querySelector("[data-builder-deck-rail]")).toContainElement(builderLayoutControl());
      const changesBefore = workspaceChanges.mock.calls.length;

      chooseBuilderLayout("Boards");
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ builderLayout: "boards" }));
      // A layout is only a presentation: no card moves.
      expect(workspaceChanges).toHaveBeenCalledTimes(changesBefore);
      const boards = composition(container);
      expect(boards).toHaveAttribute("data-builder-layout", "boards");
      expect(boards).toHaveClass("flex", "flex-col");
      expect(container.querySelector("[data-builder-deck-rail]")).toBeNull();
      const deck = within(boards).getByRole("region", { name: "Deck" });
      const pool = within(boards).getByRole("region", { name: "Pool" });
      // The Deck spans the full width above the Pool, which shares the height below it.
      expect([...boards.children]).toEqual([deck, pool]);
      expect(deck).toHaveClass("flex-[3]");
      expect(pool).toHaveClass("flex-[2]");
      const deckToolbar = within(deck).getByRole("toolbar", { name: "Board layout" });
      expect(within(deckToolbar).getByRole("heading", { name: "Deck (0 cards)" })).toBeInTheDocument();
      expect(deckToolbar.querySelector("[data-deck-type-counts]")).toBeInTheDocument();
      expect(deckToolbar).toContainElement(builderLayoutControl());
      expect(shownBuilderLayout()).toHaveTextContent("Boards");
      // Each board keeps its own grouping, and the Pool keeps its filters.
      expect(within(pool).getByRole("button", { name: "Filters" })).toBeInTheDocument();
      if (responsiveLayout === "desktop") {
        expect(within(deckToolbar).getByRole("button", { name: "Group by" })).toBeInTheDocument();
        expect(within(deckToolbar).getByRole("button", { name: "Then order by" })).toBeInTheDocument();
        expect(within(pool).getByRole("button", { name: "Group by" })).toBeInTheDocument();
        expect(deck.querySelector<HTMLElement>("[data-board-columns]")!.style.gridTemplateColumns)
          .toBe("repeat(7, minmax(0, 1fr))");
      }
      // Each board scrolls its own cards under its header, and no card list sizes the page.
      for (const board of [deck, pool]) {
        expect(board.querySelector(":scope > div > div[data-drop-state]"))
          .toHaveClass("flex-1", "overflow-y-auto", "[contain:size]");
      }
      // The Pool's columns stop growing, so its cards are smaller than the Deck's.
      expect(pool.querySelector<HTMLElement>("[data-board-columns]")!.style.gridTemplateColumns)
        .toBe(responsiveLayout === "desktop" ? "repeat(6, minmax(0, 132px))" : "repeat(6, minmax(96px, 132px))");

      chooseBuilderLayout("Deck rail");
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ builderLayout: "rail" }));
      expect(composition(container)).toHaveAttribute("data-builder-layout", "rail");
      expect(container.querySelector("[data-builder-deck-rail]")).toContainElement(builderLayoutControl());
    });

  it.each([
    ["Boards", "boards"], ["Columns", "columns"], ["Stacks", "stacks"], ["List", "list"], ["Inspector", "inspector"],
  ] as const)(
    "keeps the chosen %s layout through a save and a remount", (label, layout) => {
      localStorage.clear();
      const first = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={loadDraftWorkspacePreferences()}
        preferenceChanges={(next) => { saveDraftWorkspacePreferences(next); }}
        responsiveLayout="desktop" responsiveContext="builder" poolFirst
      />);
      chooseBuilderLayout(label);
      first.unmount();

      const restored = loadDraftWorkspacePreferences();
      expect(restored.builderLayout).toBe(layout);
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace} initialPreferences={restored}
        responsiveLayout="desktop" responsiveContext="builder" poolFirst
      />);
      expect(composition(container)).toHaveAttribute("data-builder-layout", layout);
      expect(shownBuilderLayout()).toHaveTextContent(label);
      localStorage.clear();
    });

  it("collapses and reopens the Pool from its header and closes its Filters with it", () => {
    const preferenceChanges = vi.fn();
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace} initialPreferences={boardsPreferences()}
      preferenceChanges={preferenceChanges}
      responsiveLayout="desktop" responsiveContext="builder" poolFirst
    />);
    const pool = screen.getByRole("region", { name: "Pool" });
    fireEvent.click(within(pool).getByRole("button", { name: "Filters" }));
    expect(within(pool).getByRole("button", { name: "Filters" })).toHaveAttribute("aria-expanded", "true");
    const hide = within(pool).getByRole("button", { name: "Hide pool" });
    expect(hide).toHaveAttribute("aria-expanded", "true");

    fireEvent.click(hide);
    expect(screen.queryByRole("region", { name: "Pool" })).toBeNull();
    const collapsed = container.querySelector<HTMLElement>("[data-pool-tray-collapsed]")!;
    expect(within(collapsed).getByRole("heading", { name: "Pool (2 cards)" })).toBeInTheDocument();
    const show = within(collapsed).getByRole("button", { name: "Show pool (2 cards)" });
    expect(show).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByRole("region", { name: "Deck" })).toBeInTheDocument();
    // Collapsing is a session view state, not a saved preference.
    expect(preferenceChanges).not.toHaveBeenCalled();

    fireEvent.click(show);
    const reopened = screen.getByRole("region", { name: "Pool" });
    expect(within(reopened).getByRole("button", { name: "Hide pool" })).toHaveAttribute("aria-expanded", "true");
    expect(within(reopened).getByRole("button", { name: "Filters" })).toHaveAttribute("aria-expanded", "false");
    expect(copyIn(container, "sideboard")).toBeInTheDocument();
  });

  it("moves copies between the stacked boards by click and vertical keyboard moves", () => {
    const workspaceChanges = vi.fn();
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace} initialPreferences={boardsPreferences()}
      workspaceChanges={workspaceChanges}
      responsiveLayout="desktop" responsiveContext="builder" poolFirst
    />);
    fireEvent.click(copyIn(container, "sideboard")!);
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("deck");
    expect(copyIn(container, "deck")).toBeInTheDocument();

    const modifier = { ctrlKey: true, shiftKey: true };
    copyIn(container, "deck")!.focus();
    fireEvent.keyDown(copyIn(container, "deck")!, { ...modifier, key: "ArrowDown" });
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("sideboard");
    expect(copyIn(container, "sideboard")).toHaveFocus();
    fireEvent.keyDown(copyIn(container, "sideboard")!, { ...modifier, key: "ArrowUp" });
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("deck");
    expect(copyIn(container, "deck")).toHaveFocus();

    // A keyboard move into the hidden Pool opens it and keeps focus on the copy.
    fireEvent.click(screen.getByRole("button", { name: "Hide pool" }));
    fireEvent.keyDown(copyIn(container, "deck")!, { ...modifier, key: "ArrowDown" });
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("sideboard");
    expect(screen.getByRole("region", { name: "Pool" })).toBeInTheDocument();
    expect(copyIn(container, "sideboard")).toHaveFocus();
  });

  it("drops into the Deck and back through each board's scrolling card area", () => {
    const workspaceChanges = vi.fn();
    function DragHarness() {
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({
          interactionGeneration: 1, interactionGenerationCause: "lifecycle",
          pickInteractionLocked: false, pendingPickIntent: null,
        }),
        subscribePickInteraction: () => () => {},
        resolveCollapsedSideboardColumn: () => 0,
        onDrop: () => { throw new Error("Workspace drags do not submit picks"); },
      });
      return <StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace} initialPreferences={boardsPreferences()}
        workspaceChanges={workspaceChanges} responsiveLayout="desktop"
        responsiveContext="builder" poolFirst dragController={dragController}
      />;
    }
    const { container } = render(<DragHarness />);
    const rect = (top: number, bottom: number, left = 40) => ({
      left, top, right: left + 600, bottom,
      width: 600, height: bottom - top, x: left, y: top, toJSON: () => ({}),
    }) as DOMRect;
    const region = (zone: DraftZone) => container.querySelector<HTMLElement>(`[data-zone="${zone}"]`)!;
    // Deck above, Pool below; the board each registers is its scrolling card area.
    for (const [zone, top, bottom] of [["deck", 40, 360], ["sideboard", 380, 700]] as const) {
      const cardArea = region(zone).querySelector<HTMLElement>(":scope > div > div[data-drop-state]")!;
      cardArea.getBoundingClientRect = () => rect(top, bottom);
      const column = cardArea.querySelector<HTMLElement>('[data-board-column="0"]')!;
      column.getBoundingClientRect = () => rect(top, bottom + 200, 40);
    }
    const drag = (from: DraftZone, startY: number, endY: number, pointerId: number) => {
      const button = region(from).querySelector<HTMLButtonElement>('[data-instance-id="second"] > button')!;
      button.getBoundingClientRect = () => rect(startY - 10, startY + 150);
      button.setPointerCapture = vi.fn();
      button.releasePointerCapture = vi.fn();
      const pointer = { pointerId, pointerType: "mouse", clientX: 80 };
      fireEvent.pointerDown(button, { ...pointer, button: 0, isPrimary: true, clientY: startY });
      fireEvent.pointerMove(button, { ...pointer, clientY: endY });
      fireEvent.pointerUp(button, { ...pointer, clientY: endY });
    };
    expect(region("deck").querySelector("[data-instance-id]")).toBeNull();
    drag("sideboard", 420, 120, 81);
    expect(workspaceChanges).toHaveBeenCalledTimes(1);
    expect(lastWorkspaceChange(workspaceChanges).placements.second).toMatchObject({ zone: "deck", column: 0 });
    // The Deck column's overflow past its scrolling card area does not catch a drop in the Pool.
    drag("deck", 60, 440, 82);
    expect(workspaceChanges).toHaveBeenCalledTimes(2);
    expect(lastWorkspaceChange(workspaceChanges).placements.second).toMatchObject({ zone: "sideboard", column: 0 });
  });

  it.each([
    ["phone-portrait", "builder"],
    ["phone-landscape", "builder"],
    ["tablet-portrait", "builder"],
    ["desktop", "draft"],
  ] as const)("offers no layout switch on the %s %s workspace, whatever was saved", (responsiveLayout, responsiveContext) => {
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace} initialPreferences={boardsPreferences()}
      responsiveLayout={responsiveLayout} responsiveContext={responsiveContext} poolFirst={responsiveContext === "builder"}
    />);
    expect(document.querySelector("[data-builder-layout-switch]")).toBeNull();
    expect(screen.queryByRole("button", { name: "Boards" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Columns" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stacks" })).toBeNull();
    expect(screen.queryByRole("option", { name: "List" })).toBeNull();
    expect(container.querySelector('[data-builder-layout="boards"]')).toBeNull();
    expect(container.querySelector("[data-pool-tray-toggle]")).toBeNull();
    if (responsiveLayout === "tablet-portrait") {
      // Tablet portrait keeps its Pool above the Deck bar.
      expect(screen.getByRole("button", { name: "Deck 0" })).toHaveAttribute("aria-expanded", "false");
    }
    if (responsiveLayout.startsWith("phone")) {
      // The phone builder keeps its Pool and Deck tabs instead of boards.
      expect(container.querySelector("[data-workspace-composition]")).toBeNull();
      expect(container.querySelector("[data-board-columns]")).toBeNull();
    }
  });
});

describe("builder Columns layout", () => {
  const cards = [card("first"), card("second"), card("third")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "sideboard", row: 0, column: 0, order: 1 },
    third: { zone: "sideboard", row: 0, column: 0, order: 2 },
  });
  const columnsPreferences = () => ({ ...createDefaultDraftWorkspacePreferences(), builderLayout: "columns" as const });
  const composition = (container: HTMLElement) => container.querySelector<HTMLElement>(
    '[data-workspace-composition="pool-first"]',
  )!;
  const copyIn = (container: HTMLElement, zone: DraftZone, instanceId = "second") => container.querySelector<HTMLButtonElement>(
    `[data-zone="${zone}"] [data-instance-id="${instanceId}"] > button`,
  );

  it.each(["desktop", "tablet-landscape"] as const)(
    "lays the %s Pool out as one row of cards above the full-width Deck", (responsiveLayout) => {
      const preferenceChanges = vi.fn();
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        preferenceChanges={preferenceChanges}
        responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
      />);
      chooseBuilderLayout("Columns");
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ builderLayout: "columns" }));
      expect(shownBuilderLayout()).toHaveTextContent("Columns");
      const columns = composition(container);
      expect(columns).toHaveAttribute("data-builder-layout", "columns");
      expect(container.querySelector("[data-builder-deck-rail]")).toBeNull();
      const pool = within(columns).getByRole("region", { name: "Pool" });
      const deck = within(columns).getByRole("region", { name: "Deck" });
      // The Pool row sits above the Deck, which takes the rest of the height.
      expect([...columns.children]).toEqual([pool, deck]);
      expect(pool).toHaveClass("shrink-0");
      expect(deck).toHaveClass("flex-1");
      // One horizontally scrolling row: each group's cards side by side at one width.
      const strip = pool.querySelector<HTMLElement>("[data-board-strip]")!;
      expect(strip.parentElement!.parentElement).toHaveClass("overflow-x-auto");
      const stripCards = [...strip.querySelectorAll<HTMLElement>("[data-instance-id]")];
      expect(stripCards.map((element) => element.dataset.instanceId)).toEqual(["first", "second", "third"]);
      for (const element of stripCards) expect(element.parentElement!.style.width).toBe("112px");
      expect(pool.querySelector("[data-card-stack]")).toBeNull();
      // The Pool keeps its filters; the Deck header holds the count, type counts and the switch.
      expect(within(pool).getByRole("button", { name: "Filters" })).toBeInTheDocument();
      const deckToolbar = within(deck).getByRole("toolbar", { name: "Board layout" });
      expect(within(deckToolbar).getByRole("heading", { name: "Deck (0 cards)" })).toBeInTheDocument();
      expect(deckToolbar.querySelector("[data-deck-type-counts]")).toBeInTheDocument();
      expect(deckToolbar).toContainElement(builderLayoutControl());
      expect(deck.querySelector(":scope > div > div[data-drop-state]")).toHaveClass("overflow-y-auto", "[contain:size]");
      if (responsiveLayout === "desktop") {
        expect(within(pool).getByRole("button", { name: "Group by" })).toBeInTheDocument();
        expect(within(pool).getByRole("button", { name: "Then order by" })).toBeInTheDocument();
        expect(within(deckToolbar).getByRole("button", { name: "Group by" })).toBeInTheDocument();
      }
    });

  it("locks the Columns strip headers together with the Pool toolbar", async () => {
    const request = heldProjection();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementationOnce(request.answer);
    render(<StatefulWorkspace cards={cards} initialWorkspace={initialWorkspace} initialPreferences={columnsPreferences()}
      responsiveLayout="desktop" responsiveContext="builder" poolFirst />);
    const pool = within(screen.getByRole("region", { name: "Pool" }));
    const remove = pool.getAllByRole("button", { name: /^Remove column / })[0];
    expect(remove).toBeEnabled();
    fireEvent.click(pool.getByRole("button", { name: "Add column" }));
    expect(remove).toBeDisabled();
    expect(pool.getByRole("button", { name: "Group by" })).toBeDisabled();
    await act(async () => request.resolve(["first", "second", "third"]));
    expect(pool.getAllByRole("button", { name: /^Remove column / })[0]).toBeEnabled();
  });

  it("moves copies between the row and the Deck by click and keyboard, and steps through the row", () => {
    const workspaceChanges = vi.fn();
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace} initialPreferences={columnsPreferences()}
      workspaceChanges={workspaceChanges}
      responsiveLayout="desktop" responsiveContext="builder" poolFirst
    />);
    copyIn(container, "sideboard", "first")!.focus();
    fireEvent.keyDown(copyIn(container, "sideboard", "first")!, { key: "ArrowRight" });
    expect(copyIn(container, "sideboard", "second")).toHaveFocus();
    fireEvent.keyDown(copyIn(container, "sideboard", "second")!, { key: "ArrowLeft" });
    expect(copyIn(container, "sideboard", "first")).toHaveFocus();

    fireEvent.click(copyIn(container, "sideboard")!);
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("deck");
    fireEvent.click(copyIn(container, "deck")!);
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("sideboard");

    // The Pool sits above the Deck: Ctrl+Shift+Down sends a copy down, Up brings it back.
    const modifier = { ctrlKey: true, shiftKey: true };
    copyIn(container, "sideboard")!.focus();
    fireEvent.keyDown(copyIn(container, "sideboard")!, { ...modifier, key: "ArrowUp" });
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("sideboard");
    fireEvent.keyDown(copyIn(container, "sideboard")!, { ...modifier, key: "ArrowDown" });
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("deck");
    expect(copyIn(container, "deck")).toHaveFocus();
    fireEvent.keyDown(copyIn(container, "deck")!, { ...modifier, key: "ArrowUp" });
    expect(lastWorkspaceChange(workspaceChanges).placements.second.zone).toBe("sideboard");
    expect(copyIn(container, "sideboard")).toHaveFocus();
  });

  it("drops from the row into the Deck and back through the row's registered groups", () => {
    const workspaceChanges = vi.fn();
    function DragHarness() {
      const dragController = useDraftWorkspaceDrag({
        enabled: true,
        readPickInteraction: () => ({
          interactionGeneration: 1, interactionGenerationCause: "lifecycle",
          pickInteractionLocked: false, pendingPickIntent: null,
        }),
        subscribePickInteraction: () => () => {},
        resolveCollapsedSideboardColumn: () => 0,
        onDrop: () => { throw new Error("Workspace drags do not submit picks"); },
      });
      return <StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace} initialPreferences={columnsPreferences()}
        workspaceChanges={workspaceChanges} responsiveLayout="desktop"
        responsiveContext="builder" poolFirst dragController={dragController}
      />;
    }
    const { container } = render(<DragHarness />);
    const rect = (top: number, bottom: number, left = 40, width = 600) => ({
      left, top, right: left + width, bottom,
      width, height: bottom - top, x: left, y: top, toJSON: () => ({}),
    }) as DOMRect;
    const region = (zone: DraftZone) => container.querySelector<HTMLElement>(`[data-zone="${zone}"]`)!;
    // The Pool row above, the Deck below; each registers its scrolling card area.
    for (const [zone, top, bottom] of [["sideboard", 40, 260], ["deck", 280, 700]] as const) {
      const cardArea = region(zone).querySelector<HTMLElement>(":scope > div > div[data-drop-state]")!;
      cardArea.getBoundingClientRect = () => rect(top, bottom);
      const column = cardArea.querySelector<HTMLElement>('[data-board-column="0"]')!;
      column.getBoundingClientRect = () => rect(top, bottom, 40, 400);
    }
    const drag = (from: DraftZone, startY: number, endY: number, pointerId: number) => {
      const button = region(from).querySelector<HTMLButtonElement>('[data-instance-id="second"] > button')!;
      button.getBoundingClientRect = () => rect(startY - 10, startY + 150, 40, 112);
      button.setPointerCapture = vi.fn();
      button.releasePointerCapture = vi.fn();
      const pointer = { pointerId, pointerType: "mouse", clientX: 80 };
      fireEvent.pointerDown(button, { ...pointer, button: 0, isPrimary: true, clientY: startY });
      fireEvent.pointerMove(button, { ...pointer, clientY: endY });
      fireEvent.pointerUp(button, { ...pointer, clientY: endY });
    };
    drag("sideboard", 80, 420, 91);
    expect(workspaceChanges).toHaveBeenCalledTimes(1);
    expect(lastWorkspaceChange(workspaceChanges).placements.second).toMatchObject({ zone: "deck", column: 0 });
    drag("deck", 320, 120, 92);
    expect(workspaceChanges).toHaveBeenCalledTimes(2);
    expect(lastWorkspaceChange(workspaceChanges).placements.second).toMatchObject({ zone: "sideboard", column: 0 });
    expect(region("sideboard").querySelector("[data-board-strip] [data-instance-id='second']")).toBeInTheDocument();
  });
});

describe("builder Stacks layout", () => {
  const creature = card("creature", "Grizzly Bears");
  const spell = { ...card("spell", "Shock"), type_line: "Instant" };
  const land = { ...card("land", "Evolving Wilds"), cmc: 0, type_line: "Land" };
  const pooled = { ...card("pooled", "Wind Drake"), cmc: 3 };
  const cards = [creature, spell, land, pooled];
  // The engine's classification: one creature, the rest noncreature.
  const stackGroups = (): DraftPoolGroups => ({
    ...groups(cards),
    workspace_row_classification: {
      creature_instance_ids: ["creature", "pooled"],
      noncreature_instance_ids: ["spell", "land"],
    },
  });
  const initialWorkspace = state({
    creature: { zone: "deck", row: 0, column: 0, order: 0 },
    spell: { zone: "deck", row: 0, column: 0, order: 1 },
    land: { zone: "deck", row: 0, column: 0, order: 2 },
    pooled: { zone: "sideboard", row: 0, column: 0, order: 0 },
  });
  const deckLandIds = new Set(["land"]);
  const composition = (container: HTMLElement) => container.querySelector<HTMLElement>(
    '[data-workspace-composition="pool-first"]',
  )!;
  const copyIn = (container: HTMLElement, zone: DraftZone, instanceId: string) => container.querySelector<HTMLButtonElement>(
    `[data-zone="${zone}"] [data-instance-id="${instanceId}"] > button`,
  );
  const renderStacks = (
    responsiveLayout: "desktop" | "tablet-landscape" = "desktop",
    initialPreferences = createDefaultDraftWorkspacePreferences(),
    deckAnalysis?: DraftWorkspaceDeckAnalysis,
  ) => {
    const preferenceChanges = vi.fn();
    const workspaceChanges = vi.fn();
    const rendered = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace} initialPreferences={initialPreferences}
      poolGroups={stackGroups()} preferenceChanges={preferenceChanges} workspaceChanges={workspaceChanges}
      responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
      deckLandIds={deckLandIds} deckAnalysis={deckAnalysis} stacksRail={<p data-testid="stacks-rail-content">Status, curve and lands</p>}
      stacksRailFooter={<button type="button">Submit Deck</button>}
    />);
    return { ...rendered, preferenceChanges, workspaceChanges };
  };

  it.each(["desktop", "tablet-landscape"] as const)(
    "arranges the %s Deck as two rows of mana-value stacks beside its rail, above the Pool tray", async (responsiveLayout) => {
      const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
        .mockImplementation(projectPoolListingFake());
      const analysis = await analyzeWorkspaceDeckFake({
        physical_deck: [creature, spell, land], virtual_deck: [], authorized_addition_names: [],
        deck_columns: { creature: 2, spell: 2, land: 0 },
      });
      const { container, preferenceChanges, workspaceChanges } = renderStacks(responsiveLayout, undefined, analysis);
      chooseBuilderLayout("Stacks");
      // Choosing Stacks groups the Deck by mana value in two rows, one stack per value.
      await waitFor(() => expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
        builderLayout: "stacks",
        deck: expect.objectContaining({ sort: "cmc", rows: "two", columnCount: 7 }),
      })));
      expect(order).toHaveBeenCalledWith([creature, spell, land], expect.objectContaining({ grouping: "mana_value" }));
      // It arranges the Deck's copies; none changes zone.
      for (const [workspace] of workspaceChanges.mock.calls) {
        expect(Object.fromEntries(Object.entries((workspace as DraftWorkspaceState).placements)
          .map(([id, placement]) => [id, placement.zone]))).toEqual({
          creature: "deck", spell: "deck", land: "deck", pooled: "sideboard",
        });
      }
      const stacks = composition(container);
      expect(stacks).toHaveAttribute("data-builder-layout", "stacks");
      const deck = within(stacks).getByRole("region", { name: "Deck" });
      const rail = within(stacks).getByRole("complementary", { name: "Deck summary" });
      const pool = within(stacks).getByRole("region", { name: "Pool" });
      // The Deck and its rail share the top; the Pool tray runs along the bottom.
      expect(deck.nextElementSibling).toBe(rail);
      expect([...stacks.children]).toEqual([deck.parentElement, pool]);
      expect(rail).toHaveClass("shrink-0", "[contain:size]");
      // Only the rail's middle scrolls: the Layout choice above and Submit below
      // keep their own space, so neither ever covers its content.
      const railScroll = rail.querySelector<HTMLElement>("[data-deck-side-rail-scroll]")!;
      expect(railScroll).toHaveClass("min-h-0", "flex-1", "overflow-y-auto");
      expect(within(railScroll).getByTestId("stacks-rail-content")).toBeInTheDocument();
      const railFooter = rail.querySelector<HTMLElement>("[data-deck-side-rail-footer]")!;
      expect(railFooter).toHaveClass("shrink-0");
      expect(railScroll.nextElementSibling).toBe(railFooter);
      expect(within(railFooter).getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
      expect(railScroll.previousElementSibling).toContainElement(builderLayoutControl());
      expect(railScroll).not.toContainElement(builderLayoutControl());
      // Creatures in the first row, other spells in the second; the land is left to the rail.
      expect(deck.querySelector("[data-row-headers]")).toBeInTheDocument();
      expect(deck.querySelector('[data-board-row="0"] [data-instance-id="creature"]')).toBeInTheDocument();
      expect(deck.querySelector('[data-board-row="1"] [data-instance-id="spell"]')).toBeInTheDocument();
      expect(deck.querySelector('[data-instance-id="land"]')).toBeNull();
      expect(within(deck).getByRole("heading", { name: "Deck (3 cards)" })).toBeInTheDocument();
      expect([...deck.querySelectorAll("[data-card-count]")].map((count) => count.textContent))
        .toEqual(["0", "0", "2", "0", "0", "0", "0"]);
      // Smaller Deck cards, so two rows of stacks fit above the tray.
      expect(deck.querySelector<HTMLElement>("[data-board-columns]")!.style.gridTemplateColumns)
        .toBe(responsiveLayout === "desktop" ? "repeat(7, minmax(0, 100px))" : "repeat(7, minmax(96px, 100px))");
      // The tray: one row of small Pool cards without group headers, its color toggles, and a fold.
      expect(pool.querySelector('[data-board-strip] [data-instance-id="pooled"]')!.parentElement!.style.width).toBe("80px");
      expect(pool.querySelector("[data-board-strip] [data-card-count]")).toBeNull();
      expect(within(pool).getByRole("group", { name: "Colors" })).toBeInTheDocument();
      expect(within(pool).getByRole("button", { name: "Hide pool" })).toHaveAttribute("aria-expanded", "true");
      // Each board's own grouping controls read "Sort", apart from the builder's Layout choice.
      for (const board of [deck, pool]) {
        const toolbar = within(board).getByRole("toolbar", { name: "Board layout" });
        expect(within(toolbar).getByRole("button", { name: "Sort" })).toHaveAttribute("aria-haspopup", "dialog");
        expect(within(toolbar).queryByRole("button", { name: "Layout" })).toBeNull();
        expect(toolbar).not.toContainElement(builderLayoutControl());
      }
    });

  it.each([false, true])("revokes an old Stacks activation with re-entry before completion %s", async (reenter) => {
    const first = heldProjection();
    const second = heldProjection();
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(first.answer).mockImplementationOnce(second.answer);
    const { container, workspaceChanges } = renderStacks();
    const deckToolbar = () => within(container.querySelector<HTMLElement>('[data-zone="deck"]')!).getByRole("toolbar");
    chooseBuilderLayout("Stacks");
    expect(deckToolbar()).toHaveAttribute("aria-busy", "true");
    chooseBuilderLayout("Deck rail");
    if (reenter) chooseBuilderLayout("Stacks");
    await act(async () => first.resolve(["creature", "spell", "land"]));
    expect(workspaceChanges).not.toHaveBeenCalled();
    if (!reenter) chooseBuilderLayout("Stacks");
    expect(deckToolbar()).toHaveAttribute("aria-busy", "true");
    await act(async () => second.resolve(["creature", "spell", "land"]));
    expect(deckToolbar()).toHaveAttribute("aria-busy", "false");
    expect(workspaceChanges).toHaveBeenCalledOnce();
  });

  it("omits the ignored tablet cap in Stacks", () => {
    const { container } = renderStacks("tablet-landscape", { ...preferences(), builderLayout: "stacks" });
    const deck = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    fireEvent.click(deck.getByRole("button", { name: "Sort" }));
    expect(screen.getByRole("dialog", { name: "Sort" })).toBeInTheDocument();
    expect(screen.queryByText("Max columns per row")).toBeNull();
    expect(screen.queryByRole("group", { name: "Max columns per row" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Increase max columns per row" })).toBeNull();
  });

  it("withholds Stacks counts while a previous analysis is displayed", async () => {
    const analysis = await analyzeWorkspaceDeckFake({
      physical_deck: [creature, spell, land], virtual_deck: [], authorized_addition_names: [],
      deck_columns: { creature: 2, spell: 2, land: 0 },
    });
    const { container } = render(<StatefulWorkspace cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={{ ...preferences(), builderLayout: "stacks" }} poolFirst responsiveContext="builder"
      responsiveLayout="desktop" deckLandIds={deckLandIds} deckAnalysis={analysis} deckLandIdsPending />);
    expect(container.querySelector('[data-zone="deck"] header')).toBeInTheDocument();
    expect(container.querySelector('[data-zone="deck"] [data-card-count]')).toBeNull();
  });

  it("sizes sort options and Swap for touch", () => {
    const { container } = renderStacks("tablet-landscape", { ...preferences(), builderLayout: "stacks" });
    const deck = within(container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    fireEvent.click(deck.getByRole("button", { name: "Sort" }));
    const dialog = within(screen.getByRole("dialog", { name: "Sort" }));
    for (const name of ["Name", "Swap grouping and order"]) {
      expect(dialog.getByRole("button", { name })).toHaveClass("max-[1200px]:min-h-11", "max-[1200px]:min-w-11");
    }
  });

  it("retries Stacks after a Deck edit invalidates its deferred projection", async () => {
    const held = heldProjection();
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementationOnce(held.answer).mockImplementation(projectPoolListingFake());
    const { container, workspaceChanges } = renderStacks();
    chooseBuilderLayout("Stacks");
    expect(order).toHaveBeenCalledWith([creature, spell, land], expect.objectContaining({ grouping: "mana_value" }));
    fireEvent.click(copyIn(container, "sideboard", "pooled")!);
    expect(lastWorkspaceChange(workspaceChanges).placements.pooled.zone).toBe("deck");
    await act(async () => { held.resolve(["creature", "spell", "land"]); });
    await waitFor(() => expect(order).toHaveBeenCalledWith([creature, spell, land, pooled],
      expect.objectContaining({ grouping: "mana_value" })));
    expect(lastWorkspaceChange(workspaceChanges).placements).toMatchObject({
      pooled: { zone: "deck", column: 3, row: 0 },
      spell: { zone: "deck", column: 2, row: 1 },
    });
  });

  it("moves copies between the stacks and the tray by click, and folds the tray away", () => {
    const { container, workspaceChanges } = renderStacks("desktop", {
      ...createDefaultDraftWorkspacePreferences(),
      builderLayout: "stacks",
      deck: { ...createDefaultDraftWorkspacePreferences().deck, sort: "cmc", order: "color", rows: "two", columnCount: 7 },
    });
    fireEvent.click(copyIn(container, "sideboard", "pooled")!);
    // A click sends the copy to the stack of its mana value, in the creature row.
    expect(lastWorkspaceChange(workspaceChanges).placements.pooled).toMatchObject({ zone: "deck", column: 3, row: 0 });
    expect(container.querySelector('[data-zone="deck"] [data-board-column="3"] [data-board-row="0"] [data-instance-id="pooled"]'))
      .toBeInTheDocument();
    fireEvent.click(copyIn(container, "deck", "spell")!);
    expect(lastWorkspaceChange(workspaceChanges).placements.spell.zone).toBe("sideboard");
    expect(container.querySelector('[data-board-strip] [data-instance-id="spell"]')).toBeInTheDocument();

    // The Pool sits below the Deck; a keyboard move into a folded tray opens it.
    fireEvent.click(screen.getByRole("button", { name: "Hide pool" }));
    expect(screen.queryByRole("region", { name: "Pool" })).toBeNull();
    expect(container.querySelector("[data-pool-tray-collapsed]")).toBeInTheDocument();
    copyIn(container, "deck", "creature")!.focus();
    fireEvent.keyDown(copyIn(container, "deck", "creature")!, { ctrlKey: true, shiftKey: true, key: "ArrowDown" });
    expect(lastWorkspaceChange(workspaceChanges).placements.creature.zone).toBe("sideboard");
    expect(copyIn(container, "sideboard", "creature")).toHaveFocus();
  });

  it("narrows the tray by color through the engine filter", async () => {
    const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ kept: [] }));
    const { container } = renderStacks("desktop", { ...createDefaultDraftWorkspacePreferences(), builderLayout: "stacks" });
    const colors = within(screen.getByRole("region", { name: "Pool" })).getByRole("group", { name: "Colors" });
    fireEvent.click(within(colors).getByRole("button", { name: "Blue" }));
    expect(within(colors).getByRole("button", { name: "Blue" })).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(filter).toHaveBeenCalledWith(expect.anything(), filtered({ colors: ["blue"] })));
    await waitFor(() => expect(container.querySelector('[data-board-strip] [data-instance-id="pooled"]')).toBeNull());
  });
});

describe("builder List layout", () => {
  const cards = [card("first"), card("second")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "deck", row: 0, column: 0, order: 0 },
  });

  it.each(["desktop", "tablet-landscape"] as const)(
    "shows the %s Pool board beside the Deck's text-list rail", (responsiveLayout) => {
      const preferenceChanges = vi.fn();
      const workspaceChanges = vi.fn();
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        preferenceChanges={preferenceChanges} workspaceChanges={workspaceChanges}
        responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
        listRail={<ul data-testid="deck-list"><li>second</li></ul>}
        listRailFooter={<button type="button">Submit Deck</button>}
      />);
      // The Layout choice is a compact menu of every layout.
      fireEvent.click(shownBuilderLayout());
      expect(screen.getAllByRole("option").map((option) => option.textContent))
        .toEqual(["Deck rail", "Boards", "Columns", "Stacks", "List", "Inspector"]);
      fireEvent.click(screen.getByRole("option", { name: "List" }));
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ builderLayout: "list" }));
      expect(shownBuilderLayout()).toHaveTextContent("List");

      const list = container.querySelector<HTMLElement>('[data-workspace-composition="pool-first"]')!;
      expect(list).toHaveAttribute("data-builder-layout", "list");
      const pool = within(list).getByRole("region", { name: "Pool" });
      const rail = within(list).getByRole("complementary", { name: "Deck" });
      // The Pool board fills the main area; the Deck is the rail's text list, not a board.
      expect([...list.children]).toEqual([pool, rail]);
      expect(pool).toHaveClass("flex-1");
      expect(list.querySelector('[data-zone="deck"]')).toBeNull();
      expect(within(pool).getByRole("button", { name: "Filters" })).toBeInTheDocument();
      expect(pool.querySelector("[data-card-stack]")).toBeInTheDocument();
      // The rail: Layout choice and Deck heading on top, the list scrolling, the footer pinned.
      const scroll = rail.querySelector<HTMLElement>("[data-deck-side-rail-scroll]")!;
      expect(scroll.previousElementSibling).toContainElement(builderLayoutControl());
      expect(within(scroll.previousElementSibling as HTMLElement).getByRole("heading", { name: "Deck (1 card)" })).toBeInTheDocument();
      expect(within(scroll).getByTestId("deck-list")).toBeInTheDocument();
      expect(scroll.nextElementSibling).toHaveAttribute("data-deck-side-rail-footer");
      expect(within(scroll.nextElementSibling as HTMLElement).getByRole("button", { name: "Submit Deck" })).toBeInTheDocument();

      // A Pool click sends a copy into the Deck.
      fireEvent.click(container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="first"] > button')!);
      expect(lastWorkspaceChange(workspaceChanges).placements.first.zone).toBe("deck");
    });
});

describe("builder Inspector layout", () => {
  const cards = [card("first", "Grizzly Bears"), card("second", "Wind Drake")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "deck", row: 0, column: 0, order: 0 },
  });

  it.each(["desktop", "tablet-landscape"] as const)(
    "lays the %s builder out as a filter rail, the Pool board and the inspector panel", async (responsiveLayout) => {
      const filter = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ kept: [] }));
      const onCardHover = vi.fn();
      const workspaceChanges = vi.fn();
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        workspaceChanges={workspaceChanges} onCardHover={onCardHover}
        responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
        inspectorRail={<div data-testid="inspector-content">Card and Deck</div>}
        inspectorRailFooter={<button type="button">Submit Deck</button>}
      />);
      chooseBuilderLayout("Inspector");
      expect(shownBuilderLayout()).toHaveTextContent("Inspector");

      const inspector = container.querySelector<HTMLElement>('[data-workspace-composition="pool-first"]')!;
      expect(inspector).toHaveAttribute("data-builder-layout", "inspector");
      const filters = within(inspector).getByRole("complementary", { name: "Filters" });
      const pool = within(inspector).getByRole("region", { name: "Pool" });
      const panel = within(inspector).getByRole("complementary", { name: "Card and Deck" });
      expect([...inspector.children]).toEqual([filters, pool, panel]);
      if (responsiveLayout === "tablet-landscape") {
        expect(pool.querySelector<HTMLElement>("[data-board-columns]")!.style.gridTemplateColumns)
          .toBe("repeat(6, minmax(96px, 1fr))");
        expect(pool.querySelector("[data-drop-state]")).toHaveClass("overflow-x-auto");
      }
      expect(inspector.querySelector('[data-zone="deck"]')).toBeNull();
      // The Pool's filters stand in their rail, stacked, instead of behind a button.
      expect(filters.querySelector('[data-pool-filters="column"]')).toBeInTheDocument();
      expect(within(filters).getByRole("searchbox", { name: "Search names, types and rules text" })).toBeInTheDocument();
      expect(within(filters).getByRole("group", { name: "Colors" })).toBeInTheDocument();
      expect(within(filters).getByRole("button", { name: "Reset" })).toBeInTheDocument();
      expect(within(pool).queryByRole("button", { name: "Filters" })).toBeNull();
      expect(within(panel).getByTestId("inspector-content")).toBeInTheDocument();
      expect(panel.querySelector("[data-deck-side-rail-footer]")).toContainElement(
        within(panel).getByRole("button", { name: "Submit Deck" }),
      );
      expect(panel).toHaveClass(responsiveLayout === "desktop" ? "w-[360px]" : "w-[260px]");

      // A Pool card hovered or focused goes to the panel, with no floating preview.
      const poolCard = container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="first"] > button')!;
      fireEvent.mouseEnter(poolCard);
      expect(onCardHover).toHaveBeenLastCalledWith(expect.objectContaining({ name: "Grizzly Bears" }));
      expect(previewProps.values.at(-1)).toMatchObject({ mode: "none" });
      fireEvent.focus(poolCard);
      expect(onCardHover).toHaveBeenLastCalledWith(expect.objectContaining({ name: "Grizzly Bears" }));

      // The filter rail narrows the Pool board through the engine.
      fireEvent.click(within(within(filters).getByRole("group", { name: "Colors" })).getByRole("button", { name: "Blue" }));
      await waitFor(() => expect(filter).toHaveBeenCalledWith(expect.anything(), filtered({ colors: ["blue"] })));
      await waitFor(() => expect(pool.querySelector('[data-instance-id="first"]')).toBeNull());

      // A click still sends a Pool copy to the Deck.
      fireEvent.click(within(filters).getByRole("button", { name: "Reset" }));
      await waitFor(() => expect(pool.querySelector('[data-instance-id="first"]')).toBeInTheDocument());
      fireEvent.click(container.querySelector<HTMLButtonElement>('[data-zone="sideboard"] [data-instance-id="first"] > button')!);
      expect(lastWorkspaceChange(workspaceChanges).placements.first.zone).toBe("deck");
    });
});

describe("phone builder Drawer layout", () => {
  const cards = [card("first", "Grizzly Bears"), card("second", "Wind Drake"), card("third", "Shock")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "sideboard", row: 0, column: 0, order: 1 },
    third: { zone: "deck", row: 0, column: 0, order: 0 },
  });
  const phoneSwitch = () => screen.getByRole("group", { name: "Layout" });

  it.each(["phone-portrait", "phone-landscape"] as const)(
    "switches the %s builder from its tabs to a Pool card grid and back", (responsiveLayout) => {
      const preferenceChanges = vi.fn();
      const workspaceChanges = vi.fn();
      const { container } = render(<StatefulWorkspace
        cards={cards} initialWorkspace={initialWorkspace}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        preferenceChanges={preferenceChanges} workspaceChanges={workspaceChanges}
        responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
      />);
      // Tabs stay the default; the phone has its own choice, not the wide Layout menu.
      expect(container.querySelector("[data-builder-layout-switch]")).toBeNull();
      expect(within(phoneSwitch()).getByRole("button", { name: "Tabs" })).toHaveAttribute("aria-pressed", "true");
      expect(screen.getByRole("tab", { name: /^Pool/ })).toHaveAttribute("aria-selected", "true");

      fireEvent.click(within(phoneSwitch()).getByRole("button", { name: "Drawer" }));
      expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ phoneBuilderLayout: "drawer", builderLayout: "rail" }));
      expect(within(phoneSwitch()).getByRole("button", { name: "Drawer" })).toHaveAttribute("aria-pressed", "true");
      expect(screen.queryByRole("tab")).toBeNull();
      const drawerLayout = container.querySelector<HTMLElement>('[data-phone-builder-layout="drawer"]')!;
      // Search and color chips above the Pool, which is a three-card grid of whole cards.
      expect(within(drawerLayout).getByRole("searchbox", { name: "Search names, types and rules text" })).toBeInTheDocument();
      expect(within(drawerLayout).getByRole("group", { name: "Colors" })).toBeInTheDocument();
      const pool = within(drawerLayout).getByRole("region", { name: "Pool" });
      const grid = pool.querySelector<HTMLElement>("[data-board-grid]")!;
      expect(grid.querySelector<HTMLElement>("[data-board-row]")!.style.gridTemplateColumns).toBe("repeat(3, minmax(0, 1fr))");
      expect([...grid.querySelectorAll("[data-instance-id]")].map((element) => element.getAttribute("data-instance-id")))
        .toEqual(["first", "second"]);
      expect(pool.querySelector("[data-card-stack]")).toBeNull();
      // No Deck board: the builder's drawer holds the Deck.
      expect(container.querySelector('[data-zone="deck"]')).toBeNull();

      // A tap moves the copy into the Deck.
      fireEvent.click(pool.querySelector<HTMLButtonElement>('[data-instance-id="first"] > button')!);
      expect(lastWorkspaceChange(workspaceChanges).placements.first.zone).toBe("deck");
      expect(pool.querySelector('[data-instance-id="first"]')).toBeNull();

      fireEvent.click(within(phoneSwitch()).getByRole("button", { name: "Tabs" }));
      expect(screen.getByRole("tab", { name: /^Pool/ })).toBeInTheDocument();
    });

  it("keeps the Drawer choice through a save and a remount", () => {
    localStorage.clear();
    const first = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={loadDraftWorkspacePreferences()}
      preferenceChanges={(next) => { saveDraftWorkspacePreferences(next); }}
      responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
    />);
    fireEvent.click(within(phoneSwitch()).getByRole("button", { name: "Drawer" }));
    first.unmount();
    const restored = loadDraftWorkspacePreferences();
    expect(restored.phoneBuilderLayout).toBe("drawer");
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace} initialPreferences={restored}
      responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
    />);
    expect(container.querySelector('[data-phone-builder-layout="drawer"]')).toBeInTheDocument();
    localStorage.clear();
  });

  it.each([
    ["tablet-portrait", "builder"],
    ["desktop", "builder"],
    ["phone-portrait", "draft"],
  ] as const)("offers no phone layout choice on the %s %s workspace", (responsiveLayout, responsiveContext) => {
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={{ ...createDefaultDraftWorkspacePreferences(), phoneBuilderLayout: "drawer" }}
      responsiveLayout={responsiveLayout} responsiveContext={responsiveContext} poolFirst={responsiveContext === "builder"}
    />);
    expect(container.querySelector("[data-phone-layout-switch]")).toBeNull();
    expect(container.querySelector('[data-phone-builder-layout="drawer"]')).toBeNull();
  });
});

describe("builder layouts chosen in Settings", () => {
  const cards = [card("first"), card("second")];
  const initialWorkspace = state({
    first: { zone: "sideboard", row: 0, column: 0, order: 0 },
    second: { zone: "deck", row: 0, column: 0, order: 0 },
  });
  afterEach(() => localStorage.clear());

  it("follows a wide layout saved in Settings while the builder is open, Stacks arranging the Deck", async () => {
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementation(projectPoolListingFake());
    const preferenceChanges = vi.fn();
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={createDefaultDraftWorkspacePreferences()}
      preferenceChanges={preferenceChanges}
      responsiveLayout="desktop" responsiveContext="builder" poolFirst
    />);
    const composition = () => container.querySelector('[data-workspace-composition="pool-first"]');
    act(() => { saveDraftBuilderLayoutChoices({ builderLayout: "boards" }); });
    expect(composition()).toHaveAttribute("data-builder-layout", "boards");
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({ builderLayout: "boards" }));
    // Stacks from Settings arranges the Deck exactly as its own Layout choice does.
    act(() => { saveDraftBuilderLayoutChoices({ builderLayout: "stacks" }); });
    expect(composition()).toHaveAttribute("data-builder-layout", "stacks");
    await waitFor(() => expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
      builderLayout: "stacks",
      deck: expect.objectContaining({ sort: "cmc", rows: "two", columnCount: 7 }),
    })));
    await waitFor(() => expect(DraftAdapter.prototype.projectPoolListing).toHaveBeenCalled());
  });

  it("follows a phone layout saved in Settings, and a draft workspace keeps both choices", () => {
    const preferenceChanges = vi.fn();
    const { container, unmount } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={createDefaultDraftWorkspacePreferences()}
      responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
    />);
    act(() => { saveDraftBuilderLayoutChoices({ phoneBuilderLayout: "drawer" }); });
    expect(container.querySelector('[data-phone-builder-layout="drawer"]')).toBeInTheDocument();
    unmount();

    // A draft page's workspace adopts them too, so its next save keeps them.
    render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={createDefaultDraftWorkspacePreferences()} preferenceChanges={preferenceChanges}
      responsiveLayout="desktop" responsiveContext="draft"
    />);
    act(() => { saveDraftBuilderLayoutChoices({ builderLayout: "list", phoneBuilderLayout: "tabs" }); });
    expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
      builderLayout: "list", phoneBuilderLayout: "tabs",
    }));
  });

  it.each([
    ["desktop", "[data-builder-layout-switch]"],
    ["tablet-landscape", "[data-builder-layout-switch]"],
    ["phone-portrait", "[data-phone-layout-switch]"],
  ] as const)("puts a Layout settings button beside the %s layout choice", (responsiveLayout, selector) => {
    const onOpenLayoutSettings = vi.fn();
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={createDefaultDraftWorkspacePreferences()}
      responsiveLayout={responsiveLayout} responsiveContext="builder" poolFirst
      onOpenLayoutSettings={onOpenLayoutSettings}
    />);
    const choice = container.querySelector<HTMLElement>(selector)!;
    const settings = within(choice).getByRole("button", { name: "Layout settings" });
    if (responsiveLayout !== "desktop") expect(settings).toHaveClass("h-11", "w-11");
    if (responsiveLayout === "phone-portrait") expect(within(choice).getByRole("button", { name: "Drawer" }))
      .toHaveClass("min-h-11", "min-w-11");
    fireEvent.click(settings);
    expect(onOpenLayoutSettings).toHaveBeenCalledOnce();
  });

  it("folds the Drawer Pool's column count into its Sort popover", () => {
    const { container } = render(<StatefulWorkspace
      cards={cards} initialWorkspace={initialWorkspace}
      initialPreferences={{ ...createDefaultDraftWorkspacePreferences(), phoneBuilderLayout: "drawer" }}
      responsiveLayout="phone-portrait" responsiveContext="builder" poolFirst
    />);
    const toolbar = within(container.querySelector<HTMLElement>('[data-phone-builder-layout="drawer"] [data-zone="sideboard"]')!)
      .getByRole("toolbar", { name: "Board layout" });
    expect(within(toolbar).queryByRole("group", { name: "Board columns" })).toBeNull();
    fireEvent.click(within(toolbar).getByRole("button", { name: "Sort" }));
    expect(within(screen.getByRole("dialog", { name: "Sort" })).getByRole("group", { name: "Board columns" })).toBeInTheDocument();
  });
});

describe("the engine arranges, orders and counts the workspace", () => {
  const cards = [card("a", "Alpha"), card("b", "Beta"), card("side", "Side")];
  const initial = state({
    a: { zone: "deck", column: 2, row: 0, order: 0 },
    b: { zone: "deck", column: 2, row: 0, order: 1 },
    side: { zone: "sideboard", column: 0, row: 0, order: 0 },
  });
  afterEach(() => localStorage.clear());

  function setup(
    poolGroups?: DraftPoolGroups,
    pool: readonly DraftCardInstance[] = cards,
    responsiveContext: "draft" | "builder" = "draft",
  ) {
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    const rendered = render(
      <StatefulWorkspace
        cards={pool}
        poolGroups={poolGroups}
        initialWorkspace={initial}
        initialPreferences={preferences({ deck: { ...preferences().deck, sort: "color", order: "cmc" } })}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
        responsiveLayout="desktop"
        responsiveContext={responsiveContext}
      />,
    );
    const deck = within(rendered.container.querySelector<HTMLElement>('[data-zone="deck"]')!);
    return { ...rendered, deck, workspaceChanges, preferenceChanges };
  }

  it("keeps the selected order when the column count changes", async () => {
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockImplementation(projectPoolListingFake({ order: ["b", "a"] }));
    // The fixed-pool editor keeps its ordering and column controls in the toolbar.
    const { deck, preferenceChanges } = setup(undefined, undefined, "builder");
    const shown = () => deck.getAllByRole("button", { name: /^Inspect (Alpha|Beta)$/ });
    fireEvent.click(deck.getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));
    await waitFor(() => expect(preferenceChanges).toHaveBeenCalledTimes(1));
    expect(shown()).toEqual([deck.getByRole("button", { name: "Inspect Beta" }), deck.getByRole("button", { name: "Inspect Alpha" })]);

    fireEvent.click(deck.getByRole("button", { name: "Add column" }));
    await waitFor(() => expect(preferenceChanges.mock.lastCall?.[0].deck).toMatchObject({ columnCount: 5, order: "name" }));
    // The new columns are laid out through the engine with the selected order.
    expect(order).toHaveBeenLastCalledWith(cards.slice(0, 2), expect.objectContaining({ grouping: "color", order: "name" }));
    expect(shown()).toEqual([deck.getByRole("button", { name: "Inspect Beta" }), deck.getByRole("button", { name: "Inspect Alpha" })]);
  });

  it("shows the engine's matching and total counts for the filtered listing", async () => {
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing")
      .mockResolvedValue({ groups: [{ kind: "blue", instance_ids: ["b"] }], matching: 7, total: 9 });
    const { deck } = setup();
    fireEvent.click(deck.getByRole("button", { name: "Filters" }));
    fireEvent.change(screen.getByRole("searchbox", { name: "Search names, types and rules text" }), { target: { value: "Beta" } });
    expect(await screen.findByText("Showing 7 of 9")).toBeInTheDocument();
  });

  it("offers a legacy view's color and type filters through the engine's stateless options", async () => {
    // A view normalized from a frame that predates the option lists: empty
    // lists, no rarity capability, physical cards in the pool.
    const legacy = (pool: readonly DraftCardInstance[]): DraftPoolGroups => ({
      ...groups(pool),
      rarity_groups: [],
      type_filter_options: [],
      color_filter_options: [],
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    });
    let finishStale!: (value: { types: never[]; colors: Array<"green">; rarities: never[] }) => void;
    const options = vi.spyOn(DraftAdapter.prototype, "poolFilterOptions")
      .mockImplementationOnce(() => new Promise((resolve) => { finishStale = resolve; }))
      .mockResolvedValueOnce({ types: ["creature", "artifact"], colors: ["white", "blue", "multicolor"], rarities: ["common"] });
    const { deck, rerender } = setup(legacy(cards));
    // The pool changes before the first answer arrives.
    const nextPool = [...cards];
    rerender(
      <StatefulWorkspace
        cards={nextPool}
        poolGroups={legacy(nextPool)}
        initialWorkspace={initial}
        initialPreferences={preferences({ deck: { ...preferences().deck, sort: "color", order: "cmc" } })}
        responsiveLayout="desktop"
      />,
    );
    fireEvent.click(deck.getByRole("button", { name: "Filters" }));
    const colors = await screen.findByRole("group", { name: "Colors" });
    expect(within(colors).getAllByRole("button").map((button) => button.textContent)).toEqual(["White", "Blue", "Multicolor"]);
    expect(within(screen.getByRole("group", { name: "Types" })).getAllByRole("button").map((button) => button.textContent))
      .toEqual(["Creature", "Artifact"]);
    expect(options).toHaveBeenLastCalledWith(nextPool);
    // The older pool's late answer never replaces the current one.
    await act(async () => finishStale({ types: [], colors: ["green"], rarities: [] }));
    expect(within(screen.getByRole("group", { name: "Colors" })).queryByRole("button", { name: "Green" })).toBeNull();
    // Rarity stays the engine's capability: a legacy view offers none.
    expect(screen.queryByRole("group", { name: "Rarities" })).toBeNull();
  });

  it("restores focus to a shown Pool card when a Deck card moves into a filtered Pool", async () => {
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake({ kept: ["a"] }));
    const poolCards = [card("a", "Alpha"), card("b", "Beta"), card("d", "Delta")];
    const workspaceChanges = vi.fn();
    const { container } = render(
      <StatefulWorkspace
        cards={poolCards}
        initialWorkspace={state({
          a: { zone: "sideboard", column: 0, row: 0, order: 0 },
          b: { zone: "sideboard", column: 0, row: 0, order: 1 },
          d: { zone: "deck", column: 0, row: 0, order: 0 },
        })}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        workspaceChanges={workspaceChanges}
        responsiveLayout="desktop" responsiveContext="builder" poolFirst
      />,
    );
    const pool = container.querySelector<HTMLElement>('section[data-zone="sideboard"]')!;
    const inPool = (id: string) => pool.querySelector<HTMLButtonElement>(`[data-instance-id="${id}"] > button`);
    fireEvent.click(within(pool).getByRole("button", { name: /^Filters/ }));
    fireEvent.change(within(pool).getByRole("searchbox", { name: "Search names, types and rules text" }), { target: { value: "Alpha" } });
    await waitFor(() => expect(inPool("b")).toBeNull());

    const delta = container.querySelector<HTMLButtonElement>('[data-zone="deck"] [data-instance-id="d"] > button')!;
    delta.focus();
    fireEvent.keyDown(delta, { key: "ArrowLeft", ctrlKey: true, shiftKey: true });
    expect(lastWorkspaceChange(workspaceChanges).placements.d.zone).toBe("sideboard");
    // The filter hides Delta in the Pool: focus goes to the card shown nearest it.
    expect(inPool("d")).toBeNull();
    expect(inPool("a")).toHaveFocus();

    // The request was spent: showing Delta later does not pull focus to it.
    fireEvent.click(within(pool).getByRole("button", { name: "Reset" }));
    await waitFor(() => expect(inPool("d")).toBeInTheDocument());
    expect(inPool("a")).toHaveFocus();
  });

  it("closes the inline Pool filters on entering the Inspector, leaving only its rail's", () => {
    const { container } = render(
      <StatefulWorkspace
        cards={cards}
        initialWorkspace={state({
          a: { zone: "sideboard", column: 0, row: 0, order: 0 },
          b: { zone: "sideboard", column: 0, row: 0, order: 1 },
          side: { zone: "deck", column: 0, row: 0, order: 0 },
        })}
        initialPreferences={createDefaultDraftWorkspacePreferences()}
        responsiveLayout="desktop" responsiveContext="builder" poolFirst
      />,
    );
    const pool = () => container.querySelector<HTMLElement>('section[data-zone="sideboard"]')!;
    fireEvent.click(within(pool()).getByRole("button", { name: /^Filters/ }));
    expect(container.querySelectorAll("[data-pool-filters]")).toHaveLength(1);
    chooseBuilderLayout("Inspector");
    const panels = container.querySelectorAll("[data-pool-filters]");
    expect(panels).toHaveLength(1);
    expect(panels[0]).toHaveAttribute("data-pool-filters", "column");
    // Back in a layout with the inline control, the panel stays closed until asked for.
    chooseBuilderLayout("Deck rail");
    expect(container.querySelectorAll("[data-pool-filters]")).toHaveLength(0);
  });

  it("arranges the Deck as stacks on a fresh mount from a layout saved in Settings", async () => {
    const creature = card("creature", "Grizzly Bears");
    const spell = { ...card("spell", "Shock"), type_line: "Instant", cmc: 1 };
    const stackCards = [creature, spell];
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(projectPoolListingFake());
    saveDraftBuilderLayoutChoices({ builderLayout: "stacks" });
    const saved = loadDraftWorkspacePreferences();
    expect(saved.builderLayout).toBe("stacks");
    expect(saved.deck).not.toMatchObject({ sort: "cmc", rows: "two" });
    const workspaceChanges = vi.fn();
    const preferenceChanges = vi.fn();
    render(
      <StatefulWorkspace
        cards={stackCards}
        poolGroups={{
          ...groups(stackCards),
          workspace_row_classification: { creature_instance_ids: ["creature"], noncreature_instance_ids: ["spell"] },
        }}
        initialWorkspace={state({
          creature: { zone: "deck", column: 0, row: 0, order: 0 },
          spell: { zone: "deck", column: 0, row: 0, order: 1 },
        })}
        initialPreferences={saved}
        workspaceChanges={workspaceChanges}
        preferenceChanges={preferenceChanges}
        responsiveLayout="desktop" responsiveContext="builder" poolFirst
      />,
    );
    await waitFor(() => expect(preferenceChanges).toHaveBeenLastCalledWith(expect.objectContaining({
      builderLayout: "stacks",
      deck: expect.objectContaining({ sort: "cmc", rows: "two", columnCount: 7 }),
    })));
    expect(order).toHaveBeenCalledWith(stackCards, expect.objectContaining({ grouping: "mana_value" }));
    // One stack per mana value, creatures above the other spells.
    const placements = lastWorkspaceChange(workspaceChanges).placements;
    expect(placements.creature).toMatchObject({ zone: "deck", column: 2, row: 0 });
    expect(placements.spell).toMatchObject({ zone: "deck", column: 1, row: 1 });
  });

  it.each(["tablet-portrait", "tablet-landscape"] as const)(
    "renders the compact picks summary while drafting on %s",
    (responsiveLayout) => {
      const cards = [card("picked", "Grizzly Bears")];
      render(
        <StatefulWorkspace
          cards={cards}
          initialWorkspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
          initialPreferences={preferences()}
          responsiveLayout={responsiveLayout}
          responsiveContext="draft"
        />,
      );

      const summary = screen.getByRole("region", { name: "Your picks" });
      expect(summary).toHaveAttribute("data-draft-picks-presentation", "compact");
    },
  );

  it("renders the compact picks summary when the phone draft workspace overlay is open", () => {
    const cards = [card("picked", "Grizzly Bears")];
    const { rerender } = render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        preferences={preferences()}
        responsiveLayout="phone-portrait"
        responsiveContext="draft"
        mobileOverlay
        mobileWorkspaceOpen={false}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    expect(screen.queryByRole("region", { name: "Your picks" })).not.toBeInTheDocument();

    rerender(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={cards}
        poolGroups={groups(cards)}
        workspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
        preferences={preferences()}
        responsiveLayout="phone-portrait"
        responsiveContext="draft"
        mobileOverlay
        mobileWorkspaceOpen={true}
        onWorkspaceChange={vi.fn()}
        onPreferencesChange={vi.fn()}
      />,
    );

    const summary = screen.getByRole("region", { name: "Your picks" });
    expect(summary).toHaveAttribute("data-draft-picks-presentation", "compact");
  });

  it("shows the live inline curve in the closed phone summary bar when pool analysis resolves", async () => {
    const picked = card("picked", "Grizzly Bears");
    const candidate = { ...card("cand", "Shock"), colors: ["R"], cmc: 1, type_line: "Instant" };
    const analyzeSpy = vi.spyOn(draftAdapter, "analyzeWorkspaceDeck").mockImplementation(analyzeWorkspaceDeckFake);
    const previewSpy = vi.spyOn(draftAdapter, "analyzePickPreview").mockImplementation(analyzePickPreviewFake);
    try {
      const { container } = render(
        <DraftWorkspace
          deckOnlyIds={NO_DECK_ONLY_IDS}
          pool={[picked]}
          poolGroups={groups([picked])}
          workspace={state({ picked: { zone: "sideboard", row: 0, column: 0, order: 0 } })}
          preferences={preferences()}
          responsiveLayout="phone-portrait"
          responsiveContext="draft"
          mobileOverlay
          mobileWorkspaceOpen={false}
          candidateCards={[candidate]}
          onWorkspaceChange={vi.fn()}
          onPreferencesChange={vi.fn()}
        />,
      );

      const bar = container.querySelector<HTMLElement>("[data-mobile-workspace-summary]")!;
      await waitFor(() => {
        expect(bar.querySelector("[data-mobile-picks-curve]")).not.toBeNull();
        expect(bar.querySelector('[data-mana-curve-meter="1"] [data-mana-curve-preview-bar]')).not.toBeNull();
      });
      expect(bar.querySelectorAll('[data-mobile-picks-curve] [role="meter"]')).toHaveLength(7);
    } finally {
      analyzeSpy.mockRestore();
      previewSpy.mockRestore();
    }
  });
});
