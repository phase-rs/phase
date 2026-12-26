import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, it, vi } from "vitest";
import { paymentFrame } from "../../../adapter/__tests__/resolutionPaymentFixture";
import type { ChoicePresentation, PlayerRef } from "../../../adapter/types";
import i18n from "../../../i18n";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { OptionalEffectModalContent } from "../OptionalEffectModal";

vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
const dispatch = vi.fn();
const names = useMultiplayerStore.getState().playerNames;
afterEach(() => {
  cleanup();
  dispatch.mockClear();
  useMultiplayerStore.setState({ playerNames: names });
});
type Frame = ReturnType<typeof paymentFrame>;
function prompt({ wait, view }: Frame) {
  return <OptionalEffectModalContent waitingFor={wait} presentation={view} dispatch={dispatch} />;
}
function words(element: Element) {
  const copy = element.cloneNode(true) as Element;
  copy.querySelectorAll("img").forEach(img => img.replaceWith(`{${img.alt}}`));
  return copy.textContent;
}
const action = (label: string) => {
  const button = screen.getAllByRole("button").find(b => words(b) === label);
  expect(button, label).toBeDefined();
  return button!;
};
function check(title: string, yes: string, no: string) {
  const heading = screen.getByRole("heading", { level: 2 });
  const step = document.querySelector('[aria-current="step"]')!;
  const expected = [...title.matchAll(/\{([^}]+)\}/g)].map(m => m[1]);
  for (const element of [heading, step, action(yes)]) {
    expect(words(element)).toBe(element === heading || element === step ? title : yes);
    expect([...element.querySelectorAll("img")].map(img => img.alt)).toEqual(expected);
  }
  expect(action(no).querySelector("img")).toBeNull();
  expect(screen.getAllByRole("button").filter(b => [yes, no].includes(words(b) ?? "")).map(words)).toEqual([yes, no]);
  for (const b of [action(yes), action(no)]) {
    expect(b).not.toHaveFocus();
    expect(b).not.toHaveAttribute("aria-describedby");
  }
  expect(document.querySelector("mark")).toBeNull();
}

it.each(["Dawn", "Theory", "Vault", "Tithe", "Purifier", "Extort", "Parasite", "Delegated"] as const)(
  "renders the captured %s offer and dispatches only the selected answer", name => {
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Alex"], [1, "Jordan"]]) });
    const frame = paymentFrame(name);
    const cost = name === "Vault" ? "{4}" : ["Extort", "Parasite"].includes(name) ? "{W/B}" : "{2}";
    const pay = name === "Delegated" ? "Have Jordan pay " + cost : "Pay " + cost;
    const decline = name === "Delegated" ? "Have Jordan decline" : "Don't pay";
    for (const accept of [true, false]) {
      render(prompt(frame));
      check(pay + "?", pay, decline);
      const subtitle = screen.getByRole("heading", { level: 2 }).nextElementSibling!;
      expect(words(subtitle)).toBe(frame.wait.data.description!.replaceAll("~", frame.view.source!.name));
      expect(screen.getAllByRole("listitem").map(words)).toEqual([
        ...frame.view.trigger_events.map(e => "✓ " + e.label), pay + "?",
      ]);
      fireEvent.keyDown(document.body, { key: "Enter", repeat: true });
      expect(dispatch).not.toHaveBeenCalled();
      fireEvent.click(action(accept ? pay : decline));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept } });
      cleanup();
      dispatch.mockClear();
    }
  },
);

