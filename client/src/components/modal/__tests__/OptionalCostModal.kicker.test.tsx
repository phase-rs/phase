import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { I18nextProvider } from "react-i18next";
import { capturedKicker, kickerFrame } from "../../../adapter/__tests__/kickerFixture";
import type { ChoicePresentation, KickerFamily, ManaCost } from "../../../adapter/types";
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

function publish({ wait, view }: ReturnType<typeof kickerFrame>, opportunity?: string, identity = "wait.1") {
  act(() => useGameStore.setState({
    waitingFor: wait,
    gameState: { objects: {}, derived: { choice_presentation: view, waiting_for_identity: identity } } as never,
    viewerInteraction: opportunity ? { opportunities: [{ interactionId: opportunity }] } as never : null,
  }));
}
const mana = (shard: string): ManaCost => ({ type: "Cost", generic: 0, shards: [shard] });
const black = mana("Black");
const red = mana("Red");
const repeat = (declared: number, next_total: number): KickerFamily => ({ type: "Repeatable", declared, next_total });
const retained = (): KickerFamily => ({ type: "Independent", position: "Second", retained: black });
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const payload = (index: number) => ({ type: "DecideOptionalCost", data: { index } });

it.each([0, 1])("reversed answers still dispatch index %i", (index) => {
  for (const frame of [capturedKicker("Burst"), capturedKicker("Kavu"), capturedKicker("Archangel")]) {
    frame.view.outcomes.reverse();
    publish(frame);
    render(<OptionalCostModal />);
    const buttons = screen.getAllByRole("button").filter((b) => /Kick|Continue|Choose|Keep/.test(b.textContent ?? ""));
    expect(buttons).toHaveLength(2);
    fireEvent.click(buttons[1 - index]);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    dispatch.mockClear();
    cleanup();
  }
});

it.each(["Enter", " "])("held keys across refresh %j", (key) => {
  for (const frame of [capturedKicker("Burst"), capturedKicker("Kavu"), capturedKicker("ChaliceOnce")]) {
    publish(frame);
    render(<OptionalCostModal />);
    const rows = [button(/^Kick/), button(/Continue|Stop/)];
    expect(screen.queryByRole("checkbox")).toBeNull();
    rows.forEach((row, index) => {
      expect(row).not.toHaveFocus();
      row.focus();
      expect(fireEvent.keyDown(row, { key, repeat: true })).toBe(false);
      publish(structuredClone(frame));
      expect(row).toHaveFocus();
      fireEvent.keyUp(row, { key: "a" });
      fireEvent.click(row, { detail: 0 });
      expect(dispatch).not.toHaveBeenCalled();
      expect(fireEvent.keyUp(row, { key })).toBe(false);
      fireEvent.keyDown(row, { key });
      fireEvent.keyUp(row, { key });
      fireEvent.click(row, { detail: 0 });
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      dispatch.mockClear();
    });
    cleanup();
  }
});

it.each(["presentation", "opportunity", "waiting"])("resets only at a new %s occurrence", (kind) => {
  const refresh = (id: string, lower = "unchanged", includeOpportunity = false) => {
    const frame = kickerFrame(repeat(0, 1));
    frame.view.interaction_id = kind === "presentation" ? id as ChoicePresentation["interaction_id"] : undefined;
    publish(frame, kind === "opportunity" || includeOpportunity ? id : undefined, kind === "waiting" ? id : lower);
  };
  refresh("one");
  render(<OptionalCostModal />);
  const old = button("Continue without kicking");
  old.focus();
  if (kind !== "waiting") {
    refresh("one", "changed");
    expect(old).toHaveFocus();
    if (kind === "presentation") {
      refresh("one", "changed", true);
      expect(old).toHaveFocus();
      refresh("one", "changed");
      expect(old).toHaveFocus();
    }
  }
  refresh("two", kind === "waiting" ? "unchanged" : "changed");
  expect(button("Continue without kicking")).not.toBe(old);
  expect(button("Continue without kicking")).not.toHaveFocus();
});

it.each(["close", "backdrop", "Escape"])("only cancels via %s", (how) => {
  for (const frame of [capturedKicker("Burst"), capturedKicker("Kavu"), capturedKicker("ChaliceTwice"), capturedKicker("Cascade")]) {
    publish(frame);
    render(<OptionalCostModal />);
    if (how === "close") fireEvent.click(button("Close"));
    else if (how === "Escape") fireEvent.keyDown(window, { key: how });
    else fireEvent.click(document.querySelector("[data-card-preview-dock]")!.firstElementChild!);
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
    dispatch.mockClear();
    cleanup();
  }
});

