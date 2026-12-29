/**
 * GamePage — ability-choice keyboard handoff.
 *
 * The ability chooser is the prompt the player is already answering, so it
 * takes keyboard focus when it opens and the real GamePage shortcut listener
 * (the mounted `useKeyboardShortcuts` instance) must leave Enter/Space to the
 * focused option rather than passing priority or toggling auto-pass.
 *
 * Heavy board/pane leaves are mocked so the suite exercises GamePage's own
 * module-private `AbilityChoiceModal` and the real `ChoiceModal`, but keeps the
 * real shortcut hook.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";
import type { ReactNode } from "react";

import { GamePage } from "../GamePage";
import type { ObjectAction } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { undoLastAction } from "../../game/dispatch.ts";

const ENGINE_ID = 9401 as const;
const ACTIVATION_ACTION: ObjectAction = {
  type: "ActivateAbility",
  data: { source_id: ENGINE_ID, ability_index: 0 },
};

const { dispatchMock, dispatchActionMock } = vi.hoisted(() => ({
  dispatchMock: vi.fn(),
  dispatchActionMock: vi.fn(),
}));

// ── Heavy dependency boundary ────────────────────────────────────────────────

vi.mock("../../providers/GameProvider", () => ({
  GameProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

vi.mock("../../game/sessionCleanup.ts", () => ({
  clearPromptOverlayState: vi.fn(),
}));

// The ability chooser's dispatch seam. Every GamePage consumer gets the same
// fn so a test can assert the exact action the focused option selected.
vi.mock("../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: dispatchActionMock,
  dispatchResolveAll: vi.fn(),
  processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(),
  undoLastAction: vi.fn(),
  currentSnapshot: new Map(),
}));

vi.mock("../../hooks/usePlayerId", async (importOriginal) => {
  // Spread the real module so pure helpers added later (e.g.
  // resolveDeclareAttackersOwner, consumed by the attacker controls) keep
  // working; only the seat/authorization reads stay mocked.
  const actual = await importOriginal<typeof import("../../hooks/usePlayerId")>();
  return {
    ...actual,
    usePlayerId: () => 0,
    usePerspectivePlayerId: () => 0,
    useCanActForWaitingState: () => true,
    // The shortcut listener calls this imperative form on the Space/priority
    // path. Omitting it made the Space case throw instead of reaching the
    // PassPriority branch the test is meant to rule out.
    getCanActForWaitingState: () => true,
    waitingPlayer: () => null,
    getPlayerId: () => 0,
  };
});

vi.mock("../../hooks/useIsMobile", () => ({
  useIsMobile: () => false,
  useIsCompactHeight: () => false,
}));

vi.mock("../../audio/useAudioContext", () => ({
  useAudioContext: () => undefined,
}));

vi.mock("../../hooks/useGameplayPreferencesSync", () => ({
  useGameplayPreferencesSync: () => undefined,
}));

vi.mock("../../components/board/BattlefieldBackground", () => ({
  BattlefieldBackground: () => null,
}));

vi.mock("../../components/stack/StackDisplay", () => ({
  StackDisplay: () => null,
}));

vi.mock("../../components/debug/DebugPanel", () => ({
  DebugPanel: () => null,
}));

vi.mock("../../components/hud/HUD", () => ({
  HUD: () => null,
}));

// The board draws nothing here. At this desktop size the real board leaves the
// viewer's command zone to the rail's commander home, and GamePage draws that home
// with the real CommandDock: the commander button and the emblem chip the keyboard
// and activation tests drive.
vi.mock("../../components/board/GameBoard", () => ({
  GameBoard: () => null,
}));

// Art resolution is a leaf beside the keyboard path; no network in these tests.
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({
    src: null,
    isLoading: false,
    rungs: undefined,
    advanceFailedSource: () => undefined,
    ownerFace: undefined,
  }),
}));

vi.mock("../../components/hand/PlayerHand", () => ({
  PlayerHand: () => null,
}));

vi.mock("../../components/hand/MobileHandDrawer", () => ({
  MobileHandDrawer: () => null,
}));

vi.mock("../../components/modal/EngineLostModal", () => ({
  EngineLostModal: () => null,
}));

vi.mock("../../components/modal/CardDataMissingModal", () => ({
  CardDataMissingModal: () => null,
}));

// The chooser's card art is a leaf beside the keyboard path under test.
vi.mock("../../components/modal/CardTextboxPreview.tsx", () => ({
  CardTextboxPreview: () => null,
}));

vi.mock("../../stores/draftStore", () => ({
  useDraftStore: vi.fn(() => ({
    phase: "idle",
    pool: [],
    picks: [],
    packs: [],
    currentPack: null,
    currentPickIndex: 0,
    draftComplete: false,
  })),
}));

vi.mock("../../services/quickDraftPersistence", () => ({
  loadActiveQuickDraft: vi.fn(() => null),
  saveQuickDraftRun: vi.fn(),
  deleteQuickDraftRun: vi.fn(),
}));

vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  createDraftAdapter: vi.fn(),
}));

vi.mock("../../components/chrome/GameMenu", () => ({
  GameMenu: () => <button type="button">Game menu</button>,
}));

vi.mock("../../components/multiplayer/ConcedeDialog", () => ({
  ConcedeDialog: () => null,
}));

vi.mock("../../hooks/useCardDataMeta", () => ({
  useCardDataMeta: () => null,
  formatRelativeDate: () => "",
}));

// ── Helpers ──────────────────────────────────────────────────────────────────

function gamePageElement() {
  return (
    <MemoryRouter initialEntries={["/game/test-game-123?mode=ai"]}>
      <Routes>
        <Route path="/game/:id" element={<GamePage />} />
        <Route path="/" element={<div>Home</div>} />
      </Routes>
    </MemoryRouter>
  );
}

/**
 * Seed a board whose ability chooser is open on one lone activation.
 *
 * The card and its ability are synthetic — not a printed card. The chooser is
 * seeded directly through `useUiStore.pendingAbilityChoice` so these tests
 * exercise the modal's keyboard routing without deriving the action from the
 * board. The ability still has a real Activated shape with a {1} generic mana
 * cost; the option label renders from its `description`.
 */
