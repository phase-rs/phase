import { createContext } from "react";

/**
 * True while the stack panel plays its exit because the stack emptied. The panel's cards keep
 * their last props while they leave with it (AnimatePresence retains them), and their own
 * presence never sees the panel's exit, so this is how an open ability bubble, drawn in the
 * board layer outside the panel, learns to fade out with it.
 */
export const StackPanelLeavingContext = createContext(false);
