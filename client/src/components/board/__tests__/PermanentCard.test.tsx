import { act, cleanup, fireEvent, isInaccessible, render, renderHook, screen, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject, GameState, Keyword, WaitingFor } from "../../../adapter/types.ts";
import type { GameEvent } from "../../../adapter/types.ts";
import { clearCardLandings } from "../../../animation/cardLanding.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import type {
  InteractionChoiceId,
  InteractionId,
  ViewerInteraction,
} from "../../../adapter/generated/interaction";
import { dispatchAction, dispatchActionWithOutcome, dispatchInteraction } from "../../../game/dispatch.ts";
import { MARKER_LIST_GRACE_MS } from "../../../game/unTouch.ts";
import { usePreviewDismiss } from "../../../hooks/usePreviewDismiss.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { DockedRailReserveContext } from "../../../hooks/useRailFootprintReserve.ts";
import { fanRoom } from "../heldOutsets.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPendingCast,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
  buildTargetSelectionProgress,
  buildTargetSelectionWaitingFor,
  buildTriggerTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { buildKeywordViews } from "../../../test/factories/keywordViews.ts";
import { seedBlockRooms, setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { AttachmentFan } from "../AttachmentFan.tsx";
import { BoardInteractionContext, useBoardInteractionState } from "../BoardInteractionContext.tsx";
import { GameBoard } from "../GameBoard.tsx";
import { PermanentCard } from "../PermanentCard.tsx";

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  dispatchInteraction: vi.fn(),
  reportActionError: vi.fn(),
}));

vi.mock("../../../components/animation/cardVfx/cardAnchors.ts", async () => {
  const actual = await vi.importActual<{ measureSurface: typeof import("../../../components/animation/cardVfx/cardAnchors.ts").measureSurface }>("../../../components/animation/cardVfx/cardAnchors.ts");
  return {
    ...actual,
    measureSurface: vi.fn((el: HTMLElement, origin: DOMRectReadOnly) => actual.measureSurface(el, origin)),
  };
});

const imageMock = vi.hoisted(() => ({ src: "/test.png" as string | null, isLoading: false, realCardImage: false }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({
    src: imageMock.src, isLoading: imageMock.isLoading, isRotated: false, isFlip: false, advanceFailedSource: vi.fn(),
  }),
  useCardBackImage: () => ({ src: "/card-back.png", isLoading: false, advanceFailedSource: vi.fn() }),
}));
vi.mock("../../card/CardImage.tsx", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../card/CardImage.tsx")>();
  return {
    CardImage: (props: React.ComponentProps<typeof actual.CardImage>) => imageMock.realCardImage ? (
      <actual.CardImage {...props} />
    ) : (
      <div
        aria-label={props.faceDown ? "Face-down card" : props.cardName}
        data-face-down={props.faceDown ? "true" : "false"}
        data-oracle-text={props.oracleText ?? ""}
        data-token-subtypes={props.tokenFilters?.subtypes?.join(",") ?? ""}
        style={{ height: "var(--card-h)", width: "var(--card-w)" }}
      />
    ),
  };
});


// GameBoard render dependencies for the board-path test below; none of these are
// exercised by the direct PermanentCard/AttachmentFan tests in this file.
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useLocalizedCardName: (name: string | null) => name,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("../OpponentSeatHeader.tsx", () => ({ OpponentSeatHeader: () => null }));
vi.mock("../ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../hand/OpponentHand.tsx", () => ({ OpponentHand: () => null }));
vi.mock("../../zone/ExilePile.tsx", () => ({ ExilePile: () => null }));
vi.mock("../../zone/GraveyardPile.tsx", () => ({ GraveyardPile: () => null }));
vi.mock("../../zone/LibraryPile.tsx", () => ({ LibraryPile: () => null }));

function makeObject(overrides: Partial<GameObject> = {}): GameObject {

  return buildGameObject({
    id: 1,
    card_id: 100,
    zone: "Battlefield",
    name: "Test Creature",
    power: 2,
    toughness: 2,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    mana_cost: { type: "Cost", shards: ["Green"], generic: 1 },
    color: ["Green"],
    base_power: 2,
    base_toughness: 2,
    base_color: ["Green"],
    entered_battlefield_turn: null,
    ...overrides,
  });
}

