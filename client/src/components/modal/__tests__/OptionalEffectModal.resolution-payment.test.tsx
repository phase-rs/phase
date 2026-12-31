import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, it, vi } from "vitest";
import { paymentFrame } from "../../../adapter/__tests__/resolutionPaymentFixture";
import type { ChoicePresentation, PlayerRef } from "../../../adapter/types";
import i18n from "../../../i18n";
import { useGameStore } from "../../../stores/gameStore";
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

it.each([
  ["Dawn", "Pay {2} to draw a card", "Don't pay"],
  ["Theory", "Pay {2} to draw a card", "Don't pay"],
  ["Purifier", "Pay {2} to draw a card", "Don't pay"],
  ["Initiate", "Pay {1} to gain 1 life", "Don't pay"],
  ["Vault", "Pay {4} to untap Mana Vault", "Don't pay"],
  ["Brigid", "Pay {G} to transform Brigid, Clachan's Heart", "Don't pay"],
  ["Tithe", "Pay {2}", "Let Alex create a Treasure token"],
  ["TitheLocal", "Pay {2}", "Let Jordan create a Treasure token"],
  ["DelegatedTithe", "Have Jordan pay {2}", "Create a Treasure token"],
  ["Guest", "Have Alex pay {2} to draw a card", "Have Alex decline"],
  ["Delegated", "Have Jordan pay {2} to draw a card", "Have Jordan decline"],
  ["Extort", "Pay {W/B}", "Don't pay"],
  ["Parasite", "Pay {W/B}", "Don't pay"],
] as const)(
  "renders the captured %s offer and dispatches only the selected answer", (name, pay, decline) => {
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Alex"], [1, "Jordan"]]) });
    const frame = paymentFrame(name);
    for (const accept of [true, false]) {
      render(prompt(frame));
      check(pay + "?", pay, decline);
      const subtitle = screen.getByRole("heading", { level: 2 }).nextElementSibling!;
      expect(words(subtitle)).toBe(frame.wait.data.description!.replaceAll("~", frame.view.source!.name));
      expect(screen.getAllByRole("listitem").map(words)).toEqual([
        ...frame.view.trigger_events.map(e => {
          if (e.event.type !== "SpellCast") throw Error("unexpected capture");
          return `✓ ${e.player === 0 ? "You" : "\u2068Jordan\u2069"} cast ${e.event.data.spell}`;
        }), pay + "?",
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
  const pay = `Have ${name} pay {2} to draw a card`;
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
  cleanup();
  render(prompt(paymentFrame("TitheLocal")));
  const treasure = action(`Let ${name} create a Treasure token`);
  expectIsolatedName(treasure, name);
  expect(treasure.querySelector("img")).toBeNull();
});

it.each(["", "  ", "\u200b", "\u2060\u202e", "\u3164", "\u200b".repeat(64) + "Alex", 42])("names the seat when the payer's name shows nothing: %j", name => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, name as string]]) });
  render(prompt(paymentFrame("Delegated")));
  check("Have Seat 2 pay {2} to draw a card?", "Have Seat 2 pay {2} to draw a card", "Have Seat 2 decline");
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
  action("Pay {2} to draw a card");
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

it("keeps both answers available when the wait description is malformed", () => {
  const frame = paymentFrame("Dawn");
  Object.assign(frame.wait.data, { description: 42 });
  render(prompt(frame));
  action("Yes");
  fireEvent.click(action("No"));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept: false } });
});

