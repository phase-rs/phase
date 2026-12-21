import { afterEach, describe, expect, it } from "vitest";
import { trackSeatActivations } from "../seatActivation.ts";

function makeSeat(id: string) {
  const seat = document.createElement("div");
  seat.dataset.playSurface = id;
  const content = document.createElement("div");
  const control = document.createElement("button");
  content.appendChild(control);
  seat.appendChild(content);
  document.body.appendChild(seat);
  return { seat, content, control };
}

const disposers: Array<() => void> = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  document.body.innerHTML = "";
});

describe("seatActivation compatibility-click scoping", () => {
  it("preserves a pending release when another button in that seat is activated by keyboard", () => {
    const { content, control } = makeSeat("a");
    const other = content.appendChild(document.createElement("button"));
    disposers.push(trackSeatActivations(content).dispose);
    for (const type of ["pointerdown", "pointerup"]) control.dispatchEvent(new PointerEvent(type, { pointerId: 11, bubbles: true }));
    const keyboard = other.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 0 }));
    const original = control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
    expect([keyboard, original]).toEqual([true, true]);
  });

  it("rejects a cancelled seat's stale click without consuming another seat's release", () => {
    const a = makeSeat("a");
    const b = makeSeat("b");
    const tracker = trackSeatActivations(a.content);
    disposers.push(tracker.dispose, trackSeatActivations(b.content).dispose);
    a.control.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 12, bubbles: true }));
    tracker.cancel(12);
    a.control.dispatchEvent(new PointerEvent("pointerup", { pointerId: 12, bubbles: true }));
    for (const type of ["pointerdown", "pointerup"]) b.control.dispatchEvent(new PointerEvent(type, { pointerId: 13, bubbles: true }));
    const click = () => new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    const results = [b.control.dispatchEvent(click()), a.control.dispatchEvent(click())];
    for (const pointerId of [12, 13]) window.dispatchEvent(new PointerEvent("pointercancel", { pointerId }));
    expect(results).toEqual([true, false]);
  });

  it("keeps a cancelled release scoped to its own control within the same seat", () => {
    const { content, control } = makeSeat("a");
    const other = content.appendChild(document.createElement("button"));
    const tracker = trackSeatActivations(content);
    disposers.push(tracker.dispose);
    control.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 14, bubbles: true }));
    tracker.cancel(14);
    control.dispatchEvent(new PointerEvent("pointerup", { pointerId: 14, bubbles: true }));
    for (const type of ["pointerdown", "pointerup"]) {
      other.dispatchEvent(new PointerEvent(type, { pointerId: 15, bubbles: true }));
    }
    const click = () => new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    expect([other.dispatchEvent(click()), control.dispatchEvent(click())]).toEqual([true, false]);
  });

  it.each(["pointerup", "pointercancel"])("finishes a rejected press whose %s lands on the picture", (type) => {
    const { content, control } = makeSeat("a");
    const tracker = trackSeatActivations(content);
    disposers.push(tracker.dispose);
    control.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 16, bubbles: true }));
    tracker.cancel(16);
    expect(tracker.finish(new PointerEvent(type, { pointerId: 16 }))).toBe(true);
    if (type === "pointercancel") {
      expect(tracker.finish(new PointerEvent("pointercancel", { pointerId: 16 }))).toBe(false);
      return;
    }
    const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    expect(control.dispatchEvent(click)).toBe(false);
  });

  it("matches simultaneous pending releases within the clicked seat", () => {
    const seats = [makeSeat("seat-a"), makeSeat("seat-b")];
    seats.forEach(({ content, control }, index) => {
      const tracker = trackSeatActivations(content);
      disposers.push(() => {
        control.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerId: index + 1 }));
        tracker.dispose();
      });
      for (const type of ["pointerdown", "pointerup"]) {
        control.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: index + 1, pointerType: "touch" }));
      }
    });
    for (const { control } of seats.reverse()) {
      expect(control.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }))).toBe(true);
    }
  });

  // Sol review finding 3: a touch release stays "pending" (its compatibility
  // click, which carries no pointerId, may still arrive) for up to a second.
  // A keyboard Enter/Space activation elsewhere fires a plain `click` with no
  // pointerId too, so the old code's `uniqueRelease` match could consume an
  // utterly unrelated seat's keyboard click and preventDefault/reject it.
  it.each([false, true])("keeps the first release through another seat's keyboard click (stale: %s)", (stale) => {
    const a = makeSeat("seat-a");
    const b = makeSeat("seat-b");
    disposers.push(trackSeatActivations(a.content).dispose, trackSeatActivations(b.content).dispose);

    a.control.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 7, pointerType: "touch" }));
    a.control.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, pointerId: 7, pointerType: "touch" }));

    // A synthetic, pointerId-less click on seat B's own control - exactly what
    // a keyboard activation produces.
    const keyboardClick = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 0 });
    b.control.dispatchEvent(keyboardClick);

    expect(keyboardClick.defaultPrevented).toBe(false);

    // Losing the release entirely would also let a stale click through.
    if (stale) a.control.dataset.objectId = "replacement";
    const realCompatClick = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 });
    a.control.dispatchEvent(realCompatClick);
    expect(realCompatClick.defaultPrevented).toBe(stale);
  });
});
