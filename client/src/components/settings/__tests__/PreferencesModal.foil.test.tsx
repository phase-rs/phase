import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore";
import { PreferencesModal } from "../PreferencesModal";

vi.mock("../../../services/backup", () => ({
  downloadBackup: vi.fn(),
  importBackupFromFile: vi.fn(),
}));

beforeEach(() => {
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  localStorage.removeItem("phase-preferences");
});

afterEach(() => {
  cleanup();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  localStorage.removeItem("phase-preferences");
});

it("lets the viewer toggle foil in Visual and describes reduced motion accessibly", async () => {
  const modal = render(<PreferencesModal onClose={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", { name: "Visual" }));
  expect(screen.getByText("Foil cards")).toBeInTheDocument();
  const checkbox = screen.getByRole("checkbox", { name: "Show foil effects" });
  expect(checkbox).toHaveAccessibleDescription(
    "Off shows foil cards plain. With reduced motion on, foil stays but holds still.",
  );
  expect(checkbox).toBeChecked();

  fireEvent.click(checkbox);
  expect(checkbox).not.toBeChecked();
  expect(usePreferencesStore.getState().showOwnerPrintings).toBe(true);
  const saved = localStorage.getItem("phase-preferences")!;
  modal.unmount();
  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  localStorage.setItem("phase-preferences", saved);
  await act(async () => { await usePreferencesStore.persist.rehydrate(); });

  render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
  const reopened = screen.getByRole("checkbox", { name: "Show foil effects" });
  expect(reopened).not.toBeChecked();
  fireEvent.click(reopened);
  expect(reopened).toBeChecked();
  expect(usePreferencesStore.getState().showFoilEffects).toBe(true);
});

it("persists the single art-crop switch, which drives the battlefield display too", async () => {
  const modal = render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
  const toggle = screen.getByRole("switch", { name: "Use art-crop" });
  expect(toggle).toBeChecked();
  fireEvent.click(toggle);
  expect(usePreferencesStore.getState().fullCardArtCrop).toBe(false);
  // One switch drives every card surface (83a269a), so the battlefield follows it.
  expect(usePreferencesStore.getState().battlefieldCardDisplay).toBe("full_card");
  const saved = localStorage.getItem("phase-preferences")!;
  modal.unmount();

  usePreferencesStore.setState(usePreferencesStore.getInitialState());
  localStorage.setItem("phase-preferences", saved);
  await act(async () => { await usePreferencesStore.persist.rehydrate(); });

  render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
  const reopened = screen.getByRole("switch", { name: "Use art-crop" });
  expect(reopened).not.toBeChecked();
  fireEvent.click(reopened);
  expect(usePreferencesStore.getState().fullCardArtCrop).toBe(true);
  expect(usePreferencesStore.getState().battlefieldCardDisplay).toBe("art_crop");
});

it("moves the old battlefield toggle to full cards when restoring preferences", async () => {
  localStorage.setItem("phase-preferences", JSON.stringify({
    version: 42,
    state: { battlefieldCardDisplay: "full_card" },
  }));
  await act(async () => { await usePreferencesStore.persist.rehydrate(); });

  expect(usePreferencesStore.getState()).toMatchObject({
    battlefieldCardDisplay: "art_crop",
    fullCardArtCrop: false,
  });
});