it.each(["ExactInstance", "SameCard"])("remembers only the answer under %s", scope => {
  for (const type of ["Accept", "Decline"]) {
    const frame = paymentFrame("Dawn");
    const { rerender } = render(prompt(frame));
    fireEvent.click(screen.getAllByRole("checkbox")[scope === "SameCard" ? 1 : 0]);
    rerender(prompt(structuredClone(frame)));
    action("Always accept");
    action("Always decline");
    fireEvent.click(action(type === "Accept" ? "Always accept" : "Always decline"));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({
      type: "DecideOptionalEffectAndRemember", data: { choice: { type }, scope: { type: scope } },
    });
    frame.view.interaction_id = "another.0.2" as ChoicePresentation["interaction_id"];
    frame.wait.data.same_card_may_trigger_choice_available = false;
    rerender(prompt(frame));
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(screen.getByRole("checkbox"));
    action("Always accept");
    rerender(<OptionalEffectModalContent waitingFor={structuredClone(frame.wait)} dispatch={dispatch} />);
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    cleanup();
    dispatch.mockClear();
  }
});

function nonPaymentFrame(type: "Generic" | "DrawCards" | "ShuffleLibrary", player: PlayerRef) {
  const frame = paymentFrame("Dawn");
  const [yes, no] = frame.view.outcomes;
  if (type === "Generic") {
    frame.view.question = { type, description: frame.wait.data.description ?? null };
    yes.label = { type: "Accept" };
    no.label = { type: "Decline" };
  } else if (type === "DrawCards") {
    frame.view.question = { type, player, count: 1 };
    yes.label = { type, player, count: 1 };
    yes.remembered_label = { type: "AlwaysDraw", player, count: 1 };
    no.label = { type: "DontDraw" };
    no.remembered_label = { type: "NeverDraw" };
  } else {
    frame.view.question = { type, library: player };
    yes.label = { type, library: player };
    yes.remembered_label = { type: "AlwaysShuffleLibrary", library: player };
    no.label = { type: "KeepLibraryOrder" };
    no.remembered_label = { type: "NeverShuffle" };
  }
  return frame;
}

function expectIsolatedName(element: Element, name: string) {
  const names = element.querySelectorAll("bdi");
  expect(names).toHaveLength(1);
  expect(names[0].childNodes).toHaveLength(1);
  expect(names[0].firstChild?.nodeType).toBe(Node.TEXT_NODE);
  expect(names[0].textContent).toBe(name);
}

const literalName = "Alex {9}\u202e";
// A direct P2P guest's name skips the lobby's validation, so it can hold anything.
it.each([literalName, "Al\u001fex", "\uE001Al\uE000ex\uE001"])("keeps the delegated payer literal and renders only the price as mana: %j", name => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, name]]) });
  render(prompt(paymentFrame("Delegated")));
  const pay = `Have ${name} pay {2}`;
  for (const [element, sentence] of [
    [screen.getByRole("heading", { level: 2 }), `${pay}?`],
    [document.querySelector('[aria-current="step"]')!, `${pay}?`],
    [action(pay), pay],
  ] as const) {
    expect(words(element)).toBe(sentence);
    expectIsolatedName(element, name);
    expect([...element.querySelectorAll("img")].map(img => img.alt)).toEqual(["2"]);
  }
  const decline = action(`Have ${name} decline`);
  expectIsolatedName(decline, name);
  expect(decline.querySelector("img")).toBeNull();
});

it.each(["", "  ", "\u200b", "\u2060\u202e", "\u3164", "\u200b".repeat(64) + "Alex", 42])("names the seat when the payer's name shows nothing: %j", name => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, name as string]]) });
  render(prompt(paymentFrame("Delegated")));
  check("Have Seat 2 pay {2}?", "Have Seat 2 pay {2}", "Have Seat 2 decline");
});

it.each(["ShuffleLibrary", "DrawCards"] as const)("keeps the player literal in %s", type => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, literalName]]) });
  render(prompt(nonPaymentFrame(type, { type: "Player", id: 1 })));
  const label = type === "ShuffleLibrary" ? `Shuffle ${literalName}'s library` : `Have ${literalName} draw a card`;
  const always = type === "ShuffleLibrary" ? `Always shuffle ${literalName}'s library` : `Always have ${literalName} draw a card`;
  for (const element of [screen.getByRole("heading", { level: 2 }), document.querySelector('[aria-current="step"]')!, action(label)]) {
    expectIsolatedName(element, literalName);
    expect(element.querySelector("img")).toBeNull();
  }
  fireEvent.click(screen.getAllByRole("checkbox")[0]);
  expectIsolatedName(action(always), literalName);
  expect(action(always).querySelector("img")).toBeNull();
});

