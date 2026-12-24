import {
  useId, useLayoutEffect, useRef, useState,
  type KeyboardEvent, type PointerEvent,
} from "react";
import { useTranslation } from "react-i18next";

import { normalizeSleeveColor } from "../../services/sleeves";

interface Hsv {
  hue: number;
  saturation: number;
  brightness: number;
}

function toHsv(hex: string): Hsv {
  const rgb = Number.parseInt(hex.slice(1), 16);
  const red = (rgb >> 16) / 255;
  const green = ((rgb >> 8) & 255) / 255;
  const blue = (rgb & 255) / 255;
  const brightness = Math.max(red, green, blue);
  const delta = brightness - Math.min(red, green, blue);
  let sector = 0;
  if (delta > 0) {
    if (brightness === red) sector = (green - blue) / delta;
    else if (brightness === green) sector = 2 + (blue - red) / delta;
    else sector = 4 + (red - green) / delta;
  }
  return {
    hue: (sector * 60 + 360) % 360,
    saturation: brightness ? delta / brightness : 0,
    brightness,
  };
}

function toHex({ hue, saturation, brightness }: Hsv): string {
  const channel = (offset: number) => {
    const sector = (offset + hue / 60) % 6;
    const component = brightness * (1 - saturation * Math.max(0, Math.min(sector, 4 - sector, 1)));
    return Math.round(component * 255).toString(16).padStart(2, "0");
  };
  return `#${channel(5)}${channel(3)}${channel(1)}`;
}

const clamp = (fraction: number) => Math.min(1, Math.max(0, fraction));
const percent = (fraction: number) => Math.round(fraction * 100);
const focusRing = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-sky-400";

interface ColorPickerProps {
  /** The currently saved, normalized hex color. */
  value: string;
  onPreview: (color: string | undefined) => void;
  onCommit: (color: string) => void;
  disabled?: boolean;
}

