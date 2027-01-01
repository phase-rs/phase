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
const fresh = () => capturedDeclaration("CasualtyJoin");
const yes = "Pay casualty 2";
const no = "Continue without casualty";
const detail = "Sacrifice a creature with power 2 or greater";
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

describe("Casualty", () => {
  it.each([
    ["CasualtyChat", 1], ["CasualtySwap", 2], ["CasualtyProfits", 3], ["CasualtyJoin", 2],
    ["Casualty", 1], ["CasualtyOwner", 1], ["CasualtyDelegated", 1],
  ] as const)("declaration_words %s", (name, power) => {
    const yes = `Pay casualty ${power}`;
    const detail = `Sacrifice a creature with power ${power} or greater`;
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
      expect(screen.queryByText(yes + "?")).toBeNull();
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
      f => Reflect.deleteProperty(f.view!.question, "type"),
      f => Object.assign(f.view!.question, { type: "Unknown" }),
      f => Object.assign(f.view!.question, { cost: null }),
      f => Object.assign(f.view!.question, { extra: true }),
      f => Reflect.deleteProperty(f.wait.data, "origin"),
      f => Object.assign(f.wait.data, { origin: "Bargain" }),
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
    for (const name of ["Capsize", "Agate", "Spree0", "Arco0", "Bargain"] as const)
      edits.push(f => { f.view!.question = capturedDeclaration(name).view!.question; });
    for (const edit of edits) {
      positive();
      const f = fresh();
      edit(f);
      legacy(f);
      positive();
    }
  }, 30000);

  it("checks the declaration family and wait metadata", () => {
    function parts(f: Frame) {
      const q = f.view!.question;
      const c = f.wait.data.cost;
      if (q.type !== "PayKeywordCost" || q.family.type !== "Once" || c.type !== "Optional") throw Error();
      return { family: q.family, cost: c.data };
    }
    const edits: ((p: ReturnType<typeof parts>) => void)[] = [
      p => Reflect.deleteProperty(p.family, "cost"),
      p => Reflect.deleteProperty(p.family, "type"),
      p => Reflect.deleteProperty(p.family.cost, "power"),
      p => Object.assign(p.family, { keyword: "Casualty" }),
      p => Object.assign(p.family.cost, { type: "Unknown" }),
      ...[null, "2", true, 0, -1, 1.5, 2 ** 53, 2 ** 32].map(power =>
        (p: ReturnType<typeof parts>) => Object.assign(p.family.cost, { power })),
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
      positive();
    }
    const f = fresh();
    const { cost } = parts(f);
    cost.repeatable = false;
    Object.assign(cost, { printed_additional_cost_ordinal: null });
    show(f);
    expect(button(yes)).toBeEnabled();
    cost.repeatable = true;
    legacy(f, undefined, ["Pay Sacrifice You'll be asked again so you can pay it multiple times.", "Cast without paying Finish casting now with 0 payments."]);
    positive();
    const again = fresh();
    parts(again).cost.repeatable = true;
    again.wait.data.times_kicked = 1;
    legacy(again, undefined, ["Pay Sacrifice again", "Done — finish casting (paid 1×) Stop paying this additional cost and pay the total cost."]);
    expect(screen.getByText("Additional cost — paid 1×. Pay Sacrifice again?")).toBeInTheDocument();
    positive();
    const gift = capturedDeclaration("GiftTreasure");
    gift.view = fresh().view;
    legacy(gift, undefined, ["Promise a Treasure", "Cast without promising"]);
  }, 30000);

  it("accepts the largest engine threshold and never derives power from the payment", () => {
    const f = fresh();
    const q = f.view!.question;
    if (q.type !== "PayKeywordCost" || q.family.type !== "Once" || q.family.cost.type !== "Casualty") throw Error();
    q.family.cost.power = 2147483647;
    show(f);
    expect(button("Pay casualty 2147483647")).toHaveAccessibleDescription("Sacrifice a creature with power 2147483647 or greater");
    q.family.cost.power = 2147483648;
    legacy(f);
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
    const f = capturedDeclaration("CasualtyHidden");
    expect(f.view).toBeUndefined();
    legacy(f, f.interaction!.opportunities[0].interactionId);
    expect(screen.queryByText(yes + "?")).toBeNull();
    expect(screen.queryByText("Join the Maestros")).toBeNull();
  });

  it.each(["VariableOffer", "GrantedOffer", "MultipleOffer", "CompetingOffer"] as const)(
    "preserves the real legacy declaration for %s", name => {
      const frame = capturedDeclaration(name);
      expect(frame.view).toBeUndefined();
      const id = frame.interaction!.opportunities[0].interactionId;
      legacy(frame, id);
      frame.view = capturedDeclaration("Bargain").view;
      legacy(frame, id);
    },
  );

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
      const next = capturedDeclaration("CasualtyRecast");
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
    "Todesopfer N bezahlen?",
    "Todesopfer N bezahlen",
    "Opfere eine Kreatur mit Stärke N oder mehr",
    "Ohne Todesopfer fortfahren"
  ],
  [
    "en",
    "Pay casualty N?",
    "Pay casualty N",
    "Sacrifice a creature with power N or greater",
    "Continue without casualty"
  ],
  [
    "es",
    "¿Pagar victimizar N?",
    "Pagar victimizar N",
    "Sacrifica una criatura con fuerza de N o más",
    "Continuar sin victimizar"
  ],
  [
    "fr",
    "Payer victime N ?",
    "Payer victime N",
    "Sacrifiez une créature de force supérieure ou égale à N",
    "Continuer sans victime"
  ],
  [
    "it",
    "Pagare danno collaterale N?",
    "Paga danno collaterale N",
    "Sacrifica una creatura con forza pari o superiore a N",
    "Continua senza danno collaterale"
  ],
  [
    "ja",
    "犠牲Nを支払う？",
    "犠牲Nを支払う",
    "パワーがN以上であるクリーチャー1体を生け贄に捧げる",
    "犠牲なしで続ける"
  ],
  [
    "pl",
    "Zapłacić za casualty N?",
    "Zapłać za casualty N",
    "Poświęć stwora o sile N lub większej",
    "Kontynuuj bez casualty"
  ],
  [
    "pt",
    "Pagar baixa N?",
    "Pagar baixa N",
    "Sacrifique uma criatura com poder igual ou superior a N",
    "Continuar sem baixa"
  ],
  [
    "zh",
    "支付催命N？",
    "支付催命N",
    "牺牲一个力量等于或大于N的生物",
    "不支付催命并继续"
  ]
])("literal_locales %s", async (lng, title, accept, description, decline) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  expect(local.language).toBe(lng);
  for (const [name, power] of [["CasualtyChat", "1"], ["CasualtyJoin", "2"], ["CasualtyShipment", "3"]] as const) {
    cleanup();
    publish(capturedDeclaration(name));
    render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
    expect(screen.getByText(title.replace("N", power))).toBeInTheDocument();
    expect(button(accept.replace("N", power))).toHaveAccessibleDescription(description.replace("N", power));
    expect(screen.getAllByText(description.replace("N", power))).toHaveLength(1);
    expect(button(decline)).not.toHaveAccessibleDescription();
  }
});