function seedChooser() {
  const engine = gameObjectFactory
    .creature(2, 2)
    .onBattlefield()
    .withId(ENGINE_ID)
    .ownedBy(0)
    // Synthetic/fictional name: this is not a printed card.
    .named("Test Costly Engine")
    .build({
      abilities: [
        {
          kind: "Activated",
          cost: { type: "Mana", cost: { type: "Cost", shards: [], generic: 1 } },
          description: "{1}: Draw a card.",
          effect: { type: "Draw" },
        },
      ],
    });
  const gameState = gameStateFactory
    .withPlayers(0, 1)
    .withObjects(engine)
    .priority(0)
    .build();
  // The engine publishes the object's action; the chooser stays open only while it does.
  setGameStoreForTest({
    gameState,
    legalActionsByObject: { [String(ENGINE_ID)]: [ACTIVATION_ACTION] },
  });
  act(() => {
    useUiStore.setState({
      pendingAbilityChoice: { objectId: ENGINE_ID, actions: [ACTIVATION_ACTION] },
    });
  });
}

/** The chooser's only option, found by the effect text it renders. */
function chooserOption(): HTMLElement {
  const option = screen
    .getAllByRole("button")
    .find((button) => button.textContent?.includes("Draw a card"));
  expect(option, "the ability option must be rendered").toBeDefined();
  return option as HTMLElement;
}

async function focusedChooserOption(): Promise<HTMLElement> {
  await waitFor(() => expect(chooserOption()).toHaveFocus());
  return chooserOption();
}

// Focus and dispatch are the observable; unmounted dialogs must not leak state.
beforeEach(() => {
  dispatchMock.mockReset();
  dispatchActionMock.mockReset();
  dispatchActionMock.mockResolvedValue(undefined);
  useMultiplayerStore.setState({
    serverInfo: null,
    activePlayerId: null,
    playerNames: new Map(),
    playerAvatars: new Map(),
    connectionStatus: "disconnected",
    isSpectator: false,
    toasts: new Map(),
    hostGameCode: null,
    hostingStatus: "idle",
    playerSlots: [],
    stateWithheld: null,
    actionPending: false,
  });
  setGameStoreForTest({
    gameId: "test-game-123",
    gameMode: "ai",
    legalActions: [{ type: "PassPriority" }],
    legalActionsByObject: {},
    spellCosts: {},
    activationBlockReasons: {},
    autoPassRecommended: false,
    viewerInteraction: null,
    adapter: null,
    stateHistory: [],
  });
  act(() => useUiStore.setState({ pendingAbilityChoice: null }));
  usePreferencesStore.setState({
    confirmActivations: false,
    multiplayerBoardLayout: "focused",
    multiplayerSplitLayoutNudgeDismissed: true,
  });
});

