import { cleanup, fireEvent, render, waitForElementToBeRemoved } from "@testing-library/react";
import { AnimatePresence } from "framer-motion";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DialogShell } from "../DialogShell.tsx";

/**
 * Matt's review of PR #12123 (F4) found the Escape keydown listener gated
 * only on `onClose`, so a departing dialog kept answering Escape during its
 * exit and could invoke `onClose` a second time. Spying on window listener
 * add/remove counts doesn't establish that: a cleanup that removes the wrong
 * callback, or an unrelated keydown listener elsewhere, would pass those
 * counts too. This drives a real `AnimatePresence` lifecycle and counts the
 * actual `onClose` invocations across presence, exit and re-presentation.
 */
function Harness({ onClose }: { onClose: () => void }) {
  const [open, setOpen] = useState(true);
  return (
    <>
      <button onClick={() => setOpen(true)}>reopen</button>
      <AnimatePresence>
        {open && (
          <DialogShell
            key="harness-dialog"
            title="Choose a mode"
            onClose={() => {
              onClose();
              setOpen(false);
            }}
          >
            Choices
          </DialogShell>
        )}
      </AnimatePresence>
    </>
  );
}

describe("DialogShell Escape gating", () => {
  afterEach(() => cleanup());

  it("stops answering Escape once exit starts, and resumes after re-presentation", async () => {
    const onClose = vi.fn();
    const { getByRole } = render(<Harness onClose={onClose} />);
    const dialog = getByRole("dialog", { name: "Choose a mode" });

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    // Still mounted mid-exit (AnimatePresence keeps the departing node
    // around for its exit animation): a second Escape here must not reach
    // this now-retired shell's onClose a second time.
    expect(dialog).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    await waitForElementToBeRemoved(dialog);

    // Re-presented after a full exit: Escape must work again exactly once.
    fireEvent.click(getByRole("button", { name: "reopen" }));
    const secondDialog = getByRole("dialog", { name: "Choose a mode" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);

    // toBeInTheDocument, not queryByRole: once exit starts this dialog's
    // ancestor gets aria-hidden (DialogShell.tsx), which drops it from the
    // default accessible-tree query immediately, well before it actually
    // leaves the DOM. vi.waitFor (not waitForElementToBeRemoved) tolerates
    // the node already being gone by the time this line runs.
    await vi.waitFor(() => expect(secondDialog).not.toBeInTheDocument());
  });
});
