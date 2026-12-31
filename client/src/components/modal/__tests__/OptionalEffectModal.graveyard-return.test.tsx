import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, it, vi } from "vitest";
import captures from "../../../adapter/__tests__/graveyard-returns.json";
import type { ChoicePresentation, WaitingFor } from "../../../adapter/types";
import i18n from "../../../i18n";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { useUiStore } from "../../../stores/uiStore";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { OptionalEffectModalContent } from "../OptionalEffectModal";

vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
const dispatch = vi.fn();
const names = useMultiplayerStore.getState().playerNames;
afterEach(() => {
  cleanup();
  dispatch.mockClear();
  vi.restoreAllMocks();
  useMultiplayerStore.setState({ playerNames: names });
});

const cases = ["Witness", "Bloodghast", "Ink", "DelegatedWitness", "DelegatedBloodghast", "DelegatedInk"] as const;
function frame(name: typeof cases[number] = "Witness") {
  const { wait, viewers, chooser } = structuredClone(captures[name]);
  expect(viewers.slice(1)).toEqual([{}, {}]);
  const { choice_presentation: view } = viewers[chooser] as unknown as { choice_presentation: ChoicePresentation };
  const move = view.question;
  if (move.type !== "MoveCard") throw new Error(name);
  const preview = gameObjectFactory.named(move.card.name).withId(move.card.object_id).build();
  return { chooser: chooser as number | undefined, wait: wait as unknown as Extract<WaitingFor, { type: "OptionalEffectChoice" }>, view, move, preview };
}
type Frame = ReturnType<typeof frame>;
function prompt({ wait, view, preview, chooser }: Frame) {
  return <OptionalEffectModalContent waitingFor={wait} submitter={chooser} presentation={view} dispatch={dispatch}
    objects={{ [wait.data.decision_subject_id!]: preview }} />;
}
const heading = () => screen.getByRole("heading", { level: 2 });
const button = (label: string) => {
  const found = screen.getAllByRole("button").find(el => el.textContent === label);
  expect(found, label).toBeDefined();
  return found!;
};

