import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CONFIRM_ACTIVATION_GUARD_MS } from "../../../constants/game.ts";
import { ChoiceModal } from "../ChoiceModal.tsx";

/**
 * Every ability chooser uses `ChoiceModal` with `pointerGuardMs > 0`.
 * A fast double-click/double-tap fires a pointer click on the
 * option immediately after the click that opened the chooser, so that click
 * must be swallowed for the guard window. Pointer/touch gestures are tracked
 * independently of click count; keyboard/assistive activation stays immediate.
 * Close, Escape and the backdrop stay immediate.
 *
 * A second suite covers held-key suppression, which rides on the focus handoff
 * (`autoFocusFirstOption`) rather than on that window: every ability chooser
 * autofocuses, so a held Enter/Space must not auto-repeat onto its first row.
 *
 * The fictional card name keeps these tests from being mistaken for a
 * card-specific behaviour.
 */

const GUARD_MS = CONFIRM_ACTIVATION_GUARD_MS;
const OPTION_LABEL = "Activate Test Mnemonic Barnacle";

function renderModal({
  pointerGuardMs,
  autoFocusFirstOption,
  onClose,
}: {
  pointerGuardMs?: number;
  autoFocusFirstOption?: boolean;
  onClose?: () => void;
} = {}) {
  const onChoose = vi.fn();
  render(
    <ChoiceModal
      title="Test Mnemonic Barnacle"
      options={[{ id: "0", label: OPTION_LABEL }]}
      onChoose={onChoose}
      onClose={onClose}
      pointerGuardMs={pointerGuardMs}
      autoFocusFirstOption={autoFocusFirstOption}
    />,
  );
  return {
    onChoose,
    option: screen.getByRole("button", { name: /Activate Test Mnemonic Barnacle/ }),
  };
}

// The guard reads `performance.now()`; the clock only moves when a test says
// so, which keeps the window boundary exact without touching real timers.
let nowMs = 0;