it("keeps translation braces in a name apart from the count", async () => {
  const name = "Al{{count}}ex\u202e";
  const player = { type: "Player", id: 1 } as const;
  useMultiplayerStore.setState({ playerNames: new Map([[1, name]]) });
  const frame = nonPaymentFrame("DrawCards", player);
  Object.assign(frame.view.question, { count: 3 });
  Object.assign(frame.view.outcomes[0].label, { count: 3 });
  Object.assign(frame.view.outcomes[0].remembered_label!, { count: 3 });
  frame.view.done_steps = [{ type: "LookAtTop", library: player, count: 3 }];
  frame.view.later_steps = [{ type: "Draw", player, count: 3 }];
  const ja = i18n.cloneInstance({ lng: "ja", fallbackLng: false });
  await ja.changeLanguage("ja");
  render(<I18nextProvider i18n={ja}>{prompt(frame)}</I18nextProvider>);
  const draw = `${name}にカードを3枚引かせる`;
  expect(words(screen.getByRole("heading", { level: 2 }))).toBe(`${name}にカードを3枚引かせますか？`);
  expect([...document.querySelectorAll("li")].map(step => words(step)).slice(-3)).toEqual([
    `✓ ${name}のライブラリーの一番上から3枚を見る`, `${name}にカードを3枚引かせますか？`, draw,
  ]);
  for (const step of [...document.querySelectorAll("li")].slice(-3)) expectIsolatedName(step, name);
  action(draw);
  fireEvent.click(screen.getAllByRole("checkbox")[0]);
  action(`常に${draw}`);
});

it.each(["Generic", "DrawCards", "ShuffleLibrary"] as const)(
  "rejects remembered payment labels on keyed %s prompts", type => {
    const frame = nonPaymentFrame(type, { type: "You" });
    const { rerender } = render(prompt(frame));
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    const control = { Generic: "Always accept", DrawCards: "Always draw", ShuffleLibrary: "Always shuffle" }[type];
    action(control);
    for (const answer of [{ type: "Accept" }, null]) {
      const bad = structuredClone(frame);
      Object.assign(bad.view.outcomes[0], { remembered_label: { type: "ResolutionPayment", answer } });
      rerender(prompt(bad));
      expect(document.querySelector("[aria-current=step]")).toBeNull();
      action("Yes");
      action("No");
      rerender(prompt(frame));
      action(control);
    }
  },
);

it.each(["a".repeat(257), "é".repeat(129)])("keeps the independent identity for oversized id %s", id => {
  const { wait, view } = paymentFrame("Dawn");
  const modal = (identity: string) => <OptionalEffectModalContent waitingFor={wait} presentation={view}
    promptIdentity={identity} dispatch={dispatch} />;
  view.interaction_id = id.slice(1) as ChoicePresentation["interaction_id"];
  const { rerender } = render(modal("first"));
  action("Pay {2}");
  view.interaction_id = id as ChoicePresentation["interaction_id"];
  rerender(modal("first"));
  action("Yes");
  fireEvent.click(screen.getAllByRole("checkbox")[0]);
  rerender(modal("second"));
  expect(screen.getAllByRole("checkbox")[0]).not.toBeChecked();
});

