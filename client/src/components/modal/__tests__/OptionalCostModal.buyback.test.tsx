import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { I18nextProvider } from "react-i18next";
import { capturedBuyback } from "../../../adapter/__tests__/buybackFixture";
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

function publish({ wait, view }: ReturnType<typeof capturedBuyback>, opportunity?: string, identity = "wait.1") {
  act(() => useGameStore.setState({
    waitingFor: wait,
    gameState: { objects: {}, derived: { choice_presentation: view, waiting_for_identity: identity } } as never,
    viewerInteraction: opportunity ? { opportunities: [{ interactionId: opportunity }] } as never : null,
  }));
}
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const payload = (index: number) => ({ type: "DecideOptionalCost", data: { index } });

const yes = "Pay buyback";
const no = "Continue without buyback";
function mount(frame = capturedBuyback(), opportunity = frame.view?.interaction_id as string | undefined) {
  publish(frame, opportunity);
  return render(<OptionalCostModal />);
}
function noInspection() {
  expect(imageRequest).not.toHaveBeenCalled();
  expect(inspectHoverProps).not.toHaveBeenCalled();
}
function startValid(name: "Capsize" | "MindGames" = "Capsize") {
  const valid = capturedBuyback(name);
  mount(valid);
  const previous = button(yes);
  fireEvent.click(previous);
  expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
  previous.focus();
  vi.clearAllMocks();
  return previous;
}
function fallback(frame: ReturnType<typeof capturedBuyback>, opportunity: string, name: "Capsize" | "MindGames" = "Capsize") {
  for (const [label, action] of [[/^Pay /, payload(0)], ["Skip", payload(1)], ["Close", { type: "CancelCast" }]] as const) {
    startValid(name);
    publish(frame, opportunity);
    expect(screen.queryByText(yes)).toBeNull();
    for (const shard of name === "Capsize" ? ["3"] : ["2", "U"]) {
      expect(screen.getAllByAltText(shard).length).toBeGreaterThan(0);
    }
    noInspection();
    fireEvent.click(button(label));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(action);
    dispatch.mockClear();
    cleanup();
  }
}

