import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nextProvider } from "react-i18next";
import { capturedDeclaration } from "../../../adapter/__tests__/buybackFixture";
import type { ChoicePresentation, ManaCost } from "../../../adapter/types";
import i18n from "../../../i18n";
import { SUPPORTED_LNGS } from "../../../i18n/resources";
import { OptionalCostModal } from "../../../pages/GamePage";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";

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

const symbols = {
  Capsize: ["3"], MindGames: ["2", "U"], Agate: ["1", "R"], Augur: ["B"], Vine: ["2"], Finch: ["3"],
};
type Printed = keyof typeof symbols;
describe.each([
  { keyword: "Buyback", primary: "Capsize", colored: "MindGames", top: "Citadel", local: "Unbound" },
  { keyword: "Offspring", primary: "Agate", colored: "Augur", top: "AgateCitadel", local: "AgateLocal" },
] as const)("$keyword declaration", ({ keyword, primary, colored, top, local }) => {
  const key = keyword === "Buyback" ? "buyback" : "offspring";
  const yes = `Pay ${key}`;
  const no = `Continue without ${key}`;
  const printed: Printed[] = keyword === "Buyback" ? [primary, colored] : [primary, colored, "Vine", "Finch"];
  const sourceName = keyword === "Buyback" ? "Capsize" : "Agate Instigator";
  function mount(frame = capturedDeclaration(primary), opportunity = frame.view?.interaction_id as string | undefined) {
    publish(frame, opportunity);
    return render(<OptionalCostModal />);
  }
  function noInspection() {
    expect(imageRequest).not.toHaveBeenCalled();
    expect(inspectHoverProps).not.toHaveBeenCalled();
  }
  function startValid(name: Printed = primary) {
    const valid = capturedDeclaration(name);
    mount(valid);
    const previous = button(yes);
    fireEvent.click(previous);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
    previous.focus();
    vi.clearAllMocks();
    return previous;
  }
  function fallback(frame: ReturnType<typeof capturedDeclaration>, opportunity: unknown, name: Printed = primary) {
    for (const [label, action] of [[/^Pay /, payload(0)], ["Skip", payload(1)], ["Close", { type: "CancelCast" }]] as const) {
      startValid(name);
      publish(frame, opportunity);
      expect(screen.queryByText(yes)).toBeNull();
      for (const shard of symbols[name]) {
        expect(screen.getAllByAltText(shard).length).toBeGreaterThan(0);
      }
      noInspection();
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(action);
      dispatch.mockClear();
      cleanup();
    }
  }

  it.each([...printed, top, local, keyword === "Buyback" ? "Controlled" : "AgateDelegated"] as const)("maps either answer order for %s", (name) => {
    for (const reverse of [true, false]) for (const index of [0, 1]) {
      const frame = capturedDeclaration(name);
      if (reverse) frame.view!.outcomes.reverse();
      mount(frame);
      const rows = screen.getAllByRole("button").filter((b) => b.textContent === yes || b.textContent === no);
      expect(rows.map((b) => b.textContent)).toEqual(reverse ? [no, yes] : [yes, no]);
      expect(screen.getByText(frame.view!.source!.name)).toBeTruthy();
      expect(document.body.textContent).not.toMatch(/token|enters|return to hand/i);
      expect(screen.queryByRole("checkbox")).toBeNull();
      for (const row of rows) {
        expect(row).not.toHaveFocus();
        expect(row).not.toHaveAttribute("aria-describedby");
      }
      fireEvent.click(button(index ? no : yes));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      dispatch.mockClear();
      cleanup();
    }
  });

  it.each(["close", "backdrop", "Escape"])("only cancels via %s", (how) => {
    for (const name of [primary, top]) {
      mount(capturedDeclaration(name));
      if (how === "close") fireEvent.click(button("Close"));
      else if (how === "Escape") fireEvent.keyDown(window, { key: how });
      else fireEvent.click(document.querySelector("[data-card-preview-dock]")!.firstElementChild!);
      expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
      dispatch.mockClear();
      cleanup();
    }
  });

  it.each(["old", "unknown", "opposite", "missing keyword", "absent", "wrong", "absent outcomes", "missing", "extra", "duplicate", "null", "answer", "label", "tone", "default", "remember"])(
    "rejects invalid envelope %s", (defect) => {
      const frame = capturedDeclaration(primary);
      const view = frame.view!;
      const [first, second] = view.outcomes;
      switch (defect) {
        case "old": view.question = { ...view.question, type: "PayBuyback" } as never; break;
        case "unknown":
        case "opposite":
        case "missing keyword": {
          if (view.question.type !== "PayKeywordCost" || view.question.family.type !== "Once") throw Error();
          const operand = view.question.family.cost;
          if (defect === "missing keyword") Reflect.deleteProperty(operand, "type");
          else Object.assign(operand, { type: defect === "unknown" ? "Squad" : keyword === "Buyback" ? "Offspring" : "Buyback" });
          break;
        }
        case "absent": frame.view = undefined; break;
        case "wrong": view.question = { type: "DrawCards", player: { type: "You" }, count: 1 }; break;
        case "absent outcomes": Reflect.deleteProperty(view, "outcomes"); break;
        case "missing": view.outcomes.pop(); break;
        case "extra": view.outcomes.push(second); break;
        case "duplicate": view.outcomes = [first, first]; break;
        case "null": view.outcomes[0] = null as never; break;
        case "answer": first.answer = { type: "Unknown" } as never; break;
        case "label": first.label = second.label; break;
        case "tone": second.tone = "safe"; break;
        case "default": view.default_answer = first.answer; break;
        case "remember": first.remembered_label = first.label; break;
      }
      fallback(frame, view.interaction_id!);
    },
  );

  const broken = [undefined, { type: "NoCost" }, { type: "Unknown", generic: 3, shards: [] }, ...[
    { generic: 3 }, { shards: [] },
    ...[-1, 0.5, 2 ** 32, "3"].map((generic) => ({ generic, shards: [] })),
    ...[["X", "Bogus"], ["Bogus"], [null], {}, 7].map((shards) => ({ generic: 3, shards })),
  ].map((fields) => ({ type: "Cost", ...fields }))];

  it.each([
    ...broken, { type: "Cost", generic: 3, shards: ["X"] }, { type: "Cost", generic: 4, shards: [] },
  ])("falls back on question price %j", (cost) => {
    for (const name of printed) {
      const frame = capturedDeclaration(name);
      frame.view!.question = { type: "PayKeywordCost", family: { type: "Once", cost: { type: keyword, cost } } } as never;
      fallback(frame, frame.view!.interaction_id!, name);
    }
  });

  it.each([
    ["Replicate", /^Cast without paying/],
    [keyword === "Buyback" ? "Other" : "Offspring", "Skip"],
  ] as const)("keeps legacy %s answers for {X}{R} even with a matching keyword question", (origin, decline) => {
    const frame = capturedDeclaration(primary);
    const offer = frame.wait.data.cost;
    if (offer.type !== "Optional") throw Error();
    const cost: ManaCost = { type: "Cost", generic: 0, shards: ["X", "Red"] };
    frame.wait.data.origin = origin;
    offer.data.repeatable = origin === "Replicate";
    offer.data.cost.cost = cost;
    frame.view!.question = { type: "PayKeywordCost", family: { type: "Once", cost: { type: keyword, cost } } };
    for (const view of [undefined, frame.view]) {
      mount({ ...frame, view });
      expect(screen.queryByText(yes)).toBeNull();
      const pay = button(/^Pay /);
      expect(within(pay).getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(["X", "R"]);
      fireEvent.click(pay);
      fireEvent.click(button(decline));
      expect(dispatch.mock.calls).toEqual([[payload(0)], [payload(1)]]);
      dispatch.mockClear();
      cleanup();
    }
  });

  it.each([...broken, "data", "operand"])("never submits a corrupt optional price %j", (cost) => {
    for (const name of printed) {
      const frame = capturedDeclaration(name);
      const offer = frame.wait.data.cost;
      if (offer.type !== "Optional") throw Error();
      if (cost === "data") offer.data = undefined as never;
      else if (cost === "operand") offer.data.cost = undefined as never;
      else offer.data.cost.cost = cost;
      for (const mode of ["valid", "matched", "absent"]) {
        if (mode === "matched") frame.view!.question = { type: "PayKeywordCost", family: { type: "Once", cost: { type: keyword, cost } } } as never;
        if (mode === "absent") frame.view = undefined;
        const previous = startValid(name);
        const valid = capturedDeclaration(name);
        publish(structuredClone(frame), valid.view!.interaction_id);
        expect(previous).not.toBeInTheDocument();
        expect(screen.getAllByRole("button")).toEqual([button("Close")]);
        expect(screen.queryAllByRole("img")).toHaveLength(0);
        expect(document.body.textContent).not.toMatch(/buyback|offspring|Pay |Skip|\{0\}/i);
        noInspection();
        for (const key of ["Enter", " "]) {
          fireEvent.keyDown(window, { key });
          fireEvent.keyUp(window, { key });
        }
        fireEvent.click(previous);
        expect(dispatch).not.toHaveBeenCalled();
        publish(valid, valid.view!.interaction_id);
        fireEvent.click(button(no));
        expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
        vi.clearAllMocks();
        cleanup();
      }
    }
  });

  const repeat = "You'll be asked again so you can pay it multiple times.";
  const decline = "Cast without paying Finish casting now with 0 payments.";
  const done = "Done — finish casting (paid 1×) Stop paying this additional cost and pay the total cost.";
  it.each([
    ["Price", "B/R", "0", ["B/R"], ["0"]],
    ["Gift", "Promise a Treasure", "Cast without promising", [], []],
    ["Repeat", `Pay 2 ${repeat}`, decline, ["2"], []],
    ["Printed", "Pay 2 R", "Skip", ["2", "R"], []],
    ["Variable", "Pay X — kick it Adds a kicker to this spell.",
      "Cast without kicking Finish casting now with 0 kickers — the spell still resolves.", ["X"], []],
    ["Withheld", "Pay 5", "Skip", ["5"], []],
    ["AgateHidden", "Pay 1 R", "Skip", ["1", "R"], []],
    ["MultipleFirst", "Pay 2", "Skip", ["2"], []],
    ["MultipleSecond", "Pay 2", "Skip", ["2"], []],
    ["Squad", `Pay 2 ${repeat}`, decline, ["2"], []],
    ["SquadAgain", "Pay 2 again", done, ["2"], []],
    ["Replicate", `Pay R ${repeat}`, decline, ["R"], []],
    ["ReplicateAgain", "Pay R again", done, ["R"], []],
    ["Pyro0", `Pay 1 R ${repeat}`, decline, ["1", "R"], []],
    ["Pyro1", "Pay 1 R again", done, ["1", "R"], []],
    ["Dalek", "Tap an untapped Dalek you control", "Done", [], []],
    ["Horror", "Tap an untapped Horror you control", "Done", [], []],
    ["Energy", "Pay 3 energy", "Done", [], []],
    ["Bargain", "Pay Sacrifice", "Skip", [], []],
    ["Linked", "Pay Sacrifice", "Skip", [], []],
    ["GiftTreasure", "Promise a Treasure", "Cast without promising", [], []],
    ["Casualty", "Pay Sacrifice", "Skip", [], []],
    ["Teamwork", "Pay Activate", "Skip", [], []],
    ["Conspire", "Pay Activate", "Skip", [], []],
    ["Offering", "Pay Sacrifice", "Skip", [], []],
    ["Unkeyed", "Pay 2 R", "Skip", ["2", "R"], []],
    ["Force", "Pay 1 life, Exile 1 card from your hand", "3 U U", [], ["3", "U", "U"]],
    ["Mandatory", "Sacrifice", "Discard 1 card", [], []],
    ["Behold", "Pay Activate", "Skip", [], []],
  ] as const)("preserves legacy %s options", (name, first, second, firstPrice, secondPrice) => {
    const frame = capturedDeclaration(name);
    if (["Repeat", "Squad", "SquadAgain", "Replicate", "ReplicateAgain", "Pyro0", "Pyro1"].includes(name)) {
      mount(frame);
      expect(button(/^Pay (squad|replicate|once more)/)).toBeTruthy();
      cleanup();
      vi.clearAllMocks();
    } else if (["Bargain", "Casualty", "Teamwork", "Conspire", "Force"].includes(name)) expect(frame.view).toBeDefined();
    else expect(frame.view).toBeUndefined();
    for (const view of [undefined, capturedDeclaration(primary).view]) for (const index of [0, 1]) {
      mount({ ...frame, view });
      noInspection();
      const close = screen.queryByRole("button", { name: "Close" });
      const options = screen.getAllByRole("button").filter((b) => b !== close);
      expect(options).toHaveLength(2);
      expect(options[0]).toHaveAccessibleName(first);
      expect(options[1]).toHaveAccessibleName(second);
      expect(options.map((option) => within(option).queryAllByRole("img").map((img) => img.getAttribute("alt"))))
        .toEqual([firstPrice, secondPrice]);
      expect(Boolean(close)).toBe(frame.wait.data.cost.type !== "Choice");
      fireEvent.click(options[index]);
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      dispatch.mockClear();
      cleanup();
    }
  });

  it("keeps only the real Replicate decline index when the price is lost", () => {
    const frame = capturedDeclaration("Replicate");
    const offer = frame.wait.data.cost;
    if (offer.type !== "Optional") throw Error();
    mount(frame);
    expect(button(/^Pay /)).toBeTruthy();
    offer.data.cost.cost = { type: "NoCost" };
    publish(structuredClone(frame));
    expect(screen.queryByRole("button", { name: /^Pay/ })).toBeNull();
    expect(screen.queryByAltText("0")).toBeNull();
    expect(document.body.textContent).not.toContain("{0}");
    fireEvent.click(button("Done"));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
  });

  it.each(["origin", "count", "repeat", "ordinal", "life", "price", "gift"])("keeps the changed wait authoritative for %s", (change) => {
    const frame = capturedDeclaration(primary);
    const data = frame.wait.data;
    if (data.cost.type !== "Optional") throw Error();
    switch (change) {
      case "gift": data.gift_kind = { type: "Card" }; break;
      case "origin": data.origin = "Casualty"; break;
      case "count": data.times_kicked = 1; break;
      case "repeat": data.cost.data.repeatable = true; break;
      case "ordinal": data.cost.data.printed_additional_cost_ordinal = 0; break;
      case "life": data.cost.data.cost = { type: "PayLife", amount: { type: "Fixed", value: 2 } }; break;
      case "price": data.cost.data.cost.cost = { type: "Cost", generic: 4, shards: [] }; break;
    }
    startValid();
    publish(frame, frame.view!.interaction_id);
    noInspection();
    expect(screen.queryByText(yes)).toBeNull();
    fireEvent.click(button(/^Pay /));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
  });

  it.each([null, { name: sourceName, object_id: null }])("drops inspection when source becomes %j", (source) => {
    const frame = capturedDeclaration(primary);
    mount(frame);
    expect(screen.getByText(sourceName)).toBeTruthy();
    expect(imageRequest).toHaveBeenCalledWith(sourceName, expect.objectContaining({ size: "normal" }));
    expect(inspectHoverProps).toHaveBeenCalledWith(frame.wait.data.pending_cast.object_id);
    vi.clearAllMocks();
    frame.view!.source = source;
    publish(structuredClone(frame));
    expect(button(yes)).toBeTruthy();
    expect(document.body.innerHTML).not.toContain(sourceName);
    noInspection();
  });

  it.each([{}, "", "  ", 0, 1.5, 2 ** 53, 92])("rejects invalid source %j", (field) => {
    const frame = capturedDeclaration(primary);
    if (typeof field === "number") frame.view!.source!.object_id = field;
    else frame.view!.source!.name = field as string;
    fallback(frame, frame.view!.interaction_id!);
  });

  const invalidOccurrences: unknown[] = [
    null, "", " ", false, 0, {}, { toString: null }, [], "é".repeat(129), "x".repeat(257),
  ];

  it.for([undefined, "stale", ...invalidOccurrences])("rejects unmatched occurrence %j", (field) => {
    const frame = capturedDeclaration(primary);
    const opportunity = frame.view!.interaction_id!;
    if (field === "stale") fallback(frame, "new-opportunity");
    frame.view!.interaction_id = field as never;
    fallback(frame, opportunity);
    frame.view!.interaction_id = opportunity;
    if (field !== undefined) fallback(frame, field);
    mount(frame);
    expect(button(yes)).toBeTruthy();
  });

  describe.each(["matched", "unbound"])("%s opportunity", (mode) => {
    it.for(invalidOccurrences)("rejects malformed occurrence %j", (field) => {
      const frame = capturedDeclaration(primary);
      frame.view!.interaction_id = field as never;
      fallback(frame, mode === "matched" ? field : undefined);
    });
  });

  it("accepts exactly 256 UTF-8 bytes with or without an opportunity", () => {
    const frame = capturedDeclaration(primary);
    const id = "é".repeat(128);
    frame.view!.interaction_id = id as ChoicePresentation["interaction_id"];
    for (const opportunity of [id, undefined]) {
      publish(frame, opportunity);
      render(<OptionalCostModal />);
      fireEvent.click(button(yes));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
      dispatch.mockClear();
      cleanup();
    }
  });

  it.each(["Enter", " "])("suppresses held %j across occurrences", (key) => {
    for (const [index, label] of [yes, no].entries()) {
      const frame = capturedDeclaration(primary);
      mount(frame);
      const row = button(label);
      row.focus();
      expect(fireEvent.keyDown(row, { key, repeat: true })).toBe(false);
      publish(structuredClone(frame), frame.view!.interaction_id);
      expect(row).toHaveFocus();
      const nextFrame = keyword === "Offspring" ? capturedDeclaration("AgateRecast") : structuredClone(frame);
      if (keyword === "Buyback") nextFrame.view!.interaction_id = "new" as ChoicePresentation["interaction_id"];
      publish(nextFrame, nextFrame.view!.interaction_id);
      const next = button(label);
      expect(next).not.toBe(row);
      expect(next).not.toHaveFocus();
      next.focus();
      fireEvent.keyDown(next, { key, repeat: true });
      fireEvent.click(next, { detail: 0 });
      expect(dispatch).not.toHaveBeenCalled();
      fireEvent.keyUp(next, { key });
      fireEvent.keyDown(next, { key });
      fireEvent.keyUp(next, { key });
      fireEvent.click(next, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      dispatch.mockClear();
      cleanup();
    }
  });

  it.each([local, primary] as const)("uses the highest available identity for %s", (name) => {
    const frame = capturedDeclaration(name);
    publish(frame);
    render(<OptionalCostModal />);
    const row = button(no);
    row.focus();
    publish(structuredClone(frame));
    expect(row).toHaveFocus();
    publish(structuredClone(frame), undefined, "changed");
    expect(button(no) === row).toBe(name === primary);
  });

  it.each(SUPPORTED_LNGS)("renders both declarations in %s", async (lng) => {
    const local = i18n.cloneInstance({ lng, fallbackLng: false });
    await local.changeLanguage(lng);
    const t = local.getFixedT(lng, "game", `optionalCost.${key}`);
    const other = local.getFixedT(lng, "game", keyword === "Buyback" ? "optionalCost.offspring" : "optionalCost.buyback");
    expect(t("pay")).not.toBe(other("pay"));
    expect(t("without")).not.toBe(other("without"));
    for (const name of printed) {
      publish(capturedDeclaration(name));
      render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
      expect(button(t("pay"))).toBeTruthy();
      expect(button(t("without"))).toBeTruthy();
      expect(screen.getByText(t("question", { cost: "" }).replace(/\s+/g, " ").trim())).toBeTruthy();
      if (lng === "en") expect(t("question", { cost: "{3}" })).toBe(`Pay ${key} {3}?`);
      expect(screen.getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(symbols[name]);
      expect(document.body.textContent).not.toMatch(/optionalCost|[{}]/);
      cleanup();
    }
  });

  it("requires an explicit Offspring origin and tolerates an omitted Other", () => {
    const frame = capturedDeclaration(primary);
    delete frame.wait.data.origin;
    if (keyword === "Offspring") fallback(frame, frame.view!.interaction_id!);
    else {
      mount(frame);
      fireEvent.click(button(yes));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
    }
  });

  it("uses the selector independently of the display name", () => {
    const frame = capturedDeclaration(primary);
    frame.view!.source!.name = keyword === "Offspring" ? "Capsize" : "Agate Instigator";
    mount(frame);
    expect(button(yes)).toBeTruthy();
  });

  it("compares the ordered shards and retains the actual offer on disagreement", () => {
    const frame = capturedDeclaration(primary);
    const offer = frame.wait.data.cost;
    if (offer.type !== "Optional") throw Error();
    const cost: ManaCost = { type: "Cost", generic: 0, shards: ["Red", "Blue"] };
    offer.data.cost.cost = cost;
    frame.view!.question = { type: "PayKeywordCost", family: { type: "Once", cost: { type: keyword, cost } } };
    mount(frame);
    expect(button(yes)).toBeTruthy();
    expect(screen.getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(["R", "U"]);
    offer.data.cost.cost = { ...cost, shards: ["Red", "Black"] };
    publish(structuredClone(frame), frame.view!.interaction_id);
    expect(screen.queryByText(yes)).toBeNull();
    const actual = button(/^Pay /);
    expect(within(actual).getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(["R", "B"]);
    fireEvent.click(actual);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
    dispatch.mockClear();
    offer.data.cost.cost = cost;
    for (const shards of [["Blue", "Red"], ["Red", "Black"]]) {
      frame.view!.question = { type: "PayKeywordCost", family: { type: "Once", cost: { type: keyword, cost: { ...cost, shards } } } } as never;
      publish(structuredClone(frame), frame.view!.interaction_id);
      expect(screen.queryByText(yes)).toBeNull();
      const pay = button(/^Pay /);
      expect(within(pay).getAllByRole("img").map((img) => img.getAttribute("alt"))).toEqual(["R", "U"]);
      fireEvent.click(pay);
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
      dispatch.mockClear();
    }
  });
});

describe("casting cost election", () => {
  const accept = "Pay 1 life and exile a blue card from your hand";
  const decline = "Use the mana cost";
  const next = "Decline this cost";
  function show(frame: ReturnType<typeof capturedDeclaration>) {
    publish(frame, frame.view?.interaction_id);
  }
  it.each([
    ["Force", accept, decline],
    ["CastFirst", accept, next],
    ["CastGrant", "Use the {0} cost", decline],
    ["CastLocal", accept, decline],
    ["CastGuest", accept, decline],
    ["CastTwo", "Exile two blue cards from your hand", decline],
    ["CastLife", "Pay 4 life", decline],
    ["CastSuns", "Use the {W}{U}{B}{R}{G} cost", decline],
    ["CastEnergy", "Pay 8 energy", decline],
    ["CastEvidence", "Collect evidence 10", decline],
    ["CastWaiver", "Cast without paying its mana cost", decline],
    ["CastOther", "Use the alternative cost", decline],
    ["CastDelegated", "Pay 1 life and exile a blue card from Seat 1’s hand", decline],
  ] as const)("renders only the authenticated choices for %s", (key, yes, no) => {
    const frame = capturedDeclaration(key);
    const name = frame.view!.source!.name;
    for (const [index, label] of [yes, no].entries()) {
      show(frame);
      render(<OptionalCostModal />);
      expect(words(screen.getByRole("heading", { level: 2 }))).toBe(`How will ${key === "CastDelegated" ? "Seat 1" : "you"} cast ${name}?`);
      expect(screen.getAllByRole("button")).toHaveLength(2);
      expect(imageRequest).toHaveBeenCalledWith(name, expect.objectContaining({ size: "normal" }));
      expect(screen.queryAllByAltText("0")).toHaveLength(key === "CastGrant" ? 1 : 0);
      fireEvent.keyDown(document, { key: "Escape" });
      const option = screen.getAllByRole("button")[index];
      expect(words(option)).toBe(label);
      fireEvent.click(option);
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      cleanup();
      vi.clearAllMocks();
    }
  });

  it("uses the caster’s raw name for both the spell and the hand", () => {
    const { playerNames } = useMultiplayerStore.getState();
    const player = "Jordan {9} {{cost}} $t(game:player.you) \uE000\uE001\u202e";
    useMultiplayerStore.setState({ playerNames: new Map([[0, player]]) });
    try {
      const frame = capturedDeclaration("CastDelegated");
      show(frame);
      render(<OptionalCostModal />);
      expect(words(screen.getByRole("heading", { level: 2 }))).toBe(`How will ${player} cast Force of Will?`);
      expect([...document.querySelectorAll("bdi")].map(node => node.textContent)).toEqual([player, player]);
      expect(screen.queryByAltText("9")).toBeNull();
      expect(words(screen.getAllByRole("button")[0])).toBe(`Pay 1 life and exile a blue card from ${player}’s hand`);
      const two = capturedDeclaration("CastTwo");
      if (two.view?.question.type !== "ChooseCastingCost") throw new Error("expected election");
      two.view.question.caster = { type: "Player", id: 0 };
      show(two);
      expect(words(screen.getAllByRole("button")[0])).toBe(`Exile two blue cards from ${player}’s hand`);
    } finally {
      cleanup();
      useMultiplayerStore.setState({ playerNames });
    }
  });

  it("remounts on decline, drops stale inspection and recovers after a mandatory choice", () => {
    show(capturedDeclaration("CastFirst"));
    render(<OptionalCostModal />);
    const first = button(next);
    first.focus();
    fireEvent.click(first);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
    dispatch.mockClear();
    const grant = capturedDeclaration("CastGrant");
    show(grant);
    expect(first).not.toBeInTheDocument();
    const second = button(decline);
    expect(second).not.toHaveFocus();
    second.focus();
    fireEvent.keyDown(second, { key: "Enter", repeat: true });
    fireEvent.click(second, { detail: 0 });
    expect(dispatch).not.toHaveBeenCalled();
    fireEvent.keyUp(second, { key: "Enter" });
    fireEvent.click(second, { detail: 1 });
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
    show(capturedDeclaration("Agate"));
    expect(button("Pay offspring")).toBeTruthy();
    vi.clearAllMocks();
    show(capturedDeclaration("Mandatory"));
    expect(button("Sacrifice")).toBeTruthy();
    publish(grant, "retired");
    expect(screen.getByText("Choose a cost")).toBeTruthy();
    expect(imageRequest).not.toHaveBeenCalled();
    show(grant);
    expect(button(decline)).toBeTruthy();
  });

  function fallback(frame: ReturnType<typeof capturedDeclaration>, opportunity: unknown) {
    const good = capturedDeclaration("Force");
    show(good);
    render(<OptionalCostModal />);
    expect(button(accept)).toBeTruthy();
    vi.clearAllMocks();
    publish(frame, opportunity);
    expect(screen.getByText("Choose a cost")).toBeTruthy();
    expect(imageRequest).not.toHaveBeenCalled();
    expect(inspectHoverProps).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    for (const i of [0, 1]) {
      fireEvent.click(screen.getAllByRole("button")[i]);
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(i));
      dispatch.mockClear();
    }
    show(good);
    expect(button(accept)).toBeTruthy();
    cleanup();
  }

  it("requires the exact current occurrence or two absent ids", () => {
    const frame = capturedDeclaration("Force");
    for (const id of [undefined, "stale", null, 0, {}, " ", "é".repeat(129)]) fallback(frame, id);
    fallback(capturedDeclaration("CastLocal"), frame.view!.interaction_id);
    for (const id of [null, "", " ", "é".repeat(129), 1, {}]) {
      const bad = capturedDeclaration("Force");
      Object.assign(bad.view!, { interaction_id: id });
      fallback(bad, id);
    }
  });

  it("checks both player IDs against the wire range", () => {
    for (const id of [-1, 1.5, 256, 255]) {
      const frame = capturedDeclaration("CastDelegated");
      const q = frame.view!.question;
      if (q.type !== "ChooseCastingCost") throw new Error("expected election");
      frame.wait.data.player = id;
      q.caster = { type: "Player", id };
      if (id !== 255) fallback(frame, frame.view?.interaction_id);
      else {
        show(frame);
        render(<OptionalCostModal />);
        expect(button(decline)).toBeTruthy();
      }
    }
  });

  const alt = "view.question.alternative";
  const pending = "wait.data.pending_cast";
  const hostile: [string, unknown][] = [
    ["wait.data.player", 256], ["view", undefined], ["view.question.otherwise", undefined], ["view.question.otherwise.type", "Unknown"],
    ["view.question.otherwise.amount", 3], ["view.question.extra", true], ["view.question.caster", { type: "Player", id: 1 }],
    ["view.question.caster.id", 0], ["view.question.caster.type", "Opponent"], ["view.source.name", " "],
    ["view.source.object_id", 900], ["view.source.object_id", 0], ["view.source", null],
    ["view.default_answer", undefined], ["view.default_answer", { type: "Accept" }],
    ["view.rules_text", {}], ["view.done_steps", [{}]], ["view.later_steps", [{}]], ["view.trigger_events", [{}]],
    ["view.outcomes", undefined], ["view.outcomes.0.tone", "safe"], ["view.outcomes.0.remembered_label", {}],
    ["view.outcomes.1.remembered_label", undefined], ["view.outcomes.0.answer.type", "Decline"],
    ["view.outcomes.1.label.type", "Accept"], ["view.outcomes.0.answer.extra", 1], ["view.outcomes.1.label.extra", 1],
    ["wait.data.origin", "Gift"], ["wait.data.gift_kind", { type: "Card" }], ["wait.data.times_kicked", 1],
    [pending + ".activation_ability_index", 0], [pending + ".activation_cost", { type: "Tap" }],
    ["wait.data.cost.data.1.type", "Tap"], [alt + ".life", undefined], [alt + ".life", 0],
    [alt, undefined], [alt, { type: "Other" }], [alt + ".type", "Unknown"], [alt + ".extra", true], [alt + ".color", "Colorless"], [alt + ".count", 3],
  ];
  it.each(hostile)("rejects %s = %j", (path, value) => {
    const frame = capturedDeclaration("Force");
    const keys = path.split(".");
    const key = keys.pop()!;
    const object = keys.reduce<object>((o, k) => Reflect.get(o, k), frame);
    if (value === undefined) Reflect.deleteProperty(object, key);
    else Reflect.set(object, key, value);
    fallback(frame, frame.view?.interaction_id);
  });

  it("checks row count, answer order and exact tag payloads", () => {
    for (const edit of ["rows", "short", "extra", "answers", "duplicate"]) {
      const frame = capturedDeclaration("Force");
      const { cost } = frame.wait.data;
      if (cost.type !== "Choice") throw new Error("expected choice");
      const rows = frame.view!.outcomes;
      switch (edit) {
        case "rows": cost.data.push({ type: "Tap" }); break;
        case "short": rows.pop(); break;
        case "extra": rows.push(rows[0]); break;
        case "answers": rows.reverse(); break;
        case "duplicate": rows[1] = rows[0]; break;
      }
      fallback(frame, frame.view?.interaction_id);
    }
    for (const key of ["CastTwo", "CastGrant", "CastWaiver", "CastLife"] as const) {
      const frame = capturedDeclaration(key);
      const q = frame.view!.question;
      if (q.type !== "ChooseCastingCost" || !q.alternative) throw new Error("expected election");
      Object.assign(q.alternative, { extra: 0 });
      fallback(frame, frame.view?.interaction_id);
    }
  });

  it.each([
    [1, ["Black"], "Use the 1 B cost"],
    [2, ["Blue", "Blue"], "Use the 2 U U cost"],
  ] as const)("uses the question’s mana even when the raw rows differ (%i generic)", (generic, shards, label) => {
    const frame = capturedDeclaration("CastGrant");
    const q = frame.view!.question;
    const { cost } = frame.wait.data;
    if (q.type !== "ChooseCastingCost" || !q.alternative || cost.type !== "Choice") throw new Error("expected election");
    const price = { type: "Cost", generic, shards };
    Object.assign(q.alternative, { cost: price });
    cost.data[1].cost = { type: "Cost", generic: 99, shards: [] };
    show(frame);
    render(<OptionalCostModal />);
    expect(button(label)).toBeTruthy();
    expect(button(decline)).toBeTruthy();
    expect(screen.queryByAltText("99")).toBeNull();
  });

  it("requires explicit nullable life", () => {
    const two = capturedDeclaration("CastTwo");
    if (two.view?.question.type !== "ChooseCastingCost" || !two.view.question.alternative) throw new Error("expected election");
    Reflect.deleteProperty(two.view.question.alternative, "life");
    fallback(two, two.view.interaction_id);
  });

  it("rejects invalid quantities and unsupported mana", () => {
    for (const key of ["CastLife", "CastEnergy", "CastEvidence"] as const) for (const amount of [-1, 0, 1.5, 2 ** 31, "1"]) {
      const frame = capturedDeclaration(key);
      const q = frame.view!.question;
      if (q.type !== "ChooseCastingCost" || !q.alternative) throw new Error("expected election");
      Object.assign(q.alternative, { amount });
      fallback(frame, frame.view?.interaction_id);
    }
    for (const generic of [-1, 1.5, 2 ** 32]) {
      const frame = capturedDeclaration("CastGrant");
      const q = frame.view!.question;
      if (q.type !== "ChooseCastingCost" || q.alternative?.type !== "Mana") throw new Error("expected mana");
      Object.assign(q.alternative.cost, { generic });
      fallback(frame, frame.view?.interaction_id);
    }
    for (const shards of [["X"], ["Purple"], ["White", "X"]]) {
      const frame = capturedDeclaration("CastGrant");
      const q = frame.view!.question;
      if (q.type !== "ChooseCastingCost" || !q.alternative) throw new Error("expected election");
      const price = { type: "Cost", shards, generic: 0 };
      Object.assign(q.alternative, { cost: price });
      fallback(frame, frame.view?.interaction_id);
    }
  });

  const copy = {
    en: [
      "How will you cast %s?", "How will Jordan cast Force of Will?",
      "Pay 1 life and exile a blue card from your hand", "Pay 1 life and exile a blue card from Jordan’s hand",
      "Exile two blue cards from your hand", "Pay 4 life", "Use the {0} cost",
      "Cast without paying its mana cost", "Use the alternative cost", "Use the mana cost", "Decline this cost",
    ],
    de: [
      "Wie möchtest du %s wirken?", "Wie wird Jordan Force of Will wirken?",
      "1 Lebenspunkt bezahlen und eine blaue Karte aus deiner Hand ins Exil schicken",
      "1 Lebenspunkt bezahlen und eine blaue Karte aus der Hand von Jordan ins Exil schicken",
      "Zwei blaue Karten aus deiner Hand ins Exil schicken", "4 Lebenspunkte bezahlen", "Kosten von {0} verwenden",
      "Wirken, ohne die Manakosten zu bezahlen", "Alternative Kosten verwenden", "Manakosten verwenden", "Diese Kosten ablehnen",
    ],
    es: [
      "¿Cómo lanzarás %s?", "¿Cómo lanzará Jordan Force of Will?",
      "Pagar 1 vida y exiliar una carta azul de tu mano", "Pagar 1 vida y exiliar una carta azul de la mano de Jordan",
      "Exiliar dos cartas azules de tu mano", "Pagar 4 vidas", "Usar el coste de {0}",
      "Lanzar sin pagar su coste de maná", "Usar el coste alternativo", "Usar el coste de maná", "Rechazar este coste",
    ],
    fr: [
      "Comment allez-vous lancer %s ?", "Comment faire lancer Force of Will à Jordan ?",
      "Payer 1 point de vie et exiler une carte bleue de votre main", "Payer 1 point de vie et exiler une carte bleue de la main de Jordan",
      "Exiler deux cartes bleues de votre main", "Payer 4 points de vie", "Utiliser le coût de {0}",
      "Lancer sans payer son coût de mana", "Utiliser le coût alternatif", "Utiliser le coût de mana", "Refuser ce coût",
    ],
    it: [
      "Come lancerai %s?", "Come lancerà Force of Will il giocatore Jordan?",
      "Paga 1 punto vita ed esilia una carta blu dalla tua mano", "Paga 1 punto vita ed esilia una carta blu dalla mano di Jordan",
      "Esilia due carte blu dalla tua mano", "Paga 4 punti vita", "Usa il costo di {0}",
      "Lancia senza pagare il suo costo di mana", "Usa il costo alternativo", "Usa il costo di mana", "Rifiuta questo costo",
    ],
    ja: [
      "%sをどう唱えますか？", "JordanはForce of Willをどう唱えますか？",
      "ライフを1点支払い、あなたの手札から青のカード１枚を追放する", "ライフを1点支払い、Jordanの手札から青のカード１枚を追放する",
      "あなたの手札から青のカード２枚を追放する", "ライフを4点支払う", "{0}のコストを使う",
      "マナ・コストを支払わずに唱える", "代替コストを使う", "マナ・コストを使う", "このコストを選ばない",
    ],
    pl: [
      "Jak rzucisz czar %s?", "Jak Jordan rzuci czar Force of Will?",
      "Zapłać 1 punkt życia i wygnaj niebieską kartę ze swojej ręki", "Zapłać 1 punkt życia i wygnaj niebieską kartę z ręki gracza Jordan",
      "Wygnaj dwie niebieskie karty ze swojej ręki", "Zapłać 4 punkty życia", "Użyj kosztu {0}",
      "Rzuć bez płacenia kosztu many", "Użyj kosztu alternatywnego", "Użyj kosztu many", "Odrzuć ten koszt",
    ],
    pt: [
      "Como você vai conjurar %s?", "Como Jordan vai conjurar Force of Will?",
      "Pagar 1 ponto de vida e exilar um card azul de sua mão", "Pagar 1 ponto de vida e exilar um card azul da mão de Jordan",
      "Exilar dois cards azuis de sua mão", "Pagar 4 pontos de vida", "Usar o custo de {0}",
      "Conjurar sem pagar o custo de mana", "Usar o custo alternativo", "Usar o custo de mana", "Recusar este custo",
    ],
    zh: [
      "你要如何施放%s？", "Jordan要如何施放Force of Will？",
      "支付1点生命并从你的手牌中放逐一张蓝色牌", "支付1点生命并从Jordan的手牌中放逐一张蓝色牌",
      "从你的手牌中放逐两张蓝色牌", "支付4点生命", "使用{0}费用",
      "不支付法术力费用施放", "使用替代性费用", "使用法术力费用", "拒绝此费用",
    ],
  } as const;

  const exileLabels = {
    en: {
      CastMantra: "Exile a white card from your hand",
      CastSunscour: "Exile two white cards from your hand",
      CastUnmask: "Exile a black card from your hand",
      CastSpike: "Exile two black cards from your hand",
      CastRowan: "Pay 1 life and exile a red card from your hand",
      CastFury: "Exile two red cards from your hand",
      CastDryad: "Exile a green card from your hand",
      CastRider: "Exile two green cards from your hand",
    },
    de: {
      CastMantra: "Eine weiße Karte aus deiner Hand ins Exil schicken",
      CastSunscour: "Zwei weiße Karten aus deiner Hand ins Exil schicken",
      CastUnmask: "Eine schwarze Karte aus deiner Hand ins Exil schicken",
      CastSpike: "Zwei schwarze Karten aus deiner Hand ins Exil schicken",
      CastRowan: "1 Lebenspunkt bezahlen und eine rote Karte aus deiner Hand ins Exil schicken",
      CastFury: "Zwei rote Karten aus deiner Hand ins Exil schicken",
      CastDryad: "Eine grüne Karte aus deiner Hand ins Exil schicken",
      CastRider: "Zwei grüne Karten aus deiner Hand ins Exil schicken",
    },
    es: {
      CastMantra: "Exiliar una carta blanca de tu mano",
      CastSunscour: "Exiliar dos cartas blancas de tu mano",
      CastUnmask: "Exiliar una carta negra de tu mano",
      CastSpike: "Exiliar dos cartas negras de tu mano",
      CastRowan: "Pagar 1 vida y exiliar una carta roja de tu mano",
      CastFury: "Exiliar dos cartas rojas de tu mano",
      CastDryad: "Exiliar una carta verde de tu mano",
      CastRider: "Exiliar dos cartas verdes de tu mano",
    },
    fr: {
      CastMantra: "Exiler une carte blanche de votre main",
      CastSunscour: "Exiler deux cartes blanches de votre main",
      CastUnmask: "Exiler une carte noire de votre main",
      CastSpike: "Exiler deux cartes noires de votre main",
      CastRowan: "Payer 1 point de vie et exiler une carte rouge de votre main",
      CastFury: "Exiler deux cartes rouges de votre main",
      CastDryad: "Exiler une carte verte de votre main",
      CastRider: "Exiler deux cartes vertes de votre main",
    },
    it: {
      CastMantra: "Esilia una carta bianca dalla tua mano",
      CastSunscour: "Esilia due carte bianche dalla tua mano",
      CastUnmask: "Esilia una carta nera dalla tua mano",
      CastSpike: "Esilia due carte nere dalla tua mano",
      CastRowan: "Paga 1 punto vita ed esilia una carta rossa dalla tua mano",
      CastFury: "Esilia due carte rosse dalla tua mano",
      CastDryad: "Esilia una carta verde dalla tua mano",
      CastRider: "Esilia due carte verdi dalla tua mano",
    },
    ja: {
      CastMantra: "あなたの手札から白のカード１枚を追放する",
      CastSunscour: "あなたの手札から白のカード２枚を追放する",
      CastUnmask: "あなたの手札から黒のカード１枚を追放する",
      CastSpike: "あなたの手札から黒のカード２枚を追放する",
      CastRowan: "ライフを1点支払い、あなたの手札から赤のカード１枚を追放する",
      CastFury: "あなたの手札から赤のカード２枚を追放する",
      CastDryad: "あなたの手札から緑のカード１枚を追放する",
      CastRider: "あなたの手札から緑のカード２枚を追放する",
    },
    pl: {
      CastMantra: "Wygnaj białą kartę ze swojej ręki",
      CastSunscour: "Wygnaj dwie białe karty ze swojej ręki",
      CastUnmask: "Wygnaj czarną kartę ze swojej ręki",
      CastSpike: "Wygnaj dwie czarne karty ze swojej ręki",
      CastRowan: "Zapłać 1 punkt życia i wygnaj czerwoną kartę ze swojej ręki",
      CastFury: "Wygnaj dwie czerwone karty ze swojej ręki",
      CastDryad: "Wygnaj zieloną kartę ze swojej ręki",
      CastRider: "Wygnaj dwie zielone karty ze swojej ręki",
    },
    pt: {
      CastMantra: "Exilar um card branco de sua mão",
      CastSunscour: "Exilar dois cards brancos de sua mão",
      CastUnmask: "Exilar um card preto de sua mão",
      CastSpike: "Exilar dois cards pretos de sua mão",
      CastRowan: "Pagar 1 ponto de vida e exilar um card vermelho de sua mão",
      CastFury: "Exilar dois cards vermelhos de sua mão",
      CastDryad: "Exilar um card verde de sua mão",
      CastRider: "Exilar dois cards verdes de sua mão",
    },
    zh: {
      CastMantra: "从你的手牌中放逐一张白色牌",
      CastSunscour: "从你的手牌中放逐两张白色牌",
      CastUnmask: "从你的手牌中放逐一张黑色牌",
      CastSpike: "从你的手牌中放逐两张黑色牌",
      CastRowan: "支付1点生命并从你的手牌中放逐一张红色牌",
      CastFury: "从你的手牌中放逐两张红色牌",
      CastDryad: "从你的手牌中放逐一张绿色牌",
      CastRider: "从你的手牌中放逐两张绿色牌",
    },
  } as const;

  const grantedLabels = {
    en: ["Use the {W}{U}{B}{R}{G} cost", "Pay 8 energy", "Collect evidence 10"],
    de: ["Kosten von {W}{U}{B}{R}{G} verwenden", "8 Energie bezahlen", "Beweise sammeln 10"],
    es: ["Usar el coste de {W}{U}{B}{R}{G}", "Pagar 8 de energía", "Reunir pruebas 10"],
    fr: ["Utiliser le coût de {W}{U}{B}{R}{G}", "Payer 8 énergie", "Rassembler des preuves 10"],
    it: ["Usa il costo di {W}{U}{B}{R}{G}", "Paga 8 energia", "Raccogli prove 10"],
    ja: ["{W}{U}{B}{R}{G}のコストを使う", "エネルギーを8点支払う", "証拠収集10を行う"],
    pl: ["Użyj kosztu {W}{U}{B}{R}{G}", "Zapłać 8 energii", "Zbierz dowody 10"],
    pt: ["Usar o custo de {W}{U}{B}{R}{G}", "Pagar 8 de energia", "Coletar evidências 10"],
    zh: ["使用{W}{U}{B}{R}{G}费用", "支付8点能量", "搜证10"],
  } as const;

  function words(element: HTMLElement) {
    const clone = element.cloneNode(true) as HTMLElement;
    clone.querySelectorAll("img").forEach(img => img.replaceWith(`{${img.alt}}`));
    return clone.textContent;
  }

  it.each(SUPPORTED_LNGS)("renders complete titles and choices in %s", async (lng) => {
    const local = i18n.cloneInstance({ lng, fallbackLng: false });
    await local.changeLanguage(lng);
    const [title, delegated, force, hand, two, life, base, waive, other, mana, skip] = copy[lng];
    const { playerNames } = useMultiplayerStore.getState();
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Jordan"]]) });
    try {
      for (const [key, spell, yes] of [
        ["CastFirst", "Force of Will", force],
        ["CastDelegated", "Force of Will", hand],
        ["CastGrant", "Force of Will", base],
        ["CastLife", "Snuff Out", life],
        ["CastTwo", "Commandeer", two],
        ["CastMantra", "Reverent Mantra", exileLabels[lng].CastMantra],
        ["CastSunscour", "Sunscour", exileLabels[lng].CastSunscour],
        ["CastUnmask", "Unmask", exileLabels[lng].CastUnmask],
        ["CastSpike", "Soul Spike", exileLabels[lng].CastSpike],
        ["CastRowan", "Force of Rowan", exileLabels[lng].CastRowan],
        ["CastFury", "Fury of the Horde", exileLabels[lng].CastFury],
        ["CastDryad", "Vine Dryad", exileLabels[lng].CastDryad],
        ["CastRider", "Allosaurus Rider", exileLabels[lng].CastRider],
        ["CastSuns", "Grizzly Bears", grantedLabels[lng][0]],
        ["CastEnergy", "Grizzly Bears", grantedLabels[lng][1]],
        ["CastEvidence", "Grizzly Bears", grantedLabels[lng][2]],
        ["CastWaiver", "Fierce Guardianship", waive],
        ["CastOther", "Fireblast", other],
      ] as const) {
        show(capturedDeclaration(key));
        render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
        expect(words(screen.getByRole("heading", { level: 2 }))).toBe(key === "CastDelegated" ? delegated : title.replace("%s", spell));
        expect(screen.getAllByRole("button").map(words)).toEqual([yes, key === "CastFirst" ? skip : mana]);
        cleanup();
      }
    } finally {
      useMultiplayerStore.setState({ playerNames });
    }
  });
});
