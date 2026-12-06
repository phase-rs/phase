import type { ReactNode } from "react";

import type { ManaCost } from "../../adapter/types.ts";
import { manaCostToShards } from "../../viewmodel/costLabel.ts";
import { ManaSymbol } from "../mana/ManaSymbol.tsx";

interface BattlefieldArtFaceProps {
  name: string;
  cost?: ManaCost;
  typeLine?: string;
  rules?: string;
  art: ReactNode;
  children?: ReactNode;
  faceDown: boolean;
}

export function BattlefieldArtFace({ name, cost, typeLine, rules, art, children, faceDown }: BattlefieldArtFaceProps) {
  return (
    <div className="absolute inset-0 isolate @container overflow-hidden rounded-[7%] bg-black ring-1 ring-inset ring-white/20">
      {art}
      {!faceDown && (
        <>
          <div aria-hidden className="pointer-events-none absolute inset-0 bg-[linear-gradient(180deg,rgba(0,0,0,.8)_0%,transparent_29%,transparent_35%,rgba(0,0,0,.83)_67%,#000_100%)]" />
          <div className="absolute inset-x-[7%] top-[7%] flex items-start justify-between gap-0.5 font-serif text-stone-50 [text-shadow:0_1px_2px_black]">
            <span className="min-w-0 truncate text-[max(7px,7.5cqi)] leading-tight font-bold" title={name}>{name}</span>
            {cost && (
              <span className="flex shrink-0 items-center gap-px">
                {manaCostToShards(cost).map((shard, index) => (
                  <ManaSymbol key={index} shard={shard} size="xs" className="!size-[max(6px,7cqi)] rounded-full bg-stone-200" />
                ))}
              </span>
            )}
          </div>
          <div lang="pt-BR" className="pointer-events-none absolute inset-x-[8%] top-[51%] bottom-[18%] flex flex-col overflow-hidden font-serif text-stone-50 [text-shadow:0_1px_2px_black]">
            {typeLine && <div className="truncate text-[max(6px,5.5cqi)] leading-tight font-bold">{typeLine}</div>}
            {rules && <div className="mt-[3%] line-clamp-5 whitespace-pre-line text-[max(6px,4.8cqi)] leading-[1.08]">{rules}</div>}
          </div>
        </>
      )}
      {children}
    </div>
  );
}
