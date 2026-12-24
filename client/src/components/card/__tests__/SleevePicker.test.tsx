import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";

import { DEFAULT_SLEEVE, PATTERNS, sleeveAsset, type ProfileSleeve } from "../../../services/sleeves";
import { SleevePicker } from "../SleevePicker";

const hash = "a".repeat(64);
const { useCustomSleeveImages } = vi.hoisted(() => ({ useCustomSleeveImages: vi.fn() }));
vi.mock("../../../hooks/useCustomSleeveImages", () => ({ useCustomSleeveImages }));

afterEach(cleanup);

it("chooses patterns, preset colors and local images independently", async () => {
  const user = userEvent.setup();
  useCustomSleeveImages.mockReturnValue([{ hash, url: "blob:night-sky", name: "Night sky" }]);
  const onChange = vi.fn();
  const { container, rerender } = render(<SleevePicker value={null} onChange={onChange} />);
  const group = screen.getByRole("radiogroup", { name: "Profile sleeve" });
  const fallback = within(group).getByRole("radio", { name: "Default card back" });
  expect(fallback).toBeChecked();
  expect(Array.from(container.querySelectorAll("img"), (img) => img.getAttribute("src")))
    .toEqual([...PATTERNS.map((pattern) => sleeveAsset(pattern, DEFAULT_SLEEVE.color)), "blob:night-sky"]);

  const imageGroup = screen.getByRole("radiogroup", { name: "Your image" });
  const image = within(imageGroup).getByRole("radio", { name: "Night sky" });
  await user.click(image);
  expect(onChange).toHaveBeenNthCalledWith(1, { ...DEFAULT_SLEEVE, custom: hash });
  rerender(<SleevePicker value={{ ...DEFAULT_SLEEVE, custom: hash }} onChange={onChange} />);
  expect(image).toBeChecked();
  await user.click(within(group).getByRole("radio", { name: "Waves" }));
  expect(onChange).toHaveBeenNthCalledWith(2, { pattern: "Waves", color: DEFAULT_SLEEVE.color, custom: hash });
  await user.click(within(screen.getByRole("radiogroup", { name: "Color" })).getByRole("radio", { name: "Frost" }));
  expect(onChange).toHaveBeenNthCalledWith(3, { pattern: "Panel", color: "#c5dce4", custom: hash });
  await user.click(within(imageGroup).getByRole("radio", { name: "None" }));
  expect(onChange).toHaveBeenNthCalledWith(4, DEFAULT_SLEEVE);
  await user.click(fallback);
  expect(onChange).toHaveBeenNthCalledWith(5, null);
});

it("opens the inline custom color picker, commits hex once and discards an edit on deck change", async () => {
  useCustomSleeveImages.mockReturnValue([]);
  const onChange = vi.fn();
  const { rerender } = render(<SleevePicker key="first" deck value={DEFAULT_SLEEVE} onChange={onChange} />);
  const toggle = screen.getByRole("button", { name: "Custom color" });
  expect(toggle).toHaveAttribute("aria-expanded", "false");
  fireEvent.click(toggle);
  const input = screen.getByRole("textbox", { name: "Hex color" });
  fireEvent.change(input, { target: { value: "345" } });
  const panel = within(screen.getByRole("radio", { name: "Panel" })).getByRole("presentation");
  expect(panel).toHaveAttribute("src", sleeveAsset("Panel", "#334455"));
  expect(onChange).not.toHaveBeenCalled();
  await act(async () => { fireEvent.keyDown(input, { key: "Enter" }); });
  expect(onChange).toHaveBeenCalledExactlyOnceWith({ pattern: "Panel", color: "#334455" });

  fireEvent.change(input, { target: { value: "#abcdef" } });
  fireEvent.click(toggle);
  expect(panel).toHaveAttribute("src", sleeveAsset("Panel", DEFAULT_SLEEVE.color));

  fireEvent.click(toggle);
  fireEvent.change(screen.getByRole("textbox", { name: "Hex color" }), { target: { value: "#abcdef" } });
  rerender(<SleevePicker key="second" deck value={null} onChange={onChange} />);
  expect(screen.queryByRole("textbox", { name: "Hex color" })).toBeNull();
  expect(onChange).toHaveBeenCalledOnce();
});

it("uses a single pattern-grid tab stop and wraps arrow-key selection", async () => {
  const user = userEvent.setup();
  useCustomSleeveImages.mockReturnValue([]);
  const onChange = vi.fn<(choice: ProfileSleeve) => void>();
  const { rerender } = render(<SleevePicker deck value={null} onChange={onChange} />);
  const group = screen.getByRole("radiogroup", { name: "Deck sleeve" });
  const first = within(group).getByRole("radio", { name: "Use profile default" });
  const last = within(group).getByRole("radio", { name: "Lattice" });
  await user.tab();
  expect(first).toHaveFocus();
  expect(last).toHaveAttribute("tabindex", "-1");
  await user.keyboard("{ArrowLeft}");
  expect(last).toHaveFocus();
  expect(onChange).toHaveBeenNthCalledWith(1, { ...DEFAULT_SLEEVE, pattern: "Lattice" });

  rerender(<SleevePicker deck value={{ ...DEFAULT_SLEEVE, pattern: "Lattice" }} onChange={onChange} />);
  expect(last).toBeChecked();
  expect(last).toHaveAttribute("tabindex", "0");
  await user.keyboard("{ArrowDown}");
  expect(first).toHaveFocus();
  expect(onChange).toHaveBeenNthCalledWith(2, null);
});

it("shows saving status and retains the selection when saving fails", async () => {
  const user = userEvent.setup();
  useCustomSleeveImages.mockReturnValue([]);
  let rejectSave!: (error: Error) => void;
  const onChange = vi.fn(() => new Promise<void>((_resolve, reject) => { rejectSave = reject; }));
  render(<SleevePicker value={DEFAULT_SLEEVE} onChange={onChange} />);
  await user.click(screen.getByRole("radio", { name: "Slash" }));
  expect(screen.getByRole("status")).toHaveTextContent("Saving sleeve…");
  await user.click(screen.getByRole("radio", { name: "Moss" }));
  expect(onChange).toHaveBeenCalledOnce();
  rejectSave(new Error("storage"));
  expect(await screen.findByRole("alert")).toHaveTextContent("The sleeve could not be saved on this device.");
  expect(screen.getByRole("radio", { name: "Panel" })).toBeChecked();
  expect(screen.queryByRole("status")).toBeNull();
});
