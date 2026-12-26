import { useMemo, useReducer } from "react";

function announce(previous: { id: number; text: string }, text: string) {
  return { id: previous.id + 1, text };
}

export function useLiveAnnouncement() {
  const [{ id, text }, setAnnouncement] = useReducer(announce, { id: 0, text: "" });
  // Keep the live region mounted, replacing its child even when the words repeat.
  const content = useMemo(() => text && <span key={id}>{text}</span>, [id, text]);
  return [content, setAnnouncement] as const;
}
