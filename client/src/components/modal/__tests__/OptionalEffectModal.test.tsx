import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import capturedDraw from "../../../adapter/__tests__/bident-choice.json";
import { useLocalizedCardContent } from "../../../hooks/useLocalizedCardContent.ts";
import type { InteractionId } from "../../../adapter/generated/interaction";
import { CONFIRM_ACTIVATION_GUARD_MS } from "../../../constants/game.ts";
import type { ChoicePresentation, GameAction, GameState, WaitingFor } from "../../../adapter/types.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  opponentMayChoiceWaitingForFactory,
  optionalEffectChoiceWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { SHORT_LANDSCAPE_QUERY } from "../../../constants/ui.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { OptionalEffectModalContent } from "../OptionalEffectModal.tsx";

vi.mock("../../../hooks/useLocalizedCardContent.ts", () => ({
  useLocalizedCardContent: vi.fn(() => null),
}));

const cardImage = vi.hoisted(() => ({ src: null as string | null }));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn(() => ({
    src: cardImage.src,
    isLoading: false,
    isRotated: false,
    isFlip: false,
  })),
}));

type OptionalEffectWaitingFor = Extract<
  WaitingFor,
  { type: "OptionalEffectChoice" | "OpponentMayChoice" }
>;
type OptionalEffectChoiceWaitingFor = Extract<WaitingFor, { type: "OptionalEffectChoice" }>;

function optionalWaitingFor(
  mayTriggerKey?: OptionalEffectChoiceWaitingFor["data"]["may_trigger_key"],
  sameCardAvailable = false,
): OptionalEffectChoiceWaitingFor {
  return optionalEffectChoiceWaitingForFactory
    .withData({
      player: 0,
      source_id: 100,
      description: "You may gain 1 life.",
      may_trigger_key: mayTriggerKey,
      same_card_may_trigger_choice_available: sameCardAvailable,
    })
    .build();
}

function renderModal(waitingFor: OptionalEffectWaitingFor, objects?: GameState["objects"]) {
  const dispatch = vi.fn<(action: GameAction) => void>();
  render(
    <OptionalEffectModalContent
      waitingFor={waitingFor}
      objects={objects}
      dispatch={dispatch}
    />,
  );
  return dispatch;
}

afterEach(() => {
  cleanup();
  cardImage.src = null;
});

