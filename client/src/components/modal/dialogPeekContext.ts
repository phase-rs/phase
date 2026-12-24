import { createContext, useContext } from "react";

export interface DialogPeekContext {
  peeked: boolean;
  togglePeek: () => void;
  setPeeked: (value: boolean) => void;
}

export const DialogPeekCtx = createContext<DialogPeekContext | null>(null);

/** Set around the dialogs the player opens, which keep answering Escape while
 *  an answered prompt is out of reach. */
export const ViewerDialogCtx = createContext(false);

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
