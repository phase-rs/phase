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
  optionalEffectChoiceWaitingForFactory,
  buildStackEntry,
  buildPriorityWaitingFor,
  buildTargetSelectionProgress,
  targetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { passTurnEnvelopes } from "../../../test/factories/passTurnEnvelopes.ts";
import japanese from "../../../i18n/locales/ja/game.json";
import { StackEntry } from "../../stack/StackEntry.tsx";
import { OptionalEffectModalContent } from "../OptionalEffectModal.tsx";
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
const deepFiendText = "瞬速\n現出{5}{U}{U}（あなたはこの呪文を、クリーチャー１体を生け贄に捧げるとともに{X}だけ減らした現出コストを支払って唱えてもよい。Ｘはそのクリーチャーの点数で見たマナ・コストに等しい。）\nあなたが老いたる深海鬼を唱えたとき、パーマネント最大４つを対象とし、それらをタップする。";
const locale = new Map<string, LocalizedFace>([
  ["guide of souls", { name: "魂の導き手", oracle_text: guideText }],
  ["spirited companion", { name: "神憑く相棒", oracle_text: companionText }],
  ["elder deep-fiend", { name: "老いたる深海鬼", oracle_text: deepFiendText }],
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
  fireEvent.click(within(rows[0]).getByRole("button", { name: "1番目の魂の導き手を後ろに移動" }));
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
  const stack = render(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={details} />);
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
  stack.rerender(<StackEntry calloutOpen entry={activated} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ ...details, kind_label: "activated ABILITY #3", ability_kind: { type: "Activated", data: { number: 3 } } }} />);
  expect(screen.getByText("起動型能力 3")).toBeInTheDocument();
  stack.rerender(<StackEntry calloutOpen entry={activated} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ ...details, kind_label: "Activated", ability_kind: { type: "Activated", data: {} } }} />);
  expect(screen.getByText(japanese.stack.activatedAbility)).toBeInTheDocument();
  stack.rerender(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ ...details, kind_label: "Triggered", ability_kind: { type: "Triggered" } }} />);
  expect(screen.getByText("誘発型能力")).toBeInTheDocument();
});

it("shows the engine's kind_label verbatim when no typed ability kind is sent", async () => {
  // An older engine sends no `ability_kind`. Even a label matching the engine's
  // English template stays as sent: the client never parses `kind_label`.
  const activated = buildStackEntry({ kind: { type: "ActivatedAbility", data: { source_id: 2, ability: { targets: [] } } } });
  const stack = render(<StackEntry calloutOpen entry={activated} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ source_name: "Spirited Companion", kind_label: "Activated ability 3" }} />);
  expect(await screen.findByText("Activated ability 3")).toBeInTheDocument();
  expect(screen.queryByText("起動型能力 3")).not.toBeInTheDocument();

  const triggered = buildStackEntry({
    kind: {
      type: "TriggeredAbility",
      data: { source_id: 2, source_name: "Spirited Companion", ability: { targets: [] } },
    },
  });
  stack.rerender(<StackEntry calloutOpen entry={triggered} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{ source_name: "Spirited Companion", kind_label: "Triggered ability" }} />);
  expect(screen.getByText("Triggered ability")).toBeInTheDocument();
  expect(screen.queryByText("誘発型能力")).not.toBeInTheDocument();
});