describe("OptionalEffectModalContent", () => {
  it.each([
    ["OptionalEffectChoice", optionalEffectChoiceWaitingForFactory],
    ["OpponentMayChoice", opponentMayChoiceWaitingForFactory],
  ] as const)("titles %s from its source while previewing its decision subject", (_type, factory) => {
    const bre = gameObjectFactory
      .creature(2, 2)
      .legendary()
      .named("Bre of Clan Stoutarm")
      .withId(100)
      .build();
    const bears = gameObjectFactory
      .creature(2, 2)
      .inExile()
      .named("Grizzly Bears")
      .withId(44)
      .build();
    const waitingFor = factory
      .withData({ source_id: bre.id, decision_subject_id: bears.id })
      .build();

    renderModal(waitingFor, { [bre.id]: bre, [bears.id]: bears });

    expect(
      screen.getByRole("dialog", { name: "Bre of Clan Stoutarm - Optional Effect" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Grizzly Bears" })).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Bre of Clan Stoutarm" })).not.toBeInTheDocument();
  });

  it.each([undefined, 999])(
    "falls back to the source preview when the decision subject is %s",
    (decisionSubjectId) => {
      const bre = gameObjectFactory
        .creature(2, 2)
        .legendary()
        .named("Bre of Clan Stoutarm")
        .withId(100)
        .build();
      const waitingFor = optionalEffectChoiceWaitingForFactory
        .withData({ source_id: bre.id, decision_subject_id: decisionSubjectId })
        .build();

      renderModal(waitingFor, { [bre.id]: bre });

      expect(screen.getByRole("img", { name: "Bre of Clan Stoutarm" })).toBeInTheDocument();
    },
  );

  it("hides remember control for unkeyed prompts and dispatches the existing action", () => {
    const dispatch = renderModal(optionalWaitingFor());

    expect(screen.queryByLabelText("Don't ask again this game")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Yes" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffect",
      data: { accept: true },
    });
  });

  it("keeps keyed prompts on the existing action while remember is unchecked", () => {
    const dispatch = renderModal(
      optionalWaitingFor({
        player: 0,
        source_id: 100,
        origin: { type: "Printed", trigger_index: 0 },
      }),
    );

    expect(screen.getByLabelText("Don't ask again this game")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "No" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffect",
      data: { accept: false },
    });
  });

  it("dispatches remembered accept and decline actions when checked", () => {
    const dispatch = renderModal(
      optionalWaitingFor({
        player: 0,
        source_id: 100,
        origin: { type: "Printed", trigger_index: 0 },
      }),
    );

    fireEvent.click(screen.getByLabelText("Don't ask again this game"));
    fireEvent.click(screen.getByRole("button", { name: "Yes" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffectAndRemember",
      data: { choice: { type: "Accept" }, scope: { type: "ExactInstance" } },
    });

    cleanup();
    const declineDispatch = renderModal(
      optionalWaitingFor({
        player: 0,
        source_id: 100,
        origin: { type: "Printed", trigger_index: 0 },
      }),
    );

    fireEvent.click(screen.getByLabelText("Don't ask again this game"));
    fireEvent.click(screen.getByRole("button", { name: "No" }));

    expect(declineDispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffectAndRemember",
      data: { choice: { type: "Decline" }, scope: { type: "ExactInstance" } },
    });
  });

  it("shows the engine-gated same-card checkbox and dispatches that scope", () => {
    const dispatch = renderModal(
      optionalWaitingFor(
        {
          player: 0,
          source_id: 100,
          origin: { type: "Printed", trigger_index: 0 },
        },
        true,
      ),
    );

    const rememberCheckbox = screen.getByLabelText("Don't ask again this game");
    const sameCardCheckbox = screen.getByLabelText(
      "Use this choice for every copy of this card this game",
    );

    fireEvent.click(sameCardCheckbox);

    expect(sameCardCheckbox).toBeChecked();
    expect(rememberCheckbox).toBeChecked();

    fireEvent.click(screen.getByRole("button", { name: "Yes" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffectAndRemember",
      data: { choice: { type: "Accept" }, scope: { type: "SameCard" } },
    });
  });

  it("resets the same-card checkbox for each prompt", () => {
    const keyed: NonNullable<OptionalEffectChoiceWaitingFor["data"]["may_trigger_key"]> = {
      player: 0,
      source_id: 100,
      origin: { type: "Printed", trigger_index: 0 },
    };
    const { rerender } = render(
      <OptionalEffectModalContent waitingFor={optionalWaitingFor(keyed, true)} dispatch={vi.fn()} />,
    );

    const sameCardLabel = "Use this choice for every copy of this card this game";
    const rememberLabel = "Don't ask again this game";
    fireEvent.click(screen.getByLabelText(sameCardLabel));
    expect(screen.getByLabelText(sameCardLabel)).toBeChecked();
    expect(screen.getByLabelText(rememberLabel)).toBeChecked();

    rerender(
      <OptionalEffectModalContent
        waitingFor={{ ...optionalWaitingFor(keyed, true), data: { ...optionalWaitingFor(keyed, true).data, source_id: 101 } }}
        dispatch={vi.fn()}
      />,
    );
    expect(screen.getByLabelText(sameCardLabel)).not.toBeChecked();
    expect(screen.getByLabelText(rememberLabel)).not.toBeChecked();
  });

  it("resets both legacy choices between triggers from the same source", () => {
    const dispatch = vi.fn();
    const prompt = (index: number, available: boolean) => (
      <OptionalEffectModalContent
        waitingFor={optionalWaitingFor({
          player: 0,
          source_id: 100,
          origin: { type: "Printed", trigger_index: index },
        }, available)}
        dispatch={dispatch}
      />
    );
    const { rerender } = render(prompt(0, true));
    const sameCard = "Use this choice for every copy of this card this game";
    const remember = "Don't ask again this game";
    fireEvent.click(screen.getByLabelText(sameCard));
    expect(screen.getByLabelText(remember)).toBeChecked();

    rerender(prompt(1, true));
    expect(screen.getByLabelText(remember)).not.toBeChecked();
    expect(screen.getByLabelText(sameCard)).not.toBeChecked();
    fireEvent.click(screen.getByLabelText(sameCard));

    rerender(prompt(2, false));
    expect(screen.queryByLabelText(sameCard)).toBeNull();
    expect(screen.getByLabelText(remember)).not.toBeChecked();
    fireEvent.click(screen.getByLabelText(remember));
    fireEvent.click(screen.getByRole("button", { name: "Yes" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffectAndRemember",
      data: { choice: { type: "Accept" }, scope: { type: "ExactInstance" } },
    });
  });

  it("substitutes the source name for the engine's self-reference in the description", () => {
    const solemn = gameObjectFactory
      .creature(2, 2)
      .named("Solemn Simulacrum")
      .withId(100)
      .build();
    const waitingFor = optionalEffectChoiceWaitingForFactory
      .withData({
        player: 0,
        source_id: solemn.id,
        description: "When ~ dies, you may draw a card.",
      })
      .build();

    renderModal(waitingFor, { [solemn.id]: solemn });

    expect(screen.getByRole("heading", { level: 2 }).nextElementSibling)
      .toHaveTextContent("When Solemn Simulacrum dies, you may draw a card.");
  });

  it("names the captured trigger source when the live object reverted to its printed name", () => {
    const clone = gameObjectFactory
      .creature(0, 0)
      .named("Clone")
      .withId(100)
      .build();
    const waitingFor = optionalEffectChoiceWaitingForFactory
      .withData({
        player: 0,
        source_id: clone.id,
        source_display_name: "Solemn Simulacrum",
        description: "When ~ dies, you may draw a card.",
      })
      .build();

    renderModal(waitingFor, { [clone.id]: clone });

    expect(
      screen.getByRole("dialog", { name: "Solemn Simulacrum - Optional Effect" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2 }).nextElementSibling)
      .toHaveTextContent("When Solemn Simulacrum dies, you may draw a card.");
    // Legacy prompts without a presentation still use the raw source ID.
    expect(screen.getByRole("img", { name: "Clone" })).toBeInTheDocument();
  });
});