it.each(["Beckoning", "Delegated"] as const)("submits both answers from the captured %s prompt", (name) => {
  for (const index of [0, 1]) {
    publish(capturedKicker(name));
    render(<OptionalCostModal />);
    fireEvent.click(button(index ? "Continue without kicking" : "Kick this spell"));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    dispatch.mockClear();
    cleanup();
  }
});

it("displays the engine's declaration and next total independently of legacy fields", () => {
  const frame = kickerFrame(repeat(2, 7));
  frame.wait.data.times_kicked = 0;
  if (frame.wait.data.cost.type === "Kicker") frame.wait.data.cost.data.repeatable = false;
  publish(frame);
  render(<OptionalCostModal />);
  expect(button("Kick once more (7 total)")).toBeTruthy();
  expect(button("Stop at 2")).toBeTruthy();
});

it("falls back when the repeatable declaration count is malformed", () => {
  const frame = kickerFrame(repeat(1.5, 2));
  frame.wait.data.times_kicked = 1;
  publish(frame);
  render(<OptionalCostModal />);
  fireEvent.click(button(/finish casting/i));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
});

it("requests art and registers inspection for the visible kicker source", () => {
  const frame = capturedKicker("Kavu");
  publish(frame);
  render(<OptionalCostModal />);
  expect(button("Kick this spell")).toBeTruthy();
  expect(screen.getByText("Pouncing Kavu")).toBeTruthy();
  expect(imageRequest).toHaveBeenCalledWith("Pouncing Kavu", expect.objectContaining({ size: "normal" }));
  expect(inspectHoverProps).toHaveBeenCalledWith(frame.wait.data.pending_cast.object_id);
});

it.each([null, { name: "Disclosed", object_id: null }])(
  "neither requests art nor registers inspection for source %j", (source) => {
    const frame = capturedKicker("Kavu");
    frame.view.source = source;
    publish(frame);
    render(<OptionalCostModal />);
    expect(button("Kick this spell")).toBeTruthy();
    expect(document.body.innerHTML).not.toContain("Pouncing Kavu");
    if (source) expect(screen.getByText(source.name)).toBeTruthy();
    expect(imageRequest).not.toHaveBeenCalled();
    expect(inspectHoverProps).not.toHaveBeenCalled();
  },
);

it.each([{ name: {} }, { name: 42 }])("keeps legacy answers and cancellation for source %j", ({ name }) => {
  const frame = capturedKicker("Kavu");
  frame.view.source = { object_id: frame.wait.data.pending_cast.object_id, name: name as never };
  publish(frame);
  for (const [label, action] of [
    [/kick it/i, payload(0)],
    [/cast without kicking/i, payload(1)],
    ["Close", { type: "CancelCast" }],
  ] as const) {
    const modal = render(<OptionalCostModal />);
    fireEvent.click(button(label));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(action);
    dispatch.mockClear();
    modal.unmount();
  }
});

it.each([
  { shards: [] },
  { generic: -1, shards: [] },
  { generic: 0.5, shards: [] },
  { generic: 2 ** 32, shards: [] },
  { generic: 0 },
  { generic: 0, shards: [null] },
  { generic: 0, shards: ["Unknown"] },
  { generic: 0, shards: ["X"] },
])("falls back even when all retained costs agree on malformed %j", (fields) => {
  const invalid = { type: "Cost", ...fields } as ManaCost;
  publish(kickerFrame({ type: "Independent", position: "Second", retained: invalid }, red));
  render(<OptionalCostModal />);
  fireEvent.click(button(/finish casting/i));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
});

it("falls back when the current price and the offer both omit generic", () => {
  publish(kickerFrame({ type: "Single" }, { type: "Cost", shards: [] } as never));
  render(<OptionalCostModal />);
  fireEvent.click(button(/pay kicker .*kick it/i));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
});

it.each(["safe", "discards", undefined] as const)("rejects a %s kicker tone on either answer", (tone) => {
  for (const index of [0, 1]) {
    const frame = capturedKicker("Burst");
    frame.view.outcomes[index].tone = tone as never;
    publish(frame);
    render(<OptionalCostModal />);
    fireEvent.click(button(/kick it/i));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
    dispatch.mockClear();
    cleanup();
  }
});

