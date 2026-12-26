import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildCommanderGameObject, buildGameObjectWithCoreTypes, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { loadScryfallData, type PrintingEntry } from "../../../services/scryfall.ts";
import { printingsFixtureResponse } from "../../../services/__tests__/printingsFixture.ts";
import type * as Platform from "../../../services/platform.ts";
import type { ResolvedAsset } from "../../../services/visualPacks/types.ts";
import { assetKey, catalogRoot, installedRevision, packId } from "../../../services/visualPacks/types.ts";
import { encodeCandidateKey } from "../../../services/visualPacks/candidateKeys.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import { envelopeAutoPass, passTurnEnvelopes, type PassTurnEnvelope } from "../../../test/factories/passTurnEnvelopes.ts";
import { resetPriorityPauseClock } from "../../../hooks/useRosePriorityLight.ts";
import { GameBoard } from "../GameBoard.tsx";

vi.mock("../ArchenemyPanel.tsx", () => ({
  ArchenemyPanel: () => null,
}));

vi.mock("../CombatLine.tsx", () => ({
  CombatLine: () => <div data-testid="combat-line" />,
}));

vi.mock("../PlanechasePanel.tsx", () => ({
  PlanechasePanel: () => null,
}));


vi.mock("../OpponentSeatHeader.tsx", () => ({
  OpponentSeatHeader: ({ playerId }: { playerId: number }) => (
    <div data-testid={`opponent-seat-header-${playerId}`} data-player-hud={String(playerId)} />
  ),
}));

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

vi.mock("../../hand/OpponentHand.tsx", () => ({
  OpponentHand: ({ playerId }: { playerId?: number }) => (
    <div data-testid={`opponent-hand-${playerId ?? "focused"}`} />
  ),
}));

vi.mock("../../zone/ExilePile.tsx", () => ({
  ExilePile: () => null,
}));

vi.mock("../../zone/GraveyardPile.tsx", () => ({
  GraveyardPile: () => null,
}));

vi.mock("../../zone/LibraryPile.tsx", () => ({
  LibraryPile: () => null,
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
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null, useLocalizedCardName: (name: string) => name,
}));
vi.mock("../../../hooks/useLocalizedCardContent.ts", () => ({ useLocalizedCardContent: () => null }));
const ORACLE = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";
const V = "33333333-3333-4333-8333-333333333333";

beforeAll(async () => {
  const entry = { oracle_id: ORACLE, name: "Alpha", face_names: ["alpha"], layout: "normal",
    faces: [{ normal: "/canonical.jpg", art_crop: "/canonical-crop.jpg" }],
    mana_cost: "{1}", cmc: 1, type_line: "Creature",
    colors: [], color_identity: [], keywords: [] };
  const catalog: Record<string, PrintingEntry[]> = { [ORACLE]: [
    [A, "own", "1"], [B, "own", "2"], [V, "pin", "3"],
  ].map(([id, set, collector_number]) => ({
    id, set, collector_number, set_name: set, released_at: "2026-01-01", border_color: "black",
    frame_effects: [], full_art: false, faces: [{ normal: `/${id}.jpg`, art_crop: `/${id}-crop.jpg` }],
  })) };
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    printingsFixtureResponse(catalog, String(input)) ?? new Response(JSON.stringify({ [ORACLE]: entry, alpha: entry }))));
  for (const id of [A, B, V]) {
    for (const rung of ["small", "normal", "art_crop"] as const) {
      installed.set(encodeCandidateKey("english_printing", [id, 0, rung === "art_crop" ? "art_crop" : "full_card", rung]), [{
        packId: packId("complete"), assetKey: assetKey("asset:v1:exact_printing:QQ"),
        catalogRoot: catalogRoot("a".repeat(64)), url: `/${id}${rung === "art_crop" ? "-crop" : ""}.jpg`, media: "image/jpeg",
      }]);
    }
  }
  await loadScryfallData();
});

