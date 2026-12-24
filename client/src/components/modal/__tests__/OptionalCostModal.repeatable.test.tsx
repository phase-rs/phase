import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nextProvider } from "react-i18next";
import { capturedDeclaration } from "../../../adapter/__tests__/buybackFixture";
import type { ChoicePresentation, ManaCost } from "../../../adapter/types";
import i18n from "../../../i18n";
import { SUPPORTED_LNGS } from "../../../i18n/resources";
import { OptionalCostModal } from "../../../pages/GamePage";
import { useGameStore } from "../../../stores/gameStore";

const { dispatch, imageRequest, inspectHoverProps } = vi.hoisted(() => ({
  dispatch: vi.fn(),
  imageRequest: vi.fn(() => ({ isLoading: true })),
  inspectHoverProps: vi.fn(() => ({})),
}));
vi.mock("../../../hooks/useCardImage.ts", () => ({ useCardImage: imageRequest }));
vi.mock("../../../hooks/useInspectHoverProps.ts", () => ({ useInspectHoverProps: () => inspectHoverProps }));
vi.mock("../../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatch }));
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  useGameStore.setState({ waitingFor: null, gameState: null, viewerInteraction: null });
});

function publish({ wait, view }: ReturnType<typeof capturedDeclaration>, opportunity?: unknown, identity = "wait.1") {
  act(() => useGameStore.setState({
    waitingFor: wait,
    gameState: { objects: {}, derived: { choice_presentation: view, waiting_for_identity: identity } } as never,
    viewerInteraction: opportunity !== undefined ? { opportunities: [{ interactionId: opportunity }] } as never : null,
  }));
}
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const payload = (index: number) => ({ type: "DecideOptionalCost", data: { index } });

type Frame = ReturnType<typeof capturedDeclaration>;
function mount(frame: Frame) {
  publish(frame, frame.view?.interaction_id);
  return render(<OptionalCostModal />);
}
function parts(frame: Frame) {
  const view = frame.view!;
  const q = view.question;
  const data = frame.wait.data;
  if (q.type !== "PayKeywordCost" || q.family.type !== "Repeatable" || data.cost.type !== "Optional") throw Error();
  return { view, q, family: q.family, data, offer: data.cost.data };
}
function reset() {
  cleanup();
  vi.clearAllMocks();
}
const typedAnswer = /^Pay (squad|replicate) once$|^Pay once more/;
const iconsByFrame = {
  Arco0: ["2"], Arco1: ["2"], Spree0: ["R"], Spree1: ["R"],
  Pyro0: ["1", "R"], Pyro1: ["1", "R"], Leap1: ["U", "R"], Capsize: ["3"], Agate: ["1", "R"],
};
type LegacyFrame = keyof typeof iconsByFrame;
type LegacyMode = "once" | "empty" | "decline" | "x" | "three" | "repeat";
function expectLegacy(name: LegacyFrame, mode: LegacyMode) {
  const close = button("Close");
  const rows = screen.getAllByRole("button").filter((row) => row !== close);
  const icons = mode !== "x" ? iconsByFrame[name]
    : name === "Arco1" ? ["2", "X"] : name === "Pyro1" ? ["1", "X"] : ["X"];
  const pay = `Pay ${icons.join(" ")}`;
  const count = mode === "three" ? 3 : 1;
  const labels = mode === "empty" ? [] : mode === "decline" ? ["Done"] : mode === "once" ? [pay, "Skip"]
    : mode !== "three" && name.endsWith("0") ? [`${pay} You'll be asked again so you can pay it multiple times.`,
      "Cast without paying Finish casting now with 0 payments."]
    : [`${pay} again`, `Done — finish casting (paid ${count}×) Stop paying this additional cost and pay the total cost.`];
  expect(rows).toHaveLength(labels.length);
  for (const [index, label] of labels.entries()) {
    expect(rows[index]).toHaveAccessibleName(label);
    expect(within(rows[index]).queryAllByRole("img").map((img) => img.getAttribute("alt")))
      .toEqual(index === 0 && labels.length === 2 ? icons : []);
    fireEvent.click(rows[index]);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(mode === "decline" ? 1 : index));
    dispatch.mockClear();
  }
  fireEvent.click(close);
  expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  reset();
}
function fallback(name: LegacyFrame, mutate: (f: Frame) => void, mode: LegacyMode = "repeat", stale = false) {
  const frame = capturedDeclaration(name);
  mount(frame);
  expect(button(typedAnswer)).toBeTruthy();
  const changed = structuredClone(frame);
  vi.clearAllMocks();
  mutate(changed);
  publish(changed, stale ? "stale" : frame.view!.interaction_id);
  expect(screen.queryByRole("button", { name: typedAnswer })).toBeNull();
  expect(screen.queryByText(frame.view!.source!.name)).toBeNull();
  expect(imageRequest).not.toHaveBeenCalled();
  expect(inspectHoverProps).not.toHaveBeenCalled();
  expectLegacy(name, mode);
}