it("retains the occurrence and only links the authorized preview on fallback", () => {
  const { wait, view } = paymentFrame("Dawn");
  const source = gameObjectFactory.named("Dawn of Hope").withId(wait.data.source_id).build();
  const inspect = vi.spyOn(useUiStore.getState(), "inspectObject").mockImplementation(() => {});
  const modal = () => <OptionalEffectModalContent waitingFor={structuredClone(wait)} presentation={structuredClone(view)}
    objects={{ [source.id]: source }} dispatch={dispatch} />;
  const hover = () => fireEvent.pointerEnter(screen.getByRole("heading", { level: 2 }), { pointerType: "mouse" });
  try {
    const { rerender } = render(modal());
    hover();
    expect(inspect.mock.calls.at(-1)?.[0]).toBe(source.id);
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    view.outcomes.reverse();
    inspect.mockClear();
    rerender(modal());
    action("Yes");
    expect(screen.getAllByRole("checkbox")[0]).toBeChecked();
    hover();
    expect(inspect.mock.calls.at(-1)?.[0]).toBe(source.id);
    view.source!.object_id = null;
    inspect.mockClear();
    rerender(modal());
    hover();
    expect(inspect).not.toHaveBeenCalled();
    view.interaction_id = "next" as ChoicePresentation["interaction_id"];
    rerender(modal());
    expect(screen.getAllByRole("checkbox")[0]).not.toBeChecked();
  } finally {
    inspect.mockRestore();
  }
});

it("drops all typed context on each independent wire mismatch", () => {
  const good = paymentFrame("Dawn");
  const { rerender } = render(prompt(good));
  const mutations: ((f: Frame) => void)[] = [
    ...["source", "default_answer", "question", "outcomes", "trigger_events", "later_steps", "done_steps"].map(k => (f: Frame) => { Reflect.deleteProperty(f.view, k); }),
    ...["cost", "description", "payer"].map(k => (f: Frame) => { Reflect.deleteProperty(f.view.question, k); }),
    ...["remembered_label", "answer", "label"].map(k => (f: Frame) => { Reflect.deleteProperty(f.view.outcomes[0], k); }),
    ...[{}, { generic: -1 }, { generic: 0.5 }, { generic: 2 ** 32 }, { shards: ["X"] }, { shards: ["Blue", "?"] },
      { type: "NoCost" }, { other: 1 }].map(patch => (f: Frame) => {
      if (f.view.question.type !== "PayResolutionMana") throw Error();
      if (Object.keys(patch).length) Object.assign(f.view.question.cost, patch);
      else Reflect.deleteProperty(f.view.question.cost, "generic");
    }),
    f => Object.assign(f.view.question, { type: "Unknown" }),
    f => Object.assign(f.wait, { type: "OpponentMayChoice" }),
    f => Object.assign(f.view.question, { payer: { type: "Player", id: 1 } }),
    f => Object.assign(f.view.question, { payer: { type: "You", id: 0 } }),
    f => Object.assign(f.view.question, { description: "stale" }),
    f => Object.assign(f.view.question, { description: " " }),
    f => Object.assign(f.view.question, { consequence: {} }),
    f => Object.assign(f.view, { rules_text: { before: "", highlighted: "stale", after: "" } }),
    f => Object.assign(f.view, { source: { name: "bad", object_id: 999 } }),
    f => Object.assign(f.view, { interaction_id: 7 }),
    f => Object.assign(f.view, { trigger_events: [{ label: 2 }] }),
    f => Object.assign(f.view, { later_steps: [{}] }),
    f => Object.assign(f.view, { done_steps: [{}] }),
    f => { f.view.default_answer = { type: "Accept" }; },
    f => { f.view.outcomes.reverse(); },
    f => { f.view.outcomes.pop(); },
    f => { f.view.outcomes[1] = f.view.outcomes[0]; },
    f => { f.view.outcomes[0].tone = "safe"; },
    f => { f.view.outcomes[0].label = { type: "ResolutionPayment", answer: { type: "Decline" } }; },
    f => Object.assign(f.view.outcomes[0].label, { extra: true }),
    f => { f.view.outcomes[0].remembered_label = { type: "AlwaysDecline" }; },
    f => { f.view.outcomes[0].remembered_label = null; },
    f => { Reflect.deleteProperty(f.wait.data, "may_trigger_key"); },
  ];
  for (const mutate of mutations) {
    const bad = structuredClone(good);
    mutate(bad);
    rerender(prompt(bad));
    expect(screen.getByRole("heading", { level: 2 })).toHaveTextContent("Dawn of Hope - Optional Effect");
    expect(document.querySelector("mark, [aria-current=step]")).toBeNull();
    expect(words(screen.getByRole("heading", { level: 2 }).nextElementSibling!)).toBe(good.wait.data.description);
    expect(action("No")).not.toHaveFocus();
    fireEvent.click(action("Yes"));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept: true } });
    dispatch.mockClear();
    rerender(prompt(good));
    check("Pay {2}?", "Pay {2}", "Don't pay");
  }
});

