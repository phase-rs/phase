import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { BracketPicker } from "../BracketPicker";

afterEach(cleanup);

describe("BracketPicker", () => {
  it("renders an Unrated chip plus 1..5", () => {
    render(<BracketPicker value={null} onChange={() => {}} />);
    expect(screen.getByRole("button", { name: "Unrated" })).toBeInTheDocument();
    for (const tier of ["1 Exhibition", "2 Battlecruiser", "3 Clash", "4 High-Power", "5 Unlimited"]) {
      expect(screen.getByRole("button", { name: tier })).toBeInTheDocument();
    }
    expect(screen.queryByRole("button", { name: "5 cEDH" })).not.toBeInTheDocument();
  });

  it("marks the active chip with aria-pressed=true (Unrated when value is null)", () => {
    render(<BracketPicker value={null} onChange={() => {}} />);
    expect(screen.getByRole("button", { name: "Unrated" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "3 Clash" })).toHaveAttribute("aria-pressed", "false");
  });

  it("marks the active chip with aria-pressed=true (numeric when value is set)", () => {
    render(<BracketPicker value={3} onChange={() => {}} />);
    expect(screen.getByRole("button", { name: "Unrated" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "3 Clash" })).toHaveAttribute("aria-pressed", "true");
  });

  it("clicking a numeric chip emits that bracket", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(<BracketPicker value={null} onChange={onChange} />);

    await user.click(screen.getByRole("button", { name: "4 High-Power" }));

    expect(onChange).toHaveBeenCalledWith(4);
  });

  it("clicking Unrated emits null", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(<BracketPicker value={3} onChange={onChange} />);

    await user.click(screen.getByRole("button", { name: "Unrated" }));

    expect(onChange).toHaveBeenCalledWith(null);
  });
});