it("opens the printed text without choosing the eligible stack entry", async () => {
  const entry = buildStackEntry({
    id: 7,
    kind: {
      type: "TriggeredAbility",
      data: { source_id: 2, source_name: "Elder Deep-Fiend", ability: { targets: [] } },
    },
  });
  const waitingFor = targetSelectionWaitingForFactory
    .withData({ selection: buildTargetSelectionProgress({ current_legal_targets: [{ Object: 7 }] }) })
    .build();
  const gameState = buildGameState({ stack: [entry], waiting_for: waitingFor });
  act(() => {
    useGameStore.setState({ gameState, waitingFor });
  });
  render(<StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{
    source_name: "Elder Deep-Fiend", kind_label: "Triggered ability", ability_kind: { type: "Triggered" },
    ability_description: "When you cast this spell, tap up to four target permanents.",
    targets: [90, 91, 92].map((id) => ({ target: { Object: id }, label: "Snow-Covered Mountain" })),
  }} />);
  const button = await screen.findByTestId("stack-read-ability");
  // Reach guard: the entry really is an eligible target in this scenario.
  expect(document.querySelector('[data-stack-entry="7"] div.overflow-hidden')!.className).toContain("ring-cyan-300");
  expect(screen.getByTestId("stack-controller-name")).toBeInTheDocument();
  // The ability's controls sit in its callout beside the panel; the name strip stays on the card.
  const callout = button.closest<HTMLElement>("[data-stack-callout]")!;
  expect(callout).toHaveAttribute("role", "group");
  const row = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
  expect(row).toHaveAttribute("role", "group");
  expect(row.contains(callout)).toBe(false);
  const controls = [
    within(callout).getByRole("button", { name: "能力の原文とカード本文を見る" }),
    within(callout).getByRole("button", { name: i18n.t("game:stack.moreTargets", { count: 1 }) }),
    within(callout).getByRole("button", { name: i18n.t("game:priorityYield.menuButton") }),
    within(row).getByRole("button", { name: screen.getByTestId("stack-controller-name").getAttribute("aria-label")! }),
  ];
  for (const control of controls) {
    expect(control.parentElement?.closest('[role="button"], button')).toBeNull();
  }
  fireEvent.click(button);
  expect(screen.getByRole("dialog")).toBeInTheDocument();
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
      <StackEntry calloutOpen entry={entry} index={0} isTop cardSize={{ width: 120, height: 168 }} details={{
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
    expect(reader.closest("[data-stack-callout]")).not.toBeNull();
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
      // The engine publishes that the viewer can cancel its own armed request.
      useGameStore.setState({
        gameState: { ...gameState, auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
        viewerInteraction: passTurnEnvelopes.plainOwnRequest.viewerInteraction,
      });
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

it("keeps the English clause and safe focus while the source translation loads", async () => {
  let finish!: (map: Map<string, LocalizedFace>) => void;
  vi.mocked(ensureCardLocale).mockReturnValue(new Promise((resolve) => { finish = resolve; }));
  const text = "あなたのライブラリーの一番上から３枚のカードを見る。その後、それらを望む順番で戻す。 あなたはあなたのライブラリーを切り直してもよい。\nカードを１枚引く。";
  render(<OptionalEffectModalContent
    waitingFor={optionalEffectChoiceWaitingForFactory.withData({ source_id: 1, decision_subject_id: 2 }).build()}
    presentation={{
      source: { object_id: 1, name: "Ponder" },
      trigger_events: [],
      question: { type: "ShuffleLibrary", library: { type: "You" } },
      rules_text: { before: "Look. ", highlighted: "You may shuffle.", after: "\nDraw a card." },
      default_answer: { type: "Decline" },
      outcomes: [
        { answer: { type: "Decline" }, label: { type: "KeepLibraryOrder" }, tone: "safe", remembered_label: null },
        { answer: { type: "Accept" }, label: { type: "ShuffleLibrary", library: { type: "You" } }, tone: "discards", remembered_label: null },
      ],
    }}
    dispatch={vi.fn()}
  />);
  const dialog = screen.getByRole("dialog");
  const keep = within(dialog).getByRole("button", { name: japanese.choicePrompt.keepOrder });
  expect(keep).toHaveFocus();
  expect(dialog.querySelector("details")).toBeNull();
  await act(async () => { finish(new Map([["ponder", { name: "思案", oracle_text: text }]])); });
  expect(keep).toHaveFocus();
  const summary = within(dialog).getByText(japanese.cardTextReference.disclosure);
  expect(summary.closest("details")).not.toHaveAttribute("open");
  await userEvent.click(summary);
  expect(summary.closest("details")).toHaveAttribute("open");
  expect(dialog.querySelector("section span")?.textContent).toBe(text);
  expect(dialog.querySelectorAll("mark")).toHaveLength(1);
  expect(dialog.querySelector('p[lang="en"] mark')?.textContent).toBe("You may shuffle.");
});