afterEach(() => {
  cleanup();
  useGameStore.setState({
    gameId: null,
    gameMode: null,
    gameState: null,
    waitingFor: null,
    legalActions: [],
  });
  useUiStore.setState({ pendingAbilityChoice: null });
  usePreferencesStore.setState({ confirmActivations: false });
});

// CR 606.1: loyalty abilities, offered together by the real ability chooser.
const JACE_ABILITIES = [
  { loyalty: 2, description: "+2: Each player draws a card." },
  { loyalty: -1, description: "\u22121: Target player draws a card." },
  { loyalty: -10, description: "\u221210: Target player mills twenty cards." },
];
const JACE_ACTIONS: ObjectAction[] = JACE_ABILITIES.map((_, ability_index) => ({
  type: "ActivateAbility",
  data: { source_id: ENGINE_ID, ability_index },
}));

/** A board with Jace Beleren; `openChooser` asks for one of its three abilities. */
function seedJace() {
  const jace = gameObjectFactory
    .creature(0, 0)
    .onBattlefield()
    .withId(ENGINE_ID)
    .ownedBy(0)
    .named("Jace Beleren")
    .build({
      card_types: { supertypes: ["Legendary"], core_types: ["Planeswalker"], subtypes: ["Jace"] },
      loyalty: 10,
      abilities: JACE_ABILITIES.map(({ loyalty, description }) => ({
        kind: "Activated",
        cost: { type: "Loyalty", amount: loyalty },
        description,
        effect: { type: "Draw" },
      })),
    });
  setGameStoreForTest({
    gameState: gameStateFactory.withPlayers(0, 1).withObjects(jace).priority(0).build(),
    legalActionsByObject: { [String(ENGINE_ID)]: JACE_ACTIONS },
  });
}

function openChooser() {
  act(() => {
    useUiStore.setState({ pendingAbilityChoice: { objectId: ENGINE_ID, actions: JACE_ACTIONS } });
  });
}

function row(index: number): HTMLElement {
  const text = JACE_ABILITIES[index].description.split(": ")[1];
  return screen.getByRole("button", { name: new RegExp(text) });
}