const wording = {
  en: {
    squad: ["Pay squad ?", "Pay squad again?", "Pay squad once", "Continue without squad"],
    replicate: ["Pay replicate ?", "Pay replicate again?", "Pay replicate once", "Continue without replicate"],
    later: [["Pay once more (2 total)", "Stop at 1"], ["Pay once more (3 total)", "Stop at 2"]],
  },
  es: {
    squad: ["¿Pagar escuadra ?", "¿Volver a pagar escuadra ?", "Pagar escuadra una vez", "Continuar sin escuadra"],
    replicate: ["¿Pagar reproducir ?", "¿Volver a pagar reproducir ?", "Pagar reproducir una vez", "Continuar sin reproducir"],
    later: [["Pagar una vez más (2 en total)", "Parar en 1"], ["Pagar una vez más (3 en total)", "Parar en 2"]],
  },
  fr: {
    squad: ["Payer escouade ?", "Payer à nouveau escouade ?", "Payer escouade une fois", "Continuer sans escouade"],
    replicate: ["Payer duplication ?", "Payer à nouveau duplication ?", "Payer duplication une fois", "Continuer sans duplication"],
    later: [["Payer encore une fois (2 au total)", "Arrêter à 1"], ["Payer encore une fois (3 au total)", "Arrêter à 2"]],
  },
  de: {
    squad: ["Trupp bezahlen?", "Trupp erneut bezahlen?", "Trupp einmal bezahlen", "Ohne Trupp fortfahren"],
    replicate: ["Reproduktion bezahlen?", "Reproduktion erneut bezahlen?", "Reproduktion einmal bezahlen", "Ohne Reproduktion fortfahren"],
    later: [["Noch einmal bezahlen (insgesamt 2)", "Bei 1 aufhören"], ["Noch einmal bezahlen (insgesamt 3)", "Bei 2 aufhören"]],
  },
  it: {
    squad: ["Pagare squadra ?", "Pagare di nuovo squadra ?", "Paga squadra una volta", "Continua senza squadra"],
    replicate: ["Pagare replicare ?", "Pagare di nuovo replicare ?", "Paga replicare una volta", "Continua senza replicare"],
    later: [["Paga ancora una volta (2 in totale)", "Fermati a 1"], ["Paga ancora una volta (3 in totale)", "Fermati a 2"]],
  },
  pt: {
    squad: ["Pagar esquadrão ?", "Pagar esquadrão novamente?", "Pagar esquadrão uma vez", "Continuar sem esquadrão"],
    replicate: ["Pagar replicar ?", "Pagar replicar novamente?", "Pagar replicar uma vez", "Continuar sem replicar"],
    later: [["Pagar mais uma vez (2 no total)", "Parar em 1"], ["Pagar mais uma vez (3 no total)", "Parar em 2"]],
  },
  pl: {
    squad: ["Zapłacić koszt „drużyna” ?", "Ponownie zapłacić koszt „drużyna” ?", "Zapłać koszt „drużyna” raz", "Kontynuuj bez płacenia kosztu „drużyna”"],
    replicate: ["Zapłacić koszt „replikacja” ?", "Ponownie zapłacić koszt „replikacja” ?", "Zapłać koszt „replikacja” raz", "Kontynuuj bez płacenia kosztu „replikacja”"],
    later: [["Zapłać jeszcze raz (łącznie 2)", "Zakończ na 1"], ["Zapłać jeszcze raz (łącznie 3)", "Zakończ na 2"]],
  },
  ja: {
    squad: ["分隊コストを支払いますか？", "分隊コストをもう一度支払いますか？", "分隊コストを1回支払う", "分隊コストを支払わずに続ける"],
    replicate: ["複製コストを支払いますか？", "複製コストをもう一度支払いますか？", "複製コストを1回支払う", "複製コストを支払わずに続ける"],
    later: [["もう1回支払う（合計2回）", "1回で止める"], ["もう1回支払う（合計3回）", "2回で止める"]],
  },
  zh: {
    squad: ["支付小队费用？", "再次支付小队费用？", "支付一次小队费用", "不支付小队费用并继续"],
    replicate: ["支付覆诵费用？", "再次支付覆诵费用？", "支付一次覆诵费用", "不支付覆诵费用并继续"],
    later: [["再支付一次（共2次）", "支付1次后停止"], ["再支付一次（共3次）", "支付2次后停止"]],
  },
} as const;