it.each(["Capsize", "Citadel", "MindGames", "Controlled", "Unbound"] as const)("maps either answer order for %s", (name) => {
  for (const reverse of [true, false]) for (const index of [0, 1]) {
    const frame = capturedBuyback(name);
    if (reverse) frame.view!.outcomes.reverse();
    mount(frame);
    const rows = screen.getAllByRole("button").filter((b) => b.textContent === yes || b.textContent === no);
    expect(rows.map((b) => b.textContent)).toEqual(reverse ? [no, yes] : [yes, no]);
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
  for (const name of ["Capsize", "Citadel"] as const) {
    mount(capturedBuyback(name));
    if (how === "close") fireEvent.click(button("Close"));
    else if (how === "Escape") fireEvent.keyDown(window, { key: how });
    else fireEvent.click(document.querySelector("[data-card-preview-dock]")!.firstElementChild!);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
    dispatch.mockClear();
    cleanup();
  }
});

it.each(["absent", "wrong", "missing", "extra", "duplicate", "null", "answer", "label", "tone", "default", "remember"])(
  "rejects invalid envelope %s", (defect) => {
    const frame = capturedBuyback();
    const view = frame.view!;
    const [first, second] = view.outcomes;
    switch (defect) {
      case "absent": frame.view = undefined; break;
      case "wrong": view.question = { type: "DrawCards", player: { type: "You" }, count: 1 }; break;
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

const broken = [undefined, { type: "NoCost" }, ...[
  { generic: 3 }, { shards: [] },
  ...[-1, 0.5, 2 ** 32, "3"].map((generic) => ({ generic, shards: [] })),
  ...[["X", "Bogus"], ["Bogus"], [null], {}, 7].map((shards) => ({ generic: 3, shards })),
].map((fields) => ({ type: "Cost", ...fields }))];

it.each([
  ...broken, { type: "Cost", generic: 3, shards: ["X"] }, { type: "Cost", generic: 4, shards: [] },
])("falls back on question price %j", (cost) => {
  for (const name of ["Capsize", "MindGames"] as const) {
    const frame = capturedBuyback(name);
    frame.view!.question = { type: "PayBuyback", cost } as never;
    fallback(frame, frame.view!.interaction_id!, name);
  }
});

it.each([
  ["Replicate", /^Cast without paying/],
  ["Other", "Skip"],
] as const)("keeps legacy %s answers for {X}{R} even with a matching buyback question", (origin, decline) => {
  const frame = capturedBuyback();
  const offer = frame.wait.data.cost;
  if (offer.type !== "Optional") throw Error();
  const cost: ManaCost = { type: "Cost", generic: 0, shards: ["X", "Red"] };
  frame.wait.data.origin = origin;
  offer.data.repeatable = origin === "Replicate";
  offer.data.cost.cost = cost;
  frame.view!.question = { type: "PayBuyback", cost };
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
  const frame = capturedBuyback();
  const offer = frame.wait.data.cost;
  if (offer.type !== "Optional") throw Error();
  if (cost === "data") offer.data = undefined as never;
  else if (cost === "operand") offer.data.cost = undefined as never;
  else offer.data.cost.cost = cost;
  for (const mode of ["valid", "matched", "absent"]) {
    if (mode === "matched") frame.view!.question = { type: "PayBuyback", cost } as never;
    if (mode === "absent") frame.view = undefined;
    const previous = startValid();
    const valid = capturedBuyback();
    publish(structuredClone(frame), valid.view!.interaction_id);
    expect(previous).not.toBeInTheDocument();
    expect(screen.getAllByRole("button")).toEqual([button("Close")]);
    expect(screen.queryAllByRole("img")).toHaveLength(0);
    expect(document.body.textContent).not.toMatch(/buyback|Pay |Skip|\{0\}/i);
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
});

it.each(["Price", "Gift", "Repeat", "Printed", "Variable", "Withheld"] as const)("preserves legacy %s options", (name) => {
  const frame = capturedBuyback(name);
  expect(frame.view).toBeUndefined();
  const options = () => screen.getAllByRole("button").filter((b) => b !== screen.queryByRole("button", { name: "Close" }));
  mount(frame);
  const labels = options().map((b) => b.innerHTML);
  expect(labels).toHaveLength(2);
  if (name === "Price") expect(screen.getAllByAltText("0").length).toBeGreaterThan(0);
  if (name === "Variable") expect(screen.getAllByAltText("X").length).toBeGreaterThan(0);
  if (name === "Gift") expect(button(/treasure/i)).toBeTruthy();
  cleanup();
  for (const view of [undefined, capturedBuyback().view]) for (const index of [0, 1]) {
    mount({ ...frame, view });
    expect(options().map((b) => b.innerHTML)).toEqual(labels);
    expect(Boolean(screen.queryByRole("button", { name: "Close" }))).toBe(name !== "Price");
    fireEvent.click(options()[index]);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    dispatch.mockClear();
    cleanup();
  }
});

it.each(["origin", "count", "repeat", "ordinal", "life", "price"])("keeps the changed wait authoritative for %s", (change) => {
  const frame = capturedBuyback();
  const data = frame.wait.data;
  if (data.cost.type !== "Optional") throw Error();
  switch (change) {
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

it.each([null, { name: "Capsize", object_id: null }])("drops inspection when source becomes %j", (source) => {
  const frame = capturedBuyback();
  mount(frame);
  expect(screen.getByText("Capsize")).toBeTruthy();
  expect(imageRequest).toHaveBeenCalledWith("Capsize", expect.objectContaining({ size: "normal" }));
  expect(inspectHoverProps).toHaveBeenCalledWith(frame.wait.data.pending_cast.object_id);
  vi.clearAllMocks();
  frame.view!.source = source;
  publish(structuredClone(frame));
  expect(button(yes)).toBeTruthy();
  expect(document.body.innerHTML).not.toContain("Capsize");
  noInspection();
});

it.each([{}, "", "  ", 0, 1.5, 2 ** 53, 92])("rejects invalid source %j", (field) => {
  const frame = capturedBuyback();
  if (typeof field === "number") frame.view!.source!.object_id = field;
  else frame.view!.source!.name = field as string;
  fallback(frame, frame.view!.interaction_id!);
});

const invalidOccurrences: unknown[] = [
  undefined, null, "", " ", false, 0, {}, { toString: null }, [], "stale", "x".repeat(257),
];

it.for(invalidOccurrences)("rejects unmatched occurrence %j", (field) => {
  const frame = capturedBuyback();
  const opportunity = frame.view!.interaction_id!;
  if (field === "stale") fallback(frame, "new-opportunity");
  frame.view!.interaction_id = field as never;
  fallback(frame, opportunity);
  frame.view!.interaction_id = opportunity;
  mount(frame);
  expect(button(yes)).toBeTruthy();
});

it.each(["Enter", " "])("suppresses held %j across occurrences", (key) => {
  for (const [index, label] of [yes, no].entries()) {
    const frame = capturedBuyback();
    mount(frame);
    const row = button(label);
    row.focus();
    expect(fireEvent.keyDown(row, { key, repeat: true })).toBe(false);
    publish(structuredClone(frame), frame.view!.interaction_id);
    expect(row).toHaveFocus();
    frame.view!.interaction_id = "new" as ChoicePresentation["interaction_id"];
    publish(structuredClone(frame), "new");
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

it.each(["Unbound", "Capsize"] as const)("uses the highest available identity for %s", (name) => {
  const frame = capturedBuyback(name);
  publish(frame);
  render(<OptionalCostModal />);
  const row = button(no);
  row.focus();
  publish(structuredClone(frame));
  expect(row).toHaveFocus();
  publish(structuredClone(frame), undefined, "changed");
  expect(button(no) === row).toBe(name === "Capsize");
});

it.each(SUPPORTED_LNGS)("renders both declarations in %s", async (lng) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  const t = local.getFixedT(lng, "game", "optionalCost.buyback");
  for (const name of ["Capsize", "MindGames"] as const) {
    publish(capturedBuyback(name));
    render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
    expect(button(t("pay"))).toBeTruthy();
    expect(button(t("without"))).toBeTruthy();
    expect(screen.getByText(t("question", { cost: "" }).replace(/\s+/g, " ").trim())).toBeTruthy();
    if (lng === "en") expect(t("question", { cost: "{3}" })).toBe("Pay buyback {3}?");
    for (const shard of name === "Capsize" ? ["3"] : ["2", "U"]) expect(screen.getByAltText(shard)).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/optionalCost|[{}]/);
    cleanup();
  }
});
