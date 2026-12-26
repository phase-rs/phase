import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useUiStore } from "../uiStore";

// Read through loose types, so the file also compiles against a tree without the owner store.
interface Loose {
  inspectedObjectId: number | null;
  previewSticky: boolean;
  previewOwner?: string | null;
  deliberateInspection?: { owner: string | null } | null;
  inspectObject(...args: unknown[]): void;
  inspectObjectSticky(...args: unknown[]): void;
  closePreviewOf(owner: string): boolean;
  dismissPreview(): void;
  leaveInspect(id: number): void;
  requestInspect(...args: unknown[]): void;
  suppressCardReturnPreview(owner: string, options?: object): void;
  releaseCardReturnPreview(owner: string): void;
  previewRequestMark(): number;
}

// Round 5: preview ownership. A request keeps the owner that asked for it, and only that owner
// closes it, whatever hover, focus or refusal came between.
beforeEach(() => {
  act(() => {
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ cardReturnPreviewOwners: new Set() });
  });
});

afterEach(() => {
  act(() => {
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ cardReturnPreviewOwners: new Set() });
  });
});

describe("a request's owner", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  const state = () => useUiStore.getState() as unknown as Loose;
  const shown = () => ({ inspectedObjectId: state().inspectedObjectId, previewSticky: state().previewSticky });

  it("closes only what it asked for", () => {
    act(() => state().inspectObjectSticky(5, undefined, "cursor", undefined, "stack", "stack:1"));
    expect(state().closePreviewOf("stack:2")).toBe(false);
    expect(shown()).toEqual({ inspectedObjectId: 5, previewSticky: true });
    act(() => { state().closePreviewOf("stack:1"); });
    expect(shown()).toEqual({ inspectedObjectId: null, previewSticky: false });
    expect(state().deliberateInspection).toBeNull();
  });

  it("forgets a request a hover replaced when its owner closes, so a refusal does not bring it back", () => {
    act(() => {
      state().inspectObjectSticky(5, undefined, "cursor", undefined, "stack", "stack:1");
      state().inspectObject(9, undefined, "immediate", "cursor", "playerHand");
      state().closePreviewOf("stack:1");
      state().suppressCardReturnPreview("refusal", { restoreRequestsSince: 0 });
      state().releaseCardReturnPreview("refusal");
    });
    expect(shown()).toEqual({ inspectedObjectId: null, previewSticky: false });
  });

  it.each([
    ["a focus dropped during the refusal does not take the request's owner", false],
    ["the owner's close during the refusal keeps it from reopening", true],
  ])("%s", (_name, ownerCloses) => {
    act(() => {
      state().suppressCardReturnPreview("refusal");
      state().inspectObjectSticky(5, undefined, "cursor", undefined, "stack", "stack:1");
      state().inspectObject(6, undefined, "hover", "cursor", "stack", "stack:2");
      if (ownerCloses) state().closePreviewOf("stack:1");
      else state().closePreviewOf("stack:2");
      state().releaseCardReturnPreview("refusal");
    });
    expect(shown()).toEqual(ownerCloses ? { inspectedObjectId: null, previewSticky: false } : { inspectedObjectId: 5, previewSticky: true });
  });

  it("restores a request with its owner, so only that owner's close takes it away", () => {
    act(() => {
      state().inspectObjectSticky(5, undefined, "cursor", undefined, "stack", "stack:1");
      const mark = state().previewRequestMark();
      state().inspectObjectSticky(6, undefined, "cursor", undefined, "stack", "stack:1");
      state().inspectObject(9, undefined, "immediate", "cursor", "stack", "stack:2");
      state().suppressCardReturnPreview("refusal", { restoreRequestsSince: mark });
      state().releaseCardReturnPreview("refusal");
    });
    expect(shown()).toEqual({ inspectedObjectId: 6, previewSticky: true });
    expect(state().previewOwner).toBe("stack:1");
    act(() => { state().closePreviewOf("stack:2"); });
    expect(shown().inspectedObjectId).toBe(6);
    act(() => { state().closePreviewOf("stack:1"); });
    expect(shown().inspectedObjectId).toBeNull();
  });

  it("drops the sticky flag when a hover replaces another card's request", () => {
    act(() => {
      state().inspectObjectSticky(42);
      state().inspectObject(9, undefined, "immediate");
    });
    expect(shown()).toEqual({ inspectedObjectId: 9, previewSticky: false });
  });
});

