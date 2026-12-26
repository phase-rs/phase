import { beforeEach, describe, expect, it } from "vitest";

import {
  DEFAULT_DRAFT_PICK_HINTS,
  draftPickHintsEnabled,
  useSitePrefsStore,
} from "../sitePrefsStore";

beforeEach(() => {
  localStorage.clear();
  useSitePrefsStore.setState({ draftPickHints: DEFAULT_DRAFT_PICK_HINTS });
});

describe("sitePrefsStore draft pick hints", () => {
  it("defaults to on for new players", () => {
    expect(DEFAULT_DRAFT_PICK_HINTS).toBe(true);
    expect(useSitePrefsStore.getState().draftPickHints).toBe(true);
  });

  it("persists an opt-out and can be turned back on", () => {
    useSitePrefsStore.getState().setDraftPickHints(false);
    expect(useSitePrefsStore.getState().draftPickHints).toBe(false);
    expect(JSON.parse(localStorage.getItem("phase-site-prefs-v1") ?? "{}")).toEqual({ draftPickHints: false });
    useSitePrefsStore.getState().toggleDraftPickHints();
    expect(useSitePrefsStore.getState().draftPickHints).toBe(true);
  });

  it("ranked always disables hints regardless of preference", () => {
    expect(draftPickHintsEnabled(true, false)).toBe(true);
    expect(draftPickHintsEnabled(false, false)).toBe(false);
    expect(draftPickHintsEnabled(true, true)).toBe(false);
    expect(draftPickHintsEnabled(false, true)).toBe(false);
  });
});
