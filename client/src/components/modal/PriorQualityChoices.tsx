import type { PlayerId } from "../../adapter/types.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";

export function PriorQualityChoices({ choices }: { choices?: [PlayerId, string][] }) {
  if (!choices?.length) return null;

  return (
    <ul className="mx-auto mb-4 w-full max-w-sm px-6 text-sm">
      {choices.map(([seat, answer]) => (
        <li key={seat}>{getPlayerDisplayName(seat, undefined, "seat")} · {answer}</li>
      ))}
    </ul>
  );
}