it("drops all typed context on each independent wire mismatch", () => {
  const good = paymentFrame("Dawn");
  const { rerender } = render(prompt(good));
  const cast = { type: "SpellCast", data: { spell: "Opt" } };
  const mutations: ((f: Frame) => void)[] = [
    ...["source", "default_answer", "question", "outcomes", "trigger_events", "later_steps", "done_steps"].map(k => (f: Frame) => { Reflect.deleteProperty(f.view, k); }),
    ...["cost", "description", "payer", "consequence"].map(k => (f: Frame) => { Reflect.deleteProperty(f.view.question, k); }),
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
    f => Object.assign(f.view.question, { consequence: undefined }),
    f => Object.assign(f.view.question, { consequence: {} }),
    f => Object.assign(f.view, { rules_text: { before: "", highlighted: "stale", after: "" } }),
    f => Object.assign(f.view, { source: { name: "bad", object_id: 999 } }),
    f => Object.assign(f.view, { interaction_id: 7 }),
    f => Object.assign(f.view, { trigger_events: [{ label: 2 }] }),
    ...[
      { label: "Draw" }, { event: cast, player: 256 }, { event: cast, player: 0, object_id: -1 },
      { event: cast, player: 0, label: "legacy" }, { event: { ...cast, extra: true }, player: 0 },
      { event: { type: "Future", data: {} } }, { event: { ...cast, data: {} }, player: 0 },
      { event: { ...cast, data: { spell: " " } }, player: 0 },
      { event: { ...cast, data: { spell: "Opt", controller: 1 } }, player: 0 },
    ].map(row => (f: Frame) => Object.assign(f.view, { trigger_events: [{ event: cast, player: 0 }, row] })),
    f => { f.wait.data.player = 256; },
    f => { f.wait.data.may_trigger_key!.player = 256; },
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
    check("Pay {2} to draw a card?", "Pay {2} to draw a card", "Don't pay");
  }
});

function consequence(frame: Frame) {
  const q = frame.view.question;
  if (q.type !== "PayResolutionMana" || !q.consequence) throw Error("expected named payment");
  return q.consequence;
}

it.each(["Dawn", "Delegated", "Initiate", "Brigid", "Vault", "TitheLocal"] as const)(
  "discards malformed %s consequences and recovers", name => {
    const good = paymentFrame(name);
    const { instruction, answer } = consequence(good);
    const { rerender } = render(prompt(good));
    const title = words(screen.getByRole("heading", { level: 2 }));
    const edits: ((f: Frame) => void)[] = [
      f => Object.assign(consequence(f), { extra: true }),
      f => Reflect.deleteProperty(consequence(f), "instruction"),
      f => Object.assign(consequence(f).answer, { extra: true }),
      f => Object.assign(consequence(f).answer, { type: "Maybe" }),
      f => Object.assign(consequence(f).answer, { type: answer.type === "Accept" ? "Decline" : "Accept" }),
      f => Object.assign(consequence(f).instruction, { extra: true }),
      f => Object.assign(consequence(f).instruction, { type: "Unknown" }),
    ];
    if ("player" in instruction) {
      const patch = (player: unknown) => (f: Frame) => Object.assign(consequence(f).instruction, { player });
      edits.push(patch(null), patch({ type: "Unknown" }), patch({ ...instruction.player, extra: 1 }),
        patch({ type: "Player", id: -1 }), patch({ type: "Player", id: 256 }), patch({ type: "Player" }));
      if (instruction.type === "CreateToken") {
        edits.push(f => Object.assign(consequence(f).instruction, { kind: "Gold" }));
      } else {
        edits.push(patch({ type: "Player", id: 0 }));
      }
      const key = instruction.type === "GainLife" ? "amount" : "count";
      for (const value of [0, -1, 0.5, 2 ** 31, 2 ** 53, "1", null]) {
        edits.push(f => Object.assign(consequence(f).instruction, { [key]: value }));
      }
      const unlinked = structuredClone(good);
      unlinked.view.source = null;
      rerender(prompt(unlinked));
      expect(words(screen.getByRole("heading", { level: 2 }))).toBe(title);
      if (name === "TitheLocal") action("Let Seat 2 create a Treasure token");
    } else {
      edits.push(f => { f.view.source = null; }, f => { f.view.source!.object_id = null; },
        f => Reflect.deleteProperty(f.view.source!, "object_id"),
        f => { f.view.source!.object_id = 999; },
        f => { f.view.source!.name = " "; f.wait.data.source_display_name = " "; });
      const zero = structuredClone(good);
      zero.view.source!.object_id = zero.wait.data.source_id = 0;
      rerender(prompt(zero));
      expect(words(screen.getByRole("heading", { level: 2 }))).toBe(title);
    }
    rerender(prompt(good));
    for (const edit of edits) {
      expect(document.querySelector("[aria-current=step]")).not.toBeNull();
      const bad = structuredClone(good);
      edit(bad);
      rerender(prompt(bad));
      expect(document.querySelector("mark, [aria-current=step]")).toBeNull();
      expect(words(screen.getByRole("heading", { level: 2 }).nextElementSibling!))
        .toBe(bad.wait.data.description!.replaceAll("~", bad.wait.data.source_display_name ?? "this"));
      action("Yes");
      fireEvent.click(action("No"));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept: false } });
      dispatch.mockClear();
      rerender(prompt(good));
      expect(words(screen.getByRole("heading", { level: 2 }))).toBe(title);
    }
  },
);