function createFourPlayerState() {
  return buildGameState({
    players: buildPlayers([
      { id: 0, life: 40 },
      { id: 1, life: 40 },
      { id: 2, life: 40 },
      { id: 3, life: 40 },
    ]),
    waiting_for: buildPriorityWaitingFor(),
    seat_order: [0, 1, 2, 3],
    eliminated_players: [],
  });
}

describe("GameBoard multiplayer layout", () => {
  beforeEach(() => {
    useGameStore.setState({
      gameMode: "local",
      gameState: createFourPlayerState(),
      waitingFor: { type: "Priority", data: { player: 0 } },
      legalActionsByObject: {},
    });
    useUiStore.setState({
      focusedOpponent: 2,
      blockerAssignments: new Map(),
    });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({ ...usePreferencesStore.getInitialState(), multiplayerBoardLayout: "focused",
      showOwnerPrintings: true, language: "en", artChain: [], battlefieldCardDisplay: "full_card",
      artOverrides: { [ORACLE]: { scryfallId: V, setCode: "pin", collectorNumber: "3" } } });
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.setState(usePreferencesStore.getInitialState());
    useGameStore.setState({ gameState: null });
    useUiStore.setState(useUiStore.getInitialState());
  });

  it("defaults to the focused opponent plus local player", () => {
    render(<GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />);

    expect(screen.getByTestId("player-area-2")).toBeInTheDocument();
    expect(screen.getByTestId("player-area-0")).toBeInTheDocument();
    expect(screen.queryByTestId("player-area-1")).toBeNull();
    expect(screen.queryByTestId("player-area-3")).toBeNull();
  });

  it("renders each live opponent once plus local player in split mode", () => {
    usePreferencesStore.setState({ multiplayerBoardLayout: "split" });

    render(<GameBoard effectiveMultiplayerBoardLayout="split" oppHud={<div data-testid="global-opponent-hud" />} playerHud={<div />} />);

    for (const playerId of [0, 1, 2, 3]) {
      expect(screen.getAllByTestId(`player-area-${playerId}`)).toHaveLength(1);
    }
    expect(screen.queryByTestId("global-opponent-hud")).toBeNull();
    expect(screen.getByTestId("opponent-seat-pane-1")).toHaveClass("group/opponent-seat");
    expect(screen.getByTestId("opponent-seat-header-1")).toBeInTheDocument();
    expect(document.querySelector('[data-player-hud="1"]')).toBeTruthy();
    expect(screen.getByTestId("opponent-seat-pane-2")).toHaveClass("group/opponent-seat");
    expect(screen.getByTestId("opponent-seat-header-2")).toBeInTheDocument();
    expect(document.querySelector('[data-player-hud="2"]')).toBeTruthy();
    expect(screen.getByTestId("opponent-seat-pane-3")).toHaveClass("group/opponent-seat");
    expect(screen.getByTestId("opponent-seat-header-3")).toBeInTheDocument();
    expect(document.querySelector('[data-player-hud="3"]')).toBeTruthy();
  });

  it("renders eliminated 1v1 opponent in post-game review (issue #11477)", () => {
    useGameStore.setState({
      gameMode: "local",
      gameState: buildGameState({
        players: buildPlayers([
          { id: 0, life: 20 },
          { id: 1, life: 0 },
        ]),
        waiting_for: { type: "GameOver", data: { winner: 0 } },
        seat_order: [0, 1],
        eliminated_players: [1],
      }),
      waitingFor: { type: "GameOver", data: { winner: 0 } },
      legalActionsByObject: {},
    });

    render(
      <GameBoard
        effectiveMultiplayerBoardLayout="focused"
        oppHud={<div data-testid="opp-hud" />}
        playerHud={<div data-testid="player-hud" />}
      />,
    );

    expect(screen.getByTestId("player-area-0")).toBeInTheDocument();
    expect(screen.getByTestId("player-area-1")).toBeInTheDocument();
  });

  it("leaves a seat's command dock to the seat's own area unless the page drew that very seat's dock", () => {
    // A finished 1v1: the eliminated opponent is still on the board, but the page resolves no live
    // opponent to draw a dock for, so the seat's own area must keep drawing it.
    const commander = buildCommanderGameObject({ id: 301, owner: 1, controller: 1 });
    useGameStore.setState({
      gameMode: "local",
      gameState: buildGameState({
        players: buildPlayers([
          { id: 0, life: 20 },
          { id: 1, life: 0 },
        ]),
        objects: buildObjectMap(commander),
        command_zone: [commander.id],
        waiting_for: { type: "GameOver", data: { winner: 0 } },
        seat_order: [0, 1],
        eliminated_players: [1],
      }),
      waitingFor: { type: "GameOver", data: { winner: 0 } },
      legalActionsByObject: {},
    });
    const props = { effectiveMultiplayerBoardLayout: "focused" as const, oppHud: <div />, playerHud: <div /> };
    const docks = () => document.querySelectorAll('[data-command-dock="opponent"]').length;
    const { rerender } = render(<GameBoard {...props} />);
    expect(docks(), "the area draws the dock when the page drew none").toBe(1);
    const row = () => screen.getByTestId("player-area-1").querySelector<HTMLElement>('[data-debug-label="Middle Row"]')!;
    expect(row().style.paddingRight).toBe("");

    rerender(<GameBoard {...props} commandUnderPilesFor={1} commandReserve={{ w: 70, h: 90 }} />);
    expect(docks(), "the page draws it under the piles instead").toBe(0);
    expect(row().style.paddingRight, "the row keeps the dock's width and a gap clear").toBe("78px");

    rerender(<GameBoard {...props} commandUnderPilesFor={1} commandReserve={{ w: 0, h: 0 }} />);
    expect(docks(), "a dock that is drawn but not yet measured still hides the area's own").toBe(0);
    expect(row().style.paddingRight, "and holds no room until it has a width").toBe("");

    rerender(<GameBoard {...props} commandUnderPilesFor={2} commandReserve={{ w: 70, h: 90 }} />);
    expect(docks(), "a dock drawn for another seat does not take this seat's").toBe(1);
    expect(row().style.paddingRight).toBe("");
  });

  it("keeps the focused opponent's Battle row clear of a page-drawn dock", () => {
    const commander = buildCommanderGameObject({ id: 301, owner: 1, controller: 1 });
    const battle = buildGameObjectWithCoreTypes(["Battle"], {
      id: 401, name: "Alpha", owner: 1, controller: 1, zone: "Battlefield",
      printed_ref: { oracle_id: ORACLE, face_name: "Alpha" },
      display_visible_to_viewer: true,
      printing: { set_code: "own", collector_number: "1" },
    });
    useGameStore.setState({
      gameMode: "local",
      gameState: buildGameState({
        players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 20 }]),
        objects: buildObjectMap(commander, battle),
        battlefield: [battle.id],
        command_zone: [commander.id],
        waiting_for: buildPriorityWaitingFor(),
        seat_order: [0, 1],
        eliminated_players: [],
      }),
      waitingFor: buildPriorityWaitingFor(),
      legalActionsByObject: {},
    });
    const props = { effectiveMultiplayerBoardLayout: "focused" as const, oppHud: <div />, playerHud: <div /> };
    // The reserve rides a box around the painted row: the row's own inline tap clearance stays
    // in place with the dock's width added to it, and the row's fit zoom does not shrink it.
    const battleRow = () => {
      const row = screen.getByTestId("player-area-1")
        .querySelector<HTMLElement>('[data-opponent-paint-row="other"]');
      expect(row, "the focused opponent draws a Battle row").not.toBeNull();
      return row!.parentElement as HTMLElement;
    };
    const { rerender } = render(<GameBoard {...props} />);
    expect(battleRow().style.paddingRight, "no dock reserve, so no extra padding").toBe("");
    rerender(<GameBoard {...props} commandUnderPilesFor={1} commandReserve={{ w: 70, h: 90 }} />);
    expect(battleRow().style.paddingRight, "the Battle row keeps the dock's width and a gap clear too").toBe("78px");
    rerender(<GameBoard {...props} commandUnderPilesFor={1} commandReserve={{ w: 0, h: 0 }} />);
    expect(battleRow().style.paddingRight, "a dock that is drawn but not yet measured holds no room").toBe("");
  });

  it.each(["focused", "split"] as const)("updates real collapsed creature and land surfaces on unchanged state (%s)", async (layout) => {
    const state = createFourPlayerState();
    const objects = [0, 1, 2, 3].flatMap((controller) =>
      (["Creature", "Land"] as const).flatMap((type, row) =>
        Array.from({ length: 10 }, (_, member) =>
          buildGameObjectWithCoreTypes([type], {
            id: controller * 100 + row * 20 + member + 1,
            name: "Alpha", owner: (controller + 1) % 4, controller, zone: "Battlefield",
            printed_ref: { oracle_id: ORACLE, face_name: "Alpha" },
            display_visible_to_viewer: true,
            printing: { set_code: "own", collector_number: member < 5 ? "1" : "2" },
          }))));
    state.objects = buildObjectMap(...objects);
    state.battlefield = objects.map((object) => object.id);
    useGameStore.setState({ gameState: state });
    useUiStore.setState({ selectedAttackers: [2] });
    render(<GameBoard effectiveMultiplayerBoardLayout={layout} />);
    const seats = layout === "split" ? [0, 1, 2, 3] : [0, 2];
    for (const enabled of [true, false, true]) {
      act(() => usePreferencesStore.getState().setShowOwnerPrintings(enabled));
      for (const seat of seats) {
        const area = screen.getByTestId(`player-area-${seat}`);
        const creatureIds = Array.from({ length: 10 }, (_, i) => seat * 100 + i + 1);
        for (const id of creatureIds) {
          expect(area.querySelector(`[data-object-id="${id}"], [data-grouped-ids~="${id}"]`)).not.toBeNull();
        }
        const landAnchors = Array.from(area.querySelectorAll("[data-grouped-ids]"))
          .filter(element => element.getAttribute("data-grouped-ids")!.split(" ").map(Number)
            .some(id => id >= seat * 100 + 21 && id <= seat * 100 + 30));
        const expectedLands = enabled
          ? [Array.from({ length: 5 }, (_, i) => seat * 100 + 21 + i),
            Array.from({ length: 5 }, (_, i) => seat * 100 + 26 + i)]
          : [Array.from({ length: 10 }, (_, i) => seat * 100 + 21 + i)];
        expect(landAnchors.map(element => element.getAttribute("data-grouped-ids")!.split(" ").map(Number))
          .sort((a, b) => a[0] - b[0])).toEqual(expectedLands);
        const landSurfaces = landAnchors.map(anchor => anchor.closest("[data-group-shell]")!);
        expect(landSurfaces).not.toContain(null);
        for (const surface of landSurfaces) {
          expect(within(surface as HTMLElement).getByText(enabled ? "×5" : "×10")).toBeInTheDocument();
        }
        await waitFor(() => {
          const imageCount = (src: string) => landSurfaces.reduce(
            (total, surface) => total + surface.querySelectorAll(`img[src="/${src}.jpg"]`).length, 0);
          expect(imageCount(enabled ? A : V)).toBe(1);
          expect(imageCount(B)).toBe(enabled ? 1 : 0);
        });
      }
    }
    for (const seat of seats) {
      const area = screen.getByTestId(`player-area-${seat}`);
      for (let member = 1; member <= 10; member++) {
        const id = seat * 100 + member;
        expect(area.querySelector(`[data-object-id="${id}"], [data-grouped-ids~="${id}"]`)).not.toBeNull();
      }
    }
    expect(useGameStore.getState().gameState).toBe(state);
    expect(useUiStore.getState().selectedAttackers).toEqual([2]);
  });
});