// Issue #11006: on a phone on its side the stacked prompt was a narrow column
// taller than the screen, with half the width unused. There it splits into two
// columns: the card on the left, and Yes and No side by side above the
// remember checkboxes on the right. happy-dom does no layout, so these pin the
// structure, against happy-dom's real `matchMedia`.
describe("OptionalEffectModalContent on a short landscape screen", () => {
  const DEFAULT_SCREEN = { innerWidth: window.innerWidth, innerHeight: window.innerHeight };
  const REMEMBER_LABEL = "Don't ask again this game";
  const SAME_CARD_LABEL = "Use this choice for every copy of this card this game";
  const HOLD_HINT = "Hold to see the full card";
  const RHYSTIC_STUDY_ART = "https://cards.example/rhystic-study.jpg";

  // Assignment, not `Object.defineProperty`: vitest's window accessors pass a
  // set on to happy-dom, whose `matchMedia` reads its own size. Redefining the
  // property would leave that size, and every media query, unchanged.
  function setScreen(width: number, height: number) {
    Object.assign(window, { innerWidth: width, innerHeight: height });
  }

  function renderRhysticStudy() {
    const rhysticStudy = gameObjectFactory
      .enchantment()
      .onBattlefield()
      .named("Rhystic Study")
      .withId(100)
      .build();
    const waitingFor = optionalEffectChoiceWaitingForFactory
      .withData({
        player: 0,
        source_id: rhysticStudy.id,
        description: "Whenever an opponent casts a spell, you may draw a card unless that player pays {1}.",
        may_trigger_key: { player: 0, source_id: rhysticStudy.id, origin: { type: "Printed", trigger_index: 0 } },
        same_card_may_trigger_choice_available: true,
      })
      .build();
    return renderModal(waitingFor, { [rhysticStudy.id]: rhysticStudy });
  }

  /** The loaded art: `CardTextboxPreview`'s `<img>` inside its band. */
  function artImage() {
    return document.querySelector<HTMLImageElement>(`img[src="${RHYSTIC_STUDY_ART}"]`);
  }

  function expectStacked(card: Element | null) {
    // Reach guard: the prompt has its card, so it is stacked by the screen,
    // not by the no-preview fallback.
    expect(card).toBeInTheDocument();
    const yes = screen.getByRole("button", { name: "Yes" });
    const options = yes.parentElement as HTMLElement;

    expect(screen.getByRole("dialog", { name: "Rhystic Study - Optional Effect" })).toHaveClass("max-w-sm");
    expect(screen.getByRole("button", { name: "No" }).parentElement).toBe(options);
    expect(options).toHaveClass("flex", "flex-col");
    expect(options).not.toHaveClass("grid-cols-2");
    expect(screen.queryByText(HOLD_HINT)).not.toBeInTheDocument();
    expect(screen.getByLabelText(REMEMBER_LABEL).closest("label")).not.toHaveClass("min-h-11");
  }

  afterEach(() => {
    Object.assign(window, DEFAULT_SCREEN);
  });

  it("puts the card on the left, and Yes and No side by side above the checkboxes on the right", () => {
    setScreen(844, 390);
    // Reach guard: the screen above is the one the layout keys on.
    expect(window.matchMedia(SHORT_LANDSCAPE_QUERY).matches).toBe(true);

    const dispatch = renderRhysticStudy();

    const yes = screen.getByRole("button", { name: "Yes" });
    const actionRow = yes.parentElement as HTMLElement;
    const actionColumn = actionRow.parentElement as HTMLElement;
    const columns = actionColumn.parentElement as HTMLElement;
    const cardColumn = columns.firstElementChild as HTMLElement;

    // The dialog widens from `max-w-sm` to hold both columns.
    expect(screen.getByRole("dialog", { name: "Rhystic Study - Optional Effect" })).toHaveClass("max-w-3xl");
    expect(columns).toHaveClass("grid", "grid-cols-2");
    expect(Array.from(columns.children)).toEqual([cardColumn, actionColumn]);
    expect(cardColumn).toContainElement(screen.getByRole("img", { name: "Rhystic Study" }));

    expect(screen.getByRole("button", { name: "No" }).parentElement).toBe(actionRow);
    expect(actionRow).toHaveClass("grid", "grid-cols-2");

    // A hint under the card says it can be held for the full card. A mouse
    // previews on hover, so the hint shows only for a coarse pointer.
    const hint = screen.getByText(HOLD_HINT);
    expect(cardColumn).toContainElement(hint);
    expect(hint).toHaveClass("hidden", "pointer-coarse:block");

    const remember = screen.getByLabelText(REMEMBER_LABEL);
    const sameCard = screen.getByLabelText(SAME_CARD_LABEL);
    expect(actionColumn).toContainElement(remember);
    expect(actionColumn).toContainElement(sameCard);
    expect(remember.closest("label")).toHaveClass("min-h-11");
    expect(sameCard.closest("label")).toHaveClass("min-h-11");

    fireEvent.click(sameCard);
    fireEvent.click(yes);

    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffectAndRemember",
      data: { choice: { type: "Accept" }, scope: { type: "SameCard" } },
    });
  });

  // The test above renders the name-only placeholder that a card without art
  // gets. Almost every card has art, which renders as an `<img>` inside an
  // aspect-ratio band; that band is what the split exists to fit beside the
  // actions on a 390px-tall screen.
  it("puts the loaded card art in the left column, beside the actions and the remember toggles", () => {
    cardImage.src = RHYSTIC_STUDY_ART;
    setScreen(844, 390);
    // Reach guard: the screen above is the one the layout keys on.
    expect(window.matchMedia(SHORT_LANDSCAPE_QUERY).matches).toBe(true);

    renderRhysticStudy();

    const art = artImage();
    // Reach guard: the art loaded, so this is the band, not the placeholder.
    expect(art).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Rhystic Study" })).not.toBeInTheDocument();

    const yes = screen.getByRole("button", { name: "Yes" });
    const actionRow = yes.parentElement as HTMLElement;
    const actionColumn = actionRow.parentElement as HTMLElement;
    const columns = actionColumn.parentElement as HTMLElement;
    const artColumn = columns.firstElementChild as HTMLElement;
    const band = art?.parentElement as HTMLElement;

    expect(screen.getByRole("dialog", { name: "Rhystic Study - Optional Effect" })).toHaveClass("max-w-3xl");
    expect(columns).toHaveClass("grid", "grid-cols-2");
    expect(Array.from(columns.children)).toEqual([artColumn, actionColumn]);
    // The band sits in the art column itself, above the hint.
    expect(band.parentElement).toBe(artColumn);
    expect(artColumn.firstElementChild).toBe(band);
    expect(artColumn).toContainElement(screen.getByText(HOLD_HINT));
    expect(actionColumn).not.toContainElement(art);

    expect(screen.getByRole("button", { name: "No" }).parentElement).toBe(actionRow);
    expect(actionRow).toHaveClass("grid", "grid-cols-2");
    expect(actionColumn).toContainElement(screen.getByLabelText(REMEMBER_LABEL));
    expect(actionColumn).toContainElement(screen.getByLabelText(SAME_CARD_LABEL));
    expect(artColumn).not.toContainElement(yes);
  });

  it.each([
    ["a desktop screen", 1280, 800],
    ["a portrait phone", 390, 844],
  ])("stays stacked on %s", (_screen, width, height) => {
    setScreen(width, height);
    // Reach guard: happy-dom's media queries see this screen, not its default.
    expect(window.matchMedia(`(width: ${width}px) and (height: ${height}px)`).matches).toBe(true);
    expect(window.matchMedia(SHORT_LANDSCAPE_QUERY).matches).toBe(false);

    renderRhysticStudy();

    expectStacked(screen.getByRole("img", { name: "Rhystic Study" }));
  });

  it("stays stacked on a short portrait window, so only landscape splits", () => {
    setScreen(400, 480);
    // Reach guard: the window is short, so only its orientation keeps it stacked.
    expect(window.matchMedia("(max-height: 500px)").matches).toBe(true);
    expect(window.matchMedia(SHORT_LANDSCAPE_QUERY).matches).toBe(false);

    renderRhysticStudy();

    expectStacked(screen.getByRole("img", { name: "Rhystic Study" }));
  });

  it("follows the phone as it turns with the prompt open, keeping its art and focus", () => {
    cardImage.src = RHYSTIC_STUDY_ART;
    setScreen(390, 844);
    renderRhysticStudy();
    const art = artImage();
    expectStacked(art);
    const yes = screen.getByRole("button", { name: "Yes" });
    const dialog = screen.getByRole("dialog", { name: "Rhystic Study - Optional Effect" });
    yes.focus();

    setScreen(844, 390);
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    expect(dialog).toHaveClass("max-w-3xl");
    expect(yes.parentElement).toHaveClass("grid-cols-2");
    // The art moved into the left column, beside the actions.
    const columns = yes.parentElement?.parentElement?.parentElement as HTMLElement;
    expect(columns).toHaveClass("grid-cols-2");
    expect(columns.firstElementChild).toContainElement(art);
    // One element tree serves both layouts, so the turn keeps the buttons,
    // the art and the focus instead of rebuilding them.
    expect(screen.getByRole("button", { name: "Yes" })).toBe(yes);
    expect(artImage()).toBe(art);
    expect(yes).toHaveFocus();

    setScreen(390, 844);
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    expectStacked(art);
    expect(screen.getByRole("button", { name: "Yes" })).toBe(yes);
    expect(artImage()).toBe(art);
    expect(yes).toHaveFocus();
  });
});

