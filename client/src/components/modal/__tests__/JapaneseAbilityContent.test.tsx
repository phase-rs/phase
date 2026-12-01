import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import i18n from "i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { ensureCardLocale, type LocalizedFace } from "../../../services/engineRuntime.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameState,
  buildStackEntry,
  buildPriorityWaitingFor,
  buildTargetSelectionProgress,
  targetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import japanese from "../../../i18n/locales/ja/game.json";
import { StackEntry } from "../../stack/StackEntry.tsx";
import { TriggerOrderModal } from "../TriggerOrderModal.tsx";

vi.mock("../../../services/engineRuntime.ts", async (original) => ({
  ...await original<typeof import("../../../services/engineRuntime.ts")>(),
  ensureCardLocale: vi.fn(),
}));
const { dispatchActionMock } = vi.hoisted(() => ({ dispatchActionMock: vi.fn() }));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

// Official printed text is a whole-card reference, NOT a translation of the
// one engine trigger. In particular, Guide also has a separate attack trigger.
const guideText = "これでないクリーチャー１体があなたのコントロール下で戦場に出るたび、１点のライフと {E} （エネルギー・カウンター１個）.を得る。\nあなたが攻撃するたび、{E}{E}{E}を支払ってもよい。そうしたとき、攻撃クリーチャー１体を対象とする。それの上に＋１/＋１カウンター２個と飛行カウンター１個を置く。それは他のタイプに加えて天使になる。";
const companionText = "神憑く相棒が戦場に出たとき、カード１枚を引く。";
const locale = new Map<string, LocalizedFace>([
  ["guide of souls", { name: "魂の導き手", oracle_text: guideText }],
  ["spirited companion", { name: "神憑く相棒", oracle_text: companionText }],
]);

function showPrompt(names = ["Guide of Souls", "Spirited Companion"]) {
  const dispatch = vi.fn().mockResolvedValue([]);
  useGameStore.setState({
    waitingFor: {
      type: "OrderTriggers",
      data: {
        player: 0,
        triggers: names.map((name, index) => ({
          source_id: index + 1,
          source_name: name,
          description: name === "Guide of Souls"
            ? "Whenever another creature you control enters, you gain 1 life and get {E}."
            : "When ~ enters, draw a card.",
        })),
      },
    },
    dispatch,
  });
  return dispatch;
}

let restoreEnvironment: () => Promise<void>;

beforeEach(async () => {
  const game = useGameStore.getState();
  const multiplayer = useMultiplayerStore.getState();
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const language = i18n.language;
  const japaneseBundle = i18n.getResourceBundle("ja", "game");
  const storage = ["phase-preferences", "phase-multiplayer"].map((key) => [key, localStorage.getItem(key)] as const);
  restoreEnvironment = async () => {
    useGameStore.setState(game, true);
    useMultiplayerStore.setState(multiplayer, true);
    usePreferencesStore.setState(preferences, true);
    useUiStore.setState(ui, true);
    i18n.removeResourceBundle("ja", "game");
    if (japaneseBundle) i18n.addResourceBundle("ja", "game", japaneseBundle);
    await i18n.changeLanguage(language);
    for (const [key, value] of storage) {
      if (value === null) localStorage.removeItem(key);
      else localStorage.setItem(key, value);
    }
  };
  vi.mocked(ensureCardLocale).mockResolvedValue(locale);
  i18n.addResourceBundle("ja", "game", japanese);
  usePreferencesStore.setState({ language: "ja" });
  await i18n.changeLanguage("ja");
});

afterEach(async () => {
  cleanup();
  await restoreEnvironment();
  vi.clearAllMocks();
});

