import { useEffect, useState } from "react";

import { lookupCardSupport, type CardSupport } from "../services/cardSupport";

/** The engine's support verdict for a card; null until it answers, or if it cannot. */
export function useCardSupport(cardName: string): CardSupport | null {
  const [answer, setAnswer] = useState<{ name: string; support: CardSupport } | null>(null);

  useEffect(() => {
    let cancelled = false;
    lookupCardSupport(cardName).then(
      (support) => {
        if (!cancelled) setAnswer({ name: cardName, support });
      },
      // No verdict, no badge: the next card to ask retries.
      () => {},
    );
    return () => { cancelled = true; };
  }, [cardName]);

  return answer?.name === cardName ? answer.support : null;
}