it("clears the delegated recipient on a new unkeyed Vault offer", () => {
  const { rerender } = render(prompt(paymentFrame("Delegated")));
  action("Have Seat 2 decline");
  const next = paymentFrame("Vault");
  Reflect.deleteProperty(next.wait.data, "may_trigger_key");
  next.view.outcomes.forEach(o => { o.remembered_label = null; });
  next.view.interaction_id = "vault.0.2" as ChoicePresentation["interaction_id"];
  rerender(prompt(next));
  check("Pay {4}?", "Pay {4}", "Don't pay");
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(document.body.textContent).not.toContain("Seat 2");
});

it.each([
  ["en", "Pay #?", "Have @ pay #?", "Pay #", "Don't pay", "Have @ pay #", "Have @ decline", "Always accept", "Always decline"],
  ["de", "# bezahlen?", "@ # bezahlen lassen?", "# bezahlen", "Nicht bezahlen", "@ # bezahlen lassen", "@ ablehnen lassen", "Immer annehmen", "Immer ablehnen"],
  ["es", "¿Pagar #?", "¿Hacer que @ pague #?", "Pagar #", "No pagar", "Hacer que @ pague #", "Hacer que @ rechace el pago", "Aceptar siempre", "Rechazar siempre"],
  ["fr", "Payer # ?", "Faire payer # à @ ?", "Payer #", "Ne pas payer", "Faire payer # à @", "Faire refuser le paiement à @", "Toujours accepter", "Toujours refuser"],
  ["it", "Pagare #?", "Far pagare # a @?", "Paga #", "Non pagare", "Fai pagare # a @", "Fai rifiutare il pagamento a @", "Accetta sempre", "Rifiuta sempre"],
  ["ja", "#を支払いますか？", "@に#を支払わせますか？", "#を支払う", "支払わない", "@に#を支払わせる", "@に断らせる", "常に承諾する", "常に断る"],
  ["pl", "Zapłacić #?", "Czy @ ma zapłacić #?", "Zapłać #", "Nie płać", "Niech @ zapłaci #", "Niech @ odmówi", "Zawsze akceptuj", "Zawsze odrzucaj"],
  ["pt", "Pagar #?", "Fazer @ pagar #?", "Pagar #", "Não pagar", "Fazer @ pagar #", "Fazer @ recusar", "Sempre aceitar", "Sempre recusar"],
  ["zh", "支付#？", "让@支付#？", "支付#", "不支付", "让@支付#", "让@拒绝", "总是接受", "总是拒绝"],
])("renders %s with no language fallback", async (lng, question, named, pay, decline, havePay, haveDecline, always, never) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  const player = "Jordan O'Connor-Williams";
  useMultiplayerStore.setState({ playerNames: new Map([[1, player]]) });
  for (const delegated of [false, true]) for (const zero of [false, true]) {
    const frame = paymentFrame(delegated ? "Delegated" : "Dawn");
    if (frame.view.question.type !== "PayResolutionMana") throw Error();
    frame.view.question.cost = { type: "Cost", generic: 0, shards: zero ? [] : ["Colorless", "Red", "Red", "WhiteBlack"] };
    const format = (s: string) => s.replace("@", player).replace("#", zero ? "{0}" : "{C}{R}{R}{W/B}");
    render(<I18nextProvider i18n={local}>{prompt(frame)}</I18nextProvider>);
    check(format(delegated ? named : question), format(delegated ? havePay : pay), format(delegated ? haveDecline : decline));
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    action(always);
    action(never);
    cleanup();
  }
});
