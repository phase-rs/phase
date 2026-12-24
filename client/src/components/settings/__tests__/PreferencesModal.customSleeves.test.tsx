import { File as NodeFile } from "node:buffer";
import { webcrypto } from "node:crypto";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { DECK_METADATA_KEY } from "../../../constants/storage";
import { deleteCustomSleeve, listCustomSleeves, readCustomSleeve } from "../../../services/customSleeves";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { installFifoWebLocks, uninstallWebLocks } from "../../../test/helpers/webLocks";
import { SleevePicker } from "../../card/SleevePicker";
import { PreferencesModal } from "../PreferencesModal";

const uploadLabel = "Upload a sleeve image";
const secureMessage = "Custom sleeves need a secure connection (HTTPS or localhost).";
const png = new NodeFile([new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10])], "sleeve.png", { type: "image/png" });

beforeEach(async () => {
  localStorage.clear();
  usePreferencesStore.setState({ defaultSleeve: null });
  vi.stubGlobal("isSecureContext", true);
  vi.stubGlobal("crypto", webcrypto);
  installFifoWebLocks();
  for (const { hash } of await listCustomSleeves()) await deleteCustomSleeve(hash);
  vi.stubGlobal("createImageBitmap", vi.fn().mockResolvedValue({ width: 488, height: 680, close: vi.fn() }));
});

afterEach(() => {
  cleanup();
  uninstallWebLocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each([
  [false, "Upload custom images in Settings → Data"],
  [true, "Manage custom images in Settings → Data"],
])("switches the open Settings modal to Data with images = %s", async (hasImages, label) => {
  const user = userEvent.setup();
  render(<PreferencesModal onClose={vi.fn()} initialTab={hasImages ? "data" : "visual"} />);
  const dialog = screen.getByRole("dialog", { name: "Settings" });
  const dataTab = within(dialog).getByRole("button", { name: "Data" });
  if (hasImages) {
    fireEvent.change(within(dialog).getByLabelText(uploadLabel), { target: { files: [png] } });
    await within(dialog).findByRole("button", { name: "Delete sleeve" });
    await user.click(within(dialog).getByRole("button", { name: "Visual" }));
  }

  await user.click(await within(dialog).findByRole("button", { name: label }));
  expect(screen.getAllByRole("dialog", { name: "Settings" })).toEqual([dialog]);
  expect(within(dialog).getByRole("region", { name: "Custom sleeves" })).toBeInTheDocument();
  expect(dataTab).toHaveFocus();
});

it("uploads in Data, lists the image in both pickers, and confirms deletion with affected selections", async () => {
  const user = userEvent.setup();
  const settings = render(<PreferencesModal onClose={vi.fn()} initialTab="data" />);
  const section = screen.getByRole("region", { name: "Custom sleeves" });
  fireEvent.change(within(section).getByLabelText(uploadLabel), { target: { files: [png] } });
  const deleteButton = await within(section).findByRole("button", { name: "Delete sleeve" });
  expect(section.querySelector("img")?.getAttribute("src")).toMatch(/^blob:/);
  const [{ hash }] = await listCustomSleeves();
  expect(usePreferencesStore.getState().defaultSleeve).toBeNull();

  settings.unmount();
  const onProfileChange = vi.fn();
  const onDeckChange = vi.fn();
  const pickers = render(
    <>
      <SleevePicker value={null} onChange={onProfileChange} />
      <SleevePicker value={null} onChange={onDeckChange} deck />
    </>,
  );
  expect(screen.queryByLabelText(uploadLabel)).toBeNull();
  expect(screen.getByRole("radio", { name: "Use profile default" })).toBeInTheDocument();
  const [profile, deck] = screen.getAllByRole("radiogroup", { name: "Your image" });
  await user.click(await within(profile).findByRole("radio", { name: "sleeve" }));
  await user.click(await within(deck).findByRole("radio", { name: "sleeve" }));
  expect(onProfileChange).toHaveBeenCalledWith({ pattern: "Panel", color: "#171e2a", custom: hash });
  expect(onDeckChange).toHaveBeenCalledWith({ pattern: "Panel", color: "#171e2a", custom: hash });
  pickers.unmount();

  usePreferencesStore.setState({ defaultSleeve: { pattern: "Panel", color: "#171e2a", custom: hash } });
  localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
    "Moss Deck": { addedAt: 1, sleeve: { choice: { custom: hash }, updatedAt: 1 } },
  }));
  const reopened = render(<PreferencesModal onClose={vi.fn()} initialTab="data" />);
  expect(deleteButton).not.toBeInTheDocument();
  await user.click(await screen.findByRole("button", { name: "Delete sleeve" }));
  const confirm = screen.getByRole("alertdialog", { name: "Delete custom sleeve?" });
  expect(confirm).toHaveTextContent("Profile sleeve and Moss Deck");
  await user.click(within(confirm).getByRole("button", { name: "Delete sleeve" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Delete sleeve" })).toBeNull());
  await expect(readCustomSleeve([hash])).resolves.toBeUndefined();
  reopened.unmount();

  render(<SleevePicker value={{ pattern: "Panel", color: "#171e2a", custom: hash }} onChange={vi.fn()} deck />);
  expect(screen.getByRole("radio", { name: "Panel", checked: true })).toBeInTheDocument();
  expect(screen.queryByRole("radio", { name: "sleeve" })).toBeNull();
});

it.each(["missing subtle", "missing locks", "insecure window"])("disables upload and shows the secure connection message with %s", (cause) => {
  const open = vi.spyOn(indexedDB, "open");
  if (cause === "missing subtle") vi.stubGlobal("crypto", {});
  if (cause === "missing locks") uninstallWebLocks();
  if (cause === "insecure window") vi.stubGlobal("isSecureContext", false);

  render(<PreferencesModal onClose={vi.fn()} initialTab="data" />);
  const upload = screen.getByLabelText(uploadLabel);
  expect(upload).toBeDisabled();
  expect(upload).toHaveAccessibleDescription(secureMessage);
  expect(createImageBitmap).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
});

it("renames on Enter or blur, cancels on Escape, and restores the default when cleared", async () => {
  const user = userEvent.setup();
  const onClose = vi.fn();
  render(
    <>
      <PreferencesModal onClose={onClose} initialTab="data" />
      <SleevePicker value={null} onChange={vi.fn()} deck />
    </>,
  );
  const section = screen.getByRole("region", { name: "Custom sleeves" });
  const picker = screen.getByRole("radiogroup", { name: "Your image" });
  fireEvent.change(within(section).getByLabelText(uploadLabel), { target: { files: [png] } });
  const input = await within(section).findByRole("textbox", { name: "Rename sleeve" });
  expect(input).toHaveValue("sleeve");

  await user.clear(input);
  await user.type(input, "Moonrise{Enter}");
  await within(picker).findByRole("radio", { name: "Moonrise" });
  const renamed = within(section).getByRole("textbox", { name: "Rename Moonrise" });
  await user.clear(renamed);
  await user.type(renamed, "Unsaved{Escape}");
  expect(renamed).toHaveValue("Moonrise");
  expect(renamed).not.toHaveFocus();
  expect(onClose).not.toHaveBeenCalled();
  expect((await listCustomSleeves())[0].name).toBe("Moonrise");

  await user.clear(renamed);
  await user.tab();
  await within(picker).findByRole("radio", { name: "sleeve" });
  expect(within(section).getByRole("textbox", { name: "Rename sleeve" })).toHaveValue("sleeve");
});
