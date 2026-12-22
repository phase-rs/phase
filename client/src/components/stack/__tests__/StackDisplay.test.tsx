import type { ReactNode } from "react";
import type * as Motion from "framer-motion";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";

import type { CardPrinting, GameEvent, GameState, StackEntryDisplay } from "../../../adapter/types.ts";
import { StackDisplay } from "../StackDisplay.tsx";
import { stackSlideWaitMs } from "../../../animation/boardMotion.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildStackEntry,
  targetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { loadScryfallData, type PrintingEntry } from "../../../services/scryfall.ts";
import { printingsFixtureResponse } from "../../../services/__tests__/printingsFixture.ts";
import type * as Platform from "../../../services/platform.ts";
import type { ResolvedAsset } from "../../../services/visualPacks/types.ts";
import { assetKey, catalogRoot, installedRevision, packId } from "../../../services/visualPacks/types.ts";
import { encodeCandidateKey } from "../../../services/visualPacks/candidateKeys.ts";

vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));
vi.mock("../../../hooks/useLocalizedCardContent.ts", () => ({ useLocalizedCardContent: () => null }));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({ useEngineCardData: () => null }));
// Only exit-animation retention is removed: StackEntry, its image facade and
// StackTargetArcs remain real. Regrouping assertions observe the current surface.
vi.mock("framer-motion", async (original) => ({
  ...await original<typeof Motion>(),
  AnimatePresence: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

const installed = vi.hoisted(() => new Map<string, ResolvedAsset[]>());
vi.mock("../../../services/platform.ts", async (original) => ({
  ...await original<typeof Platform>(),
  loadVisualPackBackend: async () => ({
    resolve: async (keys: { key: string }[]) => ({
      revision: installedRevision("0"),
      entries: keys.map((key, ordinal) => ({ key, ordinal, matches: installed.get(key.key) ?? [] })),
    }),
    subscribeRevision: async () => () => {},
  }),
}));
const ORACLE = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER_ORACLE = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";
const V = "33333333-3333-4333-8333-333333333333";
const printingA: CardPrinting = { set_code: "own", collector_number: "1" };
const printingB: CardPrinting = { set_code: "own", collector_number: "2" };
let admitCatalog: () => void;

beforeAll(async () => {
  const entry = { oracle_id: ORACLE, name: "Alpha", face_names: ["alpha"], layout: "normal",
    mana_cost: "{1}", cmc: 1, type_line: "Creature", colors: [], color_identity: [], keywords: [],
    faces: [{ normal: "/canonical.jpg" }] };
  const catalog: Record<string, PrintingEntry[]> = { [ORACLE]: [
    [A, "own", "1"], [B, "own", "2"], [V, "pin", "3"],
  ].map(([id, set, collector_number]) => ({
    id, set, collector_number, set_name: set, released_at: "2026-01-01", border_color: "black",
    frame_effects: [], full_art: false, faces: [{ normal: `/${id}.jpg` }],
  })) };
  catalog[OTHER_ORACLE] = [{ ...catalog[ORACLE][0], id: B, faces: [{ normal: `/${B}.jpg` }] }];
  const gate = new Promise<void>((resolve) => {
    admitCatalog = () => resolve();
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
    const printings = printingsFixtureResponse(catalog, String(input));
    if (printings) {
      await gate;
      return printings;
    }
    return new Response(JSON.stringify({ [ORACLE]: entry, alpha: entry,
      [OTHER_ORACLE]: { ...entry, oracle_id: OTHER_ORACLE } }));
  }));
  for (const id of [A, B, V]) {
    for (const rung of ["small", "normal"] as const) {
      installed.set(encodeCandidateKey("english_printing", [id, 0, "full_card", rung]), [{
        packId: packId("complete"), assetKey: assetKey("asset:v1:exact_printing:QQ"),
        catalogRoot: catalogRoot("a".repeat(64)), url: `/${id}.jpg`, media: "image/jpeg",
      }]);
    }
  }
  await loadScryfallData();
});

interface StackFixture {
  printings?: Array<CardPrinting | null | undefined>;
  livePrintings?: Array<CardPrinting | null | undefined>;
  missingRows?: number[];
  legalIds?: number[];
  grouped?: boolean;
  departed?: boolean;
  holdCatalog?: boolean;
  sourceKind?: "spell" | "emblem";
}

function seed({
  printings = [printingA, { ...printingA }, printingB],
  livePrintings = [printingB, printingA, printingA],
  missingRows = [], legalIds = [], grouped = true, departed = false, holdCatalog = false,
  sourceKind = "spell",
}: StackFixture = {}): GameState {
  if (!holdCatalog) admitCatalog();
  const ids = printings.map((_, index) => 10 + index);
  const details: Record<string, StackEntryDisplay> = {};
  for (const [index, id] of ids.entries()) {
    if (!missingRows.includes(id)) {
      details[String(id)] = { source_name: sourceKind === "emblem" ? "Emblem" : "Alpha",
        kind_label: sourceKind === "emblem" ? "Triggered Ability" : "Spell", printing: printings[index],
        printed_ref: { oracle_id: ORACLE, face_name: "Alpha" } };
    }
  }
  const waitingFor = legalIds.length > 0
    ? targetSelectionWaitingForFactory.withData({
      selection: { current_slot: 0, current_legal_targets: legalIds.map((id) => ({ Object: id })) },
    }).build()
    : undefined;
  const state = buildGameState({
    stack: ids.map((id) => buildStackEntry({ id, source_id: id + 1000, controller: 0,
      ...(sourceKind === "emblem" ? { kind: { type: "TriggeredAbility" as const,
        data: { source_id: id + 1000, source_name: "Emblem", ability: { targets: [] } } } } : {}),
    })),
    objects: departed ? {} : buildObjectMap(...ids.map((id, index) => buildGameObject({
      id: id + 1000, owner: 1, controller: 0, name: "Alpha", zone: "Stack",
      printed_ref: { oracle_id: ORACLE, face_name: "Alpha" }, printing: livePrintings[index],
      display_visible_to_viewer: true,
      ...(sourceKind === "emblem" ? { name: "Emblem", zone: "Command" as const, is_emblem: true,
        printed_ref: null, emblem_source: { name: "Alpha",
          printed_ref: { oracle_id: ORACLE, face_name: "Alpha" }, printing: printings[index] } } : {}),
    }))),
    derived: {
      stack_display_groups: grouped ? [{ representative: 10, count: ids.length, member_ids: ids }] : undefined,
      stack_entry_details: details,
    },
    ...(waitingFor ? { waiting_for: waitingFor } : {}),
  });
  useGameStore.setState({ gameMode: "local", gameState: state, waitingFor: state.waiting_for });
  return state;
}

function renderedIds() {
  return Array.from(document.querySelectorAll("[data-stack-entry]"),
    (element) => Number(element.getAttribute("data-stack-entry")));
}

function row(id: number) {
  const element = document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`);
  expect(element, `stack row ${id}`).not.toBeNull();
  return element!;
}

let nextFrame = 0;
const frames = new Map<number, FrameRequestCallback>();
function frame() {
  act(() => {
    const pending = [...frames.values()];
    frames.clear();
    for (const callback of pending) callback(performance.now());
  });
}

describe("StackDisplay real grouped surfaces", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useUiStore.setState(useUiStore.getInitialState());
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({ ...usePreferencesStore.getInitialState(), language: "en",
      showOwnerPrintings: true, artChain: [],
      artOverrides: { [ORACLE]: { scryfallId: V, setCode: "pin", collectorNumber: "3" } } });
    vi.mocked(dispatchAction).mockReset();
    vi.mocked(dispatchAction).mockResolvedValue(undefined);
    frames.clear();
    vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation((callback: FrameRequestCallback) => {
      frames.set(++nextFrame, callback);
      return nextFrame;
    });
    vi.spyOn(globalThis, "cancelAnimationFrame").mockImplementation((id: number) => { frames.delete(id); });
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
    useUiStore.setState(useUiStore.getInitialState());
    vi.restoreAllMocks();
    Reflect.deleteProperty(document, "elementFromPoint");
  });

  it("grows the real stack face with viewport and widget scale, including visible resume", () => {
    const width = Object.getOwnPropertyDescriptor(window, "innerWidth");
    const height = Object.getOwnPropertyDescriptor(window, "innerHeight");
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const size = (w: number, h: number) => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: w });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: h });
    };
    try {
      size(1920, 1080);
      seed({ printings: [printingA] });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      const face = row(10).querySelector<HTMLElement>('div[style*="width:"]')!;
      expect(face.style.width).toBe("240px");
      expect(face.style.height).toBe("335px");
      act(() => { size(2560, 1440); window.dispatchEvent(new Event("resize")); });
      expect(face.style.width).toBe("320px");
      expect(face.style.height).toBe("447px");
      hidden.mockReturnValue(true);
      act(() => { size(3840, 2160); document.dispatchEvent(new Event("visibilitychange")); });
      expect(face.style.width).toBe("320px");
      hidden.mockReturnValue(false);
      act(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(face.style.width).toBe("480px");
      expect(face.style.height).toBe("670px");
      act(() => usePreferencesStore.getState().setFlexScale("stack", 1.25));
      expect(face.style.width).toBe("600px");
      expect(face.style.height).toBe("838px");
    } finally {
      if (width) Object.defineProperty(window, "innerWidth", width);
      else Reflect.deleteProperty(window, "innerWidth");
      if (height) Object.defineProperty(window, "innerHeight", height);
      else Reflect.deleteProperty(window, "innerHeight");
    }
  });

  it("reports the stack-slide wait once for a countered spell leaving in two beats", () => {
    const remand = 30;
    const victim = 21;
    const counter = 22;
    const card = (id: number, name: string, zone: "Stack" | "Graveyard") => buildGameObject({
      id, owner: 0, controller: 0, name, zone, display_visible_to_viewer: true,
    });
    const pre = buildGameState({
      objects: buildObjectMap(
        card(remand, "Remand", "Stack"),
        card(victim, "Lightning Bolt", "Stack"),
        card(counter, "Counterspell", "Stack"),
      ),
      stack: [remand, victim, counter].map((id) => buildStackEntry({ id, source_id: id, controller: 0 })),
    });
    const post = buildGameState({
      objects: buildObjectMap(
        card(remand, "Remand", "Stack"),
        card(victim, "Lightning Bolt", "Graveyard"),
        card(counter, "Counterspell", "Graveyard"),
      ),
      stack: [buildStackEntry({ id: remand, source_id: remand, controller: 0 })],
    });
    // The engine's order for a Counterspell: the victim leaves before the
    // counter's resolution, and the counter itself leaves after it.
    const events: GameEvent[] = [
      { type: "SpellCountered", data: { object_id: victim, countered_by: counter } },
      { type: "ZoneChanged", data: { object_id: victim, from: "Stack", to: "Graveyard" } },
      { type: "EffectResolved", data: { kind: "Counter", source_id: counter } },
      { type: "ZoneChanged", data: { object_id: counter, from: "Stack", to: "Graveyard" } },
    ];
    const steps = normalizeEvents(events);
    expect(steps.map((step) => step.effects.map(({ event }) => event.type))).toEqual([
      ["SpellCountered", "ZoneChanged"],
      ["EffectResolved", "ZoneChanged"],
    ]);
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
      return this.getAttribute("data-testid") === "stack-panel"
        ? new DOMRect(200, 100, 240, 400)
        : originalRect.call(this);
    };
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { unmount } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    try {
      act(() => {
        useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
        const animation = useAnimationStore.getState();
        animation.clearQueue();
        animation.setAnimationNewState(post);
        animation.enqueueSteps(steps, 1);
      });
      const step0 = useAnimationStore.getState().activeStep!;
      const step1 = useAnimationStore.getState().queue[0]!;
      expect(stackSlideWaitMs(step0)).toBe(400);
      // Let the reservation land, then let the first beat end.
      act(() => { vi.advanceTimersByTime(220); });
      act(() => { useAnimationStore.getState().advanceStep(); });
      const second = useAnimationStore.getState().activeStep!;
      expect(second).not.toBe(step0);
      expect(second.effects.map(({ event }) => event.type)).toEqual(step1.effects.map(({ event }) => event.type));
      expect(stackSlideWaitMs(second)).toBe(0);
    } finally {
      unmount();
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      act(() => useAnimationStore.getState().clearQueue());
      vi.useRealTimers();
    }
  });

  it("records no stack-slide wait for a cancelled cast return with another entry remaining", () => {
    const state = seed({ printings: [printingA, printingB], grouped: false, holdCatalog: true });
    const next = buildGameState({ ...state, stack: [state.stack[1]!] });
    const cancelled: GameEvent = {
      type: "SpellCastCancelled",
      data: { player_id: 0, object_id: 10, returned_to: "Hand" },
    };
    const steps = normalizeEvents([cancelled]);
    expect(steps).toHaveLength(1);
    expect(steps[0]?.effects).toHaveLength(1);
    expect(steps[0]?.effects[0]).toMatchObject({ event: cancelled, duration: 0, boardFlightPacing: 1 });
    expect(steps[0]?.duration).toBe(0);
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
      return this.getAttribute("data-testid") === "stack-panel"
        ? new DOMRect(200, 100, 240, 400)
        : originalRect.call(this);
    };
    const { unmount } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    try {
      act(() => {
        useGameStore.setState({ lastCommittedSeq: 0 });
        const animation = useAnimationStore.getState();
        animation.clearQueue();
        animation.setAnimationNewState(next);
        animation.enqueueSteps(steps, 1);
      });
      const step = useAnimationStore.getState().activeStep!;
      expect(step.effects).toEqual(steps[0]!.effects);
      expect(stackSlideWaitMs(step)).toBe(0);
    } finally {
      unmount();
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      act(() => useAnimationStore.getState().clearQueue());
    }
  });

  it("reports the stack-slide wait only while its slide is shown", () => {
    const state = seed({ printings: [printingA], grouped: false, holdCatalog: true });
    const next = buildGameState({
      ...state,
      stack: [...state.stack, buildStackEntry({ id: 99, source_id: 1099, controller: 0 })],
    });
    const cast = { type: "SpellCast", data: { card_id: 99, controller: 0, object_id: 99 } } as const;
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
      return this.getAttribute("data-testid") === "stack-panel"
        ? new DOMRect(200, 100, 240, 400)
        : originalRect.call(this);
    };
    const { unmount } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    try {
      act(() => {
        useGameStore.setState({ lastCommittedSeq: 0 });
        const animation = useAnimationStore.getState();
        animation.clearQueue();
        animation.setAnimationNewState(next);
        animation.enqueueSteps([{ effects: [{ event: cast, duration: 0, boardFlightPacing: 1 }], duration: 0 }], 1);
      });
      const step = useAnimationStore.getState().activeStep!;
      expect(stackSlideWaitMs(step)).toBe(340);
      unmount();
      expect(stackSlideWaitMs(step)).toBeUndefined();
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      act(() => useAnimationStore.getState().clearQueue());
    }
  });

  it("splits one Forest printing by delivered provenance", () => {
    const owner = { set_code: "m21", collector_number: "272" };
    const automatic = { ...owner, automatic_art_catalog_version: 1 };
    const state = seed({ printings: [owner, automatic], legalIds: [], holdCatalog: true });
    for (const details of Object.values(state.derived!.stack_entry_details!)) {
      details.source_name = "Forest";
      details.printed_ref = { oracle_id: "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6", face_name: "Forest" };
    }
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11]);
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    expect(screen.getByText("×2")).toBeInTheDocument();
    act(() => {
      seed({ printings: [automatic, automatic], legalIds: [], holdCatalog: true });
      usePreferencesStore.getState().setShowOwnerPrintings(true);
    });
    expect(renderedIds()).toEqual([10]);
    expect(screen.getByText("×2")).toBeInTheDocument();
  });

  it("splits A/A/B before admission, preserves member order and cycles live without replacing state", async () => {
    const state = seed({ holdCatalog: true });
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11, 12]);
    expect(screen.queryByText("×3")).toBeNull();
    expect(screen.getByText("Stack").parentElement).toHaveTextContent("3");
    // Each row shows art at once: the viewer's while the printings are held, or, once a printing is admitted (this file's gate
    // opens once for all its tests), that printing's own image without waiting on the visual-pack repository.
    await waitFor(() => {
      const shown = Array.from(container.querySelectorAll("img[src]"), (img) => img.getAttribute("src"));
      expect(shown).toHaveLength(3);
      for (const src of shown) expect(src).toMatch(new RegExp(`^/${V}\\.jpg$|${A}|${B}`));
    });
    admitCatalog();
    await waitFor(() => {
      expect(row(10).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(11).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(12).querySelector("img")).toHaveAttribute("src", `/${B}.jpg`);
    });
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    expect(row(10)).toHaveAttribute("data-grouped-ids", "10 11 12");
    expect(screen.getByText("×3")).toBeInTheDocument();
    await waitFor(() => expect(row(10).querySelector("img")).toHaveAttribute("src", `/${V}.jpg`));
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(true));
    expect(renderedIds()).toEqual([10, 11, 12]);
    await waitFor(() => expect(row(12).querySelector("img")).toHaveAttribute("src", `/${B}.jpg`));
    expect(useGameStore.getState().gameState).toBe(state);
  });

  it("C2 splits emblem triggers by captured A/A/B and cycles the unchanged engine group", async () => {
    const state = seed({ sourceKind: "emblem" });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11, 12]);
    await waitFor(() => {
      expect(row(10).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(11).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(12).querySelector("img")).toHaveAttribute("src", `/${B}.jpg`);
    });
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    expect(screen.getByText("×3")).toBeInTheDocument();
    expect(row(10)).toHaveAttribute("data-grouped-ids", "10 11 12");
    await waitFor(() => expect(row(10).querySelector("img")).toHaveAttribute("src", `/${V}.jpg`));
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(true));
    expect(renderedIds()).toEqual([10, 11, 12]);
    await waitFor(() => {
      expect(row(10).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(11).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(12).querySelector("img")).toHaveAttribute("src", `/${B}.jpg`);
    });
    expect(useGameStore.getState().gameState).toBe(state);
  });

  // Sol, 2026-12-06: a bubble shut on a member of a split group stays shut while owner
  // printings fold that member into its group and unfold it again: it never left the stack.
  it("keeps a split member's shut bubble shut through hiding and showing owner printings", () => {
    seed({ sourceKind: "emblem" });
    render(
      <>
        <button type="button">Elsewhere</button>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      </>,
    );
    expect(renderedIds()).toEqual([10, 11, 12]);
    const expanded = () => renderedIds().filter((id) =>
      row(id).querySelector('[data-testid="stack-callout-toggle"]')?.getAttribute("aria-expanded") === "true");
    // Reach guard: the default bubble belongs to a member that is not the group's representative.
    const [shut] = expanded();
    expect(shut).toBeDefined();
    expect(shut).not.toBe(10);
    act(() => row(shut).focus());
    fireEvent.keyDown(row(shut), { key: "Escape" });
    act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
    expect(expanded()).toEqual([]);

    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(true));
    expect(renderedIds()).toEqual([10, 11, 12]);
    expect(expanded()).toEqual([]);
    // Asked for again, it opens.
    act(() => row(shut).focus());
    expect(expanded()).toEqual([shut]);
  });

  // Review round 5: a stack entry owns the stack's preview only when the store took its request. A
  // focus dropped while a refusal holds previews back must not let that entry's Escape or blur close
  // another entry's long-pressed request.
  it("keeps one entry's long-pressed request when another entry's suppressed focus is closed", () => {
    vi.useFakeTimers();
    try {
      seed({ sourceKind: "emblem", grouped: false });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      const expanded = () => renderedIds().filter((id) =>
        row(id).querySelector('[data-testid="stack-callout-toggle"]')?.getAttribute("aria-expanded") === "true");
      act(() => useUiStore.getState().suppressCardReturnPreview("refusal"));

      fireEvent.pointerDown(row(10), { button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: "touch" });
      act(() => vi.advanceTimersByTime(500));
      fireEvent.pointerUp(row(10), { button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: "touch" });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1010, previewSticky: true });

      act(() => row(12).focus());
      // Reach guard: the second entry's bubble is open, so Escape has something to close.
      expect(expanded()).toContain(12);
      fireEvent.keyDown(row(12), { key: "Escape" });
      act(() => row(12).blur());
      act(() => useUiStore.getState().releaseCardReturnPreview("refusal"));

      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1010, previewSticky: true });
    } finally {
      act(() => useUiStore.getState().dismissPreview());
      vi.useRealTimers();
    }
  });

  it("does not reopen a long-pressed request after the entry that owns it closes it", () => {
    vi.useFakeTimers();
    try {
      seed({ sourceKind: "emblem", grouped: false });
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      act(() => useUiStore.getState().suppressCardReturnPreview("refusal"));

      fireEvent.pointerDown(row(12), { button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: "touch" });
      act(() => vi.advanceTimersByTime(500));
      fireEvent.pointerUp(row(12), { button: 0, clientX: 12, clientY: 12, isPrimary: true, pointerId: 1, pointerType: "touch" });
      expect(useUiStore.getState().inspectedObjectId).toBe(1012);

      act(() => row(12).focus());
      fireEvent.keyDown(row(12), { key: "Escape" });
      act(() => useUiStore.getState().releaseCardReturnPreview("refusal"));

      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    } finally {
      act(() => useUiStore.getState().dismissPreview());
      vi.useRealTimers();
    }
  });

  // Review, 2026-12-06: a group card drawn for several stack entries is shut when any of them is,
  // and shutting it shuts all of them, so folding or unfolding owner printings opens nothing unasked.
  it.each(["shut a member, then fold", "shut the folded group, then unfold"] as const)(
    "opens no bubble unasked when owner printings %s", (order) => {
      seed({ sourceKind: "emblem" });
      render(
        <>
          <button type="button">Elsewhere</button>
          <StackDisplay effectiveMultiplayerBoardLayout="focused" />
        </>,
      );
      const expanded = () => renderedIds().filter((id) =>
        row(id).querySelector('[data-testid="stack-callout-toggle"]')?.getAttribute("aria-expanded") === "true");
      const shutDefault = () => {
        const [open] = expanded();
        // Reach guard: a default bubble is open before it is shut.
        expect(open).toBeDefined();
        act(() => row(open).focus());
        fireEvent.keyDown(row(open), { key: "Escape" });
        act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
        expect(expanded()).toEqual([]);
        return open;
      };
      const fold = (on: boolean) => act(() => usePreferencesStore.getState().setShowOwnerPrintings(on));

      if (order === "shut a member, then fold") {
        expect(renderedIds()).toEqual([10, 11, 12]);
        expect(shutDefault()).not.toBe(10);
        fold(false);
        expect(renderedIds()).toEqual([10]);
        expect(expanded()).toEqual([]);
        fold(true);
        expect(expanded()).toEqual([]);
      } else {
        fold(false);
        expect(renderedIds()).toEqual([10]);
        expect(shutDefault()).toBe(10);
        fold(true);
        expect(renderedIds()).toEqual([10, 11, 12]);
        expect(expanded()).toEqual([]);
        // Asked for again, a member opens.
        act(() => row(12).focus());
        expect(expanded()).toEqual([12]);
      }
    });

  // Review, 2026-12-07 (F5): asking for a folded group's card asks for every member, so it opens
  // even when the shut member is not the one drawn, and stays open once printings unfold.
  it("reopens a shut folded group when asked for, and keeps it open through unfolding", () => {
    seed({ sourceKind: "emblem" });
    render(
      <>
        <button type="button">Elsewhere</button>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      </>,
    );
    const expanded = () => renderedIds().filter((id) =>
      row(id).querySelector('[data-testid="stack-callout-toggle"]')?.getAttribute("aria-expanded") === "true");
    const elsewhere = () => act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
    const showOwnerPrintings = (on: boolean) => act(() => usePreferencesStore.getState().setShowOwnerPrintings(on));

    // Shut the default bubble while printings are shown: a member other than the group's card.
    expect(renderedIds()).toEqual([10, 11, 12]);
    const [shut] = expanded();
    expect(shut).toBeDefined();
    expect(shut).not.toBe(10);
    act(() => row(shut).focus());
    fireEvent.keyDown(row(shut), { key: "Escape" });
    elsewhere();

    showOwnerPrintings(false);
    expect(renderedIds()).toEqual([10]);
    expect(expanded()).toEqual([]);
    // Asked for while still folded, the group's card opens.
    act(() => row(10).focus());
    expect(expanded()).toEqual([10]);
    elsewhere();
    expect(expanded()).toEqual([10]);

    showOwnerPrintings(true);
    expect(renderedIds()).toEqual([10, 11, 12]);
    expect(expanded()).toEqual([shut]);
  });

  it.each([
    ["equal captured pairs", [printingA, { ...printingA }], [10]],
    ["absent captured pairs", [null, undefined], [10]],
    ["captured versus absent", [printingA, undefined], [10, 11]],
  ] as const)("C2 preserves emblem grouping for %s", async (_name, pairs, expected) => {
    seed({ sourceKind: "emblem", printings: [...pairs] });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual(expected);
    await waitFor(() => expect(row(10).querySelector("img")).toHaveAttribute("src",
      pairs[0] ? `/${A}.jpg` : `/${V}.jpg`));
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    await waitFor(() => expect(row(10).querySelector("img")).toHaveAttribute("src", `/${V}.jpg`));
  });

  it.each([
    ["equal allocated pairs", printingA, { collector_number: "1", set_code: "own" }, false],
    ["collector differs", printingA, printingB, true],
    ["set differs", printingA, { set_code: "other", collector_number: "1" }, true],
    ["present versus absent", printingA, null, true],
    ["null versus omitted", null, undefined, false],
    ["raw set case", printingA, { set_code: "OWN", collector_number: "1" }, true],
    ["raw collector whitespace", printingA, { set_code: "own", collector_number: "1 " }, true],
    ["raw leading zero", printingA, { set_code: "own", collector_number: "01" }, true],
    ["empty present pair", { set_code: "", collector_number: "" }, undefined, true],
    ["delimiter pairs", { set_code: "a|b", collector_number: "c" }, { set_code: "a", collector_number: "b|c" }, true],
  ] as const)("uses delivered details values: %s", (_name, first, second, split) => {
    seed({ printings: [first, second] });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual(split ? [10, 11] : [10]);
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    expect(screen.getByText("×2")).toBeInTheDocument();
  });

  it.each(["different", "missing", "equal", "legacy"] as const)(
    "groups by effective row owner authority: %s, independent of representative order", async (authority) => {
      for (const reverse of [false, true]) {
        const state = seed({ printings: [printingA, printingA] });
        usePreferencesStore.setState({ showOwnerPrintings: true, artOverrides: {
          [ORACLE]: { scryfallId: V, setCode: "pin", collectorNumber: "3" },
          [OTHER_ORACLE]: { scryfallId: V, setCode: "pin", collectorNumber: "3" },
        } });
        const details = state.derived!.stack_entry_details!;
        if (authority === "different") details["11"].printed_ref = { oracle_id: OTHER_ORACLE, face_name: "Alpha" };
        if (authority === "missing" || authority === "legacy") details["11"].printed_ref = undefined;
        if (authority === "legacy") details["10"].printed_ref = undefined;
        state.objects[1011].printed_ref = { oracle_id: OTHER_ORACLE, face_name: "Alpha" };
        if (reverse) {
          state.stack.reverse();
          state.derived!.stack_display_groups = [{ representative: 11, member_ids: [11, 10], count: 2 }];
        }
        // Observe both real images before collapsing the engine-authored display group.
        const groups = state.derived!.stack_display_groups;
        act(() => useGameStore.setState({ gameState: { ...state, derived: { ...state.derived, stack_display_groups: [] } } }));
        const surface = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
        for (const id of [10, 11]) {
          const expected = authority === "legacy" || (authority === "missing" && id === 11)
            ? V : authority === "different" && id === 11 ? B : A;
          await waitFor(() => expect(row(id).querySelector("img")).toHaveAttribute("src", `/${expected}.jpg`));
        }
        act(() => useGameStore.setState({ gameState: { ...state, derived: { ...state.derived, stack_display_groups: groups } } }));
        const split = authority === "different" || authority === "missing";
        expect(renderedIds().sort()).toEqual(split ? [10, 11] : [reverse ? 11 : 10]);
        act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
        expect(renderedIds()).toEqual([reverse ? 11 : 10]);
        await waitFor(() => expect(row(reverse ? 11 : 10).querySelector("img")).toHaveAttribute("src", `/${V}.jpg`));
        surface.unmount();
      }
    },
  );

  it.each([false, true])("preserves legal-member choice identity independently of printing (%s)", (enabled) => {
    usePreferencesStore.setState({ showOwnerPrintings: enabled });
    for (const heterogeneous of [false, true]) {
      for (const legalIds of [[], [11], [10, 11]]) {
        seed({ printings: [printingA, heterogeneous ? printingB : { ...printingA }], legalIds });
        render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
        const split = legalIds.length === 2 || (enabled && heterogeneous);
        expect(renderedIds()).toEqual(split ? [10, 11] : [10]);
        vi.mocked(dispatchAction).mockClear();
        for (const id of renderedIds()) fireEvent.click(row(id));
        const selected = split ? legalIds : legalIds.slice(0, 1);
        expect(vi.mocked(dispatchAction).mock.calls.map(([action]) => action)).toEqual(
          selected.map((id) => ({ type: "ChooseTarget", data: { target: { Object: id } } })));
        if (legalIds.length === 0) expect(useUiStore.getState().inspectedObjectId).toBe(split ? 1011 : 1010);
        cleanup();
      }
    }
  });

  it("keeps present absent-printing rows authoritative over contradictory live objects", async () => {
    const state = seed({ printings: [null, undefined], livePrintings: [printingA, printingB] });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10]);
    await waitFor(() => expect(row(10).querySelector("img")).toHaveAttribute("src", `/${V}.jpg`));
    act(() => useGameStore.setState({ gameState: {
      ...state, derived: { ...state.derived, stack_entry_details: {
        ...state.derived!.stack_entry_details,
        "11": { source_name: "Alpha", kind_label: "Spell", printing: printingA,
          printed_ref: { oracle_id: ORACLE, face_name: "Alpha" } },
      } },
    } }));
    expect(renderedIds()).toEqual([10, 11]);
    await waitFor(() => expect(row(11).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`));
    expect(row(10).querySelector("img")).toHaveAttribute("src", `/${V}.jpg`);
  });

  it.each([
    ["one absent row, contrasting live", [printingA, printingA], [11], [printingB, printingB]],
    ["all absent rows, contrasting live", [printingA, printingA], [10, 11], [printingA, printingB]],
    ["all absent rows, identical live triples", [printingA, printingA, printingA], [10, 11, 12], [printingA, printingA, printingA]],
    ["one absent row, equal derived and live", [printingA, printingA], [11], [printingA, printingA]],
  ] as const)("splits missing comparison authority, not missing printing: %s", async (_name, printings, missingRows, livePrintings) => {
    const state = seed({ printings: [...printings], missingRows: [...missingRows], livePrintings: [...livePrintings] });
    const missing = new Set<number>(missingRows);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual(printings.map((_, index) => 10 + index));
    for (const [index, id] of renderedIds().entries()) {
      const expected = missing.has(id) ? livePrintings[index] : printings[index];
      await waitFor(() => expect(row(id).querySelector("img")).toHaveAttribute("src", `/${expected.collector_number === "2" ? B : A}.jpg`));
    }
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(false));
    expect(renderedIds()).toEqual([10]);
    expect(screen.getByText(`×${printings.length}`)).toBeInTheDocument();
    act(() => usePreferencesStore.getState().setShowOwnerPrintings(true));
    expect(renderedIds()).toEqual(printings.map((_, index) => 10 + index));
    expect(useGameStore.getState().gameState).toBe(state);
  });

  it("renders raw entries with their live fallback and derived entries after source departure", async () => {
    seed({ printings: [undefined, undefined], missingRows: [10, 11], grouped: false,
      livePrintings: [printingA, printingB] });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11]);
    await waitFor(() => {
      expect(row(10).querySelector("img")).toHaveAttribute("src", `/${A}.jpg`);
      expect(row(11).querySelector("img")).toHaveAttribute("src", `/${B}.jpg`);
    });
    cleanup();
    seed({ printings: [printingA, printingB], departed: true });
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11]);
    await waitFor(() => expect(row(11).querySelector("img")).toHaveAttribute("src", `/${B}.jpg`));
    cleanup();
    useGameStore.setState({ gameState: buildGameState({ stack: [] }) });
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(container).toBeEmptyDOMElement();
  });

  it("splits distinct unadmitted values even when both images resolve to the viewer", async () => {
    seed({ printings: [{ set_code: "invalid", collector_number: "x" }, { set_code: "foreign", collector_number: "x" }] });
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11]);
    await waitFor(() => expect(container.querySelectorAll(`img[src="/${V}.jpg"]`)).toHaveLength(2));
  });

  it("uses the same split decision for real SVG endpoints and raises each hovered row", () => {
    const state = seed({ printings: [printingA, printingB] });
    state.stack.push(buildStackEntry({ id: 20, source_id: 1020, controller: 0 }));
    state.derived!.stack_display_groups!.push({ representative: 20, count: 1, member_ids: [20] });
    state.derived!.stack_entry_details!["10"].targets = [{ target: { Player: 1 }, label: "Opponent" }];
    state.derived!.stack_entry_details!["11"].targets = [{ target: { Player: 1 }, label: "Opponent" }];
    state.derived!.stack_entry_details!["20"] = {
      source_name: "Alpha", kind_label: "Spell", printing: printingA,
      printed_ref: { oracle_id: ORACLE, face_name: "Alpha" },
      targets: [{ target: { Object: 11 }, label: "Second stack member" }],
    };
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const id = this.getAttribute("data-stack-entry");
      if (id === "10") return new DOMRect(100, 100, 80, 120);
      if (id === "11") return new DOMRect(400, 100, 80, 120);
      if (id === "20") return new DOMRect(800, 400, 80, 120);
      if (this.hasAttribute("data-player-hud")) return new DOMRect(1000, 500, 40, 40);
      // The pile's visible band, which arcs cut their entries to, shows them all.
      if (this.hasAttribute("data-stack-pile-scroller")) return new DOMRect(0, 0, 1200, 800);
      return originalRect.call(this);
    });
    const hud = document.createElement("div");
    hud.dataset.playerHud = "1";
    document.body.appendChild(hud);
    // A covered row takes the hover once the pointer rests on it.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      for (const enabled of [true, false, true]) {
        act(() => usePreferencesStore.getState().setShowOwnerPrintings(enabled));
        frame();
        expect(renderedIds()).toEqual(enabled ? [10, 11, 20] : [10, 20]);
        const targetArc = Array.from(document.querySelectorAll<SVGPathElement>('path[fill="none"]'))
          .find((path) => path.getAttribute("d")?.startsWith("M 840 460 "))!;
        expect(targetArc).toHaveAttribute("d", expect.stringMatching(enabled ? / 440 160$/ : / 140 160$/));
        for (const id of renderedIds()) {
          fireEvent.mouseEnter(row(id));
          act(() => vi.advanceTimersByTime(200));
          frame();
          expect(row(id)).toHaveStyle({ zIndex: renderedIds().length + 1 });
          const rectX = id === 10 ? 140 : id === 11 ? 440 : 840;
          const active = Array.from(document.querySelectorAll<SVGPathElement>('path[fill="none"]'))
            .find((path) => path.getAttribute("d")?.startsWith(`M ${rectX} `))!;
          expect(active).toHaveAttribute("stroke", "#C9B037");
          expect(active).toHaveAttribute("opacity", "1");
          expect(document.querySelectorAll('path[fill="none"][stroke="#C9B037"]')).toHaveLength(1);
          fireEvent.mouseLeave(row(id));
        }
      }
    } finally {
      vi.useRealTimers();
      hud.remove();
    }
  });

  it("keeps the default active arc on the coalesced group that resolves next", () => {
    usePreferencesStore.setState({ showOwnerPrintings: false });
    const state = seed({
      printings: [printingA, { ...printingA }, { ...printingA }],
      livePrintings: [printingA, printingA, printingA],
    });
    // seed()'s engine group is [10, 11, 12] and draws 10; the raw top of the
    // stack is 12. Nothing is hovered, so the default highlight must land on
    // the drawn card's arc, not on an id no arc carries.
    state.derived!.stack_entry_details!["10"].targets = [{ target: { Player: 1 }, label: "Opponent" }];
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.getAttribute("data-stack-entry") === "10") return new DOMRect(100, 100, 80, 120);
      if (this.hasAttribute("data-player-hud")) return new DOMRect(1000, 500, 40, 40);
      // The pile's visible band, which arcs cut their entries to, shows them all.
      if (this.hasAttribute("data-stack-pile-scroller")) return new DOMRect(0, 0, 1200, 800);
      return originalRect.call(this);
    });
    const hud = document.createElement("div");
    hud.dataset.playerHud = "1";
    document.body.appendChild(hud);
    try {
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      expect(renderedIds()).toEqual([10]);
      frame();
      const arc = Array.from(document.querySelectorAll<SVGPathElement>('path[fill="none"]'))
        .find((path) => path.getAttribute("d")?.startsWith("M 140 160 "));
      expect(arc).toBeDefined();
      expect(arc).toHaveAttribute("stroke", "#C9B037");
      expect(arc).toHaveAttribute("opacity", "1");
    } finally {
      hud.remove();
    }
  });
  it.each(["touch", "pen", "mouse"])("uses real arcs for %s taps, outside dismissal, and departed entries", (pointerType) => {
    const state = seed({ grouped: false, printings: [printingA, printingA, printingA] });
    const details = state.derived?.stack_entry_details;
    if (!details) throw new Error("seed must publish stack details");
    for (const detail of Object.values(details)) {
      detail.targets = [{ target: { Player: 1 }, label: "Opponent" }];
    }
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const id = this.getAttribute("data-stack-entry");
      if (id !== null) return new DOMRect(100 + (Number(id) - 10) * 300, 100, 80, 120);
      if (this.hasAttribute("data-player-hud")) return new DOMRect(1000, 500, 40, 40);
      if (this.hasAttribute("data-stack-pile-scroller")) return new DOMRect(0, 0, 1200, 800);
      return originalRect.call(this);
    });
    const hud = document.createElement("div");
    hud.dataset.playerHud = "1";
    document.body.appendChild(hud);
    const expectActive = (id: number) => {
      frame();
      const active = document.querySelectorAll('path[fill="none"][stroke="#C9B037"]');
      expect(active).toHaveLength(1);
      expect(active[0]).toHaveAttribute("d", expect.stringMatching(`^M ${140 + (id - 10) * 300} 160 `));
    };
    // A covered row takes the hover once the pointer rests on it.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const rest = () => act(() => vi.advanceTimersByTime(200));
    try {
      render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      expectActive(12);
      fireEvent.pointerDown(row(10), { pointerType, pointerId: 1, isPrimary: true, button: 0 });
      fireEvent.pointerUp(row(10), { pointerType, pointerId: 1 });
      fireEvent.click(row(10));
      expectActive(pointerType === "mouse" ? 12 : 10);
      fireEvent.mouseEnter(row(11));
      rest();
      expectActive(11);
      fireEvent.mouseLeave(row(11));
      expectActive(pointerType === "mouse" ? 12 : 10);
      fireEvent.pointerDown(document.body, { pointerType });
      expectActive(12);
      fireEvent.pointerDown(row(10), { pointerType, pointerId: 2, isPrimary: true, button: 0 });
      fireEvent.pointerUp(row(10), { pointerType, pointerId: 2 });
      fireEvent.click(row(10));
      act(() => useGameStore.setState({ gameState: { ...state, stack: state.stack.slice(1) } }));
      expectActive(12);
      // No mouseleave accompanies removal of the hovered top entry.
      fireEvent.mouseEnter(row(12));
      rest();
      act(() => useGameStore.setState({ gameState: { ...state, stack: [state.stack[1]] } }));
      expectActive(11);
    } finally {
      vi.useRealTimers();
      hud.remove();
    }
  });

  it("keeps the bolt-opened bubble's entry when a press lands on the moving bubble", () => {
    const ability = (id: number, name: string) => buildStackEntry({
      id,
      source_id: id,
      controller: 0,
      kind: { type: "TriggeredAbility", data: { source_id: id, ability: { targets: [] }, source_name: name } },
    });
    const state = buildGameState({
      objects: {},
      stack: [ability(10, "Eternal Witness"), ability(11, "Primeval Titan")],
    });
    act(() => useGameStore.setState({ gameMode: "local", gameState: state, waitingFor: state.waiting_for }));
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(renderedIds()).toEqual([10, 11]);

    // A mouse is over the page: only then does a moving bubble let the pointer through.
    act(() => { window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, pointerType: "mouse" })); });
    // Claim the covered entry through its bolt: its bubble, not the top entry's, shows.
    fireEvent.click(within(row(10)).getByTestId("stack-callout-toggle"));
    expect(within(row(10)).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "true");
    expect(within(row(11)).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "false");
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble).toHaveClass("pointer-events-none");
    expect(bubble).toHaveAttribute("aria-label", expect.stringContaining("Eternal Witness"));

    const pressOutside = () => act(() => {
      document.body.dispatchEvent(new PointerEvent("pointerdown", {
        bubbles: true, cancelable: true, button: 0, clientX: 5, clientY: 5, pointerId: 1, pointerType: "mouse",
      }));
    });

    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      writable: true,
      value: vi.fn(() => screen.getByTestId("stack-callout-content")),
    });
    pressOutside();
    expect(within(row(10)).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "true");
    expect(within(row(11)).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("stack-callout")).toHaveAttribute("aria-label", expect.stringContaining("Eternal Witness"));

    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      writable: true,
      value: vi.fn(() => document.body),
    });
    pressOutside();
    expect(within(row(10)).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "false");
    expect(within(row(11)).getByTestId("stack-callout-toggle")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByTestId("stack-callout")).toHaveAttribute("aria-label", expect.stringContaining("Primeval Titan"));
  });
});

it("splits mixed CMM 286 stack groups and keeps canonically equal groups together", () => {
  const plain = { set_code: "cmm", collector_number: "286" };
  const foil: CardPrinting = { ...plain, resolved_finish: { foil: "standard" } };
  const previous = usePreferencesStore.getState().showOwnerPrintings;
  usePreferencesStore.setState({ showOwnerPrintings: true });
  try {
    for (const [printings, expected] of [
      [[plain, foil], [10, 11]],
      [[plain, { ...plain, resolved_finish: "nonfoil" as const }], [10]],
      [[foil, { ...foil }], [10]],
    ] as const) {
      const state = seed({ printings: [...printings], departed: true });
      for (const detail of Object.values(state.derived!.stack_entry_details!)) {
        detail.source_name = "Eternal Witness";
        detail.printed_ref = { oracle_id: "30b24e8e-3b0e-4d8e-90f3-f66eb7c1858c", face_name: "Eternal Witness" };
      }
      const view = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
      expect(renderedIds().sort()).toEqual(expected);
      view.unmount();
    }
  } finally {
    cleanup();
    usePreferencesStore.setState({ showOwnerPrintings: previous });
  }
});