it("shows the full Japanese reference beside the original ability and preserves the chosen order", async () => {
  const dispatch = showPrompt();
  const modal = render(<TriggerOrderModal />);
  expect(await screen.findByText("魂の導き手")).toBeInTheDocument();
  const rows = screen.getAllByRole("listitem");
  expect(within(rows[0]).getByText(/Whenever another creature you control enters/)).toBeInTheDocument();
  expect(within(rows[0]).getByText(/あなたが攻撃するたび/)).toBeInTheDocument();
  expect(within(rows[1]).getByText(companionText)).toBeInTheDocument();
  expect(screen.getAllByRole("region", { name: "日本語カード本文（参考）" })).toHaveLength(2);
  fireEvent.click(screen.getAllByRole("button", { name: "下へ移動" })[0]);
  fireEvent.click(screen.getByRole("button", { name: "順序を確認" }));
  expect(dispatch).toHaveBeenCalledWith({ type: "OrderTriggers", data: { order: [1, 0] } });
  modal.unmount();

  const entry = buildStackEntry({
    kind: {
      type: "TriggeredAbility",
      data: { source_id: 2, source_name: "Spirited Companion", ability: { targets: [] } },
    },
  });
  const details = {
    source_name: "Spirited Companion",
    kind_label: "Triggered ability",
    ability_kind: { type: "Triggered" as const },
    ability_description: "When ~ enters, draw a card.",
  };
  const stack = render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={details} />);
  expect(await screen.findByAltText("神憑く相棒")).toBeInTheDocument();
  expect(screen.getByText("誘発型能力")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "能力の原文とカード本文を見る" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText("When Spirited Companion enters, draw a card.")).toBeInTheDocument();
  expect(within(dialog).getByText(companionText)).toBeInTheDocument();
  fireEvent.keyDown(dialog, { key: "Escape" });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  const activated = buildStackEntry({ kind: { type: "ActivatedAbility", data: { source_id: 2, ability: { targets: [] } } } });
  // The label comes from the engine's typed `ability_kind`, so any change to
  // the English `kind_label` wording cannot drop the localized template.
  stack.rerender(<StackEntry entry={activated} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ ...details, kind_label: "activated ABILITY #3", ability_kind: { type: "Activated", data: { number: 3 } } }} />);
  expect(screen.getByText("起動型能力 3")).toBeInTheDocument();
  stack.rerender(<StackEntry entry={activated} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ ...details, kind_label: "Activated", ability_kind: { type: "Activated", data: {} } }} />);
  expect(screen.getByText(japanese.stack.activatedAbility)).toBeInTheDocument();
  stack.rerender(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ ...details, kind_label: "Triggered", ability_kind: { type: "Triggered" } }} />);
  expect(screen.getByText("誘発型能力")).toBeInTheDocument();
});

it("shows the engine's kind_label verbatim when no typed ability kind is sent", async () => {
  // An older engine sends no `ability_kind`. Even a label matching the engine's
  // English template stays as sent: the client never parses `kind_label`.
  const activated = buildStackEntry({ kind: { type: "ActivatedAbility", data: { source_id: 2, ability: { targets: [] } } } });
  const stack = render(<StackEntry entry={activated} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ source_name: "Spirited Companion", kind_label: "Activated ability 3" }} />);
  expect(await screen.findByText("Activated ability 3")).toBeInTheDocument();
  expect(screen.queryByText("起動型能力 3")).not.toBeInTheDocument();

  const triggered = buildStackEntry({
    kind: {
      type: "TriggeredAbility",
      data: { source_id: 2, source_name: "Spirited Companion", ability: { targets: [] } },
    },
  });
  stack.rerender(<StackEntry entry={triggered} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ source_name: "Spirited Companion", kind_label: "Triggered ability" }} />);
  expect(screen.getByText("Triggered ability")).toBeInTheDocument();
  expect(screen.queryByText("誘発型能力")).not.toBeInTheDocument();
});

it("keeps the printed-text button clear of the controller name and of ChooseTarget", async () => {
  const entry = buildStackEntry({
    id: 7,
    kind: {
      type: "TriggeredAbility",
      data: { source_id: 2, source_name: "Spirited Companion", ability: { targets: [] } },
    },
  });
  const waitingFor = targetSelectionWaitingForFactory
    .withData({ selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 7 }] }) })
    .build();
  const gameState = buildGameState({ stack: [entry], waiting_for: waitingFor });
  act(() => {
    useGameStore.setState({ gameState, waitingFor });
  });
  render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{
    source_name: "Spirited Companion", kind_label: "Triggered ability", ability_kind: { type: "Triggered" },
    targets: [
      { target: { Player: 0 }, label: "You" },
      { target: { Player: 1 }, label: "Opponent" },
      { target: { Object: 7 }, label: "Spirited Companion" },
    ],
  }} />);
  const button = await screen.findByTestId("stack-read-ability");
  // Reach guard: the entry really is an eligible target in this scenario.
  expect(document.querySelector('[data-stack-entry="7"] div.overflow-hidden')!.className).toContain("ring-cyan-300");
  expect(button.className).toMatch(/\bmin-h-11\b/);
  expect(button.className).toMatch(/\bmin-w-11\b/);
  expect(button.className).not.toMatch(/\bbottom-1\b|\bright-1\b/);
  expect(screen.getByTestId("stack-controller-name")).toBeInTheDocument();
  const row = button.closest<HTMLElement>("[data-stack-entry]")!;
  expect(row).toHaveAttribute("role", "group");
  const controls = [
    within(row).getByRole("button", { name: "能力の原文とカード本文を見る" }),
    within(row).getByRole("button", { name: i18n.t("game:stack.moreTargets", { count: 1 }) }),
    within(row).getByRole("button", { name: i18n.t("game:priorityYield.menuButton") }),
    within(row).getByRole("button", { name: screen.getByTestId("stack-controller-name").getAttribute("aria-label")! }),
  ];
  for (const control of controls) {
    expect(control.parentElement?.closest('[role="button"], button')).toBeNull();
  }
  fireEvent.click(button);
  expect(screen.getByRole("dialog")).toBeInTheDocument();
  expect(dispatchActionMock).not.toHaveBeenCalled();
});

