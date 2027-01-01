import { useEffect, useRef, useState, type ReactNode } from "react";

import type { FreeEntry } from "../../adapter/types.ts";
import { ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";

interface NumberEntryProps {
  contract: FreeEntry;
  title: string;
  subtitle: string;
  inputClassName?: string;
  submitLabel?: string;
  onSubmit: (value: number) => void;
  secondaryAction?: ReactNode;
  children?: ReactNode;
}

/** CR 107.1a/b: free-entry numeric prompt, rendered and bounded entirely from
 *  the engine's published contract.
 *
 *  The engine validates the submitted answer authoritatively against the same
 *  bounds, so this check can only ever agree with it. Deriving the bounds
 *  locally instead would make the client a second authority, free to reject a
 *  value the engine accepts and to drift when the engine's domain changes. */
export function NumberEntry({
  contract: { min, max },
  title,
  subtitle,
  inputClassName = "w-40",
  submitLabel,
  onSubmit,
  secondaryAction,
  children,
}: NumberEntryProps) {
  const [value, setValue] = useState(String(min));
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  const parsed = /^\d+$/.test(value.trim()) ? Number(value.trim()) : null;
  const valid =
    parsed !== null &&
    Number.isSafeInteger(parsed) &&
    parsed >= min &&
    parsed <= max;

  const confirm = () => {
    if (valid) {
      onSubmit(parsed);
    }
  };

  return (
    <ChoiceOverlay
      title={title}
      subtitle={subtitle}
      footer={
        <>
          <ConfirmButton label={submitLabel} onClick={confirm} disabled={!valid} />
          {secondaryAction}
        </>
      }
    >
      {children}
      <input
        aria-label={submitLabel ?? title}
        ref={inputRef}
        type="text"
        inputMode="numeric"
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && valid) {
            e.preventDefault();
            confirm();
          }
        }}
        className={`${inputClassName} rounded-lg border-2 border-gray-600 bg-gray-900/90 px-4 py-3 text-center text-xl text-white outline-none transition focus:border-cyan-400`}
      />
    </ChoiceOverlay>
  );
}