beforeEach(() => {
  nowMs = 0;
  vi.spyOn(performance, "now").mockImplementation(() => nowMs);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ChoiceModal pointer guard for the confirm step", () => {
  it("ignores a pointer click that lands inside the guard window", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.pointerDown(option);
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).not.toHaveBeenCalled();
  });

  it("rejects both clicks of a pointer double-click inside the window", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.click(option, { detail: 1 });
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).not.toHaveBeenCalled();
  });

  it.each(["mouse", "touch", "pen"])("guards a zero-detail %s click through 499 ms, then accepts at 500 ms", (pointerType) => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    nowMs = 499;
    fireEvent.pointerDown(option, { pointerType, pointerId: 1 });
    fireEvent.pointerUp(option, { pointerType, pointerId: 1 });
    fireEvent.pointerLeave(option, { pointerType, pointerId: 1 });
    fireEvent.click(option, { detail: 0 });
    expect(onChoose).not.toHaveBeenCalled();

    nowMs = 500;
    fireEvent.pointerDown(option, { pointerType, pointerId: 2 });
    fireEvent.pointerUp(option, { pointerType, pointerId: 2 });
    fireEvent.click(option, { detail: 0 });
    expect(onChoose).toHaveBeenCalledExactlyOnceWith("0");
  });

  it("accepts a pointer click once the guard window has elapsed", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    nowMs = GUARD_MS + 1;
    fireEvent.pointerDown(option);
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("guards every row of a multi-option chooser for the confirmation window", () => {
    const onChoose = vi.fn();
    render(
      <ChoiceModal
        title="Freed from the Real"
        options={[
          { id: "0", label: "{U}: Tap enchanted creature." },
          { id: "1", label: "{U}: Untap enchanted creature." },
        ]}
        pointerGuardMs={GUARD_MS}
        onChoose={onChoose}
      />,
    );
    const options = screen.getAllByRole("button", { name: /enchanted creature/ });

    nowMs = GUARD_MS - 1;
    for (const option of options) fireEvent.click(option, { detail: 1 });
    expect(onChoose).not.toHaveBeenCalled();

    nowMs = GUARD_MS;
    fireEvent.click(options[1], { detail: 1 });
    expect(onChoose).toHaveBeenCalledExactlyOnceWith("1");
  });

  it("accepts a keyboard click (detail 0) immediately inside the window", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.keyDown(option, { key: "Enter" });
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it.each(["{Enter}", " "])("accepts a fresh user-event %j confirmation inside the pointer guard", async (keys) => {
    const user = userEvent.setup();
    const { onChoose, option } = renderModal({
      pointerGuardMs: GUARD_MS,
      autoFocusFirstOption: true,
    });
    expect(option).toHaveFocus();

    await user.keyboard(keys);

    expect(onChoose).toHaveBeenCalledExactlyOnceWith("0");
  });

  it("does not let a held unrelated key block a fresh Enter", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    // Holding `a` auto-repeats, but it is not an activation key.
    fireEvent.keyDown(option, { key: "a", repeat: true });
    fireEvent.keyDown(option, { key: "Enter" });
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("ignores a pointer press that produced no click", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    // The gesture was cancelled, so there is no click to classify; the later
    // keyboard activation must not inherit it.
    fireEvent.pointerDown(option);
    fireEvent.pointerCancel(option);
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("does not let a held key's repeat latch block a pointer click past the window", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    // Holding Enter latches its repeat. A pointer click inside the window is
    // still deferred — by the window, not by the latch.
    fireEvent.keyDown(option, { key: "Enter", repeat: true });
    fireEvent.click(option, { detail: 1 });
    expect(onChoose).not.toHaveBeenCalled();

    // The latch ends at the window for pointer input: a deliberate click after
    // it is accepted even though Enter is still held.
    nowMs = GUARD_MS + 1;
    fireEvent.click(option, { detail: 1 });
    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("drops a click while the activation key auto-repeats, then accepts a fresh press", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    // A held Enter auto-repeats: the repeat keydown is prevented and the click
    // it would have produced is refused.
    fireEvent.keyDown(option, { key: "Enter", repeat: true });
    fireEvent.click(option);
    expect(onChoose).not.toHaveBeenCalled();

    // Release ends the held-key state; a new, non-repeat press activates.
    fireEvent.keyUp(option, { key: "Enter" });
    fireEvent.keyDown(option, { key: "Enter" });
    fireEvent.click(option);
    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("closes immediately inside the window via Escape, the close button and the backdrop", () => {
    const onClose = vi.fn();
    renderModal({ pointerGuardMs: GUARD_MS, onClose });

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(2);

    const backdrop = document.querySelector('div[aria-hidden="true"]') as HTMLElement;
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(3);
  });

  it("leaves a pointer click immediate when the guard is omitted", () => {
    const { onChoose, option } = renderModal();

    fireEvent.pointerDown(option);
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("rejects a touch tap inside the window even after pointerup/leave", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    // Touch pointerup/leave precede the click. A positive click count also
    // identifies pointer input when its pointerdown landed on the opener.
    fireEvent.pointerDown(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.pointerUp(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.pointerLeave(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.pointerCancel(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).not.toHaveBeenCalled();
  });

  it("accepts the same touch tap once the guard window has elapsed", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    nowMs = GUARD_MS + 1;
    fireEvent.pointerDown(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.pointerUp(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.pointerLeave(option, { button: 0, pointerType: "touch", pointerId: 1 });
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("keeps the held-key repeat suppression across an unrelated keyup", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.keyDown(option, { key: "Enter", code: "Enter", repeat: true });

    // Some other key released while Enter is still held.
    fireEvent.keyUp(option, { key: "a", code: "KeyA" });
    fireEvent.click(option);
    expect(onChoose).not.toHaveBeenCalled();

    // Releasing the held key is what ends suppression.
    fireEvent.keyUp(option, { key: "Enter", code: "Enter" });
    nowMs = GUARD_MS + 1;
    fireEvent.click(option, { detail: 1 });
    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("forgets a held-key repeat on blur, even for a direct click", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.keyDown(option, { key: "Enter", repeat: true });
    fireEvent.blur(option);
    nowMs = GUARD_MS + 1;
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("forgets a held-key repeat once the option loses focus", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.keyDown(option, { key: "Enter", repeat: true });
    fireEvent.blur(option);
    nowMs = GUARD_MS + 1;
    // A fresh keyboard press of the same key, with no pointer involved: only the
    // blur reset keeps the earlier repeat from vetoing this click.
    fireEvent.keyDown(option, { key: "Enter" });
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });
});

describe("ChoiceModal held-key suppression for the focus handoff", () => {
  it("prevents a held Enter's repeat and drops its click with no pointer guard", () => {
    const { onChoose, option } = renderModal({
      pointerGuardMs: 0,
      autoFocusFirstOption: true,
    });

    // The focus handoff landed on the option; the key that opened the chooser
    // is still held and would otherwise auto-repeat straight into it.
    expect(option).toHaveFocus();
    // `fireEvent` returns false when the event was default-prevented.
    expect(fireEvent.keyDown(option, { key: "Enter", repeat: true })).toBe(false);
    fireEvent.click(option);

    expect(onChoose).not.toHaveBeenCalled();
  });

  it("selects on a fresh Enter once the held key is released", () => {
    const { onChoose, option } = renderModal({
      pointerGuardMs: 0,
      autoFocusFirstOption: true,
    });

    fireEvent.keyDown(option, { key: "Enter", repeat: true });
    fireEvent.click(option);
    expect(onChoose).not.toHaveBeenCalled();

    // Releasing ends suppression; a new, non-repeat press activates.
    fireEvent.keyUp(option, { key: "Enter" });
    fireEvent.keyDown(option, { key: "Enter" });
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("leaves a repeat Enter immediate when nothing autofocuses and no pointer guard is set", () => {
    const { onChoose, option } = renderModal({
      pointerGuardMs: 0,
      autoFocusFirstOption: false,
    });

    expect(fireEvent.keyDown(option, { key: "Enter", repeat: true })).toBe(true);
    fireEvent.click(option);

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("does not apply the pointer window just because the chooser autofocuses", () => {
    const { onChoose, option } = renderModal({
      pointerGuardMs: 0,
      autoFocusFirstOption: true,
    });

    // The 500 ms window is `pointerGuardMs` alone; autofocus must not arm it.
    fireEvent.pointerDown(option);
    fireEvent.click(option, { detail: 1 });

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });
});

describe("ChoiceModal leftover press state never rejects a deliberate confirmation", () => {
  it("accepts an assistive-technology click after a press that was released off the row", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });
    option.getBoundingClientRect = () =>
      ({ left: 10, right: 20, top: 10, bottom: 20, width: 10, height: 10 }) as DOMRect;

    // Press on the row and let go well outside it: no click is sent to the row.
    fireEvent.pointerDown(option, { clientX: 15, clientY: 15 });
    window.dispatchEvent(new MouseEvent("pointerup", { clientX: 300, clientY: 300 }));

    // A screen reader's click inside the window carries no pointer evidence of
    // its own; the abandoned press must not make it look like one.
    fireEvent.click(option, { detail: 0 });

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it.each([1, 2])(
    "accepts an assistive-technology click after a non-primary (button %i) press on the row",
    (button) => {
      const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });
      option.getBoundingClientRect = () =>
        ({ left: 10, right: 20, top: 10, bottom: 20, width: 10, height: 10 }) as DOMRect;

      // A middle or right press released on the row sends auxclick or
      // contextmenu, never click, so it leaves no pointer evidence behind.
      fireEvent.pointerDown(option, { button, clientX: 15, clientY: 15 });
      window.dispatchEvent(new MouseEvent("pointerup", { button, clientX: 15, clientY: 15 }));
      fireEvent.click(option, { detail: 0 });

      expect(onChoose).toHaveBeenCalledTimes(1);
      expect(onChoose).toHaveBeenCalledWith("0");
    },
  );

  it("still treats a press released on the row as a pointer click inside the window", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });
    option.getBoundingClientRect = () =>
      ({ left: 10, right: 20, top: 10, bottom: 20, width: 10, height: 10 }) as DOMRect;

    fireEvent.pointerDown(option, { clientX: 15, clientY: 15 });
    window.dispatchEvent(new MouseEvent("pointerup", { clientX: 15, clientY: 15 }));
    fireEvent.click(option, { detail: 0 });

    expect(onChoose).not.toHaveBeenCalled();
  });

  it("confirms on a fresh Enter while a different key (Space) is held and repeating", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.keyDown(option, { key: " ", code: "Space" });
    fireEvent.keyDown(option, { key: " ", code: "Space", repeat: true });
    // Enter goes down with Space still held: Enter's own click is deliberate.
    fireEvent.keyDown(option, { key: "Enter", code: "Enter" });
    fireEvent.click(option, { detail: 0 });

    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith("0");
  });

  it("still drops the held Space's own click", () => {
    const { onChoose, option } = renderModal({ pointerGuardMs: GUARD_MS });

    fireEvent.keyDown(option, { key: " ", code: "Space" });
    fireEvent.keyDown(option, { key: " ", code: "Space", repeat: true });
    fireEvent.click(option, { detail: 0 });

    expect(onChoose).not.toHaveBeenCalled();
  });
});

describe("engine-ordered choice outcomes", () => {
  function frame(onChoose: (id: string) => void, key = "first", guard = 0, target = "keep") {
    return (
      <ChoiceModal
        key={key}
        title="Choose"
        defaultOptionId={target}
        pointerGuardMs={guard}
        trapFocus
        header={{ sourceName: "Source", steps: [{ label: "Choose", state: "current" }] }}
        options={[
          { id: "disabled", label: "Unavailable", disabled: true },
          { id: "shuffle", label: "Shuffle", tone: "discards" },
          { id: "keep", label: "Keep", tone: "safe" },
        ]}
        onChoose={onChoose}
      />
    );
  }

  it("lands on the enabled default, shows tones and does not steal focus on delivery", async () => {
    const { rerender } = render(frame(vi.fn()));
    const keep = screen.getByRole("button", { name: "Keep" });
    const shuffle = screen.getByRole("button", { name: "Shuffle" });
    expect(keep).toHaveFocus();
    expect(keep).toHaveClass("bg-cyan-700");
    expect(shuffle).toHaveClass("border-amber-400/50");
    expect(screen.getByRole("listitem")).toHaveAttribute("aria-current", "step");
    shuffle.focus();
    rerender(frame(vi.fn()));
    await new Promise(requestAnimationFrame);
    expect(shuffle).toHaveFocus();
  });

  it.each(["disabled", "unknown"])("falls back from %s to the first enabled outcome", (target) => {
    render(frame(vi.fn(), "first", 0, target));
    expect(screen.getByRole("button", { name: "Shuffle" })).toHaveFocus();
  });

  it("guards only the warning row on early pointer clicks", () => {
    const choose = vi.fn();
    render(frame(choose));
    fireEvent.click(screen.getByRole("button", { name: "Shuffle" }), { detail: 1 });
    expect(choose).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Keep" }), { detail: 1 });
    expect(choose).toHaveBeenCalledWith("keep");
  });

  it("accepts a late click and restarts the guard on a fresh occurrence", () => {
    const choose = vi.fn();
    const { rerender } = render(frame(choose));
    nowMs = GUARD_MS;
    fireEvent.click(screen.getByRole("button", { name: "Shuffle" }), { detail: 1 });
    expect(choose).toHaveBeenCalledWith("shuffle");
    rerender(frame(choose, "second"));
    fireEvent.click(screen.getByRole("button", { name: "Shuffle" }), { detail: 1 });
    expect(choose).toHaveBeenCalledTimes(1);
  });

  it("keeps pointer provenance when pressing the warning blurs the focused default", () => {
    const choose = vi.fn();
    render(frame(choose));
    const shuffle = screen.getByRole("button", { name: "Shuffle" });
    fireEvent.pointerDown(shuffle, { button: 0 });
    shuffle.focus();
    fireEvent.click(shuffle, { detail: 0 });
    expect(choose).not.toHaveBeenCalled();
  });

  it("retains a longer modal guard", () => {
    const choose = vi.fn();
    render(frame(choose, "first", GUARD_MS * 2));
    nowMs = GUARD_MS;
    fireEvent.click(screen.getByRole("button", { name: "Shuffle" }), { detail: 1 });
    expect(choose).not.toHaveBeenCalled();
  });

  it("accepts a fresh keyboard activation immediately on the warning row", async () => {
    const choose = vi.fn();
    render(frame(choose));
    screen.getByRole("button", { name: "Shuffle" }).focus();
    await userEvent.keyboard("{Enter}");
    expect(choose).toHaveBeenCalledWith("shuffle");
  });
});