describe.each([
  ["Arco", "squad", ["2"]], ["Spree", "replicate", ["R"]],
  ["Pyro", "replicate", ["1", "R"]], ["Leap", "replicate", ["U", "R"]],
] as const)("%s", (prefix, keyword, icons) => {
  const names = [`${prefix}0`, `${prefix}1`, `${prefix}2`] as const;
  it("wording and answer mapping", () => {
    for (const [n, name] of names.entries()) for (const reverse of [true, false]) for (const index of [0, 1]) {
      const frame = capturedDeclaration(name);
      const yes = n ? `Pay once more (${n + 1} total)` : `Pay ${keyword} once`;
      const no = n ? `Stop at ${n}` : `Continue without ${keyword}`;
      if (reverse) frame.view!.outcomes.reverse();
      mount(frame);
      const title = screen.getByText(n ? `Pay ${keyword} again?` : `Pay ${keyword} ?`);
      expect(within(title).getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(icons);
      expect(screen.getByText(frame.view!.source!.name)).toBeTruthy();
      expect(document.body.textContent).not.toMatch(/[{}]|copies|tokens|remember/i);
      expect(screen.queryByRole("checkbox")).toBeNull();
      const rows = screen.getAllByRole("button").filter((b) => b !== button("Close"));
      expect(rows.map((b) => b.textContent)).toEqual(reverse ? [no, yes] : [yes, no]);
      for (const row of rows) expect(row).not.toHaveFocus();
      fireEvent.click(button(index ? no : yes));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      reset();
    }
  });
  it.each(["Enter", " "])("held_and_abort %s", (key) => {
    for (const index of [0, 1]) for (const recast of [true, false]) {
      const frame = capturedDeclaration(names[0]);
      mount(frame);
      const row = button(index ? `Continue without ${keyword}` : typedAnswer);
      row.focus();
      expect(fireEvent.keyDown(row, { key, repeat: true })).toBe(false);
      publish(structuredClone(frame), frame.view!.interaction_id);
      expect(row).toHaveFocus();
      const next = capturedDeclaration(names[recast ? 0 : 1]);
      if (recast) next.view!.interaction_id = "recast" as ChoicePresentation["interaction_id"];
      publish(next, next.view!.interaction_id);
      const changed = button(index ? /^(Continue without|Stop at)/ : typedAnswer);
      expect(changed).not.toBe(row);
      expect(changed).not.toHaveFocus();
      changed.focus();
      fireEvent.keyDown(changed, { key, repeat: true });
      fireEvent.click(changed, { detail: 0 });
      expect(dispatch).not.toHaveBeenCalled();
      fireEvent.keyUp(changed, { key });
      fireEvent.keyDown(changed, { key });
      fireEvent.keyUp(changed, { key });
      fireEvent.click(changed, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      reset();
    }
  });
  it.each(["Escape", "Close", "backdrop"])("only cancels on %s", (route) => {
    mount(capturedDeclaration(names[1]));
    if (route === "Escape") fireEvent.keyDown(window, { key: route });
    else if (route === "Close") fireEvent.click(button(route));
    else fireEvent.click(document.querySelector("[data-card-preview-dock]")!.firstElementChild!);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });
  it.each(SUPPORTED_LNGS)("locales_and_source %s", async (lng) => {
    const local = i18n.cloneInstance({ lng, fallbackLng: false });
    await local.changeLanguage(lng);
    const [first, again, once, without] = wording[lng][keyword];
    for (const [n, name] of names.entries()) {
      const frame = capturedDeclaration(name);
      publish(frame);
      render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
      expect(screen.getByText(n ? again : first)).toBeTruthy();
      const [yes, no] = n ? wording[lng].later[n - 1] : [once, without];
      expect(button(yes)).toBeTruthy();
      expect(button(no)).toBeTruthy();
      expect(document.body.textContent).not.toMatch(/optionalCost|[{}]/);
      expect(screen.getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(icons);
      expect(imageRequest).toHaveBeenCalledWith(frame.view!.source!.name, expect.objectContaining({ size: "normal" }));
      expect(inspectHoverProps).toHaveBeenCalledWith(frame.wait.data.pending_cast.object_id);
      reset();
    }
  });
});

for (const name of ["Arco0", "Arco1", "Spree0", "Spree1"] as const) {
  it(`wrong_family ${name}`, () => {
    const edits: ((p: ReturnType<typeof parts>) => void)[] = [
      ({ family }) => Object.assign(family, { type: "Other" }),
      ({ q }) => Reflect.deleteProperty(q, "family"),
      ({ q, family }) => { Reflect.deleteProperty(q, "family"); Object.assign(q, { keyword: family.keyword }); },
      ({ family }) => Reflect.deleteProperty(family, "keyword"),
      ({ family }) => Object.assign(family, { keyword: "unknown" }),
      ({ family }) => { family.keyword = family.keyword === "Squad" ? "Replicate" : "Squad"; },
      ({ family }) => Object.assign(family, { keyword: "Buyback" }),
      ({ family }) => Object.assign(family, { type: "Once" }),
      ({ data }) => Reflect.deleteProperty(data, "origin"),
      ({ data }) => { data.origin = data.origin === "Squad" ? "Replicate" : "Squad"; },
      ({ offer }) => { offer.printed_additional_cost_ordinal = 0; },
      ({ data }) => { data.gift_kind = { type: "Card" }; },
      ({ family }) => { family.declared = 3; },
      ({ view }) => Reflect.deleteProperty(view, "interaction_id"),
      ({ view }) => Object.assign(view, { interaction_id: " " }),
      ({ view }) => Object.assign(view, { interaction_id: "é".repeat(129) }),
    ];
    for (const edit of edits) fallback(name, (frame) => edit(parts(frame)));
    fallback(name, (f) => { parts(f).offer.repeatable = false; }, "once");
    fallback(name, (f) => Reflect.deleteProperty(parts(f).offer, "repeatable"), "once");
    fallback(name, (f) => { parts(f).data.times_kicked = 3; }, "three");
    fallback(name, () => {}, "repeat", true);
  });
}
it.each(["Capsize", "Agate"] as const)("rejects history on Once %s", (name) => {
  for (const key of ["declared", "next_total"]) {
    const frame = capturedDeclaration(name);
    mount(frame);
    const q = frame.view!.question;
    if (q.type !== "PayKeywordCost") throw Error();
    Object.assign(q.family, { [key]: 1 });
    publish(structuredClone(frame), frame.view!.interaction_id);
    expectLegacy(name, "once");
  }
});
it.each(["Arco1", "Pyro1", "Leap1"] as const)("malformed %s", (name) => {
  for (const key of ["declared", "next_total"]) {
    for (const value of [undefined, null, "1", -1, 1.5, 2 ** 32, ...(key === "next_total" ? [0] : [])]) {
      fallback(name, (f) => {
        const { family } = parts(f);
        if (value === undefined) Reflect.deleteProperty(family, key);
        else Object.assign(family, { [key]: value });
      });
    }
  }
  const frame = capturedDeclaration(name);
  parts(frame).family.next_total = 9;
  mount(frame);
  expect(button("Pay once more (9 total)")).toBeTruthy();
  reset();
  const invalid = [{ shards: ["Unknown"] }, { shards: ["X"] }, { shards: undefined },
    { generic: -1 }, { generic: 0.5 }, { type: "NoCost" }, { type: "SelfManaCost" }];
  for (const patch of [...invalid, { generic: 8 }, { shards: ["Green"] }, { shards: ["Red", "Blue"] }]) {
    for (const both of invalid.includes(patch) ? [false, true] : [false]) {
      fallback(name, (f) => {
        const { family, offer } = parts(f);
        Object.assign(family.cost, patch);
        if (both) offer.cost.cost = family.cost;
      }, !both ? "repeat" : patch.shards?.[0] === "X" ? "x"
        : patch.type === "NoCost" && name !== "Arco1" ? "decline" : "empty");
    }
  }
  for (const defect of ["missing", "extra", "null", "duplicate", "label", "answer", "tone", "default", "remember"]) {
    fallback(name, (f) => {
      const { view } = parts(f);
      const [first, second] = view.outcomes;
      switch (defect) {
        case "missing": view.outcomes.pop(); break;
        case "extra": view.outcomes.push(second); break;
        case "null": view.outcomes[0] = null as never; break;
        case "duplicate": view.outcomes[0] = second; break;
        case "label": first.label = second.label; break;
        case "answer": first.answer = { type: "unknown" } as never; break;
        case "tone": second.tone = "safe"; break;
        case "default": view.default_answer = first.answer; break;
        case "remember": first.remembered_label = first.label; break;
      }
    });
  }
}, 30000);
it.each(["Arco0", "Pyro0"] as const)("inspection and symbols %s", (name) => {
  for (const value of [" ", {}, 0, 2 ** 53, 1.5, 92]) {
    fallback(name, ({ view }) => Object.assign(view!.source!, typeof value === "number" ? { object_id: value } : { name: value }));
  }
  for (const source of [null, { name: "Other" }, { name: "Other", object_id: undefined }]) {
    const frame = capturedDeclaration(name);
    Object.assign(frame.view!, { source });
    mount(frame);
    expect(button(typedAnswer)).toBeTruthy();
    expect(imageRequest).not.toHaveBeenCalled();
    expect(inspectHoverProps).not.toHaveBeenCalled();
    expect(screen.queryByText("Other")).toBeNull();
    reset();
  }
  for (const [symbol, shard] of [["C", "Colorless"], ["W/U", "WhiteBlue"]]) {
    const f = capturedDeclaration(name);
    const { family, view, offer } = parts(f);
    view.source!.name = "Another face";
    family.cost = { type: "Cost", generic: 0, shards: [shard] } as ManaCost;
    offer.cost.cost = family.cost;
    mount(f);
    expect(button(typedAnswer)).toBeTruthy();
    expect(screen.getByAltText(symbol)).toBeTruthy();
    reset();
  }
});