describe("GameBoard table wash under turn control (CR 723.5)", () => {
  // Player A has taken control of player B's turn (Mindslaver): the prompt
  // names B, the engine authorizes A to submit it.
  const controlled = () => buildGameState({
    turn_number: 4,
    active_player: 1,
    turn_decision_controller: 0,
    priority_player: 0,
    players: buildPlayers([{ id: 0, life: 20 }, { id: 1, life: 20 }]),
    seat_order: [0, 1],
    eliminated_players: [],
    waiting_for: buildPriorityWaitingFor({ data: { player: 1 } }),
    derived: { unique_authorized_submitter: 0 },
  });

  const lit = () => Array.from(document.querySelectorAll('[data-state-lit="true"]'))
    .map((element) => `${element.getAttribute("data-state-tone")}/${element.getAttribute("data-state-side")}`);

  function wash(seat: number): string[] {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
    useGameStore.setState({
      gameMode: "online",
      gameState: controlled(),
      waitingFor: buildPriorityWaitingFor({ data: { player: 1 } }),
      legalActionsByObject: {},
    });
    render(<GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />);
    act(() => {
      vi.advanceTimersByTime(3_000);
    });
    return lit();
  }

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    useGameStore.setState({ gameState: null, waitingFor: null, gameMode: null });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });

  it("lights the controller's side emerald and the controlled seat's side rose", () => {
    // Client A may submit the prompt; client B is only named by it.
    expect(wash(0)).toEqual(["emerald/bottom"]);
    cleanup();
    expect(wash(1)).toEqual(["rose/top"]);
  });
});