// Expected sentences in play order, independent of the translation catalog.
const copy = {
  en: [
    ["Return Shock to your hand?", "Return Shock to your hand", "Leave Shock in your graveyard"],
    ["Return Bloodghast to the battlefield?", "Return Bloodghast to the battlefield", "Leave Bloodghast in your graveyard"],
    ["Put Grizzly Bears onto the battlefield under your control?", "Put Grizzly Bears onto the battlefield", "Leave Grizzly Bears in Alex's graveyard"],
    ["Return Shock to Alex's hand?", "Return Shock to Alex's hand", "Leave Shock in Alex's graveyard"],
    ["Return Bloodghast to the battlefield under Alex's control?", "Return Bloodghast to the battlefield under Alex's control", "Leave Bloodghast in Alex's graveyard"],
    ["Put Grizzly Bears onto the battlefield under Alex's control?", "Put Grizzly Bears onto the battlefield", "Leave Grizzly Bears in Cam's graveyard"],
  ],
  de: [
    ["Shock auf deine Hand zurückbringen?", "Shock auf deine Hand zurückbringen", "Shock in deinem Friedhof lassen"],
    ["Bloodghast ins Spiel zurückbringen?", "Bloodghast ins Spiel zurückbringen", "Bloodghast in deinem Friedhof lassen"],
    ["Grizzly Bears unter deiner Kontrolle ins Spiel bringen?", "Grizzly Bears ins Spiel bringen", "Grizzly Bears im Friedhof von Alex lassen"],
    ["Shock auf die Hand von Alex zurückbringen?", "Shock auf die Hand von Alex zurückbringen", "Shock im Friedhof von Alex lassen"],
    ["Bloodghast unter der Kontrolle von Alex ins Spiel zurückbringen?", "Bloodghast unter der Kontrolle von Alex ins Spiel zurückbringen", "Bloodghast im Friedhof von Alex lassen"],
    ["Grizzly Bears unter der Kontrolle von Alex ins Spiel bringen?", "Grizzly Bears ins Spiel bringen", "Grizzly Bears im Friedhof von Cam lassen"],
  ],
  es: [
    ["¿Regresar Shock a tu mano?", "Regresar Shock a tu mano", "Dejar Shock en tu cementerio"],
    ["¿Regresar Bloodghast al campo de batalla?", "Regresar Bloodghast al campo de batalla", "Dejar Bloodghast en tu cementerio"],
    ["¿Poner Grizzly Bears en el campo de batalla bajo tu control?", "Poner Grizzly Bears en el campo de batalla", "Dejar Grizzly Bears en el cementerio de Alex"],
    ["¿Regresar Shock a la mano de Alex?", "Regresar Shock a la mano de Alex", "Dejar Shock en el cementerio de Alex"],
    ["¿Regresar Bloodghast al campo de batalla bajo el control de Alex?", "Regresar Bloodghast al campo de batalla bajo el control de Alex", "Dejar Bloodghast en el cementerio de Alex"],
    ["¿Poner Grizzly Bears en el campo de batalla bajo el control de Alex?", "Poner Grizzly Bears en el campo de batalla", "Dejar Grizzly Bears en el cementerio de Cam"],
  ],
  fr: [
    ["Renvoyer Shock dans votre main ?", "Renvoyer Shock dans votre main", "Laisser Shock dans votre cimetière"],
    ["Renvoyer Bloodghast sur le champ de bataille ?", "Renvoyer Bloodghast sur le champ de bataille", "Laisser Bloodghast dans votre cimetière"],
    ["Mettre Grizzly Bears sur le champ de bataille sous votre contrôle ?", "Mettre Grizzly Bears sur le champ de bataille", "Laisser Grizzly Bears dans le cimetière du joueur Alex"],
    ["Renvoyer Shock dans la main du joueur Alex ?", "Renvoyer Shock dans la main du joueur Alex", "Laisser Shock dans le cimetière du joueur Alex"],
    ["Renvoyer Bloodghast sur le champ de bataille sous le contrôle du joueur Alex ?", "Renvoyer Bloodghast sur le champ de bataille sous le contrôle du joueur Alex", "Laisser Bloodghast dans le cimetière du joueur Alex"],
    ["Mettre Grizzly Bears sur le champ de bataille sous le contrôle du joueur Alex ?", "Mettre Grizzly Bears sur le champ de bataille", "Laisser Grizzly Bears dans le cimetière du joueur Cam"],
  ],
  it: [
    ["Vuoi riprendere Shock in mano?", "Riprendi Shock in mano", "Lascia Shock nel tuo cimitero"],
    ["Vuoi rimettere Bloodghast sul campo di battaglia?", "Rimetti Bloodghast sul campo di battaglia", "Lascia Bloodghast nel tuo cimitero"],
    ["Vuoi mettere Grizzly Bears sul campo di battaglia sotto il tuo controllo?", "Metti Grizzly Bears sul campo di battaglia", "Lascia Grizzly Bears nel cimitero di Alex"],
    ["Vuoi far tornare Shock in mano a Alex?", "Fai tornare Shock in mano a Alex", "Lascia Shock nel cimitero di Alex"],
    ["Vuoi rimettere Bloodghast sul campo di battaglia sotto il controllo di Alex?", "Rimetti Bloodghast sul campo di battaglia sotto il controllo di Alex", "Lascia Bloodghast nel cimitero di Alex"],
    ["Vuoi mettere Grizzly Bears sul campo di battaglia sotto il controllo di Alex?", "Metti Grizzly Bears sul campo di battaglia", "Lascia Grizzly Bears nel cimitero di Cam"],
  ],
  ja: [
    ["Shockをあなたの手札に戻しますか？", "Shockをあなたの手札に戻す", "Shockをあなたの墓地に残す"],
    ["Bloodghastを戦場に戻しますか？", "Bloodghastを戦場に戻す", "Bloodghastをあなたの墓地に残す"],
    ["Grizzly Bearsをあなたのコントロール下で戦場に出しますか？", "Grizzly Bearsを戦場に出す", "Grizzly BearsをAlexの墓地に残す"],
    ["ShockをAlexの手札に戻しますか？", "ShockをAlexの手札に戻す", "ShockをAlexの墓地に残す"],
    ["BloodghastをAlexのコントロール下で戦場に戻しますか？", "BloodghastをAlexのコントロール下で戦場に戻す", "BloodghastをAlexの墓地に残す"],
    ["Grizzly BearsをAlexのコントロール下で戦場に出しますか？", "Grizzly Bearsを戦場に出す", "Grizzly BearsをCamの墓地に残す"],
  ],
  pl: [
    ["Przywrócić Shock na twoją rękę?", "Przywróć Shock na twoją rękę", "Zostaw Shock na twoim cmentarzu"],
    ["Przywrócić Bloodghast na pole bitwy?", "Przywróć Bloodghast na pole bitwy", "Zostaw Bloodghast na twoim cmentarzu"],
    ["Umieścić Grizzly Bears na polu bitwy pod twoją kontrolą?", "Umieść Grizzly Bears na polu bitwy", "Zostaw Grizzly Bears na cmentarzu gracza Alex"],
    ["Przywrócić Shock na rękę gracza Alex?", "Przywróć Shock na rękę gracza Alex", "Zostaw Shock na cmentarzu gracza Alex"],
    ["Przywrócić Bloodghast na pole bitwy pod kontrolą gracza Alex?", "Przywróć Bloodghast na pole bitwy pod kontrolą gracza Alex", "Zostaw Bloodghast na cmentarzu gracza Alex"],
    ["Umieścić Grizzly Bears na polu bitwy pod kontrolą gracza Alex?", "Umieść Grizzly Bears na polu bitwy", "Zostaw Grizzly Bears na cmentarzu gracza Cam"],
  ],
  pt: [
    ["Devolver Shock para sua mão?", "Devolver Shock para sua mão", "Deixar Shock em seu cemitério"],
    ["Devolver Bloodghast ao campo de batalha?", "Devolver Bloodghast ao campo de batalha", "Deixar Bloodghast em seu cemitério"],
    ["Colocar Grizzly Bears no campo de batalha sob seu controle?", "Colocar Grizzly Bears no campo de batalha", "Deixar Grizzly Bears no cemitério de Alex"],
    ["Devolver Shock para a mão de Alex?", "Devolver Shock para a mão de Alex", "Deixar Shock no cemitério de Alex"],
    ["Devolver Bloodghast ao campo de batalha sob o controle de Alex?", "Devolver Bloodghast ao campo de batalha sob o controle de Alex", "Deixar Bloodghast no cemitério de Alex"],
    ["Colocar Grizzly Bears no campo de batalha sob o controle de Alex?", "Colocar Grizzly Bears no campo de batalha", "Deixar Grizzly Bears no cemitério de Cam"],
  ],
  zh: [
    ["将Shock移回你手上吗？", "将Shock移回你手上", "将Shock留在你的坟墓场中"],
    ["将Bloodghast移回战场吗？", "将Bloodghast移回战场", "将Bloodghast留在你的坟墓场中"],
    ["将Grizzly Bears在你的操控下放进战场吗？", "将Grizzly Bears放进战场", "将Grizzly Bears留在Alex的坟墓场中"],
    ["将Shock移回Alex手上吗？", "将Shock移回Alex手上", "将Shock留在Alex的坟墓场中"],
    ["将Bloodghast在Alex的操控下移回战场吗？", "将Bloodghast在Alex的操控下移回战场", "将Bloodghast留在Alex的坟墓场中"],
    ["将Grizzly Bears在Alex的操控下放进战场吗？", "将Grizzly Bears放进战场", "将Grizzly Bears留在Cam的坟墓场中"],
  ],
};