function makeState(): GameState {
  const host = makeObject({ id: 1, attachments: [2] });
  const equipment = makeObject({
    id: 2,
    card_id: 200,
    attached_to: { type: "Object", data: 1 },
    attachments: [3],
    name: "Test Equipment",
    power: null,
    toughness: null,
    base_power: null,
    base_toughness: null,
    card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    color: [],
    base_color: [],
  });
  const aura = makeObject({
    id: 3,
    card_id: 300,
    attached_to: { type: "Object", data: 2 },
    attachments: [],
    name: "Test Aura",
    power: null,
    toughness: null,
    base_power: null,
    base_toughness: null,
    card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    color: ["Blue"],
    base_color: ["Blue"],
  });

  return buildGameState({
    players: buildPlayers([0, 1]),
    objects: buildObjectMap(host, equipment, aura),
    battlefield: [1, 2, 3],
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
}

function affordanceHighlightClass(container: HTMLElement): string | undefined {
  return container.querySelector('[data-card-affordance-highlight="true"]')?.className;
}

function renderPermanent(
  validTargetObjectIds = new Set<number>(),
  selectableSacrificeObjectIds = new Set<number>(),
  boardChoiceObjectIds = new Set<number>(),
  activatableObjectIds = new Set<number>(),
  undoableTapObjectIds = new Set<number>(),
  manaTappableObjectIds = new Set<number>(),
  combat: { committedAttackerIds?: Set<number>; committedBlockerIds?: Set<number>; validAttackerIds?: Set<number>; incomingAttackerCounts?: Map<number, number> } = {},
  showActivationRings = true,
) {
  return render(
    <BoardInteractionContext.Provider
      value={{
        activatableObjectIds,
        blockableAttackerIds: new Set(),
        boardChoiceObjectIds,
        committedAttackerIds: combat.committedAttackerIds ?? new Set(),
        committedBlockerIds: combat.committedBlockerIds ?? new Set<number>(),
        incomingAttackerCounts: combat.incomingAttackerCounts ?? new Map(),
        manaTappableObjectIds,
        selectableSacrificeObjectIds,
        selectableManaCostCreatureIds: new Set(),
        showActivationRings,
        undoableTapObjectIds,
        validAttackerIds: combat.validAttackerIds ?? new Set(),
        validTargetObjectIds,
      }}
    >
      <PermanentCard objectId={1} />
    </BoardInteractionContext.Provider>,
  );
}

function renderPermanentWithCount(
  countBadge: React.ComponentProps<typeof PermanentCard>["countBadge"],
  boardOverrides: Partial<React.ContextType<typeof BoardInteractionContext>> = {},
) {
  function CountedPermanent() {
    const board = useBoardInteractionState();
    return (
      <BoardInteractionContext.Provider value={{ ...board, ...boardOverrides }}>
        <PermanentCard objectId={1} countBadge={countBadge} />
      </BoardInteractionContext.Provider>
    );
  }

  return render(<CountedPermanent />);
}

/**
 * The board path's EntryBlockingAttackerChoice fixture: attacker 1 is in the
 * prompt's valid_attackers list; permanent 4 is not.
 */
function entryBlockingAttackerState(): { gameState: GameState; waitingFor: WaitingFor } {
  const offered = makeObject({ id: 1, card_id: 101, name: "Soldier" });
  const unoffered = makeObject({
    id: 4,
    card_id: 104,
    name: "Thopter",
    color: ["Blue"],
    base_color: ["Blue"],
  });
  const waitingFor: WaitingFor = {
    type: "EntryBlockingAttackerChoice",
    data: { player: 0, object_id: 42, valid_attackers: [1] },
  };
  const gameState: GameState = {
    ...makeState(),
    objects: buildObjectMap(offered, unoffered),
    battlefield: [1, 4],
    waiting_for: waitingFor,
  };
  return { gameState, waitingFor };
}

/**
 * The engine's projection for host 1: `members` is everything it publishes as
 * attached to that host — its whole subtree — and `objectIds` the subset it also
 * published a one-step pick for. A member without a pick is the ordinary case:
 * the engine publishes picks per direct host and only for a child with exactly
 * one legal choice.
 */
function interactionForAttachedObjects(
  objectIds: number[],
  members: number[] = objectIds,
): ViewerInteraction {
  const interactionId = "attachment-interaction" as InteractionId;
  const choiceId = (objectId: number) => `attachment-${objectId}` as InteractionChoiceId;
  const submission = (objectId: number) => ({
    interactionId,
    response: { type: "choose" as const, data: { choiceId: choiceId(objectId) } },
  });
  return {
    waitingForKind: { simultaneous: null, terminal: false, code: "choose" },
    authorizedSubmitters: [0],
    canSubmit: true,
    autoPassRecommended: false,
    opportunities: [{
      interactionId,
      response: {
        type: "exactChoices",
        data: {
          choices: objectIds.map((objectId) => ({
            id: choiceId(objectId),
            status: { type: "available" },
            surfaces: [],
          })),
        },
      },
      surfaces: [],
      progress: { selected: 0, minimum: 1, maximum: 1, aggregate: null, confirmable: false },
    }],
    attachmentFans: {
      1: {
        hostId: 1,
        children: objectIds.map((objectId) => ({ objectId, submission: submission(objectId) })),
      },
    },
    attachmentViews: members.length === 0 ? {} : {
      1: {
        hostId: 1,
        cards: members.map((objectId) => ({
          objectId,
          submission: objectIds.includes(objectId) ? submission(objectId) : null,
        })),
      },
    },
    availability: { type: "inputRequired" },
  } as ViewerInteraction;
}

function interactionForAttachedObject(objectId: number): ViewerInteraction {
  return interactionForAttachedObjects([objectId]);
}

/**
 * A projection that publishes membership and no pick at all — what the engine
 * sends whenever nothing about these cards is currently choosable, which is most
 * of the time. The badge and the fan read it either way.
 */
function membershipOnly(members: number[]): ViewerInteraction {
  return interactionForAttachedObjects([], members);
}

/**
 * The reported board: Slumbering Keepguard (`{2}{W}`: pump) enchanted by Cooped
 * Up (`{2}{W}`: Exile enchanted creature). Cooped Up is deliberate — its
 * ability is legitimately activatable FROM THE BATTLEFIELD, so the Aura being a
 * live choice is CORRECT and the host's unreachability needs no engine defect
 * to reproduce.
 */
function keepguardUnderCoopedUp(): GameState {
  const keepguard = makeObject({
    id: 1,
    name: "Slumbering Keepguard",
    attachments: [2],
    power: 3,
    toughness: 3,
    base_power: 3,
    base_toughness: 3,
  });
  const coopedUp = makeObject({
    id: 2,
    card_id: 200,
    attached_to: { type: "Object", data: 1 },
    attachments: [],
    name: "Cooped Up",
    power: null,
    toughness: null,
    base_power: null,
    base_toughness: null,
    card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    color: ["White"],
    base_color: ["White"],
  });

  return buildGameState({
    players: buildPlayers([0, 1]),
    objects: buildObjectMap(keepguard, coopedUp),
    battlefield: [1, 2],
    exile: [],
    stack: [],
    waiting_for: buildPriorityWaitingFor(),
  });
}

describe("PermanentCard", () => {
  beforeEach(() => {
    window.matchMedia = ((query: string) => ({
      matches: query === "(hover: hover)" || query === "(any-hover: hover)",
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })) as unknown as typeof window.matchMedia;
    const gameState = makeState();
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
      // Reset alongside the rest of the engine-published state: without this the
      // rows that publish an attachment fan leak it into every later row, so the
      // suite only passed because they happened to be declared last. Membership
      // itself is always published — object 2 hangs on the host and object 3 on
      // object 2 — because the fan and the badge now read it from here.
      viewerInteraction: membershipOnly([2, 3]),
      pendingUndoId: null,
    });
    useUiStore.setState({
      selectedObjectId: null,
      hoveredObjectId: null,
      inspectedObjectId: null,
      combatMode: null,
      pendingBlocker: null,
      selectedAttackers: [],
      blockerAssignments: new Map(),
      blockOffer: null,
      combatClickHandler: null,
      selectedCardIds: [],
      pendingAbilityChoice: null,
    });
    usePreferencesStore.setState({
      battlefieldCardDisplay: "full_card",
      showKeywordStrip: false,
      tapRotation: "classic",
    });
    vi.mocked(dispatchAction).mockClear();
    vi.mocked(dispatchInteraction).mockResolvedValue({ status: "applied" });
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("badges a face-up card-art token copy as a token", () => {
    const gameState = makeState();
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Card";
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.getByTitle("Token copy of a real card")).toHaveTextContent("Token");
    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
  });

  it.each([
    { countBadge: undefined, row: "top-1" },
    { countBadge: "fan", row: "top-7" },
    { countBadge: { kind: "pile", value: 5 }, row: "top-7" },
  ] as const)("puts the token copy in $row with count $countBadge", ({ countBadge, row }) => {
    const gameState = makeState();
    Object.assign(gameState.objects[1], { is_token: true, display_source: "Card" });
    gameState.derived = buildKeywordViews({ 1: [{ keyword: "Flying", origin: { kind: "printed" } }] });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    usePreferencesStore.setState({ showKeywordStrip: true });

    renderPermanentWithCount(countBadge);

    const label = screen.getByTitle("Token copy of a real card");
    expect(label).toHaveClass(row);
    expect(label).not.toHaveClass(row === "top-1" ? "top-7" : "top-1");
  });

  it("does not badge an ordinary generic token as a card-art token copy", () => {
    const gameState = makeState();
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Token";
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.queryByText("Token")).not.toBeInTheDocument();
    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
  });

  it("gives the token badge precedence when a card-art token is also engine-classified as copied", () => {
    const gameState = makeState();
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Card";
    gameState.derived = { copied_permanents: [1] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.getByTitle("Token copy of a real card")).toHaveTextContent("Token");
    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
  });

  // Issue #5932: a Phantasmal Image copying a Reveillark rendered identically to
  // the real one. The engine classifies its Layer 1a copy effect in
  // `copied_permanents`; the board distinguishes this nontoken case from a token.
  it("badges a face-up nontoken permanent under a copy effect as a copy", () => {
    const gameState = makeState();
    gameState.derived = { copied_permanents: [1] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.getByTitle("Nontoken permanent copying another card")).toHaveTextContent("Copy");
    expect(screen.queryByText("Token")).not.toBeInTheDocument();
  });

  it("shows neither provenance badge on an ordinary permanent", () => {
    const gameState = makeState();
    gameState.derived = { copied_permanents: [] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
    expect(screen.queryByText("Token")).not.toBeInTheDocument();
  });

  it("shows the engine-authored temporary can't-be-blocked state once, as a status pill naming its public source", () => {
    const gameState = makeState();
    gameState.derived = { battlefield_statuses: { 1: [{ kind: "cant_be_blocked", source_name: "Rogue's Passage" }] } };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    // Precondition: the pill is there. The old corner badge (aria-label "Can't be blocked") is not.
    const pill = screen.getByRole("button", { name: "Statuses of Test Creature" });
    expect(pill).toHaveTextContent("Can't be blocked");
    expect(screen.queryAllByLabelText("Can't be blocked")).toHaveLength(0);
    fireEvent.click(pill);
    expect(screen.getByRole("dialog")).toHaveTextContent("Can't be blocked");
    expect(screen.getByRole("dialog")).toHaveTextContent("(from Rogue's Passage)");
  });

  it("shows the engine-authored permanent can't-be-blocked state as a pill without temporary attribution", () => {
    const gameState = makeState();
    gameState.derived = { battlefield_statuses: { 1: [{ kind: "cant_be_blocked" }] } };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    const pill = screen.getByRole("button", { name: "Statuses of Test Creature" });
    expect(pill).toHaveTextContent("Can't be blocked");
    expect(screen.queryAllByLabelText("Can't be blocked")).toHaveLength(0);
    fireEvent.click(pill);
    expect(screen.getByRole("dialog")).not.toHaveTextContent("(from");
  });

  it("shows the temporary can't-be-blocked pill on a face-down recipient without source attribution", () => {
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.derived = { battlefield_statuses: { 1: [{ kind: "cant_be_blocked" }] } };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    const trigger = screen.getByRole("button", { name: "Statuses of Face-down card" });
    expect(trigger).toHaveTextContent("Can't be blocked");
    expect(screen.queryAllByLabelText("Can't be blocked")).toHaveLength(0);
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog")).toHaveTextContent("Can't be blocked");
    expect(screen.getByRole("dialog")).not.toHaveTextContent("(from");
  });

  for (const display of ["full_card", "art_crop"] as const) {
    it(`labels the Class level pill and keeps its fallback numeral aria-hidden, with no bookmark (${display})`, () => {
      usePreferencesStore.setState({ battlefieldCardDisplay: display });
      const gameState = makeState();
      gameState.derived = { battlefield_statuses: { 1: [{ kind: "class_level", level: 2 }] } };
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

      const { container } = renderPermanent();

      const trigger = screen.getByRole("button", { name: "Statuses of Test Creature" });
      const label = within(trigger).getByText("Class level 2", { selector: ".permanent-status-label" });
      expect(isInaccessible(label)).toBe(false);
      const numeral = screen.getByText("II");
      expect(numeral.closest(".permanent-status-level")).toBe(label.parentElement);
      expect(numeral).toHaveAttribute("aria-hidden", "true");
      expect(container.querySelector(".clip-bookmark")).toBeNull();
    });
  }

  it("renders no Class level numeral for a fan with mixed levels", () => {
    const gameState = makeState();
    gameState.derived = { battlefield_statuses: {
      1: [{ kind: "class_level", level: 2 }], 4: [{ kind: "class_level", level: 3 }],
    } };
    gameState.objects[4] = makeObject({ id: 4 });
    gameState.battlefield.push(4);
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    render(<PermanentCard objectId={1} countBadge="fan" statusMemberIds={[1, 4]} />);

    expect(screen.getByRole("button", { name: "Statuses of Test Creature" })).toHaveTextContent(/^Class level$/);
    expect(screen.queryByText(/^(II|III)$/)).not.toBeInTheDocument();
  });

  it("does not render a temporary can't-be-blocked badge without an engine marker", () => {
    const gameState = makeState();
    gameState.derived = {};
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.getByLabelText("Test Creature")).toBeInTheDocument();
    expect(screen.queryByLabelText("Can't be blocked")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Statuses of Test Creature" })).not.toBeInTheDocument();
  });

  it("shows neither provenance badge on a face-down token classified as copied (CR 708.2)", () => {
    // A face-down permanent has only the characteristics its face-down rules
    // grant, so surfacing either provenance would leak what it really is.
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Card";
    gameState.derived = { copied_permanents: [1] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
    expect(screen.queryByText("Token")).not.toBeInTheDocument();
  });

  it("shows neither provenance badge on a face-down nontoken classified as copied (CR 708.2)", () => {
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.objects[1].is_token = false;
    gameState.derived = { copied_permanents: [1] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
    expect(screen.queryByText("Token")).not.toBeInTheDocument();
  });

  it("marks a creature that may attack with a dashed orange outline", () => {
    const waitingFor: WaitingFor = { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [1] } };
    useGameStore.setState({ gameState: { ...makeState(), waiting_for: waitingFor }, waitingFor });
    useUiStore.setState({ combatMode: "attackers" });

    const { container } = renderPermanent(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { validAttackerIds: new Set([1]) },
    );

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("outline-dashed");
    expect(highlight).toContain("outline-orange-400");
    // Dashed is the "you could pick this" form; only a committed/selected
    // attacker earns the solid ring.
    expect(highlight).not.toContain("ring-orange-400");
  });

  it("leaves an eligible attacker unmarked outside the declare-attackers step", () => {
    useUiStore.setState({ combatMode: null });

    const { container } = renderPermanent(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { validAttackerIds: new Set([1]) },
    );

    expect(affordanceHighlightClass(container)).toBeUndefined();
  });

  it("marks a creature that may block with a dashed sky outline", () => {
    const waitingFor: WaitingFor = { type: "DeclareBlockers", data: {
      player: 0, valid_blocker_ids: [1], valid_block_targets: { 1: [10] },
    } };
    const gameState = { ...makeState(), waiting_for: waitingFor };
    useGameStore.setState({ gameState, waitingFor });
    useUiStore.setState({ combatMode: "blockers" });
    seedBlockRooms({ 1: [1] });

    const { container } = renderPermanent();

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("outline-dashed");
    expect(highlight).toContain("outline-sky-400");
    expect(highlight).not.toContain("ring-sky-400");
  });

  it("drops the blocker outline while an undo is pending and restores it with a live offer", () => {
    const waitingFor: WaitingFor = { type: "DeclareBlockers", data: {
      player: 0, valid_blocker_ids: [1], valid_block_targets: { 1: [10] },
    } };
    const gameState = { ...makeState(), waiting_for: waitingFor };
    useGameStore.setState({ gameState, waitingFor });
    useUiStore.setState({ combatMode: "blockers" });
    seedBlockRooms({ 1: [1] });

    const { container } = renderPermanent();
    expect(affordanceHighlightClass(container)).toContain("outline-sky-400");

    act(() => useGameStore.setState({ pendingUndoId: 7 }));
    expect(affordanceHighlightClass(container)).toBeUndefined();

    act(() => useGameStore.setState({ pendingUndoId: null }));
    expect(affordanceHighlightClass(container)).toContain("outline-sky-400");
  });

  it("keeps a solid sky ring on the blocker awaiting its assignment", () => {
    const waitingFor: WaitingFor = { type: "DeclareBlockers", data: {
      player: 0, valid_blocker_ids: [1], valid_block_targets: { 1: [10] },
    } };
    const gameState = { ...makeState(), waiting_for: waitingFor };
    useGameStore.setState({ gameState, waitingFor });
    useUiStore.setState({ combatMode: "blockers", pendingBlocker: 1 });

    const { container } = renderPermanent();

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-sky-400");
    expect(highlight).not.toContain("outline-sky-400");
  });

  it("keeps a solid sky ring on a committed blocker after the selection is cleared", () => {
    // GameBoard derives committed blockers from the engine's combat, which
    // outlives the UI's own assignment map (cleared when blockers are
    // submitted), so a submitted blocker keeps its mark.
    useUiStore.setState({
      combatMode: null,
      pendingBlocker: null,
      blockerAssignments: new Map(),
    });

    const { container } = renderPermanent(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { committedBlockerIds: new Set([1]) },
    );

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-sky-400");
    expect(highlight).not.toContain("outline-sky-400");
  });

  it("identifies a valid target by its outline alone, without a Target label", () => {
    const { container } = renderPermanent(new Set([1]));

    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    expect(screen.queryByText("Target")).not.toBeInTheDocument();
  });

  it("renders neither a target outline nor a Target label on a non-target", () => {
    const { container } = renderPermanent();

    expect(affordanceHighlightClass(container)).toBeUndefined();
    expect(screen.queryByText("Target")).not.toBeInTheDocument();
  });

  it("keeps the token badge on a card-art token copy while it is a valid target", () => {
    const gameState = makeState();
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Card";
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent(new Set([1]));

    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    expect(screen.getByTitle("Token copy of a real card")).toHaveTextContent("Token");
  });

  it("keeps the copy badge on a nontoken copy while it is a valid target", () => {
    const gameState = makeState();
    gameState.derived = { copied_permanents: [1] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent(new Set([1]));

    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    expect(screen.getByTitle("Nontoken permanent copying another card")).toHaveTextContent("Copy");
  });

  it("shows neither provenance badge on a face-down valid target classified as copied (CR 708.2)", () => {
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.derived = { copied_permanents: [1] };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent(new Set([1]));

    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
    expect(screen.queryByText("Token")).not.toBeInTheDocument();
  });

  it("does not badge a generic token that is a valid target", () => {
    const gameState = makeState();
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Token";
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent(new Set([1]));

    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    expect(screen.queryByText("Token")).not.toBeInTheDocument();
    expect(screen.queryByText("Copy")).not.toBeInTheDocument();
  });

  it("keeps the token badge on an attacked token copy that is a valid target", () => {
    const gameState = makeState();
    gameState.objects[1].is_token = true;
    gameState.objects[1].display_source = "Card";
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent(
      new Set([1]),
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { incomingAttackerCounts: new Map([[1, 1]]) },
    );

    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    expect(screen.getByTitle("Attacked by 1 creature")).toBeInTheDocument();
    expect(screen.getByTitle("Token copy of a real card")).toHaveTextContent("Token");
  });

  it("outlines a committed attacker that is a valid target in lime", () => {
    const { container } = renderPermanent(
      new Set([1]),
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { committedAttackerIds: new Set([1]) },
    );

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-lime-300");
    expect(highlight).not.toContain("ring-orange-400");
  });

  it("keeps the attack ring on a committed attacker that is not a valid target", () => {
    const { container } = renderPermanent(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { committedAttackerIds: new Set([1]) },
    );

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-orange-400");
    expect(highlight).not.toContain("ring-lime-300");
  });

  it("outlines an attacked planeswalker that is a valid target in lime", () => {
    const gameState = makeState();
    Object.assign(gameState.objects[1], {
      name: "Test Planeswalker",
      card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: [] },
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent(
      new Set([1]),
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { incomingAttackerCounts: new Map([[1, 1]]) },
    );

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-lime-300");
    expect(highlight).not.toContain("ring-red-500");
    expect(screen.getByTitle("Attacked by 1 creature")).toBeInTheDocument();
  });

  describe("attacked permanent sword", () => {
    const countBadge = { kind: "row-total", value: 999 } as const;
    const incomingAttackerCounts = new Map([[1, 1]]);

    beforeEach(() => {
      const gameState = makeState();
      gameState.objects[1] = makeObject({
        name: "Test Planeswalker",
        card_types: { supertypes: [], core_types: ["Planeswalker"], subtypes: [] },
        power: null,
        toughness: null,
        loyalty: 4,
      });
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });

    it.each([false, true])("keeps the sword inside the attacked card and offsets it only when counted (%s)", (counted) => {
      const { container } = renderPermanentWithCount(counted ? countBadge : undefined, { incomingAttackerCounts });

      const sword = screen.getByTitle("Attacked by 1 creature");
      expect(container.querySelector('[data-permanent-card="1"]')).toContainElement(sword);
      expect(sword).toHaveClass("left-1", "top-1");
      expect(sword.style.zoom).toBe("var(--screen-scale)");
      expect(sword.style.left).toBe(counted ? "var(--permanent-count-sword-left)" : "");
    });

    it("dispatches ChooseTarget for the counted card when the sword receives a click", () => {
      renderPermanentWithCount(countBadge, { incomingAttackerCounts, validTargetObjectIds: new Set([1]) });

      fireEvent.click(screen.getByTitle("Attacked by 1 creature"));

      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({
        type: "ChooseTarget",
        data: { target: { Object: 1 } },
      });
    });
  });

  it("keeps the under-attack ring on an attacked permanent that is not a valid target", () => {
    const { container } = renderPermanent(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      { incomingAttackerCounts: new Map([[1, 1]]) },
    );

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-red-500");
    expect(highlight).not.toContain("ring-lime-300");
  });

  it("renders only the engine-classified battlefield keyword badges", () => {
    const gameState = makeState();
    gameState.objects[1].keywords = ["Flying", "Ravenous", "Evoke"];
    gameState.derived = buildKeywordViews({ 1: [{ keyword: "Flying", origin: { kind: "printed" } }] });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    usePreferencesStore.setState({ showKeywordStrip: true });

    renderPermanent();

    const trigger = screen.getByRole("button", { name: "Keywords of Test Creature" });
    fireEvent.click(trigger);
    const panel = within(screen.getByRole("dialog"));
    expect(panel.getByText("Flying")).toBeVisible();
    expect(panel.queryByText("Ravenous")).not.toBeInTheDocument();
    expect(panel.queryByText("Evoke")).not.toBeInTheDocument();
  });

  // CR 708.2 + CR 708.2a: a face-down permanent carries none of the hidden
  // card's own abilities, so a keyword the engine still reports for it was granted from
  // outside (Killer's Mask equipped to the creature it manifested) and is public —
  // the blocker prompt already announces it. The strip must render.
  it("renders granted keyword badges on a face-down permanent", () => {
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.objects[1].keywords = [];
    gameState.derived = buildKeywordViews({
      1: [{ keyword: "Menace", origin: { kind: "granted", source_name: "Killer's Mask" } }],
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    usePreferencesStore.setState({ showKeywordStrip: true });

    renderPermanent();

    fireEvent.click(screen.getByRole("button", { name: "Keywords of Face-down card" }));
    const row = within(screen.getByRole("dialog")).getByRole("listitem");
    expect(row).toHaveTextContent("MenaceGranted(from Killer's Mask)");
  });

  it("shows ward {2} without a printed origin on the creature cloaked by Cryptic Coat", () => {
    const ward: Keyword = { Ward: { type: "Mana", data: { type: "Cost", generic: 2, shards: [] } } };
    const creature = makeObject({ name: "", face_down: true, face_down_cause: "Cloak", keywords: [ward], base_keywords: [ward] });
    const gameState = buildGameState({
      objects: buildObjectMap(creature),
      battlefield: [creature.id],
      derived: buildKeywordViews({ [creature.id]: [{ keyword: ward, origin: { kind: "cloaked" } }] }),
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    usePreferencesStore.setState({ showKeywordStrip: true });
    renderPermanent();

    const name = "Keywords of Face-down card";
    fireEvent.click(screen.getByRole("button", { name }));
    const row = within(screen.getByRole("dialog", { name })).getByRole("listitem");
    expect(within(row).getByText("Ward {2}", { exact: true })).toBeVisible();
    expect(within(row).getByText("(from being cloaked)")).toBeVisible();
    expect(within(row).queryByText(/^(Printed|Granted)$/)).not.toBeInTheDocument();
  });

  it("names both marker controls and dialogs for each permanent without exposing a face-down name", () => {
    const visible = gameObjectFactory.creature(4, 4).onBattlefield().named("Serra Angel").withId(1)
      .params({ base_keywords: ["Flying", "Vigilance"], keywords: ["Flying", "Vigilance", "Menace"] }).build();
    const secret = makeObject({ id: 2, name: "Grizzly Bears", face_down: true, keywords: ["Menace"] });
    const gameState = buildGameState({
      objects: buildObjectMap(visible, secret),
      battlefield: [1, 2],
      derived: {
        ...buildKeywordViews({
          1: [
            { keyword: "Flying", origin: { kind: "printed" } },
            { keyword: "Vigilance", origin: { kind: "printed" } },
            { keyword: "Menace", origin: { kind: "granted" } },
          ],
          2: [{ keyword: "Menace", origin: { kind: "granted", source_name: "Killer's Mask" } }],
        }),
        battlefield_statuses: { 1: [{ kind: "suspected" }], 2: [{ kind: "goaded", players: [0] }] },
      },
    });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    usePreferencesStore.setState({ showKeywordStrip: true });
    render(<><PermanentCard objectId={1} /><PermanentCard objectId={2} /></>);

    for (const heading of ["Keywords", "Statuses"]) {
      for (const cardName of ["Serra Angel", "Face-down card"]) {
        const name = `${heading} of ${cardName}`;
        fireEvent.click(screen.getByRole("button", { name }));
        const panel = screen.getByRole("dialog", { name });
        expect(panel).toBeVisible();
        expect(screen.getByText(heading, { exact: true })).toBeVisible();
        expect(document.body.innerHTML).not.toContain(secret.name);
        fireEvent.click(screen.getByRole("button", { name: "Close" }));
      }
    }
  });

  // CR 733.2a / CR 701.34a: an accepted counter-growth ∞ loop (Kilo proliferate → Pentad
  // charge) annotates the pumped row in `derived.counter_display`; the pill renders ∞
  // instead of the (still-finite) real count. Matched pair — the ONLY difference between the
  // two cases is the row's `magnitude`, so it is the discriminator.
  it("renders ∞ on a counter the engine marks as unbounded", () => {
    const gameState = makeState();
    gameState.objects[1].counters = { charge: 4 };
    gameState.derived = {
      counter_display: { 1: { pills: [{ counter: "charge", count: 4, magnitude: "Unbounded" }] } },
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.textContent).toContain("∞");
    expect(container.textContent).not.toContain("x4");
  });

  it("renders the finite ×N count when the counter is not marked unbounded", () => {
    const gameState = makeState();
    gameState.objects[1].counters = { charge: 4 };
    // `magnitude` omitted exactly as the engine omits the serde default.
    gameState.derived = { counter_display: { 1: { pills: [{ counter: "charge", count: 4 }] } } };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.textContent).toContain("x4");
    expect(container.textContent).not.toContain("∞");
  });

  // THE NO-FALLBACK MATCHED PAIR. `counter_display` is the SINGLE authority: an object carrying
  // real counters with no projection entry renders NO pill. This is the only test that catches a
  // render site re-introducing `Object.entries(obj.counters)`, and it is worthless without its
  // positive twin — alone it would also pass on a component that rendered nothing at all.
  it("renders no pill for an object with counters but no projection entry", () => {
    const gameState = makeState();
    gameState.objects[1].counters = { charge: 4 };
    gameState.derived = {}; // a frame that arrived without `derived.counter_display`
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.textContent).not.toContain("x4");
    expect(container.textContent).not.toContain("∞");
  });

  it("renders the pill for that SAME object once the projection carries it", () => {
    const gameState = makeState();
    gameState.objects[1].counters = { charge: 4 };
    gameState.derived = { counter_display: { 1: { pills: [{ counter: "charge", count: 4 }] } } };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.textContent).toContain("x4");
  });

  // THE `0 -> 1` ROW, at the render layer. The engine registers a pumped pair while the
  // object carries NONE of that counter, so the row's `count` is 0 and there is no entry in
  // `obj.counters` to join back to. Before the channel published rows, this pill could not be
  // drawn at all — the display had nothing to hang `∞` on.
  //
  // DISCRIMINATOR: the finite `burden` pill in the SAME frame proves the component did not
  // simply start rendering `∞` for everything, and it is a positive reach-guard for the
  // negative assertion below — without it, "no x0" would pass on a card that rendered no
  // pills whatsoever.
  it("renders ∞ for a marked counter the object does not yet carry (count 0)", () => {
    const gameState = makeState();
    gameState.objects[1].counters = { burden: 2 };
    gameState.derived = {
      counter_display: {
        1: {
          pills: [
            { counter: "charge", count: 0, magnitude: "Unbounded" },
            { counter: "burden", count: 2 },
          ],
        },
      },
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.textContent).toContain("∞");
    expect(container.textContent).toContain("x2");
    expect(container.textContent).not.toContain("x0");
  });

  // CR 306.5c: a planeswalker's loyalty IS its loyalty-counter count, so the engine routes that
  // row to `loyalty` rather than to `pills` and an `Unbounded` one means the TOTAL is unbounded.
  // The partition is engine-side now, so there is no ∞ pill beside a stale numeric badge.
  it("renders ∞ on the loyalty TOTAL badge when the engine marks a loyalty row", () => {
    const gameState = makeState();
    gameState.objects[1].loyalty = 4;
    gameState.objects[1].counters = { loyalty: 4 };
    gameState.derived = {
      counter_display: { 1: { loyalty: { counter: "loyalty", count: 4, magnitude: "Unbounded" } } },
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();
    const badge = container.querySelector('[data-loyalty-badge="total"]') as HTMLElement;

    expect(badge).toBeInTheDocument();
    expect(badge.textContent).toContain("∞");
    expect(badge.textContent).not.toContain("4");
    // The DOM attribute stays truthful — selectors keep working.
    expect(badge.getAttribute("data-loyalty-value")).toBe("4");
  });

  it("renders the finite loyalty total when no loyalty row is marked", () => {
    const gameState = makeState();
    gameState.objects[1].loyalty = 4;
    gameState.objects[1].counters = { loyalty: 4 };
    gameState.derived = {
      counter_display: { 1: { loyalty: { counter: "loyalty", count: 4 } } },
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();
    const badge = container.querySelector('[data-loyalty-badge="total"]') as HTMLElement;

    expect(badge).toBeInTheDocument();
    expect(badge.textContent).toContain("4");
    expect(badge.textContent).not.toContain("∞");
  });

  it("lifts the permanent tree above siblings while keeping attachments behind the host", () => {
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
    const attachment = container.querySelector('[data-object-id="2"]') as HTMLElement;
    const attachmentLayer = attachment.parentElement as HTMLElement;
    const nestedAttachment = container.querySelector('[data-object-id="3"]') as HTMLElement;
    const nestedAttachmentLayer = nestedAttachment.parentElement as HTMLElement;

    expect(host.style.zIndex).toBe("");
    expect(attachmentLayer.style.zIndex).toBe("5");
    expect(nestedAttachmentLayer.style.zIndex).toBe("5");

    fireEvent.pointerEnter(host, { pointerType: "mouse" });

    expect(host.style.zIndex).toBe("80");
    expect(attachmentLayer.style.zIndex).toBe("5");
    expect(nestedAttachmentLayer.style.zIndex).toBe("5");
  });

  it("keeps the attachment tree lifted while a nested attachment is hovered", () => {
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
    const nestedAttachment = container.querySelector('[data-object-id="3"]') as HTMLElement;

    fireEvent.pointerEnter(nestedAttachment, { pointerType: "mouse" });

    expect(host.style.zIndex).toBe("80");
  });

  describe("Un-card touch (Vile Bile)", () => {
    const touchOf = (objectId: number, incarnation = 0): GameAction => ({
      type: "UnAction",
      data: { action: { type: "TouchObject", data: { target: { object_id: objectId, incarnation } } } },
    });
    const touchAction = touchOf(1);
    const touches = () =>
      vi.mocked(dispatchActionWithOutcome).mock.calls.filter(([action]) => action.type === "UnAction");

    function setUnActions(
      enabledPlayers: number[],
      touchable: (number | { object_id: number; incarnation: number })[],
    ) {
      const gameState = makeState();
      gameState.un_actions = {
        enabled_players: enabledPlayers,
        touchable: touchable.map((t) => (typeof t === "number" ? { object_id: t, incarnation: 0 } : t)),
      };
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    }

    /** jsdom has no layout: the captured-pointer hit-test reads whatever is "under" it. */
    function stubElementFromPoint(under: () => Element) {
      Object.defineProperty(document, "elementFromPoint", { value: vi.fn(under), configurable: true });
    }

    /** A real mouse moving onto `target`: the browser sends the crossing, then the move, at a new screen point. */
    let screenX = 0;
    function mouseOnto(target: Element, init: { clientX?: number; clientY?: number } = {}) {
      const event = { pointerId: 1, pointerType: "mouse", screenX: (screenX += 1), screenY: 300, ...init };
      fireEvent.pointerOver(target, event);
      fireEvent.pointerMove(target, { ...event, buttons: 0 });
    }

    let elsewhere: HTMLElement;

    beforeEach(() => {
      vi.mocked(dispatchActionWithOutcome).mockClear();
      vi.mocked(dispatchActionWithOutcome).mockResolvedValue({ status: "applied" });
      elsewhere = document.createElement("div");
      document.body.appendChild(elsewhere);
    });

    afterEach(() => {
      // Remove the own property so `document` falls back to jsdom's prototype.
      delete (document as { elementFromPoint?: unknown }).elementFromPoint;
      elsewhere.remove();
    });

    it("reports one touch per pointer entry on an engine-listed touchable object", () => {
      setUnActions([0], [1]);
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

      mouseOnto(host);
      mouseOnto(host.firstElementChild ?? host);
      mouseOnto(elsewhere);
      mouseOnto(host);

      expect(touches()).toEqual([[touchAction], [touchAction]]);
    });

    it("counts a finger on a touchscreen as a touch", () => {
      setUnActions([0], [1]);
      const { container } = renderPermanent();
      fireEvent.pointerOver(container.querySelector('[data-object-id="1"]') as HTMLElement, {
        pointerId: 1,
        pointerType: "touch",
      });
      expect(touches()).toEqual([[touchAction]]);
    });

    it("counts a pointer that left the window and came back as a new touch", () => {
      setUnActions([0], [1]);
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

      // It comes back at the very point it left from.
      const point = { pointerId: 1, pointerType: "mouse", screenX: 200, screenY: 300 };
      fireEvent.pointerOver(host, point);
      fireEvent.pointerMove(host, point);
      fireEvent.pointerOut(host, { ...point, relatedTarget: null });
      fireEvent.pointerOver(host, point);
      fireEvent.pointerMove(host, point);

      expect(touches()).toEqual([[touchAction], [touchAction]]);
    });

    it("reports a pressed pointer captured elsewhere when it slides onto the card", () => {
      setUnActions([0], [1]);
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
      let under: Element = elsewhere;
      stubElementFromPoint(() => under);

      // The pointer went down elsewhere (a long press on another card captures
      // it), so this card sees no crossing of its own; only document moves.
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toEqual([]);
      under = host.firstElementChild ?? host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toEqual([[touchAction]]);

      // A crossing onto the same card for the same contact is the same entry.
      fireEvent.pointerOver(host, { pointerId: 5, pointerType: "touch" });
      expect(touches()).toHaveLength(1);

      // Sliding off and back on is a second touch; so is a fresh contact
      // after the finger lifts.
      under = elsewhere;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      under = host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toHaveLength(2);
      fireEvent.pointerUp(document, { pointerId: 5, pointerType: "touch" });
      fireEvent.pointerOver(host, { pointerId: 5, pointerType: "touch" });
      expect(touches()).toEqual([[touchAction], [touchAction], [touchAction]]);

      // A hovering mouse (zero buttons) sliding onto the card also touches.
      under = elsewhere;
      fireEvent.pointerMove(document, { pointerId: 6, buttons: 0, pointerType: "mouse", screenX: 500 });
      expect(touches()).toHaveLength(3);
      under = host;
      fireEvent.pointerMove(document, { pointerId: 6, buttons: 0, pointerType: "mouse", screenX: 200 });
      expect(touches()).toHaveLength(4);
    });

    it("never touches the host through its attachment's exposed edge, on either pointer route", () => {
      // Vile Bile (1) is touchable; the Aura hanging on it (2) is not.
      setUnActions([0], [1]);
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
      const attachment = container.querySelector('[data-object-id="2"]') as HTMLElement;
      expect(host.contains(attachment)).toBe(true);

      // An uncaptured pointer crossing onto the attachment's edge, then the host.
      mouseOnto(attachment.firstElementChild ?? attachment);
      expect(touches()).toEqual([]);
      mouseOnto(host);
      expect(touches()).toEqual([[touchAction]]);

      // A captured pointer hit-tested onto the attachment's edge, then the host.
      let under: Element = attachment.firstElementChild ?? attachment;
      stubElementFromPoint(() => under);
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toHaveLength(1);
      under = host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toEqual([[touchAction], [touchAction]]);
    });

    it("never touches the host through its collapsed attachment control, on either pointer route", () => {
      // Vile Bile (1) is touchable; it has two attachments ([2, 4]) so the
      // collapsed `+1` attachment button is rendered.
      const gameState = makeState();
      gameState.objects[1].attachments = [2, 4];
      gameState.objects[4] = makeObject({
        id: 4,
        card_id: 400,
        attached_to: { type: "Object", data: 1 },
        attachments: [],
        name: "Second Attachment",
        power: null,
        toughness: null,
        base_power: null,
        base_toughness: null,
        card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
        color: ["Green"],
        base_color: ["Green"],
      });
      gameState.battlefield = [1, 2, 3, 4];
      gameState.un_actions = { enabled_players: [0], touchable: [{ object_id: 1, incarnation: 0 }] };
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
      const button = screen.getByRole("button", { name: "Show 1 hidden attached card" });
      expect(host.contains(button)).toBe(true);

      // Route 1: an uncaptured pointer crossing onto the collapsed button, then the host face.
      mouseOnto(button);
      expect(touches()).toEqual([]);
      mouseOnto(host);
      expect(touches()).toEqual([[touchAction]]);

      // Moving back to the control sends zero new touches; re-entering the host face touches again.
      mouseOnto(button);
      expect(touches()).toHaveLength(1);
      mouseOnto(host);
      expect(touches()).toEqual([[touchAction], [touchAction]]);

      // Route 2: a captured pointer hit-tested onto the collapsed button, then the host face.
      let under: Element = button;
      stubElementFromPoint(() => under);
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toHaveLength(2);
      under = host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toEqual([[touchAction], [touchAction], [touchAction]]);

      // Moving back to the control on the captured route sends zero new touches; re-entering touches.
      under = button;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toHaveLength(3);
      under = host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      expect(touches()).toEqual([[touchAction], [touchAction], [touchAction], [touchAction]]);
    });

    it("never touches the host through its keyword badges, on either pointer route", async () => {
      // Vile Bile (1) is touchable and has keyword badges (e.g. Trample from Rancor).
      // When tapped, the card rotates by 8° (default MTGA tap rotation) around its center.
      // The badge straddles the card's top-left edge; after rotation, the overhanging
      // portion lies outside the transformed card face even while remaining inside the
      // axis-aligned bounding box. It must not register as a touch on the host.
      const gameState = makeState();
      gameState.objects[1] = { ...gameState.objects[1], tapped: true };
      gameState.un_actions = { enabled_players: [0], touchable: [{ object_id: 1, incarnation: 0 }] };
      gameState.derived = {
        ...gameState.derived,
        ...buildKeywordViews({ 1: [{ keyword: "Trample", origin: { kind: "granted", source_name: "Rancor" } }] }),
      };
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      usePreferencesStore.setState({ showKeywordStrip: true, tapRotation: "mtga" });
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
      const badge = container.querySelector('[data-keyword-badge]') as HTMLElement;
      expect(badge).toBeInTheDocument();
      expect(host.contains(badge)).toBe(true);
      expect(host.getAttribute("data-tap-angle")).toBe("8");

      // Drive the real measureSurface with fractional computed dimensions, integer offsetWidth/Height,
      // and the rendered 8° rotation. This ensures the hit test uses the actual measured geometry.
      const { measureSurface } = await import("../../../components/animation/cardVfx/cardAnchors.ts");
      const cardW = 120 * (5 / 7); // 85.71428571428571
      const cardH = 120;
      const angleDeg = 8;
      const rad = (angleDeg * Math.PI) / 180;
      const cos = Math.cos(rad);
      const sin = Math.sin(rad);
      const bboxW = cardW * cos + cardH * sin;
      const bboxH = cardW * sin + cardH * cos;
      const hostRect = {
        left: 200 - bboxW / 2,
        top: 250 - bboxH / 2,
        right: 200 + bboxW / 2,
        bottom: 250 + bboxH / 2,
        width: bboxW,
        height: bboxH,
        x: 200 - bboxW / 2,
        y: 250 - bboxH / 2,
        toJSON: () => {},
      };
      vi.spyOn(host, "getBoundingClientRect").mockReturnValue(hostRect as DOMRect);

      // Set fractional computed style dimensions on the host element.
      host.style.width = `${cardW}px`;
      host.style.height = `${cardH}px`;
      host.style.boxSizing = "border-box";
      // Apply the 8° rotation via CSS transform (jsdom getComputedStyle reads transform, not rotate).
      host.style.transform = `rotate(${angleDeg}deg)`;

      // Mock integer-rounded offsetWidth/offsetHeight (fallback in measureSurface).
      Object.defineProperty(host, "offsetWidth", { value: Math.round(cardW), configurable: true });
      Object.defineProperty(host, "offsetHeight", { value: Math.round(cardH), configurable: true });

      // Ensure ancestors don't contribute transforms. The test container is the parent.
      const parent = host.parentElement;
      if (parent) {
        parent.style.transform = "none";
      }

      // Verify measureSurface computes the expected pose.
      const measured = measureSurface(host, new DOMRect(0, 0, 0, 0));
      expect(measured.pose.w).toBeCloseTo(cardW, 5);
      expect(measured.pose.h).toBeCloseTo(cardH, 5);
      expect(measured.pose.angleDeg).toBeCloseTo(angleDeg, 5);

      // Outboard badge point: local (-42.95, -18) -> client coordinates
      const outboardX = 200 + (-42.95 * cos - (-18) * sin);
      const outboardY = 250 + (-42.95 * sin + (-18) * cos);
      // Inboard neighbor: local (-42.5, -18) -> client coordinates
      const inboardX = 200 + (-42.5 * cos - (-18) * sin);
      const inboardY = 250 + (-42.5 * sin + (-18) * cos);

      // Route 1: an uncaptured hovering mouse enters the badge's OVERHANG (outboard),
      // moves across the rotated card boundary into the INBOARD portion (zero-button moves:
      // first inboard contact sends one touch), moves between face and inboard badge
      // (preserves touch), makes an outboard excursion over the badge (clears touch),
      // returns inboard (sends new touch), exits to elsewhere (ends touch), and
      // re-entering host face sends a new touch.
      //
      // One pointer entry onto the badge overhang: outboard point lies outside the fractional face
      fireEvent.pointerOver(badge, { pointerId: 1, pointerType: "mouse", clientX: outboardX, clientY: outboardY, screenX: outboardX, screenY: outboardY });
      expect(touches()).toEqual([]);

      // Zero-button move while still outboard sends zero touches
      fireEvent.pointerMove(badge, { pointerId: 1, pointerType: "mouse", clientX: outboardX, clientY: outboardY, screenX: outboardX, screenY: outboardY, buttons: 0 });
      expect(touches()).toEqual([]);

      // Zero-button move crossing onto the rotated card face (first inboard contact)
      fireEvent.pointerMove(badge, { pointerId: 1, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY, buttons: 0 });
      expect(touches()).toEqual([[touchAction]]);

      // Moving to host face (center at 200, 250) preserves the touch
      fireEvent.pointerOver(host, { pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250, screenX: 200, screenY: 250 });
      fireEvent.pointerMove(host, { pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250, screenX: 200, screenY: 250, buttons: 0 });
      expect(touches()).toHaveLength(1);

      // Moving back to badge inboard preserves the touch
      fireEvent.pointerOver(badge, { pointerId: 1, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY });
      fireEvent.pointerMove(badge, { pointerId: 1, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY, buttons: 0 });
      expect(touches()).toHaveLength(1);

      // An outboard excursion over the same badge clears the touch
      fireEvent.pointerMove(badge, { pointerId: 1, pointerType: "mouse", clientX: outboardX, clientY: outboardY, screenX: outboardX, screenY: outboardY, buttons: 0 });
      expect(touches()).toHaveLength(1);

      // Moving back inboard sends a new touch
      fireEvent.pointerMove(badge, { pointerId: 1, pointerType: "mouse", clientX: inboardX, clientY: inboardY, screenX: inboardX, screenY: inboardY, buttons: 0 });
      expect(touches()).toEqual([[touchAction], [touchAction]]);

      // Moving away to elsewhere ends the touch
      const elsewhere = document.createElement("div");
      document.body.appendChild(elsewhere);
      fireEvent.pointerOver(elsewhere, { pointerId: 1, pointerType: "mouse", clientX: 500, clientY: 500, screenX: 500, screenY: 500 });
      fireEvent.pointerMove(elsewhere, { pointerId: 1, pointerType: "mouse", clientX: 500, clientY: 500, screenX: 500, screenY: 500, buttons: 0 });
      expect(touches()).toHaveLength(2);

      // Re-entering host face is a new touch
      fireEvent.pointerOver(host, { pointerId: 1, pointerType: "mouse", clientX: 200, clientY: 250, screenX: 200, screenY: 250 });
      expect(touches()).toEqual([[touchAction], [touchAction], [touchAction]]);
      elsewhere.remove();

      // Route 2: a captured pointer hit-tested onto the keyword badge's OVERHANG (outboard),
      // then into the badge's INBOARD portion (first inboard contact = one touch),
      // then onto the host face (preserves touch), back to badge inboard (preserves),
      // back to host face (preserves).
      let under: Element = badge;
      stubElementFromPoint(() => under);
      // Outboard badge point: rejected
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch", clientX: outboardX, clientY: outboardY });
      expect(touches()).toHaveLength(3);
      // First inboard contact: clientX = inboardX, clientY = inboardY
      under = badge;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch", clientX: inboardX, clientY: inboardY });
      expect(touches()).toEqual([[touchAction], [touchAction], [touchAction], [touchAction]]);
      // Moving to host face preserves the touch
      under = host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch", clientX: 200, clientY: 250 });
      expect(touches()).toHaveLength(4);
      // Moving back to badge inboard preserves the touch
      under = badge;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch", clientX: inboardX, clientY: inboardY });
      expect(touches()).toHaveLength(4);
      // Moving back to host face preserves the touch
      under = host;
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch", clientX: 200, clientY: 250 });
      expect(touches()).toHaveLength(4);
    });

    it("uses the live transform (0°) not the tap destination when animation starts", async () => {
      // An upright card (0°) with a classic tap rotation (90° destination) has
      // data-tap-angle="90" set as the spring begins. The hit test must use the
      // actual rendered 0° angle, not the 90° destination. A badge point at
      // (−51, −24) relative to center is 1px outside the upright 100×140 face.
      // If the 90° destination were used, it would map to (−24, 51) — inside.
      const gameState = makeState();
      gameState.objects[1] = { ...gameState.objects[1], tapped: true };
      gameState.un_actions = { enabled_players: [0], touchable: [{ object_id: 1, incarnation: 0 }] };
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      usePreferencesStore.setState({ tapRotation: "classic" });
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
      expect(host.getAttribute("data-tap-angle")).toBe("90");

      // Drive the real measureSurface with 0° live rotation (upright) and integer dimensions.
      const { measureSurface } = await import("../../../components/animation/cardVfx/cardAnchors.ts");
      const cardW = 100;
      const cardH = 140;
      const hostRect = {
        left: 150,
        top: 180,
        right: 250,
        bottom: 320,
        width: cardW,
        height: cardH,
        x: 150,
        y: 180,
        toJSON: () => {},
      };
      vi.spyOn(host, "getBoundingClientRect").mockReturnValue(hostRect as DOMRect);

      // Set computed style dimensions on the host element (upright, no rotation).
      host.style.width = `${cardW}px`;
      host.style.height = `${cardH}px`;
      host.style.boxSizing = "border-box";
      host.style.transform = "none";

      // Mock integer offsetWidth/offsetHeight.
      Object.defineProperty(host, "offsetWidth", { value: cardW, configurable: true });
      Object.defineProperty(host, "offsetHeight", { value: cardH, configurable: true });

      // Ensure ancestors don't contribute transforms.
      const parent = host.parentElement;
      if (parent) {
        parent.style.transform = "none";
      }

      // Verify measureSurface computes the expected upright pose.
      const measured = measureSurface(host, new DOMRect(0, 0, 0, 0));
      expect(measured.pose.w).toBeCloseTo(cardW, 5);
      expect(measured.pose.h).toBeCloseTo(cardH, 5);
      expect(measured.pose.angleDeg).toBeCloseTo(0, 5);

      // Point at (149, 226) = center + (−51, −24) — 1px outside upright face.
      // With 0° this is outside; with 90° it would be inside.
      fireEvent.pointerOver(host, { pointerId: 1, pointerType: "mouse", clientX: 149, clientY: 226, screenX: 149, screenY: 226 });
      expect(touches()).toEqual([]);

      // Moving 1px inboard to (150, 226) = center + (−50, −24) — inside upright face.
      fireEvent.pointerMove(host, { pointerId: 1, pointerType: "mouse", clientX: 150, clientY: 226, screenX: 150, screenY: 226, buttons: 0 });
      expect(touches()).toEqual([[touchAction]]);
    });

    it("touches a touchable attachment itself, not its host", () => {
      setUnActions([0], [1, 2]);
      const { container } = renderPermanent();
      const attachment = container.querySelector('[data-object-id="2"]') as HTMLElement;
      // Ensure measureSurface has valid dimensions for the attachment.
      attachment.style.width = "100px";
      attachment.style.height = "140px";
      attachment.style.boxSizing = "border-box";
      attachment.style.transform = "none";
      Object.defineProperty(attachment, "offsetWidth", { value: 100, configurable: true });
      Object.defineProperty(attachment, "offsetHeight", { value: 140, configurable: true });
      const parent = attachment.parentElement;
      if (parent) parent.style.transform = "none";
      // Mock getBoundingClientRect for the attachment (centered at 200, 250).
      const attachmentRect = {
        left: 150,
        top: 180,
        right: 250,
        bottom: 320,
        width: 100,
        height: 140,
        x: 150,
        y: 180,
        toJSON: () => {},
      };
      vi.spyOn(attachment, "getBoundingClientRect").mockReturnValue(attachmentRect as DOMRect);
      mouseOnto(attachment, { clientX: 200, clientY: 250 });
      expect(touches()).toEqual([[touchOf(2)]]);
    });

    it("does not mark or hit-test a card that is not touchable", () => {
      setUnActions([0], [2]);
      const { container } = renderPermanent();
      const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
      expect(host.hasAttribute("data-un-touch-object-id")).toBe(false);
      stubElementFromPoint(() => host);
      fireEvent.pointerMove(document, { pointerId: 5, buttons: 1, pointerType: "touch" });
      mouseOnto(host);
      expect(touches()).toEqual([]);
    });

    it("reports nothing for an object the engine does not list or a player who did not opt in", () => {
      setUnActions([0], [2]);
      const first = renderPermanent();
      mouseOnto(first.container.querySelector('[data-object-id="1"]') as HTMLElement);
      first.unmount();

      setUnActions([1], [1]);
      const second = renderPermanent();
      mouseOnto(second.container.querySelector('[data-object-id="1"]') as HTMLElement);

      expect(touches()).toEqual([]);
    });
  });

  it("does not recursively render cyclic attachment graphs", () => {
    const gameState = makeState();
    gameState.objects[1].attached_to = { type: "Object", data: 2 };
    gameState.objects[2].attachments = [1];
    gameState.objects[3].attachments = [];
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.querySelectorAll('[data-object-id="1"]')).toHaveLength(1);
    expect(container.querySelectorAll('[data-object-id="2"]')).toHaveLength(1);
  });

  it("reserves a classic tapped fan below instead of beside the host at the dock", () => {
    const gameState = makeState();
    gameState.objects[1].tapped = true;
    gameState.objects[1].attachments = [2, 3];
    gameState.objects[2].attachments = [];
    gameState.objects[3].attached_to = { type: "Object", data: 1 };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    useUiStore.setState({ selectedObjectId: 1 });
    const host = <PermanentCard objectId={1} />;
    const { container, rerender } = render(
      <DockedRailReserveContext.Provider value={true}>{host}</DockedRailReserveContext.Provider>,
    );
    const card = container.querySelector<HTMLElement>('[data-permanent-card="1"]')!;
    expect(card.style.marginBottom).toContain("44px");
    expect(fanRoom([card])).toBe(0);
    rerender(<DockedRailReserveContext.Provider value={false}>{host}</DockedRailReserveContext.Provider>);
    expect(fanRoom([card])).toBe(44);
  });

  it("keeps multiple direct attachments collapsed through hover and inspection, but expands when selected", () => {
    const secondEquipment = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = secondEquipment;
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container } = renderPermanent();

    expect(container.querySelector('[data-object-id="2"]')).not.toBeNull();
    expect(container.querySelector('[data-object-id="4"]')).toBeNull();
    expect(container.textContent).toContain("+1");

    act(() => {
      useUiStore.setState({ inspectedObjectId: 1 });
    });
    expect(container.querySelector('[data-object-id="4"]')).toBeNull();

    fireEvent.pointerEnter(container.querySelector('[data-object-id="1"]') as HTMLElement, { pointerType: "mouse" });
    expect(container.querySelector('[data-object-id="4"]')).toBeNull();

    act(() => {
      useUiStore.setState({ selectedObjectId: 1 });
    });
    expect(container.querySelector('[data-object-id="4"]')).not.toBeNull();
  });

  // A multi-pick decision (e.g. "Tap X untapped artifacts") publishes no
  // one-step fan pick, so `attachmentsActionable` is false — yet the attached
  // candidate must stay reachable in place rather than collapse behind "+N" —
  // whether it hangs directly on the host or is nested under a later
  // attachment (the engine's membership is the whole subtree).
  it("expands multiple attachments while one in the subtree is a candidate of a board choice without a fan pick", () => {
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      attachments: [5],
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    gameState.objects[5] = makeObject({
      id: 5,
      card_id: 500,
      attached_to: { type: "Object", data: 4 },
      attachments: [],
      name: "Nested Aura",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
      color: [],
      base_color: [],
    });
    gameState.battlefield = [1, 2, 3, 4, 5];
    // Membership only: the multi-pick decision publishes no fan pick.
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: membershipOnly([2, 3, 4, 5]),
    });

    // Reach guard: with no candidate the stack stays collapsed.
    const collapsed = renderPermanent();
    expect(collapsed.container.querySelector('[data-object-id="4"]')).toBeNull();
    expect(collapsed.container.textContent).toContain("+1");
    collapsed.unmount();

    const direct = renderPermanent(new Set(), new Set(), new Set([4]));
    expect(direct.container.querySelector('[data-object-id="4"]')).not.toBeNull();
    expect(direct.container.textContent).not.toContain("+1");
    direct.unmount();

    const nested = renderPermanent(new Set(), new Set(), new Set([5]));
    expect(nested.container.querySelector('[data-object-id="5"]')).not.toBeNull();
    expect(nested.container.textContent).not.toContain("+1");
  });

  it("opens the attachment fan from the collapsed-count button without selecting the host", () => {
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      attachments: [],
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, inspectedObjectId: null });
    });

    renderPermanent();

    const button = screen.getByRole("button", { name: "Show 1 hidden attached card" });

    // pointerdown must be stopped so the host motion.div never captures the
    // pointer (useLongPress.setPointerCapture) and retargets the click to the
    // host — which would fire card selection instead of opening the fan.
    fireEvent.pointerDown(button);
    fireEvent.click(button);

    // Routes to the fan-host state (uiStore), clears any covering preview, and
    // never selects the host because the control stops propagation.
    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
    expect(useUiStore.getState().selectedObjectId).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("opens the attachment fan from the single-attachment button without selecting the host", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, inspectedObjectId: null });
    });

    renderPermanent();

    const button = screen.getByRole("button", {
      name: "View Test Creature's 2 attached cards",
    });

    fireEvent.pointerDown(button);
    fireEvent.click(button);

    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
    expect(useUiStore.getState().selectedObjectId).toBeNull();
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("labels the fan control from the projected card count rather than raw attachments", () => {
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      attachments: [],
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: membershipOnly([2]),
    });
    act(() => {
      useUiStore.setState({ selectedObjectId: 1 });
    });

    renderPermanent();

    expect(screen.getByRole("button", {
      name: "View Test Creature's attached card",
    })).toBeInTheDocument();
  });

  /**
   * Plan rows V10–V13 + V10c — hunk B: a host whose OWN click offers nothing,
   * over an attachment the engine published affordances for, falls through to
   * the full-card chooser instead of demanding a pixel-accurate click on a
   * ~22px peek rendered BELOW the host (CR 301.5 / CR 303.4 — an attachment is
   * its own object).
   *
   * EVIDENCE LABELS (plan §7.2): MEASURED = this PR ran that mutant arm and the
   * quoted line is what flipped. QUOTED = verbatim from a named plan log.
   * An untagged comment is prose and is evidence for nothing.
   */
  function clickHost(container: HTMLElement) {
    fireEvent.click(container.querySelector('[data-object-id="1"]') as HTMLElement);
  }

  // V10 — the positive control for hunk B firing at all: an inert host over an
  // actionable attachment opens the fan AND selects the host.
  // QUOTED (plan §6.10, `.review3r4-v13.log`):
  //   `PV13d[inert host + actionable attachment] dispatch=none fanHostId=1 selectedObjectId=1`
  // MEASURED (drop side — hunk B deleted): `expected null to be 1`.
  // MEASURED (always side — the `.some(...)` predicate forced constant-true):
  //   V11's `expected 1 to be null` flips instead; on THIS fixture an
  //   always-true predicate agrees, which is exactly why V11 exists.
  it("opens the fan from an inert host when an attachment is actionable", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([2]));
    clickHost(container);

    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
    expect(useUiStore.getState().selectedObjectId).toBe(1);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  // V10 (mana arm) — the predicate's SECOND disjunct. `activatableObjectIds` and
  // `manaTappableObjectIds` are two independent affordance sets and hunk B reads
  // both; without this arm the `|| manaTappableObjectIds.has(attachId)` half
  // could be deleted and every other row here would stay green.
  // MEASURED (drop side — the mana disjunct deleted): `expected null to be 1`.
  it("opens the fan when the attachment is mana-tappable rather than activatable", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    const { container } = renderPermanent(
      new Set(), new Set(), new Set(), new Set(), new Set(), new Set([2]),
    );
    clickHost(container);

    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
  });

  // V10c — hunk B's selection is UNCONDITIONAL, deliberately unlike the plain
  // click fallback which TOGGLES. Only a fixture whose host is ALREADY selected
  // can see the difference; V10 above passes under both implementations.
  // QUOTED (plan §6.10):
  //   `PC1[before=null]  unconditional=401 toggle=401 DISCRIMINATES=false`
  //   `PC1[before=401] unconditional=401 toggle=null  DISCRIMINATES=true`
  // MEASURED (drop side — `selectObject(objectId)` replaced by the toggle form
  //   `selectObject(isSelected ? null : objectId)`): `expected null to be 1`.
  it("keeps the host selected when the fan is re-opened from an already-selected host", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: 1 });
    });

    const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([2]));
    clickHost(container);

    // A toggle would strand the fan open over a host that just lost its ring,
    // its attachment expansion and its exile-link expansion.
    expect(useUiStore.getState().selectedObjectId).toBe(1);
    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
  });

  // V11 — the negative side: no actionable attachment ⇒ the pre-existing
  // fallback still owns the click. PAIR-ONLY (§7.1) — the row claims the change
  // did NOTHING on this fixture, so no drop-the-fix mutant can be visible on it
  // by construction; it is counted as always-side coverage only.
  // QUOTED (plan §6.10): `PV13e[inert host + inert attachment] fanHostId=null selectedObjectId=1`
  // MEASURED (always side — predicate forced constant-true): `expected 1 to be null`.
  it("leaves the plain-click fallback alone when no attachment is actionable", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    const { container } = renderPermanent();
    clickHost(container);

    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    expect(useUiStore.getState().selectedObjectId).toBe(1);
  });

  // V12 — the predicate's SOURCE. Hunk B reads the shared affordance sets, never
  // the raw `legalActionsByObject` bucket, so it can never offer what the board
  // itself would not (the sets already carry the timing/seat gates). The bucket
  // here is populated exactly as in V10; only the affordance set is empty.
  // MEASURED (drop side — `activatableObjectIds.has(attachId)` swapped for a raw
  //   `collectObjectActions(legalActionsByObject, attachId).length > 0` check):
  //   `expected 1 to be null` — the fan opens at a state the board gates off.
  it("ignores a populated action bucket that the affordance sets exclude", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });
    useGameStore.setState({
      legalActionsByObject: {
        "2": [{ type: "ActivateAbility", data: { source_id: 2, ability_index: 0 } }],
      },
    });

    const { container } = renderPermanent();
    clickHost(container);

    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    // REACH GUARD, paired with the negative above: a bare "no fan" assertion
    // would also pass if the click never landed at all. Selection proves the
    // handler ran and fell through to the plain-click fallback.
    expect(useUiStore.getState().selectedObjectId).toBe(1);
  });

  // V13 (mobile arm) — hunk B sits ABOVE the `isMobile` branch, so on a narrow
  // viewport a host whose attachment is actionable opens the fan instead of the
  // sticky preview. That is a deliberate trade (long-press still inspects, and
  // the fan renders large legible cards), and it is pinned here so a future
  // reorder cannot revert it silently.
  // MEASURED (drop side — hunk B deleted): `expected null to be 1`, and the
  //   preview arm takes the click instead.
  it("prefers the fan over the mobile sticky preview when an attachment is actionable", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 800 });
    act(() => {
      useUiStore.setState({
        attachmentFanHostId: null,
        selectedObjectId: null,
        inspectedObjectId: null,
      });
    });

    try {
      const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([2]));
      clickHost(container);

      expect(useUiStore.getState().attachmentFanHostId).toBe(1);
      // The arm hunk B pre-empts, asserted as the pair: no sticky preview.
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 1024 });
    }
  });

  // V13 — hunk B is placed LAST, so it can never pre-empt the host's own
  // target / activation / undo intent. Every arm below holds the actionable
  // attachment FIXED and varies only the host's own affordance, so a passing
  // arm is a statement about branch ORDER and nothing else.
  // QUOTED (plan §6.10, `.review3r4-v13.log`):
  //   `PV13a[valid target + actionable attachment]      dispatch=ChooseTarget      fanHostId=null`
  //   `PV13b[activatable host + actionable attachment]  dispatch=ActivateAbility   fanHostId=null`
  //   `PV13c[undoable tap + actionable attachment]      dispatch=UntapLandForMana  fanHostId=null`
  // MEASURED (drop side — hunk B moved ABOVE `isValidTarget`): the PV13a arm
  //   flips to `expected "spy" to be called with ... ChooseTarget`, and
  //   `fanHostId` reads 1 instead of null.
  // V10 is the positive control proving these arms are not uniformly inert.
  it("never pre-empts the host's own target, activation or undo intent", () => {
    const actionableAttachment = new Set([2]);

    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });
    const targetArm = renderPermanent(new Set([1]), new Set(), new Set(), actionableAttachment);
    clickHost(targetArm.container);
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 1 } },
    });
    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    cleanup();
    vi.mocked(dispatchAction).mockClear();

    const hostAbility = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } } as const;
    useGameStore.setState({ legalActionsByObject: { "1": [hostAbility] } });
    const activateArm = renderPermanent(
      new Set(), new Set(), new Set(), new Set([1, 2]),
    );
    clickHost(activateArm.container);
    expect(dispatchAction).toHaveBeenCalledWith(hostAbility);
    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    cleanup();
    vi.mocked(dispatchAction).mockClear();
    useGameStore.setState({ legalActionsByObject: {} });

    const undoArm = renderPermanent(
      new Set(), new Set(), new Set(), actionableAttachment, new Set([1]),
    );
    clickHost(undoArm.container);
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "UntapLandForMana",
      data: { object_id: 1 },
    });
    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
  });

  /**
   * Reported from a real game (Priority during Declare Blockers): Slumbering
   * Keepguard's `{2}{W}` was unreachable while Cooped Up sat on it. Every click
   * on the host — centre, edge, corner — opened the attachment chooser, and the
   * chooser cannot pick the host by design (`AttachmentFan.tsx:241`,
   * `id !== host.id`), so the host's own ability had no path at all.
   *
   * This is the SAME branch-order invariant the V13 arm above pins, on the OTHER
   * source. Hunk B reads the affordance sets and sits LAST; the
   * `attachmentsActionable` branch reads `viewerInteraction.attachmentFans` and
   * USED TO sit above the activation branch, on the premise stated in its own
   * comment — "the host is not a legal choice" — which is unchecked and false
   * whenever Priority publishes the host as activatable too. It now sits below
   * the host's own intent (`PermanentCard.tsx:694` activation, `:727` the fan
   * branch, `:747` hunk B), which is what this row pins.
   *
   * COVERAGE GAP this closed: before this row, every interaction-fan test in
   * this file called `renderPermanent()` with no arguments, so
   * `activatableObjectIds` was empty in all of them and no arm held a fan AND an
   * activatable host at once — which is precisely what
   * `HumanResponseModel::ExactCandidates` publishes during Priority.
   */
  const keepguardPump = {
    type: "ActivateAbility",
    data: { source_id: 1, ability_index: 0 },
  } as const;
  const coopedUpExile = {
    type: "ActivateAbility",
    data: { source_id: 2, ability_index: 0 },
  } as const;

  it("activates the host's own ability while an attachment is a live interaction choice", () => {
    const gameState = keepguardUnderCoopedUp();
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObject(2),
      legalActionsByObject: { "1": [keepguardPump], "2": [coopedUpExile] },
    });
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([1, 2]));
    clickHost(container);

    expect(dispatchAction).toHaveBeenCalledWith(keepguardPump);
    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    // BRANCH DISCRIMINATOR: hunk B (`:747`) selects the host unconditionally, so
    // a failure caused by THAT branch would leave `selectedObjectId === 1`.
    // MEASURED on the DROP side (the fan branch restored above activation):
    //   `dispatched: [] fanHostId: 1 selectedObjectId: null`
    // — no selection, which only the `:727` branch produces, so the red state is
    // attributable to it and not to hunk B. It also matches the reported
    // screenshot: the host rendered dimmed and WITHOUT a selection ring. Left as
    // evidence rather than an assertion: a fix must reach the ability, and
    // whether it also selects the host is not this row's business.
  });

  // REACHABILITY GUARD for the reorder above. Handing the click back to the host
  // is only correct if the attachments keep a route of their own. Two attachments
  // that are both actionable auto-expand the stack, so `hiddenAttachmentCount`
  // is 0 and the `+N` control is absent; the `⧉` control used to require exactly
  // ONE attachment, leaving this state with no entry point at all and each Aura
  // reachable only through a ~22px peek behind the host face.
  //
  // The reported board was Slumbering Keepguard under TWO Bestial Bloodline, but
  // the fixture deliberately uses Cage of Hands (`{1}{W}: Return this Aura to its
  // owner's hand`) as the second Aura: Bestial Bloodline's only activated ability
  // works from the graveyard, so its appearing as a live choice on the
  // battlefield is a separate engine defect (CR 113.6b). Pinning this row on two
  // Auras that are legitimately activatable keeps it green once that is fixed.
  it("keeps an explicit fan route on a host whose several attachments are all expanded", () => {
    const gameState = keepguardUnderCoopedUp();
    const secondAura = buildGameObject({
      ...gameState.objects[2],
      id: 3,
      card_id: 300,
      name: "Cage of Hands",
    });
    gameState.objects[1] = { ...gameState.objects[1], attachments: [2, 3] };
    gameState.objects[3] = secondAura;
    gameState.battlefield = [1, 2, 3];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObjects([2, 3]),
      legalActionsByObject: { "1": [keepguardPump], "2": [coopedUpExile] },
    });
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([1, 2, 3]));

    // Both attachments are on the board, so nothing is hidden and no `+N` exists.
    expect(container.querySelector('[data-object-id="2"]')).not.toBeNull();
    expect(container.querySelector('[data-object-id="3"]')).not.toBeNull();

    // Stated as its own claim so the red state reads "no explicit route exists"
    // rather than as a selector that stopped matching.
    // MEASURED (drop side — the control gated back on `attachments.length === 1`):
    //   `Unable to find a label with the text of: /Slumbering Keepguard/`.
    const fanControl = screen.queryByLabelText(/Slumbering Keepguard/, { selector: "button" });
    expect(fanControl).not.toBeNull();

    fireEvent.click(fanControl as HTMLElement);
    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
  });

  // The pair, and the guard on the reorder: when the host itself offers nothing
  // the fan MUST still take the click, because the Aura's ability is only
  // reachable through it.
  //
  // `selectedObjectId` is what makes this arm discriminating, and it is not
  // decoration. `attachmentFanHostId === 1` alone is NOT enough: the
  // affordance-set branch below (hunk B) produces the very same fan from the
  // very same fixture, so deleting the branch under test left this row green.
  // Only hunk B calls `selectObject`, so requiring NO selection is what proves
  // the fan came from the interaction branch.
  // MEASURED (drop side — the `attachmentsActionable` branch deleted):
  //   `expected 1 to be null` on the selection assertion; hunk B answered the
  //   click instead. Before that assertion existed the mutant was invisible here.
  it("still opens the fan when only the attachment is a live interaction choice", () => {
    const gameState = keepguardUnderCoopedUp();
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObject(2),
      legalActionsByObject: { "2": [coopedUpExile] },
    });
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([2]));
    clickHost(container);

    expect(useUiStore.getState().attachmentFanHostId).toBe(1);
    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().selectedObjectId).toBeNull();
  });

  // The two halves of the `⧉` gate, each pinned on its own. Without these the
  // gate could be weakened to either disjunct alone and the whole board suite
  // stayed green: dropping `attachmentsExpanded` puts a `⧉` on every permanent
  // that has attachments including collapsed ones (two competing controls), and
  // dropping `obj.attachments.length > 0` puts one on every permanent on the
  // board, attachments or not.
  it("hands the collapsed state to the +N control and renders no second route", () => {
    const gameState = keepguardUnderCoopedUp();
    const secondAura = buildGameObject({
      ...gameState.objects[2],
      id: 3,
      card_id: 300,
      name: "Cage of Hands",
    });
    gameState.objects[1] = { ...gameState.objects[1], attachments: [2, 3] };
    gameState.objects[3] = secondAura;
    gameState.battlefield = [1, 2, 3];
    // No interaction fan and no selection, so nothing expands the stack.
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null, selectedObjectId: null });
    });

    renderPermanent();

    expect(screen.queryByLabelText(/Slumbering Keepguard/, { selector: "button" })).toBeNull();
    // Reach guard: proves the fixture really is collapsed rather than simply
    // missing both controls for some unrelated reason.
    expect(screen.getByText("+1")).toBeInTheDocument();
  });

  it("renders no fan route on a permanent that has no attachments", () => {
    const gameState = keepguardUnderCoopedUp();
    gameState.objects[1] = { ...gameState.objects[1], attachments: [] };
    gameState.battlefield = [1];
    // Nothing is attached, so the engine publishes no membership for this host —
    // and the badge is gated on that, not on a scan of the snapshot.
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: membershipOnly([]),
    });

    const { container } = renderPermanent();

    expect(screen.queryByLabelText(/Slumbering Keepguard/, { selector: "button" })).toBeNull();
    expect(screen.queryByText(/^\+\d+$/)).toBeNull();
    // Reach guard, matching the row above: both assertions are negative, so
    // without this an early return (`PermanentCard.tsx:491`, `if (!obj)`) or any
    // fixture drift would satisfy them for the wrong reason.
    expect(container.querySelector('[data-object-id="1"]')).not.toBeNull();
  });

  it("refreshes the attachment fan when the engine clears host attachments", () => {
    const gameState = makeState();
    const host = gameState.objects[1];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
    });
    useUiStore.setState({ attachmentFanHostId: 1 });

    const { queryAllByLabelText } = render(<AttachmentFan />);

    expect(queryAllByLabelText("Test Creature").length).toBeGreaterThan(0);
    expect(queryAllByLabelText("Test Equipment").length).toBeGreaterThan(0);

    act(() => {
      host.attachments = [];
      gameState.objects[2] = {
        ...gameState.objects[2],
        zone: "Graveyard",
        attached_to: null,
      };
      const nextState = {
        ...gameState,
        objects: { ...gameState.objects },
        battlefield: [1],
        graveyard: [2],
      };
      useGameStore.setState({
        gameState: nextState,
        waitingFor: nextState.waiting_for,
        // The engine republishes membership with the state it belongs to; the
        // fan follows that, not the raw `attachments` array.
        viewerInteraction: membershipOnly([]),
      });
    });

    // The last member left the battlefield, so the fan has nothing to spread and
    // tears itself down rather than lingering as a lone host card over the board.
    expect(queryAllByLabelText("Test Equipment")).toHaveLength(0);
    expect(queryAllByLabelText("Test Creature")).toHaveLength(0);
  });

  it("auto-expands collapsed attachments when one is a valid target", () => {
    // Regression: Moira Brown's "put a quest counter on target nonland
    // permanent you control" offers the host's attached Equipment/Auras as
    // targets. Collapsed behind the host they are unclickable, so the counter
    // lands on the host creature instead of the chosen attachment. A host with
    // an actionable attachment must open WITHOUT requiring a hover.
    const secondEquipment = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = secondEquipment;
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObject(4),
    });

    // Attachment 4 is a valid target — both attachments must render even though
    // the host is neither hovered nor inspected.
    const { container } = renderPermanent();

    expect(container.querySelector('[data-object-id="2"]')).not.toBeNull();
    expect(container.querySelector('[data-object-id="4"]')).not.toBeNull();
  });

  it("opens the full attachment chooser when a host has a targetable attachment", () => {
    // Regression: Rampaging Yao Guai can target Darksteel Plate while it is
    // attached beside Skullclamp on Bastion Protector. The targetable Plate
    // expands into only a narrow overlapping board peek, so clicking the host
    // must expose the fan's full-size cards and let the engine-authorized
    // target dispatch unambiguously.
    const darksteelPlate = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      attachments: [],
      name: "Darksteel Plate",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    const gameState = makeState();
    gameState.objects[1] = { ...gameState.objects[1], name: "Bastion Protector", attachments: [2, 4] };
    gameState.objects[2] = { ...gameState.objects[2], name: "Skullclamp" };
    gameState.objects[4] = darksteelPlate;
    gameState.battlefield = [1, 2, 3, 4];
    const waitingFor = buildTriggerTargetSelectionWaitingFor({
      data: {
        player: 0,
        target_slots: [],
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 4 }] }),
      },
    });
    gameState.waiting_for = waitingFor;
    useGameStore.setState({
      gameState,
      waitingFor,
      viewerInteraction: interactionForAttachedObject(4),
    });
    useUiStore.setState({ attachmentFanHostId: null });

    const { container } = renderPermanent();
    render(<AttachmentFan />);

    fireEvent.click(container.querySelector('[data-object-id="1"]') as HTMLElement);

    const fan = document.querySelector("[data-attachment-fan]");
    expect(fan).not.toBeNull();
    const darksteelCard = fan?.querySelector('[aria-label="Darksteel Plate"]') as HTMLElement;
    expect(darksteelCard).not.toBeNull();

    fireEvent.click(darksteelCard);

    expect(dispatchInteraction).toHaveBeenCalledWith({
      interactionId: "attachment-interaction",
      response: {
        type: "choose",
        data: { choiceId: "attachment-4" },
      },
    });
  });

  it("submits each attachment's engine-authored response independently", () => {
    const secondEquipment = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      attachments: [],
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = secondEquipment;
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObjects([2, 4]),
    });
    useUiStore.setState({ attachmentFanHostId: 1 });
    render(<AttachmentFan />);

    const fan = document.querySelector("[data-attachment-fan]") as HTMLElement;
    fireEvent.click(fan.querySelector('[aria-label="Test Equipment"]') as HTMLElement);
    expect(dispatchInteraction).toHaveBeenCalledWith({
      interactionId: "attachment-interaction",
      response: { type: "choose", data: { choiceId: "attachment-2" } },
    });

    fireEvent.click(fan.querySelector('[aria-label="Second Equipment"]') as HTMLElement);
    expect(dispatchInteraction).toHaveBeenCalledWith({
      interactionId: "attachment-interaction",
      response: { type: "choose", data: { choiceId: "attachment-4" } },
    });
  });

  it("auto-expands collapsed attachments when one is activatable (re-equip)", () => {
    // Regression: an attached Equipment whose Equip ability is activatable must
    // be reachable so it can be moved to another creature. Collapsed behind the
    // host it cannot be clicked, so equip appears stuck once attached.
    const secondEquipment = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = secondEquipment;
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObject(4),
    });

    const { container } = renderPermanent();

    expect(container.querySelector('[data-object-id="2"]')).not.toBeNull();
    expect(container.querySelector('[data-object-id="4"]')).not.toBeNull();
  });

  it("auto-expands collapsed attachments when one has an undoable mana tap", () => {
    // Regression: an attachment tapped for mana that can still be untapped
    // (undo) is actionable. Collapsed behind its host the undo affordance is
    // unclickable, stranding the tapped mana source.
    const secondEquipment = makeObject({
      id: 4,
      card_id: 400,
      attached_to: { type: "Object", data: 1 },
      name: "Second Equipment",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
      color: [],
      base_color: [],
    });
    const gameState = makeState();
    gameState.objects[1].attachments = [2, 4];
    gameState.objects[4] = secondEquipment;
    gameState.battlefield = [1, 2, 3, 4];
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      viewerInteraction: interactionForAttachedObject(4),
    });

    const { container } = renderPermanent();

    expect(container.querySelector('[data-object-id="2"]')).not.toBeNull();
    expect(container.querySelector('[data-object-id="4"]')).not.toBeNull();
  });

  it("collapses multiple exiled cards hosted by one permanent until hover", () => {
    const exiledOne = makeObject({
      id: 10,
      card_id: 1000,
      zone: "Exile",
      name: "Exiled One",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
    });
    const exiledTwo = makeObject({
      id: 11,
      card_id: 1001,
      zone: "Exile",
      name: "Exiled Two",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
    });
    const gameState: GameState = {
      ...makeState(),
      objects: {
        ...makeState().objects,
        10: exiledOne,
        11: exiledTwo,
      },
      exile: [10, 11],
      derived: { linked_exile_ids: { "1": [10, 11] } },
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    const { container, queryByLabelText } = renderPermanent();

    expect(queryByLabelText("Exiled One")).not.toBeNull();
    expect(queryByLabelText("Exiled Two")).toBeNull();
    expect(container.textContent).toContain("+1");

    fireEvent.pointerEnter(container.querySelector('[data-object-id="1"]') as HTMLElement, { pointerType: "mouse" });

    expect(queryByLabelText("Exiled Two")).not.toBeNull();
  });

  it.each([
    ["a permanent", '[data-permanent-card="1"]', "Test Creature"],
    ["an exile ghost", '[data-exile-ghost="10"]', "Exiled One"],
  ])("shows the name tile of %s on the full-card board while its art loads", (_surface, selector, name) => {
    const gameState = makeState();
    gameState.objects[1].name = "Test Creature";
    gameState.objects[10] = makeObject({ id: 10, card_id: 1000, zone: "Exile", name: "Exiled One" });
    gameState.exile = [10];
    gameState.derived = { linked_exile_ids: { "1": [10] } };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    Object.assign(imageMock, { src: null, isLoading: true, realCardImage: true });
    try {
      const { container } = renderPermanent();
      const surface = within(container.querySelector<HTMLElement>(selector)!);
      expect(surface.getByRole("img", { name })).toHaveTextContent(name);
    } finally {
      Object.assign(imageMock, { src: "/test.png", isLoading: false, realCardImage: false });
    }
  });

  describe("marker hover", () => {
    function renderMarkers(more: Parameters<typeof buildKeywordViews>[0] = {}) {
      const gameState = makeState();
      gameState.derived = {
        ...buildKeywordViews({ 1: [{ keyword: "Flying", origin: { kind: "printed" } }], ...more }),
        battlefield_statuses: { 1: [{ kind: "cant_be_blocked" }] },
      };
      setGameStoreForTest({ gameState });
      usePreferencesStore.setState({ showKeywordStrip: true });
      const { container } = renderPermanent();
      const trigger = screen.getByRole("button", { name: "Keywords of Test Creature" });
      return {
        face: container.querySelector<HTMLElement>('[data-permanent-card="1"]')!,
        trigger,
        symbol: within(trigger).getByRole("img", { name: "Flying" }),
      };
    }

    function expectNoPreview() {
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().isPreviewShownOrPending()).toBe(false);
    }

    beforeEach(() => {
      vi.useFakeTimers();
      useUiStore.getState().dismissPreview();
    });

    afterEach(() => {
      act(() => useUiStore.getState().dismissPreview());
      usePreferencesStore.setState({ cardPreviewHoverDelayMs: 0 });
      vi.restoreAllMocks();
      vi.useRealTimers();
    });

    it("opens only the keyword list on direct entry and keeps the card highlighted", () => {
      usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
      const { symbol } = renderMarkers();
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      expect(screen.getByRole("tooltip")).toHaveTextContent("Flying");
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      expectNoPreview();
    });

    it.each([0, 300])("ends the face preview on a keyword with a %i ms hover delay", (delay) => {
      usePreferencesStore.setState({ cardPreviewHoverDelayMs: delay });
      const { face, symbol } = renderMarkers();
      fireEvent.pointerOver(face, { pointerType: "mouse" });
      expect(useUiStore.getState().isPreviewShownOrPending()).toBe(true);
      expect(useUiStore.getState().inspectedObjectId).toBe(delay ? null : 1);
      fireEvent.pointerOut(face, { pointerType: "mouse", relatedTarget: symbol });
      fireEvent.pointerOver(symbol, { pointerType: "mouse", relatedTarget: face });
      act(() => vi.advanceTimersByTime(100));
      expectNoPreview();
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      act(() => vi.advanceTimersByTime(300));
      expectNoPreview();
    });

    // jsdom has no physical :hover. Match the pointed element and its ancestors
    // even when layout changes the hit target without a React pointer event.
    function mockHover(initial: Element) {
      let hit: Element | null = initial;
      const query = document.querySelector.bind(document);
      vi.spyOn(document, "querySelector").mockImplementation((selector) =>
        selector.endsWith(":hover") ? hit?.closest(selector.slice(0, -":hover".length)) ?? null : query(selector));
      return (next: Element | null) => { hit = next; };
    }

    function cross(from: Element, to: Element, pointerType = "mouse") {
      fireEvent.pointerOut(from, { pointerType, relatedTarget: to });
      fireEvent.pointerOver(to, { pointerType, relatedTarget: from });
    }

    it("waits out the list's closing grace before the face previews after a keyword", () => {
      const { face, symbol } = renderMarkers();
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      cross(symbol, face);
      act(() => vi.advanceTimersByTime(MARKER_LIST_GRACE_MS - 1));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      act(() => vi.advanceTimersByTime(1));
      expect(useUiStore.getState().inspectedObjectId).toBe(1);
    });

    it("opens no preview while the pointer crosses the face between a keyword and its list", () => {
      const { face, symbol } = renderMarkers();
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      const list = screen.getByRole("tooltip");
      cross(symbol, face);
      act(() => vi.advanceTimersByTime(60));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      cross(face, list);
      act(() => vi.advanceTimersByTime(400));
      expectNoPreview();
      expect(screen.getByRole("tooltip")).toBe(list);

      cross(list, face);
      act(() => vi.advanceTimersByTime(60));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      cross(face, symbol);
      act(() => vi.advanceTimersByTime(400));
      expectNoPreview();
      expect(screen.getByRole("tooltip")).toBe(list);
    });

    it("gives the host's face the same grace after an attachment's keyword", () => {
      const { face } = renderMarkers({ 2: [{ keyword: "Flying", origin: { kind: "printed" } }] });
      const attachment = face.querySelector<HTMLElement>('[data-permanent-card="2"]')!;
      const symbol = within(attachment).getByRole("img", { name: "Flying" });
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      expect(useUiStore.getState().hoveredObjectId).toBe(2);
      cross(symbol, face);
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      act(() => vi.advanceTimersByTime(MARKER_LIST_GRACE_MS - 1));
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      act(() => vi.advanceTimersByTime(1));
      expect(useUiStore.getState().inspectedObjectId).toBe(1);
    });

    it("ends the wait when the pointer leaves the card from its face", () => {
      const { face, symbol } = renderMarkers();
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      cross(symbol, face);
      act(() => vi.advanceTimersByTime(60));
      expectNoPreview();
      fireEvent.pointerOut(face, { pointerType: "mouse", relatedTarget: document.body });
      act(() => vi.advanceTimersByTime(400));
      expectNoPreview();
      expect(useUiStore.getState().hoveredObjectId).toBeNull();
    });

    it("ends the wait when the pointer goes on to an attachment, which previews at once", () => {
      const { face, symbol } = renderMarkers();
      const attachment = face.querySelector<HTMLElement>('[data-permanent-card="2"]')!;
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      cross(symbol, face);
      act(() => vi.advanceTimersByTime(60));
      expectNoPreview();
      cross(face, attachment);
      expect(useUiStore.getState().inspectedObjectId).toBe(2);
      act(() => vi.advanceTimersByTime(400));
      expect(useUiStore.getState().inspectedObjectId).toBe(2);
    });

    it("ends the wait when the card goes away", () => {
      const { face, symbol } = renderMarkers();
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      cross(symbol, face);
      act(() => vi.advanceTimersByTime(60));
      expectNoPreview();
      cleanup();
      act(() => vi.advanceTimersByTime(400));
      expectNoPreview();
    });

    it("highlights the card again when the pointer comes back from the list", () => {
      renderHook(usePreviewDismiss);
      const { symbol } = renderMarkers();
      const pointAt = mockHover(symbol);
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      const list = screen.getByRole("tooltip");
      pointAt(list);
      cross(symbol, list);
      // The list is drawn outside the card, so on it the card is not highlighted, as before.
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().hoveredObjectId).toBeNull();

      pointAt(symbol);
      cross(list, symbol);
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      act(() => vi.advanceTimersByTime(900));
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      expectNoPreview();
    });

    it("keeps a direct keyword highlight until the card moves away without a leave", () => {
      renderHook(usePreviewDismiss);
      const { symbol } = renderMarkers();
      const pointAt = mockHover(symbol);
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      expectNoPreview();
      act(() => vi.advanceTimersByTime(900));
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      expectNoPreview();

      pointAt(null);
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().hoveredObjectId).toBeNull();
    });

    it("clears a keyword highlight on the first check over a different permanent", () => {
      renderHook(usePreviewDismiss);
      const { symbol } = renderMarkers();
      const { getByText } = render(<div data-card-hover data-permanent-card="3" data-object-id="3">Other card</div>);
      const pointAt = mockHover(symbol);
      fireEvent.pointerOver(symbol, { pointerType: "mouse" });
      expect(useUiStore.getState().hoveredObjectId).toBe(1);
      expectNoPreview();

      pointAt(getByText("Other card"));
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().hoveredObjectId).toBeNull();
    });

    it("clears the stack id after crossing from a permanent to a bolt without previewing it", () => {
      renderHook(usePreviewDismiss);
      const { face } = renderMarkers();
      const { getByText } = render(
        <div data-card-hover data-object-id="20"><button data-card-hover-exempt>Bolt</button></div>,
      );
      const bolt = getByText("Bolt");
      const pointAt = mockHover(face);
      fireEvent.pointerOver(face, { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(1);
      pointAt(bolt);
      vi.spyOn(bolt.parentElement!, "querySelector").mockImplementation((selector) =>
        selector === "[data-card-hover-exempt]:hover" ? bolt : null);
      fireEvent.pointerOut(face, { pointerType: "mouse", relatedTarget: bolt });
      fireEvent.pointerOver(bolt, { pointerType: "mouse", relatedTarget: face });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1, hoveredObjectId: 20 });
      act(() => vi.advanceTimersByTime(50));
      expectNoPreview();
      act(() => vi.advanceTimersByTime(250));
      expect(useUiStore.getState().hoveredObjectId).toBeNull();
    });

    it("keeps the highlight when the dismissal poll reaches a keyword before the leave timer", () => {
      renderHook(usePreviewDismiss);
      const { face, symbol, trigger } = renderMarkers();
      const pointAt = mockHover(face);
      fireEvent.pointerOver(face, { pointerType: "mouse" });
      act(() => vi.advanceTimersByTime(580));
      fireEvent.pointerOut(face, { pointerType: "mouse", relatedTarget: symbol });
      fireEvent.pointerOver(symbol, { pointerType: "mouse", relatedTarget: face });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1, hoveredObjectId: 1 });

      pointAt(symbol);
      vi.spyOn(face, "querySelector").mockImplementation((selector) =>
        selector === "[data-card-hover-exempt]:hover" ? trigger : null);
      act(() => vi.advanceTimersByTime(20));
      expectNoPreview();
      expect(useUiStore.getState().hoveredObjectId).toBe(1);

      pointAt(null);
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().hoveredObjectId).toBeNull();
    });

    it("pins the keyword list without dismissing the Alt-pinned face preview", () => {
      renderHook(usePreviewDismiss);
      const { face, symbol } = renderMarkers();
      const pointAt = mockHover(face);
      fireEvent.pointerOver(face, { pointerType: "mouse" });
      act(() => useUiStore.getState().setAltHeld(true));
      pointAt(symbol);
      fireEvent.pointerOut(face, { pointerType: "mouse", relatedTarget: symbol });
      fireEvent.pointerOver(symbol, { pointerType: "mouse", relatedTarget: face });
      act(() => vi.advanceTimersByTime(60));
      vi.spyOn(document, "elementFromPoint").mockReturnValue(symbol);
      const mouse = { pointerType: "mouse", pointerId: 1, button: 0, isPrimary: true };
      fireEvent.pointerDown(symbol, mouse);
      fireEvent.pointerUp(symbol, mouse);
      fireEvent.click(symbol);
      expect(screen.getByRole("dialog")).toHaveTextContent("Flying");
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1, altHeld: true, hoveredObjectId: 1 });

      // The highlight check leaves a pinned preview alone, on the card and once the pointer is off it.
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1, altHeld: true, hoveredObjectId: 1 });
      pointAt(null);
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 1, altHeld: true, hoveredObjectId: null });
    });

    it("starts a fresh preview when the pen moves from a keyword onto the face", () => {
      const { face, symbol } = renderMarkers();
      fireEvent.pointerOver(symbol, { pointerType: "pen" });
      expectNoPreview();
      fireEvent.pointerOut(symbol, { pointerType: "pen", relatedTarget: face });
      fireEvent.pointerOver(face, { pointerType: "pen", relatedTarget: symbol });
      expectNoPreview();
      act(() => vi.advanceTimersByTime(MARKER_LIST_GRACE_MS));
      expect(useUiStore.getState().inspectedObjectId).toBe(1);
    });

    it("leaves the attachment preview when crossing directly to the host's status pill", () => {
      const { face } = renderMarkers();
      const attachment = face.querySelector<HTMLElement>('[data-permanent-card="2"]')!;
      const pill = screen.getByRole("button", { name: "Statuses of Test Creature" });
      fireEvent.pointerOver(attachment, { pointerType: "mouse" });
      expect(useUiStore.getState().inspectedObjectId).toBe(2);
      fireEvent.pointerOut(attachment, { pointerType: "mouse", relatedTarget: pill });
      fireEvent.pointerOver(pill, { pointerType: "mouse", relatedTarget: attachment });
      act(() => vi.advanceTimersByTime(100));
      expect(screen.getByRole("tooltip")).toHaveTextContent("Can't be blocked");
      expectNoPreview();
    });

    it("keeps a touch-pinned list open without a preview when a mouse enters the trigger", () => {
      const { trigger } = renderMarkers();
      const touch = { pointerId: 1, pointerType: "touch", isPrimary: true, button: 0 };
      fireEvent.pointerOver(trigger, touch);
      fireEvent.pointerDown(trigger, touch);
      fireEvent.pointerUp(trigger, touch);
      fireEvent.pointerOut(trigger, touch);
      fireEvent.click(trigger);
      expect(screen.getByRole("dialog")).toHaveTextContent("Flying");
      expectNoPreview();
      fireEvent.pointerOver(trigger, { pointerType: "mouse" });
      expect(screen.getByRole("dialog")).toHaveTextContent("Flying");
      expectNoPreview();
    });
  });

  it("restores host preview when moving from an attachment back to its host", () => {
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
    const attachment = container.querySelector('[data-object-id="2"]') as HTMLElement;

    fireEvent.pointerEnter(host, { pointerType: "mouse" });
    expect(useUiStore.getState().inspectedObjectId).toBe(1);

    fireEvent.pointerEnter(attachment, { pointerType: "mouse" });
    expect(useUiStore.getState().inspectedObjectId).toBe(2);

    fireEvent.pointerLeave(attachment, { pointerType: "mouse", relatedTarget: host });
    expect(useUiStore.getState().inspectedObjectId).toBe(1);
    expect(useUiStore.getState().hoveredObjectId).toBe(1);
  });

  // A remote-desktop session does not enumerate the local mouse as a HID, so the
  // guest browser reports no hover-capable input — while still delivering honest
  // `pointerenter` events with `pointerType: "mouse"`. Gating on the capability
  // query killed battlefield hover outright on those hosts; gating on the event's
  // own pointerType is what makes this environment work.
  it("previews on a host whose hover capability queries all report false", () => {
    window.matchMedia = ((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })) as unknown as typeof window.matchMedia;
    Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 0 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1920 });

    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.pointerEnter(host, { pointerType: "mouse" });

    expect(useUiStore.getState().inspectedObjectId).toBe(1);
    // The card-lift/z-index hover state is a second, independent symptom: it
    // rides on hoverObject, which only this inline gate calls.
    expect(useUiStore.getState().hoveredObjectId).toBe(1);
    expect(host.style.zIndex).toBe("80");

    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1024 });
  });

  it("clears the hover lift when the pointer leaves for a non-card element", () => {
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.pointerEnter(host, { pointerType: "mouse" });
    expect(useUiStore.getState().hoveredObjectId).toBe(1);

    fireEvent.pointerLeave(host, { pointerType: "mouse", relatedTarget: document.body });

    expect(useUiStore.getState().hoveredObjectId).toBeNull();
  });

  it("ignores a touch-synthesized pointer enter", () => {
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.pointerEnter(host, { pointerType: "touch" });

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().hoveredObjectId).toBeNull();
  });

  it("keeps a touch preview that covers the card under a stationary mouse", () => {
    vi.useFakeTimers();
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;
    // React reports a leave's destination only for an element it rendered.
    const overlay = render(<div data-card-preview data-testid="overlay" />).getByTestId("overlay");

    fireEvent.pointerEnter(host, { pointerType: "mouse" });
    fireEvent.pointerDown(host, {
      button: 0,
      clientX: 10,
      clientY: 10,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    act(() => vi.advanceTimersByTime(500));
    expect(useUiStore.getState().previewSticky).toBe(true);

    fireEvent.pointerLeave(host, { pointerType: "mouse", relatedTarget: overlay });
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBe(1);

    // Coming back onto the card must not turn the touch preview into a hover one.
    fireEvent.pointerEnter(host, { pointerType: "mouse" });
    fireEvent.pointerLeave(host, { pointerType: "mouse", relatedTarget: overlay });
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBe(1);

    fireEvent.pointerEnter(host, { pointerType: "mouse" });
    fireEvent.pointerLeave(host, { pointerType: "mouse", relatedTarget: document.body });
    act(() => vi.advanceTimersByTime(100));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    vi.useRealTimers();
  });

  it("still cancels the long-press timer through the merged pointer-leave handler", () => {
    // useLongPress owns an onPointerLeave of its own and the hover handler wins
    // the key collision, so it must delegate — otherwise the timer survives the
    // leave and opens a sticky preview over whatever the pointer moved on to.
    vi.useFakeTimers();
    const { container } = renderPermanent();
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.pointerDown(host, {
      button: 0,
      clientX: 10,
      clientY: 10,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    fireEvent.pointerLeave(host, { pointerId: 1, pointerType: "touch", relatedTarget: document.body });
    act(() => vi.advanceTimersByTime(500));

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().previewSticky).toBe(false);
    vi.useRealTimers();
  });

  it("targets the attached permanent itself when the attachment is clicked", () => {
    const { container } = renderPermanent(new Set([2]));
    const attachment = container.querySelector('[data-object-id="2"]') as HTMLElement;

    fireEvent.click(attachment);

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 2 } },
    });
  });

  // Fails if GameBoard.tsx:182 stops adding getWaitingForObjectChoiceIds(waitingFor) (gameStateView.ts:427's valid_attackers) to validTargetObjectIds.
  it("highlights and dispatches ChooseTarget for an attacker in an entry-blocking attacker choice's valid_attackers", () => {
    // CR 509.4: the engine offers the live attackers; the board click returns
    // the existing ChooseTarget object pick, not a declare-blockers action.
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    const { gameState, waitingFor } = entryBlockingAttackerState();
    useGameStore.setState({ gameState, waitingFor });

    const { container } = render(
      <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
    );

    expect(
      container.querySelector('[data-object-id="1"] [data-card-affordance-highlight="true"]'),
    ).toHaveClass("ring-lime-300");

    fireEvent.click(container.querySelector('[data-object-id="1"]') as HTMLElement);

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 1 } },
    });
  });

  // Fails if GameBoard.tsx:182 adds any battlefield permanent beyond gameStateView.ts:427's valid_attackers list to validTargetObjectIds.
  it("neither highlights nor dispatches ChooseTarget for a permanent outside the entry-blocking attacker choice's valid_attackers", () => {
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    const { gameState, waitingFor } = entryBlockingAttackerState();
    useGameStore.setState({ gameState, waitingFor });

    const { container } = render(
      <GameBoard effectiveMultiplayerBoardLayout="focused" oppHud={<div />} playerHud={<div />} />,
    );

    expect(
      container.querySelector('[data-object-id="4"] [data-card-affordance-highlight="true"]'),
    ).toBeNull();

    fireEvent.click(container.querySelector('[data-object-id="4"]') as HTMLElement);

    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("dispatches a target click even when a stale combat mode lingers during target selection", () => {
    // Regression: a spell's TargetSelection must win over a leftover
    // `combatMode` UI flag. PermanentCard routed combat clicks on `combatMode`
    // alone — unlike GroupedPermanent, which also requires the matching combat
    // WaitingFor (`waitingFor.type === "DeclareBlockers"`). So a stale
    // `combatMode` from a just-finished combat step swallowed bounce/target
    // clicks: targets glowed (validTargetObjectIds) but the click hit the dead
    // blocker branch and `ChooseTarget` never fired. Reported on Chain of Vapor
    // cast during combat.
    const gameState: GameState = {
      ...makeState(),
      waiting_for: buildTargetSelectionWaitingFor({
        data: {
          player: 0,
          pending_cast: buildPendingCast({ object_id: 99 }),
          target_slots: [],
          selection: buildTargetSelectionProgress({
            current_legal_targets: [{ Object: 1 }],
          }),
        },
      }),
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    const staleBlockerHandler = vi.fn();
    useUiStore.setState({
      combatMode: "blockers",
      combatClickHandler: staleBlockerHandler,
    });

    const { container } = renderPermanent(new Set([1]));
    const permanent = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.click(permanent);

    expect(staleBlockerHandler).not.toHaveBeenCalled();
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 1 } },
    });
  });

  it("outlines a valid target in lime over a stale blocker assignment", () => {
    // A stale `combatMode` can linger into TargetSelection (see the test above);
    // the target outline must still win over the leftover blocker ring.
    const gameState: GameState = {
      ...makeState(),
      waiting_for: buildTargetSelectionWaitingFor({
        data: {
          player: 0,
          pending_cast: buildPendingCast({ object_id: 99 }),
          target_slots: [],
          selection: buildTargetSelectionProgress({
            current_legal_targets: [{ Object: 1 }],
          }),
        },
      }),
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    const staleBlockerHandler = vi.fn();
    useUiStore.setState({
      combatMode: "blockers",
      blockerAssignments: new Map([[1, new Set([99])]]),
      combatClickHandler: staleBlockerHandler,
    });

    const { container } = renderPermanent(new Set([1]));

    const highlight = affordanceHighlightClass(container);
    expect(highlight).toContain("ring-lime-300");
    expect(highlight).not.toContain("sky-400");

    fireEvent.click(container.querySelector('[data-object-id="1"]') as HTMLElement);

    expect(staleBlockerHandler).not.toHaveBeenCalled();
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 1 } },
    });
  });

  it("directly targets the host (not the fan) when host and attachment are both legal targets", () => {
    act(() => {
      useUiStore.setState({ attachmentFanHostId: null });
    });
    // Both the host (1) and its attached Equipment (2) are legal targets. A
    // click on the host targets the host DIRECTLY — the fan is never forced.
    // (The attachment stays independently reachable via its peek, and the fan
    // is available on demand from the "⧉" badge — covered by the badge test.)
    const { container } = renderPermanent(new Set([1, 2]));
    const host = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.click(host);

    expect(useUiStore.getState().attachmentFanHostId).toBeNull();
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Object: 1 } },
    });
  });

  it("submits a single battlefield sacrifice choice from the board", () => {
    const gameState: GameState = {
      ...makeState(),
      waiting_for: {
        type: "EffectZoneChoice",
        data: {
          player: 0,
          cards: [1],
          count: 1,
          source_id: 99,
          effect_kind: "Sacrifice",
          zone: "Battlefield",
          destination: null,
        },
      },
    };
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
    });
    const { container } = renderPermanent(new Set(), new Set(), new Set([1]));
    const permanent = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.click(permanent);

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [1] },
    });
  });

  it("submits immediate board choices from the board", () => {
    const gameState: GameState = {
      ...makeState(),
      waiting_for: {
        type: "StationTarget",
        data: {
          player: 0,
          spacecraft_id: 9,
          eligible_creatures: [1],
        },
      },
    };
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
    });
    const { container } = renderPermanent(new Set(), new Set(), new Set([1]));
    const permanent = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.click(permanent);

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ActivateStation",
      data: { spacecraft_id: 9, creature_id: 1 },
    });
  });

  it("submits an authorized untap decision from the board", () => {
    const gameState: GameState = {
      ...makeState(),
      turn_decision_controller: 0,
      active_player: 1,
      waiting_for: { type: "UntapChoice", data: { player: 1, candidates: [1] } },
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    const { container } = renderPermanent(new Set(), new Set(), new Set([1]));

    fireEvent.click(container.querySelector('[data-object-id="1"]') as HTMLElement);

    expect(dispatchAction).toHaveBeenCalledWith({
      type: "ChooseUntap",
      data: { object_id: 1, untap: true },
    });
  });

  it("counts only active board-choice selections when enforcing count limits", () => {
    const gameState: GameState = {
      ...makeState(),
      waiting_for: {
        type: "PayCost",
        data: {
          player: 0,
          kind: { type: "ReturnToHand" },
          choices: [1],
          count: 1,
          min_count: 1,
          resume: {
            type: "Spell",
            Spell: {
              object_id: 9,
              card_id: 90,
              ability: { targets: [] },
              cost: { type: "NoCost" },
            },
          },
        },
      },
    };
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
    });
    useUiStore.setState({ selectedCardIds: [99] });
    const { container } = renderPermanent(new Set(), new Set(), new Set([1]));
    const permanent = container.querySelector('[data-object-id="1"]') as HTMLElement;

    fireEvent.click(permanent);

    expect(useUiStore.getState().selectedCardIds).toEqual([99, 1]);
  });

  it("renders action affordance highlights above the card face", () => {
    const { container } = renderPermanent(new Set([1]));
    const highlight = container.querySelector(
      '[data-card-affordance-highlight="true"]',
    );

    expect(highlight).toBeTruthy();
    expect(highlight?.className).toContain("absolute");
    expect(highlight?.className).toContain("z-30");
    expect(highlight?.className).toContain("pointer-events-none");
  });

  it("renders the summoning sickness art overlay when marked by the engine", () => {
    const gameState = makeState();
    gameState.objects[1] = {
      ...gameState.objects[1],
      has_summoning_sickness: true,
    };
    useGameStore.setState({ gameState });

    const { container } = renderPermanent();

    expect(container.querySelector('[data-summoning-sickness-underwater="true"]')).toBeTruthy();
  });

  it("marks an attacker with an arrow pointing at the defending side, and nothing else", () => {
    const { container, unmount } = renderPermanent();
    expect(container.querySelector("[data-attack-arrow]")).toBeNull();
    unmount();

    useUiStore.setState({ combatMode: "attackers", selectedAttackers: [1] });
    const selected = renderPermanent();
    expect(selected.container.querySelector("[data-attack-arrow]")?.getAttribute("data-attack-arrow")).toBe("up");
    expect(selected.container.querySelector("[data-attack-arrow] svg")?.getAttribute("class")).not.toContain("rotate-180");
  });

  it.each(["full_card", "art_crop"] as const)("draws the %s attack arrow past the card's leading edge, behind its face, turned by its drawing", (display) => {
    usePreferencesStore.setState({ battlefieldCardDisplay: display });
    const gameState = makeState();
    gameState.objects[1] = { ...gameState.objects[1], controller: 1 };
    useGameStore.setState({ gameState });
    useUiStore.setState({ combatMode: "attackers", selectedAttackers: [1] });

    const { container } = renderPermanent();
    const arrow = container.querySelector<HTMLElement>('[data-attack-arrow="down"]')!;

    // A turned box would pivot on the edge it grows from and land over the card: only the drawing turns.
    expect(arrow.className).not.toContain("rotate-180");
    expect(arrow.querySelector("svg")?.getAttribute("class")).toContain("rotate-180");
    // It hangs off the leading edge, under the face's own layer, and reaches at most a third of the card past it.
    expect(arrow.className).toContain("top-[94%]");
    expect(arrow.className).toContain("z-0");
    expect(arrow.style.bottom).toBe("calc(-1 * 34%)");
    expect(arrow.closest("[data-permanent-card]")?.querySelector(":scope > [data-attack-arrow]")).toBe(arrow);
  });

  it("does not render a selected attacker as tapped until the engine marks it tapped", () => {
    useUiStore.setState({
      combatMode: "attackers",
      selectedAttackers: [1],
    });

    const { container } = renderPermanent();

    expect(container.querySelector(".ms-tap")).toBeNull();

    act(() => {
      const gameState = useGameStore.getState().gameState!;
      useGameStore.setState({
        gameState: {
          ...gameState,
          objects: {
            ...gameState.objects,
            1: { ...gameState.objects[1], tapped: true },
          },
        },
      });
    });

    expect(container.querySelector(".ms-tap")).not.toBeNull();
  });

  it("opens the ability picker when a land has mana actions plus a non-mana activated ability", () => {
    const kessig = makeObject({
      id: 39,
      name: "Kessig Wolf Run",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: {
        supertypes: [],
        core_types: ["Land"],
        subtypes: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
      },
      mana_cost: { type: "NoCost" },
      color: [],
      base_color: [],
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Tap" },
          description: "{T}: Add {C}.",
          effect: {
            type: "Mana",
            produced: { type: "Colorless" },
          },
        },
        {
          kind: "Activated",
          cost: {
            type: "Composite",
            costs: [
              {
                type: "Mana",
                cost: { type: "Cost", shards: ["X", "Red", "Green"], generic: 0 },
              },
              { type: "Tap" },
            ],
          },
          description: "{X}{R}{G}, {T}: Target creature gets +X/+0 and gains trample until end of turn.",
          effect: { type: "GenericEffect" },
        },
      ] satisfies GameObject["abilities"],
    });

    const gameState: GameState = {
      ...makeState(),
      objects: { 39: kessig },
      battlefield: [39],
    };
    const manaAction: GameAction = {
      type: "TapLandForMana",
      data: {
        selection: {
          source: { object_id: 39, incarnation: 1 },
          ability_index: null,
          mana_type: "Green",
          output: { type: "Concrete", data: "Green" },
          atomic_combination: null,
          restrictions: [],
          penalty: "None",
          taps_for_mana: [],
        },
      },
    };
    const abilityAction = {
      type: "ActivateAbility",
      data: { source_id: 39, ability_index: 1 },
    } as const;

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [manaAction, abilityAction],
      legalActionsByObject: { 39: [manaAction, abilityAction] },
      spellCosts: {},
    });

    const { container } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set([39]),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set([39]),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={39} />
      </BoardInteractionContext.Provider>,
    );

    fireEvent.click(container.querySelector('[data-object-id="39"]') as HTMLElement);

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: 39,
      actions: [abilityAction, manaAction],
    });
  });

  it("opens the ability picker when a land has multiple mana abilities", () => {
    const holdout = makeObject({
      id: 40,
      name: "Holdout Settlement",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: {
        supertypes: [],
        core_types: ["Land"],
        subtypes: [],
      },
      mana_cost: { type: "NoCost" },
      color: [],
      base_color: [],
      // `is_mana_ability` is the engine-derived key (CR 605.1a) that BOTH
      // `deriveActivationAffordances` and `resolveObjectActivation` classify
      // with, so in production the affordance sets and the resolver's partition
      // can never disagree. This fixture asserts the mana-only affordance pair
      // below, so the abilities must carry the flag that produces it; without it
      // the fixture describes a state the engine cannot emit.
      abilities: [
        {
          kind: "Activated",
          is_mana_ability: true,
          cost: { type: "Tap" },
          description: "{T}: Add {C}.",
          effect: {
            type: "Mana",
            produced: { type: "Colorless" },
          },
        },
        {
          kind: "Activated",
          is_mana_ability: true,
          cost: {
            type: "Composite",
            costs: [
              { type: "Tap" },
              {
                type: "TapCreatures",
                count: 1,
              },
            ],
          },
          description: "{T}, Tap an untapped creature you control: Add one mana of any color.",
          effect: {
            type: "Mana",
            produced: {
              type: "AnyOneColor",
              count: { type: "Fixed", value: 1 },
              color_options: ["White", "Blue", "Black", "Red", "Green"],
            },
          },
        },
      ] satisfies GameObject["abilities"],
    });

    const gameState: GameState = {
      ...makeState(),
      objects: { 40: holdout },
      battlefield: [40],
    };
    const colorlessAction = {
      type: "ActivateAbility",
      data: { source_id: 40, ability_index: 0 },
    } as const;
    const anyColorAction = {
      type: "ActivateAbility",
      data: { source_id: 40, ability_index: 1 },
    } as const;

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [colorlessAction, anyColorAction],
      legalActionsByObject: { 40: [colorlessAction, anyColorAction] },
      spellCosts: {},
    });

    const { container } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set([40]),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={40} />
      </BoardInteractionContext.Provider>,
    );

    fireEvent.click(container.querySelector('[data-object-id="40"]') as HTMLElement);

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: 40,
      actions: [colorlessAction, anyColorAction],
    });
  });

  it("opens the ability picker when a convoke creature can pay colored or generic mana", () => {
    const helper = makeObject({
      id: 41,
      name: "Conclave Helper",
      color: ["Green"],
      base_color: ["Green"],
    });

    const gameState: GameState = {
      ...makeState(),
      objects: { 41: helper },
      battlefield: [41],
    };
    const genericAction = {
      type: "TapForConvoke",
      data: { object_id: 41, mana_type: "Colorless" },
    } as const;
    const greenAction = {
      type: "TapForConvoke",
      data: { object_id: 41, mana_type: "Green" },
    } as const;

    useGameStore.setState({
      gameState,
      waitingFor: {
        type: "ManaPayment",
        data: { player: 0, convoke_mode: "Convoke" },
      },
      legalActions: [genericAction, greenAction],
      legalActionsByObject: { 41: [genericAction, greenAction] },
      spellCosts: {},
    });

    const { container } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set([41]),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={41} />
      </BoardInteractionContext.Provider>,
    );

    fireEvent.click(container.querySelector('[data-object-id="41"]') as HTMLElement);

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: 41,
      actions: [genericAction, greenAction],
    });
  });

  it("renders face-down permanents with the card back in full-card mode", () => {
    const faceDownPermanent = makeObject({
      id: 54,
      name: "Shredder's Technique",
      face_down: true,
      color: [],
      base_color: [],
    });

    const gameState: GameState = {
      ...makeState(),
      objects: { 54: faceDownPermanent },
      battlefield: [54],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
    });

    const { getByLabelText } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={54} />
      </BoardInteractionContext.Provider>,
    );

    expect(getByLabelText("Face-down card")).toHaveAttribute("data-face-down", "true");
  });

  it("keeps the tile backed even when the engine projects the identity to this viewer (#7547)", () => {
    // The controller's peek lives in the hover preview; the battlefield tile
    // shows the cause marker exactly as the physical card lies face down.
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.objects[1].display_visible_to_viewer = true;
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    expect(screen.getByLabelText("Face-down card")).toHaveAttribute("data-face-down", "true");
  });

  it("dispatches the engine-provided turn-face-up action", () => {
    const gameState = makeState();
    gameState.objects[1].face_down = true;
    gameState.objects[1].display_visible_to_viewer = true;
    gameState.objects[1].attachments = [];
    const turnFaceUpAction = { type: "TurnFaceUp", data: { object_id: 1 } } as const;
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [turnFaceUpAction],
      legalActionsByObject: { 1: [turnFaceUpAction] },
      viewerInteraction: null,
    });

    const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([1]));

    fireEvent.click(container.querySelector('[data-object-id="1"]') as HTMLElement);

    expect(dispatchAction).toHaveBeenCalledWith(turnFaceUpAction);
  });

  it("forwards engine-provided token rules text and subtypes to the card image", () => {
    const lander = makeObject({
      id: 70,
      name: "Lander",
      display_source: "Token",
      power: null,
      toughness: null,
      base_power: null,
      base_toughness: null,
      card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Lander"] },
      color: [],
      base_color: [],
      token_rules_text:
        "{2}, {T}, Sacrifice this token: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.",
    } as Partial<GameObject>);

    const gameState: GameState = {
      ...makeState(),
      objects: { 70: lander },
      battlefield: [70],
    };

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
    });

    const { container } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={70} />
      </BoardInteractionContext.Provider>,
    );

    const image = container.querySelector("[data-oracle-text]") as HTMLElement;
    expect(image.getAttribute("data-oracle-text")).toContain("basic land");
    expect(image.getAttribute("data-token-subtypes")).toBe("Lander");
  });

  // #506: a lone card-consuming ActivateAbility (consumes_source true) must
  // surface the choice modal instead of auto-firing on a single click. With
  // the resolveSingleActionDispatch gate reverted this test fails — the
  // action auto-dispatches.
  it("opens the choice modal for a lone card-consuming activated ability", () => {
    const sacker = makeObject({
      id: 80,
      name: "Self-Sacrifice Permanent",
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Tap" },
          description: "Sacrifice this permanent: Draw a card.",
          effect: { type: "Draw" },
          consumes_source: true,
        },
      ] satisfies GameObject["abilities"],
    });

    const gameState: GameState = {
      ...makeState(),
      objects: { 80: sacker },
      battlefield: [80],
    };
    const abilityAction = {
      type: "ActivateAbility",
      data: { source_id: 80, ability_index: 0 },
    } as const;

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [abilityAction],
      legalActionsByObject: { 80: [abilityAction] },
      spellCosts: {},
    });

    const { container } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set([80]),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={80} />
      </BoardInteractionContext.Provider>,
    );

    fireEvent.click(container.querySelector('[data-object-id="80"]') as HTMLElement);

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({
      objectId: 80,
      actions: [abilityAction],
    });
  });

  // #506 guard: a lone benign activated ability (consumes_source false) must
  // still auto-dispatch — the fix does not regress repeatable tap abilities.
  it("auto-dispatches a lone benign activated ability", () => {
    const scryer = makeObject({
      id: 81,
      name: "Benign Scry Permanent",
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Tap" },
          description: "{T}: Scry 1.",
          effect: { type: "Scry" },
          consumes_source: false,
        },
      ] satisfies GameObject["abilities"],
    });

    const gameState: GameState = {
      ...makeState(),
      objects: { 81: scryer },
      battlefield: [81],
    };
    const abilityAction = {
      type: "ActivateAbility",
      data: { source_id: 81, ability_index: 0 },
    } as const;

    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [abilityAction],
      legalActionsByObject: { 81: [abilityAction] },
      spellCosts: {},
    });

    const { container } = render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set([81]),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds: new Set(),
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds: new Set(),
        }}
      >
        <PermanentCard objectId={81} />
      </BoardInteractionContext.Provider>,
    );

    fireEvent.click(container.querySelector('[data-object-id="81"]') as HTMLElement);

    expect(dispatchAction).toHaveBeenCalledWith(abilityAction);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  // Issue #6092: the engine-derived `blocked_abilities` read-out renders as a
  // badge with a localized reason. The frontend performs no game logic — it
  // reads the entries verbatim.
  it("renders the blocked-ability badge and localized reason from blocked_abilities", () => {
    const gameState = makeState();
    gameState.objects[1] = {
      ...gameState.objects[1],
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Tap" },
          description: "Tap ability",
          effect: { type: "Draw" },
        },
      ] satisfies GameObject["abilities"],
      blocked_abilities: [
        { ability_index: 0, sources: [1], type: "CantBeActivated" },
      ],
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    // Badge label (t("abilityBlock.badge")) and the localized CantBeActivated
    // reason both render.
    expect(screen.getAllByText("Blocked").length).toBeGreaterThan(0);
    expect(
      screen.getByText(/This ability can't be activated/),
    ).toBeInTheDocument();
    // Single-source name renders via preview.fromSource.
    expect(screen.getByText(/\(from Test Creature\)/)).toBeInTheDocument();
  });

  it("renders every prohibiting source when two sources block one ability", () => {
    const gameState = makeState();
    gameState.objects[10] = makeObject({ id: 10, name: "Needle A" });
    gameState.objects[11] = makeObject({ id: 11, name: "Needle B" });
    gameState.objects[1] = {
      ...gameState.objects[1],
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Tap" },
          description: "Tap ability",
          effect: { type: "Draw" },
        },
      ] satisfies GameObject["abilities"],
      blocked_abilities: [
        { ability_index: 0, sources: [10, 11], type: "CantBeActivated" },
      ],
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    // Both prohibiting source names render in the joined fromSource string.
    expect(screen.getByText(/\(from Needle A, Needle B\)/)).toBeInTheDocument();
  });

  it("renders a blocked-ability reason without throwing when the source is departed", () => {
    const gameState = makeState();
    gameState.objects[1] = {
      ...gameState.objects[1],
      abilities: [],
      // source 999 is not present in objects — the departed-source guard must
      // render the reason alone and never dereference a missing object.
      blocked_abilities: [
        { ability_index: 5, sources: [999], type: "Prohibited" },
      ],
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    expect(() => renderPermanent()).not.toThrow();
    expect(
      screen.getByText(/Activating this ability is prohibited/),
    ).toBeInTheDocument();
    // Departed source is dropped — no fromSource span renders.
    expect(screen.queryByText(/\(from/)).not.toBeInTheDocument();
  });

  // CR 201.5: the engine ships `~` as the self-reference token, so the blocked-ability
  // tooltip must bind it to the host object's name (mirrors CardPreview, the other
  // `blocked_abilities` consumer). Description is abridged from the reported Kilo board dump
  // (object 110) and asserted against this fixture's own name: the engine text continues "Its
  // controller may search their library for a basic land card, put it onto the battlefield,
  // then shuffle." — elided because that tail carries no `~` and so moves neither assertion.
  it("substitutes ~ with the source name in the blocked-ability tooltip", () => {
    const gameState = makeState();
    gameState.objects[1] = {
      ...gameState.objects[1],
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Tap" },
          description: "{T}, Sacrifice ~: Destroy target land.",
          effect: { type: "Destroy" },
        },
      ] satisfies GameObject["abilities"],
      blocked_abilities: [
        { ability_index: 0, sources: [1], type: "CantBeActivated" },
      ],
    };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });

    renderPermanent();

    // Reach-guard: the row rendered, so the negative below is not vacuous. `GameplayTooltip`
    // portals to document.body, hence the body-scoped negative.
    expect(
      screen.getByText(/\{T\}, Sacrifice Test Creature: Destroy target land\./),
    ).toBeInTheDocument();
    expect(document.body.textContent).not.toContain("~");
  });

  describe("flight veil", () => {
    const permanentNode = () =>
      document.querySelector<HTMLElement>('[data-permanent-card="1"]');

    beforeEach(() => {
      useAnimationStore.getState().clearQueue();
    });

    afterEach(() => {
      useAnimationStore.getState().clearQueue();
    });

    it("hides the permanent while its object is flight-veiled", () => {
      useAnimationStore.getState().veilFlight(1);

      renderPermanent();

      expect(permanentNode()!.style.visibility).toBe("hidden");
    });

    it("introduces no entrance when unveiled", () => {
      renderPermanent();

      expect(permanentNode()!.style.visibility).toBe("");
      expect(permanentNode()!.style.opacity).toBe("");
      expect(permanentNode()!.style.transform).toBe("");
    });

    it("keeps a veil applied after mount when the inline style is reset", () => {
      renderPermanent();

      act(() => useAnimationStore.getState().veilFlight(1));
      // What framer's layout projection does to a shared-layout element.
      permanentNode()!.style.visibility = "";
      expect(permanentNode()!.classList.contains("invisible")).toBe(true);

      act(() => useAnimationStore.getState().unveilFlight(1));
      expect(permanentNode()!.classList.contains("invisible")).toBe(false);
    });

    it("shows once the flight releases it", () => {
      useAnimationStore.getState().veilFlight(1);
      renderPermanent();

      act(() => useAnimationStore.getState().unveilFlight(1));

      expect(permanentNode()!.style.visibility).toBe("");
    });

    it("stays hidden while either the step veil or the flight veil holds it", () => {
      useAnimationStore.getState().veilObjects([1]);
      useAnimationStore.getState().veilFlight(1);
      renderPermanent();

      act(() => useAnimationStore.getState().advanceStep());
      expect(permanentNode()!.style.visibility).toBe("hidden");

      act(() => useAnimationStore.getState().unveilFlight(1));
      expect(permanentNode()!.style.visibility).toBe("");
    });

    it("still hides for the step veil alone", () => {
      useAnimationStore.getState().veilObjects([1]);

      renderPermanent();

      expect(permanentNode()!.style.visibility).toBe("hidden");
    });

    it("keeps a collapsed group's shared tile visible while another covered id is unveiled", () => {
      const ids = [101, 102, 103, 104, 105, 106];
      const soldiers = ids.map((id) =>
        gameObjectFactory.creature(1, 1).onBattlefield().named("Soldier").withId(id).colored("White").params({
          is_token: true,
          display_source: "Token" as const,
          card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Soldier"] },
        }).build(),
      );
      const gameState = buildGameState({
        objects: buildObjectMap(...soldiers),
        battlefield: ids,
        waiting_for: buildPriorityWaitingFor(),
      });
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      const { container } = render(<PermanentCard objectId={ids[0]} coveredIds={ids} />);
      const tile = container.querySelector<HTMLElement>(`[data-permanent-card="${ids[0]}"]`)!;

      act(() => useAnimationStore.getState().veilFlight(ids[0], "Battlefield"));
      expect(tile.style.visibility).not.toBe("hidden");

      act(() => {
        for (const id of ids) useAnimationStore.getState().veilFlight(id, "Battlefield");
      });
      expect(tile.style.visibility).toBe("hidden");
    });
  });

  describe("optional activation confirmation", () => {
    beforeEach(() => usePreferencesStore.setState({ confirmActivations: false }));

    afterEach(() => {
      usePreferencesStore.setState({ confirmActivations: false });
      act(() => useUiStore.setState({ pendingAbilityChoice: null }));
    });

    function seedPrintedActivation(mana = false): GameAction {
      const gameState = makeState();
      gameState.objects[1] = buildGameObject(mana ? {
        id: 1, zone: "Battlefield", name: "Sol Ring",
        card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
        mana_cost: { type: "Cost", shards: [], generic: 1 },
        abilities: [{
          kind: "Activated", is_mana_ability: true, cost: { type: "Tap" },
          description: "{T}: Add {C}{C}.",
          effect: { type: "Mana", produced: { type: "Fixed", colors: ["Colorless", "Colorless"] } },
        }],
      } : {
        id: 1, zone: "Battlefield", name: "Prodigal Pyromancer",
        card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Wizard"] },
        mana_cost: { type: "Cost", shards: ["Red"], generic: 2 },
        color: ["Red"], base_color: ["Red"],
        power: 1, toughness: 1, base_power: 1, base_toughness: 1,
        entered_battlefield_turn: null,
        abilities: [{
          kind: "Activated", cost: { type: "Tap" },
          description: "{T}: This creature deals 1 damage to any target.",
          effect: { type: "DealDamage", amount: { type: "Fixed", value: 1 }, target: { type: "Any" } },
        }],
      });
      gameState.battlefield = [1];
      const action: GameAction = {
        type: "ActivateAbility", data: { source_id: 1, ability_index: 0 },
      };
      useGameStore.setState({
        gameState, waitingFor: gameState.waiting_for,
        legalActions: [action], legalActionsByObject: { "1": [action] }, spellCosts: {},
      });
      return action;
    }

    it.each([false, true])("routes a lone printed activation with confirmation %s", (confirmActivations) => {
      const action = seedPrintedActivation();
      usePreferencesStore.setState({ confirmActivations });
      renderPermanent(new Set(), new Set(), new Set(), new Set([1]));
      fireEvent.click(screen.getByLabelText("Prodigal Pyromancer"));

      if (confirmActivations) {
        expect(dispatchAction).not.toHaveBeenCalled();
        expect(useUiStore.getState().pendingAbilityChoice).toEqual({ objectId: 1, actions: [action] });
      } else {
        expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(action);
        expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
      }
    });

    it("keeps Sol Ring's mana activation immediate with confirmation enabled", () => {
      const action = seedPrintedActivation(true);
      usePreferencesStore.setState({ confirmActivations: true });
      renderPermanent(new Set(), new Set(), new Set(), new Set(), new Set(), new Set([1]));
      fireEvent.click(screen.getByLabelText("Sol Ring"));
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(action);
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    });

    describe("activation-confirm ring", () => {
      const RING = "shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]";
      const ringOf = (container: HTMLElement) =>
        container.querySelector<HTMLElement>('[data-ability-choice-ring="true"]');

      it.each([false, true])("draws the approved chooser ring with passive activation rings %s", (showActivationRings) => {
        seedPrintedActivation();
        usePreferencesStore.setState({ confirmActivations: true });
        const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([1]), new Set(), new Set(), {}, showActivationRings);
        expect(ringOf(container)).toBeNull();
        expect(affordanceHighlightClass(container)?.includes("ring-cyan-400") ?? false).toBe(showActivationRings);

        fireEvent.click(screen.getByLabelText("Prodigal Pyromancer"));
        expect(affordanceHighlightClass(container)).toBeUndefined();
        const ring = ringOf(container);
        expect(ring).not.toBeNull();
        expect(ring).toHaveClass(RING, "pointer-events-none", "absolute", "inset-0");
        expect(ring).toHaveAttribute("aria-hidden", "true");
        expect(container.querySelector('[data-permanent-card="1"]')).toContainElement(ring);

        act(() => useUiStore.getState().setPendingAbilityChoice(null));
        expect(ringOf(container)).toBeNull();
        expect(affordanceHighlightClass(container)?.includes("ring-cyan-400") ?? false).toBe(showActivationRings);
      });

      it("keeps the ring while the chooser is peeked away and follows a replaced prompt", () => {
        seedPrintedActivation();
        usePreferencesStore.setState({ confirmActivations: true });
        const { container } = renderPermanent(new Set(), new Set(), new Set(), new Set([1]));
        fireEvent.click(screen.getByLabelText("Prodigal Pyromancer"));

        act(() => useUiStore.getState().setAbilityChoicePeeked(true));
        expect(ringOf(container)).not.toBeNull();

        act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: 99, actions: [] }));
        expect(ringOf(container)).toBeNull();
        act(() => useUiStore.setState({ abilityChoicePeeked: false }));
      });

      it("rings the pile's shown card when the chooser names another member of the pile", () => {
        seedPrintedActivation();
        const { container } = render(<PermanentCard objectId={1} coveredIds={[1, 7, 8]} />);
        expect(ringOf(container)).toBeNull();
        act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: 8, actions: [] }));
        expect(ringOf(container)).not.toBeNull();
        act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: 9, actions: [] }));
        expect(ringOf(container)).toBeNull();
      });

      // Freed from the Real has two activated abilities, so the engine publishes
      // no one-step fan pick for it and the second copy sits behind "+1". The
      // fan closes itself before it opens the chooser.
      it("shows and rings an attachment behind +N while its chooser is open", () => {
        const aura = (id: number) => makeObject({
          id,
          card_id: id * 100,
          attached_to: { type: "Object", data: 1 },
          attachments: [],
          name: "Freed from the Real",
          power: null,
          toughness: null,
          base_power: null,
          base_toughness: null,
          card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
        });
        const gameState = makeState();
        gameState.objects[1].attachments = [2, 4];
        gameState.objects[2] = aura(2);
        gameState.objects[4] = aura(4);
        gameState.battlefield = [1, 2, 4];
        useGameStore.setState({
          gameState, waitingFor: gameState.waiting_for, viewerInteraction: membershipOnly([2, 4]),
        });
        const { container } = renderPermanent();
        expect(container.querySelector('[data-permanent-card="4"]')).toBeNull();

        act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: 4, actions: [] }));
        expect(container.querySelectorAll('[data-ability-choice-ring="true"]')).toHaveLength(1);
        expect(container.querySelector('[data-permanent-card="4"]')).toContainElement(ringOf(container));

        act(() => useUiStore.getState().setPendingAbilityChoice(null));
        expect(container.querySelector('[data-permanent-card="4"]')).toBeNull();
      });
    });
  });

  describe("landing flight veil", () => {
    it("veils Llanowar Elves during its landing flight and releases the veil at landing while art is still loading", () => {
      // Llanowar Elves — “{T}: Add {G}.”
      const stackElves = gameObjectFactory.withId(1).named("Llanowar Elves").creature(1, 1).params({
        zone: "Stack", incarnation: 3, display_visible_to_viewer: true,
        mana_cost: { type: "Cost", shards: ["Green"], generic: 0 },
        abilities: [{
          kind: "Activated", is_mana_ability: true, cost: { type: "Tap" }, description: "{T}: Add {G}.",
          effect: { type: "Mana", produced: { type: "Fixed", colors: ["Green"] } },
        }],
      }).build();
      const battlefieldElves = { ...stackElves, zone: "Battlefield" as const, incarnation: 4 };
      const pre = buildGameState({
        players: buildPlayers([0, 1]),
        objects: {},
        stack: [buildStackEntry({ id: 1, source_id: 1, controller: 0 })],
        waiting_for: buildPriorityWaitingFor(),
      });
      const post = buildGameState({
        players: buildPlayers([0, 1]),
        objects: buildObjectMap(battlefieldElves),
        battlefield: [1],
        waiting_for: buildPriorityWaitingFor(),
      });
      const event: GameEvent = { type: "ZoneChanged", data: {
        object_id: 1, from: "Stack", to: "Battlefield", record: { entered_incarnation: 4 },
      } };
      const steps = normalizeEvents([event], { preEventState: pre, postEventState: post });
      const anchor = document.createElement("div");
      anchor.setAttribute("data-stack-entry", "1");
      anchor.getBoundingClientRect = () => new DOMRect(300, 200, 63, 88);
      Object.defineProperty(anchor, "offsetWidth", { value: 63 });
      Object.defineProperty(anchor, "offsetHeight", { value: 88 });
      document.body.appendChild(anchor);
      const manaAction: GameAction = { type: "ActivateAbility", data: { source_id: 1, ability_index: 0 } };
      const legalResult = buildLegalActionsResult({
        actions: [manaAction], legalActionsByObject: { "1": [manaAction] },
      });
      usePreferencesStore.setState({
        battlefieldCardDisplay: "full_card", cardAnimationStyle: "classic", vfxQuality: "full",
        animationSpeedMultiplier: 1, confirmActivations: false,
      });
      imageMock.src = null;
      imageMock.isLoading = true;
      act(() => {
        useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: 0 });
        useAnimationStore.getState().clearQueue();
        clearCardLandings();
      });
      const originalRect = HTMLElement.prototype.getBoundingClientRect;
      HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
        return this.getAttribute("data-permanent-card") === "1"
          ? new DOMRect(300, 120, 63, 88)
          : originalRect.call(this);
      };
      const originalWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetWidth");
      const originalHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight");
      Object.defineProperty(HTMLElement.prototype, "offsetWidth", {
        configurable: true,
        get: function (this: HTMLElement) { return this.getAttribute("data-permanent-card") === "1" ? 63 : 0; },
      });
      Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
        configurable: true,
        get: function (this: HTMLElement) { return this.getAttribute("data-permanent-card") === "1" ? 88 : 0; },
      });
      let unmount: (() => void) | undefined;
      try {
        vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"] });
        unmount = render(<>
          <BoardInteractionContext.Provider value={{
            activatableObjectIds: new Set([1]),
            blockableAttackerIds: new Set(),
            boardChoiceObjectIds: new Set(),
            committedAttackerIds: new Set(),
            committedBlockerIds: new Set(),
            incomingAttackerCounts: new Map(),
            manaTappableObjectIds: new Set([1]),
            selectableSacrificeObjectIds: new Set(),
            selectableManaCostCreatureIds: new Set(),
            showActivationRings: true,
            undoableTapObjectIds: new Set(),
            validAttackerIds: new Set(),
            validTargetObjectIds: new Set(),
          }}>
            <PermanentCard objectId={1} />
          </BoardInteractionContext.Provider>
          <AnimationOverlay containerRef={{ current: null }} />
        </>).unmount;
        act(() => {
          useAnimationStore.getState().setAnimationNewState(post);
          useAnimationStore.getState().enqueueSteps(steps, 1);
        });
        act(() => {
          useGameStore.getState().commitEngineSnapshot(
            { state: post, seq: 1, legalResult },
            { events: [event], presentedEvents: [event] },
          );
        });

        expect(document.querySelector("[data-board-card-flight='resolve-permanent']")).not.toBeNull();
        const flyingCard = document.querySelector<HTMLElement>('[data-permanent-card="1"]')!;
        expect(flyingCard.style.visibility).toBe("hidden");
        expect(flyingCard.classList.contains("invisible")).toBe(true);
        expect(imageMock.isLoading).toBe(true);
        for (let frame = 0; frame < 30; frame += 1) {
          act(() => { vi.advanceTimersByTime(16); });
        }
        expect(imageMock.isLoading).toBe(true);
        expect(document.querySelector("[data-board-card-flight='resolve-permanent']")).toBeNull();
        const landedCard = document.querySelector<HTMLElement>('[data-permanent-card="1"]')!;
        expect(landedCard.style.visibility).toBe("");
        expect(landedCard.classList.contains("invisible")).toBe(false);
        fireEvent.click(landedCard);
        expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(manaAction);
      } finally {
        unmount?.();
        vi.useRealTimers();
        imageMock.src = "/test.png";
        imageMock.isLoading = false;
        HTMLElement.prototype.getBoundingClientRect = originalRect;
        if (originalWidth) Object.defineProperty(HTMLElement.prototype, "offsetWidth", originalWidth);
        else Reflect.deleteProperty(HTMLElement.prototype, "offsetWidth");
        if (originalHeight) Object.defineProperty(HTMLElement.prototype, "offsetHeight", originalHeight);
        else Reflect.deleteProperty(HTMLElement.prototype, "offsetHeight");
        anchor.remove();
        act(() => useAnimationStore.getState().clearQueue());
      }
    });
  });
});

