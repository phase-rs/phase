import { Fragment, type ReactNode } from "react";

// Translations only ever see these placeholders, never a player's name, so
// nothing in a name can pass for the cost or for another part of the sentence.
// <bdi> keeps direction controls in a name from reordering the text around it.
// Its box is never wider than the label, and clips a name that cannot wrap.
export const slots = { player: "\uE000", cost: "\uE001" };
export function fill(sentence: string, player: string, cost?: ReactNode) {
  return (
    <span>
      {sentence.split(/([\uE000\uE001])/).map((part, i) =>
        part === slots.player ? <bdi key={i} className="inline-block max-w-full overflow-clip [overflow-wrap:anywhere]">{player}</bdi>
          : part === slots.cost ? <Fragment key={i}>{cost}</Fragment> : part)}
    </span>
  );
}
