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
    } else if (["Bargain", "Casualty", "Teamwork", "Conspire"].includes(name)) expect(frame.view).toBeDefined();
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