describe("PermanentCard choices under a controlled turn", () => {
  const BEAR_ID = 1;
  const EQUIPMENT_ID = 2;
  const ELVES_ID = 3;

  function seedControlledPrompt(waitingFor: WaitingFor, viewer: number): void {
    useMultiplayerStore.setState({ activePlayerId: viewer, isSpectator: false });
    setGameStoreForTest({
      gameMode: "online",
      gameState: buildGameState({
        players: buildPlayers([0, 1]),
        active_player: 1,
        priority_player: 0,
        turn_decision_controller: 0,
        objects: buildObjectMap(
          gameObjectFactory.withId(BEAR_ID).named("Grizzly Bears").creature(2, 2).ownedBy(1).onBattlefield().build(),
          gameObjectFactory.withId(EQUIPMENT_ID).named("Bonesplitter").artifact().ownedBy(1)
            .params({ card_types: { subtypes: ["Equipment"] } }).onBattlefield().build(),
          gameObjectFactory.withId(ELVES_ID).named("Llanowar Elves").creature(1, 1).ownedBy(1).onBattlefield().build(),
        ),
        battlefield: [BEAR_ID, EQUIPMENT_ID, ELVES_ID],
        waiting_for: waitingFor,
        derived: { unique_authorized_submitter: 0 },
      }),
      legalActions: [],
      legalActionsByObject: {},
      spellCosts: {},
    });
  }

  function renderBear(
    validTargetObjectIds: Set<number>,
    selectableManaCostCreatureIds: Set<number> = new Set(),
  ) {
    return render(
      <BoardInteractionContext.Provider
        value={{
          activatableObjectIds: new Set(),
          blockableAttackerIds: new Set(),
          boardChoiceObjectIds: new Set(),
          committedAttackerIds: new Set(),
          committedBlockerIds: new Set<number>(),
          incomingAttackerCounts: new Map(),
          manaTappableObjectIds: new Set(),
          selectableSacrificeObjectIds: new Set(),
          selectableManaCostCreatureIds,
          showActivationRings: true,
          undoableTapObjectIds: new Set(),
          validAttackerIds: new Set(),
          validTargetObjectIds,
        }}
      >
        <PermanentCard objectId={BEAR_ID} />
      </BoardInteractionContext.Provider>,
    );
  }

  const equipPrompt: WaitingFor = {
    type: "EquipTarget",
    data: { player: 1, equipment_id: EQUIPMENT_ID, valid_targets: [BEAR_ID, ELVES_ID] },
  };
  const tapCreaturesPrompt: WaitingFor = {
    type: "PayCost",
    data: {
      player: 1,
      kind: { type: "TapCreatures", mode: "Fixed" },
      choices: [BEAR_ID],
      count: 1,
      min_count: 1,
      resume: { type: "Resolution" },
    },
  };

  beforeEach(() => {
    useGameStore.getState().reset();
    useUiStore.setState({ selectedCardIds: [], debugInteractionMode: false });
    vi.mocked(dispatchAction).mockClear();
  });
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useUiStore.setState({ selectedCardIds: [] });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });

  it("dispatches Equip for the viewer who can act for the waiting state but is not its named seat", () => {
    seedControlledPrompt(equipPrompt, 0);
    const { container } = renderBear(new Set([BEAR_ID, ELVES_ID]));
    expect(affordanceHighlightClass(container)).toContain("ring-lime-300");
    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "Equip",
      data: { equipment_id: EQUIPMENT_ID, target_id: BEAR_ID },
    });
  });

  it("does not dispatch Equip for a viewer who cannot act for the waiting state", () => {
    seedControlledPrompt(equipPrompt, 1);
    const { container } = renderBear(new Set());
    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("toggles the tap-creatures choice for the viewer who can act for the waiting state but is not its named seat", () => {
    seedControlledPrompt(tapCreaturesPrompt, 0);
    const { container } = renderBear(new Set(), new Set([BEAR_ID]));
    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(useUiStore.getState().selectedCardIds).toEqual([BEAR_ID]);
  });

  it("does not toggle the tap-creatures choice for a viewer who cannot act for the waiting state", () => {
    seedControlledPrompt(tapCreaturesPrompt, 1);
    const { container } = renderBear(new Set(), new Set([BEAR_ID]));
    fireEvent.click(container.querySelector(`[data-object-id="${BEAR_ID}"]`)!);
    expect(useUiStore.getState().selectedCardIds).toEqual([]);
  });
});

