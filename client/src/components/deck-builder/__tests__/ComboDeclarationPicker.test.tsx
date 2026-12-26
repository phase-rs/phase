import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ComboDeclarationPicker } from "../ComboDeclarationPicker";

afterEach(cleanup);

describe("ComboDeclarationPicker", () => {
  it("emits each primary declaration and tracks the active option", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(<ComboDeclarationPicker value={{ kind: "undeclared" }} onChange={onChange} />);

    expect(screen.getByRole("button", { name: "Not answered" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await user.click(screen.getByRole("button", { name: "None intended" }));
    await user.click(screen.getByRole("button", { name: "Intended" }));
    await user.click(screen.getByRole("button", { name: "Not answered" }));

    expect(onChange).toHaveBeenNthCalledWith(1, { kind: "none_intended" });
    expect(onChange).toHaveBeenNthCalledWith(2, { kind: "intended", window: null });
    expect(onChange).toHaveBeenNthCalledWith(3, { kind: "undeclared" });
  });

  it("asks no follow-up for an intended combo and emits an unstated window", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const { rerender } = render(
      <ComboDeclarationPicker value={{ kind: "none_intended" }} onChange={onChange} />,
    );
    await user.click(screen.getByRole("button", { name: "Intended" }));
    expect(onChange).toHaveBeenCalledWith({ kind: "intended", window: null });

    rerender(
      <ComboDeclarationPicker value={{ kind: "intended", window: null }} onChange={onChange} />,
    );
    expect(screen.getByRole("button", { name: "Intended" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getAllByRole("button")).toHaveLength(3);
    expect(screen.getAllByRole("group")).toHaveLength(1);
    expect(screen.queryByRole("group", { name: "When can it assemble?" })).toBeNull();
  });

  it.each(["early_game", "late_game"] as const)(
    "keeps Intended pressed for a saved %s answer and re-picks it as unstated",
    async (saved) => {
      const user = userEvent.setup();
      const onChange = vi.fn();
      render(
        <ComboDeclarationPicker value={{ kind: "intended", window: saved }} onChange={onChange} />,
      );
      expect(screen.getByRole("button", { name: "Intended" })).toHaveAttribute("aria-pressed", "true");
      expect(screen.getByRole("button", { name: "Not answered" })).toHaveAttribute("aria-pressed", "false");
      expect(screen.getByRole("button", { name: "None intended" })).toHaveAttribute("aria-pressed", "false");
      expect(screen.getAllByRole("group")).toHaveLength(1);

      await user.click(screen.getByRole("button", { name: "Intended" }));
      expect(onChange).toHaveBeenLastCalledWith({ kind: "intended", window: null });
    },
  );
});
