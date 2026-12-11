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
  const flush = () => act(() => { vi.advanceTimersByTime(80); });

  it("closes only what it asked for", () => {
    act(() => state().inspectObjectSticky(5, 0, "cursor", undefined, "stack", "stack:1"));
    expect(state().closePreviewOf("stack:2")).toBe(false);
    expect(shown()).toEqual({ inspectedObjectId: 5, previewSticky: true });
    act(() => { state().closePreviewOf("stack:1"); });
    expect(shown()).toEqual({ inspectedObjectId: null, previewSticky: false });
    expect(state().deliberateInspection).toBeNull();
  });

  it("forgets a request a hover replaced when its owner closes, so a refusal does not bring it back", () => {
    act(() => {
      state().inspectObjectSticky(5, 0, "cursor", undefined, "stack", "stack:1");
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
      state().inspectObjectSticky(5, 0, "cursor", undefined, "stack", "stack:1");
      state().inspectObject(6, undefined, "hover", "cursor", "stack", "stack:2");
      if (ownerCloses) state().closePreviewOf("stack:1");
      else state().closePreviewOf("stack:2");
      state().releaseCardReturnPreview("refusal");
    });
    expect(shown()).toEqual(ownerCloses ? { inspectedObjectId: null, previewSticky: false } : { inspectedObjectId: 5, previewSticky: true });
  });

  it("restores a request with its owner, so only that owner's close takes it away", () => {
    act(() => {
      state().inspectObjectSticky(5, 0, "cursor", undefined, "stack", "stack:1");
      const mark = state().previewRequestMark();
      state().inspectObjectSticky(6, 0, "cursor", undefined, "stack", "stack:1");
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