describe("PermanentCard running P/T occurrence ownership", () => {
  // Giant Growth: "Target creature gets +3/+3 until end of turn."
  // Grizzly Bears is textless; only engine-supplied occurrence stamps are matched.
  const bear = (id: number, incarnation = 0) => Object.assign(
    gameObjectFactory.creature(2, 2).onBattlefield().named("Grizzly Bears").withId(id).build(), { incarnation },
  );
  const growth = (id: number, incarnation = 0): GameEvent => JSON.parse(JSON.stringify({
    type: "PowerToughnessChanged", data: { object_id: id, incarnation, kind: "BoundaryPresentation",
      power: 5, toughness: 5, power_delta: 3, toughness_delta: 3 },
  })) as GameEvent;
  let handles: { card: HTMLElement; animation: Animation }[];
  let prior: PropertyDescriptor | undefined;
  beforeEach(() => {
    handles = [];
    usePreferencesStore.setState({ vfxQuality: "full", cardAnimationStyle: "classic", animationSpeedMultiplier: 1 });
    prior = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
    Object.defineProperty(HTMLElement.prototype, "animate", { configurable: true, value: function(this: HTMLElement) {
      const animation = { onfinish: null, oncancel: null, cancel: vi.fn() } as unknown as Animation;
      handles.push({ card: this, animation }); return animation;
    } });
  });
  afterEach(() => {
    cleanup(); useAnimationStore.getState().clearQueue(); useGameStore.getState().reset(); vi.restoreAllMocks();
    if (prior) Object.defineProperty(HTMLElement.prototype, "animate", prior);
    else Reflect.deleteProperty(HTMLElement.prototype, "animate");
  });
  it.each(["full", "minimal"].flatMap(quality => ["member", "tokens", "directStamp", "root", "unmount"].map(reason => [quality, reason] as const)))(
    "retires a live %s/%s binding without another event (the number only when its object ended), leaving the unrelated creature alive", async (quality, reason) => {
      usePreferencesStore.setState({ vfxQuality: quality as "full" | "minimal" });
      const grouped = reason === "member" || reason === "tokens";
      act(() => useGameStore.setState({ gameState: gameStateFactory.withObjects(bear(80), bear(81, 2), bear(82)).build() }));
      const surface = (covered = [80, 81], rootKey = "initial", visible = true) => <>{visible && <PermanentCard key={rootKey} objectId={80} coveredIds={grouped ? covered : undefined} />}
        <PermanentCard objectId={82} /><AnimationOverlay containerRef={{ current: null }} /></>;
      const view = render(surface());
      act(() => useAnimationStore.getState().enqueueSteps(normalizeEvents([growth(grouped ? 81 : 80, grouped ? 2 : 0), growth(82)]), 1));
      expect(handles).toHaveLength(4);
      expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(2);
      // A same-occurrence update is not a new presentation and must retain both.
      act(() => useGameStore.setState({ gameState: gameStateFactory.withObjects(bear(80), bear(81, 2), bear(82)).build() }));
      expect(handles[0].animation.cancel).not.toHaveBeenCalled();
      const root = document.querySelector<HTMLElement>('[data-permanent-card][data-object-id="80"]')!;
      if (reason === "member") act(() => useGameStore.setState({ gameState: gameStateFactory.withObjects(bear(80), bear(81, 3), bear(82)).build() }));
      if (reason === "tokens") view.rerender(surface([80]));
      if (reason === "directStamp") root.dataset.objectIncarnation = "1";
      if (reason === "root") view.rerender(surface([80, 81], "replacement"));
      if (reason === "unmount") view.rerender(surface([80, 81], "initial", false));
      await act(async () => { await Promise.resolve(); });
      // The number lives in a fixed layer and ends only with its object; the halo ends with its element.
      const objectDied = reason === "member";
      expect(handles[0].animation.cancel).toHaveBeenCalledTimes(objectDied ? 1 : 0);
      expect(handles[1].animation.cancel).toHaveBeenCalledTimes(1);
      expect(handles[2].animation.cancel).not.toHaveBeenCalled();
      expect(handles[3].animation.cancel).not.toHaveBeenCalled();
      expect(document.querySelectorAll("[data-pt-float]")).toHaveLength(objectDied ? 1 : 2);
      expect(handles, "identity changes retire work, never restart it").toHaveLength(4);
      view.rerender(surface([80, 81], "fresh"));
      act(() => {
        useAnimationStore.getState().clearQueue();
        useAnimationStore.getState().enqueueSteps(normalizeEvents([
          growth(grouped ? 81 : 80, reason === "member" ? 3 : grouped ? 2 : 0),
        ]), 2);
      });
      expect(handles, "a fresh valid presentation on the new representative is eligible").toHaveLength(6);
    },
  );
});