it.each(Object.entries(copy))("renders every graveyard decision in %s", async (lng, rows) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Alex"], [2, "Cam"]]) });
  const inspect = vi.spyOn(useUiStore.getState(), "inspectObject").mockImplementation(() => {});
  for (const [index, name] of cases.entries()) {
    const f = frame(name);
    const [title, yes, no] = rows[index];
    for (const accept of [false, true]) {
      render(<I18nextProvider i18n={local}>{prompt(f)}</I18nextProvider>);
      expect(heading().textContent).toBe(title);
      expect(document.querySelector('[aria-current="step"]')?.textContent).toBe(title);
      expect(heading().nextElementSibling?.textContent).toBe(f.wait.data.description!.replaceAll("~", f.view.source!.name));
      for (const label of [yes, no]) {
        expect(button(label)).toHaveClass("bg-white/5");
        expect(button(label)).not.toHaveFocus();
        expect(button(label)).not.toHaveAttribute("aria-describedby");
      }
      expect(screen.getByRole("img", { name: f.preview.name })).toBeInTheDocument();
      expect(screen.queryAllByRole("checkbox")).toHaveLength(name.endsWith("Witness") ? 0 : 2);
      expect(f.view.outcomes.map(o => o.tone)).toEqual(["neutral", "neutral"]);
      inspect.mockClear();
      fireEvent.pointerEnter(heading(), { pointerType: "mouse" });
      expect(inspect.mock.calls.at(-1)?.[0]).toBe(f.move.card.object_id);
      expect(dispatch).not.toHaveBeenCalled();
      fireEvent.click(button(accept ? yes : no));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept } });
      cleanup();
      dispatch.mockClear();
    }
  }
});

