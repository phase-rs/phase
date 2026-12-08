import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  PRIORITY_PASSING_MODES,
  usePreferencesStore,
} from "../../../stores/preferencesStore.ts";
import { PriorityControl } from "../PriorityControl.tsx";

const APPROVED_DESCRIPTIONS: Record<(typeof PRIORITY_PASSING_MODES)[number], string> = {
  FullControl: "Stops every time you receive priority.",
  Standard: "Stops when you can act and at your phase stops.",
  SkipLowUseWindows:
    "Also skips empty-stack upkeep, draw and end steps on every turn, even with an instant or ability to use. Phase stops still apply.",
  AutoPass:
    "Passes every priority window, including responses to your opponents’ spells and abilities. It stops only for decisions the game requires of you, or until you switch it off.",
};

function segments(): HTMLElement[] {
  const group = within(screen.getByTestId("priority-control")).getByRole("group");
  return within(group).getAllByRole("button");
}

/** The explanation under the group: the element the group itself points at. */
function description(): HTMLElement {
  const group = within(screen.getByTestId("priority-control")).getByRole("group");
  const id = group.getAttribute("aria-describedby");
  const element = id ? document.getElementById(id) : null;
  if (!element) throw new Error("the group names its explanation");
  return element;
}

function selectedIndexes(): number[] {
  return segments().flatMap((segment, index) =>
    segment.getAttribute("aria-pressed") === "true" ? [index] : [],
  );
}