it.each(["absent", "draw", "unknown", "cost", "family", "missing", "source id", "owner", "answer", "malformed", "duplicate", "extra", "swapped", "stale"])(
  "keeps indexed legacy buttons on %s presentation", (bad) => {
    const frame = capturedKicker("Burst");
    const { view } = frame;
    const [yes, no] = view.outcomes;
    switch (bad) {
      case "absent": frame.view = undefined as never; break;
      case "draw": view.question = { type: "DrawCards", player: { type: "You" }, count: 1 }; break;
      case "unknown": if (view.question.type === "PayKicker") view.question.family = { type: "Unknown" } as never; break;
      case "cost": if (view.question.type === "PayKicker") view.question.cost = red; break;
      case "family": yes.label = { type: "Kick", family: retained() }; break;
      case "missing": view.outcomes.pop(); break;
      case "source id": view.source = { name: "Pouncing Kavu", object_id: frame.wait.data.pending_cast.object_id + 1 }; break;
      case "owner": frame.wait.data.origin = "Squad"; break;
      case "answer": yes.answer = { type: "Unknown" } as never; break;
      case "malformed": if (view.question.type === "PayKicker") view.question.cost = { type: "Cost", generic: 2 } as never; break;
      case "duplicate": view.outcomes = [yes, yes]; break;
      case "extra": view.outcomes.push(no); break;
      case "swapped": [yes.label, no.label] = [no.label, yes.label]; break;
    }
    publish(frame, bad === "stale" ? "other" : undefined);
    render(<OptionalCostModal />);
    const labels = [/kick it/i, /cast without kicking/i];
    labels.forEach((label, index) => {
      if (index) {
        cleanup();
        render(<OptionalCostModal />);
      }
      fireEvent.click(button(label));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
      dispatch.mockClear();
    });
  },
);

it("leaves mandatory payments and Gift under their original owners", () => {
  const frame = capturedKicker("Kavu");
  frame.wait.data.cost = { type: "Choice", data: [{ type: "Sacrifice" }, { type: "Discard" }] };
  publish(frame);
  render(<OptionalCostModal />);
  expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
  fireEvent.keyDown(window, { key: "Escape" });
  expect(dispatch).not.toHaveBeenCalled();
  fireEvent.click(button(/discard/i));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(1));
  frame.wait.data.cost = { type: "Optional", data: { cost: { type: "Mana", cost: red } } };
  frame.wait.data.origin = "Gift";
  frame.wait.data.gift_kind = { type: "Treasure" };
  publish(structuredClone(frame));
  expect(button(/treasure/i)).toBeTruthy();
  fireEvent.click(button("Close"));
  expect(dispatch).toHaveBeenLastCalledWith({ type: "CancelCast" });
});

it.each(SUPPORTED_LNGS)("localizes every declaration without fallback in %s", async (lng) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  const t = local.getFixedT(lng, "game", "optionalCost.kicker");
  const cases = [
    [kickerFrame(), "kick", "without", ["2", "R"]],
    [kickerFrame({ type: "Single" }, mana("Colorless")), "kick", "without", ["C"]],
    [kickerFrame({ type: "Independent", position: "First", retained: null }, black), "choose", "skip", ["B"]],
    [kickerFrame({ type: "Independent", position: "Second", retained: null }, red), "choose", "skip", ["R"]],
    [kickerFrame(retained(), red), "too", "keep", ["R"]],
    ...[0, 1, 2, 5].map((n) => [kickerFrame(repeat(n, n + 1), mana("WhiteBlue")), n ? "more" : "once", n ? "stop" : "without", ["W/U"]] as const),
  ] as const;
  for (const [frame, accept, decline, shards] of cases) {
    publish(frame);
    render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
    const n = frame.wait.data.times_kicked;
    const title = t(shards[0] === "W/U" ? "multi" : "question", { cost: "" });
    const yes = t(accept, { cost: "", count: n + 1 });
    const no = t(decline, { cost: "", count: n });
    const row = (text: string) => screen.getByText(text.replace(/\s+/g, " ").trim());
    expect(row(title)).toBeTruthy();
    expect(row(no)).toBeTruthy();
    for (const shard of shards) expect(screen.getAllByAltText(shard).length).toBeGreaterThan(0);
    if (decline === "keep") expect(screen.getByAltText("B")).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/optionalCost|[{}]/);
    fireEvent.click(row(yes));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
    dispatch.mockClear();
    cleanup();
  }
});

const names = ["Kick this spell", "Continue without kicking"];
const lines = ["Deal 4 damage if it resolves", "Deal 2 damage if it resolves"];