it("inserts both names once as isolated text and keeps the subject without a source link", () => {
  const f = frame("DelegatedWitness");
  f.view.source!.object_id = null;
  const card = "{W}{{player}}\uE000\uE001\uE002\u202e";
  const player = "Bea{2}{{card}}\uE002\u202e";
  f.move.card.name = f.preview.name = card;
  useMultiplayerStore.setState({ playerNames: new Map([[1, player]]) });
  const inspect = vi.spyOn(useUiStore.getState(), "inspectObject").mockImplementation(() => {});
  render(prompt(f));
  expect(heading().textContent).toBe(`Return ${card} to ${player}'s hand?`);
  for (const node of [heading(), button(`Return ${card} to ${player}'s hand`), button(`Leave ${card} in ${player}'s graveyard`)]) {
    expect([...node.querySelectorAll("bdi")].map(b => b.textContent)).toEqual([card, player]);
    expect(node.querySelector("img")).toBeNull();
  }
  fireEvent.pointerEnter(heading(), { pointerType: "mouse" });
  expect(inspect.mock.calls.at(-1)?.[0]).toBe(f.preview.id);
});

it("keeps the departed library source generic", () => {
  const { wait, viewers } = captures.Generic;
  render(<OptionalEffectModalContent waitingFor={wait as unknown as Frame["wait"]}
    presentation={(viewers[0] as unknown as { choice_presentation: ChoicePresentation }).choice_presentation} dispatch={dispatch} />);
  button("Yes");
  button("No");
  expect(heading().nextElementSibling?.textContent).toBe(wait.data.description);
});

it("uses seat names and the viewer's own graveyard independently", () => {
  useMultiplayerStore.setState({ playerNames: new Map() });
  const f = frame("DelegatedInk");
  f.move.from.player = { type: "You" };
  render(prompt(f));
  expect(heading().textContent).toBe("Put Grizzly Bears onto the battlefield under Seat 2's control?");
  button("Leave Grizzly Bears in your graveyard");
});

it.each(["ExactInstance", "SameCard"])("remembers a general answer for %s and resets on a new occurrence", scope => {
  for (const type of ["Accept", "Decline"]) {
    const f = frame("Bloodghast");
    const { rerender } = render(prompt(f));
    fireEvent.click(screen.getAllByRole("checkbox")[scope === "SameCard" ? 1 : 0]);
    rerender(prompt(structuredClone(f)));
    button("Always accept");
    button("Always decline");
    fireEvent.click(button(type === "Accept" ? "Always accept" : "Always decline"));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({
      type: "DecideOptionalEffectAndRemember", data: { choice: { type }, scope: { type: scope } },
    });
    f.view.interaction_id = "new.0.2" as ChoicePresentation["interaction_id"];
    f.wait.data.same_card_may_trigger_choice_available = false;
    rerender(prompt(f));
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    button("Return Bloodghast to the battlefield");
    cleanup();
    dispatch.mockClear();
  }
});