export function ColorPicker({ value, onPreview, onCommit, disabled = false }: ColorPickerProps) {
  const { t } = useTranslation("common");
  const id = useId();
  const [draft, setDraft] = useState<{ hsv: Hsv; base: string }>();
  const [textDraft, setTextDraft] = useState<{ input: string; base: string }>();
  const pointer = useRef<{ id: number; canceled: boolean } | null>(null);
  const pending = useRef<Hsv | undefined>(undefined);
  const previewCallback = useRef(onPreview);
  previewCallback.current = onPreview;

  const hsv = draft && (draft.base === value || toHex(draft.hsv) === value)
    ? draft.hsv : toHsv(value);
  const hex = toHex(hsv);
  const hexInput = textDraft?.base === value ? textDraft.input : undefined;
  const invalid = hexInput !== undefined && !normalizeSleeveColor(hexInput);

  // Clear the pending edit before removing a focused input can fire blur.
  useLayoutEffect(() => () => {
    if (pending.current) {
      pending.current = undefined;
      previewCallback.current(undefined);
    }
  }, []);

  function preview(next: Hsv) {
    pending.current = next;
    setDraft({ hsv: next, base: value });
    onPreview(toHex(next));
  }

  function commit(next: Hsv) {
    const color = toHex(next);
    const hadPreview = pending.current !== undefined;
    pending.current = undefined;
    if (hadPreview) onPreview(undefined);
    setTextDraft(undefined);
    // Keep the chosen hue at black/gray, where RGB cannot encode it.
    setDraft(disabled ? undefined : { hsv: next, base: color });
    if (!disabled) onCommit(color);
  }

  function revert() {
    if (pointer.current) pointer.current.canceled = true;
    const hadPreview = pending.current !== undefined;
    pending.current = undefined;
    if (hadPreview) onPreview(undefined);
    setTextDraft(undefined);
    setDraft(undefined);
  }

  function finishDrag(id: number): boolean {
    if (pointer.current?.id !== id) return false;
    const { canceled } = pointer.current;
    pointer.current = null;
    return !canceled;
  }

  function cancelDrag(event: PointerEvent<HTMLElement>) {
    if (finishDrag(event.pointerId)) revert();
  }

  function moveSquare(event: PointerEvent<HTMLDivElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    return {
      ...hsv,
      saturation: clamp((event.clientX - bounds.left) / bounds.width),
      brightness: clamp(1 - (event.clientY - bounds.top) / bounds.height),
    };
  }

  function changeSquareWithKey(event: KeyboardEvent<HTMLDivElement>) {
    if (disabled || pointer.current !== null) return;
    const step = event.shiftKey ? 0.1 : 0.01;
    const next = { ...hsv };
    switch (event.key) {
      case "ArrowLeft": next.saturation = clamp(hsv.saturation - step); break;
      case "ArrowRight": next.saturation = clamp(hsv.saturation + step); break;
      case "ArrowDown": next.brightness = clamp(hsv.brightness - step); break;
      case "ArrowUp": next.brightness = clamp(hsv.brightness + step); break;
      case "Home": next.saturation = 0; break;
      case "End": next.saturation = 1; break;
      default: return;
    }
    event.preventDefault();
    commit(next);
  }

  function commitHex() {
    if (disabled || hexInput === undefined || !pending.current) return;
    const color = normalizeSleeveColor(hexInput);
    if (color) commit(toHsv(color));
  }

  return (
    <div
      className="max-w-56 space-y-2 rounded-lg border border-white/15 bg-slate-950 p-3"
      onKeyDown={(event) => {
        if (event.key !== "Escape" || event.nativeEvent.isComposing ||
            (!pending.current && hexInput === undefined && pointer.current === null)) return;
        event.preventDefault();
        event.stopPropagation();
        revert();
      }}
    >
      <div
        role="slider"
        tabIndex={0}
        aria-disabled={disabled}
        aria-label={t("colorPicker.square")}
        aria-description={t("colorPicker.squareKeys")}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent(hsv.saturation)}
        aria-valuetext={t("colorPicker.squareValue", {
          saturation: percent(hsv.saturation), brightness: percent(hsv.brightness),
        })}
        className={`relative aspect-square touch-none cursor-crosshair rounded ${focusRing}`}
        style={{
          backgroundColor: `hsl(${hsv.hue} 100% 50%)`,
          backgroundImage: "linear-gradient(to top, black, transparent), linear-gradient(to right, white, transparent)",
        }}
        onPointerDown={(event) => {
          if (disabled || event.button !== 0 || pointer.current !== null) return;
          event.currentTarget.focus();
          event.currentTarget.setPointerCapture(event.pointerId);
          pointer.current = { id: event.pointerId, canceled: false };
          setTextDraft(undefined);
          preview(moveSquare(event));
        }}
        onPointerMove={(event) => {
          if (pointer.current?.id === event.pointerId && !pointer.current.canceled) preview(moveSquare(event));
        }}
        onPointerUp={(event) => {
          if (finishDrag(event.pointerId)) commit(moveSquare(event));
        }}
        onPointerCancel={cancelDrag}
        onLostPointerCapture={cancelDrag}
        onKeyDown={changeSquareWithKey}
      >
        <span
          aria-hidden="true"
          className="pointer-events-none absolute size-3 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-[0_0_0_1px_black]"
          style={{ left: `${hsv.saturation * 100}%`, top: `${(1 - hsv.brightness) * 100}%` }}
        />
      </div>
      <label className="block" htmlFor={`${id}-hue`}>{t("colorPicker.hue")}</label>
      <input
        id={`${id}-hue`}
        type="range"
        min={0}
        max={360}
        value={Math.round(hsv.hue)}
        aria-disabled={disabled}
        className={`block w-full touch-none rounded accent-sky-400 ${focusRing}`}
        onPointerDown={(event) => {
          if (disabled || pointer.current !== null) {
            event.preventDefault();
            return;
          }
          if (event.button !== 0) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          pointer.current = { id: event.pointerId, canceled: false };
          setTextDraft(undefined);
        }}
        onChange={(event) => {
          if (disabled || pointer.current?.canceled) return;
          const next = { ...hsv, hue: event.currentTarget.valueAsNumber };
          if (pointer.current === null) commit(next);
          else preview(next);
        }}
        onPointerUp={(event) => {
          if (finishDrag(event.pointerId) && pending.current) commit(pending.current);
        }}
        onPointerCancel={cancelDrag}
        onLostPointerCapture={cancelDrag}
      />
      <label className="block" htmlFor={`${id}-hex`}>{t("colorPicker.hex")}</label>
      <div className="flex items-center gap-2">
        <input
          id={`${id}-hex`}
          type="text"
          value={hexInput ?? hex}
          readOnly={disabled}
          autoComplete="off"
          spellCheck={false}
          aria-invalid={invalid}
          aria-describedby={invalid ? `${id}-error` : undefined}
          className={`min-w-0 flex-1 rounded border border-white/20 bg-slate-900 px-2 py-1 font-mono ${focusRing}`}
          onChange={(event) => {
            const input = event.currentTarget.value;
            setTextDraft({ input, base: value });
            const color = normalizeSleeveColor(input);
            if (color) preview(toHsv(color));
          }}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            commitHex();
          }}
          onBlur={commitHex}
        />
        <span aria-hidden="true" className="size-7 shrink-0 rounded border border-white/30" style={{ backgroundColor: hex }} />
      </div>
      {invalid && <p id={`${id}-error`} role="alert" className="text-xs text-red-300">{t("colorPicker.invalidHex")}</p>}
    </div>
  );
}