describe("a request a refusal held back", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  const state = () => useUiStore.getState() as unknown as Loose;
  const leave = () => act(() => { state().inspectObject(null); vi.advanceTimersByTime(80); });

  it("outlasts the leave of any card while it is the shown request", () => {
    act(() => {
      state().suppressCardReturnPreview("refusal");
      state().inspectObjectSticky(42);
      state().inspectObject(9, undefined, "immediate");
      state().inspectObject(null);
      state().releaseCardReturnPreview("refusal");
    });
    leave();
    expect(state()).toMatchObject({ inspectedObjectId: 42, previewSticky: true });
  });

  it("is replaced by a later hover, whose leave closes it as usual", () => {
    act(() => {
      state().suppressCardReturnPreview("refusal");
      state().inspectObjectSticky(42);
      state().releaseCardReturnPreview("refusal");
      state().inspectObject(9, undefined, "immediate");
    });
    expect(state()).toMatchObject({ inspectedObjectId: 9, previewSticky: false });
    leave();
    expect(state().inspectedObjectId).toBeNull();
  });
});

// The ordering matrix. Events are written as the store sees them: a sticky request (long press,
// click, log link) by an owner, a hover enter or leave, an owner's close (blur, Escape, menu,
// departure), a refusal's suppression and release, and a dismissal. Cards: A and B are stack
// entries' sources (owners a and b), L a log card, H a hand card, W a wing card, P a battlefield card.
describe("the preview ordering matrix", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  const ID = { A: 5, B: 6, L: 7, H: 9, W: 11, P: 12 } as const;
  type Card = keyof typeof ID;
  type Event =
    | ["mark"]
    | ["sticky", Card, string?]
    | ["enter", Card, string?]
    | ["leave"]
    | ["leaveOf", Card]
    | ["request", Card]
    | ["close", string]
    | ["suppress", string, boolean?]
    | ["release", string]
    | ["dismiss"]
    | ["flush"];

  function play(events: Event[]) {
    const state = () => useUiStore.getState() as unknown as Loose;
    let mark = 0;
    act(() => {
      for (const event of events) {
        switch (event[0]) {
          case "mark": mark = state().previewRequestMark(); break;
          case "sticky": state().inspectObjectSticky(ID[event[1]], undefined, "cursor", undefined, event[2] ? "stack" : undefined, event[2]); break;
          case "enter": state().inspectObject(ID[event[1]], undefined, "immediate", "cursor", event[2] ? "stack" : undefined, event[2]); break;
          case "leave": state().inspectObject(null); break;
          case "leaveOf": state().leaveInspect(ID[event[1]]); break;
          case "request": state().requestInspect(ID[event[1]], undefined, "immediate", "cursor"); break;
          case "close": state().closePreviewOf(event[1]); break;
          case "suppress": state().suppressCardReturnPreview(event[1], event[2] ? { restoreRequestsSince: mark } : undefined); break;
          case "release": state().releaseCardReturnPreview(event[1]); break;
          case "dismiss": state().dismissPreview(); break;
          case "flush": vi.advanceTimersByTime(80); break;
        }
      }
    });
    const { inspectedObjectId, previewSticky } = state();
    return { id: inspectedObjectId, sticky: previewSticky };
  }

  const shownA = { id: ID.A, sticky: true };
  const nothing = { id: null, sticky: false };

  it.each<[string, Event[], { id: number | null; sticky: boolean }]>([
    ["F1: a suppressed focus closed by Escape leaves the other entry's request",
      [["suppress", "r"], ["sticky", "A", "a"], ["enter", "B", "b"], ["close", "b"], ["release", "r"]], shownA],
    ["the owner's close during the refusal keeps it from reopening",
      [["suppress", "r"], ["sticky", "A", "a"], ["close", "a"], ["release", "r"]], nothing],
    ["F2: a hover that came and went in the refusal does not outlive the owner's later close",
      [["suppress", "r"], ["enter", "A", "a"], ["sticky", "A", "a"], ["enter", "H"], ["leave"], ["release", "r"], ["close", "a"], ["flush"]], nothing],
    ["F2 with the focus accepted before the refusal",
      [["enter", "A", "a"], ["suppress", "r"], ["sticky", "A", "a"], ["enter", "B"], ["leave"], ["release", "r"], ["close", "a"], ["flush"]], nothing],
    ["a leave after the refusal does not close the held-back request",
      [["suppress", "r"], ["sticky", "A", "a"], ["enter", "W"], ["release", "r"], ["leave"], ["flush"]], shownA],
    ["a wing leave and the owner's blur in the same moment close it",
      [["enter", "A", "a"], ["suppress", "r"], ["sticky", "A", "a"], ["enter", "W"], ["release", "r"], ["leave"], ["close", "a"], ["flush"]], nothing],
    ["a log request survives a hover that came and went before the refusal",
      [["mark"], ["sticky", "L"], ["enter", "H"], ["leave"], ["flush"], ["suppress", "r", true], ["release", "r"]], { id: ID.L, sticky: true }],
    ["a request survives another entry's focus accepted before the refusal",
      [["mark"], ["sticky", "A", "a"], ["enter", "B", "b"], ["suppress", "r", true], ["close", "b"], ["release", "r"]], shownA],
    ["a request whose owner left before the refusal is not reopened",
      [["mark"], ["sticky", "A", "a"], ["enter", "P"], ["close", "a"], ["suppress", "r", true], ["release", "r"]], nothing],
    ["a menu close by another entry of the same source keeps the request",
      [["mark"], ["sticky", "A", "a"], ["enter", "A", "b"], ["close", "b"], ["suppress", "r", true], ["release", "r"]], shownA],
    ["an owner's blur before the refusal is not undone by it",
      [["mark"], ["enter", "A", "a"], ["sticky", "A", "a"], ["close", "a"], ["flush"], ["suppress", "r", true], ["release", "r"]], nothing],
    ["a dismissed request is not restored",
      [["mark"], ["sticky", "L"], ["dismiss"], ["suppress", "r", true], ["release", "r"]], nothing],
    ["a request made in the refusal shows after it",
      [["suppress", "r"], ["sticky", "B"], ["release", "r"]], { id: ID.B, sticky: true }],
    ["overlapping refusals keep the latest request until the last ends",
      [["suppress", "r1"], ["sticky", "A"], ["suppress", "r2"], ["release", "r1"], ["release", "r2"]], { id: ID.A, sticky: true }],
    ["a restored long press closes when the pointer leaves its own card",
      [["mark"], ["sticky", "P", `hover:${ID.P}`], ["suppress", "r", true], ["release", "r"], ["leaveOf", "P"], ["flush"]], nothing],
    ["a restored long press survives the leave of another card",
      [["mark"], ["sticky", "P", `hover:${ID.P}`], ["suppress", "r", true], ["release", "r"], ["leaveOf", "H"], ["flush"]], { id: ID.P, sticky: true }],
    ["a log request survives the hover leave of the same card",
      [["mark"], ["sticky", "L"], ["suppress", "r", true], ["release", "r"], ["leaveOf", "L"], ["flush"]], { id: ID.L, sticky: true }],
    ["a click during the refusal is a request that waits",
      [["suppress", "r"], ["request", "H"], ["release", "r"]], { id: ID.H, sticky: true }],
    ["a request whose pointer leaves during the refusal is closed at once",
      [["suppress", "r"], ["request", "H"], ["leaveOf", "H"], ["release", "r"], ["flush"]], nothing],
    ["a request closed by its pointer leaving is not restored by a later refusal",
      [["mark"], ["sticky", "P", `hover:${ID.P}`], ["leaveOf", "P"], ["flush"], ["suppress", "r", true], ["release", "r"], ["flush"]], nothing],
    ["moving straight onto a neighbour during the refusal closes the card's own request",
      [["suppress", "r"], ["sticky", "P", `hover:${ID.P}`], ["leaveOf", "P"], ["enter", "H"], ["release", "r"], ["flush"]], nothing],
    ["closing a viewer mid-refusal dismisses its sticky request at once",
      [["suppress", "r"], ["sticky", "P", `hover:${ID.P}`], ["dismiss"], ["release", "r"], ["flush"]], nothing],
    ["hovering the restored request's own card makes its leave an ordinary one",
      [["mark"], ["sticky", "P", `hover:${ID.P}`], ["suppress", "r", true], ["release", "r"], ["enter", "P"], ["leave"], ["flush"]], nothing],
    ["a click with nothing held back is an ordinary hover",
      [["request", "H"]], { id: ID.H, sticky: false }],
    ["after the refusal an ordinary hover and leave close as usual",
      [["suppress", "r"], ["sticky", "A"], ["release", "r"], ["enter", "H"], ["leave"], ["flush"]], nothing],
  ])("%s", (_name, events, expected) => {
    expect(play(events)).toEqual(expected);
  });
});
