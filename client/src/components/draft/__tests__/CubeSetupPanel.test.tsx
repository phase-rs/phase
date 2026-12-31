import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CubeSetupPanel } from "../CubeSetupPanel";

describe("CubeSetupPanel minimum deck size", () => {
  afterEach(cleanup);

  it("shows the engine floor without normalizing the submitted configuration", async () => {
    const user = userEvent.setup();
    const onStart = vi.fn();
    const { rerender } = render(
      <CubeSetupPanel onStart={onStart} minimumDeckSize={73} />,
    );

    const minimum = screen.getByRole("spinbutton", { name: "Min Deck" });
    expect(minimum).toHaveValue(73);
    expect(minimum).toHaveValue(73);

    rerender(<CubeSetupPanel onStart={onStart} minimumDeckSize={97} />);
    expect(minimum).toHaveValue(97);

    await user.type(
      screen.getByPlaceholderText(/1 Lightning Bolt/),
      "1 Lightning Bolt",
    );
    await user.click(screen.getByRole("button", { name: "Start Cube Draft" }));

    expect(onStart).toHaveBeenCalledWith(expect.objectContaining({
      settings: expect.objectContaining({ min_deck_size: 40 }),
    }));
  });

  it("defaults to a positive floor and disables submission while pending", async () => {
    const user = userEvent.setup();
    const onStart = vi.fn();
    const { rerender } = render(<CubeSetupPanel onStart={onStart} />);

    const minimum = screen.getByRole("spinbutton", { name: "Min Deck" });
    fireEvent.change(minimum, { target: { value: "0" } });
    expect(minimum).toHaveValue(1);
    await user.type(screen.getByPlaceholderText(/1 Lightning Bolt/), "1 Opt");

    rerender(<CubeSetupPanel onStart={onStart} disabled />);
    expect(screen.getByRole("button", { name: "Start Cube Draft" })).toBeDisabled();
  });
});
describe("CubeSetupPanel start refusal", () => {
  afterEach(cleanup);

  // The draft WASM throws a cube it cannot admit as a plain string in the
  // engine's words; the solo start shows it, count and limit included, and the
  // panel stays ready for another try.
  it("shows a cube the engine refuses in the engine's words", async () => {
    const user = userEvent.setup();
    const message = "Failed to resolve addable cards: too many custom addable cards: 1001 (at most 1000)";
    const onStart = vi.fn(() => Promise.reject(message));
    render(<CubeSetupPanel onStart={onStart} />);
    await user.type(screen.getByPlaceholderText(/1 Lightning Bolt/), "1 Opt");
    await user.click(screen.getByRole("button", { name: "Start Cube Draft" }));

    expect(onStart).toHaveBeenCalledOnce();
    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start Cube Draft" })).toBeEnabled();
  });

  it("F5: rejects fractional Packs input and blocks submission before lobby installation", async () => {
    const user = userEvent.setup();
    const onStart = vi.fn();
    render(<CubeSetupPanel onStart={onStart} startLabel="Create Pod" />);

    await user.type(screen.getByPlaceholderText(/1 Lightning Bolt/), "1 Opt");
    const packs = screen.getByRole("spinbutton", { name: "Packs" });
    fireEvent.change(packs, { target: { value: "2.5" } });

    expect(
      screen.getByText("Seats, packs, pack size, and minimum deck size must be whole numbers."),
    ).toBeInTheDocument();
    const createButton = screen.getByRole("button", { name: "Create Pod" });
    expect(createButton).toBeDisabled();
    fireEvent.click(createButton);
    expect(onStart).not.toHaveBeenCalled();

    // Restoring a whole number re-enables submission and passes the exact integer.
    fireEvent.change(packs, { target: { value: "4" } });
    expect(createButton).toBeEnabled();
    await user.click(createButton);
    expect(onStart).toHaveBeenCalledWith(expect.objectContaining({
      settings: expect.objectContaining({ pack_count: 4 }),
    }));
  });
});