describe("choice presentation", () => {
  const you = { type: "You" } as const;
  const ponder: ChoicePresentation = {
    interaction_id: "test.1" as InteractionId,
    source: { name: "Ponder", object_id: 100 },
    trigger_events: [],
    question: { type: "ShuffleLibrary", library: you },
    default_answer: { type: "Decline" },
    outcomes: [
      { answer: { type: "Decline" }, label: { type: "KeepLibraryOrder" }, remembered_label: null, tone: "safe" },
      { answer: { type: "Accept" }, label: { type: "ShuffleLibrary", library: you }, remembered_label: null, tone: "discards" },
    ],
  };
  it("marks only the supplied English clause and keeps safe focus", () => {
    const rules_text = { before: "Look {U}. ", highlighted: "You may shuffle.", after: "\nDraw a card." };
    const prompt = (highlighted: string) => <OptionalEffectModalContent
      presentation={{ ...ponder, rules_text: { ...rules_text, highlighted } }}
      waitingFor={optionalWaitingFor()} dispatch={vi.fn()} />;
    const { container, rerender } = render(prompt(rules_text.highlighted));
    expect(container.querySelector('p[lang="en"] mark')?.textContent).toBe(rules_text.highlighted);
    expect(screen.getByRole("button", { name: "Keep this order" })).toHaveFocus();
    rerender(prompt(""));
    expect(container.querySelector("mark")).toBeNull();
  });

  it("keeps the printed source for a long landscape preview with a different subject", () => {
    const screenSize = { innerWidth: window.innerWidth, innerHeight: window.innerHeight };
    const inspect = vi.spyOn(useUiStore.getState(), "inspectObject").mockImplementation(() => {});
    try {
      Object.assign(window, { innerWidth: 850, innerHeight: 360 });
      const source = gameObjectFactory.named("Ponder").withId(100).build();
      const subject = gameObjectFactory.named("Forest").withId(44).build();
      const waitingFor = optionalEffectChoiceWaitingForFactory
        .withData({ source_id: source.id, source_display_name: source.name, decision_subject_id: subject.id }).build();
      const rules_text = { before: "Look {U}.\n".repeat(20), highlighted: "You may shuffle.", after: "\nDraw." };
      const { container } = render(<OptionalEffectModalContent
        presentation={{ ...ponder, rules_text }} waitingFor={waitingFor}
        objects={{ [source.id]: source, [subject.id]: subject }} dispatch={vi.fn()} />);
      const mark = screen.getByText("You may shuffle.");
      expect(mark.closest("p")).toHaveClass("whitespace-pre-wrap");
      expect(container.querySelectorAll('img[alt="U"]')).toHaveLength(20);
      expect(screen.getByText("Hold to see the full card")).toBeInTheDocument();
      fireEvent.pointerEnter(mark, { pointerType: "mouse" });
      expect(inspect.mock.calls.at(-1)?.[0]).toBe(source.id);
      expect(screen.getByRole("button", { name: "Keep this order" })).toHaveFocus();
    } finally {
      inspect.mockRestore();
      Object.assign(window, screenSize);
    }
  });

  const bident: ChoicePresentation = {
    interaction_id: "test.2" as InteractionId,
    source: { name: "Bident of Thassa", object_id: 100 },
    trigger_events: [{ player: 1, event: { type: "DamageDealt", data: {
      source: "Grizzly Bears", amount: 2, kind: "Combat", recipient: { type: "Player" },
    } } }],
    question: { type: "DrawCards", player: you, count: 1 },
    default_answer: { type: "Accept" },
    outcomes: [
      { answer: { type: "Accept" }, label: { type: "DrawCards", player: you, count: 1 },
        remembered_label: { type: "AlwaysDraw", player: you, count: 1 }, tone: "neutral" },
      { answer: { type: "Decline" }, label: { type: "DontDraw" },
        remembered_label: { type: "NeverDraw" }, tone: "neutral" },
    ],
  };
  function keyed() {
    return optionalWaitingFor({ player: 0, source_id: 100, origin: { type: "Printed", trigger_index: 0 } }, true);
  }

  it("marks the captured English draw independently of the localized reference and answer", () => {
    const dispatch = vi.fn();
    const presentation = {
      ...capturedDraw,
      interaction_id: capturedDraw.interaction_id as InteractionId,
    } as ChoicePresentation;
    const prompt = (view: ChoicePresentation) => (
      <OptionalEffectModalContent presentation={view} waitingFor={optionalEffectChoiceWaitingForFactory
        .withData({ ...keyed().data, source_id: capturedDraw.source.object_id, source_display_name: capturedDraw.source.name }).build()} dispatch={dispatch} />
    );
    const localized = vi.mocked(useLocalizedCardContent);
    const translation = "カード１枚を引いてもよい。";
    localized.mockReturnValue({ name: "タッサの二叉槍", oracle_text: translation });
    try {
      const { container, rerender } = render(prompt(presentation));
      const assertEnglish = () => {
        const paragraph = container.querySelector('p[lang="en"]');
        expect(paragraph?.querySelectorAll("mark")).toHaveLength(1);
        expect(paragraph?.querySelector("mark")?.textContent).toBe("you may draw a card.");
        expect(paragraph?.textContent).toContain(capturedDraw.rules_text.before);
        expect(paragraph?.textContent).toContain("Creatures your opponents control attack this turn if able.");
      };
      assertEnglish();
      expect(localized).toHaveBeenCalledWith("Bident of Thassa");
      const details = container.querySelector("details");
      expect(details?.open).toBe(false);
      fireEvent.click(container.querySelector("summary")!);
      expect(details?.open).toBe(true);
      expect(details).toHaveTextContent(translation);
      assertEnglish();
      localized.mockReturnValue(null);
      rerender(prompt({ ...presentation }));
      expect(container.querySelector("details")).toBeNull();
      assertEnglish();
      fireEvent.click(screen.getByRole("button", { name: "Draw a card" }));
      expect(dispatch).toHaveBeenLastCalledWith({ type: "DecideOptionalEffect", data: { accept: true } });
      assertEnglish();
      fireEvent.click(screen.getByRole("button", { name: "Don't draw" }));
      expect(dispatch).toHaveBeenLastCalledWith({ type: "DecideOptionalEffect", data: { accept: false } });
      rerender(prompt({ ...presentation, rules_text: undefined }));
      expect(container.querySelector("mark")).toBeNull();
    } finally {
      localized.mockReturnValue(null);
    }
  });

  it("does not preview the graveyard Clone for a departed trigger source", () => {
    const clone = gameObjectFactory.creature().inGraveyard().named("Clone").withId(100).build();
    const source = { name: "Solemn Simulacrum", object_id: null };
    const waitingFor = optionalEffectChoiceWaitingForFactory
      .withData({ player: 0, source_id: clone.id, source_display_name: source.name })
      .build();
    render(
      <OptionalEffectModalContent
        presentation={{ ...bident, source, trigger_events: [] }}
        waitingFor={waitingFor}
        objects={{ [clone.id]: clone }}
        dispatch={vi.fn()}
      />,
    );
    expect(screen.getByText(source.name)).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Clone" })).not.toBeInTheDocument();
  });

  it("formats a delegated plural draw for the named seat", () => {
    const question = { type: "DrawCards", player: { type: "Player", id: 1 }, count: 2 } as const;
    const presentation = {
      ...bident, question,
      outcomes: [{ ...bident.outcomes[0], label: question }, bident.outcomes[1]],
    };
    render(<OptionalEffectModalContent presentation={presentation} waitingFor={keyed()} dispatch={vi.fn()} />);
    expect(screen.getByRole("dialog", { name: "Have Seat 2 draw 2 cards?" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Have Seat 2 draw 2 cards" })).toHaveFocus();
  });

  it("uses prompt identity for unbound sessions", () => {
    const prompt = (identity: string) => (
      <OptionalEffectModalContent
        presentation={{ ...bident, interaction_id: undefined }}
        promptIdentity={identity}
        waitingFor={keyed()}
        dispatch={vi.fn()}
      />
    );
    const { rerender } = render(prompt("first"));
    fireEvent.click(screen.getByLabelText("Don't ask again this game"));
    rerender(prompt("first"));
    expect(screen.getByLabelText("Don't ask again this game")).toBeChecked();
    rerender(prompt("second"));
    expect(screen.getByLabelText("Don't ask again this game")).not.toBeChecked();
  });

  it("leaves a Generic Temporal Extortion poll unfocused and untrapped on fresh Enter", async () => {
    const dispatch = vi.fn();
    const description = "Pay half your life, rounded up?";
    const waitingFor = opponentMayChoiceWaitingForFactory
      .withData({ player: 0, source_id: 100, description, remaining: [1] })
      .build();
    const presentation: ChoicePresentation = {
      source: { name: "Temporal Extortion", object_id: 100 },
      trigger_events: [],
      question: { type: "Generic", description },
      default_answer: null,
      outcomes: [
        { answer: { type: "Accept" }, label: { type: "Accept" }, remembered_label: null, tone: "neutral" },
        { answer: { type: "Decline" }, label: { type: "Decline" }, remembered_label: null, tone: "neutral" },
      ],
    };
    render(
      <>
        <OptionalEffectModalContent presentation={presentation} waitingFor={waitingFor} dispatch={dispatch} />
        <button>Outside</button>
      </>,
    );
    const yes = screen.getByRole("button", { name: "Yes" });
    const no = screen.getByRole("button", { name: "No" });
    expect(yes).not.toHaveFocus();
    expect(no).not.toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(dispatch).not.toHaveBeenCalled();
    await userEvent.tab();
    expect(yes).toHaveFocus();
    await userEvent.tab();
    expect(no).toHaveFocus();
    await userEvent.tab();
    expect(screen.getByRole("button", { name: "Outside" })).toHaveFocus();
  });

  it("omits unknown steps and shows the lobby name as plain text", () => {
    const playerNames = useMultiplayerStore.getState().playerNames;
    const name = "Zoë {R} {{count}} $&";
    useMultiplayerStore.setState({ playerNames: new Map([[1, name]]) });
    try {
      const presentation = structuredClone(bident);
      presentation.trigger_events.unshift({ event: { type: "Future" } } as never);
      render(<OptionalEffectModalContent presentation={presentation} waitingFor={keyed()} dispatch={vi.fn()} />);
      expect(screen.getAllByRole("listitem").map(item => item.textContent)).toEqual([
        `✓ Grizzly Bears dealt 2 combat damage to \u2068${name}\u2069`, "Draw a card?",
      ]);
    } finally {
      act(() => useMultiplayerStore.setState({ playerNames }));
    }
  });

  it("orders the trigger, completed look, current question and draw, with a legacy fallback", () => {
    const presentation: ChoicePresentation = {
      ...ponder,
      source: { name: "Pondering Mage", object_id: 100 },
      trigger_events: [{ player: 0, event: { type: "ZoneChanged", data: {
        card: { type: "Named", data: "Pondering Mage" }, from: "Stack", to: "Battlefield",
      } } }],
      done_steps: [{ type: "LookAtTop", library: you, count: 3 }],
      later_steps: [{ type: "Draw", player: you, count: 1 }],
    };
    const prompt = (view: ChoicePresentation) => (
      <OptionalEffectModalContent presentation={view} waitingFor={optionalWaitingFor()} dispatch={vi.fn()} />
    );
    const { rerender } = render(prompt(presentation));
    const rows = () => screen.getAllByRole("listitem").map((item) => [item.textContent, item.getAttribute("aria-current")]);
    expect(rows()).toEqual([
      ["✓ Pondering Mage entered the battlefield", null],
      ["✓ Look at 3", null],
      ["Shuffle your library?", "step"],
      ["Draw a card", null],
    ]);
    rerender(prompt(ponder));
    expect(rows()).toEqual([["Shuffle your library?", "step"]]);
  });

  it("uses the named seat and count supplied for each step", () => {
    const player = { type: "Player", id: 1 } as const;
    render(<OptionalEffectModalContent presentation={{
      ...ponder,
      question: { type: "ShuffleLibrary", library: player },
      done_steps: [{ type: "LookAtTop", library: player, count: 1 }],
      later_steps: [{ type: "Draw", player, count: 2 }],
    }} waitingFor={optionalWaitingFor()} dispatch={vi.fn()} />);
    expect(screen.getAllByRole("listitem").map(item => item.textContent)).toEqual([
      "✓ Look at the top 1 of Seat 2's library",
      "Shuffle Seat 2's library?",
      "Have Seat 2 draw 2 cards",
    ]);
  });

  it("opens Ponder with Keep first and focused, Enter declines without remembering", async () => {
    const dispatch = vi.fn();
    render(<OptionalEffectModalContent presentation={ponder} waitingFor={optionalEffectChoiceWaitingForFactory
      .withData({ ...optionalWaitingFor().data, source_display_name: "Ponder" }).build()} dispatch={dispatch} />);
    expect(screen.getByRole("dialog", { name: "Shuffle your library?" })).toBeInTheDocument();
    expect(screen.getByText("Ponder")).toBeInTheDocument();
    const keep = screen.getByRole("button", { name: "Keep this order" });
    expect(keep).toHaveFocus();
    expect(keep.nextElementSibling).toHaveTextContent("Shuffle library");
    expect(screen.queryByRole("checkbox")).toBeNull();
    await userEvent.keyboard("{Enter}");
    expect(dispatch).toHaveBeenCalledWith({ type: "DecideOptionalEffect", data: { accept: false } });
  });

  it.each([
    ["Don't ask again this game", "Never draw", "Decline", "ExactInstance"],
    ["Use this choice for every copy of this card this game", "Always draw", "Accept", "SameCard"],
  ])("saves the answer on the %s button", (checkbox, label, type, scope) => {
    const dispatch = vi.fn();
    render(<OptionalEffectModalContent presentation={bident} waitingFor={keyed()} dispatch={dispatch} />);
    expect(screen.getByRole("dialog", { name: "Draw a card?" })).toBeInTheDocument();
    expect(screen.getByText(/Grizzly Bears dealt 2 combat damage to \u2068Seat 2\u2069/)).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText(checkbox));
    fireEvent.click(screen.getByRole("button", { name: label }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "DecideOptionalEffectAndRemember", data: { choice: { type }, scope: { type: scope } },
    });
  });

  it("keeps remember state across duplicate delivery and resets on a new interaction", () => {
    const dispatch = vi.fn();
    const prompt = (presentation: ChoicePresentation) => (
      <OptionalEffectModalContent presentation={presentation} waitingFor={keyed()} dispatch={dispatch} />
    );
    const { rerender } = render(prompt(bident));
    fireEvent.click(screen.getByLabelText("Don't ask again this game"));
    rerender(prompt({ ...bident }));
    expect(screen.getByRole("button", { name: "Never draw" })).toBeInTheDocument();
    rerender(prompt({ ...bident, interaction_id: "test.3" as InteractionId }));
    const draw = screen.getByRole("button", { name: "Draw a card" });
    expect(draw).toHaveFocus();
    fireEvent.click(draw);
    expect(dispatch).toHaveBeenCalledWith({ type: "DecideOptionalEffect", data: { accept: true } });
  });

  it("keeps the original pointer deadline across delivery and restarts it for a new id", () => {
    const clock = vi.spyOn(performance, "now").mockReturnValue(0);
    const dispatch = vi.fn();
    const prompt = (presentation: ChoicePresentation) => (
      <OptionalEffectModalContent presentation={presentation} waitingFor={optionalWaitingFor()} dispatch={dispatch} />
    );
    const { rerender } = render(prompt(ponder));
    clock.mockReturnValue(CONFIRM_ACTIVATION_GUARD_MS);
    rerender(prompt({ ...ponder }));
    fireEvent.click(screen.getByRole("button", { name: "Shuffle library" }), { detail: 1 });
    expect(dispatch).toHaveBeenCalledWith({ type: "DecideOptionalEffect", data: { accept: true } });
    rerender(prompt({ ...ponder, interaction_id: "test.4" as InteractionId }));
    fireEvent.click(screen.getByRole("button", { name: "Shuffle library" }), { detail: 1 });
    expect(dispatch).toHaveBeenCalledTimes(1);
    clock.mockRestore();
  });
});
