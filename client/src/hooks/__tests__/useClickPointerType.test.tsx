import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useClickPointerType } from "../useClickPointerType.ts";

function Surface({ inspect }: { inspect: (input?: string) => void }) {
  const click = useClickPointerType();
  return <button type="button" {...click.handlers} onClick={(event) => inspect(click.takePointerType(event))} />;
}

describe("useClickPointerType", () => {
  afterEach(cleanup);

  const touch = { pointerId: 1, pointerType: "touch" };
  const mouse = { pointerId: 2, pointerType: "mouse" };

  it.each([[touch, mouse], [mouse, touch]])(
    "uses each completed press when %o releases first",
    (first, second) => {
      const inspect = vi.fn();
      render(<Surface inspect={inspect} />);
      const button = screen.getByRole("button");
      fireEvent.pointerDown(button, touch);
      fireEvent.pointerDown(button, mouse);
      for (const pointer of [first, second]) {
        fireEvent.pointerUp(button, pointer);
        fireEvent(button, new PointerEvent("click", { bubbles: true, detail: 1, pointerType: "mouse" }));
        expect(inspect).toHaveBeenLastCalledWith(pointer.pointerType);
      }
    },
  );

  it.each(["before", "after"])("keeps a touch when the mouse cancels %s the lift", (order) => {
    const inspect = vi.fn();
    render(<Surface inspect={inspect} />);
    const button = screen.getByRole("button");
    fireEvent.pointerDown(button, touch);
    fireEvent.pointerDown(button, mouse);
    if (order === "before") fireEvent.pointerCancel(button, mouse);
    fireEvent.pointerUp(button, touch);
    if (order === "after") fireEvent.pointerCancel(button, mouse);
    fireEvent.click(button, { detail: 1 });
    expect(inspect).toHaveBeenCalledWith("touch");
  });
});
