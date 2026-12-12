import { useLayoutEffect, useRef } from "react";

import type { PlayerId } from "../../adapter/types.ts";
import { useLifeBarModel } from "../../hooks/useLifeBar.ts";
import { useLifeBarFits } from "../../hooks/useLifeBarFits.ts";
import type { LifeBarModel } from "../../viewmodel/lifeBar.ts";

interface LifeBarTrackProps {
  model: LifeBarModel;
  className?: string;
}

/**
 * The bar itself: the base fill, the pale just-lost slice, the completed layer
 * below and the current layer above, all from one model. Decorative — the life
 * number carries the accessible name.
 *
 * A new layer never inherits the previous layer's width (owner rule): rising
 * into a layer starts the current layer empty with the completed layer already
 * full beneath it; falling into a lower layer starts it full and shrinks it.
 * Falling back to the starting total or below leaves the surplus layer's own
 * width in place so it drains with its colour, instead of dropping the colour
 * before it empties.
 */
export function LifeBarTrack({ model, className = "" }: LifeBarTrackProps) {
  const fits = useLifeBarFits();
  const overRef = useRef<HTMLElement>(null);
  const previousLayer = useRef(model.layer);
  const previousOverColor = useRef<string | null>(model.overColor);

  useLayoutEffect(() => {
    const was = previousLayer.current;
    previousLayer.current = model.layer;
    const over = overRef.current;
    // Falling back to the starting total keeps the layer's width and colour,
    // so it drains.
    if (!over || model.layer === was || model.layer === 0) return;
    // Rising into a new layer starts empty; falling into a lower one starts
    // full. The start width is placed with the transition off and measured, so
    // the browser styles it before the transition to the model's width begins.
    // Without both, the new colour paints at the old layer's width.
    over.style.transition = "none";
    over.style.width = model.layer > was ? "0%" : "100%";
    void over.offsetWidth;
    over.style.transition = "";
    over.style.width = `${model.overPercent}%`;
  }, [model.layer, model.overPercent]);

  useLayoutEffect(() => {
    if (model.overColor !== null) previousOverColor.current = model.overColor;
  }, [model.overColor]);

  // The surplus layer keeps the colour it had when life fell back to or below
  // the starting total, so the colour drains with the width.
  const overColor = model.overColor ?? previousOverColor.current;

  // Too short to draw reliably: the number and name stay, only the bar goes.
  if (!fits) return null;

  return (
    <div aria-hidden className={`life-bar ${className}`} data-life-bar="">
      <i
        className="life-bar-ghost"
        style={{ width: `${model.ghostPercent}%` }}
      />
      <i
        className={`life-bar-now ${model.baseClass}`}
        style={{ width: `${model.fillPercent}%` }}
      />
      <i
        className="life-bar-under"
        style={{
          width: `${model.underPercent}%`,
          backgroundColor: model.underColor ?? undefined,
        }}
      />
      <i
        ref={overRef}
        className="life-bar-over"
        style={{
          width: `${model.overPercent}%`,
          backgroundColor: overColor ?? undefined,
          boxShadow: overColor ? `0 0 8px ${overColor}` : undefined,
        }}
      />
    </div>
  );
}

/**
 * The bar for one seat. Renders nothing for an `∞` total, a seat with no life
 * total (the Horde) or a format whose starting life the engine does not publish.
 */
export function LifeBar({
  playerId,
  className,
}: {
  playerId: PlayerId;
  className?: string;
}) {
  const { model } = useLifeBarModel(playerId);
  if (!model) return null;
  return (
    <LifeBarTrack
      model={model}
      className={className}
    />
  );
}