it("uses the authorised submitter as you in delegated trigger rows", () => {
  const frame = paymentFrame("Guest");
  const { gameMode } = useGameStore.getState();
  const { activePlayerId } = useMultiplayerStore.getState();
  useGameStore.setState({ gameMode: "online" });
  useMultiplayerStore.setState({ activePlayerId: frame.chooser, playerNames: new Map([[0, "Alex"], [1, "Jordan"]]) });
  try {
    frame.view.trigger_events = [
      { player: frame.wait.data.player, event: { type: "SpellCast", data: { spell: "Opt" } } },
      { player: frame.chooser, event: { type: "CardsRevealed", data: { cards: { type: "Count", data: 1 } } } },
    ];
    render(prompt(frame));
    expect(screen.getAllByRole("listitem").map(words)).toEqual([
      "✓ \u2068Alex\u2069 cast Opt", "✓ You revealed 1 card", "Have Alex pay {2} to draw a card?",
    ]);
  } finally {
    cleanup();
    useGameStore.setState({ gameMode });
    useMultiplayerStore.setState({ activePlayerId });
  }
});

it("accepts the largest player ID independently of larger object IDs", () => {
  const frame = paymentFrame("TitheLocal");
  Object.assign(consequence(frame).instruction, { player: { type: "Player", id: 255 } });
  frame.view.source!.object_id = frame.wait.data.source_id = 256;
  frame.view.trigger_events = [{ event: { type: "SpellCast", data: { spell: "Opt" } }, player: 255, object_id: 256 }];
  render(prompt(frame));
  expect(screen.getByText(/\u2068Seat 256\u2069 cast Opt/)).toBeInTheDocument();
  check("Pay {2}?", "Pay {2}", "Let Seat 256 create a Treasure token");
});

