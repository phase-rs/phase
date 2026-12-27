import { createContext, useContext } from "react";

export interface DialogPeekContext {
  peeked: boolean;
  togglePeek: () => void;
  setPeeked: (value: boolean) => void;
}

export const DialogPeekCtx = createContext<DialogPeekContext | null>(null);

/** Whether a blocking overlay is covering the game board. */
export const BoardBlockingOverlayContext = createContext(false);

/** Set around the engine's prompts, the only dialogs that ignore Escape while
 *  their answer is in flight. */
export const PromptDialogCtx = createContext(false);

export function useOptionalDialogPeek(): DialogPeekContext | null {
  return useContext(DialogPeekCtx);
}

export function useDialogPeek(): DialogPeekContext {
  const ctx = useContext(DialogPeekCtx);
  if (!ctx) {
    throw new Error("useDialogPeek must be used inside a DialogHost");
  }
  return ctx;
}
