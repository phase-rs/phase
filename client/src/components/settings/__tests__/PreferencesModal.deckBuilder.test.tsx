import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  loadDraftWorkspacePreferences,
  saveDraftBuilderLayoutChoices,
  subscribeDraftBuilderLayoutChoices,
} from "../../draft/workspace/workspacePreferences";
import { PreferencesModal } from "../PreferencesModal";

vi.mock("../../../services/backup", () => ({
  downloadBackup: vi.fn(),
  importBackupFromFile: vi.fn(),
}));

vi.mock("../visual-packs/VisualPackManager.tsx", () => ({
  VisualPackManager: () => null,
}));

describe("PreferencesModal Deck builder section", () => {
  beforeEach(() => localStorage.clear());
  afterEach(() => {
    cleanup();
    localStorage.clear();
    vi.restoreAllMocks();
  });

  const section = () => screen.getByText("Deck builder").closest("section")!;

  it("keeps both layout choices for the session and alerts when storage is blocked", () => {
    render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
    const heard = vi.fn();
    const unsubscribe = subscribeDraftBuilderLayoutChoices(heard);
    const write = vi.spyOn(localStorage, "setItem").mockImplementation(() => { throw new Error("quota"); });
    try {
      fireEvent.click(within(section()).getByRole("radio", { name: "Stacks" }));
      expect(write).toHaveBeenCalled();
      fireEvent.click(within(section()).getByRole("radio", { name: "Drawer" }));
      expect(within(section()).getByRole("radio", { name: "Stacks" })).toBeChecked();
      expect(within(section()).getByRole("radio", { name: "Drawer" })).toBeChecked();
      expect(within(section()).getByRole("alert")).toHaveTextContent("Could not save the layout");
      const choices = { builderLayout: "stacks", phoneBuilderLayout: "drawer" };
      expect(loadDraftWorkspacePreferences()).toMatchObject(choices);
      expect(heard).toHaveBeenLastCalledWith(choices);
    } finally {
      write.mockRestore();
      unsubscribe();
      cleanup();
      saveDraftBuilderLayoutChoices({ builderLayout: "rail", phoneBuilderLayout: "tabs" });
    }
  });

  it("offers every wide layout and both phone layouts, each with a line of description", () => {
    render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
    const wide = within(section()).getByRole("group", { name: "Desktop and tablet layout" });
    const phone = within(section()).getByRole("group", { name: "Phone layout" });
    expect(within(wide).getAllByRole("radio").map((radio) => radio.getAttribute("value")))
      .toEqual(["rail", "boards", "columns", "stacks", "list", "inspector"]);
    expect(within(phone).getAllByRole("radio").map((radio) => radio.getAttribute("value"))).toEqual(["tabs", "drawer"]);
    expect(within(wide).getByRole("radio", { name: "Deck rail" })).toBeChecked();
    expect(within(wide).getByRole("radio", { name: "Stacks" })).toHaveAccessibleDescription(
      "Mana-value stacks of creatures and other spells, lands in a side rail, the Pool in a tray.",
    );
    expect(within(phone).getByRole("radio", { name: "Tabs" })).toBeChecked();
  });

  it("saves a choice into the builder's own preferences and tells a mounted builder", () => {
    // A board preference the builder saved stays as it was.
    saveDraftBuilderLayoutChoices({ phoneBuilderLayout: "tabs" });
    const heard = vi.fn();
    const unsubscribe = subscribeDraftBuilderLayoutChoices(heard);
    render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);

    fireEvent.click(within(section()).getByRole("radio", { name: "Inspector" }));
    expect(loadDraftWorkspacePreferences().builderLayout).toBe("inspector");
    expect(heard).toHaveBeenLastCalledWith({ builderLayout: "inspector", phoneBuilderLayout: "tabs" });
    expect(within(section()).getByRole("radio", { name: "Inspector" })).toBeChecked();

    fireEvent.click(within(section()).getByRole("radio", { name: "Drawer" }));
    expect(loadDraftWorkspacePreferences()).toMatchObject({ builderLayout: "inspector", phoneBuilderLayout: "drawer" });
    expect(heard).toHaveBeenLastCalledWith({ builderLayout: "inspector", phoneBuilderLayout: "drawer" });
    unsubscribe();
  });

  it("shows the builder's saved choice and follows a change made while it is open", () => {
    saveDraftBuilderLayoutChoices({ builderLayout: "columns" });
    render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
    expect(within(section()).getByRole("radio", { name: "Columns" })).toBeChecked();
    act(() => { saveDraftBuilderLayoutChoices({ builderLayout: "list" }); });
    expect(within(section()).getByRole("radio", { name: "List" })).toBeChecked();
  });

  it("opens at the section with the highlight ring when asked", () => {
    vi.useFakeTimers();
    const scroll = vi.spyOn(HTMLElement.prototype, "scrollIntoView").mockImplementation(() => {});
    const { container } = render(<PreferencesModal onClose={vi.fn()} initialTab="visual" highlight="deck-builder" />);
    const target = container.ownerDocument.querySelector<HTMLElement>('[data-settings-section="deck-builder"]')!;
    expect(target).toHaveClass("shadow-[0_0_0_2px_rgba(56,189,248,0.8),0_0_24px_rgba(56,189,248,0.35)]");
    act(() => { vi.advanceTimersByTime(20); });
    expect(scroll.mock.contexts).toContain(target);
    act(() => { vi.advanceTimersByTime(2000); });
    expect(target).not.toHaveClass("shadow-[0_0_0_2px_rgba(56,189,248,0.8),0_0_24px_rgba(56,189,248,0.35)]");
    vi.useRealTimers();
  });
});