describe("GameBoard wash while Pass turn is armed", () => {
  // The engine's real envelopes for the viewer (seat 0): held for a response,
  // and a live request stopped without a reason.
  function arm(seats: number[], env: PassTurnEnvelope) {
    const view = env.viewerInteraction;
    const top = view.passTurnResponseTo ?? 1;
    const state = buildGameState({
      players: buildPlayers(seats),
      seat_order: seats,
      turn_number: 4,
      active_player: 0,
      priority_player: 0,
      waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
      stack: [buildStackEntry({ id: top, source_id: top, controller: 1 })],
      auto_pass: envelopeAutoPass(env),
    });
    useGameStore.setState({
      gameMode: "local",
      gameState: state,
      waitingFor: state.waiting_for,
      legalActionsByObject: {},
      viewerInteraction: view,
      autoPassRecommended: view.autoPassRecommended,
    });
  }

  function litTones() {
    return Array.from(document.querySelectorAll('[data-state-lit="true"]'),
      (element) => element.getAttribute("data-state-tone"));
  }

  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    resetPriorityPauseClock();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useUiStore.setState({ focusedOpponent: 1, blockerAssignments: new Map() });
  });

  afterEach(() => {
    cleanup();
    resetPriorityPauseClock();
    vi.useRealTimers();
    useGameStore.setState({ gameState: null, viewerInteraction: null, autoPassRecommended: false });
    useUiStore.setState(useUiStore.getInitialState());
  });

  it.each([[2], [4]])("%i seats: a held request lights the priority wash, not the amber auto-pass wash", (count) => {
    arm(Array.from({ length: count }, (_, i) => i), passTurnEnvelopes.heldOwnSeat);
    render(<GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />);

    act(() => { vi.advanceTimersByTime(3000); });

    expect(litTones()).toEqual(["emerald"]);
  });

  it.each([[2], [4]])("%i seats: the same request stopped without the engine's hold keeps the amber wash", (count) => {
    arm(Array.from({ length: count }, (_, i) => i), passTurnEnvelopes.plainOwnRequest);
    render(<GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />);

    act(() => { vi.advanceTimersByTime(3000); });

    expect(litTones()).toEqual(["amber"]);
  });
});
