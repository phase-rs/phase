import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nextProvider } from "react-i18next";
import { capturedDeclaration } from "../../../adapter/__tests__/buybackFixture";
import i18n from "../../../i18n";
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
const fresh = () => capturedDeclaration("Bargain");
const yes = "Bargain this spell";
const no = "Continue without bargaining";
const detail = "Sacrifice an artifact, enchantment, or token";
function show(frame: Frame, opportunity?: unknown) {
  cleanup();
  vi.clearAllMocks();
  publish(frame, opportunity);
  render(<OptionalCostModal />);
}
function positive() {
  show(fresh());
  expect(screen.getByText(yes + "?")).toBeInTheDocument();
  expect(button(yes)).toHaveAccessibleDescription(detail);
  expect(button(no)).toBeEnabled();
}

describe("Bargain", () => {
  it.each(["Bargain", "BargainNegotiator", "BargainIce", "BargainTorch", "BargainDelegated"] as const)("declaration_words %s", (name) => {
    for (const reverse of [false, true]) for (const [index, label] of [yes, no].entries()) {
      const f = capturedDeclaration(name);
      if (reverse) f.view!.outcomes.reverse();
      show(f, f.view!.interaction_id);
      expect(screen.getByText(yes + "?")).toBeInTheDocument();
      expect(button(yes)).toHaveAccessibleDescription(detail);
      expect(button(no)).toBeEnabled();
      expect(button(label)).not.toHaveFocus();
      expect(screen.getAllByRole("button").filter(b => b !== button("Close")))
        .toEqual(reverse ? [button(no), button(yes)] : [button(yes), button(no)]);
      expect(screen.getByText(f.view!.source!.name)).toBeInTheDocument();
      expect(inspectHoverProps).toHaveBeenCalledWith(f.wait.data.pending_cast.object_id);
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    }
  });

  function legacy(f: Frame, opportunity?: unknown, labels = ["Pay Sacrifice", "Skip"]) {
    for (const [i, label] of [...labels, "Close"].entries()) {
      show(f, opportunity);
      expect(screen.queryByText(detail)).toBeNull();
      expect(inspectHoverProps).not.toHaveBeenCalled();
      expect(imageRequest).not.toHaveBeenCalled();
      if (labels[0] === "Pay Sacrifice") expect(screen.getByText("Pay additional cost: Sacrifice?")).toBeInTheDocument();
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(i === 2 ? { type: "CancelCast" } : payload(i));
    }
  }

  it("invalid_declaration", () => {
    const edits: ((f: Frame) => void)[] = [
      f => { f.view = undefined; },
      f => Reflect.deleteProperty(f.view!, "question"),
      f => Reflect.deleteProperty(f.view!.question, "family"),
      f => Object.assign(f.view!.question, { cost: null }),
      f => Object.assign(f.view!.question, { extra: true }),
      f => Reflect.deleteProperty(f.wait.data, "origin"),
      f => Object.assign(f.wait.data, { origin: "Casualty" }),
      f => Object.assign(f.wait.data, { gift_kind: { type: "Card" } }),
      f => Reflect.deleteProperty(f.wait.data, "times_kicked"),
      ...[1, -1, 0.5, null].map(times_kicked => (f: Frame) => Object.assign(f.wait.data, { times_kicked })),
      f => Reflect.deleteProperty(f.view!, "outcomes"),
      f => { f.view!.outcomes[0] = null as never; },
      f => f.view!.outcomes.pop(),
      f => f.view!.outcomes.push(f.view!.outcomes[0]),
      f => { f.view!.outcomes[1] = f.view!.outcomes[0]; },
      f => Object.assign(f.view!.outcomes[0].answer, { type: "Unknown" }),
      f => Object.assign(f.view!.outcomes[0].label, { type: "Decline" }),
      f => Object.assign(f.view!.outcomes[0], { tone: "safe" }),
      f => Object.assign(f.view!.outcomes[0], { remembered_label: {} }),
      f => Object.assign(f.view!, { default_answer: { type: "Accept" } }),
    ];
    for (const name of ["Capsize", "Agate", "Spree0", "Arco0"] as const)
      edits.push(f => { f.view!.question = capturedDeclaration(name).view!.question; });
    for (const edit of edits) {
      positive();
      const f = fresh();
      edit(f);
      legacy(f);
      positive();
    }
  });

  it("checks the declaration family and wait metadata", () => {
    function parts(f: Frame) {
      const q = f.view!.question;
      const c = f.wait.data.cost;
      if (q.type !== "PayKeywordCost" || q.family.type !== "Once" || c.type !== "Optional") throw Error();
      return { family: q.family, cost: c.data };
    }
    const edits: ((p: ReturnType<typeof parts>) => void)[] = [
      p => Reflect.deleteProperty(p.family, "cost"),
      p => Reflect.deleteProperty(p.family.cost, "type"),
      p => Object.assign(p.family, { type: "Unknown" }),
      p => Object.assign(p.family.cost, { type: "Offspring" }),
      p => Object.assign(p.family.cost, { cost: {} }),
      p => Object.assign(p.family, { declared: 0 }),
      p => Object.assign(p.family, { next_total: 1 }),
      p => { p.cost.printed_additional_cost_ordinal = 0; },
      p => Object.assign(p.family, { extra: true }),
      p => Object.assign(p.family.cost, { extra: true }),
    ];
    for (const edit of edits) {
      positive();
      const f = fresh();
      edit(parts(f));
      legacy(f);
    }
    const f = fresh();
    const { cost } = parts(f);
    cost.repeatable = true;
    legacy(f, undefined, ["Pay Sacrifice You'll be asked again so you can pay it multiple times.", "Cast without paying Finish casting now with 0 payments."]);
  });

  it("uses the bound source name without changing the declaration", () => {
    const f = fresh();
    f.view!.source!.name = "Renamed source";
    show(f, f.view!.interaction_id);
    expect(screen.getByText("Renamed source")).toBeInTheDocument();
    expect(screen.getByText(yes + "?")).toBeInTheDocument();
    expect(button(yes)).toHaveAccessibleDescription(detail);
    expect(button(no)).toBeEnabled();
    expect(inspectHoverProps).toHaveBeenCalledWith(f.wait.data.pending_cast.object_id);
  });

  it("keeps the captured hidden offer on both legacy answers without a source", () => {
    const f = capturedDeclaration("BargainHidden");
    expect(f.view).toBeUndefined();
    legacy(f, f.interaction!.opportunities[0].interactionId);
    expect(screen.queryByText(yes + "?")).toBeNull();
    expect(screen.queryByText("Beseech the Mirror")).toBeNull();
  });

  it("binding_bytes", () => {
    for (const id of ["", "  ", 7, "a".repeat(257), "é".repeat(129)]) {
      const f = fresh();
      Object.assign(f.view!, { interaction_id: id });
      legacy(f, id);
      legacy(f);
    }
    for (const id of ["a".repeat(256), "é".repeat(128), undefined]) {
      const f = fresh();
      Object.assign(f.view!, { interaction_id: id });
      for (const opportunity of [id, undefined]) {
        show(f, opportunity);
        expect(button(yes)).toBeInTheDocument();
      }
      legacy(f, "other");
    }
    for (const invalid of ["", " ", {}, 0, 1.5, 2 ** 53, 99]) {
      const f = fresh();
      Object.assign(f.view!.source!, typeof invalid === "number" ? { object_id: invalid } : { name: invalid });
      legacy(f);
    }
    for (const source of [null, { name: "Missing", object_id: null }]) {
      const f = fresh();
      f.view!.source = source;
      show(f);
      expect(button(yes)).toBeInTheDocument();
      expect(screen.queryByText("Missing")).toBeNull();
      expect(imageRequest).not.toHaveBeenCalled();
      expect(inspectHoverProps).not.toHaveBeenCalled();
    }
  }, 30000);

  it.each(["Enter", " "])("held_and_abort %s", key => {
    for (const [i, label] of [yes, no].entries()) {
      const f = fresh();
      show(f);
      const row = button(label);
      row.focus();
      fireEvent.keyDown(row, { key });
      fireEvent.click(row, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(i));
      dispatch.mockClear();
      const next = capturedDeclaration("BargainRecast");
      publish(next, next.view!.interaction_id);
      const changed = button(label);
      expect(changed).not.toBe(row);
      changed.focus();
      fireEvent.keyDown(changed, { key, repeat: true });
      fireEvent.click(changed, { detail: 0 });
      expect(dispatch).not.toHaveBeenCalled();
      fireEvent.keyUp(changed, { key });
      fireEvent.keyDown(changed, { key });
      fireEvent.keyUp(changed, { key });
      fireEvent.click(changed, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(i));
      show(f);
      if (i) fireEvent.keyDown(window, { key: "Escape" });
      else fireEvent.click(button("Close"));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
    }
  });
});
it.each([
  [
    "de",
    "Diesen Zauberspruch verhandeln?",
    "Diesen Zauberspruch verhandeln",
    "Opfere ein Artefakt, eine Verzauberung oder einen Spielstein",
    "Ohne Verhandeln fortfahren"
  ],
  [
    "en",
    "Bargain this spell?",
    "Bargain this spell",
    "Sacrifice an artifact, enchantment, or token",
    "Continue without bargaining"
  ],
  [
    "es",
    "¿Negociar este hechizo?",
    "Negociar este hechizo",
    "Sacrifica un artefacto, encantamiento o ficha",
    "Continuar sin negociar"
  ],
  [
    "fr",
    "Négocier ce sort ?",
    "Négocier ce sort",
    "Sacrifiez un artefact, un enchantement ou un jeton",
    "Continuer sans négocier"
  ],
  [
    "it",
    "Contrattare questa magia?",
    "Contratta questa magia",
    "Sacrifica un artefatto, un incantesimo o una pedina",
    "Continua senza contrattare"
  ],
  [
    "ja",
    "この呪文を協約する？",
    "この呪文を協約する",
    "アーティファクト１つかエンチャント１つかトークン１つを生け贄に捧げる",
    "協約せずに続ける"
  ],
  [
    "pl",
    "Negocjować to zaklęcie?",
    "Negocjuj to zaklęcie",
    "Poświęć artefakt, urok lub żeton",
    "Kontynuuj bez negocjacji"
  ],
  [
    "pt",
    "Negociar esta mágica?",
    "Negociar esta mágica",
    "Sacrifique um artefato, encantamento ou ficha",
    "Continuar sem negociar"
  ],
  [
    "zh",
    "为此咒语议价？",
    "为此咒语议价",
    "牺牲一个神器、结界或衍生物",
    "不议价并继续"
  ]
])("literal_locales %s", async (lng, title, accept, description, decline) => {
 const local = i18n.cloneInstance({ lng, fallbackLng: false });
 await local.changeLanguage(lng);
 publish(fresh());
 render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
 expect(screen.getByText(title)).toBeInTheDocument();
 expect(button(accept)).toHaveAccessibleDescription(description);
 expect(button(decline)).toBeInTheDocument();
});

