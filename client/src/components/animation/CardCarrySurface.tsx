import type { ReactNode } from "react";
import { motion } from "framer-motion";

import type { CardCarry } from "../../animation/cardCarry.ts";

/** The shadow translates in table axes; the sheen belongs to the moving face. */
export function CardCarrySurface({ carry, children }: { carry: CardCarry; children: ReactNode }) {
  return (
    <>
      {carry.enabled && (
        <motion.div
          aria-hidden
          className="pointer-events-none absolute inset-0 rounded-lg bg-black"
          style={{
            x: carry.shadowX,
            y: carry.shadowY,
            scale: carry.shadowScale,
            opacity: carry.shadowOpacity,
            filter: carry.shadowFilter,
          }}
        />
      )}
      <motion.div
        data-card-carry=""
        className="relative h-full w-full rounded-lg"
        // "none", not a dropped style: Motion keeps the last value of a key that disappears.
        style={{ transform: carry.enabled ? carry.transform : "none" }}
      >
        {children}
        {carry.enabled && (
          <motion.div
            aria-hidden
            className="pointer-events-none absolute inset-0 rounded-lg"
            style={{
              opacity: carry.sheenOpacity,
              backgroundImage: "linear-gradient(115deg, transparent 35%, rgba(255,255,255,0.5) 50%, transparent 65%)",
              backgroundSize: "260% 100%",
              backgroundPosition: carry.sheenPosition,
            }}
          />
        )}
      </motion.div>
    </>
  );
}