const corrupt: Record<string, (f: Frame) => void> = {
  searchAccept: f => f.view.outcomes[0].label = { type: "SearchLibrary", library: { type: "You" } },
  searchDecline: f => f.view.outcomes[1].label = { type: "DontSearch" },
  missingSubmitter: f => f.chooser = undefined,
  explicitViewer: f => {
    f.move.from.player = { type: "Player", id: 0 };
    f.move.to = { type: "Hand", player: f.move.from.player };
  },
  question: f => Object.assign(f.move, { type: "Other" }),
  origin: f => Object.assign(f.move.from, { type: "Hand" }),
  destination: f => Object.assign(f.move.to, { type: "Exile" }),
  extra: f => Object.assign(f.move, { count: 1 }),
  envelope: f => Object.assign(f.view, { extra: true }),
  card: f => Object.assign(f.move.card, { extra: true }),
  nullId: f => Object.assign(f.move.card, { object_id: null }),
  otherId: f => f.move.card.object_id++,
  missingSubject: f => delete f.wait.data.decision_subject_id,
  previewId: f => f.preview.id++,
  previewName: f => f.move.card.name = "Injected",
  invalidOwner: f => Object.assign(f.move.from, { player: { type: "Player", id: 256 } }),
  badRef: f => Object.assign(f.move.from.player, { id: 1 }),
  wrongHand: f => Object.assign(f.move.to, { player: { type: "Player", id: 1 } }),
  wrongController: f => f.move.to = { type: "Battlefield", controller: { type: "Player", id: 2 } },
  blankName: f => f.move.card.name = " ",
  wait: f => Object.assign(f.wait, { type: "OpponentMayChoice", remaining: [] }),
  description: f => f.wait.data.description = " ",
  objectDescription: f => Object.assign(f.wait.data, { description: {} }),
  occurrence: f => Object.assign(f.view, { interaction_id: "é".repeat(129) }),
  emptyOccurrence: f => Object.assign(f.view, { interaction_id: "" }),
  sourceName: f => f.view.source!.name = "Injected",
  sourceId: f => f.view.source!.object_id = 999,
  source: f => f.view.source = null,
  event: f => f.view.trigger_events.push({ event: { type: "Milled", data: { to: "Exile" } }, player: -1 }),
  legacyEvent: f => f.view.trigger_events.push({ label: "Injected", player: 0 } as never),
  steps: f => Object.assign(f.view, { done_steps: [{ label: "Injected" }] }),
  later: f => Object.assign(f.view, { later_steps: [{ label: "Injected" }] }),
  rules: f => f.view.rules_text = { before: "Injected", highlighted: "", after: "" },
  order: f => f.view.outcomes.reverse(),
  answer: f => f.view.outcomes[0].answer = { type: "Decline" },
  label: f => f.view.outcomes[0].label = f.view.outcomes[1].label,
  remembered: f => f.view.outcomes[0].remembered_label = { type: "AlwaysDecline" },
  tone: f => f.view.outcomes[1].tone = "safe",
  default: f => f.view.default_answer = { type: "Accept" },
  mixed: f => f.view.outcomes[1].label = { type: "Decline" },
};

function fallback(f: Frame) {
  for (const accept of [false, true]) {
    render(prompt(f));
    expect(document.querySelector('[aria-current="step"]')).toBeNull();
    expect(document.body.textContent).not.toContain("Injected");
    expect(heading().textContent).not.toContain("Shock");
    if (f.preview.id !== f.wait.data.decision_subject_id) {
      expect(screen.queryByRole("img", { name: f.preview.name })).toBeNull();
    }
    button("Yes");
    button("No");
    fireEvent.click(button(accept ? "Yes" : "No"));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "DecideOptionalEffect", data: { accept } });
    cleanup();
    dispatch.mockClear();
  }
}

it.each(Object.entries(corrupt))("discards the entire move on invalid %s", (_, change) => {
  const f = frame();
  change(f);
  fallback(f);
});

it.each(["Generic", "DrawCards", "ShuffleLibrary", "PayResolutionMana"])("rejects a move label under %s", type => {
  for (const field of ["label", "remembered_label"] as const) {
    const f = frame();
    const injected = f.view.outcomes[0].label;
    const you = { type: "You" } as const;
    const [yes, no] = f.view.outcomes;
    yes.label = { type: "Accept" };
    no.label = { type: "Decline" };
    if (type === "DrawCards") {
      f.view.question = yes.label = { type, player: you, count: 1 };
      no.label = { type: "DontDraw" };
    } else if (type === "ShuffleLibrary") {
      f.view.question = yes.label = { type, library: you };
      no.label = { type: "KeepLibraryOrder" };
    } else if (type === "Generic") {
      f.view.question = { type, description: f.wait.data.description! };
    } else {
      f.view.question = { type: "PayResolutionMana", payer: you, cost: { type: "Cost", shards: [], generic: 1 },
        description: f.wait.data.description!, consequence: null };
      for (const row of f.view.outcomes) row.label = { type: "ResolutionPayment", answer: row.answer };
    }
    yes[field] = injected;
    fallback(f);
  }
});

