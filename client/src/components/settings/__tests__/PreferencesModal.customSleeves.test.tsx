import "fake-indexeddb/auto";
import { File as NodeFile } from "node:buffer";
import { webcrypto } from "node:crypto";
import { openDB } from "idb";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { DECK_METADATA_KEY, PREFERENCES_KEY } from "../../../constants/storage";
import { deleteCustomSleeve, listCustomSleeves, readCustomSleeve, renameCustomSleeve, uploadCustomSleeve } from "../../../services/customSleeves";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { installFifoWebLocks, uninstallWebLocks } from "../../../test/helpers/webLocks";
import { SleevePicker } from "../../card/SleevePicker";
import { PreferencesModal } from "../PreferencesModal";

const uploadLabel = "Upload a sleeve image";
const secureMessage = "Custom sleeves need a secure connection (HTTPS or localhost).";
const png = new NodeFile([new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10])], "sleeve.png", { type: "image/png" });

beforeEach(async () => {
  localStorage.clear();
  usePreferencesStore.setState({ defaultSleeve: null, showOpponentsSleeves: true, receiveSharedSleeves: false, shareOwnSleeves: false });
  vi.stubGlobal("isSecureContext", true);
  vi.stubGlobal("crypto", webcrypto);
  installFifoWebLocks();
  for (const { hash } of await listCustomSleeves()) await deleteCustomSleeve(hash);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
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

it("offers a separate, persisted opt-in below the opponent sleeves checkbox", async () => {
  const user = userEvent.setup();
  render(<PreferencesModal onClose={vi.fn()} initialTab="visual" />);
  const opponents = screen.getByRole("checkbox", { name: "Show opponents' sleeves" });
  const shared = screen.getByRole("checkbox", { name: "Show other players' custom sleeve images in private P2P games from the multiplayer lobby" });
  expect(opponents.compareDocumentPosition(shared) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(shared).not.toBeChecked();
  await user.click(shared);
  expect(shared).toBeChecked();
  expect(opponents).toBeChecked();
  expect(JSON.parse(localStorage.getItem(PREFERENCES_KEY)!).state.receiveSharedSleeves).toBe(true);
});

it("explains who sees shared copies and flags a legacy image when mount backfill fails", async () => {
  const db = await openDB("phase-custom-sleeves", 3);
  try {
    const txn = db.transaction(["images", "names", "shares"], "readwrite");
    await Promise.all([
      txn.objectStore("images").add(png, "ready"),
      txn.objectStore("names").add({ defaultName: "Ready sleeve" }, "ready"),
      txn.objectStore("shares").add({ type: "ready", image: png }, "ready"),
      txn.objectStore("images").add(png, "legacy"),
      txn.objectStore("names").add({ defaultName: "Legacy sleeve" }, "legacy"),
      txn.done,
    ]);
  } finally {
    db.close();
  }

  render(<PreferencesModal onClose={vi.fn()} initialTab="data" />);
  const section = within(screen.getByRole("region", { name: "Custom sleeves" }));
  expect(section.getByText(
    "When you share, the game host receives and relays your sleeve images. Other players see them only if they enable receiving. This applies to private P2P games started from the multiplayer lobby, excluding draft matches.",
  )).toBeInTheDocument();
  const note = "This image can't be shared with other players from this browser. They'll see your pattern and color.";
  const legacy = (await section.findByRole("textbox", { name: "Rename Legacy sleeve" })).closest("li")!;
  const ready = section.getByRole("textbox", { name: "Rename Ready sleeve" }).closest("li")!;
  expect(await within(legacy).findByText(note)).toBeInTheDocument();
  expect(within(ready).queryByText(note)).toBeNull();
});

it("keeps a focused rename and its draft across a list refresh", async () => {
  await uploadCustomSleeve(png as unknown as File);
  const [{ hash }] = await listCustomSleeves();
  const user = userEvent.setup();
  render(<PreferencesModal onClose={vi.fn()} initialTab="data" />);
  const input = await screen.findByRole("textbox", { name: "Rename sleeve" });
  await user.clear(input);
  await user.type(input, "My draft");

  await act(async () => { await renameCustomSleeve(hash, "Refreshed"); });
  expect(await screen.findByRole("textbox", { name: "Rename Refreshed" })).toBe(input);
  expect(input).toHaveFocus();
  expect(input).toHaveValue("My draft");
  await user.type(input, " name{Enter}");
  expect(await screen.findByRole("textbox", { name: "Rename My draft name" })).toHaveValue("My draft name");
});

it("offers and persists owner consent beside the custom sleeve upload", async () => {
  const user = userEvent.setup();
  render(<PreferencesModal onClose={vi.fn()} initialTab="data" />);
  const section = within(screen.getByRole("region", { name: "Custom sleeves" }));
  expect(section.getByLabelText(uploadLabel)).toBeInTheDocument();
  const sharing = section.getByRole("checkbox", {
    name: "Share my custom sleeve images in private P2P games",
  });
  expect(section.getByText("When you share, the game host receives and relays your sleeve images. Other players see them only if they enable receiving. This applies to private P2P games started from the multiplayer lobby, excluding draft matches.")).toBeInTheDocument();
  expect(sharing).not.toBeChecked();
  await user.click(sharing);
  expect(sharing).toBeChecked();
  expect(JSON.parse(localStorage.getItem(PREFERENCES_KEY)!).state.shareOwnSleeves).toBe(true);
  expect(usePreferencesStore.getState().receiveSharedSleeves).toBe(false);
  await user.click(sharing);
  expect(sharing).not.toBeChecked();
  expect(JSON.parse(localStorage.getItem(PREFERENCES_KEY)!).state.shareOwnSleeves).toBe(false);
});
