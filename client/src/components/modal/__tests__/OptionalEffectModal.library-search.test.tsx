import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, it, vi } from "vitest";
import type { ChoicePresentation, PlayerRef, WaitingFor } from "../../../adapter/types";
import i18n from "../../../i18n";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { OptionalEffectModalContent } from "../OptionalEffectModal";

vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
const names = useMultiplayerStore.getState().playerNames;
afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({ playerNames: names });
});

function offer(delegated = false, basic = true) {
  const library: PlayerRef = delegated ? { type: "Player", id: 1 } : { type: "You" };
  const waitingFor: Extract<WaitingFor, { type: "OptionalEffectChoice" }> = {
    type: "OptionalEffectChoice", data: {
      player: 1, source_id: 7, source_display_name: "Solemn Simulacrum",
      description: "When ~ enters, you may search your library for a basic land card, put it onto the battlefield tapped, then shuffle.",
    },
  };
  const presentation: ChoicePresentation = {
    source: { name: "Solemn Simulacrum", object_id: 7 },
    trigger_events: [], done_steps: [], later_steps: [], default_answer: null,
    question: { type: "SearchLibrary", library, find: basic ? { type: "BasicLand" } : null },
    outcomes: [
      { answer: { type: "Accept" }, label: { type: "SearchLibrary", library }, tone: "neutral", remembered_label: null },
      { answer: { type: "Decline" }, label: { type: "DontSearch" }, tone: "neutral", remembered_label: null },
    ],
  };
  return { waitingFor, presentation, submitter: delegated ? 0 : 1, dispatch: vi.fn() };
}
const copy = {
  en: ["Search your library?", "Search Bea's library?", "Search your library for a basic land?", "Search Bea's library for a basic land?", "Search your library", "Search Bea's library", "Don't search"],
  de: ["Deine Bibliothek durchsuchen?", "Die Bibliothek von Bea durchsuchen?", "Deine Bibliothek nach einem Standardland durchsuchen?", "Die Bibliothek von Bea nach einem Standardland durchsuchen?", "Deine Bibliothek durchsuchen", "Die Bibliothek von Bea durchsuchen", "Nicht durchsuchen"],
  es: ["¿Buscar en tu biblioteca?", "¿Buscar en la biblioteca de Bea?", "¿Buscar una tierra básica en tu biblioteca?", "¿Buscar una tierra básica en la biblioteca de Bea?", "Buscar en tu biblioteca", "Buscar en la biblioteca de Bea", "No buscar"],
  fr: ["Chercher dans votre bibliothèque ?", "Chercher dans la bibliothèque du joueur Bea ?", "Chercher un terrain de base dans votre bibliothèque ?", "Chercher un terrain de base dans la bibliothèque du joueur Bea ?", "Chercher dans votre bibliothèque", "Chercher dans la bibliothèque du joueur Bea", "Ne pas chercher"],
  it: ["Vuoi passare in rassegna il tuo grimorio?", "Vuoi passare in rassegna il grimorio di Bea?", "Vuoi cercare una terra base nel tuo grimorio?", "Vuoi cercare una terra base nel grimorio di Bea?", "Passa in rassegna il tuo grimorio", "Passa in rassegna il grimorio di Bea", "Non cercare"],
  ja: ["あなたのライブラリーを探しますか？", "Beaのライブラリーを探しますか？", "あなたのライブラリーから基本土地を探しますか？", "Beaのライブラリーから基本土地を探しますか？", "あなたのライブラリーを探す", "Beaのライブラリーを探す", "探さない"],
  pl: ["Przeszukać twoją bibliotekę?", "Przeszukać bibliotekę gracza Bea?", "Poszukać lądu podstawowego w twojej bibliotece?", "Poszukać lądu podstawowego w bibliotece gracza Bea?", "Przeszukaj twoją bibliotekę", "Przeszukaj bibliotekę gracza Bea", "Nie szukaj"],
  pt: ["Procurar em seu grimório?", "Procurar no grimório de Bea?", "Procurar um terreno básico em seu grimório?", "Procurar um terreno básico no grimório de Bea?", "Procurar em seu grimório", "Procurar no grimório de Bea", "Não procurar"],
  zh: ["搜寻你的牌库吗？", "搜寻Bea的牌库吗？", "从你的牌库中搜寻一张基本地吗？", "从Bea的牌库中搜寻一张基本地吗？", "搜寻你的牌库", "搜寻Bea的牌库", "不搜寻"],
};
const heading = () => screen.getByRole("heading", { level: 2 });
const button = (name: string) => screen.getAllByRole("button").find(node => node.textContent === name)!;

it.each(Object.entries(copy))("shows both search titles and both library owners in %s", async (lng, labels) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Bea"]]) });
  for (const delegated of [false, true]) for (const basic of [false, true]) {
    const props = offer(delegated, basic);
    render(<I18nextProvider i18n={local}><OptionalEffectModalContent {...props} /></I18nextProvider>);
    expect(heading().textContent).toBe(labels[Number(delegated) + 2 * Number(basic)]);
    expect(heading().nextElementSibling?.textContent).toBe(props.waitingFor.data.description!.replace("~", "Solemn Simulacrum"));
    const yes = button(labels[delegated ? 5 : 4]);
    const no = button(labels[6]);
    for (const node of [yes, no]) {
      expect(node).toHaveClass("bg-white/5");
      expect(node).not.toHaveFocus();
    }
    if (delegated) for (const node of [heading(), yes]) expect(node.querySelector("bdi")?.textContent).toBe("Bea");
    fireEvent.click(basic ? yes : no);
    expect(props.dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept: basic } });
    cleanup();
  }
});