describe("PriorityControl", () => {
  beforeEach(() => {
    act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
  });

  afterEach(() => {
    cleanup();
    act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
  });

  it("shows all four modes inline, in order, with exactly the persisted one selected", () => {
    render(<PriorityControl />);

    expect(segments().map((segment) => segment.textContent)).toEqual([
      "Full control", "Normal", "Fewer stops", "Auto-pass",
    ]);
    expect(selectedIndexes()).toEqual([PRIORITY_PASSING_MODES.indexOf("Standard")]);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("gives every segment a glyph for narrow widths without losing its name, state or tooltip", () => {
    render(<PriorityControl />);

    const labels = ["Full control", "Normal", "Fewer stops", "Auto-pass"];
    segments().forEach((segment, index) => {
      // The icon form is the same button: same accessible name, tooltip and pressed state.
      expect(segment.getAttribute("aria-label")).toBe(labels[index]);
      expect(segment.getAttribute("title")).toBe(labels[index]);
      expect(segment.getAttribute("aria-pressed")).not.toBeNull();
      const glyph = segment.querySelector("svg");
      expect(glyph?.getAttribute("aria-hidden")).toBe("true");
      // The container query on the control's own width swaps label for glyph
      // below 14rem, where the grid wraps to two rows, with any pointer; a
      // separate media query swaps it on a touch screen in portrait at any
      // width (priorityControlTargets.spec.ts checks both in a real browser,
      // and that a mouse in a wide portrait layout keeps the text).
      const labelClass = segment.querySelector("span")?.className ?? "";
      const glyphClass = glyph?.getAttribute("class") ?? "";
      expect(labelClass).toContain("@max-[14rem]:hidden");
      expect(glyphClass).toContain("@max-[14rem]:block");
      expect(labelClass.split(" ")).toContain("portrait:pointer-coarse:hidden");
      expect(glyphClass.split(" ")).toContain("portrait:pointer-coarse:block");
    });
    expect(new Set(segments().map((segment) => segment.querySelector("svg")?.innerHTML)).size).toBe(4);
  });

  it.each(PRIORITY_PASSING_MODES)("selecting %s stores it and explains it", (mode) => {
    render(<PriorityControl />);
    // Start from a different mode so the click is a real change.
    const start = mode === "Standard" ? "FullControl" : "Standard";
    act(() => usePreferencesStore.setState({ priorityPassingMode: start }));
    const before = description().textContent;

    fireEvent.click(segments()[PRIORITY_PASSING_MODES.indexOf(mode)]);

    expect(usePreferencesStore.getState().priorityPassingMode).toBe(mode);
    expect(selectedIndexes()).toEqual([PRIORITY_PASSING_MODES.indexOf(mode)]);
    const after = description().textContent;
    expect(after?.trim()).toBeTruthy();
    expect(after).not.toContain("priorityControl");
    expect(after).not.toBe(before);
  });

  it("explains every mode with its own text", () => {
    render(<PriorityControl />);
    const texts = PRIORITY_PASSING_MODES.map((mode) => {
      act(() => usePreferencesStore.setState({ priorityPassingMode: mode }));
      return description().textContent;
    });
    expect(new Set(texts).size).toBe(PRIORITY_PASSING_MODES.length);
  });

  it("explains each mode with the approved English text", () => {
    render(<PriorityControl />);
    for (const mode of PRIORITY_PASSING_MODES) {
      act(() => usePreferencesStore.setState({ priorityPassingMode: mode }));
      expect(description().textContent?.trim()).toBe(APPROVED_DESCRIPTIONS[mode]);
    }
  });

  it("shows the approved English text for every mode in the opened explanation panel", () => {
    const { container } = render(<PriorityControl />);
    fireEvent.click(container.querySelector("button[aria-expanded]") as HTMLElement);
    const panel = screen.getByTestId("priority-control-info");
    for (const mode of PRIORITY_PASSING_MODES) {
      // Exact, whole-element text of the visible <dd>, not the hidden aria-describedby paragraph.
      expect(within(panel).getByText(APPROVED_DESCRIPTIONS[mode], { selector: "dd" })).toBeVisible();
    }
  });

  it("follows the preference when it changes elsewhere (Settings checkbox, F shortcut)", () => {
    render(<PriorityControl />);

    act(() => usePreferencesStore.setState({ priorityPassingMode: "AutoPass" }));

    expect(selectedIndexes()).toEqual([PRIORITY_PASSING_MODES.indexOf("AutoPass")]);
  });

  it("keeps Enter and Space for the focused segment instead of the global shortcuts", () => {
    render(<PriorityControl />);
    const windowKeyDown = vi.fn();
    window.addEventListener("keydown", windowKeyDown);
    try {
      const segment = segments()[PRIORITY_PASSING_MODES.indexOf("AutoPass")];
      segment.focus();
      fireEvent.keyDown(segment, { key: " " });
      fireEvent.keyDown(segment, { key: "Enter" });
      expect(windowKeyDown).not.toHaveBeenCalled();

      // Other keys still reach the table's shortcuts (F, Escape, ...).
      fireEvent.keyDown(segment, { key: "f" });
      expect(windowKeyDown).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener("keydown", windowKeyDown);
    }
  });

  it("keeps the explanations off the page until the info button is used", () => {
    render(<PriorityControl />);
    const info = screen.getByRole("button", { name: "What the priority modes do" });
    expect(screen.queryByTestId("priority-control-info")).toBeNull();
    expect(description()).toHaveClass("sr-only");

    // A tap pins them open, listing all four modes.
    fireEvent.click(info);
    const panel = screen.getByTestId("priority-control-info");
    expect(within(panel).getAllByRole("term").map((term) => term.textContent)).toEqual([
      "Full control", "Normal", "Fewer stops", "Auto-pass",
    ]);

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("priority-control-info")).toBeNull();

    fireEvent.click(info);
    fireEvent.pointerDown(document.body);
    expect(screen.queryByTestId("priority-control-info")).toBeNull();
  });

  it("shows the explanations while a mouse rests on the info button", () => {
    render(<PriorityControl />);
    const wrapper = screen.getByRole("button", { name: "What the priority modes do" }).parentElement!;

    fireEvent.pointerEnter(wrapper, { pointerType: "mouse" });
    expect(screen.getByTestId("priority-control-info")).toBeVisible();

    fireEvent.pointerLeave(wrapper, { pointerType: "mouse" });
    expect(screen.queryByTestId("priority-control-info")).toBeNull();
  });

  it("gives the mode segments a 44px hit area and the badge a rightward-only extension, leaving the drawn size alone", () => {
    render(<PriorityControl />);
    const buttons = [
      ...segments(),
      within(screen.getByTestId("priority-control")).getByRole("button", { name: "What the priority modes do" }),
    ];
    for (const button of buttons) {
      // The segments are positioned boxes; the corner badge is absolutely positioned.
      expect(button.className.split(" ").some((name) => name === "relative" || name === "absolute")).toBe(true);
      expect(button.className).toContain("after:absolute");
      expect(button.className).toContain("after:content-['']");
    }
    // One row: 32px tall segments grow 6px above and below. Two rows (narrow
    // screens) grow only outward, so the rows never take each other's taps.
    segments().forEach((segment, index) => {
      expect(segment.className).toContain("@min-[14rem]:after:-inset-y-1.5");
      expect(segment.className).toContain(
        index < 2 ? "@max-[14rem]:after:-top-3" : "@max-[14rem]:after:-bottom-3",
      );
      expect(segment.className).toContain("min-h-8");
    });
    // The badge's target grows only to the right: the status row sits directly
    // above it and the mode tiles below and to its left (pointer coordinates are
    // checked in e2e/priorityControlTargets.spec.ts).
    expect(buttons[buttons.length - 1].className).toContain("after:-right-7");
    expect(buttons[buttons.length - 1].className).toContain("after:top-0");
  });
});