it("clears the delegated recipient on a new unkeyed Vault offer", () => {
  const { rerender } = render(prompt(paymentFrame("Delegated")));
  action("Have Seat 2 decline");
  const next = paymentFrame("Vault");
  Reflect.deleteProperty(next.wait.data, "may_trigger_key");
  next.view.outcomes.forEach(o => { o.remembered_label = null; });
  next.view.interaction_id = "vault.0.2" as ChoicePresentation["interaction_id"];
  rerender(prompt(next));
  check("Pay {4} to untap Mana Vault?", "Pay {4} to untap Mana Vault", "Don't pay");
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
] as const)("renders %s with no language fallback", async (lng, question, named, pay, decline, havePay, haveDecline, always, never) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  const player = "Jordan O'Connor-Williams";
  useMultiplayerStore.setState({ playerNames: new Map([[1, player]]) });
  for (const delegated of [false, true]) for (const zero of [false, true]) {
    const frame = paymentFrame(delegated ? "Delegated" : "Dawn");
    if (frame.view.question.type !== "PayResolutionMana") throw Error();
    frame.view.question.consequence = null;
    frame.view.question.cost = { type: "Cost", generic: 0, shards: zero ? [] : ["Colorless", "Red", "Red", "WhiteBlack"] };
    const format = (s: string) => s.replace("@", player).replace("#", zero ? "{0}" : "{C}{R}{R}{W/B}");
    render(<I18nextProvider i18n={local}>{prompt(frame)}</I18nextProvider>);
    check(format(delegated ? named : question), format(delegated ? havePay : pay), format(delegated ? haveDecline : decline));
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    action(always);
    action(never);
    cleanup();
  }
  for (const count of [1, 2, 5, 21, 22]) {
    const copy = purposes(count)[lng];
    for (const delegated of [false, true]) {
      const cases = [
        ["Dawn", "{2}"], ["Initiate", "{1}"], ["Vault", "{4}"], ["Brigid", "{G}"],
        [delegated ? "DelegatedTithe" : "TitheLocal", "{2}"],
      ] as const;
      for (const [name, cost] of cases) {
        if (count !== 1 && (name === "Vault" || name === "Brigid")) continue;
        const frame = paymentFrame(delegated && name === "Dawn" ? "Delegated" : name);
        const q = frame.view.question;
        if (q.type !== "PayResolutionMana") throw Error();
        const instruction = consequence(frame).instruction;
        if (delegated) {
          frame.wait.data.player = 1;
          if (frame.wait.data.may_trigger_key) frame.wait.data.may_trigger_key.player = 1;
          q.payer = { type: "Player", id: 1 };
          if (instruction.type === "GainLife") instruction.player = q.payer;
        }
        if ("count" in instruction) instruction.count = count;
        if (instruction.type === "GainLife") instruction.amount = count;
        const format = (s: string) => s.replace("@", player).replace("#", cost);
        let title: string = delegated ? named : question;
        let yes: string = delegated ? havePay : pay;
        let no: string = delegated ? haveDecline : decline;
        const purpose = copy[name];
        if (name === "TitheLocal" || name === "DelegatedTithe") {
          no = purpose;
        } else if (lng === "ja") {
          const [polite, request] = {
            Dawn: [`カードを${count}枚引きますか？`, `カードを${count}枚引いて`],
            Initiate: [`${count}点のライフを得ますか？`, `${count}点のライフを得て`],
            Vault: ["Mana Vaultをアンタップしますか？", "Mana Vaultをアンタップして"],
            Brigid: ["Brigid, Clachan's Heartを変身させますか？", "Brigid, Clachan's Heartを変身させて"],
          }[name];
          title = delegated ? `@に#を支払って${request}もらいますか？` : `#を支払って${polite}`;
          yes = delegated ? `@に#を支払って${request}もらう` : `#を支払って${purpose}`;
        } else {
          title = title.replace(/ ?[?？]$/, purpose + "$&");
          yes += purpose;
        }
        render(<I18nextProvider i18n={local}>{prompt(frame)}</I18nextProvider>);
        check(format(title), format(yes), format(no));
        cleanup();
      }
    }
  }
});