it("uses a seat for a missing name and isolates uninterpreted names", () => {
  for (const name of [undefined, "{{player}} $t(common:cancel)"]) {
    useMultiplayerStore.setState({ playerNames: new Map(name ? [[1, name]] : []) });
    render(<OptionalEffectModalContent {...offer(true)} />);
    expect(heading().textContent).toBe(`Search ${name ?? "Seat 2"}'s library for a basic land?`);
    cleanup();
  }
});

function remember(props: ReturnType<typeof offer>, player = 1) {
  props.waitingFor.data.may_trigger_key = { player, source_id: 7, origin: { type: "Printed", trigger_index: 0 } };
  props.presentation.outcomes[0].remembered_label = { type: "AlwaysAccept" };
  props.presentation.outcomes[1].remembered_label = { type: "AlwaysDecline" };
}

it.each(["Accept", "Decline"] as const)("remembers a general %s", type => {
  const props = offer();
  remember(props);
  render(<OptionalEffectModalContent {...props} />);
  fireEvent.click(screen.getByRole("checkbox"));
  fireEvent.click(button(type === "Accept" ? "Always accept" : "Always decline"));
  expect(props.dispatch).toHaveBeenCalledExactlyOnceWith({
    type: "DecideOptionalEffectAndRemember", data: { choice: { type }, scope: { type: "ExactInstance" } },
  });
});

const corrupt: Record<string, (p: ReturnType<typeof offer>) => void> = {
  find: p => Object.assign(p.presentation.question, { find: { type: "Land" } }),
  extraFind: p => Object.assign(p.presentation.question, { find: { type: "BasicLand", count: 2 } }),
  extraPlayer: p => Object.assign(p.presentation.question, { library: { type: "Player", id: 1, name: "Ada" } }),
  extraAccept: p => Object.assign(p.presentation.outcomes[0].label, { count: 2 }),
  extraDecline: p => Object.assign(p.presentation.outcomes[1].label, { library: { type: "You" } }),
  extraOwner: p => Object.assign(p.presentation.outcomes[0].label, { library: { type: "Player", id: 1, name: "Ada" } }),
  otherOwner: p => Object.assign(p.presentation.outcomes[0].label, { library: { type: "Player", id: 2 } }),
  noSubmitter: p => Reflect.deleteProperty(p, "submitter"),
  noSource: p => p.presentation.source = null,
  invalidSource: p => { p.presentation.source = null; delete p.waitingFor.data.source_display_name; p.waitingFor.data.source_id = -1; },
  wrongKey: p => remember(p, 0),
  wrongKeySource: p => { remember(p); p.waitingFor.data.may_trigger_key!.source_id = 8; },
  wrongMemory: p => { remember(p); p.presentation.outcomes[0].remembered_label = { type: "AlwaysDecline" }; },
  rememberedSearch: p => {
    p.presentation.question = { type: "Generic", description: null };
    p.presentation.outcomes[0].remembered_label = p.presentation.outcomes[0].label;
    p.presentation.outcomes[0].label = { type: "Accept" };
    p.presentation.outcomes[1].label = { type: "Decline" };
  },
  reverseYes: p => { p.presentation.question = { type: "Generic", description: null }; p.presentation.outcomes[1].label = { type: "Decline" }; },
  reverseNo: p => { p.presentation.question = { type: "Generic", description: null }; p.presentation.outcomes[0].label = { type: "Accept" }; },
  missing: p => Reflect.deleteProperty(p.presentation.question, "find"),
  extra: p => Object.assign(p.presentation.question, { destination: "Hand" }),
  player: p => Object.assign(p.presentation.question, { library: { type: "Player", id: 2 } }),
  viewer: p => p.submitter = 1,
  library: p => p.presentation.outcomes[0].label = { type: "SearchLibrary", library: { type: "You" } },
  yes: p => p.presentation.outcomes[0].label = { type: "ShuffleLibrary", library: { type: "Player", id: 1 } },
  no: p => p.presentation.outcomes[1].label = { type: "DontDraw" },
  remembered: p => p.presentation.outcomes[1].remembered_label = { type: "NeverDraw" },
  default: p => p.presentation.default_answer = { type: "Accept" },
  subject: p => p.waitingFor.data.decision_subject_id = 3,
  blank: p => p.waitingFor.data.description = " ",
  numericDescription: p => Object.assign(p.waitingFor.data, { description: 42 }),
  tone: p => p.presentation.outcomes[0].tone = "safe",
  wrongAnswer: p => p.presentation.outcomes[0].answer = { type: "Decline" },
  order: p => p.presentation.outcomes.reverse(),
  preview: p => p.presentation.rules_text = { before: "", highlighted: "Hidden", after: "" },
};
it.each(Object.entries(corrupt))("falls back to the original decision for invalid %s", (_, change) => {
  for (const accept of [false, true]) {
    const props = offer(true);
    change(props);
    render(<OptionalEffectModalContent {...props} />);
    expect(document.querySelector('[aria-current="step"]')).toBeNull();
    expect(screen.queryByText("Hidden")).toBeNull();
    fireEvent.click(button(accept ? "Yes" : "No"));
    expect(props.dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept } });
    cleanup();
  }
});