it("rejects contradictory relative seats for direct and delegated decisions", () => {
  const direct = frame("Ink");
  direct.move.to = { type: "Battlefield", controller: { type: "Player", id: 0 } };
  fallback(direct);
  const ink = frame("DelegatedInk");
  ink.move.to = { type: "Battlefield", controller: { type: "You" } };
  fallback(ink);
  const owner = frame("DelegatedInk");
  owner.move.from.player = { type: "Player", id: 0 };
  fallback(owner);
  const hand = frame("DelegatedWitness");
  hand.move.from.player = { type: "You" };
  hand.move.to = { type: "Hand", player: { type: "You" } };
  fallback(hand);
});

it.each([null, captures.Witness.wait.data.source_id])("drops a hidden source with link %s", link => {
  const f = frame();
  delete f.wait.data.source_display_name;
  f.view.source = { name: "Injected{W}", object_id: link };
  f.wait.data.description = "When ~ enters, you may return target card.";
  render(prompt(f));
  expect(heading().textContent).toBe("Effect - Optional Effect");
  expect(heading().nextElementSibling?.textContent).toBe("When this enters, you may return target card.");
  expect(document.body.textContent).not.toContain("Injected");
  button("Yes");
  button("No");
});

it("names the returned card when the source is hidden", () => {
  const { wait, viewers, chooser } = captures.HiddenWitness;
  expect(viewers[1]).toEqual({});
  const { choice_presentation: view } = viewers[0] as unknown as { choice_presentation: ChoicePresentation };
  expect(view.source).toBeNull();
  render(<OptionalEffectModalContent waitingFor={wait as unknown as Frame["wait"]} submitter={chooser} presentation={view}
    dispatch={dispatch} />);
  expect(heading().textContent).toBe("Return Shock to your hand?");
  button("Return Shock to your hand");
  button("Leave Shock in your graveyard");
});

it("takes the source name of an older save from the source itself", () => {
  const f = frame();
  delete f.wait.data.source_display_name;
  f.wait.data.description = "When ~ enters, you may return target card.";
  const { id, name } = { id: f.wait.data.source_id, name: f.view.source!.name };
  const board = (named: string) => ({
    [id]: gameObjectFactory.named(named).withId(id).build(), [f.preview.id]: f.preview,
  });
  const view = (objects: ReturnType<typeof board>) => <OptionalEffectModalContent waitingFor={f.wait}
    submitter={f.chooser} presentation={f.view} objects={objects} dispatch={dispatch} />;
  const { rerender } = render(view(board(name)));
  expect(heading().textContent).toBe("Return Shock to your hand?");
  expect(heading().nextElementSibling?.textContent).toBe(`When ${name} enters, you may return target card.`);
  rerender(view(board("Hidden card")));
  expect(document.body.textContent).not.toContain(name);
  button("Yes");
  f.view.question = { type: "Generic", description: f.wait.data.description };
  f.view.outcomes[0].label = { type: "Accept" };
  f.view.outcomes[1].label = { type: "Decline" };
  rerender(view(board(name)));
  expect(heading().textContent).toBe(`${name} - Optional Effect`);
});

it.each(["move fallback", "generic"])("isolates the trusted name in a %s prompt", kind => {
  const f = frame();
  const name = "Alex{W}{{player}}\uE002";
  f.view.source!.name = f.wait.data.source_display_name = name;
  const description = f.wait.data.description = "When ~ enters, pay {U}.";
  if (kind === "generic") {
    f.view.question = { type: "Generic", description };
    f.view.outcomes[0].label = { type: "Accept" };
    f.view.outcomes[1].label = { type: "Decline" };
  } else {
    f.view.outcomes.reverse();
  }
  render(prompt(f));
  expect(heading().textContent).toBe(`${name} - Optional Effect`);
  for (const node of [heading(), heading().nextElementSibling!]) {
    expect(node.querySelector("bdi")?.textContent).toBe(name);
    expect(node.querySelector('img[alt="W"]')).toBeNull();
  }
  expect(heading().nextElementSibling?.querySelector('img[alt="U"]')).toBeInTheDocument();
});

it("keeps French seat labels separate from the preposition", async () => {
  const previous = i18n.language;
  try {
    await i18n.changeLanguage("fr");
    useMultiplayerStore.setState({ playerNames: new Map() });
    render(prompt(frame("DelegatedWitness")));
    expect(heading().textContent).toBe("Renvoyer Shock dans la main du joueur Siège 2 ?");
    button("Laisser Shock dans le cimetière du joueur Siège 2");
  } finally {
    await i18n.changeLanguage(previous);
  }
});