describe("PermanentCard attachment tap posture", () => {
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
  });

  it("still renders a tapped attachment as tapped on a tapped host", () => {
    // Improvise / Waterbend tap the attachment itself: its own tap flag is
    // what sets its own angle, on a tapped host too.
    usePreferencesStore.setState({ tapRotation: "classic" });
    const gameState = makeState();
    gameState.objects[1] = { ...gameState.objects[1], tapped: true };
    gameState.objects[2] = { ...gameState.objects[2], tapped: true };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    const { container } = renderPermanent();
    const equipment = container.querySelector('[data-permanent-card="2"]') as HTMLElement;
    expect(equipment).not.toBeNull();
    expect(equipment.getAttribute("data-tap-angle")).toBe("90");
  });

  it("renders a tapped attachment as tapped on an untapped host", () => {
    usePreferencesStore.setState({ tapRotation: "classic" });
    const gameState = makeState();
    gameState.objects[2] = { ...gameState.objects[2], tapped: true };
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    const { container } = renderPermanent();
    const peek = container.querySelector("[data-attach-peek]") as HTMLElement;
    expect(peek).not.toBeNull();
    expect(peek.style.transform).not.toContain("rotate(");
    const equipment = container.querySelector('[data-permanent-card="2"]') as HTMLElement;
    expect(equipment).not.toBeNull();
    expect(equipment.getAttribute("data-tap-angle")).toBe("90");
  });
});