describe("GamePage — a held key in the open ability chooser", () => {
  const repeatOn = (element: Element, key: " " | "Enter") =>
    fireEvent.keyDown(element, { key, code: key === " " ? "Space" : "Enter", repeat: true });
  const chosen = () => dispatchMock.mock.calls.map(([action]) => action);
  const passes = () =>
    dispatchActionMock.mock.calls.filter(([action]) => action.type === "PassPriority").length;

  async function openOnRow(user: ReturnType<typeof userEvent.setup>, index: number) {
    seedJace();
    render(gamePageElement());
    openChooser();
    await waitFor(() => expect(row(0)).toHaveFocus());
    for (let i = 0; i < index; i++) await user.tab();
    expect(row(index)).toHaveFocus();
  }

  it.each([
    { way: "down", from: 0, to: 1 },
    { way: "up", from: 2, to: 1 },
  ])("moving a held Space $way the list chooses nothing, and the next Space chooses once", async ({ from, to }) => {
    const user = userEvent.setup();
    await openOnRow(user, from);

    await user.keyboard("[Space>]");
    await user.tab({ shift: to < from });
    expect(row(to)).toHaveFocus();
    expect(repeatOn(row(to), " ")).toBe(false);
    await user.keyboard("[/Space]");
    expect(chosen()).toEqual([]);

    await user.keyboard(" ");
    expect(chosen()).toEqual([JACE_ACTIONS[to]]);
    expect(passes()).toBe(0);
  });

  it.each([
    { way: "down", from: 0, to: 1 },
    { way: "up", from: 2, to: 1 },
  ])("moving a held Space $way and back after release leaves the first row usable", async ({ from, to }) => {
    const user = userEvent.setup();
    await openOnRow(user, from);

    await user.keyboard("[Space>]");
    repeatOn(row(from), " ");
    await user.tab({ shift: to < from });
    await user.keyboard("[/Space]");
    await user.tab({ shift: to > from });
    await user.keyboard(" ");

    expect(chosen()).toEqual([JACE_ACTIONS[from]]);
  });

  it.each([
    { way: "down", from: 0, to: 1 },
    { way: "up", from: 2, to: 1 },
  ])("a held Enter chooses row $from once, and its repeats do nothing after the chooser closes", async ({ from, to }) => {
    const user = userEvent.setup();
    await openOnRow(user, from);

    await user.keyboard("{Enter>}");
    await user.tab({ shift: to < from });
    repeatOn(document.activeElement ?? document.body, "Enter");
    await user.keyboard("{/Enter}");

    expect(chosen()).toEqual([JACE_ACTIONS[from]]);
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  it("a held Space released after the chooser closes chooses nothing and passes nothing", async () => {
    const user = userEvent.setup();
    await openOnRow(user, 0);

    await user.keyboard("[Space>]");
    await user.tab();
    repeatOn(row(1), " ");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    await user.keyboard("[/Space]");
    expect(chosen()).toEqual([]);
    expect(passes()).toBe(0);

    // The next press is the board's again.
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    await user.keyboard(" ");
    expect(passes()).toBe(1);
  });

  it.each([" ", "Enter"] as const)(
    "a %j already held on the board chooses nothing when the chooser opens under it",
    async (key) => {
      const user = userEvent.setup();
      seedJace();
      render(gamePageElement());
      const hold = key === " " ? "[Space>]" : "{Enter>}";
      const release = key === " " ? "[/Space]" : "{/Enter}";

      await user.keyboard(hold);
      openChooser();
      await waitFor(() => expect(row(0)).toHaveFocus());
      expect(repeatOn(row(0), key)).toBe(false);
      await user.keyboard(release);
      expect(chosen()).toEqual([]);

      await user.keyboard(key === " " ? " " : "{Enter}");
      expect(chosen()).toEqual([JACE_ACTIONS[0]]);
    },
  );
});

describe("GamePage — ability chooser keyboard handoff", () => {
  /** The commander in the command zone, with one legal ninjutsu to return one attacker. */
  function seedCommanderNinjutsu() {
    const commander = gameObjectFactory
      .commander()
      .withId(ENGINE_ID)
      .named("Test Ninja Commander")
      .build({ keywords: [{ CommanderNinjutsu: { type: "Cost", shards: ["Blue", "Black"], generic: 0 } }] });
    const attacker = gameObjectFactory.creature().withId(ENGINE_ID + 1)
      .named("Test Unblocked Attacker")
      .build();
    const action: ObjectAction = {
      type: "ActivateNinjutsu",
      data: { ninjutsu_object_id: commander.id, creature_to_return: attacker.id },
    };
    const gameState = gameStateFactory.commander()
      .withPlayers(0, 1)
      .withObjects(commander, attacker)
      .priority(0)
      .build({ command_zone: [commander.id] });
    setGameStoreForTest({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActionsByObject: { [String(commander.id)]: [action] },
    });
    return { commander, action };
  }

  function commanderControl(): HTMLElement {
    const control = document.querySelector<HTMLElement>(`button[data-object-id="${ENGINE_ID}"]`);
    expect(control, "the real commander control must be rendered").not.toBeNull();
    return control as HTMLElement;
  }

  it("opens the commander ninjutsu chooser from the real commander control, guards it, and dispatches on a fresh Enter", async () => {
    const { action } = seedCommanderNinjutsu();
    usePreferencesStore.setState({ confirmActivations: true });

    const clock = vi.spyOn(performance, "now").mockReturnValue(0);
    try {
      const user = userEvent.setup();
      render(gamePageElement());
      // The lone ninjutsu is not dispatched: pressing the control opens the chooser.
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
      fireEvent.click(commanderControl());
      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(useUiStore.getState().pendingAbilityChoice).toEqual({
        objectId: ENGINE_ID,
        actions: [action],
      });

      const option = await screen.findByRole("button", { name: /Ninjutsu — return Test Unblocked Attacker/ });
      await waitFor(() => expect(option).toHaveFocus());

      fireEvent.click(option, { detail: 1 });
      expect(dispatchMock).not.toHaveBeenCalled();

      await user.keyboard("{Enter}");
      expect(dispatchMock).toHaveBeenCalledTimes(1);
      expect(dispatchMock).toHaveBeenCalledWith(action);
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    } finally {
      clock.mockRestore();
    }
  });

  it("dispatches the lone commander ninjutsu at once with the setting off", () => {
    const { action } = seedCommanderNinjutsu();
    render(gamePageElement());

    fireEvent.click(commanderControl());

    expect(dispatchActionMock).toHaveBeenCalledWith(action);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("starts a fresh guard when the same commander is chosen again while its chooser is open", async () => {
    seedCommanderNinjutsu();
    usePreferencesStore.setState({ confirmActivations: true });
    let now = 0;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
    try {
      render(gamePageElement());
      fireEvent.click(commanderControl());
      const first = await screen.findByRole("button", { name: /Ninjutsu — return Test Unblocked Attacker/ });
      await waitFor(() => expect(first).toHaveFocus());

      // The first guard has long run out when the same permanent is chosen again.
      now = 2_000;
      fireEvent.click(commanderControl());
      const second = await screen.findByRole("button", { name: /Ninjutsu — return Test Unblocked Attacker/ });
      fireEvent.click(second, { detail: 1 });
      expect(dispatchMock).not.toHaveBeenCalled();

      now = 2_000 + 600;
      fireEvent.click(second, { detail: 1 });
      expect(dispatchMock).toHaveBeenCalledTimes(1);
    } finally {
      clock.mockRestore();
    }
  });

  it("does not reopen a dismissed chooser from the emblem while its Space is still held", async () => {
    const emblem = gameObjectFactory
      .creature()
      .withId(ENGINE_ID + 10)
      .named("Emblem")
      .build({
        zone: "Command",
        is_emblem: true,
        controller: 0,
        owner: 0,
        card_types: { supertypes: [], core_types: [], subtypes: [] },
        abilities: [
          {
            kind: "Activated",
            cost: { type: "Mana", cost: { type: "Cost", shards: [], generic: 1 } },
            description: "{X}, Discard a card: Create a token.",
            effect: { type: "Draw" },
          },
        ],
      });
    const emblemAction: ObjectAction = {
      type: "ActivateAbility",
      data: { source_id: emblem.id, ability_index: 0 },
    };
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(emblem)
      .priority(0)
      .build({ command_zone: [emblem.id] });
    setGameStoreForTest({
      gameState,
      waitingFor: gameState.waiting_for,
      legalActionsByObject: { [String(emblem.id)]: [emblemAction] },
    });
    usePreferencesStore.setState({ confirmActivations: true });
    render(gamePageElement());

    const chip = screen.getByTestId("emblem-card");
    chip.focus();
    // Space goes down on the focused emblem: it opens the chooser.
    fireEvent.keyDown(chip, { key: " ", code: "Space" });
    const option = within(await screen.findByRole("dialog")).getByRole("button", { name: /Create a token/ });
    await waitFor(() => expect(option).toHaveFocus());
    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();

    // Still held: the repeat lands in the chooser, then Escape closes it.
    fireEvent.keyDown(option, { key: " ", code: "Space", repeat: true });
    fireEvent.keyDown(option, { key: "Escape" });
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    await waitFor(() => expect(chip).toHaveFocus());
    const promptsBefore = useUiStore.getState().abilityChoicePromptSeq;

    // The next repeat reaches the emblem, whose own key handler must not run.
    expect(fireEvent.keyDown(chip, { key: " ", code: "Space", repeat: true })).toBe(false);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    expect(useUiStore.getState().abilityChoicePromptSeq).toBe(promptsBefore);

    // After release a fresh press opens it again.
    fireEvent.keyUp(chip, { key: " ", code: "Space" });
    fireEvent.keyDown(chip, { key: " ", code: "Space" });
    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();
  });

  it("focuses the first option and confirms it with a fresh Enter without passing priority or arming auto-pass", async () => {
    // The confirm guard is armed: keyboard activation must not be delayed by it.
    usePreferencesStore.setState({ confirmActivations: true });
    seedChooser();
    const user = userEvent.setup();
    render(gamePageElement());

    await focusedChooserOption();
    expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
    await user.keyboard("{Enter}");

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(ACTIVATION_ACTION);
    expect(dispatchActionMock).not.toHaveBeenCalledWith({ type: "PassPriority" });
    expect(dispatchActionMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "SetAutoPass" }),
    );
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("focuses the first option and confirms it with a fresh Space without passing priority or arming auto-pass", async () => {
    usePreferencesStore.setState({ confirmActivations: true });
    seedChooser();
    const user = userEvent.setup();
    render(gamePageElement());

    await focusedChooserOption();
    expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
    await user.keyboard(" ");

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(ACTIVATION_ACTION);
    expect(dispatchActionMock).not.toHaveBeenCalledWith({ type: "PassPriority" });
    expect(dispatchActionMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "SetAutoPass" }),
    );
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("leaves a held Enter to the focused option instead of confirming it or toggling auto-pass", async () => {
    // The chooser is open under a Priority prompt for the local seat, so the
    // real Space/Enter shortcut branch is live. A key already down when the
    // chooser opens auto-repeats; the repeat must neither activate the focused
    // row nor reach the shortcut listener behind the dialog.
    seedChooser();
    const user = userEvent.setup();
    render(gamePageElement());
    const option = await focusedChooserOption();

    fireEvent.keyDown(option, { key: "Enter", code: "Enter" });
    fireEvent.keyDown(option, { key: "Enter", code: "Enter", repeat: true });
    fireEvent.click(option);

    expect(dispatchMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();

    // A repeat that lands outside the dialog (focus not yet handed over, or
    // the row it started on is gone) reaches the window listener, not the
    // FocusScope. It must still not toggle auto-pass while the chooser is open.
    act(() => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", code: "Enter", repeat: true }),
      );
    });
    expect(dispatchActionMock).not.toHaveBeenCalledWith({ type: "PassPriority" });
    expect(dispatchActionMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "SetAutoPass" }),
    );

    // Releasing the key re-arms it: a fresh press confirms as before.
    fireEvent.keyUp(option, { key: "Enter", code: "Enter" });
    fireEvent.keyUp(window, { key: "Enter", code: "Enter" });
    await user.keyboard("{Enter}");

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(ACTIVATION_ACTION);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("leaves a held Space to the focused option instead of passing priority", async () => {
    // Same Priority prompt and same held key, but Space is the shortcut's other
    // activation key. With the chooser open it must not reach PassPriority.
    seedChooser();
    const user = userEvent.setup();
    render(gamePageElement());
    const option = await focusedChooserOption();

    fireEvent.keyDown(option, { key: " ", code: "Space" });
    fireEvent.keyDown(option, { key: " ", code: "Space", repeat: true });
    fireEvent.click(option);

    expect(dispatchMock).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();

    // The repeat outside the dialog is the one that would otherwise reach
    // PassPriority. Removing the guard must fail this assertion.
    act(() => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: " ", code: "Space", repeat: true }),
      );
    });
    expect(dispatchActionMock).not.toHaveBeenCalledWith({ type: "PassPriority" });
    expect(dispatchActionMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "SetAutoPass" }),
    );

    fireEvent.keyUp(option, { key: " ", code: "Space" });
    fireEvent.keyUp(window, { key: " ", code: "Space" });
    await user.keyboard(" ");

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(ACTIVATION_ACTION);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });

  it("clears a chooser whose object vanished, and Enter then reaches the shortcut", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    // The prompt names an object the board no longer has — an undo or restore
    // replaced the game underneath it. Rendering the board without that object
    // must drop the prompt rather than leave its overlay swallowing input.
    const state = useGameStore.getState().gameState!;
    const remainingObjects = { ...state.objects };
    delete remainingObjects[ENGINE_ID];
    act(() => useGameStore.setState({ gameState: { ...state, objects: remainingObjects } }));

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());

    // With the chooser gone, Enter is an ordinary shortcut again.
    const enter = new KeyboardEvent("keydown", { key: "Enter", cancelable: true });
    act(() => {
      window.dispatchEvent(enter);
    });

    expect(enter.defaultPrevented).toBe(true);
    expect(dispatchActionMock).toHaveBeenCalledWith(
      expect.objectContaining({ type: "SetAutoPass" }),
    );
  });

  it("closes a chooser whose source is still in the game but no longer offers the action", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    // Destroyed into the graveyard: the object keeps its id, but the engine
    // publishes nothing for it any more.
    act(() => useGameStore.setState({ legalActionsByObject: {} }));

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("closes a chooser when the destroyed card offers another action under the same id", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    // Modelled on Fatestitcher ("{T}: You may tap or untap another target
    // permanent." and "Unearth {U}"), played by the synthetic object: it dies,
    // and the same object id is in the graveyard, where the engine publishes
    // Unearth (CR 702.84a) and no longer the activated ability.
    const UNEARTH: ObjectAction = {
      type: "ActivateAbility",
      data: { source_id: ENGINE_ID, ability_index: 1 },
    };
    const state = useGameStore.getState().gameState!;
    act(() =>
      useGameStore.setState({
        gameState: {
          ...state,
          objects: {
            ...state.objects,
            [ENGINE_ID]: { ...state.objects[ENGINE_ID], zone: "Graveyard", incarnation: 1 },
          },
        },
        legalActionsByObject: { [String(ENGINE_ID)]: [UNEARTH] },
      }),
    );

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("closes a chooser when the object left and returned with its action list unchanged", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    // Modelled on Flicker of Fate ("Exile target creature or enchantment, then
    // return it to the battlefield under its owner's control."): both moves fit
    // in one snapshot, so the id, zone and published action are all unchanged
    // and only the incarnation differs (CR 400.7).
    const state = useGameStore.getState().gameState!;
    act(() =>
      useGameStore.setState({
        gameState: {
          ...state,
          objects: { ...state.objects, [ENGINE_ID]: { ...state.objects[ENGINE_ID], incarnation: 1 } },
        },
      }),
    );

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("closes a chooser when its action is withdrawn and the same object offers another", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    // Same object, same incarnation, and it still has an action: only comparing
    // the offered action with the published ones can close this prompt.
    const OTHER: ObjectAction = {
      type: "ActivateAbility",
      data: { source_id: ENGINE_ID, ability_index: 1 },
    };
    act(() => useGameStore.setState({ legalActionsByObject: { [String(ENGINE_ID)]: [OTHER] } }));

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("keeps a chooser open while its offered actions are still published", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    // An unrelated change (a new snapshot with the same published action).
    const state = useGameStore.getState().gameState!;
    act(() =>
      useGameStore.setState({
        gameState: { ...state },
        legalActionsByObject: { [String(ENGINE_ID)]: [{ ...ACTIVATION_ACTION }] },
      }),
    );

    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("undoes from the focused ability chooser while the docked log is open", async () => {
    seedChooser();
    render(gamePageElement());
    act(() => useUiStore.getState().setLogPanelOpen(true));
    expect(screen.getByRole("region", { name: "Game log panel" })).toBeInTheDocument();
    const option = await focusedChooserOption();
    vi.mocked(undoLastAction).mockImplementationOnce(async () => {
      useGameStore.setState({ legalActionsByObject: {} });
    });

    fireEvent.keyDown(option, { key: "z" });

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    expect(screen.getByRole("region", { name: "Game log panel" })).toBeInTheDocument();
  });

  it("returns focus to the page fallback when undo (Z) on Restore drops the chooser", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Move dialog out of the way" }),
    );
    const restore = await screen.findByRole("button", { name: "Restore dialog" });
    restore.focus();
    expect(restore).toHaveFocus();

    // Undo takes back the change that made the ability legal: the engine
    // publishes nothing for the object and the chooser closes with Restore focused.
    vi.mocked(undoLastAction).mockImplementationOnce(async () => {
      useGameStore.setState({ legalActionsByObject: {} });
    });
    fireEvent.keyDown(restore, { key: "z" });

    await waitFor(() => expect(useUiStore.getState().pendingAbilityChoice).toBeNull());
    const fallback = document.querySelector<HTMLElement>("[data-focus-fallback]");
    expect(fallback).not.toBeNull();
    await waitFor(() => expect(fallback).toHaveFocus());
  });

  it("lets a new prompt replace a peeked chooser whose Restore tab holds focus", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Move dialog out of the way" }),
    );
    const restore = await screen.findByRole("button", { name: "Restore dialog" });
    restore.focus();

    // The same permanent opens again: a new prompt, so the peek resets and the
    // old chooser (with Restore focused) is replaced by a visible one.
    act(() =>
      useUiStore.getState().setPendingAbilityChoice({
        objectId: ENGINE_ID,
        actions: [ACTIVATION_ACTION],
      }),
    );

    await waitFor(() => expect(screen.queryByRole("button", { name: "Restore dialog" })).toBeNull());
    await focusedChooserOption();
    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();
  });

  it("returns focus to the game page's fallback when nothing opened the chooser", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });

    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    const fallback = document.querySelector<HTMLElement>("[data-focus-fallback]");
    expect(fallback, "GamePage must mark its focus fallback").not.toBeNull();
    await waitFor(() => expect(fallback).toHaveFocus());
  });

  it("cancels the chooser on Escape", async () => {
    seedChooser();
    render(gamePageElement());
    await focusedChooserOption();

    fireEvent.keyDown(window, { key: "Escape" });

    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("lands Tab and Shift+Tab on each chooser control in turn, wrapping, never on the board's Pass", async () => {
    seedChooser();
    // The real, enabled board pass control must be a possible focus escape,
    // not a disabled stand-in that could never pass priority.
    const state = useGameStore.getState().gameState!;
    act(() => useGameStore.setState({ gameState: { ...state, active_player: 1 } }));
    render(gamePageElement());
    const option = await focusedChooserOption();

    const passPriority = screen.getByRole("button", { name: "End turn" });
    expect(passPriority).toBeEnabled();
    const dialog = screen.getByRole("dialog");
    const close = within(dialog).getByRole("button", { name: "Close" });
    const peek = within(dialog).getByRole("button", { name: "Move dialog out of the way" });
    // Document order inside the dialog: the close control, the row, the peek tab.
    const order = [close, option, peek];
    expect(within(dialog).getAllByRole("button")).toEqual(order);

    const press = (shiftKey: boolean) => {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Tab", shiftKey });
      return document.activeElement;
    };
    // Forward from the row: peek, then wrap to close, row, peek again.
    expect(press(false)).toBe(peek);
    expect(press(false)).toBe(close);
    expect(press(false)).toBe(option);
    expect(press(false)).toBe(peek);
    // Backward: row, close, then wrap to peek.
    expect(press(true)).toBe(option);
    expect(press(true)).toBe(close);
    expect(press(true)).toBe(peek);
    expect(passPriority).not.toHaveFocus();
  });

  it.each(["Enter", "Space"] as const)(
    "does not natively activate restored Pass focus with a held %s",
    async (key) => {
      seedChooser();
      act(() => useUiStore.getState().setPendingAbilityChoice(null));
      const user = userEvent.setup();
      render(gamePageElement());
      const passPriority = screen.getByRole("button", { name: "End turn" });
      expect(passPriority).toBeEnabled();
      passPriority.focus();
      act(() => useUiStore.getState().setPendingAbilityChoice({
        objectId: ENGINE_ID,
        actions: [ACTIVATION_ACTION],
      }));
      await focusedChooserOption();

      await user.keyboard(`[${key}>]`);
      if (key === "Space") {
        // Space clicks only on release. Cancel first, while it is still down.
        expect(dispatchMock).not.toHaveBeenCalled();
        await user.keyboard("{Escape}");
      } else {
        expect(dispatchMock).toHaveBeenCalledTimes(1);
        expect(dispatchMock).toHaveBeenCalledWith(ACTIVATION_ACTION);
      }
      await waitFor(() => expect(passPriority).toHaveFocus());
      expect(useUiStore.getState().pendingAbilityChoice).toBeNull();

      // Enter repeats must cancel the native button default even if its own
      // keydown handler stops bubbling. Space release below uses userEvent's
      // native-style keyup click, after focus has returned to the real button.
      if (key === "Enter") {
        expect(fireEvent.keyDown(passPriority, {
          key: "Enter", code: "Enter", repeat: true,
        })).toBe(false);
      }
      await user.keyboard(`[/${key}]`);
      expect(dispatchActionMock).not.toHaveBeenCalled();

      // Release re-arms the SAME real button; this is the positive control for
      // the native path that the held key must not take.
      await user.keyboard(`[${key}]`);
      expect(dispatchActionMock).toHaveBeenCalledTimes(1);
      // A fresh Enter is the ordinary auto-pass shortcut (it cancels the
      // button's native click); a fresh Space clicks the real Pass button.
      expect(dispatchActionMock).toHaveBeenCalledWith(
        key === "Enter"
          ? expect.objectContaining({ type: "SetAutoPass" })
          : { type: "PassPriority" },
      );
    },
  );
});