it("keeps a three-target chip compact and its expanded hit area behind neighboring content", async () => {
  const entry = buildStackEntry({
    id: 7,
    kind: {
      type: "TriggeredAbility",
      data: { source_id: 2, source_name: "Spirited Companion", ability: { targets: [] } },
    },
  });
  const waitingFor = targetSelectionWaitingForFactory
    .withData({ selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 7 }] }) })
    .build();
  act(() => {
    useGameStore.setState({
      gameState: buildGameState({ stack: [entry], waiting_for: waitingFor }),
      waitingFor,
    });
  });
  // Display-projection fixture, not a claim about this card's legal targets.
  render(<StackEntry entry={entry} index={0} isTop cardSize={{ width: 112, height: 156 }} details={{
    source_name: "Spirited Companion", kind_label: "Triggered ability", ability_kind: { type: "Triggered" },
    ability_description: "When ~ enters, draw a card.",
    targets: [
      { target: { Player: 0 }, label: "You" },
      { target: { Player: 1 }, label: "Opponent" },
      { target: { Object: 7 }, label: "Spirited Companion" },
    ],
  }} />);
  const reader = await screen.findByTestId("stack-read-ability");
  const more = screen.getByRole("button", { name: i18n.t("game:stack.moreTargets", { count: 1 }) });
  const chipRow = more.parentElement!;
  const overlay = screen.getByText("When Spirited Companion enters, draw a card.").parentElement!;

  // Happy DOM has no layout or pseudo-element hit-testing. These assert the
  // rendered CSS contract, not a measured 44px rectangle or collision clearance.
  // Browser-only: check wrapping/overlay geometry and coordinate-based clicks
  // in the expanded area, including where it meets the reader and other chips.
  expect(more).not.toHaveClass("min-h-11");
  expect(more).not.toHaveClass("min-w-11");
  expect(more).toHaveClass(
    "relative", "before:absolute", "before:h-11", "before:min-w-11", "before:w-full",
    "before:left-1/2", "before:top-1/2", "before:-translate-x-1/2", "before:-translate-y-1/2",
    "before:-z-10", "before:content-['']",
  );
  expect(chipRow).toHaveClass("isolate", "items-start");
  expect(reader).toHaveClass("z-30");
  expect(overlay).toHaveClass("z-10");

  // Direct DOM clicks prove event routing only, not browser hit-test priority.
  for (const chip of [screen.getByText("→ You"), screen.getByText("→ Opponent")]) {
    dispatchActionMock.mockClear();
    fireEvent.click(chip);
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({
      type: "ChooseTarget", data: { target: { Object: 7 } },
    });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  }
  dispatchActionMock.mockClear();
  fireEvent.pointerDown(reader, { pointerType: "touch" });
  fireEvent.click(reader);
  const reference = screen.getByRole("dialog", { name: reader.getAttribute("aria-label")! });
  expect(within(reference).getByText(companionText)).toBeInTheDocument();
  expect(more).toHaveAttribute("aria-expanded", "false");
  fireEvent.keyDown(reference, { key: "Escape" });
  fireEvent.pointerDown(more, { pointerType: "touch" });
  fireEvent.click(more);
  const targets = screen.getByRole("dialog", { name: i18n.t("game:stack.allTargets") });
  expect(within(targets).getByText("→ Spirited Companion")).toBeInTheDocument();
  expect(reader).toHaveAttribute("aria-expanded", "false");
  expect(dispatchActionMock).not.toHaveBeenCalled();
});