it.each([false, true])("keeps damage with its answer through refresh (reversed %s)", (reverse) => {
  for (const index of [0, 1]) {
    const frame = capturedKicker("Burst");
    if (reverse) frame.view.outcomes.reverse();
    publish(frame);
    render(<OptionalCostModal />);
    expect(imageRequest).toHaveBeenCalledWith("Burst Lightning", expect.objectContaining({ size: "normal" }));
    expect(inspectHoverProps).toHaveBeenCalledWith(frame.wait.data.pending_cast.object_id);
    for (const visible of [true, false, true]) {
      const next = structuredClone(frame);
      if (!visible) for (const { label } of next.view.outcomes) Reflect.deleteProperty(label, "damage_instruction");
      publish(next);
      names.forEach((name, i) => {
        const row = button(name);
        expect(row).toHaveAccessibleName(name);
        if (visible) {
          expect(row).toHaveAccessibleDescription(lines[i]);
          expect(row).toContainElement(screen.getByText(lines[i]));
        } else {
          expect(row).not.toHaveAccessibleDescription();
          expect(screen.queryByText(lines[i])).toBeNull();
        }
      });
    }
    fireEvent.click(button(names[index]));
    expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(index));
    dispatch.mockClear();
    cleanup();
  }
});

it.each([0, 1])("drops both instructions on malformed partner %i", (index) => {
  for (const bad of [undefined, null, 1, [], {}, { amount: 4, type: "Other" }, { amount: 4, extra: true },
    ...[false, 0, -1, 1.5, "4", 2147483648, 4294967296, Number.MAX_SAFE_INTEGER + 1, NaN, Infinity].map((amount) => ({ amount }))]) {
    const frame = capturedKicker("Burst");
    const { label } = frame.view.outcomes[index];
    if (bad === undefined) Reflect.deleteProperty(label, "damage_instruction");
    else Object.assign(label, { damage_instruction: bad });
    publish(frame);
    render(<OptionalCostModal />);
    expect(screen.queryByText(/damage if it resolves/)).toBeNull();
    for (const name of names) expect(button(name)).not.toHaveAccessibleDescription();
    for (const [i, name] of [...names, "Close"].entries()) {
      fireEvent.click(button(name));
      expect(dispatch).toHaveBeenCalledExactlyOnceWith(i === 2 ? { type: "CancelCast" } : payload(i));
      dispatch.mockClear();
    }
    cleanup();
  }
});

it.each(["Archangel", "ChaliceOnce", "BurstHidden"] as const)("rejects a pair without a visible single kicker on %s", (name) => {
  const frame = capturedKicker(name);
  frame.view.outcomes.forEach(({ label }, i) => Object.assign(label, { damage_instruction: { amount: i + 2 } }));
  publish(frame);
  render(<OptionalCostModal />);
  expect(screen.queryByText(/damage if it resolves/)).toBeNull();
  fireEvent.click(button(/^(Kick|Choose)/));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith(payload(0));
});

it.each([null, { name: "Disclosed", object_id: null }, { name: "", object_id: 1 },
  { name: "  ", object_id: 1 }, { name: "Burst Lightning", object_id: 0 },
  { name: "Burst Lightning", object_id: -1 }])("withholds instructions and preview for %j", (source) => {
  const frame = capturedKicker("Burst");
  frame.view.source = source;
  if (source?.object_id != null) frame.wait.data.pending_cast.object_id = source.object_id;
  publish(frame);
  render(<OptionalCostModal />);
  expect(screen.queryByText(/damage if it resolves/)).toBeNull();
  expect(imageRequest).not.toHaveBeenCalled();
  expect(inspectHoverProps).not.toHaveBeenCalled();
  expect(button(source?.object_id == null ? names[0] : /kick it/i)).toBeEnabled();
});

it.each(SUPPORTED_LNGS)("localizes damage without fallback in %s", async (lng) => {
  const local = i18n.cloneInstance({ lng, fallbackLng: false });
  await local.changeLanguage(lng);
  const t = local.getFixedT(lng, "game", "optionalCost.kicker");
  const frame = capturedKicker("Burst");
  for (const amounts of [[4, 2], [1, 2147483647]]) {
    frame.view.outcomes.forEach(({ label }, i) => Object.assign(label, { damage_instruction: { amount: amounts[i] } }));
    publish(frame);
    render(<I18nextProvider i18n={local}><OptionalCostModal /></I18nextProvider>);
    for (const [i, name] of [t("kick"), t("without")].entries()) {
      const line = t("damage", { count: amounts[i] });
      expect(line).toContain(String(amounts[i]));
      expect(button(name)).toHaveAccessibleDescription(line);
      expect(button(name)).toContainElement(screen.getByText(line));
    }
    cleanup();
  }
});