// Independent expected copy. The five integer cases deliberately avoid using
// the translator's plural selector to decide which ending should appear.
function purposes(n: number) {
  const one = n === 1;
  const few = n === 2 || n === 22;
  const brigid = "Brigid, Clachan's Heart";
  const vault = "Mana Vault";
  const polishToken = one ? "żeton Skarbu" : `${n} ${few ? "żetony" : "żetonów"} Skarbu`;
  return {
    en: {
      Dawn: ` to draw ${one ? "a card" : n + " cards"}`, Initiate: ` to gain ${n} life`,
      Vault: ` to untap ${vault}`, Brigid: ` to transform ${brigid}`,
      TitheLocal: `Let @ create ${one ? "a Treasure token" : n + " Treasure tokens"}`,
      DelegatedTithe: `Create ${one ? "a Treasure token" : n + " Treasure tokens"}`,
    },
    de: {
      Dawn: `, um ${one ? "eine Karte" : n + " Karten"} zu ziehen`,
      Initiate: `, um ${n} ${one ? "Lebenspunkt" : "Lebenspunkte"} dazuzuerhalten`,
      Vault: `, um ${vault} zu enttappen`, Brigid: `, um ${brigid} zu transformieren`,
      TitheLocal: `@ ${one ? "einen Schatzspielstein" : n + " Schatzspielsteine"} erzeugen lassen`,
      DelegatedTithe: `${one ? "Einen Schatzspielstein" : n + " Schatzspielsteine"} erzeugen`,
    },
    es: {
      Dawn: ` para robar ${one ? "una carta" : n + " cartas"}`, Initiate: ` para ganar ${n} ${one ? "vida" : "vidas"}`,
      Vault: ` para enderezar ${vault}`, Brigid: ` para transformar ${brigid}`,
      TitheLocal: `Dejar que @ cree ${one ? "una ficha" : n + " fichas"} de Tesoro`,
      DelegatedTithe: `Crear ${one ? "una ficha" : n + " fichas"} de Tesoro`,
    },
    fr: {
      Dawn: ` pour piocher ${one ? "une carte" : n + " cartes"}`,
      Initiate: ` pour gagner ${n} ${one ? "point" : "points"} de vie`,
      Vault: ` pour dégager ${vault}`, Brigid: ` pour transformer ${brigid}`,
      TitheLocal: `Laisser @ créer ${one ? "un jeton" : n + " jetons"} Trésor`,
      DelegatedTithe: `Créer ${one ? "un jeton" : n + " jetons"} Trésor`,
    },
    it: {
      Dawn: ` per pescare ${one ? "una carta" : n + " carte"}`,
      Initiate: ` per guadagnare ${n} ${one ? "punto" : "punti"} vita`,
      Vault: ` per STAPpare ${vault}`, Brigid: ` per trasformare ${brigid}`,
      TitheLocal: `Lascia che @ crei ${one ? "una pedina" : n + " pedine"} Tesoro`,
      DelegatedTithe: `Crea ${one ? "una pedina" : n + " pedine"} Tesoro`,
    },
    ja: {
      Dawn: `カードを${n}枚引く`, Initiate: `${n}点のライフを得る`,
      Vault: `${vault}をアンタップする`, Brigid: `${brigid}を変身させる`,
      TitheLocal: `@に宝物・トークン${n}個を生成させる`, DelegatedTithe: `宝物・トークン${n}個を生成する`,
    },
    pl: {
      Dawn: `, aby dobrać ${one ? "kartę" : n + (few ? " karty" : " kart")}`,
      Initiate: `, aby zyskać ${n} ${one ? "punkt" : few ? "punkty" : "punktów"} życia`,
      Vault: `, aby odtapować ${vault}`, Brigid: `, aby transformować ${brigid}`,
      TitheLocal: `Niech @ stworzy ${polishToken}`, DelegatedTithe: `Stwórz ${polishToken}`,
    },
    pt: {
      Dawn: ` para comprar ${one ? "um card" : n + " cards"}`,
      Initiate: ` para ganhar ${n} ${one ? "ponto" : "pontos"} de vida`,
      Vault: ` para desvirar ${vault}`, Brigid: ` para transformar ${brigid}`,
      TitheLocal: `Deixar @ criar ${one ? "uma ficha" : n + " fichas"} de Tesouro`,
      DelegatedTithe: `Criar ${one ? "uma ficha" : n + " fichas"} de Tesouro`,
    },
    zh: {
      Dawn: `来抓${n}张牌`, Initiate: `来获得${n}点生命`,
      Vault: `来重置${vault}`, Brigid: `来转化${brigid}`,
      TitheLocal: `让@派出${n}个珍宝衍生物`, DelegatedTithe: `派出${n}个珍宝衍生物`,
    },
  };
}

it("keeps the payment question of an older save whose wait has no source name", () => {
  const frame = paymentFrame("Vault");
  const id = frame.wait.data.source_id;
  delete frame.wait.data.source_display_name;
  render(<OptionalEffectModalContent waitingFor={frame.wait} presentation={frame.view} dispatch={dispatch}
    objects={{ [id]: gameObjectFactory.named(frame.view.source!.name).withId(id).build() }} />);
  check("Pay {4} to untap Mana Vault?", "Pay {4} to untap Mana Vault", "Don't pay");
});

it("isolates a payment source from mana symbols and drops it without wait authorization", () => {
  const frame = paymentFrame("Vault");
  const name = "Injected{W}";
  frame.view.source!.name = frame.wait.data.source_display_name = name;
  const { rerender } = render(prompt(frame));
  const heading = () => screen.getByRole("heading", { level: 2 });
  expect(heading().querySelector("bdi")?.textContent).toBe(name);
  expect(heading().querySelector('img[alt="W"]')).toBeNull();
  delete frame.wait.data.source_display_name;
  rerender(prompt(frame));
  expect(document.body.textContent).not.toContain("Injected");
  action("Yes");
  action("No");
});