it("keeps the original when content is absent and never shows a previous card or language's reference", async () => {
  showPrompt();
  render(<TriggerOrderModal />);
  await screen.findByText("魂の導き手");
  let finish!: (map: Map<string, LocalizedFace>) => void;
  vi.mocked(ensureCardLocale).mockReturnValue(new Promise((resolve) => { finish = resolve; }));
  act(() => { showPrompt(["Unknown Card", "Another Card"]); });
  expect(screen.queryByText("魂の導き手")).not.toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "日本語カード本文（参考）" })).not.toBeInTheDocument();
  expect(screen.getByText("When Unknown Card enters, draw a card.")).toBeInTheDocument();
  await act(async () => { finish(new Map()); });
  expect(screen.queryByText(companionText)).not.toBeInTheDocument();

  vi.mocked(ensureCardLocale).mockResolvedValue(locale);
  act(() => { showPrompt(); });
  await screen.findByText("魂の導き手");
  await act(async () => {
    usePreferencesStore.setState({ language: "en" });
    await i18n.changeLanguage("en");
  });
  await waitFor(() => { expect(screen.getByText("Guide of Souls")).toBeInTheDocument(); });
  expect(screen.queryByText("魂の導き手")).not.toBeInTheDocument();
  expect(screen.getByText(/Whenever another creature you control enters/)).toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "Printed card text (reference)" })).not.toBeInTheDocument();
});

describe("global activation boundary", () => {
  const legacyDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();

  function KeyboardHarness() {
    useKeyboardShortcuts();
    return <button type="button">Outside shortcuts</button>;
  }

  function mountStack(autoPass = false) {
    const entry = buildStackEntry({
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 2, source_name: "Spirited Companion", ability: { targets: [] } },
      },
    });
    const waitingFor = buildPriorityWaitingFor();
    const gameState = buildGameState({
      stack: [entry],
      waiting_for: waitingFor,
      auto_pass: autoPass ? { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } : {},
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor, gameMode: "ai", dispatch: legacyDispatch });
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
      useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
    });
    render(<>
      <KeyboardHarness />
      <StackEntry entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{
        source_name: "Spirited Companion",
        kind_label: "Triggered ability",
        ability_kind: { type: "Triggered" },
        ability_description: "When ~ enters, draw a card.",
      }} />
    </>);
    return gameState;
  }

  async function focusReader() {
    const reader = await screen.findByTestId("stack-read-ability");
    expect(reader.closest("[data-stack-entry]")).not.toBeNull();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    reader.focus();
    expect(reader).toHaveFocus();
    return reader;
  }

  beforeEach(() => {
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    legacyDispatch.mockReset().mockResolvedValue([]);
  });

  it.each([
    { key: " ", autoPass: false },
    { key: "Enter", autoPass: false },
    { key: "Enter", autoPass: true },
    { key: "Spacebar", autoPass: false },
  ])("leaves stack-reader $key defaults alone with auto-pass=$autoPass", async ({ key, autoPass }) => {
    mountStack(autoPass);
    // Same-state reach control, before opening the already-fenced Popover.
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();
    fireEvent.keyDown(outside, { key: " " });
    expect(dispatchActionMock.mock.calls).toEqual([[{ type: "PassPriority" }]]);
    expect(legacyDispatch).not.toHaveBeenCalled();
    dispatchActionMock.mockClear();

    const reader = await focusReader();
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    fireEvent(reader, event);

    expect(event.defaultPrevented).toBe(false);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(legacyDispatch).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it.each([" ", "{Enter}"])("opens the Japanese reference with keyboard activation %s", async (key) => {
    const user = userEvent.setup();
    mountStack();
    await focusReader();

    await user.keyboard(key);

    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText(companionText)).toBeInTheDocument();
    expect(within(dialog).getByText("When Spirited Companion enters, draw a card.")).toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(legacyDispatch).not.toHaveBeenCalled();
  });

  it.each(["button", "body"])("retains outside Space and auto-pass toggling on %s", async (target) => {
    const gameState = mountStack();
    await focusReader();
    const outside = target === "body" ? document.body : screen.getByRole("button", { name: "Outside shortcuts" });
    if (target === "button") outside.focus();
    else (document.activeElement as HTMLElement).blur();
    fireEvent.keyDown(outside, { key: " " });
    fireEvent.keyDown(outside, { key: "Enter" });
    act(() => {
      useGameStore.setState({ gameState: { ...gameState, auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } } });
    });
    fireEvent.keyDown(outside, { key: "Enter" });

    expect(dispatchActionMock.mock.calls).toEqual([
      [{ type: "PassPriority" }],
      [{ type: "SetAutoPass", data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } }],
      [{ type: "CancelAutoPass" }],
    ]);
    expect(legacyDispatch).not.toHaveBeenCalled();
  });
});