it.each([
  ["Capsize", "Pay buyback", "Pay 3", "Skip"],
  ["Agate", "Pay offspring", "Pay 1 R", "Skip"],
  ["Arco0", "Pay squad once", "Pay 2 You'll be asked again so you can pay it multiple times.", "Cast without paying Finish casting now with 0 payments."],
  ["Spree1", "Pay once more (2 total)", "Pay R again", "Done — finish casting (paid 1×) Stop paying this additional cost and pay the total cost."],
] as const)("migrated_families %s", (name, typed, pay, skip) => {
  const f = capturedDeclaration(name);
  show(f);
  expect(button(typed)).toBeEnabled();
  const q = f.view!.question;
  if (q.type !== "PayKeywordCost") throw Error();
  const family = q.family;
  const old = family.type === "Repeatable"
    ? { type: "Repeatable", keyword: family.keyword, declared: family.declared, next_total: family.next_total }
    : { type: "Once", keyword: family.cost.type };
  const cost = family.type === "Repeatable" ? family.cost : "cost" in family.cost ? family.cost.cost : null;
  for (const question of [
    { type: q.type, family: old, cost },
    { type: q.type, keyword: old.keyword, cost },
    fresh().view!.question,
    capturedDeclaration("CasualtyJoin").view!.question,
  ]) {
    for (const [index, label] of [pay, skip].entries()) {
      const changed = structuredClone(f);
      changed.view!.question = question as never;
      show(changed);
      expect(screen.queryByRole("button", { name: typed })).toBeNull();
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    }
  }
});
